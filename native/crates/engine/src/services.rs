//! Injected service boundaries used by [`crate::host::NativeHost`] and the engine.
//!
//! Every observable side effect in the palette flows through one of these
//! traits. Tests supply synthetic implementations; the Windows composition
//! root builds the real adapters in [`crate::windows_services`].

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use commandeer_core::palette::PaletteItem;
use commandeer_core::ranking::FrecencyStore;
use commandeer_files::Bookmark;
use commandeer_providers::{
    AppInfo, AudioDevice, ClipboardItem, FeatureFlags, FeatureToggle, MonitorInputs, ProcessInfo,
};
use commandeer_services::{
    AppConfig, AppPaths, CommandOverride, ConfigService, Note, Quicklink, ScriptInfo, StoreService,
    Theme,
};
use commandeer_tools::CurrencyRates;

pub trait Clock: Send + Sync {
    fn now_ms(&self) -> u64;
}

#[derive(Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    }
}

pub trait ConfigBackend: Send + Sync {
    fn read_config(&self) -> Result<AppConfig, String>;
    fn write_config(&self, config: &AppConfig) -> Result<(), String>;
}

impl ConfigBackend for ConfigService {
    fn read_config(&self) -> Result<AppConfig, String> {
        ConfigService::read_config(self)
    }

    fn write_config(&self, config: &AppConfig) -> Result<(), String> {
        ConfigService::write_config(self, config)
    }
}

pub trait StoreBackend: Send + Sync {
    fn read_quicklinks(&self) -> Result<Vec<Quicklink>, String>;
    fn write_quicklinks(&self, quicklinks: &[Quicklink]) -> Result<(), String>;
    fn read_notes(&self) -> Result<Vec<Note>, String>;
    fn write_notes(&self, notes: &[Note]) -> Result<(), String>;
    fn read_overrides(&self) -> Result<HashMap<String, CommandOverride>, String>;
    fn write_overrides(&self, overrides: &HashMap<String, CommandOverride>) -> Result<(), String>;
    fn read_themes(&self) -> Result<Vec<Theme>, String>;
    fn data_dir(&self) -> Result<String, String>;
}

impl StoreBackend for StoreService {
    fn read_quicklinks(&self) -> Result<Vec<Quicklink>, String> {
        StoreService::read_quicklinks(self)
    }

    fn write_quicklinks(&self, quicklinks: &[Quicklink]) -> Result<(), String> {
        StoreService::write_quicklinks(self, quicklinks)
    }

    fn read_notes(&self) -> Result<Vec<Note>, String> {
        StoreService::read_notes(self)
    }

    fn write_notes(&self, notes: &[Note]) -> Result<(), String> {
        StoreService::write_notes(self, notes)
    }

    fn read_overrides(&self) -> Result<HashMap<String, CommandOverride>, String> {
        StoreService::read_overrides(self)
    }

    fn write_overrides(&self, overrides: &HashMap<String, CommandOverride>) -> Result<(), String> {
        StoreService::write_overrides(self, overrides)
    }

    fn read_themes(&self) -> Result<Vec<Theme>, String> {
        StoreService::read_themes(self)
    }

    fn data_dir(&self) -> Result<String, String> {
        StoreService::data_dir(self)
    }
}

pub trait ScriptBackend: Send + Sync {
    fn list_scripts(&self, scripts_dir: &str) -> Result<Vec<ScriptInfo>, String>;
    fn run_script(&self, path: &str) -> Result<(), String>;
    fn run_script_capture(&self, path: &str) -> Result<String, String>;
    fn reveal_path(&self, path: &str) -> Result<(), String>;
}

impl ScriptBackend for commandeer_services::ScriptService {
    fn list_scripts(&self, scripts_dir: &str) -> Result<Vec<ScriptInfo>, String> {
        commandeer_services::ScriptService::list_scripts(self, scripts_dir)
    }

    fn run_script(&self, path: &str) -> Result<(), String> {
        commandeer_services::ScriptService::run_script(self, path)
    }

    fn run_script_capture(&self, path: &str) -> Result<String, String> {
        commandeer_services::ScriptService::run_script_capture(self, path)
    }

    fn reveal_path(&self, path: &str) -> Result<(), String> {
        commandeer_services::ScriptService::reveal_path(self, path)
    }
}

/// Native preference state shared with the provider host and engine.
pub trait PreferenceBackend: Send + Sync {
    fn read_features(&self) -> Result<FeatureFlags, String>;
    fn set_feature(&self, feature: FeatureToggle, enabled: bool) -> Result<(), String>;

    fn suppressed_confirms(&self) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }

    fn suppress_confirm(&self, _key: &str) -> Result<(), String> {
        Ok(())
    }

    fn frecency(&self) -> Result<FrecencyStore, String> {
        Ok(FrecencyStore::new())
    }

    fn last_command(&self) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn record_use(&self, _id: &str, _last: bool, _now_ms: f64) -> Result<(), String> {
        Ok(())
    }

    fn record_last_command(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }
}

/// Shared handle to the asynchronously opened clipboard database owned by the
/// resident clipboard worker. The engine's clipboard backend reuses this
/// database instead of opening a second connection.
#[derive(Clone, Default)]
pub struct ClipboardHandle {
    inner: Arc<(Mutex<Option<commandeer_services::ClipboardDb>>, Condvar)>,
}

impl ClipboardHandle {
    /// Return the database if the clipboard worker has finished opening it.
    pub fn get(&self) -> Option<commandeer_services::ClipboardDb> {
        self.inner
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    /// Wait up to `timeout` for the clipboard worker to publish its database.
    pub fn wait(&self, timeout: Duration) -> Option<commandeer_services::ClipboardDb> {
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

    /// Publish the database opened by the clipboard worker.
    pub fn set(&self, db: commandeer_services::ClipboardDb) {
        let (lock, ready) = &*self.inner;
        let mut guard = lock.lock().unwrap_or_else(|error| error.into_inner());
        if guard.is_none() {
            *guard = Some(db);
            ready.notify_all();
        }
    }
}

pub trait AutostartBackend: Send + Sync {
    fn get_autostart(&self) -> Result<bool, String>;
    fn set_autostart(&self, enabled: bool) -> Result<(), String>;
}

pub trait AppsBackend: Send + Sync {
    fn list_apps(&self) -> Result<Vec<AppInfo>, String>;
    fn run_app(&self, path: &str) -> Result<(), String>;
}

pub trait ShellBackend: Send + Sync {
    fn open_url(&self, url: &str) -> Result<(), String>;
    fn open_path(&self, path: &str) -> Result<(), String>;
    fn reveal_path(&self, path: &str) -> Result<(), String>;
}

pub trait BookmarkBackend: Send + Sync {
    fn list_bookmarks(&self) -> Result<Vec<Bookmark>, String>;
}

pub trait ClipboardBackend: Send + Sync {
    fn read_history(&self) -> Result<Vec<ClipboardItem>, String>;
    fn clear_history(&self) -> Result<(), String>;
    fn copy_text(&self, text: &str) -> Result<(), String>;
}

pub trait ProcessBackend: Send + Sync {
    fn list_processes(&self) -> Result<Vec<ProcessInfo>, String>;
    fn snapshot_processes(&self) -> Vec<ProcessInfo>;
    fn kill_process(&self, pid: u32) -> Result<(), String>;
    /// Terminate only when the process image still matches `expected_name`,
    /// guarding against pid reuse between display and activation.
    fn kill_process_named(&self, pid: u32, expected_name: &str) -> Result<(), String> {
        let _ = expected_name;
        self.kill_process(pid)
    }
}

pub trait AudioBackend: Send + Sync {
    fn list_devices(&self) -> Result<Vec<AudioDevice>, String>;
    fn get_volume(&self, device: Option<&str>) -> Result<f64, String>;
    fn set_volume(&self, level: f64, device: Option<&str>) -> Result<(), String>;
    fn toggle_mute(&self, device: Option<&str>) -> Result<bool, String>;
}

pub trait MonitorBackend: Send + Sync {
    fn cached_monitor_inputs(&self) -> Result<Vec<MonitorInputs>, String>;
    fn list_monitor_inputs(&self) -> Result<Vec<MonitorInputs>, String>;
    fn set_monitor_input(&self, monitor_id: &str, value: u8) -> Result<(), String>;
}

pub trait WindowsSettingsBackend: Send + Sync {
    fn set_dark_mode(&self, enabled: bool) -> Result<(), String>;
    fn set_window_drag(&self, enabled: bool) -> Result<(), String>;
    fn set_per_monitor_alt_tab(&self, enabled: bool) -> Result<(), String>;
}

pub trait RatesBackend: Send + Sync {
    fn get_rates(&self) -> Result<CurrencyRates, String>;
}

/// Raw indexed-file candidate returned by an index-only inline lookup.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct IndexedFileCandidate {
    pub path: String,
    pub modified: i64,
    pub size: i64,
}

/// Bounded indexed candidate batch for inline root file matches.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct IndexedFileBatch {
    pub items: Vec<IndexedFileCandidate>,
    pub truncated: bool,
}

/// Native two-stage file search and active-folder snapshot.
pub trait FileSearchBackend: Send + Sync {
    /// Fast indexed results queried immediately; `None` falls back to the
    /// coalesced Everything/walk global search.
    fn indexed(&self, query: &str) -> Option<Result<Vec<PaletteItem>, String>>;
    fn global(&self, query: &str) -> Result<Vec<PaletteItem>, String>;
    /// Cancellable Everything/walk fallback. Default delegates to `global`.
    fn global_cancellable(
        &self,
        query: &str,
        cancel: &AtomicBool,
    ) -> Result<Vec<PaletteItem>, String> {
        let _ = cancel;
        self.global(query)
    }
    /// Capture the foreground Explorer window before the palette is shown.
    fn capture_folder(&self, hwnd: Option<isize>);
    /// Enumerate the folder captured for this palette session.
    fn list_folder(&self) -> Result<Vec<PaletteItem>, String>;
    /// Folder captured from File Explorer for the current palette session.
    fn explorer_folder(&self) -> Option<String> {
        None
    }
    /// Index-only bounded candidates for inline root file matches. Must NEVER
    /// invoke Everything IPC, walkdir or filesystem scans. `None` means the
    /// index is unavailable or not ready yet.
    fn inline_candidates(
        &self,
        _query: &str,
        _limit: usize,
        _cancel: &Arc<AtomicBool>,
    ) -> Option<Result<IndexedFileBatch, String>> {
        Some(Ok(IndexedFileBatch::default()))
    }
    /// Optional background warm-up started once at launch. Default no-op.
    fn warm(&self) {}
}

/// All injected services. No field has a default touching the real profile or
/// OS: tests build this struct from synthetic implementations and temp paths.
#[derive(Clone)]
pub struct HostServices {
    pub paths: AppPaths,
    pub config: Arc<dyn ConfigBackend>,
    pub store: Arc<dyn StoreBackend>,
    pub scripts: Arc<dyn ScriptBackend>,
    pub preferences: Arc<dyn PreferenceBackend>,
    pub autostart: Arc<dyn AutostartBackend>,
    pub apps: Arc<dyn AppsBackend>,
    pub shell: Arc<dyn ShellBackend>,
    pub bookmarks: Arc<dyn BookmarkBackend>,
    pub clipboard: Arc<dyn ClipboardBackend>,
    pub processes: Arc<dyn ProcessBackend>,
    pub audio: Arc<dyn AudioBackend>,
    pub monitors: Arc<dyn MonitorBackend>,
    pub windows: Arc<dyn WindowsSettingsBackend>,
    pub rates: Arc<dyn RatesBackend>,
    pub files: Arc<dyn FileSearchBackend>,
    pub clock: Arc<dyn Clock>,
}
