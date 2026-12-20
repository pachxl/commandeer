//! Provider host mapping typed provider requests onto injected services and
//! UI-thread requests.

use std::collections::{BTreeSet, HashSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use async_channel::Sender;
use commandeer_core::palette::{ConfirmOptions, PaletteAction};
use commandeer_core::ranking::js_trim;
use commandeer_providers::host::{HostRequest, HostResponse, ProviderHost};
use commandeer_providers::settings::theme_catalog_from_store;
use commandeer_providers::{
    AppInfo, DEFAULT_GAME_HOTKEY, DEFAULT_HOTKEY, DEFAULT_SCREENSHOT_HOTKEY, FeatureToggle,
    SystemActionId, ToastTone,
};
use commandeer_services::{AppConfig, AppPaths, Theme};
use serde::{Deserialize, Serialize};

use crate::engine::EngineEvent;
use crate::services::{Clock, HostServices};

pub const APP_LAUNCHER_TTL_MS: u64 = 5 * 60_000;
pub const RUNNING_APPS_TTL_MS: u64 = 3_000;
pub const APPS_CACHE_FILE: &str = "apps-cache.json";
pub const CONFIG_WRITE_DEBOUNCE_MS: u32 = 300;

/// One-shot typed reply for a UI-thread request.
pub struct UiReply<T> {
    sender: Option<SyncSender<Result<T, String>>>,
}

impl<T> fmt::Debug for UiReply<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("UiReply(..)")
    }
}

impl<T> UiReply<T> {
    pub fn new(sender: SyncSender<Result<T, String>>) -> Self {
        Self {
            sender: Some(sender),
        }
    }

    pub fn send(mut self, value: T) -> bool {
        let Some(sender) = self.sender.take() else {
            return false;
        };
        sender.send(Ok(value)).is_ok()
    }

    pub fn fail(mut self, error: impl Into<String>) -> bool {
        let Some(sender) = self.sender.take() else {
            return false;
        };
        sender.send(Err(error.into())).is_ok()
    }
}

impl<T> Drop for UiReply<T> {
    fn drop(&mut self) {
        if let Some(sender) = self.sender.take() {
            let _ = sender.try_send(Err("UI request was dropped before replying".to_string()));
        }
    }
}

/// Requests that must run on the GPUI/UI thread with a typed one-shot reply.
#[derive(Debug)]
pub enum UiRequest {
    SetGlobalHotkey {
        hotkey: String,
        game_hotkey: String,
        game_mode: bool,
        reply: UiReply<()>,
    },
    SetScreenshotHotkey {
        hotkey: String,
        reply: UiReply<()>,
    },
    SetCommandHotkey {
        command_id: String,
        hotkey: Option<String>,
        reply: UiReply<()>,
    },
    SetGameMode {
        enabled: bool,
        reply: UiReply<()>,
    },
    /// The user's theme files as just read for the theme picker. Sent before
    /// any preview, so new and edited themes resolve without a restart.
    SetUserThemes {
        themes: Vec<Theme>,
        reply: UiReply<()>,
    },
    PreviewTheme {
        name: String,
        reply: UiReply<()>,
    },
    ApplyTheme {
        name: String,
        reply: UiReply<()>,
    },
    ApplyThemeByName {
        name: Option<String>,
        reply: UiReply<()>,
    },
    ApplyStyle {
        style: Option<String>,
        reply: UiReply<()>,
    },
    SetWindowTransparency {
        transparency: f64,
        reply: UiReply<()>,
    },
    SetPaletteScale {
        scale: f64,
        reply: UiReply<()>,
    },
    HidePalette {
        reply: UiReply<()>,
    },
    Toast {
        message: String,
        tone: ToastTone,
        reply: UiReply<()>,
    },
    ShowHud {
        message: String,
        icon: Option<String>,
        reply: UiReply<()>,
    },
    StartScreenshot {
        delay_ms: Option<u64>,
        reply: UiReply<()>,
    },
    ReloadCurrentStep {
        reply: UiReply<()>,
    },
    RefreshCommands {
        reply: UiReply<()>,
    },
    PasteToPrevious {
        text: String,
        reply: UiReply<bool>,
    },
    SystemAction {
        action: SystemActionId,
        reply: UiReply<()>,
    },
}

impl UiRequest {
    /// Fail the request's reply (used by the forwarding layer when the UI event
    /// receiver is gone).
    pub fn fail(self, error: impl Into<String> + Clone) {
        let error = error.into();
        match self {
            Self::SetGlobalHotkey { reply, .. }
            | Self::SetScreenshotHotkey { reply, .. }
            | Self::SetCommandHotkey { reply, .. }
            | Self::SetGameMode { reply, .. }
            | Self::SetUserThemes { reply, .. }
            | Self::PreviewTheme { reply, .. }
            | Self::ApplyTheme { reply, .. }
            | Self::ApplyThemeByName { reply, .. }
            | Self::ApplyStyle { reply, .. }
            | Self::SetWindowTransparency { reply, .. }
            | Self::SetPaletteScale { reply, .. }
            | Self::HidePalette { reply }
            | Self::Toast { reply, .. }
            | Self::ShowHud { reply, .. }
            | Self::StartScreenshot { reply, .. }
            | Self::ReloadCurrentStep { reply }
            | Self::RefreshCommands { reply }
            | Self::SystemAction { reply, .. } => {
                reply.fail(error);
            }
            Self::PasteToPrevious { reply, .. } => {
                reply.fail(error);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CachedApps {
    apps: Vec<AppInfo>,
}

#[derive(Default)]
struct AppsCache {
    disk_loaded: bool,
    has_disk_cache: bool,
    apps: Vec<AppInfo>,
    fetched_at_ms: Option<u64>,
    refreshing: bool,
    running: Vec<String>,
    running_fetched_at_ms: Option<u64>,
    running_refreshing: bool,
}

/// Port of the Windows `match_running_apps`: squash names to lowercase
/// alphanumerics so `Windows Terminal` matches `WindowsTerminal.exe`.
pub fn match_running_apps_windows(
    apps: &[AppInfo],
    processes: &[commandeer_providers::ProcessInfo],
) -> Vec<String> {
    fn norm(value: &str) -> String {
        value
            .chars()
            .filter(|ch| ch.is_alphanumeric())
            .flat_map(|ch| ch.to_lowercase())
            .collect()
    }
    let running: HashSet<String> = processes
        .iter()
        .map(|process| norm(process.name.trim_end_matches(".exe")))
        .collect();
    apps.iter()
        .filter(|app| {
            let name = norm(&app.name);
            !name.is_empty() && running.contains(&name)
        })
        .map(|app| app.path.clone())
        .collect()
}

struct ConfigWriteJob {
    config: AppConfig,
    reply: SyncSender<Result<(), String>>,
}

struct ConfigQueueState {
    scheduled: Option<(AppConfig, Instant)>,
    immediate: std::collections::VecDeque<ConfigWriteJob>,
    flush_waiters: Vec<SyncSender<Result<(), String>>>,
    shutdown: bool,
}

struct ConfigQueueCore {
    state: Mutex<ConfigQueueState>,
    cv: Condvar,
    backend: Arc<dyn crate::services::ConfigBackend>,
}

struct ConfigQueue {
    core: Arc<ConfigQueueCore>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

fn write_config_caught(
    backend: &Arc<dyn crate::services::ConfigBackend>,
    config: &AppConfig,
) -> Result<(), String> {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        backend.write_config(config)
    }));
    match result {
        Ok(value) => value,
        Err(payload) => Err(format!(
            "config writer panicked: {}",
            crate::panic_text(payload.as_ref())
        )),
    }
}

impl ConfigQueue {
    fn start(backend: Arc<dyn crate::services::ConfigBackend>) -> Self {
        let core = Arc::new(ConfigQueueCore {
            state: Mutex::new(ConfigQueueState {
                scheduled: None,
                immediate: std::collections::VecDeque::new(),
                flush_waiters: Vec::new(),
                shutdown: false,
            }),
            cv: Condvar::new(),
            backend,
        });
        let worker_core = Arc::clone(&core);
        let handle = thread::Builder::new()
            .name("commandeer-config-writer".into())
            .spawn(move || config_writer_loop(worker_core))
            .ok();
        Self {
            core,
            worker: Mutex::new(handle),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ConfigQueueState> {
        self.core
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn schedule(&self, snapshot: AppConfig, delay_ms: u32) {
        {
            let mut state = self.lock();
            state.scheduled = Some((
                snapshot,
                Instant::now() + Duration::from_millis(u64::from(delay_ms)),
            ));
        }
        self.core.cv.notify_all();
    }

    fn flush(&self) -> Result<(), String> {
        let (tx, rx) = sync_channel(1);
        {
            let mut state = self.lock();
            if state.shutdown {
                return Err("config writer is shut down".to_string());
            }
            state.flush_waiters.push(tx);
        }
        self.core.cv.notify_all();
        match rx.recv() {
            Ok(result) => result,
            Err(_) => Err("config writer stopped before flushing".to_string()),
        }
    }

    fn write_now(&self, config: AppConfig) -> Result<(), String> {
        let (tx, rx) = sync_channel(1);
        {
            let mut state = self.lock();
            if state.shutdown {
                return Err("config writer is shut down".to_string());
            }
            // An explicit whole-file write supersedes an older trailing write.
            state.scheduled = None;
            state
                .immediate
                .push_back(ConfigWriteJob { config, reply: tx });
        }
        self.core.cv.notify_all();
        match rx.recv() {
            Ok(result) => result,
            Err(_) => Err("config writer stopped before writing".to_string()),
        }
    }

    fn shutdown_and_flush(&self) {
        {
            let mut state = self.lock();
            state.shutdown = true;
        }
        self.core.cv.notify_all();
        if let Some(handle) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ConfigQueue {
    fn drop(&mut self) {
        self.shutdown_and_flush();
    }
}

enum WriterJob {
    Immediate(ConfigWriteJob),
    Scheduled(AppConfig),
    Shutdown(AppConfig),
    Stop,
}

fn config_writer_loop(core: Arc<ConfigQueueCore>) {
    loop {
        let job = {
            let mut state = core.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(job) = state.immediate.pop_front() {
                    break WriterJob::Immediate(job);
                }
                if !state.flush_waiters.is_empty() {
                    if let Some((config, _)) = state.scheduled.take() {
                        let result = write_config_caught(&core.backend, &config);
                        let waiters = std::mem::take(&mut state.flush_waiters);
                        drop(state);
                        for waiter in waiters {
                            let _ = waiter.send(result.clone());
                        }
                        state = core.state.lock().unwrap_or_else(|e| e.into_inner());
                        continue;
                    }
                    let waiters = std::mem::take(&mut state.flush_waiters);
                    drop(state);
                    for waiter in waiters {
                        let _ = waiter.send(Ok(()));
                    }
                    state = core.state.lock().unwrap_or_else(|e| e.into_inner());
                    continue;
                }
                if state.shutdown {
                    if let Some((config, _)) = state.scheduled.take() {
                        break WriterJob::Shutdown(config);
                    }
                    break WriterJob::Stop;
                }
                if let Some((_, due)) = state.scheduled.as_ref() {
                    let now = Instant::now();
                    if now >= *due {
                        let (config, _) = state.scheduled.take().expect("scheduled");
                        break WriterJob::Scheduled(config);
                    }
                    let timeout = due.saturating_duration_since(now);
                    let (guard, _) = core
                        .cv
                        .wait_timeout(state, timeout)
                        .unwrap_or_else(|e| e.into_inner());
                    state = guard;
                    continue;
                }
                state = core.cv.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        };
        match job {
            WriterJob::Immediate(job) => {
                let result = write_config_caught(&core.backend, &job.config);
                let _ = job.reply.send(result);
            }
            WriterJob::Scheduled(config) => {
                let _ = write_config_caught(&core.backend, &config);
            }
            WriterJob::Shutdown(config) => {
                let _ = write_config_caught(&core.backend, &config);
                break;
            }
            WriterJob::Stop => break,
        }
    }
}

struct HostInner {
    services: HostServices,
    ui_tx: Sender<UiRequest>,
    events: Sender<EngineEvent>,
    suppressed: Mutex<BTreeSet<String>>,
    pending_confirm: Mutex<Option<SyncSender<Result<bool, String>>>>,
    config_latest: Mutex<Option<AppConfig>>,
    config_queue: ConfigQueue,
    apps_cache: Mutex<AppsCache>,
}

/// Concrete `ProviderHost` over injected services.
#[derive(Clone)]
pub struct NativeHost {
    inner: Arc<HostInner>,
}

impl NativeHost {
    pub fn new(
        services: HostServices,
        ui_tx: Sender<UiRequest>,
        events: Sender<EngineEvent>,
    ) -> Self {
        let config_queue = ConfigQueue::start(Arc::clone(&services.config));
        Self {
            inner: Arc::new(HostInner {
                services,
                ui_tx,
                events,
                suppressed: Mutex::new(BTreeSet::new()),
                pending_confirm: Mutex::new(None),
                config_latest: Mutex::new(None),
                config_queue,
                apps_cache: Mutex::new(AppsCache::default()),
            }),
        }
    }

    pub fn paths(&self) -> &AppPaths {
        &self.inner.services.paths
    }

    pub fn flush_config_writes(&self) -> Result<(), String> {
        self.inner.config_queue.flush()
    }

    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.inner.services.clock
    }

    pub fn seed_suppressed_confirms<I, S>(&self, keys: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut suppressed = self
            .inner
            .suppressed
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for key in keys {
            suppressed.insert(key.into());
        }
    }

    pub fn suppressed_confirms(&self) -> Vec<String> {
        self.inner
            .suppressed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    pub fn add_suppressed_confirm(&self, key: &str) {
        self.inner
            .suppressed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.to_string());
    }

    pub fn is_confirm_suppressed(&self, key: &str) -> bool {
        self.inner
            .suppressed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(key)
    }

    /// Resolve the provider confirmation currently waiting on the UI.
    pub fn resolve_pending_confirm(&self, accepted: bool) {
        let sender = self
            .inner
            .pending_confirm
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(sender) = sender {
            let _ = sender.send(Ok(accepted));
        }
    }

    pub fn fail_pending_confirm(&self, error: &str) {
        let sender = self
            .inner
            .pending_confirm
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(sender) = sender {
            let _ = sender.send(Err(error.to_string()));
        }
    }

    fn ui_call<T>(&self, make: impl FnOnce(UiReply<T>) -> UiRequest) -> Result<T, String> {
        let (tx, rx) = sync_channel(1);
        let request = make(UiReply::new(tx));
        self.inner
            .ui_tx
            .try_send(request)
            .map_err(|_| "UI request receiver is closed".to_string())?;
        match rx.recv() {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => Err(error),
            Err(_) => Err("UI request was dropped before replying".to_string()),
        }
    }

    fn ui_send_no_wait(&self, make: impl FnOnce(UiReply<()>) -> UiRequest) -> Result<(), String> {
        let (tx, rx) = sync_channel(1);
        let request = make(UiReply::new(tx));
        self.inner
            .ui_tx
            .try_send(request)
            .map_err(|_| "UI request receiver is closed".to_string())?;
        // The UI reply is advisory for background refresh notifications.
        drop(rx);
        Ok(())
    }

    fn notify_refresh_commands_background(&self) {
        let _ = self.ui_send_no_wait(|reply| UiRequest::RefreshCommands { reply });
    }

    fn merged_config(&self, current: Option<&AppConfig>) -> Result<AppConfig, String> {
        let latest = self
            .inner
            .config_latest
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match latest.or_else(|| current.cloned()) {
            Some(config) => Ok(config),
            None => self.inner.services.config.read_config(),
        }
    }

    fn read_config(&self) -> Result<AppConfig, String> {
        let latest = self
            .inner
            .config_latest
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match latest {
            Some(config) => Ok(config),
            None => self.inner.services.config.read_config(),
        }
    }

    fn handle_confirm(&self, options: ConfirmOptions) -> Result<bool, String> {
        if let Some(key) = options.key.as_deref().filter(|key| !key.is_empty())
            && self.is_confirm_suppressed(key)
        {
            return Ok(true);
        }
        // Only one confirmation can own the palette; supersede an older one
        // with "no" so no provider lane is left suspended.
        if let Some(previous) = self
            .inner
            .pending_confirm
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = previous.try_send(Ok(false));
        }
        let (tx, rx) = sync_channel(1);
        *self
            .inner
            .pending_confirm
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(tx);
        let action = PaletteAction::RequestConfirm { options };
        if self
            .inner
            .events
            .try_send(EngineEvent::Action(action))
            .is_err()
        {
            self.inner
                .pending_confirm
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            return Err("UI event receiver is closed".to_string());
        }
        match rx.recv() {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => Err(error),
            Err(_) => {
                self.inner
                    .pending_confirm
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                Err("UI request was dropped before replying".to_string())
            }
        }
    }

    fn apps_cache_path(&self) -> PathBuf {
        self.inner.services.paths.data_dir.join(APPS_CACHE_FILE)
    }

    fn load_disk_apps(&self) -> Option<Vec<AppInfo>> {
        let path = self.apps_cache_path();
        let raw = std::fs::read_to_string(path).ok()?;
        if let Ok(cached) = serde_json::from_str::<CachedApps>(&raw) {
            return Some(cached.apps);
        }
        serde_json::from_str::<Vec<AppInfo>>(&raw).ok()
    }

    fn write_disk_apps(&self, apps: &[AppInfo]) {
        let path = self.apps_cache_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string(&CachedApps {
            apps: apps.to_vec(),
        }) {
            let _ = commandeer_services::atomic_write(&path, json);
        }
    }

    fn list_apps(&self) -> Result<Vec<AppInfo>, String> {
        let now = self.inner.services.clock.now_ms();
        let ttl = APP_LAUNCHER_TTL_MS;
        enum Plan {
            Block,
            Spawn(Vec<AppInfo>),
            Cached(Vec<AppInfo>),
        }
        let plan = {
            let mut cache = self
                .inner
                .apps_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !cache.disk_loaded {
                cache.disk_loaded = true;
                if let Some(apps) = self.load_disk_apps() {
                    cache.apps = apps;
                    cache.has_disk_cache = true;
                }
            }
            if !cache.has_disk_cache && cache.fetched_at_ms.is_none() && !cache.refreshing {
                cache.refreshing = true;
                Plan::Block
            } else {
                let stale = cache
                    .fetched_at_ms
                    .is_none_or(|fetched| now.saturating_sub(fetched) > ttl);
                if stale && !cache.refreshing {
                    cache.refreshing = true;
                    Plan::Spawn(cache.apps.clone())
                } else {
                    Plan::Cached(cache.apps.clone())
                }
            }
        };
        match plan {
            Plan::Cached(apps) => Ok(apps),
            Plan::Block => {
                let result = self.inner.services.apps.list_apps().inspect_err(|_| {
                    let now = self.inner.services.clock.now_ms();
                    let mut cache = self
                        .inner
                        .apps_cache
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    cache.fetched_at_ms = Some(now);
                    cache.refreshing = false;
                })?;
                let now = self.inner.services.clock.now_ms();
                {
                    let mut cache = self
                        .inner
                        .apps_cache
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    cache.apps = result.clone();
                    cache.fetched_at_ms = Some(now);
                    cache.has_disk_cache = true;
                    cache.refreshing = false;
                }
                self.write_disk_apps(&result);
                Ok(result)
            }
            Plan::Spawn(apps) => {
                self.spawn_apps_refresh();
                Ok(apps)
            }
        }
    }

    fn spawn_apps_refresh(&self) {
        let host = self.clone();
        let _ = thread::Builder::new()
            .name("commandeer-apps-refresh".into())
            .spawn(move || {
                let result = host.inner.services.apps.list_apps();
                let now = host.inner.services.clock.now_ms();
                let mut changed = false;
                let mut to_write: Option<Vec<AppInfo>> = None;
                {
                    let mut cache = host
                        .inner
                        .apps_cache
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    cache.fetched_at_ms = Some(now);
                    cache.refreshing = false;
                    if let Ok(next) = result {
                        changed = next != cache.apps;
                        cache.apps = next;
                        cache.has_disk_cache = true;
                        if changed {
                            to_write = Some(cache.apps.clone());
                        }
                    }
                }
                if let Some(apps) = to_write {
                    host.write_disk_apps(&apps);
                }
                if changed {
                    host.notify_refresh_commands_background();
                }
            });
    }

    fn running_app_paths(&self) -> Result<Vec<String>, String> {
        let now = self.inner.services.clock.now_ms();
        let ttl = RUNNING_APPS_TTL_MS;
        enum Plan {
            Spawn(Vec<String>),
            Cached(Vec<String>),
        }
        let plan = {
            let mut cache = self
                .inner
                .apps_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let stale = cache
                .running_fetched_at_ms
                .is_none_or(|fetched| now.saturating_sub(fetched) > ttl);
            if stale && !cache.running_refreshing {
                cache.running_refreshing = true;
                Plan::Spawn(cache.running.clone())
            } else {
                Plan::Cached(cache.running.clone())
            }
        };
        match plan {
            Plan::Cached(paths) => Ok(paths),
            Plan::Spawn(paths) => {
                self.spawn_running_refresh();
                Ok(paths)
            }
        }
    }

    fn spawn_running_refresh(&self) {
        let host = self.clone();
        let _ = thread::Builder::new()
            .name("commandeer-running-apps".into())
            .spawn(move || {
                let apps = {
                    let cache = host
                        .inner
                        .apps_cache
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if cache.has_disk_cache || !cache.apps.is_empty() {
                        Some(cache.apps.clone())
                    } else {
                        None
                    }
                };
                let apps = match apps {
                    Some(apps) => Ok(apps),
                    None => host.inner.services.apps.list_apps(),
                };
                let processes = host.inner.services.processes.snapshot_processes();
                let next = apps
                    .map(|apps| match_running_apps_windows(&apps, &processes))
                    .unwrap_or_default();
                let now = host.inner.services.clock.now_ms();
                let changed = {
                    let mut cache = host
                        .inner
                        .apps_cache
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let old_set: HashSet<&String> = cache.running.iter().collect();
                    let new_set: HashSet<&String> = next.iter().collect();
                    let changed = old_set != new_set;
                    cache.running = next;
                    cache.running_fetched_at_ms = Some(now);
                    cache.running_refreshing = false;
                    changed
                };
                if changed {
                    host.notify_refresh_commands_background();
                }
            });
    }

    fn handle_request(&self, request: HostRequest) -> Result<HostResponse, String> {
        let services = &self.inner.services;
        match request {
            HostRequest::ReadQuicklinks => {
                Ok(HostResponse::Quicklinks(services.store.read_quicklinks()?))
            }
            HostRequest::WriteQuicklinks(quicklinks) => {
                services.store.write_quicklinks(&quicklinks)?;
                Ok(HostResponse::Unit)
            }
            HostRequest::ReadNotes => Ok(HostResponse::Notes(services.store.read_notes()?)),
            HostRequest::WriteNotes(notes) => {
                services.store.write_notes(&notes)?;
                Ok(HostResponse::Unit)
            }
            HostRequest::ReadConfig => Ok(HostResponse::Config(Box::new(self.read_config()?))),
            HostRequest::WriteConfig(config) => {
                self.inner.config_queue.write_now(config.clone())?;
                *self
                    .inner
                    .config_latest
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(config);
                Ok(HostResponse::Unit)
            }
            HostRequest::ReadFeatures => Ok(HostResponse::Features(
                services.preferences.read_features()?,
            )),
            HostRequest::SetFeature { feature, enabled } => {
                services.preferences.set_feature(feature, enabled)?;
                if feature == FeatureToggle::GameMode {
                    self.ui_call(|reply| UiRequest::SetGameMode { enabled, reply })?;
                }
                Ok(HostResponse::Unit)
            }
            HostRequest::NewId => Ok(HostResponse::Id(uuid::Uuid::new_v4().to_string())),
            HostRequest::Confirm(options) => {
                Ok(HostResponse::Confirmed(self.handle_confirm(options)?))
            }
            HostRequest::ReadThemes => {
                let themes = services.store.read_themes()?;
                let catalog = theme_catalog_from_store(&themes);
                let _ = self.ui_send_no_wait(|reply| UiRequest::SetUserThemes { themes, reply });
                Ok(HostResponse::Themes(catalog))
            }
            HostRequest::GetAutostart => {
                Ok(HostResponse::Bool(services.autostart.get_autostart()?))
            }
            HostRequest::SetAutostart(enabled) => {
                services.autostart.set_autostart(enabled)?;
                Ok(HostResponse::Unit)
            }
            HostRequest::SetWindowDrag(enabled) => {
                services.windows.set_window_drag(enabled)?;
                Ok(HostResponse::Unit)
            }
            HostRequest::SetPerMonitorAltTab(enabled) => {
                services.windows.set_per_monitor_alt_tab(enabled)?;
                Ok(HostResponse::Unit)
            }
            HostRequest::SetGlobalHotkey {
                hotkey,
                game_hotkey,
                game_mode,
            } => {
                let the_hotkey = js_trim(&hotkey).to_string();
                let the_game_hotkey = js_trim(&game_hotkey).to_string();
                let previous = self.merged_config(None)?;
                let mut next = previous.clone();
                next.global_hotkey = Some(the_hotkey.clone());
                next.global_hotkey_game = Some(the_game_hotkey.clone());
                self.ui_call(|reply| UiRequest::SetGlobalHotkey {
                    hotkey: the_hotkey.clone(),
                    game_hotkey: the_game_hotkey.clone(),
                    game_mode,
                    reply,
                })?;
                if let Err(error) = self.inner.config_queue.write_now(next.clone()) {
                    let rollback_hotkey = previous
                        .global_hotkey
                        .clone()
                        .unwrap_or_else(|| DEFAULT_HOTKEY.to_string());
                    let rollback_game = previous
                        .global_hotkey_game
                        .clone()
                        .unwrap_or_else(|| DEFAULT_GAME_HOTKEY.to_string());
                    let rollback = self
                        .ui_call(|reply| UiRequest::SetGlobalHotkey {
                            hotkey: rollback_hotkey,
                            game_hotkey: rollback_game,
                            game_mode,
                            reply,
                        })
                        .err()
                        .map(|error| format!("; active-hotkey rollback also failed: {error}"))
                        .unwrap_or_default();
                    return Err(format!("failed to persist the hotkey: {error}{rollback}"));
                }
                *self
                    .inner
                    .config_latest
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(next);
                Ok(HostResponse::Unit)
            }
            HostRequest::SetScreenshotHotkey { hotkey } => {
                let hotkey = js_trim(&hotkey).to_string();
                let previous = self.merged_config(None)?;
                let mut next = previous.clone();
                next.screenshot_hotkey = Some(hotkey.clone());
                self.ui_call(|reply| UiRequest::SetScreenshotHotkey {
                    hotkey: hotkey.clone(),
                    reply,
                })?;
                if let Err(error) = self.inner.config_queue.write_now(next.clone()) {
                    let rollback_hotkey = previous
                        .screenshot_hotkey
                        .clone()
                        .unwrap_or_else(|| DEFAULT_SCREENSHOT_HOTKEY.to_string());
                    let rollback = self
                        .ui_call(|reply| UiRequest::SetScreenshotHotkey {
                            hotkey: rollback_hotkey,
                            reply,
                        })
                        .err()
                        .map(|error| format!("; active-hotkey rollback also failed: {error}"))
                        .unwrap_or_default();
                    return Err(format!("failed to persist the hotkey: {error}{rollback}"));
                }
                *self
                    .inner
                    .config_latest
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(next);
                Ok(HostResponse::Unit)
            }
            HostRequest::OpenUrl { url } => {
                services.shell.open_url(&url)?;
                Ok(HostResponse::Unit)
            }
            HostRequest::OpenPath { path } => {
                services.shell.open_path(&path)?;
                Ok(HostResponse::Unit)
            }
            HostRequest::RunScript { path } => {
                services.scripts.run_script(&path)?;
                Ok(HostResponse::Unit)
            }
            HostRequest::RunScriptCapture { path } => Ok(HostResponse::Text(
                services.scripts.run_script_capture(&path)?,
            )),
            HostRequest::CopyText { text } => {
                services.clipboard.copy_text(&text)?;
                Ok(HostResponse::Unit)
            }
            HostRequest::SystemAction(action) => {
                self.ui_call(|reply| UiRequest::SystemAction { action, reply })?;
                Ok(HostResponse::Unit)
            }
            HostRequest::SetDarkMode { enabled } => {
                services.windows.set_dark_mode(enabled)?;
                Ok(HostResponse::Unit)
            }
            HostRequest::SetWindowTransparency { transparency } => {
                self.ui_call(|reply| UiRequest::SetWindowTransparency {
                    transparency,
                    reply,
                })?;
                Ok(HostResponse::Unit)
            }
            HostRequest::SetPaletteScale { scale } => {
                self.ui_call(|reply| UiRequest::SetPaletteScale { scale, reply })?;
                Ok(HostResponse::Unit)
            }
            HostRequest::ScheduleConfigWrite { snapshot, delay_ms } => {
                *self
                    .inner
                    .config_latest
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(snapshot.clone());
                self.inner.config_queue.schedule(snapshot, delay_ms);
                Ok(HostResponse::Unit)
            }
            HostRequest::FlushConfigWrites => {
                self.inner.config_queue.flush()?;
                Ok(HostResponse::Unit)
            }
            HostRequest::PreviewTheme { name } => {
                self.ui_call(|reply| UiRequest::PreviewTheme { name, reply })?;
                Ok(HostResponse::Unit)
            }
            HostRequest::ApplyTheme { name } => {
                self.ui_call(|reply| UiRequest::ApplyTheme { name, reply })?;
                Ok(HostResponse::Unit)
            }
            HostRequest::ApplyThemeByName { name } => {
                self.ui_call(|reply| UiRequest::ApplyThemeByName { name, reply })?;
                Ok(HostResponse::Unit)
            }
            HostRequest::ApplyStyle { style } => {
                self.ui_call(|reply| UiRequest::ApplyStyle { style, reply })?;
                Ok(HostResponse::Unit)
            }
            HostRequest::DataDir => Ok(HostResponse::Text(services.store.data_dir()?)),
            HostRequest::Toast { message, tone } => {
                self.ui_call(|reply| UiRequest::Toast {
                    message,
                    tone,
                    reply,
                })?;
                Ok(HostResponse::Unit)
            }
            HostRequest::RefreshCommands => {
                self.ui_call(|reply| UiRequest::RefreshCommands { reply })?;
                Ok(HostResponse::Unit)
            }
            HostRequest::ListApps => Ok(HostResponse::Apps(self.list_apps()?)),
            HostRequest::RunningAppPaths => Ok(HostResponse::Paths(self.running_app_paths()?)),
            HostRequest::RunApp { path } => {
                services.apps.run_app(&path)?;
                Ok(HostResponse::Unit)
            }
            HostRequest::ListBookmarks => Ok(HostResponse::Bookmarks(
                services.bookmarks.list_bookmarks()?,
            )),
            HostRequest::ReadClipboardHistory => Ok(HostResponse::ClipboardHistory(
                services.clipboard.read_history()?,
            )),
            HostRequest::ClearClipboardHistory => {
                services.clipboard.clear_history()?;
                Ok(HostResponse::Unit)
            }
            HostRequest::PasteToPrevious { text } => {
                let pasted = self.ui_call(|reply| UiRequest::PasteToPrevious { text, reply })?;
                Ok(HostResponse::Bool(pasted))
            }
            HostRequest::RevealPath { path } => {
                services.shell.reveal_path(&path)?;
                Ok(HostResponse::Unit)
            }
            HostRequest::ListProcesses => Ok(HostResponse::Processes(
                services.processes.list_processes()?,
            )),
            HostRequest::KillProcess { pid } => {
                services.processes.kill_process(pid)?;
                Ok(HostResponse::Unit)
            }
            HostRequest::KillProcessNamed { pid, name } => {
                services.processes.kill_process_named(pid, &name)?;
                Ok(HostResponse::Unit)
            }
            HostRequest::ListAudioDevices => {
                Ok(HostResponse::AudioDevices(services.audio.list_devices()?))
            }
            HostRequest::GetVolume { device } => Ok(HostResponse::Number(
                services.audio.get_volume(device.as_deref())?,
            )),
            HostRequest::SetVolume { level, device } => {
                services.audio.set_volume(level, device.as_deref())?;
                Ok(HostResponse::Unit)
            }
            HostRequest::ToggleMute { device } => Ok(HostResponse::Bool(
                services.audio.toggle_mute(device.as_deref())?,
            )),
            HostRequest::CachedMonitorInputs => Ok(HostResponse::Monitors(
                services.monitors.cached_monitor_inputs()?,
            )),
            HostRequest::ListMonitorInputs => Ok(HostResponse::Monitors(
                services.monitors.list_monitor_inputs()?,
            )),
            HostRequest::SetMonitorInput { monitor_id, value } => {
                services.monitors.set_monitor_input(&monitor_id, value)?;
                Ok(HostResponse::Unit)
            }
            HostRequest::StartScreenshot { delay_ms } => {
                self.ui_call(|reply| UiRequest::StartScreenshot { delay_ms, reply })?;
                Ok(HostResponse::Unit)
            }
            HostRequest::HidePalette => {
                self.ui_call(|reply| UiRequest::HidePalette { reply })?;
                Ok(HostResponse::Unit)
            }
            HostRequest::ShowHud { message, icon } => {
                self.ui_call(|reply| UiRequest::ShowHud {
                    message,
                    icon,
                    reply,
                })?;
                Ok(HostResponse::Unit)
            }
            HostRequest::ReadOverrides => {
                Ok(HostResponse::Overrides(services.store.read_overrides()?))
            }
            HostRequest::WriteOverrides(overrides) => {
                services.store.write_overrides(&overrides)?;
                Ok(HostResponse::Unit)
            }
            HostRequest::SetCommandHotkey { command_id, hotkey } => {
                let hotkey = hotkey
                    .map(|value| js_trim(&value).to_string())
                    .filter(|value| !value.is_empty());
                let previous = services.store.read_overrides()?;
                let mut next = previous.clone();
                let mut row = next.remove(&command_id).unwrap_or_default();
                let previous_hotkey = row.hotkey.clone();
                row.hotkey = hotkey.clone();
                if row != commandeer_services::CommandOverride::default() {
                    next.insert(command_id.clone(), row);
                }
                self.ui_call(|reply| UiRequest::SetCommandHotkey {
                    command_id: command_id.clone(),
                    hotkey: hotkey.clone(),
                    reply,
                })?;
                if let Err(error) = services.store.write_overrides(&next) {
                    let rollback = self
                        .ui_call(|reply| UiRequest::SetCommandHotkey {
                            command_id,
                            hotkey: previous_hotkey,
                            reply,
                        })
                        .err()
                        .map(|error| format!("; command-hotkey rollback also failed: {error}"))
                        .unwrap_or_default();
                    return Err(format!(
                        "failed to persist command hotkeys: {error}{rollback}"
                    ));
                }
                Ok(HostResponse::Unit)
            }
            HostRequest::GetRates => Ok(HostResponse::Rates(Box::new(services.rates.get_rates()?))),
            HostRequest::ReloadCurrentStep => {
                self.ui_call(|reply| UiRequest::ReloadCurrentStep { reply })?;
                Ok(HostResponse::Unit)
            }
        }
    }
}

impl ProviderHost for NativeHost {
    fn handle(&mut self, request: HostRequest) -> Result<HostResponse, String> {
        self.handle_request(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::*;
    use commandeer_core::palette::PaletteItem;
    use commandeer_files::Bookmark;
    use commandeer_providers::{
        AudioDevice, ClipboardItem, FeatureFlags, MonitorInputs, ProcessInfo,
    };
    use commandeer_services::{CommandOverride, Note, Quicklink, default_quicklinks};
    use commandeer_tools::CurrencyRates;
    use std::collections::HashMap;

    #[derive(Default)]
    struct TestClock(Mutex<u64>);

    impl TestClock {
        fn advance(&self, ms: u64) {
            *self.0.lock().unwrap() += ms;
        }
    }

    impl Clock for TestClock {
        fn now_ms(&self) -> u64 {
            *self.0.lock().unwrap()
        }
    }

    struct TestConfig {
        config: Mutex<AppConfig>,
        writes: Mutex<Vec<AppConfig>>,
        lock: Mutex<()>,
    }

    impl TestConfig {
        fn new() -> Self {
            Self {
                config: Mutex::new(AppConfig {
                    scripts_dir: "C:/synthetic/scripts".into(),
                    ..AppConfig::default()
                }),
                writes: Mutex::new(Vec::new()),
                lock: Mutex::new(()),
            }
        }
    }

    impl ConfigBackend for TestConfig {
        fn read_config(&self) -> Result<AppConfig, String> {
            let _guard = self.lock.lock().unwrap();
            Ok(self.config.lock().unwrap().clone())
        }

        fn write_config(&self, config: &AppConfig) -> Result<(), String> {
            let _guard = self.lock.lock().unwrap();
            self.writes.lock().unwrap().push(config.clone());
            *self.config.lock().unwrap() = config.clone();
            Ok(())
        }
    }

    #[derive(Default)]
    struct TestStore {
        quicklinks: Mutex<Vec<Quicklink>>,
        notes: Mutex<Vec<Note>>,
        overrides: Mutex<HashMap<String, CommandOverride>>,
        themes: Mutex<Vec<Theme>>,
    }

    impl StoreBackend for TestStore {
        fn read_quicklinks(&self) -> Result<Vec<Quicklink>, String> {
            Ok(self.quicklinks.lock().unwrap().clone())
        }
        fn write_quicklinks(&self, quicklinks: &[Quicklink]) -> Result<(), String> {
            *self.quicklinks.lock().unwrap() = quicklinks.to_vec();
            Ok(())
        }
        fn read_notes(&self) -> Result<Vec<Note>, String> {
            Ok(self.notes.lock().unwrap().clone())
        }
        fn write_notes(&self, notes: &[Note]) -> Result<(), String> {
            *self.notes.lock().unwrap() = notes.to_vec();
            Ok(())
        }
        fn read_overrides(&self) -> Result<HashMap<String, CommandOverride>, String> {
            Ok(self.overrides.lock().unwrap().clone())
        }
        fn write_overrides(
            &self,
            overrides: &HashMap<String, CommandOverride>,
        ) -> Result<(), String> {
            *self.overrides.lock().unwrap() = overrides.clone();
            Ok(())
        }
        fn read_themes(&self) -> Result<Vec<Theme>, String> {
            Ok(self.themes.lock().unwrap().clone())
        }
        fn data_dir(&self) -> Result<String, String> {
            Ok("C:/synthetic/data".into())
        }
    }

    struct TestScripts;
    impl ScriptBackend for TestScripts {
        fn list_scripts(&self, _: &str) -> Result<Vec<commandeer_services::ScriptInfo>, String> {
            Ok(Vec::new())
        }
        fn run_script(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn run_script_capture(&self, _: &str) -> Result<String, String> {
            Ok(String::new())
        }
        fn reveal_path(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
    }

    struct TestPreferences(Mutex<FeatureFlags>);
    impl TestPreferences {
        fn new() -> Self {
            Self(Mutex::new(FeatureFlags::default()))
        }
    }
    impl PreferenceBackend for TestPreferences {
        fn read_features(&self) -> Result<FeatureFlags, String> {
            Ok(*self.0.lock().unwrap())
        }
        fn set_feature(&self, feature: FeatureToggle, enabled: bool) -> Result<(), String> {
            self.0.lock().unwrap().set(feature, enabled);
            Ok(())
        }
    }

    struct TestAutostart(Mutex<bool>);
    impl AutostartBackend for TestAutostart {
        fn get_autostart(&self) -> Result<bool, String> {
            Ok(*self.0.lock().unwrap())
        }
        fn set_autostart(&self, enabled: bool) -> Result<(), String> {
            *self.0.lock().unwrap() = enabled;
            Ok(())
        }
    }

    struct TestApps {
        apps: Mutex<Vec<AppInfo>>,
        calls: Mutex<u32>,
    }
    impl AppsBackend for TestApps {
        fn list_apps(&self) -> Result<Vec<AppInfo>, String> {
            *self.calls.lock().unwrap() += 1;
            Ok(self.apps.lock().unwrap().clone())
        }
        fn run_app(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
    }

    struct TestShell;
    impl ShellBackend for TestShell {
        fn open_url(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn open_path(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn reveal_path(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
    }

    struct TestBookmarks(Vec<Bookmark>);
    impl BookmarkBackend for TestBookmarks {
        fn list_bookmarks(&self) -> Result<Vec<Bookmark>, String> {
            Ok(self.0.clone())
        }
    }

    struct TestClipboard {
        error: Option<String>,
    }
    impl ClipboardBackend for TestClipboard {
        fn read_history(&self) -> Result<Vec<ClipboardItem>, String> {
            if let Some(error) = &self.error {
                Err(error.clone())
            } else {
                Ok(Vec::new())
            }
        }
        fn clear_history(&self) -> Result<(), String> {
            Ok(())
        }
        fn copy_text(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
    }

    struct TestProcesses {
        list_error: Option<String>,
        processes: Vec<ProcessInfo>,
    }
    impl ProcessBackend for TestProcesses {
        fn list_processes(&self) -> Result<Vec<ProcessInfo>, String> {
            match &self.list_error {
                Some(error) => Err(error.clone()),
                None => Ok(self.processes.clone()),
            }
        }
        fn snapshot_processes(&self) -> Vec<ProcessInfo> {
            self.processes.clone()
        }
        fn kill_process(&self, _: u32) -> Result<(), String> {
            Ok(())
        }
    }

    struct TestAudio;
    impl AudioBackend for TestAudio {
        fn list_devices(&self) -> Result<Vec<AudioDevice>, String> {
            Ok(Vec::new())
        }
        fn get_volume(&self, _: Option<&str>) -> Result<f64, String> {
            Ok(0.5)
        }
        fn set_volume(&self, _: f64, _: Option<&str>) -> Result<(), String> {
            Ok(())
        }
        fn toggle_mute(&self, _: Option<&str>) -> Result<bool, String> {
            Ok(false)
        }
    }

    struct TestMonitors;
    impl MonitorBackend for TestMonitors {
        fn cached_monitor_inputs(&self) -> Result<Vec<MonitorInputs>, String> {
            Ok(Vec::new())
        }
        fn list_monitor_inputs(&self) -> Result<Vec<MonitorInputs>, String> {
            Ok(Vec::new())
        }
        fn set_monitor_input(&self, _: &str, _: u8) -> Result<(), String> {
            Ok(())
        }
    }

    struct TestWindows;
    impl WindowsSettingsBackend for TestWindows {
        fn set_dark_mode(&self, _: bool) -> Result<(), String> {
            Ok(())
        }
        fn set_window_drag(&self, _: bool) -> Result<(), String> {
            Ok(())
        }
        fn set_per_monitor_alt_tab(&self, _: bool) -> Result<(), String> {
            Ok(())
        }
    }

    struct TestRates;
    impl RatesBackend for TestRates {
        fn get_rates(&self) -> Result<CurrencyRates, String> {
            Err("rates unavailable".into())
        }
    }

    struct TestFiles;
    impl FileSearchBackend for TestFiles {
        fn indexed(&self, _: &str) -> Option<Result<Vec<PaletteItem>, String>> {
            None
        }
        fn global(&self, _: &str) -> Result<Vec<PaletteItem>, String> {
            Ok(Vec::new())
        }
        fn capture_folder(&self, _: Option<isize>) {}
        fn list_folder(&self) -> Result<Vec<PaletteItem>, String> {
            Err("No File Explorer folder is focused".into())
        }
    }

    fn services(
        root: &std::path::Path,
        clock: Arc<TestClock>,
        config: Arc<TestConfig>,
        apps: Arc<TestApps>,
        processes: Arc<TestProcesses>,
    ) -> (
        HostServices,
        Arc<TestStore>,
        Arc<TestPreferences>,
        Arc<TestClipboard>,
    ) {
        let store = Arc::new(TestStore::default());
        store
            .quicklinks
            .lock()
            .unwrap()
            .extend(default_quicklinks());
        let preferences = Arc::new(TestPreferences::new());
        let clipboard = Arc::new(TestClipboard { error: None });
        let services = HostServices {
            paths: AppPaths::isolated(root),
            config,
            store: store.clone(),
            scripts: Arc::new(TestScripts),
            preferences: preferences.clone(),
            autostart: Arc::new(TestAutostart(Mutex::new(false))),
            apps,
            shell: Arc::new(TestShell),
            bookmarks: Arc::new(TestBookmarks(Vec::new())),
            clipboard: clipboard.clone(),
            processes,
            audio: Arc::new(TestAudio),
            monitors: Arc::new(TestMonitors),
            windows: Arc::new(TestWindows),
            rates: Arc::new(TestRates),
            files: Arc::new(TestFiles),
            clock,
        };
        (services, store, preferences, clipboard)
    }

    fn new_host(
        services: HostServices,
        ui_tx: Sender<UiRequest>,
    ) -> (NativeHost, async_channel::Receiver<EngineEvent>) {
        let (events_tx, events_rx) = async_channel::unbounded();
        (NativeHost::new(services, ui_tx, events_tx), events_rx)
    }

    #[test]
    fn app_cache_cold_start_serves_disk_cache_and_refreshes_in_background() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::isolated(dir.path());
        std::fs::create_dir_all(&paths.data_dir).unwrap();
        let cached = vec![AppInfo::new("Cached App", "C:/cached.lnk")];
        std::fs::write(
            paths.data_dir.join(APPS_CACHE_FILE),
            serde_json::to_string(&CachedApps {
                apps: cached.clone(),
            })
            .unwrap(),
        )
        .unwrap();

        let clock = Arc::new(TestClock(Mutex::new(1_000)));
        let config = Arc::new(TestConfig::new());
        let fresh = vec![AppInfo::new("Fresh App", "C:/fresh.lnk")];
        let apps = Arc::new(TestApps {
            apps: Mutex::new(fresh.clone()),
            calls: Mutex::new(0),
        });
        let processes = Arc::new(TestProcesses {
            list_error: None,
            processes: Vec::new(),
        });
        let (services, _store, _prefs, _clip) = services(
            dir.path(),
            clock.clone(),
            config,
            apps.clone(),
            processes.clone(),
        );
        let (ui_tx, ui_rx) = async_channel::unbounded::<UiRequest>();
        let (mut host, _events_rx) = new_host(services, ui_tx);

        // Cold start serves cached list at once and spawns a background refresh.
        let first = host.handle(HostRequest::ListApps).unwrap();
        assert_eq!(first, HostResponse::Apps(cached.clone()));
        // Wait for the background refresh to update the cache.
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let second = host.handle(HostRequest::ListApps).unwrap();
            if second == HostResponse::Apps(fresh.clone()) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "background app refresh did not complete"
            );
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(*apps.calls.lock().unwrap(), 1);
        // Changed list triggers a RefreshCommands UI notification.
        let deadline = Instant::now() + Duration::from_secs(2);
        let request = loop {
            match ui_rx.try_recv() {
                Ok(request) => break request,
                Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
                Err(_) => panic!("refresh request missing"),
            }
        };
        match request {
            UiRequest::RefreshCommands { reply } => {
                let _ = reply.send(());
            }
            other => panic!("unexpected UI request: {other:?}"),
        }
    }

    #[test]
    fn app_cache_without_disk_cache_blocks_once_and_then_uses_ttl() {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(TestClock(Mutex::new(10_000)));
        let config = Arc::new(TestConfig::new());
        let apps = Arc::new(TestApps {
            apps: Mutex::new(vec![AppInfo::new("A", "C:/a.lnk")]),
            calls: Mutex::new(0),
        });
        let processes = Arc::new(TestProcesses {
            list_error: None,
            processes: Vec::new(),
        });
        let (services, _store, _prefs, _clip) =
            services(dir.path(), clock.clone(), config, apps.clone(), processes);
        let (ui_tx, _ui_rx) = async_channel::unbounded::<UiRequest>();
        let (mut host, _events_rx) = new_host(services, ui_tx);
        let first = host.handle(HostRequest::ListApps).unwrap();
        assert_eq!(
            first,
            HostResponse::Apps(vec![AppInfo::new("A", "C:/a.lnk")])
        );
        assert_eq!(*apps.calls.lock().unwrap(), 1);
        assert!(host.paths().data_dir.join(APPS_CACHE_FILE).exists());
        // Within TTL no background refresh happens.
        let _ = host.handle(HostRequest::ListApps).unwrap();
        thread::sleep(Duration::from_millis(20));
        assert_eq!(*apps.calls.lock().unwrap(), 1);
        // Past TTL returns cached immediately and refreshes in the background.
        clock.advance(APP_LAUNCHER_TTL_MS + 1);
        let cached = host.handle(HostRequest::ListApps).unwrap();
        assert_eq!(
            cached,
            HostResponse::Apps(vec![AppInfo::new("A", "C:/a.lnk")])
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        while *apps.calls.lock().unwrap() < 2 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(*apps.calls.lock().unwrap(), 2);
    }

    #[test]
    fn running_apps_never_block_and_match_windows_names() {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(TestClock(Mutex::new(0)));
        let config = Arc::new(TestConfig::new());
        let app_list = vec![
            AppInfo::new("Windows Terminal", "C:/wt.lnk"),
            AppInfo::new("Notepad", "C:/notepad.lnk"),
        ];
        let apps = Arc::new(TestApps {
            apps: Mutex::new(app_list.clone()),
            calls: Mutex::new(0),
        });
        let processes = Arc::new(TestProcesses {
            list_error: None,
            processes: vec![ProcessInfo {
                pid: 1,
                name: "WindowsTerminal.exe".into(),
                memory_bytes: 0,
                exe_path: None,
            }],
        });
        let (services, _store, _prefs, _clip) =
            services(dir.path(), clock, config, apps, processes);
        let (ui_tx, ui_rx) = async_channel::unbounded::<UiRequest>();
        let (mut host, _events_rx) = new_host(services, ui_tx);
        // Prime the disk/apps cache (blocks once, no cache yet).
        let _ = host.handle(HostRequest::ListApps).unwrap();
        let immediate = host.handle(HostRequest::RunningAppPaths).unwrap();
        assert_eq!(immediate, HostResponse::Paths(Vec::new()));
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let response = host.handle(HostRequest::RunningAppPaths).unwrap();
            if response == HostResponse::Paths(vec!["C:/wt.lnk".into()]) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "running app refresh did not complete"
            );
            thread::sleep(Duration::from_millis(5));
        }
        // Changed running set triggered a refresh notification.
        match ui_rx.try_recv() {
            Ok(UiRequest::RefreshCommands { reply }) => {
                let _ = reply.send(());
            }
            Ok(other) => panic!("unexpected request {other:?}"),
            Err(_) => {}
        }
    }

    #[test]
    fn debounced_config_write_flushes_newest_snapshot_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(TestClock(Mutex::new(0)));
        let config = Arc::new(TestConfig::new());
        let apps = Arc::new(TestApps {
            apps: Mutex::new(Vec::new()),
            calls: Mutex::new(0),
        });
        let processes = Arc::new(TestProcesses {
            list_error: None,
            processes: Vec::new(),
        });
        let (services, _store, _prefs, _clip) =
            services(dir.path(), clock, config.clone(), apps, processes);
        let (ui_tx, _ui_rx) = async_channel::unbounded::<UiRequest>();
        let (mut host, _events_rx) = new_host(services, ui_tx);
        let mut first = config.config.lock().unwrap().clone();
        first.theme = Some("Light".into());
        let mut second = first.clone();
        second.theme = Some("Nord".into());
        host.handle(HostRequest::ScheduleConfigWrite {
            snapshot: first,
            delay_ms: 5_000,
        })
        .unwrap();
        assert!(config.writes.lock().unwrap().is_empty());
        host.handle(HostRequest::ScheduleConfigWrite {
            snapshot: second.clone(),
            delay_ms: 5_000,
        })
        .unwrap();
        drop(host);
        let writes = config.writes.lock().unwrap();
        assert!(
            !writes.is_empty(),
            "pending config snapshot was not flushed on drop"
        );
        assert_eq!(writes.last().unwrap().theme.as_deref(), Some("Nord"));
        assert_eq!(writes.last().unwrap(), &second);
    }

    #[test]
    fn flush_config_writes_writes_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(TestClock(Mutex::new(0)));
        let config = Arc::new(TestConfig::new());
        let apps = Arc::new(TestApps {
            apps: Mutex::new(Vec::new()),
            calls: Mutex::new(0),
        });
        let processes = Arc::new(TestProcesses {
            list_error: None,
            processes: Vec::new(),
        });
        let (services, _store, _prefs, _clip) =
            services(dir.path(), clock, config.clone(), apps, processes);
        let (ui_tx, _ui_rx) = async_channel::unbounded::<UiRequest>();
        let (mut host, _events_rx) = new_host(services, ui_tx);
        let mut snapshot = config.config.lock().unwrap().clone();
        snapshot.theme = Some("Dracula".into());
        host.handle(HostRequest::ScheduleConfigWrite {
            snapshot: snapshot.clone(),
            delay_ms: 60_000,
        })
        .unwrap();
        assert!(config.writes.lock().unwrap().is_empty());
        host.handle(HostRequest::FlushConfigWrites).unwrap();
        assert_eq!(config.writes.lock().unwrap().last(), Some(&snapshot));
    }

    #[test]
    fn dropped_ui_receiver_errors_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(TestClock(Mutex::new(0)));
        let config = Arc::new(TestConfig::new());
        let apps = Arc::new(TestApps {
            apps: Mutex::new(Vec::new()),
            calls: Mutex::new(0),
        });
        let processes = Arc::new(TestProcesses {
            list_error: None,
            processes: Vec::new(),
        });
        let (services, _store, _prefs, _clip) =
            services(dir.path(), clock, config, apps, processes);
        let (ui_tx, ui_rx) = async_channel::unbounded::<UiRequest>();
        let (mut host, events_rx) = new_host(services, ui_tx);
        drop(ui_rx);
        let error = host
            .handle(HostRequest::SetGlobalHotkey {
                hotkey: "Ctrl+Space".into(),
                game_hotkey: "Alt+Space".into(),
                game_mode: false,
            })
            .unwrap_err();
        assert!(!error.is_empty());
        let error = host
            .handle(HostRequest::PreviewTheme {
                name: "Light".into(),
            })
            .unwrap_err();
        assert!(!error.is_empty());
        drop(events_rx);
        let error = host
            .handle(HostRequest::Confirm(ConfirmOptions {
                message: "Delete?".into(),
                ..ConfirmOptions::default()
            }))
            .unwrap_err();
        assert!(!error.is_empty());
    }

    #[test]
    fn injected_errors_pass_through_with_reference_strings() {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(TestClock(Mutex::new(0)));
        let config = Arc::new(TestConfig::new());
        let apps = Arc::new(TestApps {
            apps: Mutex::new(Vec::new()),
            calls: Mutex::new(0),
        });
        let processes = Arc::new(TestProcesses {
            list_error: Some("could not open process 42: denied".into()),
            processes: Vec::new(),
        });
        let (mut services, _store, _prefs, _clip) =
            services(dir.path(), clock, config, apps, processes);
        services.clipboard = Arc::new(TestClipboard {
            error: Some("clipboard db error".into()),
        });
        let (ui_tx, _ui_rx) = async_channel::unbounded::<UiRequest>();
        let (mut host, _events_rx) = new_host(services, ui_tx);
        assert_eq!(
            host.handle(HostRequest::ListProcesses).unwrap_err(),
            "could not open process 42: denied"
        );
        assert_eq!(
            host.handle(HostRequest::ReadClipboardHistory).unwrap_err(),
            "clipboard db error"
        );
        assert_eq!(
            host.handle(HostRequest::GetRates).unwrap_err(),
            "rates unavailable"
        );
    }
}
