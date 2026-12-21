//! Deterministic tests for immediate provider results, snapshot refresh and
//! replaceable search lanes. All external sources are gates/fakes; no test
//! sleeps to wait for a timer or touches a real profile/browser/process list.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::Receiver;
use commandeer_core::palette::{
    CommandSource, Effect, ItemPayload, Key, KeyEvent, PaletteAction, PaletteItem, PaletteState,
    RequestId, RequestLane, Step, StepKind, initial_state,
};
use commandeer_core::perf::{Mark, count};
use commandeer_core::ranking::FrecencyStore;
use commandeer_files::{Bookmark, FileIndex};
use commandeer_providers::host::MemoryHost;
use commandeer_providers::{
    AppInfo, AudioDevice, BOOKMARKS_PROVIDER, CALCULATOR_PROVIDER, ClipboardItem, FeatureFlags,
    FeatureToggle, MonitorInputs, PROCESSES_PROVIDER, PreparedBookmarks,
    PreparedProviderSearchSnapshot, ProcessInfo, ProviderSearchCost, ProviderSearchSnapshot,
    bookmark_search_from, calculator_search_commands_with_rates, load_process_groups_from,
    process_search_from_groups, search_provider_rows_from_prepared_snapshot, search_providers,
    search_providers_from_snapshot,
};
use commandeer_services::{
    AppConfig, AppPaths, CommandOverride, Note, Quicklink, ScriptInfo, Theme,
};
use commandeer_tools::{CurrencyRates, ToolsContext};

use crate::engine::{Engine, EngineEvent};
use crate::search_lane::{BOOKMARK_SNAPSHOT_MAX_AGE_MS, PROCESS_SNAPSHOT_MAX_AGE_MS};
use crate::services::*;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

// ── Gate ────────────────────────────────────────────────────────────────────

struct Gate {
    state: Mutex<GateState>,
    cv: Condvar,
}

#[derive(Default)]
struct GateState {
    calls: usize,
    block_call: Option<usize>,
    block_all: bool,
    entered: bool,
    released: bool,
}

impl Gate {
    fn new() -> Self {
        Self {
            state: Mutex::new(GateState::default()),
            cv: Condvar::new(),
        }
    }

    fn block_call(&self, call: usize) {
        let mut state = lock(&self.state);
        state.block_call = Some(call);
        state.block_all = false;
        state.entered = false;
        state.released = false;
    }

    fn block_all(&self) {
        let mut state = lock(&self.state);
        state.block_all = true;
        state.block_call = None;
        state.entered = false;
        state.released = false;
    }

    fn enter(&self) {
        let mut state = lock(&self.state);
        state.calls += 1;
        let call = state.calls;
        if state.block_all || state.block_call == Some(call) {
            state.entered = true;
            self.cv.notify_all();
            while !state.released {
                state = self
                    .cv
                    .wait(state)
                    .unwrap_or_else(|error| error.into_inner());
            }
        }
    }

    fn wait_entered(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let mut state = lock(&self.state);
        while !state.entered {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "gate was not entered in time");
            let (guard, _) = self
                .cv
                .wait_timeout(state, remaining)
                .unwrap_or_else(|error| error.into_inner());
            state = guard;
        }
    }

    fn release(&self) {
        let mut state = lock(&self.state);
        state.released = true;
        self.cv.notify_all();
    }

    fn calls(&self) -> usize {
        lock(&self.state).calls
    }
}

// ── Fakes ───────────────────────────────────────────────────────────────────

struct TestClock(Mutex<u64>);
impl Clock for TestClock {
    fn now_ms(&self) -> u64 {
        *lock(&self.0)
    }
}
impl TestClock {
    fn advance(&self, ms: u64) {
        *lock(&self.0) += ms;
    }
}

struct TestConfig(Mutex<AppConfig>);
impl ConfigBackend for TestConfig {
    fn read_config(&self) -> Result<AppConfig, String> {
        Ok(lock(&self.0).clone())
    }
    fn write_config(&self, config: &AppConfig) -> Result<(), String> {
        *lock(&self.0) = config.clone();
        Ok(())
    }
}

#[derive(Default)]
struct TestStore;
impl StoreBackend for TestStore {
    fn read_quicklinks(&self) -> Result<Vec<Quicklink>, String> {
        Ok(Vec::new())
    }
    fn write_quicklinks(&self, _: &[Quicklink]) -> Result<(), String> {
        Ok(())
    }
    fn read_notes(&self) -> Result<Vec<Note>, String> {
        Ok(Vec::new())
    }
    fn write_notes(&self, _: &[Note]) -> Result<(), String> {
        Ok(())
    }
    fn read_overrides(&self) -> Result<HashMap<String, CommandOverride>, String> {
        Ok(HashMap::new())
    }
    fn write_overrides(&self, _: &HashMap<String, CommandOverride>) -> Result<(), String> {
        Ok(())
    }
    fn read_themes(&self) -> Result<Vec<Theme>, String> {
        Ok(Vec::new())
    }
    fn data_dir(&self) -> Result<String, String> {
        Ok("C:/synthetic/data".into())
    }
}

struct TestScripts;
impl ScriptBackend for TestScripts {
    fn list_scripts(&self, _: &str) -> Result<Vec<ScriptInfo>, String> {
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

struct TestPrefs(Mutex<FeatureFlags>);
impl PreferenceBackend for TestPrefs {
    fn read_features(&self) -> Result<FeatureFlags, String> {
        Ok(*lock(&self.0))
    }
    fn set_feature(&self, feature: FeatureToggle, enabled: bool) -> Result<(), String> {
        lock(&self.0).set(feature, enabled);
        Ok(())
    }
    fn frecency(&self) -> Result<FrecencyStore, String> {
        Ok(FrecencyStore::new())
    }
}

struct TestAutostart;
impl AutostartBackend for TestAutostart {
    fn get_autostart(&self) -> Result<bool, String> {
        Ok(false)
    }
    fn set_autostart(&self, _: bool) -> Result<(), String> {
        Ok(())
    }
}

struct TestApps;
impl AppsBackend for TestApps {
    fn list_apps(&self) -> Result<Vec<AppInfo>, String> {
        Ok(Vec::new())
    }
    fn run_app(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

struct TestShell {
    opened_urls: Mutex<Vec<String>>,
}
impl ShellBackend for TestShell {
    fn open_url(&self, url: &str) -> Result<(), String> {
        lock(&self.opened_urls).push(url.to_string());
        Ok(())
    }
    fn open_path(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn reveal_path(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

struct TestBookmarks {
    bookmarks: Mutex<Vec<Bookmark>>,
    gate: Gate,
    error: Mutex<Option<String>>,
}
impl BookmarkBackend for TestBookmarks {
    fn list_bookmarks(&self) -> Result<Vec<Bookmark>, String> {
        self.gate.enter();
        if let Some(error) = lock(&self.error).clone() {
            return Err(error);
        }
        Ok(lock(&self.bookmarks).clone())
    }
}

struct TestProcesses {
    processes: Mutex<Vec<ProcessInfo>>,
    gate: Gate,
    error: Mutex<Option<String>>,
    killed: Mutex<Vec<u32>>,
}
impl ProcessBackend for TestProcesses {
    fn list_processes(&self) -> Result<Vec<ProcessInfo>, String> {
        self.gate.enter();
        if let Some(error) = lock(&self.error).clone() {
            return Err(error);
        }
        Ok(lock(&self.processes).clone())
    }
    fn snapshot_processes(&self) -> Vec<ProcessInfo> {
        lock(&self.processes).clone()
    }
    fn kill_process(&self, pid: u32) -> Result<(), String> {
        lock(&self.killed).push(pid);
        Ok(())
    }
}

struct TestClipboard {
    copied: Mutex<Vec<String>>,
}
impl ClipboardBackend for TestClipboard {
    fn read_history(&self) -> Result<Vec<ClipboardItem>, String> {
        Ok(Vec::new())
    }
    fn clear_history(&self) -> Result<(), String> {
        Ok(())
    }
    fn copy_text(&self, text: &str) -> Result<(), String> {
        lock(&self.copied).push(text.to_string());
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

struct TestRates {
    result: Mutex<Result<CurrencyRates, String>>,
    gate: Gate,
}
impl TestRates {
    fn unavailable() -> Self {
        Self {
            result: Mutex::new(Err("rates unavailable".into())),
            gate: Gate::new(),
        }
    }
}
impl RatesBackend for TestRates {
    fn get_rates(&self) -> Result<CurrencyRates, String> {
        self.gate.enter();
        lock(&self.result).clone()
    }
}

type IndexedSearch = Arc<dyn Fn(&str) -> Option<Result<Vec<PaletteItem>, String>> + Send + Sync>;
type GlobalSearch = Arc<dyn Fn(&str) -> Result<Vec<PaletteItem>, String> + Send + Sync>;
type InlineSearch = Arc<
    dyn Fn(&str, usize, &Arc<AtomicBool>) -> Option<Result<IndexedFileBatch, String>> + Send + Sync,
>;

struct TestFiles {
    indexed: IndexedSearch,
    global: GlobalSearch,
    inline: Option<InlineSearch>,
    explorer: Option<String>,
    indexed_calls: Arc<Mutex<Vec<String>>>,
    global_calls: Arc<Mutex<Vec<String>>>,
    inline_calls: Arc<Mutex<Vec<String>>>,
}
impl TestFiles {
    fn new(indexed: IndexedSearch, global: GlobalSearch) -> Self {
        Self {
            indexed,
            global,
            inline: None,
            explorer: None,
            indexed_calls: Arc::new(Mutex::new(Vec::new())),
            global_calls: Arc::new(Mutex::new(Vec::new())),
            inline_calls: Arc::new(Mutex::new(Vec::new())),
        }
    }
    fn default_none() -> Self {
        Self::new(Arc::new(|_| None), Arc::new(|_| Ok(Vec::new())))
    }
    fn with_inline(mut self, inline: InlineSearch, explorer: Option<String>) -> Self {
        self.inline = Some(inline);
        self.explorer = explorer;
        self
    }
}
impl FileSearchBackend for TestFiles {
    fn indexed(&self, query: &str) -> Option<Result<Vec<PaletteItem>, String>> {
        lock(&self.indexed_calls).push(query.to_string());
        (self.indexed)(query)
    }
    fn global(&self, query: &str) -> Result<Vec<PaletteItem>, String> {
        lock(&self.global_calls).push(query.to_string());
        (self.global)(query)
    }
    fn capture_folder(&self, _: Option<isize>) {}
    fn list_folder(&self) -> Result<Vec<PaletteItem>, String> {
        Err("No File Explorer folder is focused".into())
    }
    fn explorer_folder(&self) -> Option<String> {
        self.explorer.clone()
    }
    fn inline_candidates(
        &self,
        query: &str,
        limit: usize,
        cancel: &Arc<AtomicBool>,
    ) -> Option<Result<IndexedFileBatch, String>> {
        lock(&self.inline_calls).push(query.to_string());
        match &self.inline {
            Some(inline) => inline(query, limit, cancel),
            None => Some(Ok(IndexedFileBatch::default())),
        }
    }
}

fn bench_indexed(index: &FileIndex, query: &str) -> Option<Result<Vec<PaletteItem>, String>> {
    match index.search(query, 50) {
        Ok(files) if !files.is_empty() => Some(Ok(files
            .into_iter()
            .map(|file| {
                let name = file
                    .path
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or_default()
                    .to_string();
                PaletteItem {
                    id: format!("file:{}", file.path).into(),
                    label: name,
                    sublabel: Some(file.path.clone()),
                    icon: "file".into(),
                    icon_path: Some(file.path.clone()),
                    action_label: Some("Open".into()),
                    source: Some(CommandSource::File),
                    data: ItemPayload::Text(file.path),
                    ..PaletteItem::default()
                }
            })
            .collect())),
        Ok(_) => None,
        Err(error) => Some(Err(error)),
    }
}

struct BenchFiles {
    index: FileIndex,
}
impl FileSearchBackend for BenchFiles {
    fn indexed(&self, query: &str) -> Option<Result<Vec<PaletteItem>, String>> {
        bench_indexed(&self.index, query)
    }
    fn global(&self, _: &str) -> Result<Vec<PaletteItem>, String> {
        Ok(Vec::new())
    }
    fn capture_folder(&self, _: Option<isize>) {}
    fn list_folder(&self) -> Result<Vec<PaletteItem>, String> {
        Err("No File Explorer folder is focused".into())
    }
}

struct World {
    _dir: tempfile::TempDir,
    clock: Arc<TestClock>,
    bookmarks: Arc<TestBookmarks>,
    processes: Arc<TestProcesses>,
    rates: Arc<TestRates>,
    clipboard: Arc<TestClipboard>,
    shell: Arc<TestShell>,
    files: Arc<TestFiles>,
}
impl World {
    fn new() -> Self {
        Self::with_files(TestFiles::default_none())
    }
    fn with_files(files: TestFiles) -> Self {
        Self {
            _dir: tempfile::tempdir().unwrap(),
            clock: Arc::new(TestClock(Mutex::new(1_000_000))),
            bookmarks: Arc::new(TestBookmarks {
                bookmarks: Mutex::new(Vec::new()),
                gate: Gate::new(),
                error: Mutex::new(None),
            }),
            processes: Arc::new(TestProcesses {
                processes: Mutex::new(Vec::new()),
                gate: Gate::new(),
                error: Mutex::new(None),
                killed: Mutex::new(Vec::new()),
            }),
            rates: Arc::new(TestRates::unavailable()),
            clipboard: Arc::new(TestClipboard {
                copied: Mutex::new(Vec::new()),
            }),
            shell: Arc::new(TestShell {
                opened_urls: Mutex::new(Vec::new()),
            }),
            files: Arc::new(files),
        }
    }
    fn services(&self) -> HostServices {
        self.services_with_files(self.files.clone())
    }

    fn services_with_files(&self, files: Arc<dyn FileSearchBackend>) -> HostServices {
        let config = AppConfig {
            scripts_dir: "C:/synthetic/scripts".into(),
            ..AppConfig::default()
        };
        HostServices {
            paths: AppPaths::isolated(self._dir.path()),
            config: Arc::new(TestConfig(Mutex::new(config))),
            store: Arc::new(TestStore),
            scripts: Arc::new(TestScripts),
            preferences: Arc::new(TestPrefs(Mutex::new(FeatureFlags::default()))),
            autostart: Arc::new(TestAutostart),
            apps: Arc::new(TestApps),
            shell: self.shell.clone(),
            bookmarks: self.bookmarks.clone(),
            clipboard: self.clipboard.clone(),
            processes: self.processes.clone(),
            audio: Arc::new(TestAudio),
            monitors: Arc::new(TestMonitors),
            windows: Arc::new(TestWindows),
            rates: self.rates.clone(),
            files,
            clock: self.clock.clone(),
        }
    }
}

fn process(pid: u32, name: &str) -> ProcessInfo {
    process_with_memory(pid, name, 1)
}

fn process_with_memory(pid: u32, name: &str, mb: u64) -> ProcessInfo {
    ProcessInfo {
        pid,
        name: name.to_string(),
        memory_bytes: mb * 1024 * 1024,
        exe_path: None,
    }
}

fn bookmark(name: &str, url: &str, browser: &str) -> Bookmark {
    Bookmark {
        name: name.to_string(),
        url: url.to_string(),
        browser: browser.to_string(),
    }
}

fn test_rates() -> CurrencyRates {
    let mut rates = HashMap::new();
    rates.insert("USD".to_string(), 1.0);
    rates.insert("EUR".to_string(), 0.92);
    CurrencyRates {
        base: "USD".into(),
        date: "2026-12-20".into(),
        rates,
    }
}

fn file_item(id: &str, label: &str) -> PaletteItem {
    PaletteItem {
        id: id.into(),
        label: label.to_string(),
        icon: "file".into(),
        ..PaletteItem::default()
    }
}

// ── Harness helpers ─────────────────────────────────────────────────────────

struct Harness {
    engine: Engine,
    rx: Receiver<EngineEvent>,
    state: PaletteState,
}

impl Harness {
    fn new(services: HostServices) -> Self {
        let (engine, rx) = Engine::new(services);
        Self {
            engine,
            rx,
            state: initial_state(),
        }
    }

    fn wait_catalog(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            while let Ok(event) = self.rx.try_recv() {
                if matches!(event, EngineEvent::CatalogChanged { .. }) {
                    while self.rx.try_recv().is_ok() {}
                    return;
                }
            }
            assert!(
                Instant::now() < deadline,
                "catalog refresh did not emit CatalogChanged"
            );
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn wait_snapshots(&self) {
        assert!(
            self.engine
                .shared
                .snapshots
                .wait_bookmarks_ready(Duration::from_secs(3)),
            "bookmark snapshot did not warm"
        );
        assert!(
            self.engine
                .shared
                .snapshots
                .wait_processes_ready(Duration::from_secs(3)),
            "process snapshot did not warm"
        );
    }

    fn drain(&mut self) {
        while self.rx.try_recv().is_ok() {}
    }

    fn drain_actions(&mut self) -> Vec<PaletteAction> {
        drain_actions_now(&self.rx)
    }

    fn assert_no_provider_completion_event(&mut self) {
        let actions = self.drain_actions();
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, PaletteAction::CompleteProviderSearch { .. })),
            "inline provider search must not emit a channel completion: {actions:?}"
        );
    }
}

fn drain_actions_now(rx: &Receiver<EngineEvent>) -> Vec<PaletteAction> {
    let mut actions = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let EngineEvent::Action(action) = event {
            actions.push(action);
        }
    }
    actions
}

fn pump_refresh_action(rx: &Receiver<EngineEvent>, timeout: Duration) -> Vec<PaletteAction> {
    let deadline = Instant::now() + timeout;
    let mut actions = Vec::new();
    loop {
        while let Ok(event) = rx.try_recv() {
            if let EngineEvent::Action(action) = event {
                let refresh = matches!(action, PaletteAction::RefreshProviderSearch);
                actions.push(action);
                if refresh {
                    actions.extend(drain_actions_now(rx));
                    return actions;
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for RefreshProviderSearch"
        );
        thread::sleep(Duration::from_millis(1));
    }
}

fn row_ids(vm: &crate::view_model::ViewModel) -> Vec<&str> {
    vm.rows.iter().map(|row| row.item.id.as_str()).collect()
}

fn global_completions_now(
    rx: &Receiver<EngineEvent>,
    out: &mut Vec<(RequestId, Result<Vec<PaletteItem>, String>)>,
) {
    while let Ok(event) = rx.try_recv() {
        if let EngineEvent::Action(PaletteAction::CompleteGlobalFind { request, result }) = event {
            out.push((request, result));
        }
    }
}

fn pump_global_until(
    rx: &Receiver<EngineEvent>,
    target: RequestId,
    timeout: Duration,
    out: &mut Vec<(RequestId, Result<Vec<PaletteItem>, String>)>,
) {
    let deadline = Instant::now() + timeout;
    loop {
        let before = out.len();
        global_completions_now(rx, out);
        if out[before..].iter().any(|(request, _)| *request == target) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for global find completion for {target:?}"
        );
        thread::sleep(Duration::from_millis(1));
    }
}

// ── Tests ───────────────────────────────────────────────────────────────────

#[test]
fn calculator_and_bookmark_rows_are_available_without_delay() {
    let world = World::new();
    *lock(&world.bookmarks.bookmarks) = vec![
        bookmark("Kill Demo", "https://demo.test/", "Chrome"),
        bookmark("Rhino Docs", "https://rhino.test/", "Edge"),
    ];
    *lock(&world.processes.processes) = vec![process(7, "demo")];
    let mut harness = Harness::new(world.services());
    harness.wait_snapshots();
    harness.wait_catalog();
    harness.drain();

    // Provider rows are already in the view model returned by apply_action.
    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "2+2".into(),
        },
    );
    let ids = row_ids(&vm);
    assert!(ids.contains(&"calculator:result"));
    assert!(ids.contains(&"calculator:google"));
    let result_row = vm
        .rows
        .iter()
        .find(|row| row.item.id.as_str() == "calculator:result")
        .expect("calculator result row");
    assert_eq!(result_row.item.label, "4");
    harness.assert_no_provider_completion_event();

    // Bookmark, process and calculator sources arrive in one atomic result.
    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "kill demo".into(),
        },
    );
    let ids = row_ids(&vm);
    assert!(ids.contains(&"process:kill:demo"));
    assert!(ids.contains(&"bookmark:https://demo.test/"));

    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "rhino".into(),
        },
    );
    assert!(row_ids(&vm).contains(&"bookmark:https://rhino.test/"));
    harness.assert_no_provider_completion_event();

    // Provider cost classification matches the measured implementation.
    assert_eq!(
        CALCULATOR_PROVIDER.search_cost(),
        Some(ProviderSearchCost::Pure)
    );
    assert_eq!(
        BOOKMARKS_PROVIDER.search_cost(),
        Some(ProviderSearchCost::Snapshot)
    );
    assert_eq!(
        PROCESSES_PROVIDER.search_cost(),
        Some(ProviderSearchCost::Snapshot)
    );
}

#[test]
fn one_set_query_ranks_once_and_contains_provider_rows() {
    let world = World::new();
    let mut harness = Harness::new(world.services());
    harness.wait_snapshots();
    harness.wait_catalog();
    harness.drain();
    harness.assert_no_provider_completion_event();
    let rows_before = count(Mark::RowsBuilt);
    let ranks_before = count(Mark::RankStart);

    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "2+2".into(),
        },
    );
    assert!(row_ids(&vm).contains(&"calculator:result"));
    assert!(
        vm.selected_item
            .as_ref()
            .is_some_and(|item| item.id.as_str().starts_with("calculator:"))
    );
    assert_eq!(count(Mark::RowsBuilt), rows_before + 1);
    assert_eq!(count(Mark::RankStart), ranks_before + 1);
    harness.assert_no_provider_completion_event();
}

#[test]
fn rapid_same_row_queries_keep_rows_without_event_draining() {
    let world = World::new();
    *lock(&world.bookmarks.bookmarks) = vec![bookmark("Kill Demo", "https://demo.test/", "Chrome")];
    *lock(&world.processes.processes) = vec![process(7, "demo")];
    let mut harness = Harness::new(world.services());
    harness.wait_snapshots();
    harness.wait_catalog();
    harness.drain();

    // No event draining between apply_action calls: each returned view model
    // must already contain the same provider rows.
    for query in ["kill demo", "kill demo ", "kill dem", "kill demo"] {
        let vm = harness.engine.apply_action(
            &mut harness.state,
            PaletteAction::SetQuery {
                query: query.into(),
            },
        );
        let ids = row_ids(&vm);
        assert!(
            ids.contains(&"process:kill:demo"),
            "query {query:?} lost process row: {ids:?}"
        );
        assert!(
            ids.contains(&"bookmark:https://demo.test/"),
            "query {query:?} lost bookmark row: {ids:?}"
        );
    }
    harness.assert_no_provider_completion_event();
}

#[test]
fn clear_query_removes_rows_and_retyping_restores_them() {
    let world = World::new();
    *lock(&world.bookmarks.bookmarks) = vec![bookmark("Rhino Docs", "https://rhino.test/", "Edge")];
    let mut harness = Harness::new(world.services());
    harness.wait_snapshots();
    harness.wait_catalog();
    harness.drain();

    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "rhino".into(),
        },
    );
    assert!(row_ids(&vm).contains(&"bookmark:https://rhino.test/"));

    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery { query: "".into() },
    );
    assert!(!row_ids(&vm).contains(&"bookmark:https://rhino.test/"));
    assert!(harness.state.provider_commands.is_empty());

    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "rhino".into(),
        },
    );
    assert!(row_ids(&vm).contains(&"bookmark:https://rhino.test/"));
    assert!(!harness.state.provider_commands.is_empty());
    harness.assert_no_provider_completion_event();
}

#[test]
fn push_step_and_pop_restore_provider_rows() {
    let world = World::new();
    *lock(&world.bookmarks.bookmarks) = vec![bookmark("Rhino Docs", "https://rhino.test/", "Edge")];
    let mut harness = Harness::new(world.services());
    harness.wait_snapshots();
    harness.wait_catalog();
    harness.drain();

    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "rhino".into(),
        },
    );
    assert!(row_ids(&vm).contains(&"bookmark:https://rhino.test/"));

    let step = Step::new("test-step", "Test Step", "", StepKind::List);
    let vm = harness
        .engine
        .apply_action(&mut harness.state, PaletteAction::PushStep { step });
    assert!(harness.state.provider_commands.is_empty());
    assert!(!row_ids(&vm).contains(&"bookmark:https://rhino.test/"));

    let vm = harness
        .engine
        .apply_action(&mut harness.state, PaletteAction::PopStep);
    assert_eq!(harness.state.query, "rhino");
    assert!(!harness.state.provider_commands.is_empty());
    let ids = row_ids(&vm);
    assert!(
        ids.contains(&"bookmark:https://rhino.test/"),
        "provider row missing after pop: {ids:?}"
    );
}

#[test]
fn enter_immediately_after_typing_activates_provider_row() {
    // A confident calculator answer is the first row, so Enter copies it
    // instead of opening the secondary "Google …" row (the Tauri reference
    // opened Google here; that was a wrong-target activation).
    let world = World::new();
    let clipboard = world.clipboard.clone();
    let shell = world.shell.clone();
    let mut harness = Harness::new(world.services());
    harness.wait_snapshots();
    harness.wait_catalog();
    harness.drain();

    let shown = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "2+2".into(),
        },
    );
    let selected_id = shown
        .selected_item
        .as_ref()
        .map(|item| item.id.as_str().to_owned())
        .expect("provider row selected");
    assert_eq!(selected_id, "calculator:result");
    let result = harness
        .engine
        .handle_key(&mut harness.state, KeyEvent::new(Key::Enter), &shown);
    assert!(result.handled);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if !lock(&clipboard.copied).is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "provider row activation never ran"
        );
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(lock(&clipboard.copied)[0], "4");
    assert!(lock(&shell.opened_urls).is_empty());
}

#[test]
fn stalled_provider_refresh_does_not_delay_search_and_failure_keeps_snapshot() {
    let world = World::new();
    *lock(&world.processes.processes) = vec![process(7, "demo")];
    let mut harness = Harness::new(world.services());
    harness.wait_snapshots();
    harness.wait_catalog();
    harness.drain();
    let revision = harness.engine.shared.snapshots.revision();
    world.processes.gate.block_call(2);

    world.clock.advance(PROCESS_SNAPSHOT_MAX_AGE_MS + 1);
    harness.engine.shared.snapshots.set_visible(true);
    harness.engine.shared.refresh_snapshots_if_needed(false);
    world.processes.gate.wait_entered(Duration::from_secs(2));

    // The snapshot backend is stalled, but the query still returns rows from
    // the warmed snapshot immediately.
    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "kill demo".into(),
        },
    );
    assert!(row_ids(&vm).contains(&"process:kill:demo"));

    // A failed refresh keeps the previous snapshot and emits no event.
    *lock(&world.processes.error) = Some("enumeration failed".into());
    world.processes.gate.release();
    assert!(
        harness
            .engine
            .shared
            .search_lanes
            .process_refresh
            .wait_idle(Duration::from_secs(2))
    );
    assert!(
        harness
            .engine
            .shared
            .snapshots
            .wait_processes_idle(Duration::from_secs(2))
    );
    assert_eq!(harness.engine.shared.snapshots.revision(), revision);
    let actions = harness.drain_actions();
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, PaletteAction::RefreshProviderSearch)),
        "failed refresh must emit no correction event: {actions:?}"
    );
    let groups = harness
        .engine
        .shared
        .snapshots
        .process_groups()
        .expect("previous process snapshot is kept");
    assert!(groups.iter().any(|group| group.name == "demo"));
}

#[test]
fn unchanged_snapshot_emits_nothing_and_immutable_dispatch_always_publishes() {
    let world = World::new();
    *lock(&world.processes.processes) = vec![process(7, "demo.exe")];
    *lock(&world.bookmarks.bookmarks) =
        vec![bookmark("Example", "https://example.test/", "Chrome")];
    let mut harness = Harness::new(world.services());
    harness.wait_snapshots();
    harness.wait_catalog();
    harness.drain();
    let revision = harness.engine.shared.snapshots.revision();

    world
        .clock
        .advance(PROCESS_SNAPSHOT_MAX_AGE_MS + BOOKMARK_SNAPSHOT_MAX_AGE_MS + 1);
    harness.engine.shared.snapshots.set_visible(true);
    harness.engine.shared.refresh_snapshots_if_needed(false);
    assert!(
        harness
            .engine
            .shared
            .search_lanes
            .process_refresh
            .wait_idle(Duration::from_secs(2))
    );
    assert!(
        harness
            .engine
            .shared
            .search_lanes
            .bookmark_refresh
            .wait_idle(Duration::from_secs(2))
    );
    assert_eq!(harness.engine.shared.snapshots.revision(), revision);
    assert!(
        harness.rx.try_recv().is_err(),
        "unchanged snapshot refresh must emit no event"
    );

    // Immutable-state dispatch keeps the channel fallback and always publishes
    // (core deduplicates identical commands).
    let session = harness.state.session_id;
    harness.state.query = "2+2".into();
    for request in [40u64, 41u64] {
        harness.engine.dispatch(
            vec![Effect::SearchProviders {
                request: RequestId::new(request),
                session,
                query: "2+2".into(),
            }],
            &harness.state,
        );
        let actions = drain_actions_now(&harness.rx);
        assert!(actions.iter().any(|action| matches!(
            action,
            PaletteAction::CompleteProviderSearch { request: id, result: Ok(rows) }
                if *id == RequestId::new(request) && rows.len() == 2
        )));
    }
}

#[test]
fn changed_process_snapshot_corrects_visible_kill_rows_and_preserves_selection() {
    let world = World::new();
    *lock(&world.processes.processes) = vec![
        process_with_memory(2, "demo-2", 20),
        process_with_memory(1, "demo-1", 10),
    ];
    world.processes.gate.block_call(2);
    let mut harness = Harness::new(world.services());
    harness.wait_snapshots();
    harness.wait_catalog();
    harness.drain();

    // Opening the palette starts a background process refresh (call 2).
    harness.engine.palette_shown(None);
    world.processes.gate.wait_entered(Duration::from_secs(2));

    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "kill demo".into(),
        },
    );
    assert_eq!(
        row_ids(&vm),
        vec!["process:kill:demo-2", "process:kill:demo-1"]
    );
    let vm = harness
        .engine
        .apply_action(&mut harness.state, PaletteAction::SetSelection { index: 1 });
    assert_eq!(
        vm.selected_item.as_ref().map(|item| item.id.as_str()),
        Some("process:kill:demo-1")
    );

    *lock(&world.processes.processes) = vec![
        process_with_memory(11, "demo-1", 50),
        process_with_memory(2, "demo-2", 20),
    ];
    world.processes.gate.release();
    assert!(
        harness
            .engine
            .shared
            .search_lanes
            .process_refresh
            .wait_idle(Duration::from_secs(2))
    );
    let actions = pump_refresh_action(&harness.rx, Duration::from_secs(2));
    let refreshes = actions
        .iter()
        .filter(|action| matches!(action, PaletteAction::RefreshProviderSearch))
        .count();
    assert_eq!(refreshes, 1, "expected one correction event: {actions:?}");

    let vm = harness
        .engine
        .apply_action(&mut harness.state, PaletteAction::RefreshProviderSearch);
    // Once the user navigated, a late provider refresh keeps the selected
    // row's identity and on-screen position instead of reordering above it.
    assert_eq!(
        row_ids(&vm),
        vec!["process:kill:demo-2", "process:kill:demo-1"]
    );
    assert_eq!(
        vm.selected_item.as_ref().map(|item| item.id.as_str()),
        Some("process:kill:demo-1"),
        "selection must keep the item by identity"
    );
    assert_eq!(vm.selected_index, 1);
    assert_eq!(vm.rows[1].item.sublabel.as_deref(), Some("50 MB"));
}

#[test]
fn changed_process_snapshot_with_unchanged_rows_emits_nothing() {
    let world = World::new();
    *lock(&world.processes.processes) = vec![
        process_with_memory(1, "demo", 10),
        process_with_memory(2, "other", 100),
    ];
    world.processes.gate.block_call(2);
    let mut harness = Harness::new(world.services());
    harness.wait_snapshots();
    harness.wait_catalog();
    harness.drain();

    harness.engine.palette_shown(None);
    world.processes.gate.wait_entered(Duration::from_secs(2));
    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "kill demo".into(),
        },
    );
    assert_eq!(row_ids(&vm), vec!["process:kill:demo"]);
    assert_eq!(vm.rows[0].item.sublabel.as_deref(), Some("10 MB"));

    // Overall snapshot changed (other.exe memory), but rows for "kill demo"
    // are identical, so no correction event may be emitted.
    *lock(&world.processes.processes) = vec![
        process_with_memory(1, "demo", 10),
        process_with_memory(2, "other", 500),
    ];
    world.processes.gate.release();
    assert!(
        harness
            .engine
            .shared
            .search_lanes
            .process_refresh
            .wait_idle(Duration::from_secs(2))
    );
    let actions = drain_actions_now(&harness.rx);
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, PaletteAction::RefreshProviderSearch)),
        "unchanged visible rows must emit no correction event: {actions:?}"
    );
}

#[test]
fn unrelated_query_does_not_list_processes_but_kill_query_refreshes() {
    let world = World::new();
    *lock(&world.processes.processes) = vec![process(7, "demo")];
    let mut harness = Harness::new(world.services());
    harness.wait_snapshots();
    harness.wait_catalog();
    harness.drain();

    harness.engine.palette_shown(None);
    assert!(
        harness
            .engine
            .shared
            .search_lanes
            .process_refresh
            .wait_idle(Duration::from_secs(2))
    );
    assert!(
        harness
            .engine
            .shared
            .snapshots
            .wait_processes_idle(Duration::from_secs(2))
    );
    let calls_after_open = world.processes.gate.calls();

    world.clock.advance(PROCESS_SNAPSHOT_MAX_AGE_MS + 1);
    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "2+2".into(),
        },
    );
    assert!(row_ids(&vm).contains(&"calculator:result"));
    assert!(
        harness
            .engine
            .shared
            .search_lanes
            .process_refresh
            .wait_idle(Duration::from_secs(2))
    );
    assert_eq!(
        world.processes.gate.calls(),
        calls_after_open,
        "ordinary typing must not enumerate processes"
    );

    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "kill demo".into(),
        },
    );
    assert!(row_ids(&vm).contains(&"process:kill:demo"));
    assert!(
        harness
            .engine
            .shared
            .search_lanes
            .process_refresh
            .wait_idle(Duration::from_secs(2))
    );
    assert_eq!(
        world.processes.gate.calls(),
        calls_after_open + 1,
        "kill query should refresh a stale process snapshot"
    );
}

#[test]
fn first_bookmark_snapshot_corrects_rows_after_typing() {
    let world = World::new();
    *lock(&world.bookmarks.bookmarks) = vec![bookmark("Rhino Docs", "https://rhino.test/", "Edge")];
    world.bookmarks.gate.block_all();
    let mut harness = Harness::new(world.services());
    assert!(
        harness
            .engine
            .shared
            .snapshots
            .wait_processes_ready(Duration::from_secs(3))
    );
    world.bookmarks.gate.wait_entered(Duration::from_secs(2));

    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "rhino".into(),
        },
    );
    assert!(!row_ids(&vm).contains(&"bookmark:https://rhino.test/"));

    world.bookmarks.gate.release();
    assert!(
        harness
            .engine
            .shared
            .search_lanes
            .bookmark_refresh
            .wait_idle(Duration::from_secs(2))
    );
    let actions = pump_refresh_action(&harness.rx, Duration::from_secs(2));
    let refreshes = actions
        .iter()
        .filter(|action| matches!(action, PaletteAction::RefreshProviderSearch))
        .count();
    assert_eq!(
        refreshes, 1,
        "expected one bookmark correction event: {actions:?}"
    );

    let vm = harness
        .engine
        .apply_action(&mut harness.state, PaletteAction::RefreshProviderSearch);
    assert!(
        row_ids(&vm).contains(&"bookmark:https://rhino.test/"),
        "first bookmark snapshot should correct visible rows: {:?}",
        row_ids(&vm)
    );
}

#[test]
fn snapshot_finishing_between_search_and_context_publish_emits_refresh() {
    let world = World::new();
    *lock(&world.bookmarks.bookmarks) = vec![bookmark("Rhino Docs", "https://rhino.test/", "Edge")];
    world.bookmarks.gate.block_all();
    let mut harness = Harness::new(world.services());
    assert!(
        harness
            .engine
            .shared
            .snapshots
            .wait_processes_ready(Duration::from_secs(3))
    );
    world.bookmarks.gate.wait_entered(Duration::from_secs(2));
    harness.drain();

    // The bookmark snapshot completes after the provider search read the
    // (still empty) snapshot but before the new query context is published.
    let bookmarks = world.bookmarks.clone();
    harness
        .engine
        .shared
        .set_provider_search_hook(move |shared| {
            bookmarks.gate.release();
            assert!(
                shared
                    .search_lanes
                    .bookmark_refresh
                    .wait_idle(Duration::from_secs(3))
            );
            assert!(
                shared
                    .snapshots
                    .wait_bookmarks_ready(Duration::from_secs(3))
            );
        });

    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "rhino".into(),
        },
    );
    assert!(!row_ids(&vm).contains(&"bookmark:https://rhino.test/"));

    let actions = harness.drain_actions();
    let refreshes = actions
        .iter()
        .filter(|action| matches!(action, PaletteAction::RefreshProviderSearch))
        .count();
    assert_eq!(
        refreshes, 1,
        "snapshot landing before context publication must emit one refresh: {actions:?}"
    );
    let vm = harness
        .engine
        .apply_action(&mut harness.state, PaletteAction::RefreshProviderSearch);
    assert!(
        row_ids(&vm).contains(&"bookmark:https://rhino.test/"),
        "refresh should publish the completed bookmark snapshot: {:?}",
        row_ids(&vm)
    );
    let actions = harness.drain_actions();
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, PaletteAction::RefreshProviderSearch)),
        "applying the correction must not emit a duplicate refresh: {actions:?}"
    );
}

#[test]
fn snapshot_change_while_refresh_pending_emits_one_more_refresh() {
    let world = World::new();
    *lock(&world.bookmarks.bookmarks) = vec![bookmark("Unrelated", "https://old.test/", "Chrome")];
    let mut harness = Harness::new(world.services());
    harness.wait_snapshots();
    harness.wait_catalog();
    harness.drain();
    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "rhino".into(),
        },
    );
    assert!(row_ids(&vm).is_empty() || !row_ids(&vm).iter().any(|id| id.starts_with("bookmark:")));

    // First snapshot change emits a refresh while the query is visible.
    *lock(&world.bookmarks.bookmarks) = vec![bookmark("Rhino One", "https://one.test/", "Edge")];
    world.clock.advance(BOOKMARK_SNAPSHOT_MAX_AGE_MS + 1);
    harness.engine.shared.snapshots.set_visible(true);
    harness.engine.shared.refresh_snapshots_if_needed(false);
    assert!(
        harness
            .engine
            .shared
            .search_lanes
            .bookmark_refresh
            .wait_idle(Duration::from_secs(3))
    );
    assert!(
        harness
            .engine
            .shared
            .search_lanes
            .process_refresh
            .wait_idle(Duration::from_secs(3))
    );
    let actions = harness.drain_actions();
    assert_eq!(
        actions
            .iter()
            .filter(|action| matches!(action, PaletteAction::RefreshProviderSearch))
            .count(),
        1,
        "first changed snapshot should request a refresh: {actions:?}"
    );

    // While that refresh is pending, a second snapshot change lands after the
    // refresh search computed its rows but before refresh_pending is cleared.
    let bookmarks = world.bookmarks.clone();
    let clock = world.clock.clone();
    harness
        .engine
        .shared
        .set_provider_search_hook(move |shared| {
            *lock(&bookmarks.bookmarks) = vec![bookmark("Rhino Two", "https://two.test/", "Edge")];
            clock.advance(BOOKMARK_SNAPSHOT_MAX_AGE_MS + 1);
            shared.snapshots.set_visible(true);
            shared.refresh_snapshots_if_needed(false);
            assert!(
                shared
                    .search_lanes
                    .bookmark_refresh
                    .wait_idle(Duration::from_secs(3))
            );
            assert!(
                shared
                    .search_lanes
                    .process_refresh
                    .wait_idle(Duration::from_secs(3))
            );
        });

    let vm = harness
        .engine
        .apply_action(&mut harness.state, PaletteAction::RefreshProviderSearch);
    assert!(row_ids(&vm).contains(&"bookmark:https://one.test/"));
    let actions = harness.drain_actions();
    let refreshes = actions
        .iter()
        .filter(|action| matches!(action, PaletteAction::RefreshProviderSearch))
        .count();
    assert_eq!(
        refreshes, 1,
        "a completion dropped while refresh_pending was true must trigger one correction: {actions:?}"
    );

    let vm = harness
        .engine
        .apply_action(&mut harness.state, PaletteAction::RefreshProviderSearch);
    assert!(
        row_ids(&vm).contains(&"bookmark:https://two.test/"),
        "second refresh should show the newest snapshot: {:?}",
        row_ids(&vm)
    );
    let actions = harness.drain_actions();
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, PaletteAction::RefreshProviderSearch)),
        "settled snapshot must not emit duplicate refreshes: {actions:?}"
    );
}

#[test]
fn rates_published_after_currency_query_emits_one_refresh() {
    let world = World::new();
    *lock(&world.rates.result) = Ok(test_rates());
    world.rates.gate.block_call(1);
    let mut harness = Harness::new(world.services());
    world.rates.gate.wait_entered(Duration::from_secs(2));
    harness.wait_snapshots();
    harness.wait_catalog();
    harness.drain();

    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "100 usd in eur".into(),
        },
    );
    assert!(
        !row_ids(&vm).iter().any(|id| id.starts_with("calculator:")),
        "currency conversion needs rates before producing rows: {:?}",
        row_ids(&vm)
    );

    world.rates.gate.release();
    assert!(
        harness
            .engine
            .shared
            .wait_rates_refresh_idle(Duration::from_secs(3))
    );
    let actions = harness.drain_actions();
    let refreshes = actions
        .iter()
        .filter(|action| matches!(action, PaletteAction::RefreshProviderSearch))
        .count();
    assert_eq!(
        refreshes, 1,
        "published rates should correct one visible currency query: {actions:?}"
    );

    let vm = harness
        .engine
        .apply_action(&mut harness.state, PaletteAction::RefreshProviderSearch);
    let result = vm
        .rows
        .iter()
        .find(|row| row.item.id.as_str() == "calculator:result")
        .expect("currency result row after rates refresh");
    assert_eq!(result.item.label, "92.00 EUR");
    let actions = harness.drain_actions();
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, PaletteAction::RefreshProviderSearch)),
        "applying the rates refresh must not emit another refresh: {actions:?}"
    );
}

#[test]
fn rates_landing_between_search_and_context_publish_emits_one_refresh() {
    let world = World::new();
    *lock(&world.rates.result) = Ok(test_rates());
    world.rates.gate.block_call(1);
    let mut harness = Harness::new(world.services());
    world.rates.gate.wait_entered(Duration::from_secs(2));
    harness.wait_snapshots();
    harness.wait_catalog();
    harness.drain();

    let rates = world.rates.clone();
    harness
        .engine
        .shared
        .set_provider_search_hook(move |shared| {
            rates.gate.release();
            assert!(shared.wait_rates_refresh_idle(Duration::from_secs(3)));
        });
    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "100 usd in eur".into(),
        },
    );
    assert!(!row_ids(&vm).iter().any(|id| id.starts_with("calculator:")));
    let actions = harness.drain_actions();
    assert_eq!(
        actions
            .iter()
            .filter(|action| matches!(action, PaletteAction::RefreshProviderSearch))
            .count(),
        1,
        "rates landing before context publication must emit one refresh: {actions:?}"
    );
    let vm = harness
        .engine
        .apply_action(&mut harness.state, PaletteAction::RefreshProviderSearch);
    let result = vm
        .rows
        .iter()
        .find(|row| row.item.id.as_str() == "calculator:result")
        .expect("currency result row after rates refresh");
    assert_eq!(result.item.label, "92.00 EUR");
}

#[test]
fn rates_refresh_with_unchanged_rows_emits_nothing() {
    let world = World::new();
    *lock(&world.bookmarks.bookmarks) = vec![bookmark("Rhino", "https://rhino.test/", "Edge")];
    *lock(&world.rates.result) = Ok(test_rates());
    world.rates.gate.block_call(1);
    let mut harness = Harness::new(world.services());
    world.rates.gate.wait_entered(Duration::from_secs(2));
    harness.wait_snapshots();
    harness.wait_catalog();
    harness.drain();

    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "rhino".into(),
        },
    );
    assert!(row_ids(&vm).contains(&"bookmark:https://rhino.test/"));
    world.rates.gate.release();
    assert!(
        harness
            .engine
            .shared
            .wait_rates_refresh_idle(Duration::from_secs(3))
    );
    let actions = harness.drain_actions();
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, PaletteAction::RefreshProviderSearch)),
        "rates that do not change visible rows must emit nothing: {actions:?}"
    );
}

#[test]
fn rapid_global_find_queries_retire_superseded_request_flags() {
    let gate = Arc::new(Gate::new());
    let gate_for_search = Arc::clone(&gate);
    let files = TestFiles::new(
        Arc::new(move |query| {
            gate_for_search.enter();
            Some(Ok(vec![file_item(&format!("file:{query}"), query)]))
        }),
        Arc::new(|_| Ok(Vec::new())),
    );
    let world = World::with_files(files);
    let mut harness = Harness::new(world.services());
    harness.wait_catalog();
    harness.drain();
    gate.block_call(1);
    let session = harness.state.session_id;

    harness.engine.dispatch(
        vec![Effect::LoadGlobalFiles {
            request: RequestId::new(1),
            session,
            query: "q0".into(),
        }],
        &harness.state,
    );
    gate.wait_entered(Duration::from_secs(2));
    for index in 1..=1_000u64 {
        harness.engine.dispatch(
            vec![Effect::LoadGlobalFiles {
                request: RequestId::new(index + 1),
                session,
                query: format!("q{index}"),
            }],
            &harness.state,
        );
    }
    assert!(
        harness.engine.shared.request_flag_count() <= 2,
        "superseded @find jobs leaked request flags: {}",
        harness.engine.shared.request_flag_count()
    );
    gate.release();
    assert!(
        harness
            .engine
            .shared
            .search_lanes
            .global_find
            .wait_idle(Duration::from_secs(5))
    );
    assert!(
        harness.engine.shared.request_flag_count() <= 2,
        "drained @find lane retained request flags: {}",
        harness.engine.shared.request_flag_count()
    );
}

#[test]
fn cancelled_pending_global_find_retires_request_flag() {
    let gate = Arc::new(Gate::new());
    let gate_for_search = Arc::clone(&gate);
    let files = TestFiles::new(
        Arc::new(move |query| {
            gate_for_search.enter();
            Some(Ok(vec![file_item(&format!("file:{query}"), query)]))
        }),
        Arc::new(|_| Ok(Vec::new())),
    );
    let world = World::with_files(files);
    let mut harness = Harness::new(world.services());
    harness.wait_catalog();
    harness.drain();
    gate.block_call(1);
    let session = harness.state.session_id;

    harness.engine.dispatch(
        vec![Effect::LoadGlobalFiles {
            request: RequestId::new(10),
            session,
            query: "first".into(),
        }],
        &harness.state,
    );
    gate.wait_entered(Duration::from_secs(2));
    harness.engine.dispatch(
        vec![Effect::LoadGlobalFiles {
            request: RequestId::new(11),
            session,
            query: "pending".into(),
        }],
        &harness.state,
    );
    harness.engine.dispatch(
        vec![Effect::CancelRequest {
            request: RequestId::new(11),
            lane: RequestLane::GlobalFind,
        }],
        &harness.state,
    );
    gate.release();
    assert!(
        harness
            .engine
            .shared
            .search_lanes
            .global_find
            .wait_idle(Duration::from_secs(3))
    );
    assert_eq!(
        harness.engine.shared.request_flag_count(),
        0,
        "cancelled pending @find job must retire its request flag"
    );
}

#[test]
fn late_error_from_superseded_file_search_is_dropped() {
    let gate = Arc::new(Gate::new());
    let gate_for_search = Arc::clone(&gate);
    let files = TestFiles::new(
        Arc::new(move |query| match query {
            "bad" => {
                gate_for_search.enter();
                Some(Err("late boom".into()))
            }
            "good" => Some(Ok(vec![file_item("file:good", "good")])),
            _ => None,
        }),
        Arc::new(|_| Ok(Vec::new())),
    );
    let world = World::with_files(files);
    let files = world.files.clone();
    let mut harness = Harness::new(world.services());
    harness.wait_catalog();
    harness.drain();
    gate.block_call(1);

    let session = harness.state.session_id;
    harness.engine.dispatch(
        vec![Effect::LoadGlobalFiles {
            request: RequestId::new(10),
            session,
            query: "bad".into(),
        }],
        &harness.state,
    );
    gate.wait_entered(Duration::from_secs(2));
    harness.engine.dispatch(
        vec![Effect::LoadGlobalFiles {
            request: RequestId::new(11),
            session,
            query: "good".into(),
        }],
        &harness.state,
    );
    gate.release();
    let mut completions = Vec::new();
    pump_global_until(
        &harness.rx,
        RequestId::new(11),
        Duration::from_secs(2),
        &mut completions,
    );
    assert!(
        harness
            .engine
            .shared
            .search_lanes
            .global_find
            .wait_idle(Duration::from_secs(2))
    );
    global_completions_now(&harness.rx, &mut completions);
    assert!(
        completions
            .iter()
            .all(|(request, _)| *request != RequestId::new(10)),
        "late error for superseded query must be dropped: {completions:?}"
    );
    let (_, result) = completions
        .iter()
        .find(|(request, _)| *request == RequestId::new(11))
        .unwrap();
    assert_eq!(result.as_ref().unwrap()[0].id.as_str(), "file:good");
    assert_eq!(*lock(&files.indexed_calls), vec!["bad", "good"]);
}

#[test]
fn burst_typing_runs_at_most_the_first_and_last_query() {
    let gate = Arc::new(Gate::new());
    let gate_for_search = Arc::clone(&gate);
    let files = TestFiles::new(
        Arc::new(move |query| {
            if query == "q1" {
                gate_for_search.enter();
            }
            Some(Ok(vec![file_item(&format!("file:{query}"), query)]))
        }),
        Arc::new(|_| Ok(Vec::new())),
    );
    let world = World::with_files(files);
    let files = world.files.clone();
    let mut harness = Harness::new(world.services());
    harness.wait_catalog();
    harness.drain();
    gate.block_call(1);
    let session = harness.state.session_id;

    harness.engine.dispatch(
        vec![Effect::LoadGlobalFiles {
            request: RequestId::new(20),
            session,
            query: "q1".into(),
        }],
        &harness.state,
    );
    gate.wait_entered(Duration::from_secs(2));
    for (request, query) in [(21, "q2"), (22, "q3"), (23, "q4")] {
        harness.engine.dispatch(
            vec![Effect::LoadGlobalFiles {
                request: RequestId::new(request),
                session,
                query: query.into(),
            }],
            &harness.state,
        );
    }
    gate.release();
    let mut completions = Vec::new();
    pump_global_until(
        &harness.rx,
        RequestId::new(23),
        Duration::from_secs(2),
        &mut completions,
    );
    assert!(
        harness
            .engine
            .shared
            .search_lanes
            .global_find
            .wait_idle(Duration::from_secs(2))
    );
    global_completions_now(&harness.rx, &mut completions);
    assert_eq!(*lock(&files.indexed_calls), vec!["q1", "q4"]);
    assert_eq!(completions.len(), 1);
    assert_eq!(completions[0].0, RequestId::new(23));
    assert_eq!(completions[0].1.as_ref().unwrap()[0].id.as_str(), "file:q4");
}

#[test]
fn superseded_fallback_is_cancelled_before_global_search() {
    let gate = Arc::new(Gate::new());
    let gate_for_search = Arc::clone(&gate);
    let files = TestFiles::new(
        Arc::new(move |query| {
            if query == "old" {
                gate_for_search.enter();
            }
            None
        }),
        Arc::new(|query| Ok(vec![file_item(&format!("file:{query}"), query)])),
    );
    let world = World::with_files(files);
    let files = world.files.clone();
    let mut harness = Harness::new(world.services());
    harness.wait_catalog();
    harness.drain();
    gate.block_call(1);
    let session = harness.state.session_id;

    harness.engine.dispatch(
        vec![Effect::LoadGlobalFiles {
            request: RequestId::new(30),
            session,
            query: "old".into(),
        }],
        &harness.state,
    );
    gate.wait_entered(Duration::from_secs(2));
    // Replace the job while its indexed call is blocked. When it returns None
    // it must be cancelled before the coalescing delay/global() fallback.
    harness.engine.dispatch(
        vec![Effect::LoadGlobalFiles {
            request: RequestId::new(31),
            session,
            query: "new".into(),
        }],
        &harness.state,
    );
    gate.release();
    let mut completions = Vec::new();
    pump_global_until(
        &harness.rx,
        RequestId::new(31),
        Duration::from_secs(2),
        &mut completions,
    );
    assert!(
        harness
            .engine
            .shared
            .search_lanes
            .global_find
            .wait_idle(Duration::from_secs(2))
    );
    assert_eq!(*lock(&files.global_calls), vec!["new"]);
    assert_eq!(*lock(&files.indexed_calls), vec!["old", "new"]);
}

#[test]
fn hide_reopen_refreshes_snapshots_only_while_visible_and_discards_hidden_result() {
    let world = World::new();
    *lock(&world.processes.processes) = vec![process(1, "first.exe")];
    *lock(&world.bookmarks.bookmarks) = vec![bookmark("Old", "https://old.test/", "Chrome")];
    let mut harness = Harness::new(world.services());
    harness.wait_snapshots();
    harness.wait_catalog();
    harness.drain();
    let initial_revision = harness.engine.shared.snapshots.revision();
    assert_eq!(world.processes.gate.calls(), 1);
    let bookmark_calls_hidden = world.bookmarks.gate.calls();

    // Hidden + stale must not schedule any refresh.
    world
        .clock
        .advance(PROCESS_SNAPSHOT_MAX_AGE_MS + BOOKMARK_SNAPSHOT_MAX_AGE_MS + 10);
    harness.engine.palette_hidden();
    assert!(!harness.engine.shared.snapshots.is_visible());
    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "kill first".into(),
        },
    );
    assert!(row_ids(&vm).contains(&"process:kill:first.exe"));
    assert_eq!(world.processes.gate.calls(), 1);
    assert_eq!(world.bookmarks.gate.calls(), bookmark_calls_hidden);

    // Show schedules background refreshes; new data becomes searchable after
    // the refresh lanes finish.
    *lock(&world.processes.processes) = vec![process(2, "second.exe")];
    *lock(&world.bookmarks.bookmarks) = vec![bookmark("New", "https://new.test/", "Edge")];
    harness.engine.palette_shown(None);
    assert!(
        harness
            .engine
            .shared
            .search_lanes
            .process_refresh
            .wait_idle(Duration::from_secs(2))
    );
    assert!(
        harness
            .engine
            .shared
            .search_lanes
            .bookmark_refresh
            .wait_idle(Duration::from_secs(2))
    );
    assert_eq!(world.processes.gate.calls(), 2);
    assert!(world.bookmarks.gate.calls() > bookmark_calls_hidden);
    assert!(harness.engine.shared.snapshots.revision() > initial_revision);
    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "kill second".into(),
        },
    );
    assert!(row_ids(&vm).contains(&"process:kill:second.exe"));
    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "new".into(),
        },
    );
    assert!(row_ids(&vm).contains(&"bookmark:https://new.test/"));

    // A refresh already running when the palette hides is discarded.
    let before_hidden = harness.engine.shared.snapshots.revision();
    *lock(&world.processes.processes) = vec![process(3, "third.exe")];
    world.processes.gate.block_call(3);
    world.clock.advance(PROCESS_SNAPSHOT_MAX_AGE_MS + 1);
    harness.engine.palette_shown(None);
    world.processes.gate.wait_entered(Duration::from_secs(2));
    harness.engine.palette_hidden();
    world.processes.gate.release();
    assert!(
        harness
            .engine
            .shared
            .search_lanes
            .process_refresh
            .wait_idle(Duration::from_secs(2))
    );
    assert_eq!(
        harness.engine.shared.snapshots.revision(),
        before_hidden,
        "refresh finishing after hide must not replace the snapshot"
    );
    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "kill third".into(),
        },
    );
    assert!(
        !row_ids(&vm).contains(&"process:kill:third.exe"),
        "discarded hidden refresh must not surface third.exe: {:?}",
        row_ids(&vm)
    );
}

#[test]
fn shutdown_with_stalled_job_returns_promptly() {
    let gate = Arc::new(Gate::new());
    let gate_for_search = Arc::clone(&gate);
    let files = TestFiles::new(
        Arc::new(move |_| {
            gate_for_search.enter();
            Some(Ok(Vec::new()))
        }),
        Arc::new(|_| Ok(Vec::new())),
    );
    let world = World::with_files(files);
    let mut harness = Harness::new(world.services());
    harness.wait_catalog();
    harness.drain();
    gate.block_call(1);
    let session = harness.state.session_id;
    harness.engine.dispatch(
        vec![Effect::LoadGlobalFiles {
            request: RequestId::new(50),
            session,
            query: "stalled".into(),
        }],
        &harness.state,
    );
    gate.wait_entered(Duration::from_secs(2));

    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let join = thread::spawn(move || {
        drop(harness);
        let _ = done_tx.send(());
    });
    let dropped_before_release = done_rx.recv_timeout(Duration::from_secs(2));
    gate.release();
    join.join().unwrap();
    assert!(
        dropped_before_release.is_ok(),
        "shutdown must not wait for a stalled worker job"
    );
}

// ── Release benchmark ───────────────────────────────────────────────────────

const LEGACY_PROVIDER_DEBOUNCE_MS: u64 = 150;
const LEGACY_FIND_DEBOUNCE_MS: u64 = 16;

fn synthetic_processes(count: usize) -> Vec<ProcessInfo> {
    (0..count)
        .map(|index| ProcessInfo {
            pid: 10_000 + index as u32,
            name: format!("demo-{index:03}"),
            memory_bytes: (count - index) as u64 * 1024 * 1024,
            exe_path: None,
        })
        .collect()
}

fn synthetic_bookmarks(count: usize) -> Vec<Bookmark> {
    (0..count)
        .map(|index| {
            if index < 20 {
                bookmark(
                    &format!("Kill demo-{index:03}"),
                    &format!("https://demo-{index:03}.test/"),
                    "Chrome",
                )
            } else {
                bookmark(
                    &format!("Unrelated bookmark {index}"),
                    &format!("https://example.test/{index}"),
                    "Edge",
                )
            }
        })
        .collect()
}

fn legacy_provider_latency(
    processes: Vec<ProcessInfo>,
    bookmarks: Vec<Bookmark>,
    query: String,
) -> Duration {
    let (tx, rx) = std::sync::mpsc::channel();
    let start = Instant::now();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(LEGACY_PROVIDER_DEBOUNCE_MS));
        let mut host = MemoryHost::new();
        host.processes = processes;
        host.bookmarks = bookmarks;
        let rows = search_providers(&query, &mut host);
        let _ = tx.send(rows.len());
    });
    let rows = rx.recv().expect("legacy provider result");
    let elapsed = start.elapsed();
    assert!(rows > 0, "legacy provider result should have rows");
    elapsed
}

fn legacy_indexed_latency(index: FileIndex, query: String) -> Duration {
    let (tx, rx) = std::sync::mpsc::channel();
    let start = Instant::now();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(LEGACY_FIND_DEBOUNCE_MS));
        let rows = bench_indexed(&index, &query).map(|result| result.map(|rows| rows.len()));
        let _ = tx.send(rows);
    });
    let rows = rx.recv().expect("legacy indexed result");
    let elapsed = start.elapsed();
    assert!(
        matches!(rows, Some(Ok(count)) if count > 0),
        "legacy indexed result should have rows"
    );
    elapsed
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

fn percentile(sorted: &[f64], percentile: f64) -> f64 {
    let rank = ((percentile / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

fn print_stats(label: &str, mut samples: Vec<f64>) {
    samples.sort_by(|a, b| a.total_cmp(b));
    let n = samples.len();
    println!(
        "{label:<34} {:>4} {:>10.4} {:>10.4} {:>10.4} {:>10.4}",
        n,
        percentile(&samples, 50.0),
        percentile(&samples, 95.0),
        percentile(&samples, 99.0),
        samples[n - 1]
    );
}

#[test]
#[ignore]
fn bench_search_latency_before_after() {
    // Synthetic data only: no profile, browser store, clipboard, Everything or
    // desktop process enumeration is read.
    const SAMPLES: usize = 20;
    const PROCESS_COUNT: usize = 200;
    const BOOKMARK_COUNT: usize = 400;
    let processes = synthetic_processes(PROCESS_COUNT);
    let bookmarks = synthetic_bookmarks(BOOKMARK_COUNT);
    let queries: Vec<String> = (0..SAMPLES)
        .map(|index| format!("kill demo-{index:03}"))
        .collect();

    let index = FileIndex::open_in_memory().unwrap();
    for entry in 0..1_000 {
        index
            .upsert_path(
                &format!(
                    "C:/synthetic/Desktop/project-{:02}/report-{entry:04}.txt",
                    entry % 40
                ),
                entry as i64,
                1,
            )
            .unwrap();
    }

    let world = World::new();
    *lock(&world.processes.processes) = processes.clone();
    *lock(&world.bookmarks.bookmarks) = bookmarks.clone();
    let services = world.services_with_files(Arc::new(BenchFiles {
        index: index.clone(),
    }));
    let mut harness = Harness::new(services);
    harness.wait_snapshots();
    harness.wait_catalog();
    harness.drain();

    let mut before_provider = Vec::new();
    for query in &queries {
        before_provider.push(ms(legacy_provider_latency(
            processes.clone(),
            bookmarks.clone(),
            query.clone(),
        )));
    }

    let mut after_provider = Vec::new();
    let session = harness.state.session_id;
    for query in &queries {
        let start = Instant::now();
        let vm = harness.engine.apply_action(
            &mut harness.state,
            PaletteAction::SetQuery {
                query: query.clone(),
            },
        );
        let count = row_ids(&vm)
            .iter()
            .filter(|id| id.starts_with("process:kill:") || id.starts_with("bookmark:"))
            .count();
        assert!(count > 0, "provider result should have rows for {query}");
        let elapsed = start.elapsed();
        let _ = std::hint::black_box(count);
        after_provider.push(ms(elapsed));
    }

    let mut before_indexed = Vec::new();
    for _ in 0..SAMPLES {
        before_indexed.push(ms(legacy_indexed_latency(index.clone(), "report".into())));
    }

    let mut after_indexed = Vec::new();
    for sample in 0..SAMPLES {
        let request = RequestId::new(10_000 + sample as u64);
        let start = Instant::now();
        harness.engine.dispatch(
            vec![Effect::LoadGlobalFiles {
                request,
                session,
                query: "report".into(),
            }],
            &harness.state,
        );
        let mut found = None;
        while found.is_none() {
            while let Ok(event) = harness.rx.try_recv() {
                if let EngineEvent::Action(PaletteAction::CompleteGlobalFind {
                    request: completed,
                    result,
                }) = event
                    && completed == request
                {
                    found = Some(result);
                    break;
                }
            }
            if found.is_none() {
                thread::yield_now();
            }
        }
        let rows = found.unwrap().expect("indexed rows").len();
        assert!(rows > 0);
        let elapsed = start.elapsed();
        let _ = std::hint::black_box(rows);
        after_indexed.push(ms(elapsed));
    }

    let context = ToolsContext::new(1_797_681_600_000, "UTC");
    let mut rate_map = HashMap::new();
    rate_map.insert("USD".to_string(), 1.0);
    rate_map.insert("EUR".to_string(), 0.92);
    let rates = CurrencyRates {
        base: "USD".into(),
        date: "2026-12-20".into(),
        rates: rate_map,
    };
    let groups = load_process_groups_from(&processes);
    let snapshot = ProviderSearchSnapshot {
        process_groups: Some(&groups),
        bookmarks: Some(&bookmarks),
    };

    let mut calculator = Vec::new();
    let mut bookmark_cost = Vec::new();
    let mut process_cost = Vec::new();
    let mut provider_cost = Vec::new();
    for _ in 0..200 {
        let start = Instant::now();
        let rows = calculator_search_commands_with_rates("100 usd in eur", &context, Some(&rates));
        calculator.push(ms(start.elapsed()));
        let _ = std::hint::black_box(rows.len());

        let start = Instant::now();
        let rows = bookmark_search_from(&bookmarks, "kill demo-000");
        bookmark_cost.push(ms(start.elapsed()));
        let _ = std::hint::black_box(rows.len());

        let start = Instant::now();
        let rows = process_search_from_groups(&groups, "kill demo-000");
        process_cost.push(ms(start.elapsed()));
        let _ = std::hint::black_box(rows.len());

        let start = Instant::now();
        let rows =
            search_providers_from_snapshot("kill demo-000", &snapshot, Some(&rates), &context);
        provider_cost.push(ms(start.elapsed()));
        let _ = std::hint::black_box(rows.len());
    }

    let mut indexed_cost = Vec::new();
    for _ in 0..50 {
        let start = Instant::now();
        let rows = index.search("report", 50).unwrap();
        indexed_cost.push(ms(start.elapsed()));
        let _ = std::hint::black_box(rows.len());
    }

    let tree = tempfile::tempdir().unwrap();
    for entry in 0..400 {
        let group = tree.path().join(format!("group-{:02}", entry % 20));
        std::fs::create_dir_all(&group).unwrap();
        std::fs::write(group.join(format!("report-{entry:04}.txt")), b"synthetic").unwrap();
    }
    let tree_root = tree.path().to_string_lossy().into_owned();
    let mut walk_cost = Vec::new();
    for _ in 0..10 {
        let start = Instant::now();
        let entries = commandeer_files::list_files_recursive(&tree_root, 50_000).unwrap();
        walk_cost.push(ms(start.elapsed()));
        let _ = std::hint::black_box(entries.len());
    }

    println!("Commandeer search latency bench (release, synthetic data only)");
    println!(
        "{:<34} {:>4} {:>10} {:>10} {:>10} {:>10}",
        "scenario", "n", "p50_ms", "p95_ms", "p99_ms", "max_ms"
    );
    print_stats("provider_result_before", before_provider);
    print_stats("provider_result_after", after_provider);
    print_stats("indexed_file_result_before", before_indexed);
    print_stats("indexed_file_result_after", after_indexed);
    print_stats("cost_calculator_rates_snapshot", calculator);
    print_stats("cost_bookmarks_snapshot_400", bookmark_cost);
    print_stats("cost_processes_snapshot_200", process_cost);
    print_stats("cost_provider_search_snapshot", provider_cost);
    print_stats("cost_indexed_fts_inmemory_1000", indexed_cost);
    print_stats("cost_folder_walk_synthetic_400", walk_cost);
    println!(
        "legacy before policy: provider thread sleep {} ms; indexed @find sleep {} ms (063175e).",
        LEGACY_PROVIDER_DEBOUNCE_MS, LEGACY_FIND_DEBOUNCE_MS
    );
}

#[test]
#[ignore]
fn bench_bookmark_search_20000_ht_before_after() {
    // Broad bookmark query over a synthetic 20,000-entry snapshot. Every name
    // starts with "Example" so "ex" matches all rows in both paths (URL
    // schemes are no longer matchable, so the historical "ht" matches none).
    const BOOKMARK_COUNT: usize = 20_000;
    const BEFORE_SAMPLES: usize = 60;
    const AFTER_SAMPLES: usize = 300;
    let bookmarks: Vec<Bookmark> = (0..BOOKMARK_COUNT)
        .map(|index| {
            bookmark(
                &format!("Example bookmark {index:05}"),
                &format!("https://site-{:03}.example.test/path/{index}", index % 500),
                "Chrome",
            )
        })
        .collect();
    let prepared = PreparedBookmarks::new(&bookmarks);
    let raw_snapshot = ProviderSearchSnapshot {
        process_groups: None,
        bookmarks: Some(&bookmarks),
    };
    let prepared_snapshot = PreparedProviderSearchSnapshot {
        process_groups: None,
        bookmarks: Some(&prepared),
    };
    let context = ToolsContext::new(1_797_681_600_000, "UTC");

    let expected_rows = search_providers_from_snapshot("ex", &raw_snapshot, None, &context).len();
    assert_eq!(expected_rows, BOOKMARK_COUNT);

    let mut before = Vec::with_capacity(BEFORE_SAMPLES);
    for _ in 0..BEFORE_SAMPLES {
        let start = Instant::now();
        let rows = search_providers_from_snapshot("ex", &raw_snapshot, None, &context);
        before.push(ms(start.elapsed()));
        assert_eq!(rows.len(), expected_rows);
        let _ = std::hint::black_box(rows.len());
    }

    let after_rows =
        search_provider_rows_from_prepared_snapshot("ex", &prepared_snapshot, None, &context);
    assert_eq!(after_rows.len(), expected_rows);
    drop(after_rows);

    let mut after = Vec::with_capacity(AFTER_SAMPLES);
    for _ in 0..AFTER_SAMPLES {
        let start = Instant::now();
        let rows =
            search_provider_rows_from_prepared_snapshot("ex", &prepared_snapshot, None, &context);
        after.push(ms(start.elapsed()));
        assert_eq!(rows.len(), expected_rows);
        let _ = std::hint::black_box(rows.len());
    }

    after.sort_by(|a, b| a.total_cmp(b));
    before.sort_by(|a, b| a.total_cmp(b));
    let before_p50 = percentile(&before, 50.0);
    let before_p95 = percentile(&before, 95.0);
    let after_p50 = percentile(&after, 50.0);
    let after_p95 = percentile(&after, 95.0);
    println!(
        "Bookmark search bench: 20,000 synthetic bookmarks, query \"ex\", {BOOKMARK_COUNT} matches"
    );
    println!(
        "before (raw snapshot search): n={BEFORE_SAMPLES} p50={before_p50:.4} ms p95={before_p95:.4} ms max={:.4} ms",
        before[before.len() - 1]
    );
    println!(
        "after (prepared shared rows): n={AFTER_SAMPLES} p50={after_p50:.4} ms p95={after_p95:.4} ms max={:.4} ms",
        after[after.len() - 1]
    );
    assert!(
        after_p95 < 2.0,
        "prepared bookmark search p95 {after_p95:.4} ms exceeds 2 ms target"
    );
}

#[test]
fn inline_files_are_index_only_bounded_and_replace_untouched_fallback() {
    use crate::services::{IndexedFileBatch, IndexedFileCandidate};
    let batch = IndexedFileBatch {
        items: vec![
            IndexedFileCandidate {
                path: "C:/elsewhere/qwerty.pdf".into(),
                modified: 0,
                size: 0,
            },
            IndexedFileCandidate {
                path: "C:/Explorer/deep/qwerty.pdf".into(),
                modified: 0,
                size: 0,
            },
            IndexedFileCandidate {
                path: "C:/Explorer/qwerty.pdf".into(),
                modified: 0,
                size: 0,
            },
            IndexedFileCandidate {
                path: "C:/other/qwerty.pdf".into(),
                modified: 0,
                size: 0,
            },
        ],
        truncated: false,
    };
    let batch_for_search = batch.clone();
    let files = TestFiles::new(
        Arc::new(|_| panic!("inline path must never use indexed @find fallback")),
        Arc::new(|_| panic!("inline path must never use Everything/walk global search")),
    )
    .with_inline(
        Arc::new(move |query, limit, cancel| {
            assert!(!cancel.load(Ordering::SeqCst));
            assert_eq!(limit, 50);
            Some(Ok(if query == "qwerty" {
                batch_for_search.clone()
            } else {
                IndexedFileBatch::default()
            }))
        }),
        Some("C:/Explorer".into()),
    );
    let world = World::with_files(files);
    let files = world.files.clone();
    let mut harness = Harness::new(world.services());
    harness.wait_catalog();
    harness.drain();

    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "qwerty".into(),
        },
    );
    // Pending inline lookup: row 0 is the safe file-search affordance, never web.
    assert_eq!(row_ids(&vm)[0], "fallback:files");
    assert_ne!(row_ids(&vm)[0], "fallback:web");

    assert!(
        harness
            .engine
            .shared
            .search_lanes
            .inline_files
            .wait_idle(Duration::from_secs(2))
    );
    let actions = drain_actions_now(&harness.rx);
    let completion = actions
        .into_iter()
        .find_map(|action| match action {
            PaletteAction::CompleteInlineFiles {
                request,
                session,
                query_revision,
                result,
            } => Some((request, session, query_revision, result)),
            _ => None,
        })
        .expect("inline file completion");
    assert_eq!(completion.1, harness.state.session_id);
    assert_eq!(completion.2, harness.state.query_revision);
    let result = completion.3.expect("inline lookup result");
    assert_eq!(result.items.len(), 3);
    assert!(result.has_more);
    assert_eq!(result.items[0].id.as_str(), "file:C:/Explorer/qwerty.pdf");
    assert_eq!(
        result.items[1].id.as_str(),
        "file:C:/Explorer/deep/qwerty.pdf"
    );
    assert_eq!(result.items[0].label, "qwerty.pdf");
    assert!(result.items.iter().all(|item| item.sublabel.is_some()));

    let vm = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::CompleteInlineFiles {
            request: completion.0,
            session: completion.1,
            query_revision: completion.2,
            result: Ok(result),
        },
    );
    let ids = row_ids(&vm);
    assert_eq!(ids[0], "file:C:/Explorer/qwerty.pdf");
    assert!(ids.contains(&"fallback:show-all-files"));
    assert!(ids.contains(&"fallback:search-folder"));
    assert!(
        !ids.iter()
            .any(|id| *id == "fallback:web" || *id == "fallback:github")
    );
    assert_eq!(*lock(&files.inline_calls), vec!["qwerty"]);
    assert!(lock(&files.indexed_calls).is_empty());
    assert!(lock(&files.global_calls).is_empty());

    // Short non-file queries skip the inline lookup entirely.
    let _ = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery { query: "ab".into() },
    );
    assert_eq!(*lock(&files.inline_calls), vec!["qwerty"]);
}

#[test]
fn inline_files_discard_superseded_and_dismissed_work() {
    use crate::services::{IndexedFileBatch, IndexedFileCandidate};
    let gate = Arc::new(Gate::new());
    let gate_for_search = Arc::clone(&gate);
    let files = TestFiles::new(
        Arc::new(|_| panic!("inline path must not call indexed fallback")),
        Arc::new(|_| panic!("inline path must not call Everything/walk")),
    )
    .with_inline(
        Arc::new(move |query, _, _| {
            gate_for_search.enter();
            Some(Ok(IndexedFileBatch {
                items: vec![IndexedFileCandidate {
                    path: format!("C:/synthetic/{query}.txt"),
                    modified: 0,
                    size: 0,
                }],
                truncated: false,
            }))
        }),
        None,
    );
    let world = World::with_files(files);
    let files = world.files.clone();
    let mut harness = Harness::new(world.services());
    harness.wait_catalog();
    harness.drain();
    gate.block_call(1);

    let _ = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "alpha".into(),
        },
    );
    gate.wait_entered(Duration::from_secs(2));
    let _ = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "beta".into(),
        },
    );
    let _ = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "alpha".into(),
        },
    );
    gate.release();
    assert!(
        harness
            .engine
            .shared
            .search_lanes
            .inline_files
            .wait_idle(Duration::from_secs(2))
    );
    let actions = drain_actions_now(&harness.rx);
    let completions: Vec<_> = actions
        .into_iter()
        .filter_map(|action| match action {
            PaletteAction::CompleteInlineFiles {
                request,
                session,
                query_revision,
                result,
            } => Some((request, session, query_revision, result)),
            _ => None,
        })
        .collect();
    assert_eq!(completions.len(), 1, "only newest alpha revision lands");
    let active = harness
        .state
        .requests
        .inline_files
        .as_ref()
        .expect("newest request active");
    assert_eq!(completions[0].0, active.id);
    assert_eq!(completions[0].2, harness.state.query_revision);
    assert_eq!(
        completions[0].3.as_ref().unwrap().items[0].id.as_str(),
        "file:C:/synthetic/alpha.txt"
    );

    // Dismiss while a lookup is running cancels it; reopen/type starts fresh.
    gate.block_call(3);
    let _ = harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "gamma".into(),
        },
    );
    gate.wait_entered(Duration::from_secs(2));
    let effects = harness.state.apply(PaletteAction::Dismiss);
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::CancelRequest {
            lane: RequestLane::InlineFiles,
            ..
        }
    )));
    let _ = harness.engine.dispatch(effects, &harness.state);
    harness.drain();
    gate.release();
    assert!(
        harness
            .engine
            .shared
            .search_lanes
            .inline_files
            .wait_idle(Duration::from_secs(2))
    );
    let actions = drain_actions_now(&harness.rx);
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, PaletteAction::CompleteInlineFiles { .. })),
        "dismissed inline job must not publish: {actions:?}"
    );
    assert_eq!(*lock(&files.inline_calls), vec!["alpha", "alpha", "gamma"]);
}
