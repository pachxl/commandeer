use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use commandeer_core::palette::{
    ActivationSnapshot, CommandSource, Effect, ItemId, Key, KeyEvent, OperationOutcome,
    PaletteAction, PaletteItem, PaletteState, RequestId, StepId, StepInstanceId, StepKind,
    initial_state,
};
use commandeer_core::perf::{self, Mark};
use commandeer_core::ranking::{FrecencyEntry, FrecencyStore};
use commandeer_files::Bookmark;
use commandeer_providers::{
    AppInfo, AudioDevice, ClipboardItem, FeatureFlags, FeatureToggle, MonitorInputs, ProcessInfo,
    ProviderCommand, ToastTone,
};
use commandeer_services::{
    AppConfig, AppPaths, CommandOverride, Note, Quicklink, ScriptInfo, Theme, default_quicklinks,
};
use commandeer_tools::CurrencyRates;

use crate::catalog::Catalog;
use crate::engine::{Engine, EngineEvent};
use crate::host::{NativeHost, UiReply, UiRequest};
use crate::services::*;

// ── Synthetic service implementations ──────────────────────────────────────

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
    fn write_overrides(&self, overrides: &HashMap<String, CommandOverride>) -> Result<(), String> {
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

struct TestScripts {
    scripts: Mutex<Vec<ScriptInfo>>,
    captures: Mutex<HashMap<String, String>>,
    capture_calls: Mutex<Vec<String>>,
    run_calls: Mutex<Vec<String>>,
    block_first: AtomicBool,
    first_entered: Mutex<bool>,
    first_release: Mutex<bool>,
    cv: Condvar,
}

impl Default for TestScripts {
    fn default() -> Self {
        Self {
            scripts: Mutex::new(Vec::new()),
            captures: Mutex::new(HashMap::new()),
            capture_calls: Mutex::new(Vec::new()),
            run_calls: Mutex::new(Vec::new()),
            block_first: AtomicBool::new(false),
            first_entered: Mutex::new(false),
            first_release: Mutex::new(false),
            cv: Condvar::new(),
        }
    }
}

impl TestScripts {
    fn wait_until_first_entered(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let mut entered = self.first_entered.lock().unwrap();
        while !*entered {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                panic!("first script capture did not start");
            }
            let (guard, _) = self.cv.wait_timeout(entered, remaining).unwrap();
            entered = guard;
        }
    }

    fn release_first(&self) {
        *self.first_release.lock().unwrap() = true;
        self.cv.notify_all();
    }
}

impl ScriptBackend for TestScripts {
    fn list_scripts(&self, _: &str) -> Result<Vec<ScriptInfo>, String> {
        Ok(self.scripts.lock().unwrap().clone())
    }
    fn run_script(&self, path: &str) -> Result<(), String> {
        self.run_calls.lock().unwrap().push(path.to_string());
        Ok(())
    }
    fn run_script_capture(&self, path: &str) -> Result<String, String> {
        let index = {
            let mut calls = self.capture_calls.lock().unwrap();
            calls.push(path.to_string());
            calls.len() - 1
        };
        if index == 0 && self.block_first.load(Ordering::SeqCst) {
            *self.first_entered.lock().unwrap() = true;
            self.cv.notify_all();
            let mut release = self.first_release.lock().unwrap();
            while !*release {
                release = self.cv.wait(release).unwrap();
            }
        }
        self.captures
            .lock()
            .unwrap()
            .get(path)
            .cloned()
            .ok_or_else(|| "no script output".to_string())
    }
    fn reveal_path(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

struct TestPrefs {
    features: Mutex<FeatureFlags>,
    suppressed: Mutex<Vec<String>>,
    uses: Mutex<Vec<(String, bool, f64)>>,
    lasts: Mutex<Vec<String>>,
    frecency: Mutex<FrecencyStore>,
}

impl TestPrefs {
    fn new() -> Self {
        Self {
            features: Mutex::new(FeatureFlags::default()),
            suppressed: Mutex::new(Vec::new()),
            uses: Mutex::new(Vec::new()),
            lasts: Mutex::new(Vec::new()),
            frecency: Mutex::new(FrecencyStore::new()),
        }
    }
}

impl PreferenceBackend for TestPrefs {
    fn read_features(&self) -> Result<FeatureFlags, String> {
        Ok(*self.features.lock().unwrap())
    }
    fn set_feature(&self, feature: FeatureToggle, enabled: bool) -> Result<(), String> {
        self.features.lock().unwrap().set(feature, enabled);
        Ok(())
    }
    fn suppressed_confirms(&self) -> Result<Vec<String>, String> {
        Ok(self.suppressed.lock().unwrap().clone())
    }
    fn suppress_confirm(&self, key: &str) -> Result<(), String> {
        self.suppressed.lock().unwrap().push(key.to_string());
        Ok(())
    }
    fn frecency(&self) -> Result<FrecencyStore, String> {
        Ok(self.frecency.lock().unwrap().clone())
    }
    fn last_command(&self) -> Result<Option<String>, String> {
        Ok(self.lasts.lock().unwrap().last().cloned())
    }
    fn record_use(&self, id: &str, last: bool, now_ms: f64) -> Result<(), String> {
        self.uses
            .lock()
            .unwrap()
            .push((id.to_string(), last, now_ms));
        Ok(())
    }
    fn record_last_command(&self, id: &str) -> Result<(), String> {
        self.lasts.lock().unwrap().push(id.to_string());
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
    run_calls: Mutex<Vec<String>>,
}
impl AppsBackend for TestApps {
    fn list_apps(&self) -> Result<Vec<AppInfo>, String> {
        Ok(self.apps.lock().unwrap().clone())
    }
    fn run_app(&self, path: &str) -> Result<(), String> {
        self.run_calls.lock().unwrap().push(path.to_string());
        Ok(())
    }
}

#[derive(Default)]
struct TestShell {
    opened_urls: Mutex<Vec<String>>,
    opened_paths: Mutex<Vec<String>>,
}
impl ShellBackend for TestShell {
    fn open_url(&self, url: &str) -> Result<(), String> {
        self.opened_urls.lock().unwrap().push(url.to_string());
        Ok(())
    }
    fn open_path(&self, path: &str) -> Result<(), String> {
        self.opened_paths.lock().unwrap().push(path.to_string());
        Ok(())
    }
    fn reveal_path(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

struct TestBookmarks(Mutex<Vec<Bookmark>>);
impl BookmarkBackend for TestBookmarks {
    fn list_bookmarks(&self) -> Result<Vec<Bookmark>, String> {
        Ok(self.0.lock().unwrap().clone())
    }
}

#[derive(Default)]
struct TestClipboard {
    copied: Mutex<Vec<String>>,
    cleared: AtomicBool,
}
impl ClipboardBackend for TestClipboard {
    fn read_history(&self) -> Result<Vec<ClipboardItem>, String> {
        Ok(Vec::new())
    }
    fn clear_history(&self) -> Result<(), String> {
        self.cleared.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn copy_text(&self, text: &str) -> Result<(), String> {
        self.copied.lock().unwrap().push(text.to_string());
        Ok(())
    }
}

struct TestProcesses {
    processes: Mutex<Vec<ProcessInfo>>,
    block_first: AtomicBool,
    calls: AtomicUsize,
    entered_first: Mutex<bool>,
    release_first: Mutex<bool>,
    cv: Condvar,
}

impl TestProcesses {
    fn new(processes: Vec<ProcessInfo>) -> Self {
        Self {
            processes: Mutex::new(processes),
            block_first: AtomicBool::new(false),
            calls: AtomicUsize::new(0),
            entered_first: Mutex::new(false),
            release_first: Mutex::new(false),
            cv: Condvar::new(),
        }
    }

    fn wait_until_first_entered(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let mut entered = self.entered_first.lock().unwrap();
        while !*entered {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                panic!("first process list call did not start");
            }
            let (guard, _) = self.cv.wait_timeout(entered, remaining).unwrap();
            entered = guard;
        }
    }

    fn release_first(&self) {
        *self.release_first.lock().unwrap() = true;
        self.cv.notify_all();
    }
}

impl ProcessBackend for TestProcesses {
    fn list_processes(&self) -> Result<Vec<ProcessInfo>, String> {
        let index = self.calls.fetch_add(1, Ordering::SeqCst);
        if index == 0 && self.block_first.load(Ordering::SeqCst) {
            *self.entered_first.lock().unwrap() = true;
            self.cv.notify_all();
            let mut release = self.release_first.lock().unwrap();
            while !*release {
                release = self.cv.wait(release).unwrap();
            }
        }
        Ok(self.processes.lock().unwrap().clone())
    }
    fn snapshot_processes(&self) -> Vec<ProcessInfo> {
        self.processes.lock().unwrap().clone()
    }
    fn kill_process(&self, _: u32) -> Result<(), String> {
        Ok(())
    }
}

struct TestAudio {
    devices: Mutex<Vec<AudioDevice>>,
    volume: Mutex<f64>,
    levels: Mutex<Vec<f64>>,
    block_first: AtomicBool,
    calls: AtomicUsize,
    entered_first: Mutex<bool>,
    release_first: Mutex<bool>,
    cv: Condvar,
}
impl TestAudio {
    fn new(devices: Vec<AudioDevice>, volume: f64) -> Self {
        Self {
            devices: Mutex::new(devices),
            volume: Mutex::new(volume),
            levels: Mutex::new(Vec::new()),
            block_first: AtomicBool::new(false),
            calls: AtomicUsize::new(0),
            entered_first: Mutex::new(false),
            release_first: Mutex::new(false),
            cv: Condvar::new(),
        }
    }
    fn wait_until_first_entered(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let mut entered = self.entered_first.lock().unwrap();
        while !*entered {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                panic!("first set_volume call did not start");
            }
            let (guard, _) = self.cv.wait_timeout(entered, remaining).unwrap();
            entered = guard;
        }
    }
    fn release_first(&self) {
        *self.release_first.lock().unwrap() = true;
        self.cv.notify_all();
    }
    fn wait_for_level(&self, expected_last: f64, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let mut levels = self.levels.lock().unwrap();
        while levels.last().copied() != Some(expected_last) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                panic!("final volume not delivered: {levels:?}");
            }
            let (guard, _) = self.cv.wait_timeout(levels, remaining).unwrap();
            levels = guard;
        }
    }
}
impl AudioBackend for TestAudio {
    fn list_devices(&self) -> Result<Vec<AudioDevice>, String> {
        Ok(self.devices.lock().unwrap().clone())
    }
    fn get_volume(&self, _: Option<&str>) -> Result<f64, String> {
        Ok(*self.volume.lock().unwrap())
    }
    fn set_volume(&self, level: f64, _: Option<&str>) -> Result<(), String> {
        let index = self.calls.fetch_add(1, Ordering::SeqCst);
        if index == 0 && self.block_first.load(Ordering::SeqCst) {
            *self.entered_first.lock().unwrap() = true;
            self.cv.notify_all();
            let mut release = self.release_first.lock().unwrap();
            while !*release {
                release = self.cv.wait(release).unwrap();
            }
        }
        self.levels.lock().unwrap().push(level);
        self.cv.notify_all();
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

struct TestClock(Mutex<u64>);
impl Clock for TestClock {
    fn now_ms(&self) -> u64 {
        *self.0.lock().unwrap()
    }
}

struct World {
    _dir: tempfile::TempDir,
    config: Arc<TestConfig>,
    store: Arc<TestStore>,
    scripts: Arc<TestScripts>,
    prefs: Arc<TestPrefs>,
    apps: Arc<TestApps>,
    shell: Arc<TestShell>,
    clipboard: Arc<TestClipboard>,
    processes: Arc<TestProcesses>,
    audio: Arc<TestAudio>,
    autostart: Arc<TestAutostart>,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(TestStore::default());
        store
            .quicklinks
            .lock()
            .unwrap()
            .extend(default_quicklinks());
        Self {
            _dir: dir,
            config: Arc::new(TestConfig::new()),
            store,
            scripts: Arc::new(TestScripts::default()),
            prefs: Arc::new(TestPrefs::new()),
            apps: Arc::new(TestApps {
                apps: Mutex::new(Vec::new()),
                run_calls: Mutex::new(Vec::new()),
            }),
            shell: Arc::new(TestShell::default()),
            clipboard: Arc::new(TestClipboard::default()),
            processes: Arc::new(TestProcesses::new(Vec::new())),
            audio: Arc::new(TestAudio::new(Vec::new(), 0.5)),
            autostart: Arc::new(TestAutostart(Mutex::new(false))),
        }
    }

    fn services(&self) -> HostServices {
        HostServices {
            paths: AppPaths::isolated(self._dir.path()),
            config: self.config.clone(),
            store: self.store.clone(),
            scripts: self.scripts.clone(),
            preferences: self.prefs.clone(),
            autostart: self.autostart.clone(),
            apps: self.apps.clone(),
            shell: self.shell.clone(),
            bookmarks: Arc::new(TestBookmarks(Mutex::new(Vec::new()))),
            clipboard: self.clipboard.clone(),
            processes: self.processes.clone(),
            audio: self.audio.clone(),
            monitors: Arc::new(TestMonitors),
            windows: Arc::new(TestWindows),
            rates: Arc::new(TestRates),
            files: Arc::new(TestFiles),
            clock: Arc::new(TestClock(Mutex::new(1_000_000))),
        }
    }
}

fn describe_ui(request: &UiRequest) -> String {
    match request {
        UiRequest::SetGlobalHotkey { .. } => "SetGlobalHotkey".into(),
        UiRequest::SetScreenshotHotkey { .. } => "SetScreenshotHotkey".into(),
        UiRequest::SetCommandHotkey { command_id, .. } => format!("SetCommandHotkey:{command_id}"),
        UiRequest::SetGameMode { .. } => "SetGameMode".into(),
        UiRequest::SetUserThemes { themes, .. } => format!("SetUserThemes:{}", themes.len()),
        UiRequest::PreviewTheme { name, .. } => format!("PreviewTheme:{name}"),
        UiRequest::ApplyTheme { name, .. } => format!("ApplyTheme:{name}"),
        UiRequest::ApplyThemeByName { name, .. } => format!("ApplyThemeByName:{name:?}"),
        UiRequest::ApplyStyle { style, .. } => format!("ApplyStyle:{style:?}"),
        UiRequest::SetWindowTransparency { transparency, .. } => {
            format!("SetWindowTransparency:{transparency}")
        }
        UiRequest::SetPaletteScale { scale, .. } => format!("SetPaletteScale:{scale}"),
        UiRequest::HidePalette { .. } => "HidePalette".into(),
        UiRequest::Toast { message, tone, .. } => format!("Toast:{message:?}:{tone:?}"),
        UiRequest::ShowHud { message, .. } => format!("ShowHud:{message}"),
        UiRequest::StartScreenshot { .. } => "StartScreenshot".into(),
        UiRequest::ReloadCurrentStep { .. } => "ReloadCurrentStep".into(),
        UiRequest::RefreshCommands { .. } => "RefreshCommands".into(),
        UiRequest::PasteToPrevious { .. } => "PasteToPrevious".into(),
        UiRequest::SystemAction { action, .. } => format!("SystemAction:{}", action.as_str()),
    }
}

fn reply_ui(request: UiRequest, accept: bool) {
    match request {
        UiRequest::PasteToPrevious { reply, .. } => {
            let _ = reply.send(accept);
        }
        UiRequest::SetGlobalHotkey { reply, .. }
        | UiRequest::SetScreenshotHotkey { reply, .. }
        | UiRequest::SetCommandHotkey { reply, .. }
        | UiRequest::SetGameMode { reply, .. }
        | UiRequest::SetUserThemes { reply, .. }
        | UiRequest::PreviewTheme { reply, .. }
        | UiRequest::ApplyTheme { reply, .. }
        | UiRequest::ApplyThemeByName { reply, .. }
        | UiRequest::ApplyStyle { reply, .. }
        | UiRequest::SetWindowTransparency { reply, .. }
        | UiRequest::SetPaletteScale { reply, .. }
        | UiRequest::HidePalette { reply }
        | UiRequest::Toast { reply, .. }
        | UiRequest::ShowHud { reply, .. }
        | UiRequest::StartScreenshot { reply, .. }
        | UiRequest::ReloadCurrentStep { reply }
        | UiRequest::RefreshCommands { reply }
        | UiRequest::SystemAction { reply, .. } => {
            let _ = reply.send(());
        }
    }
}

struct Harness {
    engine: Engine,
    rx: Receiver<EngineEvent>,
    state: PaletteState,
    ui_log: Vec<String>,
    held_ui: Vec<UiRequest>,
    hold_previews: bool,
    catalog_revision: u64,
    provider_completions: Vec<(RequestId, Result<usize, String>)>,
    operation_completions: Vec<(RequestId, OperationOutcome)>,
    inline_output_events: usize,
    slider_failures: Vec<String>,
    events_seen: usize,
}

impl Harness {
    fn new(services: HostServices) -> Self {
        let (engine, rx) = Engine::new(services);
        Self {
            engine,
            rx,
            state: initial_state(),
            ui_log: Vec::new(),
            held_ui: Vec::new(),
            hold_previews: false,
            catalog_revision: 0,
            provider_completions: Vec::new(),
            operation_completions: Vec::new(),
            inline_output_events: 0,
            slider_failures: Vec::new(),
            events_seen: 0,
        }
    }

    fn handle_event(&mut self, event: EngineEvent) {
        self.events_seen += 1;
        match event {
            EngineEvent::Action(action) => {
                match &action {
                    PaletteAction::CompleteProviderSearch { request, result } => {
                        self.provider_completions.push((
                            *request,
                            result.as_ref().map(Vec::len).map_err(Clone::clone),
                        ));
                    }
                    PaletteAction::CompleteOperation { request, outcome } => {
                        self.operation_completions.push((*request, outcome.clone()));
                    }
                    _ => {}
                }
                let effects = self.state.apply(action);
                self.engine.dispatch(effects, &self.state);
            }
            EngineEvent::UiRequest(request) => {
                self.ui_log.push(describe_ui(&request));
                let hold = match &request {
                    UiRequest::PreviewTheme { .. } => self.hold_previews,
                    _ => false,
                };
                if hold {
                    self.held_ui.push(request);
                } else {
                    reply_ui(request, true);
                }
            }
            EngineEvent::CatalogChanged { revision } => {
                self.catalog_revision = revision;
            }
            EngineEvent::InlineOutput { .. } => {
                self.inline_output_events += 1;
            }
            EngineEvent::SliderFailed { error, .. } => {
                self.slider_failures.push(error);
            }
            EngineEvent::FeaturesChanged(_) | EngineEvent::UsageChanged => {}
        }
    }

    fn pump_until(&mut self, timeout: Duration, mut predicate: impl FnMut(&Self) -> bool) {
        let deadline = Instant::now() + timeout;
        loop {
            while let Ok(event) = self.rx.try_recv() {
                self.handle_event(event);
            }
            if predicate(self) {
                return;
            }
            if Instant::now() >= deadline {
                panic!(
                    "timed out waiting for engine condition; ui={:?} held={}",
                    self.ui_log,
                    self.held_ui.len()
                );
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn pump_for(&mut self, duration: Duration) {
        let deadline = Instant::now() + duration;
        loop {
            while let Ok(event) = self.rx.try_recv() {
                self.handle_event(event);
            }
            if Instant::now() >= deadline {
                return;
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn dispatch(&self, effects: Vec<Effect>) {
        self.engine.dispatch(effects, &self.state);
    }

    fn wait_catalog(&mut self) {
        self.pump_until(Duration::from_secs(2), |h| h.catalog_revision > 0);
    }

    fn snapshot(&self) -> ActivationSnapshot {
        ActivationSnapshot {
            session: self.state.session_id,
            step_instance: self.state.current_step_instance(),
            query: self.state.query.clone(),
            selected_index: self.state.selected_index,
            item_id: None,
            view_generation: self.state.view_generation,
        }
    }

    fn push_root_step(&mut self, command_id: &str) {
        let snapshot = self.snapshot();
        self.dispatch(vec![Effect::CreateRootStep {
            snapshot,
            command_id: command_id.into(),
        }]);
    }

    fn reply_held(&mut self, index: usize, accept: bool) {
        let request = self.held_ui.remove(index);
        reply_ui(request, accept);
    }

    fn reply_held_preview(&mut self) -> String {
        let index = self
            .held_ui
            .iter()
            .position(|request| matches!(request, UiRequest::PreviewTheme { .. }))
            .expect("held preview");
        let name = match &self.held_ui[index] {
            UiRequest::PreviewTheme { name, .. } => name.clone(),
            _ => unreachable!(),
        };
        self.reply_held(index, true);
        name
    }
}

fn process(pid: u32, name: &str) -> ProcessInfo {
    ProcessInfo {
        pid,
        name: name.to_string(),
        memory_bytes: 1024 * 1024,
        exe_path: None,
    }
}

#[test]
fn blocked_confirm_does_not_delay_provider_search() {
    let world = World::new();
    let mut harness = Harness::new(world.services());
    harness.wait_catalog();

    let snapshot = harness.snapshot();
    harness.dispatch(vec![Effect::RunCommandAction {
        request: RequestId::new(1),
        snapshot,
        command_id: "clipboard:clear".into(),
        no_close: false,
    }]);
    harness.pump_until(Duration::from_secs(2), |h| {
        h.state.confirmation.pending.is_some()
    });

    let session = harness.state.session_id;
    // Pure calculator providers are served synchronously from the warmed
    // in-memory path, independent of the blocked confirmation operation.
    harness.dispatch(vec![Effect::SearchProviders {
        request: RequestId::new(2),
        session,
        query: "6*7".into(),
    }]);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.provider_completions
            .iter()
            .any(|(request, result)| *request == RequestId::new(2) && result.is_ok())
    });
    let (_, count) = harness
        .provider_completions
        .iter()
        .find(|(request, _)| *request == RequestId::new(2))
        .unwrap();
    assert_eq!(count.as_ref().map(|value| *value), Ok(2));
    assert!(
        harness
            .operation_completions
            .iter()
            .all(|(request, _)| *request != RequestId::new(1)),
        "blocked confirmation must not complete the action"
    );
    assert!(harness.state.confirmation.pending.is_some());

    harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::ResolveConfirm { accepted: false },
    );
    harness.pump_until(Duration::from_secs(2), |h| {
        h.operation_completions
            .iter()
            .any(|(request, _)| *request == RequestId::new(1))
    });
    assert!(!world.clipboard.cleared.load(Ordering::SeqCst));
}

#[test]
fn slow_process_enumeration_does_not_block_provider_search() {
    let world = World::new();
    world
        .processes
        .processes
        .lock()
        .unwrap()
        .push(process(7, "demo.exe"));
    // Block the initial background snapshot warm.
    world.processes.block_first.store(true, Ordering::SeqCst);
    let processes = world.processes.clone();
    let mut harness = Harness::new(world.services());
    harness.wait_catalog();
    processes.wait_until_first_entered(Duration::from_secs(2));

    let session = harness.state.session_id;
    harness.dispatch(vec![Effect::SearchProviders {
        request: RequestId::new(2),
        session,
        query: "6*7".into(),
    }]);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.provider_completions
            .iter()
            .any(|(request, result)| *request == RequestId::new(2) && result.is_ok())
    });
    let (_, count) = harness
        .provider_completions
        .iter()
        .find(|(request, _)| *request == RequestId::new(2))
        .unwrap();
    assert_eq!(count.as_ref().map(|value| *value), Ok(2));
    processes.release_first();
}

#[test]
fn slider_changes_coalesce_to_newest_and_always_deliver_final_value() {
    let world = World::new();
    *world.audio.devices.lock().unwrap() = vec![AudioDevice::new("dev", "Speakers", true)];
    *world.audio.volume.lock().unwrap() = 0.43;
    world.audio.block_first.store(true, Ordering::SeqCst);
    let audio = world.audio.clone();
    let mut harness = Harness::new(world.services());
    harness.wait_catalog();

    harness.push_root_step("volume:set");
    harness.pump_until(Duration::from_secs(2), |h| {
        !h.state
            .cached_items(&commandeer_core::palette::CacheKey::Step(StepId::from(
                "volume:devices",
            )))
            .is_empty()
    });
    assert_eq!(
        harness.state.current_step().unwrap().id.as_str(),
        "volume:devices"
    );

    let shown = harness.engine.view_model(&harness.state);
    assert!(
        harness
            .engine
            .handle_key(&mut harness.state, KeyEvent::new(Key::Enter), &shown)
            .handled
    );
    harness.pump_until(Duration::from_secs(2), |h| {
        h.state
            .current_step()
            .is_some_and(|step| step.id.as_str() == "volume:slider:dev")
            && h.state.slider_value == 43.0
    });

    let session = harness.state.session_id;
    let step_id = harness.state.current_step().unwrap().id.clone();
    let instance = harness.state.current_step_instance().unwrap();
    harness.dispatch(vec![Effect::SliderChanged {
        session,
        step_id: step_id.clone(),
        step_instance: instance,
        value: 10.0,
    }]);
    audio.wait_until_first_entered(Duration::from_secs(2));
    harness.dispatch(
        [20.0, 30.0, 40.0, 50.0]
            .into_iter()
            .map(|value| Effect::SliderChanged {
                session,
                step_id: step_id.clone(),
                step_instance: instance,
                value,
            })
            .collect(),
    );
    audio.release_first();
    audio.wait_for_level(0.5, Duration::from_secs(2));
    harness.pump_for(Duration::from_millis(20));
    let levels = audio.levels.lock().unwrap().clone();
    assert_eq!(levels.first().copied(), Some(0.1));
    assert_eq!(levels.last().copied(), Some(0.5));
    assert!(levels.windows(2).all(|pair| pair[0] <= pair[1]));
    assert!(harness.slider_failures.is_empty());
}

fn push_child_item(harness: &mut Harness, step_id: &str, item_id: &str) {
    let index = harness
        .state
        .cached_items(&commandeer_core::palette::CacheKey::Step(step_id.into()))
        .iter()
        .position(|item| item.id.as_str() == item_id)
        .expect("item exists");
    harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetSelection {
            index: index as i64,
        },
    );
    let shown = harness.engine.view_model(&harness.state);
    assert!(
        harness
            .engine
            .handle_key(&mut harness.state, KeyEvent::new(Key::Enter), &shown)
            .handled
    );
}

#[test]
fn theme_highlight_previews_latest_wins_and_revert_runs_strictly_after() {
    let world = World::new();
    let mut harness = Harness::new(world.services());
    harness.wait_catalog();

    harness.push_root_step("builtin:settings");
    harness.pump_until(Duration::from_secs(2), |h| {
        !h.state
            .cached_items(&commandeer_core::palette::CacheKey::Step(StepId::from(
                "settings:root",
            )))
            .is_empty()
    });
    push_child_item(&mut harness, "settings:root", "settings:choose-theme");
    harness.pump_until(Duration::from_secs(2), |h| {
        h.state
            .current_step()
            .is_some_and(|step| step.id.as_str() == "settings:choose-theme")
            && !h
                .state
                .cached_items(&commandeer_core::palette::CacheKey::Step(StepId::from(
                    "settings:choose-theme",
                )))
                .is_empty()
    });

    harness.hold_previews = true;
    harness
        .engine
        .apply_action(&mut harness.state, PaletteAction::SetSelection { index: 1 });
    harness.pump_until(Duration::from_secs(2), |h| {
        h.held_ui
            .iter()
            .any(|request| matches!(request, UiRequest::PreviewTheme { .. }))
    });
    let first = match harness.held_ui.first() {
        Some(UiRequest::PreviewTheme { name, .. }) => name.clone(),
        _ => panic!("expected held preview"),
    };
    assert_eq!(first, "Light");

    // While the first preview is held, selecting another row coalesces to the latest.
    harness
        .engine
        .apply_action(&mut harness.state, PaletteAction::SetSelection { index: 3 });
    harness.pump_for(Duration::from_millis(30));
    assert_eq!(
        harness
            .held_ui
            .iter()
            .filter(|request| matches!(request, UiRequest::PreviewTheme { .. }))
            .count(),
        1
    );
    assert_eq!(harness.reply_held_preview(), "Light");
    harness.pump_until(Duration::from_secs(2), |h| {
        h.held_ui
            .iter()
            .any(|request| matches!(request, UiRequest::PreviewTheme { .. }))
    });
    let latest = harness.reply_held_preview();
    assert_eq!(latest, "Nord");
    harness.pump_until(Duration::from_secs(2), |h| {
        h.ui_log.iter().any(|entry| entry.starts_with("ApplyStyle"))
    });

    harness.hold_previews = false;
    harness
        .engine
        .apply_action(&mut harness.state, PaletteAction::PopStep);
    harness.pump_until(Duration::from_secs(2), |h| {
        h.ui_log
            .iter()
            .any(|entry| entry.starts_with("ApplyThemeByName"))
    });
    harness.pump_for(Duration::from_millis(30));

    let previews: Vec<&String> = harness
        .ui_log
        .iter()
        .filter(|entry| entry.starts_with("PreviewTheme:"))
        .collect();
    assert_eq!(
        previews.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
        vec!["PreviewTheme:Light", "PreviewTheme:Nord"]
    );
    let last_preview = harness
        .ui_log
        .iter()
        .rposition(|entry| entry.starts_with("PreviewTheme:"))
        .unwrap();
    let revert = harness
        .ui_log
        .iter()
        .position(|entry| entry.starts_with("ApplyThemeByName"))
        .unwrap();
    assert!(revert > last_preview);
    assert!(
        harness.ui_log[revert..]
            .iter()
            .all(|entry| !entry.starts_with("PreviewTheme:"))
    );
}

#[test]
fn command_hotkey_runs_hidden_action_and_deep_link_pushes_navigation_step() {
    let world = World::new();
    world
        .apps
        .apps
        .lock()
        .unwrap()
        .push(AppInfo::new("Demo App", "C:/demo.lnk"));
    let mut harness = Harness::new(world.services());
    harness.wait_catalog();

    // Palette is hidden; trusted hotkey still launches the app and hides.
    harness.engine.command_hotkey("app:C:/demo.lnk");
    harness.pump_until(Duration::from_secs(2), |h| {
        world
            .apps
            .run_calls
            .lock()
            .unwrap()
            .iter()
            .any(|path| path == "C:/demo.lnk")
            && h.ui_log.iter().any(|entry| entry == "HidePalette")
    });
    harness.pump_until(Duration::from_secs(2), |_| {
        world
            .prefs
            .uses
            .lock()
            .unwrap()
            .iter()
            .any(|(id, _, _)| id == "app:C:/demo.lnk")
    });

    // External deep link resets and pushes the navigation step (not auto-run).
    harness.engine.deep_link("builtin:calculator");
    harness.pump_until(Duration::from_secs(2), |h| {
        h.state
            .current_step()
            .is_some_and(|step| step.id.as_str() == "calculator:input")
    });
    harness.pump_until(Duration::from_secs(2), |h| {
        h.state
            .cached_items(&commandeer_core::palette::CacheKey::Step(StepId::from(
                "calculator:input",
            )))
            .is_empty()
    });
}

#[test]
fn action_panel_submenu_and_pin_execute_through_engine() {
    let world = World::new();
    world
        .apps
        .apps
        .lock()
        .unwrap()
        .push(AppInfo::new("Demo App", "C:/demo.lnk"));
    let mut harness = Harness::new(world.services());
    harness.wait_catalog();

    // File action submenu: Copy… -> Copy Full Path.
    let file = PaletteItem {
        id: "file:C:/docs/report.txt".into(),
        label: "report.txt".into(),
        icon: "file".into(),
        source: Some(CommandSource::File),
        data: commandeer_core::palette::ItemPayload::Text("C:/docs/report.txt".into()),
        ..PaletteItem::default()
    };
    harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "@find report".into(),
        },
    );
    harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetItems {
            target: commandeer_core::palette::CacheKey::Global,
            items: vec![file.clone()],
            preserve_selection: false,
        },
    );
    harness.dispatch(vec![Effect::InvokeActionHandler {
        selected_item_id: Some(file.id.clone()),
        action_id: "copy-path".into(),
        menu_path: vec!["copy".into()],
    }]);
    harness.pump_until(Duration::from_secs(2), |h| {
        world
            .clipboard
            .copied
            .lock()
            .unwrap()
            .iter()
            .any(|text| text == "C:/docs/report.txt")
            && h.ui_log.iter().any(|entry| entry.starts_with("ShowHud"))
    });

    // Root command action: Pin writes overrides and refreshes engine state.
    harness
        .engine
        .apply_action(&mut harness.state, PaletteAction::Reset);
    harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "demo".into(),
        },
    );
    harness.pump_for(Duration::from_millis(220));
    harness
        .engine
        .apply_action(&mut harness.state, PaletteAction::SetSelection { index: 0 });
    let vm = harness.engine.view_model(&harness.state);
    let selected = vm.selected_item.expect("selected app row");
    assert_eq!(selected.id.as_str(), "app:C:/demo.lnk");
    harness.dispatch(vec![Effect::InvokeActionHandler {
        selected_item_id: Some(selected.id.clone()),
        action_id: "pin".into(),
        menu_path: Vec::new(),
    }]);
    harness.pump_until(Duration::from_secs(2), |h| {
        h.engine
            .overrides()
            .get("app:C:/demo.lnk")
            .and_then(|ov| ov.pinned)
            == Some(true)
    });
    assert!(harness.ui_log.iter().any(|entry| entry.contains("Pinned")));
}

struct CountingRates(std::sync::atomic::AtomicUsize);
impl RatesBackend for CountingRates {
    fn get_rates(&self) -> Result<CurrencyRates, String> {
        // The first load fails, as it does when the PC starts offline.
        match self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
            0 => Err("offline".into()),
            _ => Ok(CurrencyRates {
                base: "USD".into(),
                date: "2026-12-19".into(),
                rates: HashMap::new(),
            }),
        }
    }
}

#[test]
fn rates_retry_after_failure_and_reload_once_per_day() {
    let world = World::new();
    let rates = Arc::new(CountingRates(Default::default()));
    let clock = Arc::new(TestClock(Mutex::new(1_000_000)));
    let mut services = world.services();
    services.rates = rates.clone();
    services.clock = clock.clone();
    let mut harness = Harness::new(services);
    let calls = || rates.0.load(std::sync::atomic::Ordering::SeqCst);
    harness.pump_for(Duration::from_millis(100));
    assert_eq!(calls(), 1);
    assert!(harness.engine.rates().is_none());

    harness.engine.palette_shown(None);
    harness.pump_until(Duration::from_secs(2), |harness| {
        harness.engine.rates().is_some()
    });
    harness.engine.palette_shown(None);
    harness.pump_for(Duration::from_millis(100));
    assert_eq!(calls(), 2, "rates are loaded once per day");

    *clock.0.lock().unwrap() += 86_400_000;
    harness.engine.palette_shown(None);
    harness.pump_until(Duration::from_secs(2), |_| calls() == 3);
}

#[test]
fn prepare_palette_open_clears_folder_before_deferred_capture() {
    struct DeferredFiles {
        captures: Mutex<Vec<Option<isize>>>,
    }
    impl FileSearchBackend for DeferredFiles {
        fn indexed(&self, _: &str) -> Option<Result<Vec<PaletteItem>, String>> {
            None
        }
        fn global(&self, _: &str) -> Result<Vec<PaletteItem>, String> {
            Ok(Vec::new())
        }
        fn capture_folder(&self, hwnd: Option<isize>) {
            self.captures.lock().unwrap().push(hwnd);
        }
        fn list_folder(&self) -> Result<Vec<PaletteItem>, String> {
            Err("No File Explorer folder is focused".into())
        }
    }
    let world = World::new();
    let files = Arc::new(DeferredFiles {
        captures: Mutex::new(Vec::new()),
    });
    let mut services = world.services();
    services.files = files.clone();
    let harness = Harness::new(services);
    harness.engine.prepare_palette_open();
    assert_eq!(
        files.captures.lock().unwrap().as_slice(),
        &[None],
        "pre-reveal preparation clears stale folders without resolving a window"
    );
    harness.engine.palette_shown(Some(42));
    assert_eq!(
        files.captures.lock().unwrap().as_slice(),
        &[None, Some(42)],
        "post-reveal show captures the foreground window saved before reveal"
    );
}

#[test]
fn palette_show_refreshes_catalog_and_visible_inline_scripts_only() {
    let world = World::new();
    world.scripts.scripts.lock().unwrap().push(ScriptInfo {
        name: "live".into(),
        path: "C:/scripts/live.ps1".into(),
        ext: "ps1".into(),
        icon: None,
        folder: None,
        is_folder: false,
        metadata: Some(commandeer_services::ScriptMetadata {
            mode: Some("inline".into()),
            refresh_seconds: Some(1),
            ..Default::default()
        }),
    });
    world
        .scripts
        .captures
        .lock()
        .unwrap()
        .insert("C:/scripts/live.ps1".into(), "12:00".into());
    let world_scripts = world.scripts.clone();
    let mut harness = Harness::new(world.services());
    harness.wait_catalog();
    let before = world_scripts.capture_calls.lock().unwrap().len();
    harness.pump_for(Duration::from_millis(200));
    assert_eq!(
        world_scripts.capture_calls.lock().unwrap().len(),
        before,
        "inline scripts must not poll while palette is hidden"
    );
    harness.engine.palette_shown(Some(0));
    harness.pump_until(Duration::from_secs(3), |h| h.inline_output_events > 0);
    harness.pump_for(Duration::from_millis(100));
    let calls_while_visible = world_scripts.capture_calls.lock().unwrap().len();
    assert!(calls_while_visible > before);
    harness.engine.palette_hidden();
    harness.pump_for(Duration::from_millis(1200));
    assert_eq!(
        world_scripts.capture_calls.lock().unwrap().len(),
        calls_while_visible,
        "inline polling stops while hidden"
    );
    let vm = harness.engine.view_model(&harness.state);
    // Inline output overlays the row sublabel once loaded.
    let live_item = vm
        .rows
        .iter()
        .find(|row| row.item.id.as_str() == "script:C:/scripts/live.ps1")
        .map(|row| row.item.sublabel.clone());
    assert_eq!(live_item, Some(Some("12:00".into())));
}

#[test]
fn manual_inline_refresh_joining_automatic_refresh_still_reports_result() {
    let world = World::new();
    world.scripts.scripts.lock().unwrap().push(ScriptInfo {
        name: "live".into(),
        path: "C:/scripts/live.ps1".into(),
        ext: "ps1".into(),
        icon: None,
        folder: None,
        is_folder: false,
        metadata: Some(commandeer_services::ScriptMetadata {
            mode: Some("inline".into()),
            refresh_seconds: Some(60),
            ..Default::default()
        }),
    });
    world
        .scripts
        .captures
        .lock()
        .unwrap()
        .insert("C:/scripts/live.ps1".into(), "12:00".into());
    world.scripts.block_first.store(true, Ordering::SeqCst);
    let scripts = world.scripts.clone();
    let mut harness = Harness::new(world.services());
    harness.wait_catalog();
    harness.engine.refresh_inline_scripts();
    scripts.wait_until_first_entered(Duration::from_secs(2));
    harness.dispatch(vec![Effect::RefreshInlineOutput {
        key: "C:/scripts/live.ps1".into(),
    }]);
    harness.pump_for(Duration::from_millis(30));
    assert_eq!(
        scripts.capture_calls.lock().unwrap().len(),
        1,
        "manual refresh must join the in-flight capture"
    );
    scripts.release_first();
    harness.pump_until(Duration::from_secs(2), |h| {
        h.ui_log
            .iter()
            .any(|entry| entry == "Toast:\"Refreshed\":Info")
    });
    assert_eq!(scripts.capture_calls.lock().unwrap().len(), 1);
}

#[test]
fn ctrl_r_in_confirmation_does_not_refresh_or_swallow_remember_toggle() {
    let mut harness = Harness::new(World::new().services());
    harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::RequestConfirm {
            options: commandeer_core::palette::ConfirmOptions {
                key: Some("synthetic-confirm".into()),
                message: "Proceed?".into(),
                detail: None,
                confirm_label: None,
                cancel_label: None,
                danger: false,
            },
        },
    );
    let shown = harness.engine.view_model(&harness.state);
    let result = harness.engine.handle_key(
        &mut harness.state,
        KeyEvent::ctrl(Key::Character('r')),
        &shown,
    );
    assert!(result.handled);
    assert!(
        harness
            .state
            .confirmation
            .pending
            .as_ref()
            .unwrap()
            .remember
    );
    assert!(harness.state.confirmation.pending.is_some());
}

#[test]
fn unchanged_catalog_refresh_keeps_revision_and_emits_nothing() {
    let world = World::new();
    let mut harness = Harness::new(world.services());
    harness.pump_until(Duration::from_secs(5), |h| h.catalog_revision > 0);
    harness.pump_for(Duration::from_millis(50));
    let revision = harness.catalog_revision;
    let events_before = harness.events_seen;

    harness.engine.palette_shown(None);
    harness.pump_for(Duration::from_millis(150));
    assert_eq!(harness.catalog_revision, revision);
    assert_eq!(harness.events_seen, events_before);

    harness.engine.refresh_catalog();
    harness.pump_for(Duration::from_millis(150));
    assert_eq!(harness.catalog_revision, revision);
    assert_eq!(harness.events_seen, events_before);

    world.scripts.scripts.lock().unwrap().push(ScriptInfo {
        name: "added".into(),
        path: "C:/scripts/added.ps1".into(),
        ext: "ps1".into(),
        icon: None,
        folder: None,
        is_folder: false,
        metadata: None,
    });
    harness.engine.refresh_catalog();
    harness.pump_until(Duration::from_secs(5), |h| h.catalog_revision > revision);
    assert!(harness.catalog_revision > revision);
    let added_revision = harness.catalog_revision;

    world.scripts.scripts.lock().unwrap().clear();
    harness.engine.refresh_catalog();
    harness.pump_until(Duration::from_secs(5), |h| {
        h.catalog_revision > added_revision
    });
    assert!(harness.catalog_revision > added_revision);
}

#[test]
fn engine_selection_changes_do_not_rerank_or_rebuild_rows() {
    let world = World::new();
    for index in 0..80 {
        world
            .scripts
            .scripts
            .lock()
            .unwrap()
            .push(script_info(index));
    }
    let mut harness = Harness::new(world.services());
    harness.pump_until(Duration::from_secs(5), |h| h.catalog_revision > 0);
    let first = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "script".into(),
        },
    );
    assert!(first.rows.len() >= 2);
    let rank_before = perf::count(Mark::RankStart);
    let rows_before = perf::count(Mark::RowsBuilt);
    for index in 0..1_000 {
        let selection = (index % first.rows.len()) as i64;
        let vm = harness.engine.apply_action(
            &mut harness.state,
            PaletteAction::SetSelection { index: selection },
        );
        assert!(std::sync::Arc::ptr_eq(&vm.rows, &first.rows));
        assert_eq!(vm.selected_index, selection as usize);
    }
    assert_eq!(perf::count(Mark::RankStart), rank_before);
    assert_eq!(perf::count(Mark::RowsBuilt), rows_before);
}

fn script_info(index: usize) -> ScriptInfo {
    ScriptInfo {
        name: format!("Script Command {index}"),
        path: format!("C:/scripts/{index}.ps1"),
        ext: "ps1".into(),
        icon: None,
        folder: None,
        is_folder: false,
        metadata: None,
    }
}

fn report_bench_percentiles(label: &str, samples: &mut [f64]) {
    samples.sort_by(|a, b| a.total_cmp(b));
    let percentile = |p: f64| {
        let index = ((samples.len() as f64 * p).ceil() as usize)
            .saturating_sub(1)
            .min(samples.len() - 1);
        samples[index]
    };
    eprintln!(
        "{label}: n={} p50={:.3}ms p95={:.3}ms p99={:.3}ms max={:.3}ms",
        samples.len(),
        percentile(0.50),
        percentile(0.95),
        percentile(0.99),
        samples[samples.len() - 1]
    );
}

fn engine_bench_harness() -> Harness {
    let world = World::new();
    {
        let mut scripts = world.scripts.scripts.lock().unwrap();
        for index in 0..5_000 {
            scripts.push(script_info(index));
        }
    }
    {
        let entries = (0..100).map(|index| {
            (
                format!("script:{index}"),
                FrecencyEntry {
                    visit_count: 1.0 + index as f64 * 0.1,
                    last_visited_at: 1_000_000.0 - index as f64 * 1_000.0,
                },
            )
        });
        *world.prefs.frecency.lock().unwrap() = FrecencyStore::from_entries(entries);
    }
    let mut harness = Harness::new(world.services());
    harness.pump_until(Duration::from_secs(10), |h| h.catalog_revision > 0);
    harness.state.apply(PaletteAction::SetQuery {
        query: "script 42".into(),
    });
    let provider_commands = (0..10)
        .map(|index| {
            let mut command = ProviderCommand::new(
                format!("provider:bench:{index}"),
                format!("Provider Result {index}"),
                "search",
            );
            command.keywords = vec!["script".into(), "provider".into()];
            Arc::new(command.to_core_command())
        })
        .collect();
    harness.state.provider_commands = Arc::new(provider_commands);
    let warm = harness.engine.view_model(&harness.state);
    assert!(!warm.rows.is_empty());
    harness
}

#[test]
#[ignore]
fn bench_selection_only_engine() {
    let mut harness = engine_bench_harness();
    let rows = harness.engine.view_model(&harness.state).rows.len();
    let mut samples = Vec::with_capacity(1_000);
    for index in 0..1_000 {
        let selection = (index % rows) as i64;
        let start = Instant::now();
        let vm = harness.engine.apply_action(
            &mut harness.state,
            PaletteAction::SetSelection { index: selection },
        );
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        std::hint::black_box(vm.selected_index);
        samples.push(elapsed);
    }
    report_bench_percentiles("selection_only_engine 5000 commands", &mut samples);
}

#[test]
#[ignore]
fn bench_engine_view_model_provider_frecency_p95() {
    let mut harness = engine_bench_harness();
    let queries = [
        "s",
        "sc",
        "scr",
        "scri",
        "script",
        "script 4",
        "script 42",
        "cmd 499",
        "synthetic",
        "benchmark 123",
        "command 2500",
        "script command",
    ];
    let mut samples = Vec::with_capacity(240);
    for _ in 0..20 {
        for query in queries {
            harness.state.apply(PaletteAction::SetQuery {
                query: query.into(),
            });
            let start = Instant::now();
            let vm = harness.engine.view_model(&harness.state);
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            std::hint::black_box(vm.rows.len());
            samples.push(elapsed);
        }
    }
    report_bench_percentiles(
        "engine_view_model 5000 commands providers+frecency",
        &mut samples,
    );
}

// Keep unused imports exercised only through helper signatures in tests.
#[allow(dead_code)]
fn _type_checks(_: &NativeHost, _: &Catalog, _: &UiReply<()>, _: &Sender<()>, _: StepInstanceId) {
    let _ = StepKind::List;
    let _ = StepInstanceId::new(0);
    let _ = ToastTone::Info;
    let _ = ItemId::new("x");
}
