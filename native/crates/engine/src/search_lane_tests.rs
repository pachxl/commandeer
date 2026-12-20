//! Deterministic tests for immediate provider results, snapshot refresh and
//! replaceable search lanes. All external sources are gates/fakes; no test
//! sleeps to wait for a timer or touches a real profile/browser/process list.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::Receiver;
use commandeer_core::palette::{
    Command, CommandSource, Effect, ItemPayload, PaletteAction, PaletteItem, PaletteState,
    RequestId, initial_state,
};
use commandeer_core::ranking::FrecencyStore;
use commandeer_files::{Bookmark, FileIndex};
use commandeer_providers::host::MemoryHost;
use commandeer_providers::{
    AppInfo, AudioDevice, BOOKMARKS_PROVIDER, CALCULATOR_PROVIDER, ClipboardItem, FeatureFlags,
    FeatureToggle, MonitorInputs, PROCESSES_PROVIDER, ProcessInfo, ProviderCommand,
    ProviderSearchCost, ProviderSearchSnapshot, bookmark_search_from,
    calculator_search_commands_with_rates, load_process_groups_from, process_search_from_groups,
    search_providers, search_providers_from_snapshot,
};
use commandeer_services::{
    AppConfig, AppPaths, CommandOverride, Note, Quicklink, ScriptInfo, Theme,
};
use commandeer_tools::{CurrencyRates, ToolsContext};

use crate::engine::{Engine, EngineEvent};
use crate::search_lane::{
    BOOKMARK_SNAPSHOT_MAX_AGE_MS, PROCESS_SNAPSHOT_MAX_AGE_MS, ProviderAdopt, ProviderSearchState,
};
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
        state.entered = false;
        state.released = false;
    }

    fn enter(&self) {
        let mut state = lock(&self.state);
        state.calls += 1;
        let call = state.calls;
        if state.block_call == Some(call) {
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

struct TestClipboard;
impl ClipboardBackend for TestClipboard {
    fn read_history(&self) -> Result<Vec<ClipboardItem>, String> {
        Ok(Vec::new())
    }
    fn clear_history(&self) -> Result<(), String> {
        Ok(())
    }
    fn copy_text(&self, _: &str) -> Result<(), String> {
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

type IndexedSearch = Arc<dyn Fn(&str) -> Option<Result<Vec<PaletteItem>, String>> + Send + Sync>;
type GlobalSearch = Arc<dyn Fn(&str) -> Result<Vec<PaletteItem>, String> + Send + Sync>;

struct TestFiles {
    indexed: IndexedSearch,
    global: GlobalSearch,
    indexed_calls: Arc<Mutex<Vec<String>>>,
    global_calls: Arc<Mutex<Vec<String>>>,
}
impl TestFiles {
    fn new(indexed: IndexedSearch, global: GlobalSearch) -> Self {
        Self {
            indexed,
            global,
            indexed_calls: Arc::new(Mutex::new(Vec::new())),
            global_calls: Arc::new(Mutex::new(Vec::new())),
        }
    }
    fn default_none() -> Self {
        Self::new(Arc::new(|_| None), Arc::new(|_| Ok(Vec::new())))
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
            shell: Arc::new(TestShell),
            bookmarks: self.bookmarks.clone(),
            clipboard: Arc::new(TestClipboard),
            processes: self.processes.clone(),
            audio: Arc::new(TestAudio),
            monitors: Arc::new(TestMonitors),
            windows: Arc::new(TestWindows),
            rates: Arc::new(TestRates),
            files,
            clock: self.clock.clone(),
        }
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

fn bookmark(name: &str, url: &str, browser: &str) -> Bookmark {
    Bookmark {
        name: name.to_string(),
        url: url.to_string(),
        browser: browser.to_string(),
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

    fn provider_completions_now(&mut self) -> Vec<(RequestId, Result<Vec<Command>, String>)> {
        let mut out = Vec::new();
        while let Ok(event) = self.rx.try_recv() {
            if let EngineEvent::Action(PaletteAction::CompleteProviderSearch { request, result }) =
                event
            {
                out.push((request, result));
            }
        }
        out
    }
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
    harness.drain();

    // The provider result is emitted synchronously during the keystroke
    // dispatch: try_recv sees it immediately without any worker/timer wait.
    harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "2+2".into(),
        },
    );
    let completions = harness.provider_completions_now();
    assert_eq!(completions.len(), 1);
    let rows = completions[0].1.as_ref().expect("calculator rows");
    let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(ids, vec!["calculator:result", "calculator:google"]);
    assert_eq!(rows[0].label, "4");

    // Bookmark, process and calculator sources arrive in one atomic result.
    harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "kill demo".into(),
        },
    );
    let completions = harness.provider_completions_now();
    assert_eq!(completions.len(), 1);
    let rows = completions[0].1.as_ref().expect("process + bookmark rows");
    let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["process:kill:demo", "bookmark:https://demo.test/"]
    );

    harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "rhino".into(),
        },
    );
    let completions = harness.provider_completions_now();
    assert_eq!(completions.len(), 1);
    let rows = completions[0].1.as_ref().expect("bookmark row");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id.as_str(), "bookmark:https://rhino.test/");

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
fn stalled_provider_refresh_does_not_delay_search_and_failure_keeps_snapshot() {
    let world = World::new();
    *lock(&world.processes.processes) = vec![process(7, "demo")];
    world.processes.gate.block_call(2);
    let mut harness = Harness::new(world.services());
    harness.wait_snapshots();
    harness.wait_catalog();
    harness.drain();
    let revision = harness.engine.shared.snapshots.revision();

    world.clock.advance(PROCESS_SNAPSHOT_MAX_AGE_MS + 1);
    harness.engine.shared.snapshots.set_visible(true);
    harness.engine.shared.refresh_snapshots_if_needed(false);
    world.processes.gate.wait_entered(Duration::from_secs(2));

    // The snapshot backend is stalled, but the query still returns rows from
    // the warmed snapshot immediately.
    harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "kill demo".into(),
        },
    );
    let completions = harness.provider_completions_now();
    assert_eq!(completions.len(), 1);
    let rows = completions[0].1.as_ref().expect("snapshot rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id.as_str(), "process:kill:demo");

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
    assert!(harness.provider_completions_now().is_empty());
    let groups = harness
        .engine
        .shared
        .snapshots
        .process_groups()
        .expect("previous process snapshot is kept");
    assert!(groups.iter().any(|group| group.name == "demo"));
}

#[test]
fn unchanged_snapshot_and_provider_result_emit_nothing() {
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

    let session = harness.state.session_id;
    harness.state.query = "2+2".into();
    harness.engine.dispatch(
        vec![Effect::SearchProviders {
            request: RequestId::new(40),
            session,
            query: "2+2".into(),
        }],
        &harness.state,
    );
    let first = harness.provider_completions_now();
    assert_eq!(first.len(), 1);
    harness.engine.dispatch(
        vec![Effect::SearchProviders {
            request: RequestId::new(41),
            session,
            query: "2+2".into(),
        }],
        &harness.state,
    );
    assert!(
        harness.provider_completions_now().is_empty(),
        "identical provider result must emit no event"
    );
}

#[test]
fn reversed_provider_completions_and_late_errors_are_stale() {
    let mut state = ProviderSearchState::new();
    let g1 = state.begin();
    let g2 = state.begin();
    let row = |id: &str| ProviderCommand::new(id, id, "icon");
    let mut published = Vec::new();
    match state.adopt(g2, Ok(vec![row("new")])) {
        ProviderAdopt::Publish(Ok(commands)) => published.push(commands[0].id.as_str().to_owned()),
        other => panic!("expected publish, got {other:?}"),
    }
    assert!(matches!(
        state.adopt(g1, Ok(vec![row("old")])),
        ProviderAdopt::Stale
    ));
    assert!(matches!(
        state.adopt(g1, Err("late error".into())),
        ProviderAdopt::Stale
    ));
    assert_eq!(
        state
            .results()
            .iter()
            .map(|command| command.id.as_str().to_owned())
            .collect::<Vec<_>>(),
        vec!["new"]
    );
    assert_eq!(published, vec!["new"]);
    assert!(matches!(
        state.adopt(g2, Ok(vec![row("new")])),
        ProviderAdopt::Unchanged
    ));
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
    harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "kill first".into(),
        },
    );
    let _ = harness.provider_completions_now();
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
    harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "kill second".into(),
        },
    );
    let completions = harness.provider_completions_now();
    assert_eq!(completions.len(), 1);
    let ids: Vec<&str> = completions[0]
        .1
        .as_ref()
        .unwrap()
        .iter()
        .map(|row| row.id.as_str())
        .collect();
    assert!(ids.contains(&"process:kill:second.exe"));
    harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "new".into(),
        },
    );
    let completions = harness.provider_completions_now();
    assert_eq!(completions.len(), 1);
    let ids: Vec<&str> = completions[0]
        .1
        .as_ref()
        .unwrap()
        .iter()
        .map(|row| row.id.as_str())
        .collect();
    assert!(ids.contains(&"bookmark:https://new.test/"));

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
    harness.engine.apply_action(
        &mut harness.state,
        PaletteAction::SetQuery {
            query: "kill third".into(),
        },
    );
    let completions = harness.provider_completions_now();
    assert!(
        completions
            .iter()
            .all(|(_, result)| result.as_ref().is_ok_and(|rows| rows.is_empty())),
        "discarded hidden refresh must not surface third.exe: {completions:?}"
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
        harness.engine.apply_action(
            &mut harness.state,
            PaletteAction::SetQuery {
                query: query.clone(),
            },
        );
        let expected = harness
            .state
            .requests
            .provider_search
            .as_ref()
            .map(|active| active.id)
            .expect("provider search request");
        let mut got = None;
        while got.is_none() {
            while let Ok(event) = harness.rx.try_recv() {
                if let EngineEvent::Action(PaletteAction::CompleteProviderSearch {
                    request,
                    result,
                }) = event
                    && request == expected
                {
                    got = Some(result);
                    break;
                }
            }
            if got.is_none() {
                thread::yield_now();
            }
        }
        let got = got.unwrap();
        let count = got.as_ref().map(Vec::len).unwrap_or(0);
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
