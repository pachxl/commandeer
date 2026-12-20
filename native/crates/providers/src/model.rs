//! Typed command, step, action and navigation records shared by all providers.
//!
//! The records mirror the legacy `Command` / `Step` / `StepResult` contract in
//! `src/types.ts` and convert directly into `commandeer-core` palette records
//! for ranking and reducer integration. Unlike the legacy opaque payloads,
//! command behavior is a typed enum and every host interaction goes through
//! [`ProviderHost`].

use std::collections::BTreeMap;

use commandeer_core::{
    palette::{
        Command as CoreCommand, CommandId, CommandSource, FormField, FormValue, ItemPayload,
        LivePreview, PaletteAccessory, PaletteItem, PaletteMetadata, SliderSpec, Step as CoreStep,
        StepCapabilities, StepKind, StepResult as CoreStepResult, command_to_item, search_text_for,
    },
    ranking::{SearchRecord, SearchSource},
};
use commandeer_files::Bookmark;
use commandeer_services::{Note, Quicklink, ScriptInfo};
use serde::{Deserialize, Serialize};

use crate::host::ProviderHost;

/// Typed `Command.data` payload preserved from the legacy records.
#[derive(Debug, Clone, PartialEq)]
pub enum CommandData {
    None,
    Text(String),
    Path(String),
    /// Script discovery record (path, extension, folder, icon and full parsed
    /// Raycast/Vicinae metadata, including arguments and confirmation flag).
    Script {
        script: Box<ScriptInfo>,
    },
    Quicklink(Quicklink),
    Note(Note),
    App {
        app: crate::apps::AppInfo,
    },
    Clipboard {
        item: crate::clipboard::ClipboardItem,
    },
    Bookmark {
        bookmark: Bookmark,
    },
    Process {
        group: crate::processes::ProcessGroup,
    },
    MonitorInput {
        monitor_id: String,
        value: u8,
    },
    AudioDevice {
        device: crate::volume::AudioDevice,
    },
}

/// Windows system action ids matching `commands::system::system_action`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SystemActionId {
    Lock,
    Sleep,
    Hibernate,
    Shutdown,
    Restart,
    Logout,
    EmptyTrash,
}

impl SystemActionId {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lock => "lock",
            Self::Sleep => "sleep",
            Self::Hibernate => "hibernate",
            Self::Shutdown => "shutdown",
            Self::Restart => "restart",
            Self::Logout => "logout",
            Self::EmptyTrash => "empty-trash",
        }
    }

    /// Convert to the current `commandeer-windows` system action enum. The
    /// provider never calls `system_action` itself; the composition root does
    /// after a confirmation or direct command activation.
    #[cfg(target_os = "windows")]
    pub const fn to_windows_action(self) -> commandeer_windows::system::SystemAction {
        use commandeer_windows::system::SystemAction;
        match self {
            Self::Lock => SystemAction::Lock,
            Self::Sleep => SystemAction::Sleep,
            Self::Hibernate => SystemAction::Hibernate,
            Self::Shutdown => SystemAction::Shutdown,
            Self::Restart => SystemAction::Restart,
            Self::Logout => SystemAction::Logout,
            Self::EmptyTrash => SystemAction::EmptyTrash,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToastTone {
    Success,
    Error,
    Info,
}

/// Direct root command action. Root activation executes it through the host;
/// failures surface as errors, matching the reference Palette's `SetError`.
#[derive(Debug, Clone, PartialEq)]
pub enum CommandAction {
    RunScript {
        path: String,
    },
    OpenUrl {
        url: String,
    },
    CopyText {
        text: String,
        success_toast: Option<String>,
    },
    SystemAction {
        action: SystemActionId,
    },
    SetDarkMode {
        enabled: bool,
    },
    RunApp {
        path: String,
    },
    StartScreenshot {
        delay_ms: Option<u64>,
    },
    ToggleMute {
        device: Option<String>,
    },
    SetMonitorInput {
        monitor_id: String,
        value: u8,
    },
    KillProcess {
        name: String,
        pids: Vec<u32>,
    },
    ClearClipboardHistory,
}

/// Actions and nested steps emitted by a provider command.
#[derive(Debug, Clone, PartialEq)]
pub enum RootActivation {
    /// The root palette intercepts rows with `liveOutputKey` before resolving
    /// the command: Enter re-runs capture, stays open, and shows a toast.
    RefreshInlineScript {
        path: String,
    },
    Action(CommandAction),
    PushStep(Box<ProviderStep>),
    None,
}

/// Result of activating a root command. `Done` maps to the palette's
/// "record use and close unless `noClose`" path.
#[derive(Debug, Clone, PartialEq)]
pub enum ActivationOutcome {
    Done,
    Stay,
    Push(Box<ProviderStep>),
    Error(String),
}

/// A root command record with all legacy metadata plus typed behavior.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderCommand {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
    pub icon: String,
    pub source: Option<CommandSource>,
    pub icon_path: Option<String>,
    pub folder_name: Option<String>,
    pub is_folder: bool,
    pub keywords: Vec<String>,
    pub aliases: Vec<String>,
    pub action_label: Option<String>,
    pub search_only: bool,
    pub data: CommandData,
    pub no_close: bool,
    pub color: Option<String>,
    pub accessories: Vec<PaletteAccessory>,
    pub metadata: Vec<PaletteMetadata>,
    pub live_output_key: Option<String>,
    pub running: bool,
    pub detail_markdown: Option<String>,
    /// Present for leaf commands that run directly.
    pub action: Option<CommandAction>,
    /// Present for commands that push a step.
    pub root_step: Option<RootStepFactory>,
}

impl ProviderCommand {
    pub fn new(id: impl Into<String>, label: impl Into<String>, icon: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            description: None,
            icon: icon.into(),
            source: None,
            icon_path: None,
            folder_name: None,
            is_folder: false,
            keywords: Vec::new(),
            aliases: Vec::new(),
            action_label: None,
            search_only: false,
            data: CommandData::None,
            no_close: false,
            color: None,
            accessories: Vec::new(),
            metadata: Vec::new(),
            live_output_key: None,
            running: false,
            detail_markdown: None,
            action: None,
            root_step: None,
        }
    }

    pub fn has_action(&self) -> bool {
        self.action.is_some()
    }

    pub fn has_root_step(&self) -> bool {
        self.root_step.is_some()
    }

    /// Effective root activation order, matching `Palette.tsx`:
    /// inline live output wins, then direct action, then root step.
    pub fn activation(&self) -> RootActivation {
        if let Some(path) = &self.live_output_key {
            return RootActivation::RefreshInlineScript { path: path.clone() };
        }
        if let Some(action) = &self.action {
            return RootActivation::Action(action.clone());
        }
        if let Some(step) = &self.root_step {
            return RootActivation::PushStep(Box::new(step.build()));
        }
        RootActivation::None
    }

    /// Resolve deep-link navigation for this command (navigation only; a leaf
    /// action is wrapped in a one-row step so the URI itself cannot execute it,
    /// matching `commandDeepLinkStep`).
    pub fn deep_link_step(&self) -> Option<ProviderStep> {
        if let Some(step) = &self.root_step {
            return Some(step.build());
        }
        self.action.as_ref()?;
        Some(ProviderStep::new(
            format!("deep-link:{}", self.id),
            self.label.clone(),
            format!("{} — press Enter to continue", self.label),
            None,
            StepBehavior::DeepLink {
                command: Box::new(self.clone()),
            },
        ))
    }

    /// Execute a root activation against the injected host.
    pub fn activate(&self, host: &mut dyn ProviderHost) -> Result<ActivationOutcome, String> {
        match self.activation() {
            RootActivation::RefreshInlineScript { path } => {
                match host.run_script_capture(&path) {
                    Ok(_) => {
                        host.toast("Refreshed", ToastTone::Info);
                    }
                    Err(error) => {
                        host.toast(&format!("Refresh failed: {error}"), ToastTone::Error);
                    }
                }
                Ok(ActivationOutcome::Stay)
            }
            RootActivation::Action(action) => {
                execute_action(&action, host)?;
                if self.no_close {
                    Ok(ActivationOutcome::Stay)
                } else {
                    Ok(ActivationOutcome::Done)
                }
            }
            RootActivation::PushStep(step) => Ok(ActivationOutcome::Push(step)),
            RootActivation::None => Ok(ActivationOutcome::Stay),
        }
    }

    pub fn to_core_command(&self) -> CoreCommand {
        let data = match &self.data {
            CommandData::None => None,
            CommandData::Text(value) | CommandData::Path(value) => {
                Some(ItemPayload::Text(value.clone()))
            }
            CommandData::Script { script } => Some(ItemPayload::Text(script.path.clone())),
            CommandData::Quicklink(quicklink) => Some(ItemPayload::Quicklink {
                id: quicklink.id.clone(),
                name: quicklink.name.clone(),
                url: quicklink.url.clone(),
                icon: quicklink.icon.clone(),
            }),
            CommandData::Note(note) => Some(ItemPayload::Note {
                id: note.id.clone(),
                title: note.title.clone(),
                content: note.content.clone(),
            }),
            CommandData::App { app } => Some(ItemPayload::App {
                name: app.name.clone(),
                path: app.path.clone(),
            }),
            CommandData::Clipboard { item } => Some(ItemPayload::Clipboard {
                id: item.id.clone(),
                text: item.text.clone(),
                copied_at: item.copied_at.clone(),
            }),
            CommandData::Bookmark { bookmark } => Some(ItemPayload::Bookmark {
                name: bookmark.name.clone(),
                url: bookmark.url.clone(),
                browser: bookmark.browser.clone(),
            }),
            CommandData::Process { group } => Some(ItemPayload::Process {
                name: group.name.clone(),
                pids: group.pids.clone(),
                memory: group.memory,
                exe_path: group.exe_path.clone(),
            }),
            CommandData::MonitorInput { monitor_id, value } => Some(ItemPayload::MonitorInput {
                monitor_id: monitor_id.clone(),
                value: *value,
            }),
            CommandData::AudioDevice { device } => Some(ItemPayload::AudioDevice {
                id: device.id.clone(),
                name: device.name.clone(),
                is_default: device.is_default,
            }),
        };
        CoreCommand {
            id: CommandId::new(self.id.clone()),
            label: self.label.clone(),
            description: self.description.clone(),
            icon: self.icon.clone(),
            source: self.source,
            icon_path: self.icon_path.clone(),
            folder_name: self.folder_name.clone(),
            is_folder: self.is_folder,
            keywords: self.keywords.clone(),
            aliases: self.aliases.clone(),
            action_label: self.action_label.clone(),
            search_only: self.search_only,
            data,
            color: self.color.clone(),
            accessories: self.accessories.clone(),
            metadata: self.metadata.clone(),
            live_output_key: self.live_output_key.clone(),
            running: self.running,
            detail_markdown: self.detail_markdown.clone(),
            no_close: self.no_close,
            has_action: self.has_action(),
            has_root_step: self.has_root_step(),
        }
    }

    /// Root palette item (`commandToItem`): folder rows have no sublabel.
    pub fn to_palette_item(&self) -> PaletteItem {
        command_to_item(&self.to_core_command())
    }

    /// Flat search item (`commandsToFlatItems`): folder name is the sublabel
    /// and is folded into the weighted search text.
    pub fn to_flat_palette_item(&self) -> PaletteItem {
        let command = self.to_core_command();
        let mut item = command_to_item(&command);
        item.sublabel = command.folder_name.clone();
        item.search_text = search_text_for(&command, command.folder_name.as_deref());
        item
    }

    /// Root search record for `commandeer-core::ranking`. Static aliases and
    /// keywords are folded into the search text by `search_text_for`; user
    /// aliases from `overrides.json` are applied by `ranking::apply_override`.
    pub fn to_search_record(&self) -> SearchRecord {
        let command = self.to_core_command();
        SearchRecord {
            id: self.id.clone(),
            label: self.label.clone(),
            sublabel: if self.is_folder {
                None
            } else {
                self.description.clone()
            },
            search_text: search_text_for(&command, None),
            source: self.source.map(search_source),
        }
    }

    /// Flat-search record: folderName is the sublabel/search prefix.
    pub fn to_flat_search_record(&self) -> SearchRecord {
        let command = self.to_core_command();
        SearchRecord {
            id: self.id.clone(),
            label: self.label.clone(),
            sublabel: self.folder_name.clone(),
            search_text: search_text_for(&command, self.folder_name.as_deref()),
            source: self.source.map(search_source),
        }
    }
}

fn search_source(source: CommandSource) -> SearchSource {
    match source {
        CommandSource::Builtin => SearchSource::Builtin,
        CommandSource::Script => SearchSource::Script,
        CommandSource::App => SearchSource::App,
        CommandSource::Window => SearchSource::Window,
        CommandSource::File => SearchSource::File,
        CommandSource::Calculator => SearchSource::Calculator,
        CommandSource::System => SearchSource::System,
        CommandSource::Quicklink => SearchSource::Quicklink,
        CommandSource::Clipboard => SearchSource::Clipboard,
        CommandSource::Bookmark => SearchSource::Bookmark,
        CommandSource::Note => SearchSource::Note,
    }
}

/// Execute a leaf action through the injected host.
pub fn execute_action(action: &CommandAction, host: &mut dyn ProviderHost) -> Result<(), String> {
    match action {
        CommandAction::RunScript { path } => host.run_script(path),
        CommandAction::OpenUrl { url } => host.open_url(url),
        CommandAction::CopyText {
            text,
            success_toast,
        } => {
            host.copy_text(text)?;
            if let Some(message) = success_toast {
                host.toast(message, ToastTone::Success);
            }
            Ok(())
        }
        CommandAction::SystemAction { action } => host.system_action(*action),
        CommandAction::SetDarkMode { enabled } => host.set_dark_mode(*enabled),
        CommandAction::RunApp { path } => host.run_app(path),
        CommandAction::StartScreenshot { delay_ms } => host.start_screenshot(*delay_ms),
        CommandAction::ToggleMute { device } => {
            let _ = host.toggle_mute(device.as_deref())?;
            Ok(())
        }
        CommandAction::SetMonitorInput { monitor_id, value } => {
            host.set_monitor_input(monitor_id, *value)
        }
        CommandAction::KillProcess { name, pids } => {
            crate::processes::kill_all_verified(name, pids, host)
        }
        CommandAction::ClearClipboardHistory => {
            let options = crate::clipboard::clear_clipboard_confirm_options();
            if !host.confirm(&options)? {
                return Ok(());
            }
            host.clear_clipboard_history()?;
            host.toast("Clipboard history cleared", ToastTone::Success);
            Ok(())
        }
    }
}

/// Build a root step from a root command's typed factory.
#[derive(Debug, Clone, PartialEq)]
pub enum RootStepFactory {
    ScriptFolder {
        folder_name: String,
        scripts: Vec<ScriptInfo>,
    },
    ScriptConfirm {
        script: Box<ScriptInfo>,
    },
    QuicklinkInput {
        quicklink: Box<Quicklink>,
    },
    QuicklinkAddName,
    QuicklinkRemove,
    NoteAddTitle,
    NoteRemove,
    SystemConfirm {
        action: SystemActionId,
    },
    Settings,
    WebSearchInput,
    VolumeMixer,
    VolumeDevices,
    MonitorInputList,
    ClipboardHistory,
    ProcessKill,
    CalculatorInput,
    TimezonesInput,
}

impl RootStepFactory {
    pub fn build(&self) -> ProviderStep {
        match self {
            Self::ScriptFolder {
                folder_name,
                scripts,
            } => ProviderStep::new(
                format!("folder-step:{folder_name}"),
                folder_name.clone(),
                format!("Search {folder_name}..."),
                None,
                StepBehavior::ScriptFolder {
                    folder_name: folder_name.clone(),
                    scripts: scripts.clone(),
                },
            ),
            Self::ScriptConfirm { script } => ProviderStep::script_confirm((**script).clone()),
            Self::QuicklinkInput { quicklink } => {
                ProviderStep::quicklink_input((**quicklink).clone())
            }
            Self::QuicklinkAddName => ProviderStep::quicklink_add_name(),
            Self::QuicklinkRemove => ProviderStep::quicklink_remove(),
            Self::NoteAddTitle => ProviderStep::note_add_title(),
            Self::NoteRemove => ProviderStep::note_remove(),
            Self::SystemConfirm { action } => ProviderStep::system_confirm(*action),
            Self::Settings => ProviderStep::settings_root(),
            Self::WebSearchInput => ProviderStep::web_search_input(),
            Self::VolumeMixer => ProviderStep::volume_mixer(),
            Self::VolumeDevices => ProviderStep::volume_devices(),
            Self::MonitorInputList => ProviderStep::monitor_input_list(),
            Self::ClipboardHistory => ProviderStep::clipboard_history(),
            Self::ProcessKill => ProviderStep::process_kill(),
            Self::CalculatorInput => ProviderStep::calculator_input(),
            Self::TimezonesInput => ProviderStep::timezones_input(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyKind {
    Toggle,
    Game,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StepBehavior {
    ScriptFolder {
        folder_name: String,
        scripts: Vec<ScriptInfo>,
    },
    ScriptConfirm {
        script: Box<ScriptInfo>,
    },
    QuicklinkInput {
        quicklink: Box<Quicklink>,
    },
    QuicklinkAddName,
    QuicklinkAddUrl {
        name: String,
    },
    QuicklinkRemove,
    NoteAddTitle,
    NoteAddContent {
        title: String,
    },
    NoteRemove,
    SystemConfirm {
        action: SystemActionId,
    },
    SettingsRoot,
    SettingsChooseTheme,
    SettingsTransparency {
        current_percent: i32,
    },
    SettingsScale {
        current_percent: i32,
    },
    SettingsScriptsDirectoryForm {
        default_scripts_dir: String,
    },
    SettingsSearchRoots,
    SettingsSearchRootsForm {
        default_search_paths: String,
    },
    SettingsHotkey {
        which: HotkeyKind,
        current: String,
    },
    SettingsScreenshotHotkey {
        current: String,
    },
    WebSearchInput,
    VolumeMixer,
    VolumeDevices,
    VolumeSlider {
        device: crate::volume::AudioDevice,
    },
    MonitorInputList,
    ClipboardHistory,
    ProcessKill,
    CalculatorInput,
    TimezonesInput,
    OverrideAlias {
        command_id: String,
    },
    OverrideHotkey {
        command_id: String,
    },
    DeepLink {
        command: Box<ProviderCommand>,
    },
}

pub type FormValues = BTreeMap<String, FormValue>;

/// Typed step record with load/select/commit/form/slider handlers.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderStep {
    pub id: String,
    pub label: String,
    pub placeholder: String,
    pub icon: Option<String>,
    pub kind: StepKind,
    pub behavior: StepBehavior,
}

impl ProviderStep {
    pub(crate) fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        placeholder: impl Into<String>,
        icon: Option<String>,
        behavior: StepBehavior,
    ) -> Self {
        let id = id.into();
        let label = label.into();
        let placeholder = placeholder.into();
        let (kind, icon) = step_kind_and_icon(&behavior, icon);
        Self {
            id,
            label,
            placeholder,
            icon,
            kind,
            behavior,
        }
    }

    pub fn script_confirm(script: ScriptInfo) -> Self {
        let title = crate::scripts::script_title(&script);
        Self::new(
            format!("script:{}:confirm", script.path),
            title.clone(),
            format!("Run \"{title}\"?"),
            None,
            StepBehavior::ScriptConfirm {
                script: Box::new(script),
            },
        )
    }

    pub fn quicklink_input(quicklink: Quicklink) -> Self {
        Self::new(
            format!("quicklink:input:{}", quicklink.id),
            quicklink.name.clone(),
            format!("Type query for {}...", quicklink.name),
            None,
            StepBehavior::QuicklinkInput {
                quicklink: Box::new(quicklink),
            },
        )
    }

    pub fn quicklink_add_name() -> Self {
        Self::new(
            "quicklink:add:name",
            "Add Quick Link",
            "Name (e.g. Search Google)...",
            None,
            StepBehavior::QuicklinkAddName,
        )
    }

    pub fn quicklink_add_url(name: String) -> Self {
        Self::new(
            "quicklink:add:url",
            "Add Quick Link URL",
            "URL with optional {query} placeholder...",
            None,
            StepBehavior::QuicklinkAddUrl { name },
        )
    }

    pub fn quicklink_remove() -> Self {
        Self::new(
            "quicklink:remove",
            "Remove Quick Link",
            "Select a quick link to remove...",
            None,
            StepBehavior::QuicklinkRemove,
        )
    }

    pub fn note_add_title() -> Self {
        Self::new(
            "note:add:title",
            "Add Note",
            "Title...",
            None,
            StepBehavior::NoteAddTitle,
        )
    }

    pub fn note_add_content(title: String) -> Self {
        Self::new(
            "note:add:content",
            "Note Text",
            "Paste or type the note text...",
            None,
            StepBehavior::NoteAddContent { title },
        )
    }

    pub fn note_remove() -> Self {
        Self::new(
            "note:remove",
            "Remove Note",
            "Select a note to remove...",
            None,
            StepBehavior::NoteRemove,
        )
    }

    pub fn system_confirm(action: SystemActionId) -> Self {
        crate::system::system_confirm_step(action)
    }

    pub fn settings_root() -> Self {
        Self::new(
            "settings:root",
            "Settings",
            "Select a setting...",
            None,
            StepBehavior::SettingsRoot,
        )
    }

    pub fn settings_choose_theme() -> Self {
        Self::new(
            "settings:choose-theme",
            "Choose Theme",
            "Select a theme...",
            None,
            StepBehavior::SettingsChooseTheme,
        )
    }

    pub fn settings_transparency(current_percent: i32) -> Self {
        Self::new(
            "settings:transparency",
            "Window Transparency",
            format!("Adjust window transparency (Current: {current_percent}%)"),
            Some("eye".to_string()),
            StepBehavior::SettingsTransparency { current_percent },
        )
    }

    pub fn settings_scale(current_percent: i32) -> Self {
        Self::new(
            "settings:scale",
            "Scale",
            format!("Adjust palette scale (Current: {current_percent}%)"),
            Some("scale".to_string()),
            StepBehavior::SettingsScale { current_percent },
        )
    }

    pub fn settings_scripts_directory_form(default_scripts_dir: String) -> Self {
        Self::new(
            "settings:scripts-directory",
            "Scripts Directory",
            "Set the directory Commandeer scans for scripts",
            None,
            StepBehavior::SettingsScriptsDirectoryForm {
                default_scripts_dir,
            },
        )
    }

    pub fn settings_search_roots() -> Self {
        Self::new(
            "settings:search-roots",
            "File Search Roots",
            "Edit, reset, or open a configured root...",
            None,
            StepBehavior::SettingsSearchRoots,
        )
    }

    pub fn settings_search_roots_form(default_search_paths: String) -> Self {
        Self::new(
            "settings:search-roots:edit",
            "Edit File Search Roots",
            "Enter one absolute directory per line",
            None,
            StepBehavior::SettingsSearchRootsForm {
                default_search_paths,
            },
        )
    }

    pub fn settings_hotkey(which: HotkeyKind, current: String) -> Self {
        let (id, label) = match which {
            HotkeyKind::Toggle => ("settings:toggle-hotkey", "Toggle Hotkey"),
            HotkeyKind::Game => ("settings:game-hotkey", "Game Mode Hotkey"),
        };
        Self::new(
            id,
            label,
            format!("Type a hotkey (e.g. Ctrl+Space, Alt+Shift+P). Current: {current}"),
            None,
            StepBehavior::SettingsHotkey { which, current },
        )
    }

    pub fn settings_screenshot_hotkey(current: String) -> Self {
        Self::new(
            "settings:screenshot-hotkey",
            "Screenshot Hotkey",
            format!("Type a hotkey (e.g. Insert, Ctrl+Shift+S). Current: {current}"),
            None,
            StepBehavior::SettingsScreenshotHotkey { current },
        )
    }

    pub fn web_search_input() -> Self {
        Self::new(
            "search-input",
            "Search",
            "Type your search...",
            None,
            StepBehavior::WebSearchInput,
        )
    }

    pub fn volume_mixer() -> Self {
        Self::new(
            crate::volume::VOLUME_MIXER_COMMAND_ID,
            "Volume Mixer",
            "Volume Mixer",
            Some("volume".to_string()),
            StepBehavior::VolumeMixer,
        )
    }

    pub fn volume_devices() -> Self {
        Self::new(
            "volume:devices",
            "Set Volume",
            "Select an output device...",
            None,
            StepBehavior::VolumeDevices,
        )
    }

    pub fn volume_slider(device: crate::volume::AudioDevice) -> Self {
        let label = device.name.clone();
        let placeholder = format!("Volume — {label}");
        Self::new(
            format!("volume:slider:{}", device.id),
            label,
            placeholder,
            Some("volume".to_string()),
            StepBehavior::VolumeSlider { device },
        )
    }

    pub fn monitor_input_list() -> Self {
        Self::new(
            "monitor-input:list",
            "Switch Monitor Input",
            "Choose an input...",
            None,
            StepBehavior::MonitorInputList,
        )
    }

    pub fn clipboard_history() -> Self {
        Self::new(
            "clipboard:history",
            "Clipboard History",
            "Select an item to paste...",
            None,
            StepBehavior::ClipboardHistory,
        )
    }

    pub fn process_kill() -> Self {
        Self::new(
            "process:kill",
            "Kill Process",
            "Search processes to kill...",
            None,
            StepBehavior::ProcessKill,
        )
    }

    pub fn calculator_input() -> Self {
        Self::new(
            "calculator:input",
            "Calculator",
            "Type an expression (e.g. 40+2, 100 usd to eur)...",
            None,
            StepBehavior::CalculatorInput,
        )
    }

    pub fn timezones_input() -> Self {
        Self::new(
            "timezones:input",
            "Time Zone Converter",
            "e.g. 4pm bst to est, 16:30 to tokyo, pst to gmt...",
            None,
            StepBehavior::TimezonesInput,
        )
    }

    pub fn override_alias_step(
        command_id: impl Into<String>,
        item_label: impl Into<String>,
    ) -> Self {
        let command_id = command_id.into();
        let item_label = item_label.into();
        Self::new(
            format!("overrides:alias:{command_id}"),
            format!("Alias: {item_label}"),
            "Type an alias (leave empty to clear)…",
            None,
            StepBehavior::OverrideAlias { command_id },
        )
    }

    pub fn override_hotkey_step(
        command_id: impl Into<String>,
        item_label: impl Into<String>,
    ) -> Self {
        let command_id = command_id.into();
        let item_label = item_label.into();
        Self::new(
            format!("overrides:hotkey:{command_id}"),
            format!("Hotkey: {item_label}"),
            "e.g. Ctrl+Alt+L (leave empty to clear)…",
            None,
            StepBehavior::OverrideHotkey { command_id },
        )
    }

    pub fn capabilities(&self) -> StepCapabilities {
        let mut capabilities = StepCapabilities::default();
        match self.behavior {
            StepBehavior::ScriptFolder { .. }
            | StepBehavior::ScriptConfirm { .. }
            | StepBehavior::QuicklinkRemove
            | StepBehavior::NoteRemove
            | StepBehavior::SystemConfirm { .. }
            | StepBehavior::SettingsRoot
            | StepBehavior::SettingsSearchRoots
            | StepBehavior::VolumeDevices
            | StepBehavior::MonitorInputList
            | StepBehavior::ClipboardHistory
            | StepBehavior::ProcessKill => {
                capabilities.has_load = true;
            }
            StepBehavior::QuicklinkInput { .. }
            | StepBehavior::QuicklinkAddName
            | StepBehavior::QuicklinkAddUrl { .. }
            | StepBehavior::NoteAddTitle
            | StepBehavior::NoteAddContent { .. }
            | StepBehavior::WebSearchInput
            | StepBehavior::OverrideAlias { .. }
            | StepBehavior::OverrideHotkey { .. } => {
                capabilities.has_commit_query = true;
            }
            StepBehavior::CalculatorInput | StepBehavior::TimezonesInput => {
                capabilities.has_commit_query = true;
                capabilities.has_live_preview = true;
            }
            StepBehavior::SettingsHotkey { .. } | StepBehavior::SettingsScreenshotHotkey { .. } => {
                capabilities.has_load = true;
                capabilities.has_commit_query = true;
            }
            StepBehavior::SettingsChooseTheme => {
                capabilities.has_load = true;
                capabilities.has_on_highlight = true;
                capabilities.has_on_exit = true;
            }
            StepBehavior::SettingsTransparency { .. } | StepBehavior::SettingsScale { .. } => {
                capabilities.has_load_slider_value = true;
                capabilities.has_on_slider_change = true;
                capabilities.has_on_exit = true;
            }
            StepBehavior::VolumeSlider { .. } => {
                capabilities.has_load = true;
                capabilities.has_load_slider_value = true;
                capabilities.has_on_slider_change = true;
            }
            StepBehavior::VolumeMixer => {}
            StepBehavior::SettingsScriptsDirectoryForm { .. }
            | StepBehavior::SettingsSearchRootsForm { .. }
            | StepBehavior::DeepLink { .. } => {}
        }
        if matches!(self.behavior, StepBehavior::DeepLink { .. }) {
            capabilities.has_load = true;
        }
        capabilities
    }

    pub fn to_core_step(&self) -> CoreStep {
        let mut step = CoreStep::new(
            self.id.clone(),
            self.label.clone(),
            self.placeholder.clone(),
            self.kind.clone(),
        );
        step.icon = self.icon.clone();
        step.capabilities = self.capabilities();
        step
    }

    pub fn load(&self, host: &mut dyn ProviderHost) -> Result<Vec<PaletteItem>, String> {
        match &self.behavior {
            StepBehavior::ScriptFolder {
                folder_name,
                scripts,
            } => Ok(crate::scripts::load_script_folder(folder_name, scripts)),
            StepBehavior::ScriptConfirm { script } => {
                Ok(crate::scripts::load_script_confirm(script))
            }
            StepBehavior::QuicklinkRemove => crate::quicklinks::load_quicklink_remove(host),
            StepBehavior::NoteRemove => crate::notes::load_note_remove(host),
            StepBehavior::SystemConfirm { action } => Ok(crate::system::load_confirm(*action)),
            StepBehavior::SettingsRoot => crate::settings::load_settings_root(host),
            StepBehavior::SettingsChooseTheme => crate::settings::load_choose_theme(host),
            StepBehavior::SettingsSearchRoots => crate::settings::load_search_roots(host),
            StepBehavior::VolumeDevices => crate::volume::load_devices(host),
            StepBehavior::MonitorInputList => crate::monitor_input::load_items(host),
            StepBehavior::ClipboardHistory => crate::clipboard::load_history(host),
            StepBehavior::ProcessKill => crate::processes::load_kill_items(host),
            StepBehavior::VolumeMixer => Ok(Vec::new()),
            StepBehavior::VolumeSlider { .. } => Ok(Vec::new()),
            StepBehavior::SettingsHotkey { .. }
            | StepBehavior::SettingsScreenshotHotkey { .. }
            | StepBehavior::SettingsTransparency { .. }
            | StepBehavior::SettingsScale { .. }
            | StepBehavior::SettingsScriptsDirectoryForm { .. }
            | StepBehavior::SettingsSearchRootsForm { .. }
            | StepBehavior::QuicklinkInput { .. }
            | StepBehavior::QuicklinkAddName
            | StepBehavior::QuicklinkAddUrl { .. }
            | StepBehavior::NoteAddTitle
            | StepBehavior::NoteAddContent { .. }
            | StepBehavior::WebSearchInput
            | StepBehavior::CalculatorInput
            | StepBehavior::TimezonesInput
            | StepBehavior::OverrideAlias { .. }
            | StepBehavior::OverrideHotkey { .. } => Ok(Vec::new()),
            StepBehavior::DeepLink { command } => Ok(vec![command.to_palette_item()]),
        }
    }

    pub fn on_select(
        &self,
        item: &PaletteItem,
        host: &mut dyn ProviderHost,
    ) -> Result<ProviderStepResult, String> {
        match &self.behavior {
            StepBehavior::ScriptFolder { scripts, .. } => {
                crate::scripts::select_script_folder_item(item, scripts, host)
            }
            StepBehavior::ScriptConfirm { script } => {
                crate::scripts::select_script_confirm_item(item, script, host)
            }
            StepBehavior::QuicklinkRemove => crate::quicklinks::select_quicklink_remove(item, host),
            StepBehavior::NoteRemove => crate::notes::select_note_remove(item, host),
            StepBehavior::SystemConfirm { action } => {
                crate::system::select_confirm_item(item, *action, host)
            }
            StepBehavior::SettingsRoot => crate::settings::select_settings_root(item, host),
            StepBehavior::SettingsChooseTheme => crate::settings::select_choose_theme(item, host),
            StepBehavior::SettingsSearchRoots => crate::settings::select_search_roots(item, host),
            StepBehavior::VolumeDevices => crate::volume::select_device(item, host),
            StepBehavior::MonitorInputList => crate::monitor_input::select_input(item, host),
            StepBehavior::ClipboardHistory => crate::clipboard::select_history(item, host),
            StepBehavior::ProcessKill => crate::processes::select_kill(item, host),
            StepBehavior::VolumeMixer => Ok(ProviderStepResult::Stay),
            StepBehavior::VolumeSlider { .. } => Ok(ProviderStepResult::Pop),
            StepBehavior::QuicklinkInput { .. }
            | StepBehavior::QuicklinkAddName
            | StepBehavior::QuicklinkAddUrl { .. }
            | StepBehavior::NoteAddTitle
            | StepBehavior::NoteAddContent { .. }
            | StepBehavior::SettingsHotkey { .. }
            | StepBehavior::SettingsScreenshotHotkey { .. }
            | StepBehavior::WebSearchInput
            | StepBehavior::CalculatorInput
            | StepBehavior::TimezonesInput
            | StepBehavior::OverrideAlias { .. }
            | StepBehavior::OverrideHotkey { .. } => Ok(ProviderStepResult::Done),
            StepBehavior::SettingsTransparency { .. } | StepBehavior::SettingsScale { .. } => {
                Ok(ProviderStepResult::Pop)
            }
            StepBehavior::SettingsScriptsDirectoryForm { .. }
            | StepBehavior::SettingsSearchRootsForm { .. } => Ok(ProviderStepResult::Stay),
            StepBehavior::DeepLink { command } => {
                if item.id.as_str() != command.id {
                    return Ok(ProviderStepResult::Stay);
                }
                let Some(action) = &command.action else {
                    return Ok(ProviderStepResult::Stay);
                };
                execute_action(action, host)?;
                if command.no_close {
                    Ok(ProviderStepResult::Stay)
                } else {
                    Ok(ProviderStepResult::Done)
                }
            }
        }
    }

    pub fn on_commit_query(
        &self,
        query: &str,
        host: &mut dyn ProviderHost,
    ) -> Result<ProviderStepResult, String> {
        match &self.behavior {
            StepBehavior::QuicklinkInput { quicklink } => {
                crate::quicklinks::commit_quicklink_input(quicklink, query, host)
            }
            StepBehavior::QuicklinkAddName => crate::quicklinks::commit_quicklink_add_name(query),
            StepBehavior::QuicklinkAddUrl { name } => {
                crate::quicklinks::commit_quicklink_add_url(name, query, host)
            }
            StepBehavior::NoteAddTitle => crate::notes::commit_note_add_title(query),
            StepBehavior::NoteAddContent { title } => {
                crate::notes::commit_note_add_content(title, query, host)
            }
            StepBehavior::SettingsHotkey { which, .. } => {
                crate::settings::commit_hotkey_query(*which, query, host)
            }
            StepBehavior::SettingsScreenshotHotkey { .. } => {
                crate::settings::commit_screenshot_hotkey_query(query, host)
            }
            StepBehavior::WebSearchInput => crate::scripts::commit_web_search_query(query, host),
            StepBehavior::CalculatorInput => crate::tools::commit_calculator_query(query, host),
            StepBehavior::TimezonesInput => crate::tools::commit_timezones_query(query, host),
            StepBehavior::OverrideAlias { command_id } => {
                crate::actions::commit_alias_query(command_id, query, host)
            }
            StepBehavior::OverrideHotkey { command_id } => {
                crate::actions::commit_hotkey_query(command_id, query, host)
            }
            _ => Ok(ProviderStepResult::Stay),
        }
    }

    /// Live preview for tool input steps (Calculator / Time Zone Converter).
    pub fn live_preview(
        &self,
        query: &str,
        rates: Option<&commandeer_tools::CurrencyRates>,
    ) -> Option<LivePreview> {
        let context = commandeer_tools::ToolsContext::system();
        self.live_preview_with_context(query, rates, &context)
    }

    /// Deterministic live preview using an injected time/locale context.
    pub fn live_preview_with_context(
        &self,
        query: &str,
        rates: Option<&commandeer_tools::CurrencyRates>,
        context: &commandeer_tools::ToolsContext,
    ) -> Option<LivePreview> {
        crate::tools::live_preview_for_behavior(&self.behavior, query, rates, context)
    }

    pub fn on_submit(
        &self,
        values: &FormValues,
        host: &mut dyn ProviderHost,
    ) -> Result<ProviderStepResult, String> {
        match &self.behavior {
            StepBehavior::SettingsScriptsDirectoryForm { .. } => {
                crate::settings::submit_scripts_directory_form(values, host)
            }
            StepBehavior::SettingsSearchRootsForm { .. } => {
                crate::settings::submit_search_roots_form(values, host)
            }
            _ => Ok(ProviderStepResult::Stay),
        }
    }

    pub fn on_highlight(&self, item: &PaletteItem, host: &mut dyn ProviderHost) {
        if matches!(self.behavior, StepBehavior::SettingsChooseTheme) {
            crate::settings::highlight_theme(item, host);
        }
    }

    pub fn on_exit(&self, host: &mut dyn ProviderHost) {
        match self.behavior {
            StepBehavior::SettingsChooseTheme => crate::settings::exit_choose_theme(host),
            StepBehavior::SettingsTransparency { .. } | StepBehavior::SettingsScale { .. } => {
                crate::settings::flush_slider_writes(host);
            }
            _ => {}
        }
    }

    pub fn load_slider_value(&self, host: &mut dyn ProviderHost) -> Result<f64, String> {
        match &self.behavior {
            StepBehavior::SettingsTransparency { .. } => {
                crate::settings::load_transparency_slider(host)
            }
            StepBehavior::SettingsScale { .. } => crate::settings::load_scale_slider(host),
            StepBehavior::VolumeSlider { device } => crate::volume::load_slider_value(device, host),
            _ => Err(format!("step {} is not a slider", self.id)),
        }
    }

    pub fn on_slider_change(&self, value: f64, host: &mut dyn ProviderHost) -> Result<(), String> {
        match &self.behavior {
            StepBehavior::SettingsTransparency { .. } => {
                crate::settings::change_transparency_slider(value, host)
            }
            StepBehavior::SettingsScale { .. } => crate::settings::change_scale_slider(value, host),
            StepBehavior::VolumeSlider { device } => {
                crate::volume::change_slider_value(device, value, host)
            }
            _ => Err(format!("step {} is not a slider", self.id)),
        }
    }
}

fn step_kind_and_icon(behavior: &StepBehavior, icon: Option<String>) -> (StepKind, Option<String>) {
    match behavior {
        StepBehavior::ScriptFolder { .. }
        | StepBehavior::ScriptConfirm { .. }
        | StepBehavior::QuicklinkRemove
        | StepBehavior::NoteRemove
        | StepBehavior::SystemConfirm { .. }
        | StepBehavior::SettingsRoot
        | StepBehavior::SettingsChooseTheme
        | StepBehavior::SettingsSearchRoots
        | StepBehavior::VolumeDevices
        | StepBehavior::MonitorInputList
        | StepBehavior::ClipboardHistory
        | StepBehavior::ProcessKill
        | StepBehavior::DeepLink { .. } => (StepKind::List, icon),
        StepBehavior::VolumeMixer => (StepKind::VolumeMixer, icon),
        StepBehavior::QuicklinkInput { .. }
        | StepBehavior::QuicklinkAddName
        | StepBehavior::QuicklinkAddUrl { .. }
        | StepBehavior::NoteAddTitle
        | StepBehavior::NoteAddContent { .. }
        | StepBehavior::SettingsHotkey { .. }
        | StepBehavior::SettingsScreenshotHotkey { .. }
        | StepBehavior::WebSearchInput
        | StepBehavior::CalculatorInput
        | StepBehavior::TimezonesInput
        | StepBehavior::OverrideAlias { .. }
        | StepBehavior::OverrideHotkey { .. } => (StepKind::Input, icon),
        StepBehavior::SettingsTransparency { .. }
        | StepBehavior::SettingsScale { .. }
        | StepBehavior::VolumeSlider { .. } => (
            StepKind::Slider(SliderSpec {
                min: Some(0.0),
                max: Some(100.0),
                step: Some(1.0),
                icon: icon.clone(),
            }),
            icon,
        ),
        StepBehavior::SettingsScriptsDirectoryForm {
            default_scripts_dir,
        } => (
            StepKind::Form {
                fields: vec![FormField {
                    id: "scripts_dir".to_string(),
                    label: "Absolute directory path".to_string(),
                    field_type: commandeer_core::palette::FormFieldType::Text,
                    placeholder: Some("C:\\Users\\you\\commandeer\\scripts".to_string()),
                    description: Some(
                        "Use a full path rather than ~. Script commands reload immediately after saving."
                            .to_string(),
                    ),
                    default_value: Some(FormValue::Text(default_scripts_dir.clone())),
                    options: Vec::new(),
                }],
                submit_label: Some("Save Directory".to_string()),
                can_submit: true,
            },
            icon,
        ),
        StepBehavior::SettingsSearchRootsForm {
            default_search_paths,
        } => (
            StepKind::Form {
                fields: vec![FormField {
                    id: "search_paths".to_string(),
                    label: "Absolute directory paths".to_string(),
                    field_type: commandeer_core::palette::FormFieldType::Textarea,
                    placeholder: Some("C:\\Users\\you\\Desktop\nD:\\Projects".to_string()),
                    description: Some(
                        "Blank lines and duplicates are ignored. Restart Commandeer after saving so the background index can watch the new roots. Ctrl/Cmd+Enter saves."
                            .to_string(),
                    ),
                    default_value: Some(FormValue::Text(default_search_paths.clone())),
                    options: Vec::new(),
                }],
                submit_label: Some("Save Search Roots".to_string()),
                can_submit: true,
            },
            icon,
        ),
    }
}

/// Typed `StepResult` carrying provider steps for push/replace.
#[derive(Debug, Clone, PartialEq)]
pub enum ProviderStepResult {
    Done,
    Push(ProviderStep),
    Replace(ProviderStep),
    Pop,
    Stay,
}

impl ProviderStepResult {
    pub fn to_core_step_result(&self) -> CoreStepResult {
        match self {
            Self::Done => CoreStepResult::Done,
            Self::Push(step) => CoreStepResult::Push(step.to_core_step()),
            Self::Replace(step) => CoreStepResult::Replace(step.to_core_step()),
            Self::Pop => CoreStepResult::Pop,
            Self::Stay => CoreStepResult::Stay,
        }
    }

    pub fn is_stay(&self) -> bool {
        matches!(self, Self::Stay)
    }

    pub fn is_replace(&self) -> bool {
        matches!(self, Self::Replace(_))
    }
}

/// Feature switches owned by native preference state (defaults mirror
/// `src/App.tsx` initializers and `commandeer-preferences`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeatureFlags {
    pub game_mode: bool,
    pub claude_usage: bool,
    pub codex_usage: bool,
    pub antigravity_usage: bool,
    pub web_search: bool,
    pub system_stats: bool,
}

impl Default for FeatureFlags {
    fn default() -> Self {
        Self {
            game_mode: false,
            claude_usage: false,
            codex_usage: false,
            antigravity_usage: false,
            web_search: true,
            system_stats: true,
        }
    }
}

impl FeatureFlags {
    pub fn get(&self, feature: FeatureToggle) -> bool {
        match feature {
            FeatureToggle::GameMode => self.game_mode,
            FeatureToggle::ClaudeUsage => self.claude_usage,
            FeatureToggle::CodexUsage => self.codex_usage,
            FeatureToggle::AntigravityUsage => self.antigravity_usage,
            FeatureToggle::SystemStats => self.system_stats,
            FeatureToggle::WebSearch => self.web_search,
        }
    }

    pub fn set(&mut self, feature: FeatureToggle, enabled: bool) {
        match feature {
            FeatureToggle::GameMode => self.game_mode = enabled,
            FeatureToggle::ClaudeUsage => self.claude_usage = enabled,
            FeatureToggle::CodexUsage => self.codex_usage = enabled,
            FeatureToggle::AntigravityUsage => self.antigravity_usage = enabled,
            FeatureToggle::SystemStats => self.system_stats = enabled,
            FeatureToggle::WebSearch => self.web_search = enabled,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FeatureToggle {
    GameMode,
    ClaudeUsage,
    CodexUsage,
    AntigravityUsage,
    SystemStats,
    WebSearch,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_core_step_preserves_provider_step_icon() {
        let step = ProviderStep::volume_mixer();
        let core = step.to_core_step();
        assert_eq!(core.icon.as_deref(), Some("volume"));
    }
}
