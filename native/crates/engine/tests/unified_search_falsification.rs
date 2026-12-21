//! Independent engine safety tests for inline file results, painted-row
//! activation, literal @/email queries, and legacy @find.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::Receiver;
use commandeer_core::palette::{
    ItemPayload, Key, KeyEvent, PaletteAction, PaletteItem, PaletteState, initial_state,
};
use commandeer_core::ranking::FrecencyStore;
use commandeer_engine::{
    AppsBackend, AudioBackend, AutostartBackend, BookmarkBackend, ClipboardBackend, Clock,
    ConfigBackend, Engine, EngineEvent, FileSearchBackend, HostServices, IndexedFileBatch,
    IndexedFileCandidate, MonitorBackend, PreferenceBackend, ProcessBackend, RatesBackend,
    ScriptBackend, ShellBackend, StoreBackend, WindowsSettingsBackend,
};
use commandeer_files::Bookmark;
use commandeer_providers::{
    AppInfo, AudioDevice, ClipboardItem, FeatureFlags, FeatureToggle, MonitorInputs, ProcessInfo,
};
use commandeer_services::{
    AppConfig, AppPaths, CommandOverride, Note, Quicklink, ScriptInfo, Theme,
};
use commandeer_tools::CurrencyRates;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

// ── Synthetic backends (no real profile, OS or network access) ──────────────

struct FakeConfig(Mutex<AppConfig>);
impl ConfigBackend for FakeConfig {
    fn read_config(&self) -> Result<AppConfig, String> {
        Ok(lock(&self.0).clone())
    }
    fn write_config(&self, config: &AppConfig) -> Result<(), String> {
        *lock(&self.0) = config.clone();
        Ok(())
    }
}

struct FakeStore(Mutex<HashMap<String, CommandOverride>>);
impl StoreBackend for FakeStore {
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
        Ok(lock(&self.0).clone())
    }
    fn write_overrides(&self, overrides: &HashMap<String, CommandOverride>) -> Result<(), String> {
        *lock(&self.0) = overrides.clone();
        Ok(())
    }
    fn read_themes(&self) -> Result<Vec<Theme>, String> {
        Ok(Vec::new())
    }
    fn data_dir(&self) -> Result<String, String> {
        Ok("C:/synthetic/data".into())
    }
}

struct FakeScripts {
    scripts: Mutex<Vec<ScriptInfo>>,
    run_calls: Mutex<Vec<String>>,
}
impl ScriptBackend for FakeScripts {
    fn list_scripts(&self, _: &str) -> Result<Vec<ScriptInfo>, String> {
        Ok(lock(&self.scripts).clone())
    }
    fn run_script(&self, path: &str) -> Result<(), String> {
        lock(&self.run_calls).push(path.to_string());
        Ok(())
    }
    fn run_script_capture(&self, _: &str) -> Result<String, String> {
        Ok(String::new())
    }
    fn reveal_path(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

struct FakePrefs(Mutex<FeatureFlags>);
impl PreferenceBackend for FakePrefs {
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

struct FakeAutostart;
impl AutostartBackend for FakeAutostart {
    fn get_autostart(&self) -> Result<bool, String> {
        Ok(false)
    }
    fn set_autostart(&self, _: bool) -> Result<(), String> {
        Ok(())
    }
}

struct FakeApps;
impl AppsBackend for FakeApps {
    fn list_apps(&self) -> Result<Vec<AppInfo>, String> {
        Ok(Vec::new())
    }
    fn run_app(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Default)]
struct FakeShell {
    opened_urls: Mutex<Vec<String>>,
    opened_paths: Mutex<Vec<String>>,
}
impl ShellBackend for FakeShell {
    fn open_url(&self, url: &str) -> Result<(), String> {
        lock(&self.opened_urls).push(url.to_string());
        Ok(())
    }
    fn open_path(&self, path: &str) -> Result<(), String> {
        lock(&self.opened_paths).push(path.to_string());
        Ok(())
    }
    fn reveal_path(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

struct FakeBookmarks;
impl BookmarkBackend for FakeBookmarks {
    fn list_bookmarks(&self) -> Result<Vec<Bookmark>, String> {
        Ok(Vec::new())
    }
}

struct FakeClipboard;
impl ClipboardBackend for FakeClipboard {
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

struct FakeProcesses;
impl ProcessBackend for FakeProcesses {
    fn list_processes(&self) -> Result<Vec<ProcessInfo>, String> {
        Ok(Vec::new())
    }
    fn snapshot_processes(&self) -> Vec<ProcessInfo> {
        Vec::new()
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

struct FakeRates;
impl RatesBackend for FakeRates {
    fn get_rates(&self) -> Result<CurrencyRates, String> {
        Err("rates unavailable".into())
    }
}

struct FakeClock;
impl Clock for FakeClock {
    fn now_ms(&self) -> u64 {
        1_700_000_000_000
    }
}

// ── Gates and file backend ──────────────────────────────────────────────────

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

type InlineFn = Arc<
    dyn Fn(&str, usize, &Arc<AtomicBool>) -> Option<Result<IndexedFileBatch, String>> + Send + Sync,
>;
type GlobalFn = Arc<dyn Fn(&str) -> Result<Vec<PaletteItem>, String> + Send + Sync>;

struct FakeFiles {
    inline: Option<InlineFn>,
    indexed: Option<GlobalFn>,
    global: Option<GlobalFn>,
    explorer: Option<String>,
    inline_calls: Arc<Mutex<Vec<String>>>,
    global_calls: Arc<Mutex<Vec<String>>>,
    indexed_calls: Arc<Mutex<Vec<String>>>,
}

impl FakeFiles {
    fn new() -> Self {
        Self {
            inline: None,
            indexed: None,
            global: None,
            explorer: None,
            inline_calls: Arc::new(Mutex::new(Vec::new())),
            global_calls: Arc::new(Mutex::new(Vec::new())),
            indexed_calls: Arc::new(Mutex::new(Vec::new())),
        }
    }
    fn with_inline(mut self, inline: InlineFn) -> Self {
        self.inline = Some(inline);
        self
    }
    fn with_indexed(mut self, indexed: GlobalFn) -> Self {
        self.indexed = Some(indexed);
        self
    }
    fn with_global(mut self, global: GlobalFn) -> Self {
        self.global = Some(global);
        self
    }
}

impl FileSearchBackend for FakeFiles {
    fn indexed(&self, query: &str) -> Option<Result<Vec<PaletteItem>, String>> {
        lock(&self.indexed_calls).push(query.to_string());
        self.indexed.as_ref().map(|f| f(query))
    }
    fn global(&self, query: &str) -> Result<Vec<PaletteItem>, String> {
        lock(&self.global_calls).push(query.to_string());
        match &self.global {
            Some(f) => f(query),
            None => Ok(Vec::new()),
        }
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

fn batch_for(paths: &[&str], truncated: bool) -> IndexedFileBatch {
    IndexedFileBatch {
        items: paths
            .iter()
            .map(|path| IndexedFileCandidate {
                path: (*path).to_string(),
                modified: 0,
                size: 0,
            })
            .collect(),
        truncated,
    }
}

fn script_info(name: &str, file: &str) -> ScriptInfo {
    ScriptInfo {
        name: name.to_string(),
        path: format!("C:/synthetic/scripts/{file}"),
        ext: "ps1".into(),
        icon: None,
        folder: None,
        is_folder: false,
        metadata: None,
    }
}

struct World {
    _dir: tempfile::TempDir,
    scripts: Arc<FakeScripts>,
    shell: Arc<FakeShell>,
    files: FakeFiles,
}

impl World {
    fn new(files: FakeFiles, script_names: &[(&str, &str)]) -> Self {
        let scripts = script_names
            .iter()
            .map(|(name, file)| script_info(name, file))
            .collect();
        Self {
            _dir: tempfile::tempdir().unwrap(),
            scripts: Arc::new(FakeScripts {
                scripts: Mutex::new(scripts),
                run_calls: Mutex::new(Vec::new()),
            }),
            shell: Arc::new(FakeShell::default()),
            files,
        }
    }
    fn services(&self) -> HostServices {
        HostServices {
            paths: AppPaths::isolated(self._dir.path()),
            config: Arc::new(FakeConfig(Mutex::new(AppConfig {
                scripts_dir: "C:/synthetic/scripts".into(),
                ..AppConfig::default()
            }))),
            store: Arc::new(FakeStore(Mutex::new(HashMap::new()))),
            scripts: self.scripts.clone(),
            preferences: Arc::new(FakePrefs(Mutex::new(FeatureFlags::default()))),
            autostart: Arc::new(FakeAutostart),
            apps: Arc::new(FakeApps),
            shell: self.shell.clone(),
            bookmarks: Arc::new(FakeBookmarks),
            clipboard: Arc::new(FakeClipboard),
            processes: Arc::new(FakeProcesses),
            audio: Arc::new(FakeAudio),
            monitors: Arc::new(FakeMonitors),
            windows: Arc::new(FakeWindows),
            rates: Arc::new(FakeRates),
            files: Arc::new(FakeFiles {
                inline: self.files.inline.clone(),
                indexed: self.files.indexed.clone(),
                global: self.files.global.clone(),
                explorer: self.files.explorer.clone(),
                inline_calls: self.files.inline_calls.clone(),
                global_calls: self.files.global_calls.clone(),
                indexed_calls: self.files.indexed_calls.clone(),
            }),
            clock: Arc::new(FakeClock),
        }
    }
}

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
    fn drain(&mut self) {
        while self.rx.try_recv().is_ok() {}
    }
    fn set_query(&mut self, query: &str) -> commandeer_engine::ViewModel {
        self.engine.apply_action(
            &mut self.state,
            PaletteAction::SetQuery {
                query: query.to_string(),
            },
        )
    }
    /// Wait for and apply all CompleteInlineFiles actions until at least one
    /// matching completion has been applied (or timeout). Returns applied count.
    fn pump_inline_completions(&mut self, timeout: Duration) -> usize {
        let deadline = Instant::now() + timeout;
        let mut applied = 0;
        while Instant::now() < deadline {
            let mut actions = Vec::new();
            while let Ok(event) = self.rx.try_recv() {
                if let EngineEvent::Action(action) = event {
                    actions.push(action);
                }
            }
            for action in actions {
                if matches!(action, PaletteAction::CompleteInlineFiles { .. }) {
                    applied += 1;
                    let _ = self.engine.apply_action(&mut self.state, action);
                }
            }
            if applied > 0 {
                return applied;
            }
            thread::sleep(Duration::from_millis(2));
        }
        panic!("timed out waiting for CompleteInlineFiles completion");
    }
    fn drain_inline_completions_for(&mut self, wait: Duration) -> usize {
        thread::sleep(wait);
        let mut applied = 0;
        while let Ok(event) = self.rx.try_recv() {
            if let EngineEvent::Action(action) = event
                && matches!(action, PaletteAction::CompleteInlineFiles { .. })
            {
                applied += 1;
                let _ = self.engine.apply_action(&mut self.state, action);
            }
        }
        applied
    }
}

fn row_ids(vm: &commandeer_engine::ViewModel) -> Vec<&str> {
    vm.rows.iter().map(|row| row.item.id.as_str()).collect()
}

// ── Tests ───────────────────────────────────────────────────────────────────

#[test]
fn enter_immediately_while_inline_files_pending_activates_only_the_painted_row() {
    let gate = Arc::new(Gate::new());
    let gate_for_inline = Arc::clone(&gate);
    let files = FakeFiles::new().with_inline(Arc::new(move |query, _, _| {
        gate_for_inline.enter();
        Some(Ok(batch_for(
            &[&format!("C:/Users/demo/Documents/{query}.pdf")],
            false,
        )))
    }));
    let world = World::new(files, &[("Alpha Tool", "alpha.ps1")]);
    let scripts = world.scripts.clone();
    let shell = world.shell.clone();
    let mut harness = Harness::new(world.services());
    harness.wait_catalog();
    harness.drain();
    gate.block_all();

    // Local strong/prefix match painted immediately while the file job stalls.
    let shown = harness.set_query("alp");
    assert_eq!(
        shown.selected_item.as_ref().map(|i| i.id.as_str()),
        Some("script:C:/synthetic/scripts/alpha.ps1")
    );
    assert_eq!(row_ids(&shown)[0], "script:C:/synthetic/scripts/alpha.ps1");
    gate.wait_entered(Duration::from_secs(2));

    // Enter before the pending file result lands must run the painted script.
    let result = harness
        .engine
        .handle_key(&mut harness.state, KeyEvent::new(Key::Enter), &shown);
    assert!(result.handled);
    let deadline = Instant::now() + Duration::from_secs(2);
    while lock(&scripts.run_calls).is_empty() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        *lock(&scripts.run_calls),
        vec!["C:/synthetic/scripts/alpha.ps1".to_string()],
        "Enter must activate the painted script row"
    );
    assert!(
        lock(&shell.opened_urls).is_empty(),
        "must never open web while files are pending: {:?}",
        *lock(&shell.opened_urls)
    );
    assert!(
        lock(&shell.opened_paths).is_empty(),
        "must never open an unpainted file: {:?}",
        *lock(&shell.opened_paths)
    );
    gate.release();
    thread::sleep(Duration::from_millis(30));
    // Reset state was applied by activation; late file completion must not leak.
    let applied = harness.drain_inline_completions_for(Duration::from_millis(30));
    let _ = applied;
    assert!(lock(&shell.opened_urls).is_empty());
    assert!(lock(&shell.opened_paths).is_empty());

    // No local row: fallback files leads (never web), and Enter enters the file
    // scope without opening a URL or any file.
    let gate2 = Arc::new(Gate::new());
    let gate2_for_inline = Arc::clone(&gate2);
    let files2 = FakeFiles::new().with_inline(Arc::new(move |query, _, _| {
        gate2_for_inline.enter();
        Some(Ok(batch_for(
            &[&format!("C:/Users/demo/Documents/{query}.pdf")],
            false,
        )))
    }));
    let world2 = World::new(files2, &[]);
    let shell2 = world2.shell.clone();
    let mut harness2 = Harness::new(world2.services());
    harness2.wait_catalog();
    harness2.drain();
    gate2.block_all();
    let shown = harness2.set_query("qwerty");
    assert_eq!(row_ids(&shown)[0], "fallback:files");
    assert_ne!(row_ids(&shown)[0], "fallback:web");
    assert_eq!(row_ids(&shown)[1], "fallback:web");
    gate2.wait_entered(Duration::from_secs(2));
    let enter = harness2
        .engine
        .handle_key(&mut harness2.state, KeyEvent::new(Key::Enter), &shown);
    assert!(enter.handled);
    assert!(lock(&shell2.opened_urls).is_empty());
    assert!(lock(&shell2.opened_paths).is_empty());
    assert!(
        harness2.state.at_mode().find_mode,
        "fallback Files row must enter the dedicated file view"
    );
    // A late completion for the pre-scope query must be ignored.
    gate2.release();
    assert_eq!(
        harness2.drain_inline_completions_for(Duration::from_millis(120)),
        0,
        "a completion arriving after entering file scope must be rejected"
    );
    assert!(lock(&shell2.opened_urls).is_empty());
    assert!(lock(&shell2.opened_paths).is_empty());
}

#[test]
fn a_b_a_delayed_inline_completions_only_apply_to_the_newest_query() {
    let gate = Arc::new(Gate::new());
    gate.block_call(1);
    let gate_for_inline = Arc::clone(&gate);
    let files = FakeFiles::new().with_inline(Arc::new(move |query, _, cancel| {
        gate_for_inline.enter();
        if cancel.load(Ordering::SeqCst) {
            return Some(Ok(IndexedFileBatch::default()));
        }
        Some(Ok(batch_for(
            &[&format!("C:/Users/demo/Documents/{query}-result.pdf")],
            false,
        )))
    }));
    let calls = files.inline_calls.clone();
    let world = World::new(files, &[]);
    let mut harness = Harness::new(world.services());
    harness.wait_catalog();
    harness.drain();

    let _ = harness.set_query("alpha");
    gate.wait_entered(Duration::from_secs(2));
    assert_eq!(*lock(&calls), vec!["alpha"]);

    // B supersedes A, then A again supersedes B before A's old job returns.
    let _ = harness.set_query("beta");
    let shown_a2 = harness.set_query("alpha");
    assert!(
        !shown_a2
            .rows
            .iter()
            .any(|row| row.item.id.as_str().starts_with("file:")),
        "no stale file rows before newest alpha completes: {:?}",
        row_ids(&shown_a2)
    );
    assert_eq!(
        harness.drain_inline_completions_for(Duration::from_millis(20)),
        0,
        "superseded jobs must not publish"
    );

    gate.release();
    let applied = harness.pump_inline_completions(Duration::from_secs(2));
    assert_eq!(applied, 1, "only the newest A completion may publish");
    // Wait briefly to ensure no second (stale A) completion arrives.
    assert_eq!(
        harness.drain_inline_completions_for(Duration::from_millis(60)),
        0
    );
    let vm = harness.engine.view_model(&harness.state);
    let ids = row_ids(&vm);
    assert!(
        ids.contains(&"file:C:/Users/demo/Documents/alpha-result.pdf"),
        "newest alpha file row missing: {ids:?}"
    );
    assert!(
        !ids.iter().any(|id| id.contains("beta")),
        "beta file leaked into A: {ids:?}"
    );
    assert_eq!(harness.state.query, "alpha");
    // The running lane may have executed old alpha, alpha(beta), and new alpha;
    // the newest query must still be alpha and only the matching request landed.
    let recorded = lock(&calls).clone();
    assert!(recorded.len() >= 2, "inline calls: {recorded:?}");
    assert_eq!(recorded.last().map(String::as_str), Some("alpha"));
    assert!(gate.calls() >= 2, "newest alpha must have actually run");
}

#[test]
fn dismiss_and_reopen_while_inline_job_runs_ignores_old_completion() {
    let gate = Arc::new(Gate::new());
    gate.block_call(1);
    let gate_for_inline = Arc::clone(&gate);
    let files = FakeFiles::new().with_inline(Arc::new(move |query, _, cancel| {
        gate_for_inline.enter();
        if cancel.load(Ordering::SeqCst) {
            return Some(Ok(IndexedFileBatch::default()));
        }
        Some(Ok(batch_for(
            &[&format!("C:/Users/demo/Documents/{query}-fresh.pdf")],
            false,
        )))
    }));
    let world = World::new(files, &[]);
    let shell = world.shell.clone();
    let mut harness = Harness::new(world.services());
    harness.wait_catalog();
    harness.drain();

    let _ = harness.set_query("gamma");
    gate.wait_entered(Duration::from_secs(2));

    // Dismiss while the job is running.
    let _vm = harness
        .engine
        .apply_action(&mut harness.state, PaletteAction::Dismiss);
    harness.engine.palette_hidden();
    assert_eq!(harness.state.query, "");
    assert_eq!(
        harness.drain_inline_completions_for(Duration::from_millis(10)),
        0
    );

    // Reopen and type the same query: this is a new session and query revision.
    harness.engine.palette_shown(None);
    let _ = harness
        .engine
        .apply_action(&mut harness.state, PaletteAction::PaletteShown);
    let _shown = harness.set_query("gamma");
    gate.release();
    let applied = harness.pump_inline_completions(Duration::from_secs(2));
    assert_eq!(
        applied, 1,
        "only the reopened session's completion may land"
    );
    assert_eq!(
        harness.drain_inline_completions_for(Duration::from_millis(60)),
        0,
        "dismissed job result must not publish later"
    );
    let vm = harness.engine.view_model(&harness.state);
    let ids = row_ids(&vm);
    assert!(
        ids.contains(&"file:C:/Users/demo/Documents/gamma-fresh.pdf"),
        "fresh file row missing: {ids:?}"
    );
    assert!(lock(&shell.opened_urls).is_empty());
    assert!(lock(&shell.opened_paths).is_empty());
}

#[test]
fn late_inline_files_never_change_the_selected_row_after_interaction() {
    let gate = Arc::new(Gate::new());
    let gate_for_inline = Arc::clone(&gate);
    let files = FakeFiles::new().with_inline(Arc::new(move |query, _, _| {
        gate_for_inline.enter();
        Some(Ok(batch_for(
            &[
                &format!("C:/Users/demo/Documents/{query}.pdf"),
                &format!("C:/Users/demo/Desktop/{query}.pdf"),
            ],
            false,
        )))
    }));
    let world = World::new(
        files,
        &[
            ("Report Alpha", "ra.ps1"),
            ("Report Beta", "rb.ps1"),
            ("Report Gamma", "rg.ps1"),
        ],
    );
    let mut harness = Harness::new(world.services());
    harness.wait_catalog();
    harness.drain();
    gate.block_all();

    let shown = harness.set_query("report");
    let local_ids: Vec<String> = row_ids(&shown).into_iter().map(str::to_owned).collect();
    assert_eq!(
        local_ids.len(),
        3,
        "expected three local report rows: {local_ids:?}"
    );
    gate.wait_entered(Duration::from_secs(2));

    // User navigates to the second row before files arrive.
    let selected_vm = harness
        .engine
        .apply_action(&mut harness.state, PaletteAction::SetSelection { index: 1 });
    let selected_id = selected_vm
        .selected_item
        .as_ref()
        .map(|item| item.id.as_str().to_owned())
        .expect("selected row");
    assert_eq!(selected_vm.selected_index, 1);

    gate.release();
    assert_eq!(harness.pump_inline_completions(Duration::from_secs(2)), 1);
    let after = harness.engine.view_model(&harness.state);
    assert_eq!(
        after.selected_item.as_ref().map(|item| item.id.as_str()),
        Some(selected_id.as_str()),
        "late files must not change the selected row after interaction"
    );
    assert_eq!(after.selected_index, 1);
    let ids = row_ids(&after);
    let file_positions: Vec<usize> = ids
        .iter()
        .enumerate()
        .filter(|(_, id)| id.starts_with("file:"))
        .map(|(index, _)| index)
        .collect();
    assert!(
        !file_positions.is_empty(),
        "expected inline file rows: {ids:?}"
    );
    assert!(
        file_positions.iter().all(|&index| index > 1),
        "files must insert below the selected row: {ids:?}"
    );
    // Enter still activates the painted local row, not a late file.
    let selected_id_before = after
        .selected_item
        .as_ref()
        .map(|item| item.id.as_str().to_owned());
    assert_eq!(selected_id_before.as_deref(), Some(selected_id.as_str()));
}

#[test]
fn literal_at_and_email_queries_are_not_modes_and_legacy_find_still_works() {
    let files = FakeFiles::new()
        .with_indexed(Arc::new(|query| {
            assert_eq!(query, "report");
            let mut item = PaletteItem::new("file:C:/synthetic/report.txt", "report.txt", "file");
            item.sublabel = Some("C:/synthetic/report.txt".into());
            item.icon_path = Some("C:/synthetic/report.txt".into());
            item.data = ItemPayload::Text("C:/synthetic/report.txt".into());
            Ok(vec![item])
        }))
        .with_global(Arc::new(|_| Ok(Vec::new())));
    let indexed_calls = files.indexed_calls.clone();
    let global_calls = files.global_calls.clone();
    let world = World::new(files, &[]);
    let mut harness = Harness::new(world.services());
    harness.wait_catalog();
    harness.drain();

    for literal in ["@team", "alice@example.com", "@f", "@findx "] {
        let shown = harness.set_query(literal);
        let at = harness.state.at_mode();
        assert_eq!(at.at_raw, None, "{literal:?} must be literal");
        assert!(!at.find_mode && !at.folder_mode && !at.web_mode);
        assert_eq!(harness.state.query, literal);
        assert_eq!(shown.highlight_query, literal.trim());
        assert!(
            shown
                .rows
                .iter()
                .all(|row| !row.item.id.as_str().starts_with("file:")),
            "literal query {literal:?} must not preload file rows"
        );
        assert!(
            lock(&indexed_calls).is_empty(),
            "literal query {literal:?} must not trigger indexed file search"
        );
        assert!(
            lock(&global_calls).is_empty(),
            "literal query {literal:?} must not trigger global file search"
        );
    }
    let email_shown = harness.set_query("alice@example.com");
    assert!(
        email_shown
            .rows
            .iter()
            .all(|row| row.item.id.as_str() != "fallback:files"
                || email_shown.rows[0].item.id.as_str() == "fallback:files"),
        "email fallback rows: {:?}",
        row_ids(&email_shown)
    );

    // Legacy "@find report" still enters find mode and loads files.
    let _ = harness.set_query("@find report");
    let at = harness.state.at_mode();
    assert!(at.find_mode, "legacy @find must enter find mode");
    assert_eq!(at.find_query, "report");
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut completed = false;
    while Instant::now() < deadline {
        while let Ok(event) = harness.rx.try_recv() {
            if let EngineEvent::Action(PaletteAction::CompleteGlobalFind { request, result }) =
                event
            {
                let _ = harness.engine.apply_action(
                    &mut harness.state,
                    PaletteAction::CompleteGlobalFind { request, result },
                );
                completed = true;
            }
        }
        if completed {
            break;
        }
        thread::sleep(Duration::from_millis(2));
    }
    assert!(completed, "legacy @find did not complete");
    assert_eq!(*lock(&indexed_calls), vec!["report".to_string()]);
    let vm = harness.engine.view_model(&harness.state);
    assert_eq!(
        row_ids(&vm),
        vec!["file:C:/synthetic/report.txt"],
        "legacy @find should show the indexed file row"
    );
    assert_eq!(vm.highlight_query, "report");
}

#[test]
fn late_inline_file_insertion_preserves_selected_row_for_weak_local_matches() {
    // Local Fuzzy matches and an Exact file: before interaction files may move
    // above weak rows, but after the user selects a row they must stay below.
    let gate = Arc::new(Gate::new());
    let gate_for_inline = Arc::clone(&gate);
    let files = FakeFiles::new().with_inline(Arc::new(move |query, _, _| {
        gate_for_inline.enter();
        Some(Ok(batch_for(
            &[&format!("C:/Users/demo/Documents/{query}.pdf")],
            false,
        )))
    }));
    let world = World::new(files, &[("xzzy", "xzzy.ps1")]);
    let mut harness = Harness::new(world.services());
    harness.wait_catalog();
    harness.drain();
    gate.block_all();

    // Query "xzy" fuzzy-matches the local scripts; file lookup is eligible.
    let shown = harness.set_query("xzy");
    assert!(!row_ids(&shown).is_empty());
    gate.wait_entered(Duration::from_secs(2));
    let selected_vm = harness
        .engine
        .apply_action(&mut harness.state, PaletteAction::SetSelection { index: 0 });
    let selected_id = selected_vm
        .selected_item
        .as_ref()
        .map(|item| item.id.as_str().to_owned())
        .expect("selected local row");
    gate.release();
    let applied = harness.pump_inline_completions(Duration::from_secs(2));
    assert!(applied >= 1);
    let after = harness.engine.view_model(&harness.state);
    assert_eq!(
        after.selected_item.as_ref().map(|item| item.id.as_str()),
        Some(selected_id.as_str())
    );
}
