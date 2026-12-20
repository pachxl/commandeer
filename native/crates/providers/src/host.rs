//! Typed host boundary and a deterministic in-memory host for tests.
//!
//! Providers never touch the real filesystem, configuration, clipboard, shell,
//! or Win32 APIs. Every observable interaction is a [`HostRequest`] handed to
//! an injected [`ProviderHost`]. The composition root maps those requests to
//! the existing `commandeer-services`, `commandeer-windows`, `commandeer-files`
//! and `commandeer-tools` APIs (`StoreService`, `ConfigService`, `ScriptService`,
//! `windows::system`, `windows::appearance`, `windows::window_drag`,
//! `windows::alt_tab`, `apps::open_url`, `services::clipboard`, and so on).
//!
//! [`MemoryHost`] is a synthetic host used by tests and fixtures. It records
//! every request and changes only in-memory data; it never executes a Windows
//! action or writes a profile file.

use std::collections::{HashMap, HashSet, VecDeque};

use commandeer_core::palette::ConfirmOptions;
use commandeer_core::ranking::js_trim;
use commandeer_files::Bookmark;
use commandeer_services::{AppConfig, CommandOverride, Note, Quicklink, default_quicklinks};
use commandeer_tools::CurrencyRates;

use crate::apps::AppInfo;
use crate::clipboard::ClipboardItem;
use crate::model::{FeatureFlags, FeatureToggle, SystemActionId, ToastTone};
use crate::monitor_input::MonitorInputs;
use crate::processes::ProcessInfo;
use crate::settings::{CONFIG_WRITE_DEBOUNCE_MS, theme_catalog_names};
use crate::volume::AudioDevice;

/// Every side effect or read a provider command/step may request.
///
/// Requests are ordered and typed. The host applies them sequentially; reads
/// return their value through [`HostResponse`]. Configuration-mutating
/// requests update the host's shared in-memory config only after the durable
/// operation succeeds, matching the reference's `Object.assign` ordering.
#[derive(Debug, Clone, PartialEq)]
pub enum HostRequest {
    ReadQuicklinks,
    WriteQuicklinks(Vec<Quicklink>),
    ReadNotes,
    WriteNotes(Vec<Note>),
    ReadConfig,
    WriteConfig(AppConfig),
    ReadFeatures,
    SetFeature {
        feature: FeatureToggle,
        enabled: bool,
    },
    NewId,
    Confirm(ConfirmOptions),
    ReadThemes,
    GetAutostart,
    SetAutostart(bool),
    SetWindowDrag(bool),
    SetPerMonitorAltTab(bool),
    SetGlobalHotkey {
        hotkey: String,
        game_hotkey: String,
        game_mode: bool,
    },
    SetScreenshotHotkey {
        hotkey: String,
    },
    OpenUrl {
        url: String,
    },
    OpenPath {
        path: String,
    },
    RunScript {
        path: String,
    },
    RunScriptCapture {
        path: String,
    },
    CopyText {
        text: String,
    },
    SystemAction(SystemActionId),
    SetDarkMode {
        enabled: bool,
    },
    SetWindowTransparency {
        transparency: f64,
    },
    SetPaletteScale {
        scale: f64,
    },
    /// Update the shared config snapshot immediately and schedule a trailing
    /// whole-file write after `delay_ms` (reference `createConfigPersister`).
    ScheduleConfigWrite {
        snapshot: AppConfig,
        delay_ms: u32,
    },
    /// Write the newest pending config snapshot immediately.
    FlushConfigWrites,
    PreviewTheme {
        name: String,
    },
    ApplyTheme {
        name: String,
    },
    ApplyThemeByName {
        name: Option<String>,
    },
    ApplyStyle {
        style: Option<String>,
    },
    DataDir,
    Toast {
        message: String,
        tone: ToastTone,
    },
    RefreshCommands,
    ListApps,
    RunningAppPaths,
    RunApp {
        path: String,
    },
    ListBookmarks,
    ReadClipboardHistory,
    ClearClipboardHistory,
    PasteToPrevious {
        text: String,
    },
    RevealPath {
        path: String,
    },
    ListProcesses,
    KillProcess {
        pid: u32,
    },
    /// Terminate `pid` only if its image name still matches `name`.
    KillProcessNamed {
        pid: u32,
        name: String,
    },
    ListAudioDevices,
    GetVolume {
        device: Option<String>,
    },
    SetVolume {
        level: f64,
        device: Option<String>,
    },
    ToggleMute {
        device: Option<String>,
    },
    CachedMonitorInputs,
    ListMonitorInputs,
    SetMonitorInput {
        monitor_id: String,
        value: u8,
    },
    StartScreenshot {
        delay_ms: Option<u64>,
    },
    HidePalette,
    ShowHud {
        message: String,
        icon: Option<String>,
    },
    ReadOverrides,
    WriteOverrides(HashMap<String, CommandOverride>),
    SetCommandHotkey {
        command_id: String,
        hotkey: Option<String>,
    },
    GetRates,
    ReloadCurrentStep,
}

impl HostRequest {
    /// Stable key used by [`MemoryHost::errors`] to inject a failure.
    pub fn error_key(&self) -> Option<&'static str> {
        Some(match self {
            Self::ReadQuicklinks => "read_quicklinks",
            Self::WriteQuicklinks(_) => "write_quicklinks",
            Self::ReadNotes => "read_notes",
            Self::WriteNotes(_) => "write_notes",
            Self::ReadConfig => "read_config",
            Self::WriteConfig(_) => "write_config",
            Self::ReadFeatures => "read_features",
            Self::SetFeature { .. } => "set_feature",
            Self::NewId => "new_id",
            Self::Confirm(_) => "confirm",
            Self::ReadThemes => "read_themes",
            Self::GetAutostart => "get_autostart",
            Self::SetAutostart(_) => "set_autostart",
            Self::SetWindowDrag(_) => "set_window_drag",
            Self::SetPerMonitorAltTab(_) => "set_per_monitor_alt_tab",
            Self::SetGlobalHotkey { .. } => "set_global_hotkey",
            Self::SetScreenshotHotkey { .. } => "set_screenshot_hotkey",
            Self::OpenUrl { .. } => "open_url",
            Self::OpenPath { .. } => "open_path",
            Self::RunScript { .. } => "run_script",
            Self::RunScriptCapture { .. } => "run_script_capture",
            Self::CopyText { .. } => "copy_text",
            Self::SystemAction(_) => "system_action",
            Self::SetDarkMode { .. } => "set_dark_mode",
            Self::SetWindowTransparency { .. } => "set_window_transparency",
            Self::SetPaletteScale { .. } => "set_palette_scale",
            Self::ScheduleConfigWrite { .. } => "schedule_config_write",
            Self::FlushConfigWrites => "flush_config_writes",
            Self::PreviewTheme { .. } => "preview_theme",
            Self::ApplyTheme { .. } => "apply_theme",
            Self::ApplyThemeByName { .. } => "apply_theme_by_name",
            Self::ApplyStyle { .. } => "apply_style",
            Self::DataDir => "data_dir",
            Self::Toast { .. } => "toast",
            Self::RefreshCommands => "refresh_commands",
            Self::ListApps => "list_apps",
            Self::RunningAppPaths => "running_app_paths",
            Self::RunApp { .. } => "run_app",
            Self::ListBookmarks => "list_bookmarks",
            Self::ReadClipboardHistory => "read_clipboard_history",
            Self::ClearClipboardHistory => "clear_clipboard_history",
            Self::PasteToPrevious { .. } => "paste_to_previous",
            Self::RevealPath { .. } => "reveal_path",
            Self::ListProcesses => "list_processes",
            Self::KillProcess { .. } | Self::KillProcessNamed { .. } => "kill_process",
            Self::ListAudioDevices => "list_audio_devices",
            Self::GetVolume { .. } => "get_volume",
            Self::SetVolume { .. } => "set_volume",
            Self::ToggleMute { .. } => "toggle_mute",
            Self::CachedMonitorInputs => "cached_monitor_inputs",
            Self::ListMonitorInputs => "list_monitor_inputs",
            Self::SetMonitorInput { .. } => "set_monitor_input",
            Self::StartScreenshot { .. } => "start_screenshot",
            Self::HidePalette => "hide_palette",
            Self::ShowHud { .. } => "show_hud",
            Self::ReadOverrides => "read_overrides",
            Self::WriteOverrides(_) => "write_overrides",
            Self::SetCommandHotkey { .. } => "set_command_hotkey",
            Self::GetRates => "get_rates",
            Self::ReloadCurrentStep => "reload_current_step",
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum HostResponse {
    Unit,
    Bool(bool),
    Text(String),
    Id(String),
    Quicklinks(Vec<Quicklink>),
    Notes(Vec<Note>),
    Config(Box<AppConfig>),
    Features(FeatureFlags),
    Themes(Vec<String>),
    Confirmed(bool),
    Apps(Vec<AppInfo>),
    Paths(Vec<String>),
    Bookmarks(Vec<Bookmark>),
    ClipboardHistory(Vec<ClipboardItem>),
    Processes(Vec<ProcessInfo>),
    AudioDevices(Vec<AudioDevice>),
    Number(f64),
    Monitors(Vec<MonitorInputs>),
    Overrides(HashMap<String, CommandOverride>),
    Rates(Box<CurrencyRates>),
}

/// Injected side-effect boundary used by every provider step/action.
pub trait ProviderHost {
    fn handle(&mut self, request: HostRequest) -> Result<HostResponse, String>;

    fn read_quicklinks(&mut self) -> Result<Vec<Quicklink>, String> {
        expect_quicklinks(self.handle(HostRequest::ReadQuicklinks)?)
    }

    fn write_quicklinks(&mut self, quicklinks: Vec<Quicklink>) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::WriteQuicklinks(quicklinks))?)
    }

    fn read_notes(&mut self) -> Result<Vec<Note>, String> {
        expect_notes(self.handle(HostRequest::ReadNotes)?)
    }

    fn write_notes(&mut self, notes: Vec<Note>) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::WriteNotes(notes))?)
    }

    fn read_config(&mut self) -> Result<AppConfig, String> {
        expect_config(self.handle(HostRequest::ReadConfig)?)
    }

    fn write_config(&mut self, config: AppConfig) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::WriteConfig(config))?)
    }

    fn read_features(&mut self) -> Result<FeatureFlags, String> {
        expect_features(self.handle(HostRequest::ReadFeatures)?)
    }

    fn set_feature(&mut self, feature: FeatureToggle, enabled: bool) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::SetFeature { feature, enabled })?)
    }

    fn new_id(&mut self) -> Result<String, String> {
        expect_id(self.handle(HostRequest::NewId)?)
    }

    fn confirm(&mut self, options: &ConfirmOptions) -> Result<bool, String> {
        expect_confirmed(self.handle(HostRequest::Confirm(options.clone()))?)
    }

    fn read_themes(&mut self) -> Result<Vec<String>, String> {
        expect_themes(self.handle(HostRequest::ReadThemes)?)
    }

    fn get_autostart(&mut self) -> Result<bool, String> {
        expect_bool(self.handle(HostRequest::GetAutostart)?)
    }

    fn set_autostart(&mut self, enabled: bool) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::SetAutostart(enabled))?)
    }

    fn set_window_drag(&mut self, enabled: bool) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::SetWindowDrag(enabled))?)
    }

    fn set_per_monitor_alt_tab(&mut self, enabled: bool) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::SetPerMonitorAltTab(enabled))?)
    }

    fn set_global_hotkey(
        &mut self,
        hotkey: &str,
        game_hotkey: &str,
        game_mode: bool,
    ) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::SetGlobalHotkey {
            hotkey: hotkey.to_owned(),
            game_hotkey: game_hotkey.to_owned(),
            game_mode,
        })?)
    }

    fn set_screenshot_hotkey(&mut self, hotkey: &str) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::SetScreenshotHotkey {
            hotkey: hotkey.to_owned(),
        })?)
    }

    fn open_url(&mut self, url: &str) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::OpenUrl {
            url: url.to_owned(),
        })?)
    }

    fn open_path(&mut self, path: &str) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::OpenPath {
            path: path.to_owned(),
        })?)
    }

    fn run_script(&mut self, path: &str) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::RunScript {
            path: path.to_owned(),
        })?)
    }

    fn run_script_capture(&mut self, path: &str) -> Result<String, String> {
        expect_text(self.handle(HostRequest::RunScriptCapture {
            path: path.to_owned(),
        })?)
    }

    fn copy_text(&mut self, text: &str) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::CopyText {
            text: text.to_owned(),
        })?)
    }

    fn system_action(&mut self, action: SystemActionId) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::SystemAction(action))?)
    }

    fn set_dark_mode(&mut self, enabled: bool) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::SetDarkMode { enabled })?)
    }

    fn set_window_transparency(&mut self, transparency: f64) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::SetWindowTransparency { transparency })?)
    }

    fn set_palette_scale(&mut self, scale: f64) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::SetPaletteScale { scale })?)
    }

    fn schedule_config_write(&mut self, snapshot: AppConfig, delay_ms: u32) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::ScheduleConfigWrite { snapshot, delay_ms })?)
    }

    fn flush_config_writes(&mut self) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::FlushConfigWrites)?)
    }

    fn preview_theme(&mut self, name: &str) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::PreviewTheme {
            name: name.to_owned(),
        })?)
    }

    fn apply_theme(&mut self, name: &str) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::ApplyTheme {
            name: name.to_owned(),
        })?)
    }

    fn apply_theme_by_name(&mut self, name: Option<&str>) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::ApplyThemeByName {
            name: name.map(str::to_owned),
        })?)
    }

    fn apply_style(&mut self, style: Option<&str>) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::ApplyStyle {
            style: style.map(str::to_owned),
        })?)
    }

    fn data_dir(&mut self) -> Result<String, String> {
        expect_text(self.handle(HostRequest::DataDir)?)
    }

    fn toast(&mut self, message: &str, tone: ToastTone) {
        let _ = self.handle(HostRequest::Toast {
            message: message.to_owned(),
            tone,
        });
    }

    fn refresh_commands(&mut self) {
        let _ = self.handle(HostRequest::RefreshCommands);
    }

    fn list_apps(&mut self) -> Result<Vec<AppInfo>, String> {
        expect_apps(self.handle(HostRequest::ListApps)?)
    }

    fn running_app_paths(&mut self) -> Result<Vec<String>, String> {
        expect_paths(self.handle(HostRequest::RunningAppPaths)?)
    }

    fn run_app(&mut self, path: &str) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::RunApp {
            path: path.to_owned(),
        })?)
    }

    fn list_bookmarks(&mut self) -> Result<Vec<Bookmark>, String> {
        expect_bookmarks(self.handle(HostRequest::ListBookmarks)?)
    }

    fn read_clipboard_history(&mut self) -> Result<Vec<ClipboardItem>, String> {
        expect_clipboard_history(self.handle(HostRequest::ReadClipboardHistory)?)
    }

    fn clear_clipboard_history(&mut self) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::ClearClipboardHistory)?)
    }

    fn paste_to_previous(&mut self, text: &str) -> Result<bool, String> {
        expect_bool(self.handle(HostRequest::PasteToPrevious {
            text: text.to_owned(),
        })?)
    }

    fn reveal_path(&mut self, path: &str) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::RevealPath {
            path: path.to_owned(),
        })?)
    }

    fn list_processes(&mut self) -> Result<Vec<ProcessInfo>, String> {
        expect_processes(self.handle(HostRequest::ListProcesses)?)
    }

    fn kill_process(&mut self, pid: u32) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::KillProcess { pid })?)
    }

    fn kill_process_named(&mut self, pid: u32, name: &str) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::KillProcessNamed {
            pid,
            name: name.to_owned(),
        })?)
    }

    fn list_audio_devices(&mut self) -> Result<Vec<AudioDevice>, String> {
        expect_audio_devices(self.handle(HostRequest::ListAudioDevices)?)
    }

    fn get_volume(&mut self, device: Option<&str>) -> Result<f64, String> {
        expect_number(self.handle(HostRequest::GetVolume {
            device: device.map(str::to_owned),
        })?)
    }

    fn set_volume(&mut self, level: f64, device: Option<&str>) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::SetVolume {
            level,
            device: device.map(str::to_owned),
        })?)
    }

    fn toggle_mute(&mut self, device: Option<&str>) -> Result<bool, String> {
        expect_bool(self.handle(HostRequest::ToggleMute {
            device: device.map(str::to_owned),
        })?)
    }

    fn cached_monitor_inputs(&mut self) -> Result<Vec<MonitorInputs>, String> {
        expect_monitors(self.handle(HostRequest::CachedMonitorInputs)?)
    }

    fn list_monitor_inputs(&mut self) -> Result<Vec<MonitorInputs>, String> {
        expect_monitors(self.handle(HostRequest::ListMonitorInputs)?)
    }

    fn set_monitor_input(&mut self, monitor_id: &str, value: u8) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::SetMonitorInput {
            monitor_id: monitor_id.to_owned(),
            value,
        })?)
    }

    fn start_screenshot(&mut self, delay_ms: Option<u64>) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::StartScreenshot { delay_ms })?)
    }

    fn hide_palette(&mut self) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::HidePalette)?)
    }

    fn show_hud(&mut self, message: &str, icon: Option<&str>) {
        let _ = self.handle(HostRequest::ShowHud {
            message: message.to_owned(),
            icon: icon.map(str::to_owned),
        });
    }

    fn read_overrides(&mut self) -> Result<HashMap<String, CommandOverride>, String> {
        expect_overrides(self.handle(HostRequest::ReadOverrides)?)
    }

    fn write_overrides(
        &mut self,
        overrides: HashMap<String, CommandOverride>,
    ) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::WriteOverrides(overrides))?)
    }

    fn set_command_hotkey(&mut self, command_id: &str, hotkey: Option<&str>) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::SetCommandHotkey {
            command_id: command_id.to_owned(),
            hotkey: hotkey.map(str::to_owned),
        })?)
    }

    fn get_rates(&mut self) -> Result<CurrencyRates, String> {
        expect_rates(self.handle(HostRequest::GetRates)?)
    }

    fn reload_current_step(&mut self) -> Result<(), String> {
        expect_unit(self.handle(HostRequest::ReloadCurrentStep)?)
    }
}

fn unexpected(expected: &str, response: HostResponse) -> String {
    format!("host response mismatch: expected {expected}, got {response:?}")
}

fn expect_unit(response: HostResponse) -> Result<(), String> {
    match response {
        HostResponse::Unit => Ok(()),
        other => Err(unexpected("unit", other)),
    }
}

fn expect_bool(response: HostResponse) -> Result<bool, String> {
    match response {
        HostResponse::Bool(value) => Ok(value),
        other => Err(unexpected("bool", other)),
    }
}

fn expect_text(response: HostResponse) -> Result<String, String> {
    match response {
        HostResponse::Text(value) => Ok(value),
        other => Err(unexpected("text", other)),
    }
}

fn expect_id(response: HostResponse) -> Result<String, String> {
    match response {
        HostResponse::Id(value) => Ok(value),
        other => Err(unexpected("id", other)),
    }
}

fn expect_quicklinks(response: HostResponse) -> Result<Vec<Quicklink>, String> {
    match response {
        HostResponse::Quicklinks(value) => Ok(value),
        other => Err(unexpected("quicklinks", other)),
    }
}

fn expect_notes(response: HostResponse) -> Result<Vec<Note>, String> {
    match response {
        HostResponse::Notes(value) => Ok(value),
        other => Err(unexpected("notes", other)),
    }
}

fn expect_config(response: HostResponse) -> Result<AppConfig, String> {
    match response {
        HostResponse::Config(value) => Ok(*value),
        other => Err(unexpected("config", other)),
    }
}

fn expect_features(response: HostResponse) -> Result<FeatureFlags, String> {
    match response {
        HostResponse::Features(value) => Ok(value),
        other => Err(unexpected("features", other)),
    }
}

fn expect_themes(response: HostResponse) -> Result<Vec<String>, String> {
    match response {
        HostResponse::Themes(value) => Ok(value),
        other => Err(unexpected("themes", other)),
    }
}

fn expect_confirmed(response: HostResponse) -> Result<bool, String> {
    match response {
        HostResponse::Confirmed(value) => Ok(value),
        other => Err(unexpected("confirmed", other)),
    }
}

fn expect_apps(response: HostResponse) -> Result<Vec<AppInfo>, String> {
    match response {
        HostResponse::Apps(value) => Ok(value),
        other => Err(unexpected("apps", other)),
    }
}

fn expect_paths(response: HostResponse) -> Result<Vec<String>, String> {
    match response {
        HostResponse::Paths(value) => Ok(value),
        other => Err(unexpected("paths", other)),
    }
}

fn expect_bookmarks(response: HostResponse) -> Result<Vec<Bookmark>, String> {
    match response {
        HostResponse::Bookmarks(value) => Ok(value),
        other => Err(unexpected("bookmarks", other)),
    }
}

fn expect_clipboard_history(response: HostResponse) -> Result<Vec<ClipboardItem>, String> {
    match response {
        HostResponse::ClipboardHistory(value) => Ok(value),
        other => Err(unexpected("clipboard history", other)),
    }
}

fn expect_processes(response: HostResponse) -> Result<Vec<ProcessInfo>, String> {
    match response {
        HostResponse::Processes(value) => Ok(value),
        other => Err(unexpected("processes", other)),
    }
}

fn expect_audio_devices(response: HostResponse) -> Result<Vec<AudioDevice>, String> {
    match response {
        HostResponse::AudioDevices(value) => Ok(value),
        other => Err(unexpected("audio devices", other)),
    }
}

fn expect_number(response: HostResponse) -> Result<f64, String> {
    match response {
        HostResponse::Number(value) => Ok(value),
        other => Err(unexpected("number", other)),
    }
}

fn expect_monitors(response: HostResponse) -> Result<Vec<MonitorInputs>, String> {
    match response {
        HostResponse::Monitors(value) => Ok(value),
        other => Err(unexpected("monitors", other)),
    }
}

fn expect_overrides(response: HostResponse) -> Result<HashMap<String, CommandOverride>, String> {
    match response {
        HostResponse::Overrides(value) => Ok(value),
        other => Err(unexpected("overrides", other)),
    }
}

fn expect_rates(response: HostResponse) -> Result<CurrencyRates, String> {
    match response {
        HostResponse::Rates(value) => Ok(*value),
        other => Err(unexpected("rates", other)),
    }
}

/// Synthetic, side-effect-free host used by tests and fixtures.
///
/// All data lives in memory. Windows actions, URLs, file paths, clipboard
/// writes, scripts, config writes, and confirmations are only logged. The
/// default confirmation answer is `false` so destructive actions never proceed
/// unless a test explicitly queues `true` (or suppresses the key).
pub struct MemoryHost {
    pub quicklinks: Vec<Quicklink>,
    pub notes: Vec<Note>,
    pub config: AppConfig,
    pub features: FeatureFlags,
    pub autostart: bool,
    pub themes: Vec<String>,
    pub data_dir: String,
    pub capture_output: String,
    pub requests: Vec<HostRequest>,
    pub confirm_responses: VecDeque<bool>,
    pub suppressed_confirms: HashSet<String>,
    pub next_id_counter: u64,
    /// Errors keyed by [`HostRequest::error_key`]. When a matching request is
    /// handled it is still recorded, then returns the configured error string.
    pub errors: HashMap<&'static str, String>,
    pub apps: Vec<AppInfo>,
    pub running_app_paths: Vec<String>,
    pub bookmarks: Vec<Bookmark>,
    pub clipboard_history: Vec<ClipboardItem>,
    pub processes: Vec<ProcessInfo>,
    /// Per-pid synthetic termination failures for `kill_all` tests.
    pub kill_errors: HashMap<u32, String>,
    pub audio_devices: Vec<AudioDevice>,
    /// Device volume keyed by endpoint id; `None` is the default output.
    pub volumes: HashMap<Option<String>, f64>,
    pub muted: HashMap<Option<String>, bool>,
    pub monitor_inputs: Vec<MonitorInputs>,
    pub rates: Option<CurrencyRates>,
    pub overrides: HashMap<String, CommandOverride>,
    pub paste_succeeds: bool,
}

impl MemoryHost {
    pub fn new() -> Self {
        Self {
            quicklinks: default_quicklinks(),
            notes: Vec::new(),
            config: AppConfig {
                scripts_dir: "C:/synthetic/scripts".to_string(),
                ..AppConfig::default()
            },
            features: FeatureFlags::default(),
            autostart: false,
            themes: theme_catalog_names(&[]),
            data_dir: "C:/synthetic/dev.commandeer".to_string(),
            capture_output: "synthetic output".to_string(),
            requests: Vec::new(),
            confirm_responses: VecDeque::new(),
            suppressed_confirms: HashSet::new(),
            next_id_counter: 0,
            errors: HashMap::new(),
            apps: Vec::new(),
            running_app_paths: Vec::new(),
            bookmarks: Vec::new(),
            clipboard_history: Vec::new(),
            processes: Vec::new(),
            kill_errors: HashMap::new(),
            audio_devices: Vec::new(),
            volumes: HashMap::new(),
            muted: HashMap::new(),
            monitor_inputs: Vec::new(),
            rates: None,
            overrides: HashMap::new(),
            paste_succeeds: true,
        }
    }

    pub fn queue_confirm(&mut self, answer: bool) -> &mut Self {
        self.confirm_responses.push_back(answer);
        self
    }

    pub fn suppress_confirm(&mut self, key: impl Into<String>) -> &mut Self {
        self.suppressed_confirms.insert(key.into());
        self
    }

    pub fn fail(&mut self, request: &HostRequest, message: impl Into<String>) -> &mut Self {
        if let Some(key) = request.error_key() {
            self.errors.insert(key, message.into());
        }
        self
    }

    pub fn requests_for(&self, key: &str) -> Vec<&HostRequest> {
        self.requests
            .iter()
            .filter(|request| request.error_key() == Some(key))
            .collect()
    }
}

impl Default for MemoryHost {
    fn default() -> Self {
        Self::new()
    }
}

impl ProviderHost for MemoryHost {
    fn handle(&mut self, request: HostRequest) -> Result<HostResponse, String> {
        self.requests.push(request.clone());
        if let Some(key) = request.error_key()
            && let Some(error) = self.errors.get(key)
        {
            return Err(error.clone());
        }

        match request {
            HostRequest::ReadQuicklinks => Ok(HostResponse::Quicklinks(self.quicklinks.clone())),
            HostRequest::WriteQuicklinks(quicklinks) => {
                self.quicklinks = quicklinks;
                Ok(HostResponse::Unit)
            }
            HostRequest::ReadNotes => Ok(HostResponse::Notes(self.notes.clone())),
            HostRequest::WriteNotes(notes) => {
                self.notes = notes;
                Ok(HostResponse::Unit)
            }
            HostRequest::ReadConfig => Ok(HostResponse::Config(Box::new(self.config.clone()))),
            HostRequest::WriteConfig(config) => {
                self.config = config;
                Ok(HostResponse::Unit)
            }
            HostRequest::ReadFeatures => Ok(HostResponse::Features(self.features)),
            HostRequest::SetFeature { feature, enabled } => {
                self.features.set(feature, enabled);
                Ok(HostResponse::Unit)
            }
            HostRequest::NewId => {
                self.next_id_counter += 1;
                Ok(HostResponse::Id(format!(
                    "synthetic-id-{}",
                    self.next_id_counter
                )))
            }
            HostRequest::Confirm(options) => {
                let answer = options
                    .key
                    .as_ref()
                    .is_some_and(|key| self.suppressed_confirms.contains(key))
                    || self.confirm_responses.pop_front().unwrap_or(false);
                Ok(HostResponse::Confirmed(answer))
            }
            HostRequest::ReadThemes => Ok(HostResponse::Themes(self.themes.clone())),
            HostRequest::GetAutostart => Ok(HostResponse::Bool(self.autostart)),
            HostRequest::SetAutostart(enabled) => {
                self.autostart = enabled;
                Ok(HostResponse::Unit)
            }
            HostRequest::SetWindowDrag(_)
            | HostRequest::SetPerMonitorAltTab(_)
            | HostRequest::OpenUrl { .. }
            | HostRequest::OpenPath { .. }
            | HostRequest::RunScript { .. }
            | HostRequest::RunApp { .. }
            | HostRequest::RevealPath { .. }
            | HostRequest::CopyText { .. }
            | HostRequest::SystemAction(_)
            | HostRequest::SetDarkMode { .. }
            | HostRequest::SetWindowTransparency { .. }
            | HostRequest::SetPaletteScale { .. }
            | HostRequest::FlushConfigWrites
            | HostRequest::PreviewTheme { .. }
            | HostRequest::ApplyTheme { .. }
            | HostRequest::ApplyThemeByName { .. }
            | HostRequest::ApplyStyle { .. }
            | HostRequest::Toast { .. }
            | HostRequest::RefreshCommands
            | HostRequest::StartScreenshot { .. }
            | HostRequest::HidePalette
            | HostRequest::ShowHud { .. }
            | HostRequest::ReloadCurrentStep => Ok(HostResponse::Unit),
            HostRequest::SetMonitorInput { monitor_id, value } => {
                for monitor in &mut self.monitor_inputs {
                    if monitor.id == monitor_id {
                        monitor.current = Some(value);
                    }
                }
                Ok(HostResponse::Unit)
            }
            HostRequest::ListApps => Ok(HostResponse::Apps(self.apps.clone())),
            HostRequest::RunningAppPaths => Ok(HostResponse::Paths(self.running_app_paths.clone())),
            HostRequest::ListBookmarks => Ok(HostResponse::Bookmarks(self.bookmarks.clone())),
            HostRequest::ReadClipboardHistory => Ok(HostResponse::ClipboardHistory(
                self.clipboard_history.clone(),
            )),
            HostRequest::ClearClipboardHistory => {
                self.clipboard_history.clear();
                Ok(HostResponse::Unit)
            }
            HostRequest::PasteToPrevious { .. } => Ok(HostResponse::Bool(self.paste_succeeds)),
            HostRequest::ListProcesses => Ok(HostResponse::Processes(self.processes.clone())),
            HostRequest::KillProcess { pid } | HostRequest::KillProcessNamed { pid, .. } => {
                if let Some(error) = self.kill_errors.get(&pid) {
                    return Err(error.clone());
                }
                Ok(HostResponse::Unit)
            }
            HostRequest::ListAudioDevices => {
                Ok(HostResponse::AudioDevices(self.audio_devices.clone()))
            }
            HostRequest::GetVolume { device } => Ok(HostResponse::Number(
                self.volumes.get(&device).copied().unwrap_or(0.5),
            )),
            HostRequest::SetVolume { level, device } => {
                self.volumes.insert(device, level.clamp(0.0, 1.0));
                Ok(HostResponse::Unit)
            }
            HostRequest::ToggleMute { device } => {
                let next = !self.muted.get(&device).copied().unwrap_or(false);
                self.muted.insert(device, next);
                Ok(HostResponse::Bool(next))
            }
            HostRequest::CachedMonitorInputs | HostRequest::ListMonitorInputs => {
                Ok(HostResponse::Monitors(self.monitor_inputs.clone()))
            }
            HostRequest::ReadOverrides => Ok(HostResponse::Overrides(self.overrides.clone())),
            HostRequest::WriteOverrides(overrides) => {
                self.overrides = overrides;
                Ok(HostResponse::Unit)
            }
            HostRequest::SetCommandHotkey { command_id, hotkey } => {
                let hotkey = hotkey
                    .map(|binding| js_trim(&binding).to_string())
                    .filter(|binding| !binding.is_empty());
                let mut ov = self.overrides.get(&command_id).cloned().unwrap_or_default();
                ov.hotkey = hotkey;
                if ov.alias.is_none() && ov.pinned.is_none() && ov.hotkey.is_none() {
                    self.overrides.remove(&command_id);
                } else {
                    self.overrides.insert(command_id, ov);
                }
                Ok(HostResponse::Unit)
            }
            HostRequest::GetRates => match &self.rates {
                Some(rates) => Ok(HostResponse::Rates(Box::new(rates.clone()))),
                None => Err("synthetic rates unavailable".to_string()),
            },
            HostRequest::SetGlobalHotkey {
                hotkey,
                game_hotkey,
                ..
            } => {
                self.config.global_hotkey = Some(hotkey);
                self.config.global_hotkey_game = Some(game_hotkey);
                Ok(HostResponse::Unit)
            }
            HostRequest::SetScreenshotHotkey { hotkey } => {
                self.config.screenshot_hotkey = Some(hotkey);
                Ok(HostResponse::Unit)
            }
            HostRequest::RunScriptCapture { .. } => {
                Ok(HostResponse::Text(self.capture_output.clone()))
            }
            HostRequest::DataDir => Ok(HostResponse::Text(self.data_dir.clone())),
            HostRequest::ScheduleConfigWrite { snapshot, .. } => {
                // The reference persister updates the shared config immediately
                // and postpones only the durable whole-file write.
                self.config = snapshot;
                Ok(HostResponse::Unit)
            }
        }
    }
}

/// Reference slider persistence debounce (milliseconds).
pub const SLIDER_CONFIG_WRITE_DELAY_MS: u32 = CONFIG_WRITE_DEBOUNCE_MS;
