//! Headless GPUI palette tests using synthetic host services. No real
//! registry, tray, hotkey, clipboard, profile or network boundary is touched.

use std::{
    collections::HashMap,
    sync::mpsc::sync_channel,
    sync::{Arc, Condvar, Mutex, atomic::AtomicBool},
    time::{Duration, Instant},
};

use async_channel::Sender;
use commandeer_core::palette::{
    CacheKey, CommandSource, ItemPayload, PaletteAction, PaletteItem, SETTINGS_COMMAND_ID,
};
use commandeer_core::{
    perf::{self, Mark},
    ranking::FrecencyStore,
};
use commandeer_engine::{
    AppsBackend, AudioBackend, AutostartBackend, BookmarkBackend, ClipboardBackend, Clock,
    ConfigBackend, Engine, FileSearchBackend, HostServices, IndexedFileBatch, IndexedFileCandidate,
    MonitorBackend, PreferenceBackend, ProcessBackend, RatesBackend, ScriptBackend, ShellBackend,
    StoreBackend, UiReply, UiRequest, WindowsSettingsBackend,
};
use commandeer_files::Bookmark;
use commandeer_providers::{
    AppInfo, AudioDevice, ClipboardItem, FeatureFlags, FeatureToggle, MonitorInputs, ProcessInfo,
};
use commandeer_runtime::focus::AutoHidePolicy;
use commandeer_services::{
    AppConfig, AppPaths, CommandOverride, Note, Quicklink, ScriptInfo, Theme,
};
use commandeer_tools::CurrencyRates;
use gpui::{Entity, TestAppContext, VisualTestContext};

use crate::{
    mixer,
    palette::{Palette, PaletteInit, PaletteIntent, RuntimeShared},
    theme::{self, PaletteTheme},
    usage_panels::UsagePanels,
    views,
};

pub(super) struct TestConfig {
    pub(super) config: Mutex<AppConfig>,
    pub(super) writes: Mutex<Vec<AppConfig>>,
}

impl TestConfig {
    fn new() -> Self {
        Self {
            config: Mutex::new(AppConfig {
                scripts_dir: "C:/synthetic/scripts".into(),
                ..AppConfig::default()
            }),
            writes: Mutex::new(Vec::new()),
        }
    }
}

impl ConfigBackend for TestConfig {
    fn read_config(&self) -> Result<AppConfig, String> {
        Ok(self.config.lock().unwrap().clone())
    }

    fn write_config(&self, config: &AppConfig) -> Result<(), String> {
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

pub(super) struct TestScripts {
    pub(super) scripts: Mutex<Vec<ScriptInfo>>,
    pub(super) runs: Mutex<Vec<String>>,
    pub(super) captures: Mutex<HashMap<String, String>>,
}

impl TestScripts {
    fn new(scripts: Vec<ScriptInfo>) -> Self {
        Self {
            scripts: Mutex::new(scripts),
            runs: Mutex::new(Vec::new()),
            captures: Mutex::new(HashMap::new()),
        }
    }
}

impl ScriptBackend for TestScripts {
    fn list_scripts(&self, _: &str) -> Result<Vec<ScriptInfo>, String> {
        Ok(self.scripts.lock().unwrap().clone())
    }
    fn run_script(&self, path: &str) -> Result<(), String> {
        self.runs.lock().unwrap().push(path.to_string());
        Ok(())
    }
    fn run_script_capture(&self, path: &str) -> Result<String, String> {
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

pub(super) struct TestPrefs {
    pub(super) features: Mutex<FeatureFlags>,
    pub(super) suppressed: Mutex<Vec<String>>,
}

impl TestPrefs {
    fn new() -> Self {
        Self {
            features: Mutex::new(FeatureFlags {
                game_mode: false,
                claude_usage: false,
                codex_usage: false,
                antigravity_usage: false,
                web_search: true,
                system_stats: false,
            }),
            suppressed: Mutex::new(Vec::new()),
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
        Ok(FrecencyStore::new())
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

#[derive(Default)]
struct TestApps {
    run_calls: Mutex<Vec<String>>,
}
impl AppsBackend for TestApps {
    fn list_apps(&self) -> Result<Vec<AppInfo>, String> {
        Ok(Vec::new())
    }
    fn run_app(&self, path: &str) -> Result<(), String> {
        self.run_calls.lock().unwrap().push(path.to_string());
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct TestShell {
    pub(super) opened_urls: Mutex<Vec<String>>,
    pub(super) opened_paths: Mutex<Vec<String>>,
    pub(super) revealed: Mutex<Vec<String>>,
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
    fn reveal_path(&self, path: &str) -> Result<(), String> {
        self.revealed.lock().unwrap().push(path.to_string());
        Ok(())
    }
}

struct TestBookmarks;
impl BookmarkBackend for TestBookmarks {
    fn list_bookmarks(&self) -> Result<Vec<Bookmark>, String> {
        Ok(Vec::new())
    }
}

#[derive(Default)]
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
        self.copied.lock().unwrap().push(text.to_string());
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct TestProcesses {
    processes: Mutex<Vec<ProcessInfo>>,
    pub(super) killed: Mutex<Vec<u32>>,
}

impl TestProcesses {
    fn new() -> Self {
        Self::default()
    }

    pub(super) fn set(&self, processes: Vec<ProcessInfo>) {
        *self.processes.lock().unwrap() = processes;
    }
}

impl ProcessBackend for TestProcesses {
    fn list_processes(&self) -> Result<Vec<ProcessInfo>, String> {
        Ok(self.processes.lock().unwrap().clone())
    }
    fn snapshot_processes(&self) -> Vec<ProcessInfo> {
        self.processes.lock().unwrap().clone()
    }
    fn kill_process(&self, pid: u32) -> Result<(), String> {
        self.killed.lock().unwrap().push(pid);
        Ok(())
    }
    fn kill_process_named(&self, pid: u32, _: &str) -> Result<(), String> {
        self.killed.lock().unwrap().push(pid);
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

pub(super) struct InlineBarrier {
    state: Mutex<(bool, bool)>,
    cv: Condvar,
}

impl InlineBarrier {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new((false, false)),
            cv: Condvar::new(),
        }
    }

    pub(super) fn wait_entered(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.state.lock().unwrap();
        while !state.0 {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return state.0;
            };
            let (next, _) = self.cv.wait_timeout(state, remaining).unwrap();
            state = next;
        }
        true
    }

    pub(super) fn release(&self) {
        self.state.lock().unwrap().1 = true;
        self.cv.notify_all();
    }
}

#[derive(Default)]
pub(super) struct TestFiles {
    folder: Mutex<Option<Vec<commandeer_core::palette::PaletteItem>>>,
    explorer: Mutex<Option<String>>,
    inline_items: Mutex<Vec<IndexedFileCandidate>>,
    inline_truncated: Mutex<bool>,
    inline_barrier: Mutex<Option<Arc<InlineBarrier>>>,
    pub(super) inline_calls: Mutex<Vec<String>>,
    pub(super) global_calls: Mutex<Vec<String>>,
    pub(super) indexed_calls: Mutex<Vec<String>>,
}

impl TestFiles {
    pub(super) fn set_folder(&self, items: Vec<commandeer_core::palette::PaletteItem>) {
        *self.folder.lock().unwrap() = Some(items);
    }

    pub(super) fn set_explorer(&self, folder: Option<&str>) {
        *self.explorer.lock().unwrap() = folder.map(str::to_owned);
    }

    pub(super) fn set_inline_paths(&self, paths: &[&str], truncated: bool) {
        *self.inline_items.lock().unwrap() = paths
            .iter()
            .map(|path| IndexedFileCandidate {
                path: (*path).into(),
                modified: 0,
                size: 0,
            })
            .collect();
        *self.inline_truncated.lock().unwrap() = truncated;
    }

    pub(super) fn hold_inline(&self) -> Arc<InlineBarrier> {
        let barrier = Arc::new(InlineBarrier::new());
        *self.inline_barrier.lock().unwrap() = Some(Arc::clone(&barrier));
        barrier
    }
}

impl FileSearchBackend for TestFiles {
    fn indexed(
        &self,
        query: &str,
    ) -> Option<Result<Vec<commandeer_core::palette::PaletteItem>, String>> {
        self.indexed_calls.lock().unwrap().push(query.to_owned());
        None
    }
    fn global(&self, query: &str) -> Result<Vec<commandeer_core::palette::PaletteItem>, String> {
        self.global_calls.lock().unwrap().push(query.to_owned());
        Ok(Vec::new())
    }
    fn capture_folder(&self, _: Option<isize>) {}
    fn list_folder(&self) -> Result<Vec<commandeer_core::palette::PaletteItem>, String> {
        match self.folder.lock().unwrap().clone() {
            Some(items) => Ok(items),
            None => Err("No File Explorer folder is focused".into()),
        }
    }
    fn explorer_folder(&self) -> Option<String> {
        self.explorer.lock().unwrap().clone()
    }
    fn inline_candidates(
        &self,
        query: &str,
        _: usize,
        _: &Arc<AtomicBool>,
    ) -> Option<Result<IndexedFileBatch, String>> {
        self.inline_calls.lock().unwrap().push(query.to_owned());
        let barrier = self.inline_barrier.lock().unwrap().clone();
        if let Some(barrier) = barrier {
            let mut state = barrier.state.lock().unwrap();
            state.0 = true;
            barrier.cv.notify_all();
            while !state.1 {
                state = barrier.cv.wait(state).unwrap();
            }
        }
        Some(Ok(IndexedFileBatch {
            items: self.inline_items.lock().unwrap().clone(),
            truncated: *self.inline_truncated.lock().unwrap(),
        }))
    }
}

pub(super) fn script(name: &str, path: &str) -> ScriptInfo {
    ScriptInfo {
        name: name.into(),
        path: path.into(),
        ext: "ps1".into(),
        icon: None,
        folder: None,
        is_folder: false,
        metadata: None,
    }
}

pub(super) struct World {
    _dir: tempfile::TempDir,
    pub(super) palette: Entity<Palette>,
    pub(super) config: Arc<TestConfig>,
    pub(super) scripts: Arc<TestScripts>,
    pub(super) shell: Arc<TestShell>,
    pub(super) prefs: Arc<TestPrefs>,
    pub(super) processes: Arc<TestProcesses>,
    pub(super) files: Arc<TestFiles>,
    pub(super) intents: Sender<PaletteIntent>,
}

pub(super) fn open_world(
    cx: &mut TestAppContext,
    scripts_list: Vec<ScriptInfo>,
) -> (World, &mut VisualTestContext) {
    open_world_with(cx, scripts_list, |_| {})
}

pub(super) fn open_world_with(
    cx: &mut TestAppContext,
    scripts_list: Vec<ScriptInfo>,
    configure: impl FnOnce(&mut PaletteInit),
) -> (World, &mut VisualTestContext) {
    open_world_with_prefs(cx, scripts_list, |_| {}, configure)
}

pub(super) fn open_world_with_prefs(
    cx: &mut TestAppContext,
    scripts_list: Vec<ScriptInfo>,
    configure_prefs: impl FnOnce(&TestPrefs),
    configure: impl FnOnce(&mut PaletteInit),
) -> (World, &mut VisualTestContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        views::bind_keys(cx);
        mixer::bind_keys(cx);
    });
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::isolated(dir.path());
    let config = Arc::new(TestConfig::new());
    let scripts = Arc::new(TestScripts::new(scripts_list));
    let prefs = Arc::new(TestPrefs::new());
    configure_prefs(&prefs);
    let shell = Arc::new(TestShell::default());
    let processes = Arc::new(TestProcesses::new());
    let files = Arc::new(TestFiles::default());
    let usage_session = UsagePanels::open_session(&paths);
    let services = HostServices {
        paths,
        config: config.clone(),
        store: Arc::new(TestStore::default()),
        scripts: scripts.clone(),
        preferences: prefs.clone(),
        autostart: Arc::new(TestAutostart(Mutex::new(false))),
        apps: Arc::new(TestApps::default()),
        shell: shell.clone(),
        bookmarks: Arc::new(TestBookmarks),
        clipboard: Arc::new(TestClipboard::default()),
        processes: processes.clone(),
        audio: Arc::new(TestAudio),
        monitors: Arc::new(TestMonitors),
        windows: Arc::new(TestWindows),
        rates: Arc::new(TestRates),
        files: files.clone(),
        clock: Arc::new(TestClock),
    };
    let (engine, engine_events) = Engine::new(services);
    let (intents, intent_rx) = async_channel::unbounded();
    let scale = 1.0;
    let mut init = PaletteInit {
        usage_session,
        engine,
        engine_events,
        intent_rx,
        theme: PaletteTheme::default(),
        theme_choices: theme::choices(Vec::new()),
        suppressed_keys: Vec::new(),
        transparency: None,
        scale,
        residents: Arc::new(Mutex::new(None)),
        autostart: None,
        autostart_enabled: Arc::new(AtomicBool::new(false)),
        runtime: Arc::new(RuntimeShared::new()),
        overlay_handle: None,
        startup_notice: None,
        enable_icons: false,
        os_shell: false,
        auto_hide: AutoHidePolicy::Enabled,
        native_open: None,
        stats_source: None,
        detail_loader: None,
    };
    configure(&mut init);
    let (palette, vcx) = cx.add_window_view(move |window, cx| Palette::new(window, init, cx));
    let world = World {
        _dir: dir,
        palette,
        config,
        scripts,
        shell,
        prefs,
        processes,
        files,
        intents,
    };
    // The first catalog load runs on an engine thread. Adopt it before the
    // test starts; later refreshes with the same commands send nothing.
    world.wait_until(vcx, |palette| {
        !palette.state.cached_items(&CacheKey::RootFlat).is_empty()
    });
    std::thread::sleep(Duration::from_millis(5));
    vcx.run_until_parked();
    (world, vcx)
}

struct TestClock;
impl Clock for TestClock {
    fn now_ms(&self) -> u64 {
        1_000_000
    }
}

impl World {
    pub(super) fn draw(&self, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    pub(super) fn show(&self, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            self.palette.update(cx, |palette, cx| {
                palette.begin_show(None, window, cx);
            });
        });
        self.draw(cx);
    }

    pub(super) fn wait_until(
        &self,
        cx: &mut VisualTestContext,
        mut condition: impl FnMut(&Palette) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            cx.executor().advance_clock(Duration::from_millis(50));
            cx.run_until_parked();
            if cx.read(|app| condition(self.palette.read(app))) {
                return;
            }
            if Instant::now() > deadline {
                let info = cx.read(|app| {
                    let palette = self.palette.read(app);
                    format!(
                        "visible={} query={:?} steps={:?} rows={:?} form={} slider={} active={:?}",
                        palette.visible,
                        palette.state.query,
                        palette
                            .state
                            .step_stack
                            .iter()
                            .map(|step| step.id.as_str())
                            .collect::<Vec<_>>(),
                        palette
                            .vm
                            .rows
                            .iter()
                            .map(|row| row.item.id.as_str())
                            .collect::<Vec<_>>(),
                        palette.vm.is_form_step,
                        palette.vm.is_slider_step,
                        palette
                            .vm
                            .error
                            .as_ref()
                            .map(|error| error.message.as_str()),
                    )
                });
                panic!("timed out waiting for palette state: {info}");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Wait until the engine's own threads (catalog, rates) stop sending
    /// events, so a test can count the work one action causes.
    pub(super) fn settle(&self, cx: &mut VisualTestContext) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut adopted = perf::count(Mark::Adopt);
        let mut quiet = 0;
        while quiet < 20 {
            assert!(Instant::now() < deadline, "the engine never went quiet");
            std::thread::sleep(Duration::from_millis(5));
            cx.run_until_parked();
            let now = perf::count(Mark::Adopt);
            quiet = if now == adopted { quiet + 1 } else { 0 };
            adopted = now;
        }
        self.draw(cx);
    }

    pub(super) fn view<T>(&self, cx: &mut VisualTestContext, f: impl FnOnce(&Palette) -> T) -> T {
        cx.read(|app| f(self.palette.read(app)))
    }
}

pub(super) static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(super) fn file_item(path: &str) -> PaletteItem {
    let name = path.rsplit('/').next().unwrap_or(path);
    PaletteItem {
        id: format!("file:{path}").into(),
        label: name.to_owned(),
        icon: "file".into(),
        data: ItemPayload::Text(path.to_owned()),
        source: Some(CommandSource::File),
        ..Default::default()
    }
}

pub(super) fn apply(world: &World, cx: &mut VisualTestContext, action: PaletteAction) {
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.apply_user_action(action, window, cx);
        });
    });
}

pub(super) fn with_reply<T>(
    world: &World,
    cx: &mut VisualTestContext,
    make: impl FnOnce(UiReply<T>) -> UiRequest,
) -> Result<T, String> {
    let (tx, rx) = sync_channel(1);
    let request = make(UiReply::new(tx));
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.handle_ui_request(request, window, cx);
        });
    });
    let first = rx.try_recv().expect("request must reply exactly once");
    assert!(rx.try_recv().is_err(), "request must not reply twice");
    first
}

pub(super) fn open_settings_flow(world: &World, cx: &mut VisualTestContext, query: &str) {
    world.wait_until(cx, |palette| {
        palette.engine.catalog().find(SETTINGS_COMMAND_ID).is_some()
    });
    world.draw(cx);
    cx.simulate_keystrokes("ctrl-,");
    world.wait_until(cx, |palette| {
        palette.state.step_stack.len() == 1 && !palette.vm.rows.is_empty()
    });
    world.draw(cx);
    cx.simulate_input(query);
    world.draw(cx);
    world.wait_until(cx, |palette| !palette.vm.rows.is_empty());
    world.draw(cx);
}
