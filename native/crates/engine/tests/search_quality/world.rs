//! Synthetic service backends and a synchronous driver over the production
//! `Engine`/`ViewModel` orchestration.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::Receiver;
use commandeer_core::palette::{
    CommandSource, ItemPayload, PaletteAction, PaletteItem, PaletteState, SessionId, initial_state,
};
use commandeer_core::ranking::{FrecencyStore, SearchRecord, SearchSource, rank_global_file_items};
use commandeer_engine::{
    AppsBackend, AudioBackend, AutostartBackend, BookmarkBackend, ClipboardBackend, Clock,
    ConfigBackend, Engine, EngineEvent, FileSearchBackend, HostServices, IndexedFileBatch,
    IndexedFileCandidate, MonitorBackend, PreferenceBackend, ProcessBackend, RatesBackend,
    ScriptBackend, ShellBackend, StoreBackend, UiRequest, WindowsSettingsBackend,
};
use commandeer_files::{Bookmark, FileIndex, FileResult, FileSearchService, SearchLocations};
use commandeer_providers::{
    AppInfo, AudioDevice, ClipboardItem, FeatureFlags, FeatureToggle, MonitorInputs, ProcessInfo,
};
use commandeer_services::{
    AppConfig, AppPaths, CommandOverride, Note, Quicklink, ScriptInfo, Theme,
};
use commandeer_tools::CurrencyRates;
use tempfile::TempDir;

use super::fixtures::Corpus;

// ── Synthetic backends ─────────────────────────────────────────────────────

struct FakeConfig {
    config: Mutex<AppConfig>,
}
impl FakeConfig {
    fn new(scripts_dir: &str) -> Self {
        Self {
            config: Mutex::new(AppConfig {
                scripts_dir: scripts_dir.to_string(),
                ..AppConfig::default()
            }),
        }
    }
}
impl ConfigBackend for FakeConfig {
    fn read_config(&self) -> Result<AppConfig, String> {
        Ok(self.config.lock().unwrap().clone())
    }
    fn write_config(&self, config: &AppConfig) -> Result<(), String> {
        *self.config.lock().unwrap() = config.clone();
        Ok(())
    }
}

#[derive(Default)]
struct FakeStore {
    quicklinks: Mutex<Vec<Quicklink>>,
    notes: Mutex<Vec<Note>>,
    overrides: Mutex<HashMap<String, CommandOverride>>,
    themes: Mutex<Vec<Theme>>,
}
impl StoreBackend for FakeStore {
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

struct FakeScripts {
    scripts: Mutex<Vec<ScriptInfo>>,
}
impl ScriptBackend for FakeScripts {
    fn list_scripts(&self, _: &str) -> Result<Vec<ScriptInfo>, String> {
        Ok(self.scripts.lock().unwrap().clone())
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

struct FakePrefs {
    features: Mutex<FeatureFlags>,
    frecency: Mutex<FrecencyStore>,
}
impl FakePrefs {
    fn new(frecency: FrecencyStore) -> Self {
        Self {
            features: Mutex::new(FeatureFlags::default()),
            frecency: Mutex::new(frecency),
        }
    }
}
impl PreferenceBackend for FakePrefs {
    fn read_features(&self) -> Result<FeatureFlags, String> {
        Ok(*self.features.lock().unwrap())
    }
    fn set_feature(&self, feature: FeatureToggle, enabled: bool) -> Result<(), String> {
        self.features.lock().unwrap().set(feature, enabled);
        Ok(())
    }
    fn frecency(&self) -> Result<FrecencyStore, String> {
        Ok(self.frecency.lock().unwrap().clone())
    }
    fn last_command(&self) -> Result<Option<String>, String> {
        Ok(None)
    }
    fn record_use(&self, _: &str, _: bool, _: f64) -> Result<(), String> {
        Ok(())
    }
    fn record_last_command(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

struct FakeAutostart(Mutex<bool>);
impl AutostartBackend for FakeAutostart {
    fn get_autostart(&self) -> Result<bool, String> {
        Ok(*self.0.lock().unwrap())
    }
    fn set_autostart(&self, enabled: bool) -> Result<(), String> {
        *self.0.lock().unwrap() = enabled;
        Ok(())
    }
}

struct FakeApps {
    apps: Vec<AppInfo>,
}
impl AppsBackend for FakeApps {
    fn list_apps(&self) -> Result<Vec<AppInfo>, String> {
        Ok(self.apps.clone())
    }
    fn run_app(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Default)]
struct FakeShell;
impl ShellBackend for FakeShell {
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

struct FakeBookmarks {
    bookmarks: Vec<Bookmark>,
}
impl BookmarkBackend for FakeBookmarks {
    fn list_bookmarks(&self) -> Result<Vec<Bookmark>, String> {
        Ok(self.bookmarks.clone())
    }
}

#[derive(Default)]
struct FakeClipboard {
    copied: Mutex<Vec<String>>,
    cleared: AtomicBool,
}
impl ClipboardBackend for FakeClipboard {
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

struct FakeProcesses {
    processes: Vec<ProcessInfo>,
    calls: AtomicUsize,
}
impl ProcessBackend for FakeProcesses {
    fn list_processes(&self) -> Result<Vec<ProcessInfo>, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.processes.clone())
    }
    fn snapshot_processes(&self) -> Vec<ProcessInfo> {
        self.processes.clone()
    }
    fn kill_process(&self, _: u32) -> Result<(), String> {
        Ok(())
    }
}

struct FakeAudio;
impl AudioBackend for FakeAudio {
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

struct FakeMonitors;
impl MonitorBackend for FakeMonitors {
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

struct FakeWindows;
impl WindowsSettingsBackend for FakeWindows {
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

struct FakeRates {
    rates: CurrencyRates,
}
impl RatesBackend for FakeRates {
    fn get_rates(&self) -> Result<CurrencyRates, String> {
        Ok(self.rates.clone())
    }
}

struct FakeClock {
    now_ms: u64,
}
impl Clock for FakeClock {
    fn now_ms(&self) -> u64 {
        self.now_ms
    }
}

// ── File backend (mirrors engine/src/windows_services.rs:528-585) ──────────

pub const CAPTURED_FOLDER: &str = "C:/Users/demo/Documents/Reports";

struct FakeFiles {
    search: FileSearchService,
    index: FileIndex,
    all_paths: Arc<Vec<String>>,
    active_folder: Mutex<Option<String>>,
}

fn file_item(label: String, path: String, sublabel: String, icon: String) -> PaletteItem {
    let mut item = PaletteItem::new(format!("file:{path}"), label, icon);
    item.sublabel = Some(sublabel);
    item.icon_path = Some(path.clone());
    item.action_label = Some("Open".into());
    item.data = ItemPayload::Text(path);
    item.source = Some(CommandSource::File);
    item
}

fn file_record(item: &PaletteItem) -> SearchRecord {
    SearchRecord {
        id: item.id.as_str().to_owned(),
        label: item.label.clone(),
        sublabel: item.sublabel.clone(),
        search_text: item.search_text.clone(),
        source: Some(SearchSource::File),
    }
}

pub fn ranked_files(results: Vec<FileResult>, query: &str) -> Vec<PaletteItem> {
    let items: Vec<_> = results
        .into_iter()
        .map(|file| {
            file_item(
                file.name,
                file.path.clone(),
                file.path,
                file.icon.unwrap_or_else(|| "file".into()),
            )
        })
        .collect();
    let records: Vec<_> = items.iter().map(file_record).collect();
    rank_global_file_items(&records, query)
        .into_iter()
        .map(|hit| items[hit.index].clone())
        .collect()
}

impl FakeFiles {
    fn ranked_indexed(&self, query: &str) -> Vec<PaletteItem> {
        let results = self.search.indexed_results(query).unwrap_or_default();
        ranked_files(results, query)
    }
}

impl FileSearchBackend for FakeFiles {
    fn indexed(&self, query: &str) -> Option<Result<Vec<PaletteItem>, String>> {
        let results = self.search.indexed_results(query).ok()?;
        if results.is_empty() {
            return None;
        }
        Some(Ok(ranked_files(results, query)))
    }
    fn global(&self, query: &str) -> Result<Vec<PaletteItem>, String> {
        // Synthetic profile: the index is the only file source. No Everything
        // IPC or real filesystem walk is performed.
        Ok(self.ranked_indexed(query))
    }
    fn explorer_folder(&self) -> Option<String> {
        self.active_folder.lock().unwrap().clone()
    }
    /// Mirrors `RealFiles::inline_candidates`: index-only, cancellable.
    fn inline_candidates(
        &self,
        query: &str,
        limit: usize,
        cancel: &Arc<AtomicBool>,
    ) -> Option<Result<IndexedFileBatch, String>> {
        if cancel.load(Ordering::SeqCst) {
            return Some(Ok(IndexedFileBatch::default()));
        }
        Some(
            self.index
                .indexed_candidates(query, limit, cancel)
                .map(|batch| IndexedFileBatch {
                    items: batch
                        .items
                        .into_iter()
                        .map(|file| IndexedFileCandidate {
                            path: file.path,
                            modified: file.modified,
                            size: file.size,
                        })
                        .collect(),
                    truncated: batch.truncated,
                }),
        )
    }
    fn capture_folder(&self, hwnd: Option<isize>) {
        let mut active = self.active_folder.lock().unwrap();
        *active = match hwnd {
            Some(1) => Some(CAPTURED_FOLDER.to_string()),
            _ => None,
        };
    }
    fn list_folder(&self) -> Result<Vec<PaletteItem>, String> {
        let active = self.active_folder.lock().unwrap().clone();
        let Some(folder) = active else {
            return Err("No File Explorer folder is focused".into());
        };
        let prefix = format!("{folder}/");
        let items = self
            .all_paths
            .iter()
            .filter(|path| path.starts_with(&prefix))
            .map(|path| {
                let label = path.rsplit('/').next().unwrap_or(path).to_string();
                let is_dir = false;
                let rel = path.strip_prefix(&prefix).unwrap_or(path).to_string();
                file_item(
                    label,
                    path.clone(),
                    rel,
                    if is_dir {
                        "folder".into()
                    } else {
                        "file".into()
                    },
                )
            })
            .collect();
        Ok(items)
    }
}

/// Build the synthetic in-memory FTS5 path index once.
pub fn build_file_index(paths: &[String]) -> FileIndex {
    let index = FileIndex::open_in_memory().expect("open in-memory file index");
    for (offset, path) in paths.iter().enumerate() {
        index
            .upsert_path(path, 1_760_000_000 + offset as i64, 1024 + offset as i64)
            .expect("insert synthetic path");
    }
    index
}

pub fn open_file_backend(paths: Arc<Vec<String>>, index: &FileIndex) -> Arc<dyn FileSearchBackend> {
    let search = FileSearchService::without_everything(
        index.clone(),
        SearchLocations::under_home("C:/Users/demo"),
    );
    Arc::new(FakeFiles {
        search,
        index: index.clone(),
        all_paths: paths,
        active_folder: Mutex::new(None),
    })
}

// ── World ──────────────────────────────────────────────────────────────────

pub struct World {
    _dir: TempDir,
    config: Arc<FakeConfig>,
    store: Arc<FakeStore>,
    scripts: Arc<FakeScripts>,
    prefs: Arc<FakePrefs>,
    autostart: Arc<FakeAutostart>,
    apps: Arc<FakeApps>,
    shell: Arc<FakeShell>,
    bookmarks: Arc<FakeBookmarks>,
    clipboard: Arc<FakeClipboard>,
    processes: Arc<FakeProcesses>,
    audio: Arc<FakeAudio>,
    monitors: Arc<FakeMonitors>,
    windows: Arc<FakeWindows>,
    rates: Arc<FakeRates>,
    files: Arc<dyn FileSearchBackend>,
    clock: Arc<FakeClock>,
}

impl World {
    pub fn new(
        corpus: &Corpus,
        padded_apps: usize,
        overrides: HashMap<String, CommandOverride>,
        frecency: FrecencyStore,
        file_paths: Arc<Vec<String>>,
        file_index: &FileIndex,
    ) -> Self {
        let dir = tempfile::tempdir().expect("temp profile");
        let store = Arc::new(FakeStore::default());
        *store.quicklinks.lock().unwrap() = corpus.quicklinks();
        *store.notes.lock().unwrap() = corpus.notes();
        *store.overrides.lock().unwrap() = overrides;
        Self {
            _dir: dir,
            config: Arc::new(FakeConfig::new("C:/Users/demo/Scripts")),
            store,
            scripts: Arc::new(FakeScripts {
                scripts: Mutex::new(corpus.script_infos()),
            }),
            prefs: Arc::new(FakePrefs::new(frecency)),
            autostart: Arc::new(FakeAutostart(Mutex::new(false))),
            apps: Arc::new(FakeApps {
                apps: corpus.app_infos(padded_apps),
            }),
            shell: Arc::new(FakeShell),
            bookmarks: Arc::new(FakeBookmarks {
                bookmarks: corpus.bookmark_records(),
            }),
            clipboard: Arc::new(FakeClipboard::default()),
            processes: Arc::new(FakeProcesses {
                processes: corpus.process_infos(),
                calls: AtomicUsize::new(0),
            }),
            audio: Arc::new(FakeAudio),
            monitors: Arc::new(FakeMonitors),
            windows: Arc::new(FakeWindows),
            rates: Arc::new(FakeRates {
                rates: corpus.currency_rates(),
            }),
            files: open_file_backend(file_paths, file_index),
            clock: Arc::new(FakeClock {
                now_ms: corpus.clock_ms,
            }),
        }
    }

    pub fn services(&self) -> HostServices {
        HostServices {
            paths: AppPaths::isolated(self._dir.path()),
            config: self.config.clone(),
            store: self.store.clone(),
            scripts: self.scripts.clone(),
            preferences: self.prefs.clone(),
            autostart: self.autostart.clone(),
            apps: self.apps.clone(),
            shell: self.shell.clone(),
            bookmarks: self.bookmarks.clone(),
            clipboard: self.clipboard.clone(),
            processes: self.processes.clone(),
            audio: self.audio.clone(),
            monitors: self.monitors.clone(),
            windows: self.windows.clone(),
            rates: self.rates.clone(),
            files: self.files.clone(),
            clock: self.clock.clone(),
        }
    }
}

// ── Engine driver ──────────────────────────────────────────────────────────

fn reply_ui(request: UiRequest) {
    match request {
        UiRequest::PasteToPrevious { reply, .. } => {
            let _ = reply.send(true);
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
        | UiRequest::HidePalette { reply, .. }
        | UiRequest::Toast { reply, .. }
        | UiRequest::ShowHud { reply, .. }
        | UiRequest::StartScreenshot { reply, .. }
        | UiRequest::ReloadCurrentStep { reply, .. }
        | UiRequest::RefreshCommands { reply, .. }
        | UiRequest::SystemAction { reply, .. } => {
            let _ = reply.send(());
        }
    }
}

#[derive(Clone, Debug)]
pub struct RowInfo {
    pub id: String,
    pub label: String,
    pub sublabel: Option<String>,
    pub source: Option<String>,
    pub action_label: Option<String>,
}

impl RowInfo {
    fn from_item(item: &PaletteItem) -> Self {
        Self {
            id: item.id.as_str().to_owned(),
            label: item.label.clone(),
            sublabel: item.sublabel.clone(),
            source: item.source.map(|source| source.as_str().to_owned()),
            action_label: item.action_label.clone(),
        }
    }

    pub fn source_or_dash(&self) -> &str {
        self.source.as_deref().unwrap_or("-")
    }
}

#[derive(Clone, Debug)]
pub struct QueryOutcome {
    pub rows: Vec<RowInfo>,
    pub total_matches: usize,
    pub loading: bool,
    pub error: Option<String>,
}

impl QueryOutcome {
    fn from_vm(vm: commandeer_engine::ViewModel) -> Self {
        Self {
            rows: vm
                .rows
                .iter()
                .map(|row| RowInfo::from_item(&row.item))
                .collect(),
            total_matches: vm.total_matches,
            loading: false,
            error: vm.error.map(|panel| panel.title),
        }
    }
}

pub struct EngineSession {
    engine: Engine,
    rx: Receiver<EngineEvent>,
    pub catalog_revision: u64,
    pub catalog_commands: usize,
    time_session: u64,
}

impl EngineSession {
    pub fn new(services: HostServices) -> Self {
        let (engine, rx) = Engine::new(services);
        let mut session = Self {
            engine,
            rx,
            catalog_revision: 0,
            catalog_commands: 0,
            time_session: 1,
        };
        session.wait_ready();
        session
    }

    fn handle_event(
        &mut self,
        event: EngineEvent,
        state: Option<&mut PaletteState>,
    ) -> Option<QueryOutcome> {
        match event {
            EngineEvent::Action(action) => {
                if let Some(state) = state {
                    let vm = self.engine.apply_action(state, action);
                    Some(QueryOutcome::from_vm(vm))
                } else {
                    None
                }
            }
            EngineEvent::UiRequest(request) => {
                reply_ui(request);
                None
            }
            EngineEvent::CatalogChanged { revision } => {
                self.catalog_revision = revision;
                self.catalog_commands = self.engine.catalog().commands.len();
                None
            }
            EngineEvent::InlineOutput { .. }
            | EngineEvent::SliderFailed { .. }
            | EngineEvent::FeaturesChanged(_)
            | EngineEvent::UsageChanged => None,
        }
    }

    fn drain_nonblocking(&mut self, mut state: Option<&mut PaletteState>, vm: &mut QueryOutcome) {
        while let Ok(event) = self.rx.try_recv() {
            let next = match state.as_deref_mut() {
                Some(state) => self.handle_event(event, Some(state)),
                None => self.handle_event(event, None),
            };
            if let Some(next) = next {
                *vm = next;
            }
        }
    }

    fn wait_ready(&mut self) {
        self.engine.palette_shown(Some(1));
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            while let Ok(event) = self.rx.try_recv() {
                self.handle_event(event, None);
            }
            if self.catalog_revision > 0 && self.engine.rates().is_some() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "engine initialization timed out (catalog revision {}, rates {})",
                self.catalog_revision,
                self.engine.rates().is_some()
            );
            thread::sleep(Duration::from_millis(2));
        }

        // Wait for the warmed process snapshot used by `kill <name>` rows.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let outcome = self.run_query_with_settle("kill discord", 10);
            let process_ready = outcome
                .rows
                .iter()
                .any(|row| row.label.eq_ignore_ascii_case("Kill Discord.exe"));
            if process_ready {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "process snapshot did not warm (rows: {:?})",
                outcome
                    .rows
                    .iter()
                    .take(3)
                    .map(|row| &row.label)
                    .collect::<Vec<_>>()
            );
            thread::sleep(Duration::from_millis(10));
        }
        // Give the bookmark snapshot lane the same brief warm window.
        let quiet_until = Instant::now() + Duration::from_millis(50);
        while Instant::now() < quiet_until {
            while let Ok(event) = self.rx.try_recv() {
                self.handle_event(event, None);
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    pub fn new_state(&self) -> PaletteState {
        initial_state()
    }

    pub fn run_query(&mut self, query: &str) -> QueryOutcome {
        self.run_query_with_settle(query, 3)
    }

    fn run_query_with_settle(&mut self, query: &str, quiet_ms: u64) -> QueryOutcome {
        let mut state = initial_state();
        self.set_query(&mut state, query, quiet_ms)
    }

    pub fn set_query(
        &mut self,
        state: &mut PaletteState,
        query: &str,
        quiet_ms: u64,
    ) -> QueryOutcome {
        let vm = self.engine.apply_action(
            state,
            PaletteAction::SetQuery {
                query: query.to_string(),
            },
        );
        let mut outcome = QueryOutcome::from_vm(vm);
        let start = Instant::now();
        let max_wait = Duration::from_millis(if query.starts_with("@find") {
            5000
        } else {
            250
        });
        let quiet = Duration::from_millis(quiet_ms);
        let mut last_activity = Instant::now();
        loop {
            self.drain_nonblocking(Some(&mut *state), &mut outcome);
            let elapsed = start.elapsed();
            if (state.loading || state.inline_pending()) && elapsed < max_wait {
                thread::sleep(Duration::from_millis(1));
                last_activity = Instant::now();
                continue;
            }
            if !quiet.is_zero() && elapsed < max_wait && last_activity.elapsed() < quiet {
                thread::sleep(Duration::from_millis(1));
                continue;
            }
            break;
        }
        outcome.loading = state.loading;
        outcome.error = state.error.clone();
        outcome
    }

    #[allow(dead_code)]
    pub fn catalog(&self) -> Arc<commandeer_engine::Catalog> {
        self.engine.catalog()
    }

    /// Time the synchronous root ranking + projection path for a fresh query.
    /// A unique session id busts the ViewModel ranked cache so every sample
    /// pays full ranking work.
    pub fn time_query(&mut self, query: &str) -> Duration {
        self.time_session = self.time_session.wrapping_add(1);
        let mut state = initial_state();
        state.session_id = SessionId::new(self.time_session);
        let started = Instant::now();
        let vm = self.engine.apply_action(
            &mut state,
            PaletteAction::SetQuery {
                query: query.to_string(),
            },
        );
        let elapsed = started.elapsed();
        std::hint::black_box(vm);
        elapsed
    }
}
