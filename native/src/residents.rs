//! Resident background services around the palette: migration ordering,
//! clipboard history, Alt-drag/Alt+Tab hooks, DDC warm-up and the signed
//! auto-updater loop.
//!
//! `migrate` must run before config, databases or encryption keys are opened;
//! expose it for the host to call early in startup (and `Residents::start`
//! also invokes it first, where it is a marker-guarded no-op after the host's
//! early call).
//!
//! Tests and benchmarks run beside the installed application, so non-production
//! identities do not start the clipboard monitor, OS hooks, protocol
//! registration or updater unless `COMMANDEER_ENABLE_RESIDENTS=1` is present.
//! The clipboard database itself still opens in the profile's isolated data
//! directory and is exposed through [`Residents::clipboard_db`] /
//! [`Residents::clipboard_handle`].
//!
//! All resident work runs on named worker threads. [`Residents::stop`] (also
//! called by `Drop`) signals every worker and joins them within a bounded
//! deadline, disabling hooks cleanly on the way out.

use std::{
    ffi::OsStr,
    os::windows::ffi::OsStrExt as _,
    path::Path,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use commandeer_runtime::identity::ProfileIdentity;
use commandeer_services::{
    AppPaths, ClipboardDb, ClipboardMonitor, ConfigService, MigrationReport,
    cleanup_legacy_seeded_scripts_in, migrate_legacy_identifier,
};
use commandeer_update::{
    CycleOutcome, HttpUpdateSource, InstallerHandoff, InstallerLauncher, LoopStep, PlatformKind,
    Staging, UpdateRequest, UpdateResult, UpdateSchedule, UpdateSource, check_and_install,
    packaged_path,
};
use semver::Version;
use windows::{
    Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    core::{PCWSTR, w},
};

use crate::autostart::register_protocol;

/// Environment override that lets preview/isolated profiles start privileged
/// resident services (tests and benchmarks must normally leave this unset).
pub const ENABLE_RESIDENTS_ENV: &str = "COMMANDEER_ENABLE_RESIDENTS";

/// Upper bound for joining resident workers during shutdown.
const STOP_TIMEOUT: Duration = Duration::from_secs(3);
/// Time allowed for `window_drag::disable`'s hook thread to observe `WM_QUIT`
/// and unhook before shutdown returns.
const WINDOW_DRAG_UNHOOK_SETTLE: Duration = Duration::from_millis(50);

type UpdateInstalledHandler = Arc<dyn Fn() + Send + Sync + 'static>;

fn env_override_enabled() -> bool {
    std::env::var_os(ENABLE_RESIDENTS_ENV).is_some_and(|value| value.to_str() == Some("1"))
}

fn residents_enabled(identity: &ProfileIdentity, env_override: bool) -> bool {
    identity.is_production() || env_override
}

/// Run the legacy identifier copy and retired starter-script cleanup.
///
/// Call this before opening config, databases or encryption keys. The legacy
/// `dev.commandeer.app` copy is non-overwriting and leaves the old directories
/// for rollback; seeded-script cleanup reads the migrated config's
/// `scripts_dir` and removes only pristine retired starter files.
pub fn migrate(paths: &AppPaths) -> Result<MigrationReport, String> {
    let report = migrate_legacy_identifier(paths);
    let config = ConfigService::new(paths.clone());
    let scripts_dir = config.load_config().scripts_dir;
    if !scripts_dir.is_empty() {
        cleanup_legacy_seeded_scripts_in(Path::new(&scripts_dir));
    }
    report
}

/// Shared handle to the asynchronously opened clipboard database.
#[derive(Clone, Default)]
pub struct ClipboardHandle {
    inner: Arc<(Mutex<Option<ClipboardDb>>, Condvar)>,
}

impl ClipboardHandle {
    /// Return the database if the clipboard worker has finished opening it.
    pub fn get(&self) -> Option<ClipboardDb> {
        self.inner
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    /// Wait up to `timeout` for the clipboard worker to publish its database.
    pub fn wait(&self, timeout: Duration) -> Option<ClipboardDb> {
        let (lock, ready) = &*self.inner;
        let deadline = Instant::now() + timeout;
        let mut guard = lock.lock().unwrap_or_else(|error| error.into_inner());
        loop {
            if let Some(db) = guard.as_ref() {
                return Some(db.clone());
            }
            let remaining = deadline.checked_duration_since(Instant::now())?;
            if remaining.is_zero() {
                return None;
            }
            let (next, _) = ready
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|error| error.into_inner());
            guard = next;
        }
    }

    fn set(&self, db: ClipboardDb) {
        let (lock, ready) = &*self.inner;
        let mut guard = lock.lock().unwrap_or_else(|error| error.into_inner());
        if guard.is_none() {
            *guard = Some(db);
            ready.notify_all();
        }
    }
}

struct StopSignal {
    stopped: Mutex<bool>,
    wake: Condvar,
}

impl StopSignal {
    fn new() -> Self {
        Self {
            stopped: Mutex::new(false),
            wake: Condvar::new(),
        }
    }

    fn stop(&self) {
        let mut stopped = self
            .stopped
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *stopped = true;
        self.wake.notify_all();
    }

    /// Block until stopped or `timeout` elapses. Returns `true` when stopped.
    fn wait_for_stop(&self, timeout: Duration) -> bool {
        let stopped = self
            .stopped
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if *stopped {
            return true;
        }
        let (stopped, _) = self
            .wake
            .wait_timeout_while(stopped, timeout, |stopped| !*stopped)
            .unwrap_or_else(|error| error.into_inner());
        *stopped
    }
}

/// Resident background services owned by the palette host.
pub struct Residents {
    clipboard: ClipboardHandle,
    stop: Arc<StopSignal>,
    update_handler: Arc<Mutex<Option<UpdateInstalledHandler>>>,
    monitor_started: Arc<AtomicBool>,
    workers: Vec<(&'static str, JoinHandle<()>)>,
}

impl Residents {
    /// Start resident services. Migration runs first on the calling thread;
    /// every background service then runs on a named worker thread.
    ///
    /// The host should call [`migrate`] before constructing config and then
    /// call this early; this call's migration is then a fast no-op.
    pub fn start(
        paths: AppPaths,
        identity: ProfileIdentity,
        config: Arc<ConfigService>,
    ) -> Residents {
        Self::start_inner(
            paths,
            identity,
            config,
            env_override_enabled(),
            cfg!(debug_assertions),
        )
    }

    fn start_inner(
        paths: AppPaths,
        identity: ProfileIdentity,
        config: Arc<ConfigService>,
        env_override: bool,
        debug_build: bool,
    ) -> Residents {
        if let Err(error) = migrate(&paths) {
            eprintln!("legacy identifier migration failed: {error}");
        }
        let privileged = residents_enabled(&identity, env_override);
        let stop = Arc::new(StopSignal::new());
        let clipboard = ClipboardHandle::default();
        let update_handler: Arc<Mutex<Option<UpdateInstalledHandler>>> = Arc::new(Mutex::new(None));
        let monitor_started = Arc::new(AtomicBool::new(false));
        let mut workers = Vec::new();

        spawn_worker(&mut workers, "residents-monitor-input", || {
            commandeer_windows::monitor_input::warm();
        });

        {
            let paths = paths.clone();
            let clipboard = clipboard.clone();
            let stop = Arc::clone(&stop);
            let monitor_started = Arc::clone(&monitor_started);
            spawn_worker(&mut workers, "residents-clipboard", move || {
                clipboard_worker(paths, clipboard, stop, privileged, monitor_started);
            });
        }

        if privileged {
            let hooks_config = Arc::clone(&config);
            let hooks_identity = identity.clone();
            let hooks_stop = Arc::clone(&stop);
            spawn_worker(&mut workers, "residents-hooks", move || {
                hooks_worker(hooks_config, hooks_identity, hooks_stop);
            });

            let start_updater = std::env::current_exe()
                .ok()
                .is_some_and(|executable| updater_eligible(debug_build, &executable));
            if start_updater {
                let updater_paths = paths.clone();
                let updater_config = Arc::clone(&config);
                let updater_stop = Arc::clone(&stop);
                let updater_handler = Arc::clone(&update_handler);
                spawn_worker(&mut workers, "residents-updater", move || {
                    updater_worker(updater_paths, updater_config, updater_stop, updater_handler);
                });
            }
        }

        Residents {
            clipboard,
            stop,
            update_handler,
            monitor_started,
            workers,
        }
    }

    /// Shared handle to the clipboard database that resolves after the
    /// clipboard worker opens it.
    pub fn clipboard_handle(&self) -> ClipboardHandle {
        self.clipboard.clone()
    }

    /// The clipboard database if its worker has already opened it.
    pub fn clipboard_db(&self) -> Option<ClipboardDb> {
        self.clipboard.get()
    }

    /// Register the callback invoked once when the updater hands off an
    /// installed release. The callback runs on the updater worker thread and
    /// must not block; the host typically enqueues a clean application quit.
    pub fn set_update_installed_handler(&self, handler: impl Fn() + Send + Sync + 'static) {
        *self
            .update_handler
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(Arc::new(handler));
    }

    /// Signal every worker and join them within a bounded deadline. Idempotent;
    /// called automatically by `Drop`.
    pub fn stop(&mut self) {
        self.stop.stop();
        let workers = std::mem::take(&mut self.workers);
        join_bounded(workers, STOP_TIMEOUT);
    }
}

impl Drop for Residents {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn_worker(
    workers: &mut Vec<(&'static str, JoinHandle<()>)>,
    name: &'static str,
    task: impl FnOnce() + Send + 'static,
) {
    match thread::Builder::new().name(name.to_owned()).spawn(task) {
        Ok(handle) => workers.push((name, handle)),
        Err(error) => eprintln!("could not start {name} worker: {error}"),
    }
}

fn join_bounded(workers: Vec<(&'static str, JoinHandle<()>)>, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    for (_, handle) in workers {
        while !handle.is_finished() {
            let now = Instant::now();
            if now >= deadline {
                // Bounded shutdown: a worker still inside a bounded network
                // request exits on its own after the request timeout.
                break;
            }
            thread::sleep((deadline - now).min(Duration::from_millis(10)));
        }
        if handle.is_finished() {
            let _ = handle.join();
        }
    }
}

fn clipboard_worker(
    paths: AppPaths,
    clipboard: ClipboardHandle,
    stop: Arc<StopSignal>,
    start_monitor: bool,
    monitor_started: Arc<AtomicBool>,
) {
    let db = match ClipboardDb::open(&paths) {
        Ok(db) => {
            clipboard.set(db.clone());
            Some(db)
        }
        Err(error) => {
            eprintln!("clipboard database unavailable: {error}");
            None
        }
    };
    let monitor: Option<ClipboardMonitor> = if start_monitor {
        db.as_ref().and_then(|db| {
            monitor_started.store(true, Ordering::Release);
            match db.start_monitor() {
                Ok(monitor) => Some(monitor),
                Err(error) => {
                    eprintln!("clipboard monitor unavailable: {error}");
                    None
                }
            }
        })
    } else {
        None
    };
    while !stop.wait_for_stop(Duration::from_secs(3600)) {}
    drop(monitor);
}

fn hooks_worker(config: Arc<ConfigService>, identity: ProfileIdentity, stop: Arc<StopSignal>) {
    if identity.is_production()
        && let Err(error) = register_protocol(&identity)
    {
        eprintln!("protocol registration failed: {error}");
    }
    let config = config.load_config();
    let applied_drag = config.window_drag.unwrap_or(false);
    let applied_alt_tab = config.per_monitor_alt_tab.unwrap_or(false);
    if applied_drag {
        commandeer_windows::window_drag::apply_from_config(true);
    }
    if applied_alt_tab {
        commandeer_windows::alt_tab::apply_from_config(true);
    }
    while !stop.wait_for_stop(Duration::from_secs(3600)) {}
    if applied_drag {
        let _ = commandeer_windows::window_drag::set_window_drag(false);
    }
    if applied_alt_tab {
        let _ = commandeer_windows::alt_tab::set_per_monitor_alt_tab(false);
    }
    if applied_drag {
        // `window_drag::disable` posts WM_QUIT to its hook thread without a
        // join handle; give its message pump a bounded moment to unhook and
        // destroy the hover indicator before shutdown returns.
        thread::sleep(WINDOW_DRAG_UNHOOK_SETTLE);
    }
}

fn updater_eligible(debug_build: bool, executable: &Path) -> bool {
    !debug_build && packaged_path(PlatformKind::Windows, &executable.to_string_lossy(), false)
}

struct ShellExecuteLauncher;

impl InstallerLauncher for ShellExecuteLauncher {
    fn launch(&mut self, handoff: &InstallerHandoff) -> Result<(), String> {
        let file = wide_os(handoff.program.as_os_str());
        let parameters = wide_os(OsStr::new(&handoff.command_line()));
        let result = unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                PCWSTR::from_raw(file.as_ptr()),
                PCWSTR::from_raw(parameters.as_ptr()),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        let code = result.0 as isize;
        if code <= 32 {
            Err(format!("ShellExecuteW returned {code}"))
        } else {
            Ok(())
        }
    }
}

fn wide_os(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

fn updater_worker(
    paths: AppPaths,
    config: Arc<ConfigService>,
    stop: Arc<StopSignal>,
    update_handler: Arc<Mutex<Option<UpdateInstalledHandler>>>,
) {
    let executable = match std::env::current_exe() {
        Ok(executable) => executable,
        Err(error) => {
            eprintln!("automatic updates unavailable: {error}");
            return;
        }
    };
    let version = match Version::parse(crate::profile::APP_VERSION) {
        Ok(version) => version,
        Err(error) => {
            eprintln!("automatic updates unavailable: invalid build version: {error}");
            return;
        }
    };
    let mut source = match HttpUpdateSource::new() {
        Ok(source) => source,
        Err(error) => {
            eprintln!("automatic updates unavailable: {error}");
            return;
        }
    };
    let mut launcher = ShellExecuteLauncher;
    let staging = Staging::new(paths.cache_dir.join("updates"));
    let mut wait = |duration: Duration| !stop.wait_for_stop(duration);
    let mut check = || run_check_pass(&mut source, &staging, &mut launcher, &version, &executable);
    let mut on_installed = || {
        let handler = update_handler
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if let Some(handler) = handler {
            handler();
        } else {
            eprintln!("Commandeer update installed; restart the application to finish updating");
        }
    };
    run_updater_loop(config.as_ref(), &mut wait, &mut check, &mut on_installed);
}

fn run_check_pass(
    source: &mut dyn UpdateSource,
    staging: &Staging,
    launcher: &mut dyn InstallerLauncher,
    version: &Version,
    executable: &Path,
) -> CycleOutcome {
    let app_args: Vec<String> = std::env::args().skip(1).collect();
    let mut request = UpdateRequest::new(version, executable);
    request.app_args = &app_args;
    match check_and_install(source, staging, launcher, &request) {
        Ok(UpdateResult::UpToDate) => CycleOutcome::UpToDate,
        Ok(UpdateResult::Installed {
            version: installed, ..
        }) => {
            eprintln!(
                "installed Commandeer update {installed} (current {})",
                request.current_version
            );
            CycleOutcome::Installed
        }
        Err(error) => {
            eprintln!("automatic update check failed: {error}");
            CycleOutcome::Failed
        }
    }
}

fn run_updater_loop<W, C, H>(
    config: &ConfigService,
    wait: &mut W,
    check: &mut C,
    on_installed: &mut H,
) where
    W: FnMut(Duration) -> bool,
    C: FnMut() -> CycleOutcome,
    H: FnMut(),
{
    let mut step = UpdateSchedule::start();
    loop {
        match step {
            LoopStep::Wait(duration) => {
                if !wait(duration) {
                    break;
                }
                let configured = config.load_config().auto_update;
                step = UpdateSchedule::after_wait(configured);
            }
            LoopStep::Check => {
                let outcome = check();
                if outcome == CycleOutcome::Installed {
                    on_installed();
                }
                step = UpdateSchedule::after_check(outcome);
            }
            LoopStep::Stop => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use commandeer_services::{AppConfig, LEGACY_SEED_MARKER};
    use commandeer_update::{CHECK_INTERVAL, INITIAL_CHECK_DELAY};
    use std::{cell::RefCell, fs};
    use tempfile::tempdir;

    fn write_test_config(config: &ConfigService, auto_update: Option<bool>) {
        config
            .write_config(&AppConfig {
                scripts_dir: "C:/fixture/scripts".to_string(),
                auto_update,
                ..AppConfig::default()
            })
            .unwrap();
    }

    struct StubSource {
        manifest: Vec<u8>,
        fetches: usize,
    }

    impl UpdateSource for StubSource {
        fn fetch_manifest(&mut self, _endpoint: &str) -> Result<Vec<u8>, String> {
            self.fetches += 1;
            Ok(self.manifest.clone())
        }

        fn download(&mut self, _url: &url::Url) -> Result<Vec<u8>, String> {
            panic!("unexpected download")
        }
    }

    #[derive(Default)]
    struct StubLauncher {
        launches: usize,
    }

    impl InstallerLauncher for StubLauncher {
        fn launch(&mut self, _handoff: &InstallerHandoff) -> Result<(), String> {
            self.launches += 1;
            Err("launcher must not be called".to_string())
        }
    }

    #[test]
    fn migrate_copies_legacy_state_before_cleaning_seeded_scripts() {
        let root = tempdir().unwrap();
        let paths = AppPaths::isolated(root.path());
        let legacy_data = paths.legacy_data_dir().unwrap();
        fs::create_dir_all(&legacy_data).unwrap();
        let scripts = root.path().join("scripts");
        fs::create_dir_all(&scripts).unwrap();
        fs::write(scripts.join(LEGACY_SEED_MARKER), "seeded\n").unwrap();
        fs::write(scripts.join("mine.ps1"), "mine\n").unwrap();
        let config = serde_json::json!({
            "scripts_dir": scripts.to_string_lossy().replace('\\', "/"),
        });
        fs::write(legacy_data.join("config.json"), config.to_string()).unwrap();

        let report = migrate(&paths).unwrap();
        assert!(!report.already_migrated);
        assert_eq!(report.data_files_copied, 1);
        assert!(paths.config_path().is_file());
        assert!(!scripts.join(LEGACY_SEED_MARKER).exists());
        assert!(scripts.join("mine.ps1").exists());

        let second = migrate(&paths).unwrap();
        assert!(second.already_migrated);
    }

    #[test]
    fn non_production_gating_requires_explicit_override() {
        assert!(residents_enabled(&ProfileIdentity::production(), false));
        assert!(!residents_enabled(&ProfileIdentity::preview(), false));
        assert!(!residents_enabled(
            &ProfileIdentity::isolated("resident-gate").unwrap(),
            false
        ));
        assert!(residents_enabled(&ProfileIdentity::preview(), true));
        assert!(residents_enabled(
            &ProfileIdentity::isolated("resident-gate").unwrap(),
            true
        ));
    }

    #[test]
    fn non_production_start_exposes_clipboard_db_and_stops_bounded_without_privileged_workers() {
        let root = tempdir().unwrap();
        let paths = AppPaths::isolated(root.path());
        let identity = ProfileIdentity::isolated("resident-worker").unwrap();
        let config = Arc::new(ConfigService::new(paths.clone()));
        let mut residents = Residents::start_inner(paths, identity, config, false, true);
        let db = residents
            .clipboard_handle()
            .wait(Duration::from_secs(5))
            .expect("clipboard database opens on the worker");
        db.record("synthetic resident clipboard row").unwrap();
        assert_eq!(db.read_all(10).unwrap().len(), 1);
        assert!(residents.clipboard_db().is_some());
        let names: Vec<_> = residents.workers.iter().map(|(name, _)| *name).collect();
        assert!(!names.contains(&"residents-hooks"), "{names:?}");
        assert!(!names.contains(&"residents-updater"), "{names:?}");
        assert!(!residents.monitor_started.load(Ordering::Acquire));

        let started = Instant::now();
        residents.stop();
        assert!(started.elapsed() < STOP_TIMEOUT + Duration::from_secs(1));
        assert!(residents.workers.is_empty());
        residents.stop();
    }

    #[test]
    fn updater_eligibility_matches_release_installed_only_policy() {
        assert!(!updater_eligible(
            true,
            Path::new(r"C:\Users\Alex\AppData\Local\commandeer\commandeer.exe")
        ));
        assert!(!updater_eligible(
            false,
            Path::new(r"C:\repo\native\target\debug\commandeer-gpui.exe")
        ));
        assert!(!updater_eligible(
            false,
            Path::new(r"C:\repo\native\target\release\commandeer-gpui.exe")
        ));
        assert!(!updater_eligible(
            false,
            Path::new(r"C:\Users\Alex\Downloads\commandeer.exe")
        ));
        assert!(updater_eligible(
            false,
            Path::new(r"C:\Users\Alex\AppData\Local\commandeer\commandeer.exe")
        ));
        assert!(updater_eligible(
            false,
            Path::new(r"C:\Program Files\commandeer\commandeer.exe")
        ));
    }

    #[test]
    fn updater_loop_skips_checks_while_disabled_and_waits_six_hours() {
        let root = tempdir().unwrap();
        let config = ConfigService::new(AppPaths::isolated(root.path()));
        write_test_config(&config, Some(false));
        let mut waits = Vec::new();
        let mut wait_calls = 0;
        let mut wait = |duration: Duration| {
            waits.push(duration);
            wait_calls += 1;
            wait_calls == 1
        };
        let mut checks = 0;
        let mut check = || {
            checks += 1;
            CycleOutcome::UpToDate
        };
        let mut installed = 0;
        let mut on_installed = || installed += 1;
        run_updater_loop(&config, &mut wait, &mut check, &mut on_installed);
        assert_eq!(waits, vec![INITIAL_CHECK_DELAY, CHECK_INTERVAL]);
        assert_eq!(checks, 0);
        assert_eq!(installed, 0);
    }

    #[test]
    fn updater_loop_rereads_auto_update_every_cycle() {
        let root = tempdir().unwrap();
        let config = Arc::new(ConfigService::new(AppPaths::isolated(root.path())));
        write_test_config(&config, Some(true));
        let waits = RefCell::new(Vec::new());
        let mut wait_calls = 0;
        let toggle_config = Arc::clone(&config);
        let mut wait = |duration: Duration| {
            waits.borrow_mut().push(duration);
            wait_calls += 1;
            if wait_calls == 2 {
                write_test_config(&toggle_config, Some(false));
                return true;
            }
            wait_calls == 1
        };
        let mut checks = 0;
        let mut check = || {
            checks += 1;
            CycleOutcome::UpToDate
        };
        let mut on_installed = || {};
        run_updater_loop(config.as_ref(), &mut wait, &mut check, &mut on_installed);
        assert_eq!(checks, 1);
        assert_eq!(
            *waits.borrow(),
            vec![INITIAL_CHECK_DELAY, CHECK_INTERVAL, CHECK_INTERVAL]
        );
    }

    #[test]
    fn updater_loop_signals_host_once_and_stops_on_installed() {
        let root = tempdir().unwrap();
        let config = ConfigService::new(AppPaths::isolated(root.path()));
        write_test_config(&config, None);
        let mut waits = Vec::new();
        let mut wait = |duration: Duration| {
            waits.push(duration);
            true
        };
        let mut checks = 0;
        let mut check = || {
            checks += 1;
            CycleOutcome::Installed
        };
        let mut installed = 0;
        let mut on_installed = || installed += 1;
        run_updater_loop(&config, &mut wait, &mut check, &mut on_installed);
        assert_eq!(waits, vec![INITIAL_CHECK_DELAY]);
        assert_eq!(checks, 1);
        assert_eq!(installed, 1);
    }

    #[test]
    fn updater_check_pass_reports_up_to_date_without_launching_installer() {
        let root = tempdir().unwrap();
        let staging = Staging::new(root.path().join("updates"));
        let current = Version::parse(crate::profile::APP_VERSION).unwrap();
        let manifest = serde_json::to_vec(&serde_json::json!({
            "version": current.to_string(),
            "platforms": {},
        }))
        .unwrap();
        let mut source = StubSource {
            manifest,
            fetches: 0,
        };
        let mut launcher = StubLauncher::default();
        let executable = Path::new(r"C:\Program Files\commandeer\commandeer.exe");
        let outcome = run_check_pass(&mut source, &staging, &mut launcher, &current, executable);
        assert_eq!(outcome, CycleOutcome::UpToDate);
        assert_eq!(source.fetches, 1);
        assert_eq!(launcher.launches, 0);
    }
}
