//! Real Windows adapters used by the composition root.

#![cfg(target_os = "windows")]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use commandeer_core::palette::{CommandSource, ItemPayload, PaletteItem};
use commandeer_core::ranking::{FrecencyStore, SearchRecord, SearchSource, rank_global_file_items};
use commandeer_files::{
    Bookmark, BookmarkService, ExplorerSession, FileIndex, FileResult, FileSearchService,
    IndexEvent, IndexManager, SearchLocations, list_files_recursive,
};
use commandeer_preferences::{
    ImportStatus, NATIVE_STATE_FILE, PreferenceBridge, RAW_EXPORT_FILE, WINDOWS_TAURI_ORIGIN,
    unix_time_ms,
};
use commandeer_providers::{
    AppInfo, AudioDevice, ClipboardItem, FeatureFlags, FeatureToggle, MonitorInputs, ProcessInfo,
};
use commandeer_services::{AppPaths, ConfigService, ScriptService, StoreService};
use commandeer_tools::{CurrencyRates, RatesService};
use commandeer_windows::{
    alt_tab, appearance, audio, monitor_input, process as win_process, window_drag,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, IEnumShellItems, IShellItem, SHCreateItemFromParsingName, SIGDN,
    SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{PCWSTR, w};

use crate::services::{
    AppsBackend, AudioBackend, AutostartBackend, BookmarkBackend, ClipboardBackend,
    FileSearchBackend, HostServices, MonitorBackend, PreferenceBackend, ProcessBackend,
    RatesBackend, ShellBackend, SystemClock, WindowsSettingsBackend,
};

struct BridgePreferences {
    bridge: PreferenceBridge,
}

impl BridgePreferences {
    fn new(paths: &AppPaths) -> Result<Self, String> {
        let bridge = PreferenceBridge::new(
            paths.data_dir.join(NATIVE_STATE_FILE),
            paths.data_dir.join(RAW_EXPORT_FILE),
            WINDOWS_TAURI_ORIGIN,
        );
        let imported = bridge.import_now().map_err(|error| error.to_string())?;
        if matches!(imported.status, ImportStatus::BadExport(_)) {
            return Err("The legacy preference export could not be validated".to_string());
        }
        Ok(Self { bridge })
    }

    fn preferences(&self) -> Result<commandeer_preferences::NativeUiPreferences, String> {
        Ok(self
            .bridge
            .load_native_now()
            .map_err(|error| error.to_string())?
            .map(|state| state.preferences)
            .unwrap_or_default())
    }
}

impl PreferenceBackend for BridgePreferences {
    fn read_features(&self) -> Result<FeatureFlags, String> {
        let prefs = self.preferences()?;
        Ok(FeatureFlags {
            game_mode: prefs.game_mode,
            claude_usage: prefs.visibility.claude_usage,
            codex_usage: prefs.visibility.codex_usage,
            antigravity_usage: prefs.visibility.antigravity_usage,
            web_search: prefs.visibility.web_search,
            system_stats: prefs.visibility.system_stats,
        })
    }

    fn set_feature(&self, feature: FeatureToggle, enabled: bool) -> Result<(), String> {
        self.bridge
            .update_native(unix_time_ms(), |prefs| match feature {
                FeatureToggle::GameMode => prefs.game_mode = enabled,
                FeatureToggle::ClaudeUsage => prefs.visibility.claude_usage = enabled,
                FeatureToggle::CodexUsage => prefs.visibility.codex_usage = enabled,
                FeatureToggle::AntigravityUsage => prefs.visibility.antigravity_usage = enabled,
                FeatureToggle::WebSearch => prefs.visibility.web_search = enabled,
                FeatureToggle::SystemStats => prefs.visibility.system_stats = enabled,
            })
            .map(drop)
            .map_err(|error| error.to_string())
    }

    fn suppressed_confirms(&self) -> Result<Vec<String>, String> {
        Ok(self.preferences()?.suppressed_confirmations)
    }

    fn suppress_confirm(&self, key: &str) -> Result<(), String> {
        self.bridge
            .update_native(unix_time_ms(), |prefs| {
                prefs.suppress_confirmation(key);
            })
            .map(drop)
            .map_err(|error| error.to_string())
    }

    fn frecency(&self) -> Result<FrecencyStore, String> {
        let prefs = self.preferences()?;
        Ok(FrecencyStore::from_entries(
            prefs.frecency.entries().iter().map(|(id, entry)| {
                (
                    id.clone(),
                    commandeer_core::ranking::FrecencyEntry {
                        visit_count: entry.visit_count,
                        last_visited_at: entry.last_visited_at,
                    },
                )
            }),
        ))
    }

    fn last_command(&self) -> Result<Option<String>, String> {
        Ok(self.preferences()?.last_command)
    }

    fn record_use(&self, id: &str, last: bool, now_ms: f64) -> Result<(), String> {
        self.bridge
            .update_native(unix_time_ms(), |prefs| {
                prefs.frecency.record_use(id, now_ms);
                prefs.frecency.prune_to_limit(now_ms);
                if last {
                    prefs.last_command = Some(id.to_string());
                }
            })
            .map(drop)
            .map_err(|error| error.to_string())
    }

    fn record_last_command(&self, id: &str) -> Result<(), String> {
        self.bridge
            .update_native(unix_time_ms(), |prefs| {
                prefs.last_command = Some(id.to_string());
            })
            .map(drop)
            .map_err(|error| error.to_string())
    }
}

struct WindowsRegistryAutostart {
    value_name: String,
}

impl WindowsRegistryAutostart {
    fn new(paths: &AppPaths) -> Self {
        let production = AppPaths::windows_defaults()
            .map(|defaults| defaults.data_dir == paths.data_dir)
            .unwrap_or(false);
        Self {
            value_name: if production {
                "commandeer".to_string()
            } else {
                "commandeer-preview".to_string()
            },
        }
    }

    fn run_reg(&self, args: &[&str]) -> Result<std::process::Output, String> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("reg")
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|error| format!("reg failed to run: {error}"))
    }
}

impl AutostartBackend for WindowsRegistryAutostart {
    fn get_autostart(&self) -> Result<bool, String> {
        let output = self.run_reg(&[
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
            "/v",
            &self.value_name,
        ])?;
        Ok(output.status.success())
    }

    fn set_autostart(&self, enabled: bool) -> Result<(), String> {
        if enabled {
            let exe = std::env::current_exe().map_err(|error| error.to_string())?;
            let command = format!("\"{}\"", exe.display());
            let output = self.run_reg(&[
                "add",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                "/v",
                &self.value_name,
                "/t",
                "REG_SZ",
                "/d",
                &command,
                "/f",
            ])?;
            if !output.status.success() {
                return Err(format!(
                    "reg add failed: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ));
            }
            Ok(())
        } else {
            let output = self.run_reg(&[
                "delete",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                "/v",
                &self.value_name,
                "/f",
            ])?;
            if !output.status.success() && !output.stderr.is_empty() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                if !stderr.contains("unable to find") && !stderr.contains("not found") {
                    return Err(format!("reg delete failed: {}", stderr.trim()));
                }
            }
            Ok(())
        }
    }
}

struct WindowsApps;

fn apps_folder_entries() -> Option<Vec<AppInfo>> {
    struct Apartment;
    impl Apartment {
        fn enter() -> windows::core::Result<Self> {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
            Ok(Self)
        }
    }
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }

    fn display_name(item: &IShellItem, kind: SIGDN) -> Option<String> {
        unsafe {
            let wide = item.GetDisplayName(kind).ok()?;
            let name = wide.to_string().ok();
            CoTaskMemFree(Some(wide.0.cast()));
            name.filter(|name| !name.is_empty())
        }
    }

    let _apartment = Apartment::enter().ok()?;
    let mut apps = Vec::new();
    unsafe {
        let folder: IShellItem = SHCreateItemFromParsingName(w!("shell:AppsFolder"), None).ok()?;
        let enumerator: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems).ok()?;
        loop {
            let mut items = [None];
            let mut fetched = 0;
            if enumerator.Next(&mut items, Some(&mut fetched)).is_err() || fetched == 0 {
                break;
            }
            let Some(item) = items[0].take() else { break };
            let Some(name) = display_name(&item, SIGDN_NORMALDISPLAY) else {
                continue;
            };
            let Some(path) = display_name(&item, SIGDN_PARENTRELATIVEPARSING) else {
                continue;
            };
            apps.push(AppInfo::new(name, format!("shell:AppsFolder\\{path}")));
        }
    }
    Some(apps)
}

fn start_menu_entries() -> Vec<AppInfo> {
    let mut seen = std::collections::HashSet::new();
    let mut apps = Vec::new();
    for base in ["APPDATA", "PROGRAMDATA"]
        .into_iter()
        .filter_map(std::env::var_os)
    {
        let directory = PathBuf::from(base).join("Microsoft/Windows/Start Menu/Programs");
        for entry in walkdir::WalkDir::new(directory)
            .max_depth(3)
            .into_iter()
            .flatten()
        {
            let path = entry.path();
            let extension = path.extension().and_then(|value| value.to_str());
            if !extension.is_some_and(|value| {
                value.eq_ignore_ascii_case("lnk") || value.eq_ignore_ascii_case("url")
            }) {
                continue;
            }
            let Some(name) = path.file_stem().and_then(|value| value.to_str()) else {
                continue;
            };
            if seen.insert(name.to_lowercase()) {
                apps.push(AppInfo::new(
                    name.to_owned(),
                    path.to_string_lossy().replace('\\', "/"),
                ));
            }
        }
    }
    apps
}

fn shell_open(target: &str) -> Result<(), String> {
    struct Apartment;
    impl Apartment {
        fn enter() -> Result<Self, String> {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            }
            Ok(Self)
        }
    }
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    let _apartment = Apartment::enter()?;
    let wide: Vec<u16> = target.encode_utf16().chain([0]).collect();
    let result =
        unsafe { ShellExecuteW(None, None, PCWSTR(wide.as_ptr()), None, None, SW_SHOWNORMAL) };
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err(format!(
            "Failed to launch application (code {})",
            result.0 as isize
        ))
    }
}

impl AppsBackend for WindowsApps {
    fn list_apps(&self) -> Result<Vec<AppInfo>, String> {
        let mut apps = apps_folder_entries()
            .filter(|apps| !apps.is_empty())
            .unwrap_or_else(start_menu_entries);
        apps.sort_by_key(|a| a.name.to_lowercase());
        Ok(apps)
    }

    fn run_app(&self, path: &str) -> Result<(), String> {
        shell_open(&path.replace('/', "\\"))
    }
}

struct WindowsShell;

impl ShellBackend for WindowsShell {
    fn open_url(&self, url: &str) -> Result<(), String> {
        shell_open(url)
    }

    fn open_path(&self, path: &str) -> Result<(), String> {
        shell_open(path)
    }

    fn reveal_path(&self, path: &str) -> Result<(), String> {
        commandeer_services::reveal_path(path)
    }
}

struct WindowsBookmarks {
    service: BookmarkService,
}

impl BookmarkBackend for WindowsBookmarks {
    fn list_bookmarks(&self) -> Result<Vec<Bookmark>, String> {
        self.service.list_bookmarks()
    }
}

struct WindowsClipboard {
    paths: AppPaths,
    db: Mutex<Option<commandeer_services::ClipboardDb>>,
}

impl ClipboardBackend for WindowsClipboard {
    fn read_history(&self) -> Result<Vec<ClipboardItem>, String> {
        let items = {
            let mut guard = self.db.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_none() {
                *guard = Some(commandeer_services::ClipboardDb::open(&self.paths)?);
            }
            guard
                .as_ref()
                .expect("clipboard db")
                .read_all(commandeer_services::CLIPBOARD_MAX_HISTORY)?
        };
        Ok(items.into_iter().map(ClipboardItem::from).collect())
    }

    fn clear_history(&self) -> Result<(), String> {
        let mut guard = self.db.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(commandeer_services::ClipboardDb::open(&self.paths)?);
        }
        guard.as_ref().expect("clipboard db").clear()
    }

    fn copy_text(&self, text: &str) -> Result<(), String> {
        commandeer_services::write_clipboard_text(text)
    }
}

struct WindowsProcesses;

impl ProcessBackend for WindowsProcesses {
    fn list_processes(&self) -> Result<Vec<ProcessInfo>, String> {
        Ok(win_process::list_processes()?
            .into_iter()
            .map(ProcessInfo::from)
            .collect())
    }

    fn snapshot_processes(&self) -> Vec<ProcessInfo> {
        win_process::snapshot_processes()
            .into_iter()
            .map(ProcessInfo::from)
            .collect()
    }

    fn kill_process(&self, pid: u32) -> Result<(), String> {
        win_process::kill_process(pid)
    }
}

struct WindowsAudio;

impl AudioBackend for WindowsAudio {
    fn list_devices(&self) -> Result<Vec<AudioDevice>, String> {
        Ok(audio::list_audio_devices()?
            .into_iter()
            .map(AudioDevice::from)
            .collect())
    }

    fn get_volume(&self, device: Option<&str>) -> Result<f64, String> {
        audio::get_volume(device).map(f64::from)
    }

    fn set_volume(&self, level: f64, device: Option<&str>) -> Result<(), String> {
        audio::set_volume(level as f32, device)
    }

    fn toggle_mute(&self, device: Option<&str>) -> Result<bool, String> {
        audio::toggle_mute(device)
    }
}

struct WindowsMonitors;

impl MonitorBackend for WindowsMonitors {
    fn cached_monitor_inputs(&self) -> Result<Vec<MonitorInputs>, String> {
        Ok(monitor_input::cached_monitor_inputs()
            .into_iter()
            .map(MonitorInputs::from)
            .collect())
    }

    fn list_monitor_inputs(&self) -> Result<Vec<MonitorInputs>, String> {
        Ok(monitor_input::list_monitor_inputs()?
            .into_iter()
            .map(MonitorInputs::from)
            .collect())
    }

    fn set_monitor_input(&self, monitor_id: &str, value: u8) -> Result<(), String> {
        monitor_input::set_monitor_input(monitor_id, value)
    }
}

struct WindowsSettings;

impl WindowsSettingsBackend for WindowsSettings {
    fn set_dark_mode(&self, enabled: bool) -> Result<(), String> {
        appearance::set_dark_mode(enabled)
    }

    fn set_window_drag(&self, enabled: bool) -> Result<(), String> {
        window_drag::set_window_drag(enabled)
    }

    fn set_per_monitor_alt_tab(&self, enabled: bool) -> Result<(), String> {
        alt_tab::set_per_monitor_alt_tab(enabled)
    }
}

struct CachedRates {
    service: RatesService,
}

impl RatesBackend for CachedRates {
    fn get_rates(&self) -> Result<CurrencyRates, String> {
        // The native build keeps the cache-backed service; fresh fetches are
        // supplied by the composition root when the optional HTTP fetcher is
        // enabled. Offline/stale cache falls back to the last good copy.
        self.service
            .get_rates_current_day(|| Err("rates request failed: network unavailable".to_string()))
            .map(|rates| rates.currency_rates())
    }
}

struct RealFilesState {
    search: FileSearchService,
    roots: Vec<String>,
    watcher: IndexManager,
    ready: AtomicBool,
}

struct RealFiles {
    paths: AppPaths,
    explorer: ExplorerSession,
    state: OnceLock<Result<RealFilesState, String>>,
}

impl RealFiles {
    fn new(paths: AppPaths) -> Self {
        Self {
            paths,
            explorer: ExplorerSession::new(),
            state: OnceLock::new(),
        }
    }

    fn state(&self) -> Result<&RealFilesState, String> {
        self.state
            .get_or_init(|| {
                let locations = SearchLocations::under_home(self.paths.home_dir.clone());
                let config = ConfigService::new(self.paths.clone()).load_config();
                let roots = config.search_paths.unwrap_or_default();
                let index = FileIndex::open_at(&self.paths.data_dir)?;
                let watcher =
                    IndexManager::start_default(index.clone(), locations.collect_roots(&roots))?;
                Ok(RealFilesState {
                    search: FileSearchService::without_everything(index, locations),
                    roots,
                    watcher,
                    ready: AtomicBool::new(false),
                })
            })
            .as_ref()
            .map_err(Clone::clone)
    }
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

fn ranked_files(results: Vec<FileResult>, query: &str) -> Vec<PaletteItem> {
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

impl FileSearchBackend for RealFiles {
    fn indexed(&self, query: &str) -> Option<Result<Vec<PaletteItem>, String>> {
        let state = self.state().ok()?;
        while let Ok(event) = state.watcher.try_recv_event() {
            if let IndexEvent::Ready {
                scan_error: None, ..
            } = event
            {
                state.ready.store(true, Ordering::Relaxed);
            }
        }
        if !state.ready.load(Ordering::Relaxed) {
            return None;
        }
        let results = state.search.indexed_results(query).ok()?;
        (!results.is_empty()).then(|| Ok(ranked_files(results, query)))
    }

    fn global(&self, query: &str) -> Result<Vec<PaletteItem>, String> {
        let state = self.state()?;
        state
            .search
            .search_files(query, &state.roots)
            .map(|results| ranked_files(results, query))
    }

    fn capture_folder(&self, hwnd: Option<isize>) {
        match hwnd {
            Some(hwnd) if hwnd != 0 => self.explorer.capture_hwnd(hwnd),
            _ => self.explorer.clear(),
        }
    }

    fn list_folder(&self) -> Result<Vec<PaletteItem>, String> {
        let location = self
            .explorer
            .location()
            .ok_or_else(|| "No File Explorer folder is focused".to_string())?;
        Ok(list_files_recursive(&location, 50_000)?
            .into_iter()
            .map(|entry| {
                let mut row = file_item(
                    entry.name,
                    entry.path,
                    entry.rel.clone(),
                    if entry.is_dir {
                        "folder".into()
                    } else {
                        "file".into()
                    },
                );
                row.search_text = Some(entry.rel);
                row
            })
            .collect())
    }
}

impl HostServices {
    /// Build the real Windows service set for the given (isolated or production)
    /// profile paths. No profile files are read until a request occurs.
    pub fn windows(paths: AppPaths) -> Result<Self, String> {
        let local_app_data = paths
            .cache_dir
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| paths.cache_dir.clone());
        let roaming_app_data = paths
            .data_dir
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| paths.data_dir.clone());
        let bookmarks = BookmarkService::windows(
            &local_app_data,
            &roaming_app_data,
            paths.cache_dir.join("bookmarks-cache"),
        );
        Ok(Self {
            paths: paths.clone(),
            config: Arc::new(ConfigService::new(paths.clone())),
            store: Arc::new(StoreService::new(paths.clone())),
            scripts: Arc::new(ScriptService::new()),
            preferences: Arc::new(BridgePreferences::new(&paths)?),
            autostart: Arc::new(WindowsRegistryAutostart::new(&paths)),
            apps: Arc::new(WindowsApps),
            shell: Arc::new(WindowsShell),
            bookmarks: Arc::new(WindowsBookmarks { service: bookmarks }),
            clipboard: Arc::new(WindowsClipboard {
                paths: paths.clone(),
                db: Mutex::new(None),
            }),
            processes: Arc::new(WindowsProcesses),
            audio: Arc::new(WindowsAudio),
            monitors: Arc::new(WindowsMonitors),
            windows: Arc::new(WindowsSettings),
            rates: Arc::new(CachedRates {
                service: RatesService::for_data_dir(&paths.data_dir),
            }),
            files: Arc::new(RealFiles::new(paths)),
            clock: Arc::new(SystemClock),
        })
    }
}
