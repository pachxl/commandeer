//! Pure palette navigation and reducer pilot for Commandeer.
//!
//! Reference baseline: `src/types.ts`,
//! `src/lib/palette{Reducer,Navigation,Modes,Items}.ts` and
//! `src/components/Palette.tsx` at commit
//! `91a4244d12e8d848e37d8a95c43da8074b35bc8a`.
//!
//! Scope:
//! - Windows-only interaction contract. Onix, Linux and macOS branches are
//!   deliberately omitted.
//! - Pure Rust: no ranking, fuzzy matching, GPUI, Tauri, filesystem, clock or OS
//!   calls. Ranking is an injected boundary ([`MatchedItems::RankRoot`] /
//!   [`MatchedItems::FilterStep`]); [`PaletteState`] emits typed [`Effect`]s and
//!   request identities for the host to execute and report back.
//! - Step transitions preserve `done` / `push` / `replace` / `pop` / `stay`,
//!   including same-id replacement selection preservation.
//!
//! Async safety:
//! - Every async load (step, folder, global find, provider search, slider seed)
//!   is tracked by a monotonic [`RequestId`] bound to the palette session and,
//!   for step-bound work, the [`StepInstanceId`]. Late results, late errors,
//!   cancellations and duplicate completions are dropped structurally, so an
//!   old request can never overwrite current items, error state or loading.
//! - Step selection/input-commit/command actions/external launches use a single
//!   in-flight operation identity and `ActivationSnapshot` so double Enter and
//!   post-dismissal completions cannot dispatch stale actions.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use crate::ranking::{MatchClass, js_trim, js_trim_start};

// ── Constants ───────────────────────────────────────────────────────────────

/// Maximum number of matched rows rendered/addressable at once.
pub const MAX_VISIBLE_ITEMS: usize = 50;
/// Coalescing delay before the expensive `@find` Everything/walk fallback.
/// Indexed `@find` queries start immediately (synthetic in-memory FTS p95
/// ~0.8 ms); only the fallback waits, because that path can walk directories
/// or block up to the 600 ms Everything IPC timeout.
pub const FIND_DEBOUNCE_MS: u64 = 50;
/// Root provider search runs immediately from warmed in-memory snapshots, with
/// no debounce. Kept at zero for protocol compatibility.
pub const PROVIDER_DEBOUNCE_MS: u64 = 0;
/// Fixed root footer command id for Settings.
pub const SETTINGS_COMMAND_ID: &str = "builtin:settings";
/// Fixed Windows volume mixer command id.
pub const VOLUME_MIXER_COMMAND_ID: &str = "volume:mixer";

/// Compatibility-only legacy `@` mode tokens. Only an exact token followed by
/// an ASCII space enters the matching mode; every other `@` query is ordinary
/// literal search. Kept in one parser so it can be removed independently.
const LEGACY_AT_TOKENS: [&str; 5] = ["@find", "@search", "@web", "@calc", "@time"];

/// Stable id for the root fallback row that opens full file search.
pub const FALLBACK_FILES_ID: &str = "fallback:files";
/// Stable id for the root row that shows every plausible inline file match.
pub const FALLBACK_SHOW_ALL_FILES_ID: &str = "fallback:show-all-files";
/// Stable id for the contextual Explorer-folder scope row.
pub const FALLBACK_SEARCH_FOLDER_ID: &str = "fallback:search-folder";

// ── Stable IDs ──────────────────────────────────────────────────────────────

macro_rules! string_id {
    ($name:ident) => {
        #[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(String);

        impl $name {
            pub fn new(id: impl Into<String>) -> Self {
                Self(id.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_owned())
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }

        impl From<&String> for $name {
            fn from(value: &String) -> Self {
                Self(value.clone())
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl std::borrow::Borrow<str> for $name {
            fn borrow(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

string_id!(CommandId);
string_id!(StepId);
string_id!(ItemId);

macro_rules! numeric_id {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(u64);

        impl $name {
            pub fn new(value: u64) -> Self {
                Self(value)
            }

            pub fn get(self) -> u64 {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

numeric_id!(SessionId);
numeric_id!(StepInstanceId);
numeric_id!(RequestId);
numeric_id!(ConfirmationRequestId);

// ── Command / item protocol ────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CommandSource {
    Builtin,
    Script,
    App,
    Window,
    File,
    Calculator,
    System,
    Quicklink,
    Clipboard,
    Bookmark,
    Note,
}

impl CommandSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Script => "script",
            Self::App => "app",
            Self::Window => "window",
            Self::File => "file",
            Self::Calculator => "calculator",
            Self::System => "system",
            Self::Quicklink => "quicklink",
            Self::Clipboard => "clipboard",
            Self::Bookmark => "bookmark",
            Self::Note => "note",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct PaletteAccessory {
    pub text: Option<String>,
    pub icon: Option<String>,
    pub color: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct PaletteMetadata {
    pub label: String,
    pub value: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FallbackKind {
    Web,
    Files,
    GitHub,
}

/// Typed replacement for the baseline's opaque `data` payloads.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum ItemPayload {
    #[default]
    None,
    Text(String),
    AtPrefix(String),
    WebQuery(String),
    Fallback {
        kind: FallbackKind,
        query: String,
    },
    App {
        name: String,
        path: String,
    },
    Clipboard {
        id: String,
        text: String,
        copied_at: String,
    },
    Bookmark {
        name: String,
        url: String,
        browser: String,
    },
    Quicklink {
        id: String,
        name: String,
        url: String,
        icon: Option<String>,
    },
    Note {
        id: String,
        title: String,
        content: String,
    },
    Process {
        name: String,
        pids: Vec<u32>,
        memory: u64,
        exe_path: Option<String>,
    },
    MonitorInput {
        monitor_id: String,
        value: u8,
    },
    AudioDevice {
        id: String,
        name: String,
        is_default: bool,
    },
}

/// Per-command user override relevant to palette item visibility/selection.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct CommandOverride {
    pub alias: Option<String>,
    pub pinned: Option<bool>,
    pub hotkey: Option<String>,
    pub show_at_root: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Command {
    pub id: CommandId,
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
    pub data: Option<ItemPayload>,
    pub color: Option<String>,
    pub accessories: Vec<PaletteAccessory>,
    pub metadata: Vec<PaletteMetadata>,
    pub live_output_key: Option<String>,
    pub running: bool,
    pub detail_markdown: Option<String>,
    /// Baseline `Command.noClose`.
    pub no_close: bool,
    /// Baseline `Command.action` exists (executed directly).
    pub has_action: bool,
    /// Baseline `Command.createRootStep` exists (opens a step).
    pub has_root_step: bool,
}

impl Command {
    pub fn new(
        id: impl Into<CommandId>,
        label: impl Into<String>,
        icon: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: icon.into(),
            ..Self::default()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct PaletteItem {
    pub id: ItemId,
    pub label: String,
    pub sublabel: Option<String>,
    pub icon: String,
    pub icon_path: Option<String>,
    pub search_text: Option<String>,
    pub is_folder: bool,
    pub data: ItemPayload,
    pub action_label: Option<String>,
    pub source: Option<CommandSource>,
    pub keywords: Vec<String>,
    pub color: Option<String>,
    pub icon_color: Option<String>,
    pub font_family: Option<String>,
    pub accessories: Vec<PaletteAccessory>,
    pub metadata: Vec<PaletteMetadata>,
    pub live_output_key: Option<String>,
    pub running: bool,
    pub detail_markdown: Option<String>,
}

impl PaletteItem {
    pub fn new(id: impl Into<ItemId>, label: impl Into<String>, icon: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: icon.into(),
            ..Self::default()
        }
    }
}

// ── Step protocol ───────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormFieldOption {
    pub label: String,
    pub value: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FormFieldType {
    #[default]
    Text,
    Textarea,
    Dropdown,
    Checkbox,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum FormValue {
    #[default]
    Null,
    Text(String),
    Bool(bool),
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct FormField {
    pub id: String,
    pub label: String,
    pub field_type: FormFieldType,
    pub placeholder: Option<String>,
    pub description: Option<String>,
    pub default_value: Option<FormValue>,
    pub options: Vec<FormFieldOption>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct SliderSpec {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    pub icon: Option<String>,
}

impl SliderSpec {
    pub fn min_or_default(&self) -> f64 {
        self.min.unwrap_or(0.0)
    }

    pub fn max_or_default(&self) -> f64 {
        self.max.unwrap_or(100.0)
    }

    pub fn step_or_default(&self) -> f64 {
        self.step.unwrap_or(1.0)
    }
}

/// The distinct palette surfaces. Onix compact presentation is intentionally
/// absent from the Windows-only migration.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum StepKind {
    #[default]
    List,
    Grid {
        columns: Option<u32>,
    },
    Slider(SliderSpec),
    Input,
    Form {
        fields: Vec<FormField>,
        submit_label: Option<String>,
        can_submit: bool,
    },
    VolumeMixer,
}

impl StepKind {
    pub fn is_input_step(&self) -> bool {
        matches!(self, Self::Input)
    }

    pub fn is_slider_step(&self) -> bool {
        matches!(self, Self::Slider(_))
    }

    pub fn is_form_step(&self) -> bool {
        matches!(self, Self::Form { .. })
    }

    pub fn is_volume_mixer_step(&self) -> bool {
        matches!(self, Self::VolumeMixer)
    }

    pub fn is_grid_step(&self) -> bool {
        matches!(self, Self::Grid { .. })
    }

    /// Baseline `computeMatchedItems` returns no rows for these surfaces.
    pub fn suppresses_list_results(&self) -> bool {
        self.is_input_step()
            || self.is_slider_step()
            || self.is_form_step()
            || self.is_volume_mixer_step()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct StepCapabilities {
    /// Baseline `Step.load` exists.
    pub has_load: bool,
    /// Baseline `Step.onCommitQuery` exists (input steps).
    pub has_commit_query: bool,
    /// Baseline `Step.onExit` exists.
    pub has_on_exit: bool,
    /// Baseline `Step.livePreview` exists.
    pub has_live_preview: bool,
    /// Baseline `Step.onHighlight` exists.
    pub has_on_highlight: bool,
    /// Baseline `Step.loadSliderValue` exists.
    pub has_load_slider_value: bool,
    /// Baseline `Step.onSliderChange` exists.
    pub has_on_slider_change: bool,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Step {
    pub id: StepId,
    pub label: String,
    pub placeholder: String,
    pub icon: Option<String>,
    pub kind: StepKind,
    pub capabilities: StepCapabilities,
}

impl Step {
    pub fn new(
        id: impl Into<StepId>,
        label: impl Into<String>,
        placeholder: impl Into<String>,
        kind: StepKind,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            placeholder: placeholder.into(),
            icon: None,
            kind,
            capabilities: StepCapabilities::default(),
        }
    }

    pub fn is_input_step(&self) -> bool {
        self.kind.is_input_step()
    }

    pub fn is_slider_step(&self) -> bool {
        self.kind.is_slider_step()
    }

    pub fn is_form_step(&self) -> bool {
        self.kind.is_form_step()
    }

    pub fn is_volume_mixer_step(&self) -> bool {
        self.kind.is_volume_mixer_step()
    }

    pub fn is_grid_step(&self) -> bool {
        self.kind.is_grid_step()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum StepResult {
    Done,
    Push(Step),
    Replace(Step),
    Pop,
    Stay,
}

impl StepResult {
    pub fn replaced_step(&self) -> Option<&Step> {
        match self {
            Self::Replace(step) => Some(step),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct LivePreview {
    pub label: String,
    pub sublabel: Option<String>,
    pub copy: String,
}

// ── Action panel protocol ───────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ActionItem {
    pub id: String,
    pub label: String,
    pub shortcut: Option<String>,
    pub icon: Option<String>,
    pub has_handler: bool,
    pub submenu: Vec<ActionItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ActionPanelState {
    pub open: bool,
    pub selected_index: usize,
    pub root_items: Vec<ActionItem>,
    /// Parents whose submenu is currently open; the last entry is active.
    pub menu_stack: Vec<ActionItem>,
    /// The row the panel was opened for, captured as painted when Ctrl+K ran.
    /// Panel activations always target this snapshot rather than whichever row
    /// is selected after an async refresh. If the row disappears from the
    /// current list, the engine still runs the painted target/command, matching
    /// the Enter rule ("what you see is what you run").
    pub target_item: Option<Arc<PaletteItem>>,
}

impl ActionPanelState {
    pub fn current_menu(&self) -> &[ActionItem] {
        self.menu_stack
            .last()
            .map(|parent| parent.submenu.as_slice())
            .unwrap_or(self.root_items.as_slice())
    }

    pub fn title(&self) -> Option<&str> {
        self.menu_stack.last().map(|parent| parent.label.as_str())
    }

    pub fn effective_index(&self) -> usize {
        clamp_selection_index(self.selected_index as i64, self.current_menu().len())
    }
}

// ── Confirmation protocol ───────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ConfirmOptions {
    /// Stable key for "Don't ask again"; empty/absent means non-rememberable.
    pub key: Option<String>,
    pub message: String,
    pub detail: Option<String>,
    pub confirm_label: Option<String>,
    pub cancel_label: Option<String>,
    pub danger: bool,
}

impl ConfirmOptions {
    pub fn has_key(&self) -> bool {
        self.key.as_deref().is_some_and(|key| !key.is_empty())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ConfirmFocus {
    #[default]
    Confirm,
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingConfirmation {
    pub request_id: ConfirmationRequestId,
    pub operation: Option<RequestId>,
    pub options: ConfirmOptions,
    pub remember: bool,
    pub focus: ConfirmFocus,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ConfirmationState {
    pub pending: Option<PendingConfirmation>,
    pub suppressed_keys: BTreeSet<String>,
    pub next_request_id: u64,
}

impl ConfirmationState {
    fn alloc_request_id(&mut self) -> ConfirmationRequestId {
        self.next_request_id += 1;
        ConfirmationRequestId::new(self.next_request_id)
    }
}

// ── Item payload helpers ────────────────────────────────────────────────────

fn search_text_for_impl(cmd: &Command, prefix: Option<&str>) -> Option<String> {
    let prefix = prefix.filter(|value| !value.is_empty());
    if prefix.is_none() && cmd.keywords.is_empty() && cmd.aliases.is_empty() {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    if let Some(prefix) = prefix {
        parts.push(prefix);
    }
    if !cmd.label.is_empty() {
        parts.push(cmd.label.as_str());
    }
    if let Some(description) = cmd.description.as_deref().filter(|value| !value.is_empty()) {
        parts.push(description);
    }
    for keyword in &cmd.keywords {
        if !keyword.is_empty() {
            parts.push(keyword.as_str());
        }
    }
    for alias in &cmd.aliases {
        if !alias.is_empty() {
            parts.push(alias.as_str());
        }
    }
    Some(parts.join(" "))
}

/// Whether the Ctrl+K "Show in Root" toggle changes anything for a command.
pub fn can_toggle_show_at_root(cmd: &Command) -> bool {
    !cmd.is_folder
        && (cmd
            .folder_name
            .as_deref()
            .is_some_and(|name| !name.is_empty())
            || cmd.search_only)
}

/// Whether a loose command appears in the root browse list.
pub fn is_shown_at_root(cmd: &Command, ov: Option<&CommandOverride>) -> bool {
    if cmd.is_folder {
        return false;
    }
    if can_toggle_show_at_root(cmd) {
        ov.and_then(|value| value.show_at_root).unwrap_or(false)
    } else {
        true
    }
}

/// Extra search terms folded into fuzzy-match text.
pub fn search_text_for(cmd: &Command, prefix: Option<&str>) -> Option<String> {
    search_text_for_impl(cmd, prefix)
}

pub fn command_to_item(cmd: &Command) -> PaletteItem {
    PaletteItem {
        id: ItemId::new(cmd.id.as_str()),
        label: cmd.label.clone(),
        sublabel: if cmd.is_folder {
            None
        } else {
            cmd.description.clone()
        },
        icon: cmd.icon.clone(),
        icon_path: cmd.icon_path.clone(),
        search_text: search_text_for(cmd, None),
        is_folder: cmd.is_folder,
        data: cmd
            .data
            .clone()
            .unwrap_or_else(|| ItemPayload::Text(cmd.id.as_str().to_owned())),
        action_label: cmd.action_label.clone(),
        source: cmd.source,
        keywords: cmd.keywords.clone(),
        color: cmd.color.clone(),
        accessories: cmd.accessories.clone(),
        metadata: cmd.metadata.clone(),
        live_output_key: cmd.live_output_key.clone(),
        running: cmd.running,
        detail_markdown: cmd.detail_markdown.clone(),
        ..PaletteItem::default()
    }
}

pub fn commands_to_items(commands: &[Command]) -> Vec<PaletteItem> {
    commands.iter().map(command_to_item).collect()
}

pub fn commands_to_flat_items(commands: &[Command]) -> Vec<PaletteItem> {
    commands
        .iter()
        .map(|cmd| {
            let mut item = command_to_item(cmd);
            item.sublabel = cmd.folder_name.clone();
            item.search_text = search_text_for(cmd, cmd.folder_name.as_deref());
            item
        })
        .collect()
}

fn fallback_item(
    id: &str,
    label: String,
    icon: &str,
    kind: FallbackKind,
    query: &str,
    action: &str,
) -> PaletteItem {
    PaletteItem {
        id: ItemId::from(id),
        label,
        icon: icon.into(),
        source: Some(CommandSource::Builtin),
        data: ItemPayload::Fallback {
            kind,
            query: query.to_owned(),
        },
        action_label: Some(action.into()),
        ..PaletteItem::default()
    }
}

/// "Search files for “…”" fallback row. Enter opens the dedicated file view
/// carrying the query without typing a prefix.
pub fn fallback_files_item(query: &str) -> PaletteItem {
    let q = js_trim(query);
    fallback_item(
        FALLBACK_FILES_ID,
        format!("Search files for “{q}”"),
        "folder",
        FallbackKind::Files,
        q,
        "Search",
    )
}

/// "Show all files for “…”" row appended after capped inline file rows.
pub fn show_all_files_item(query: &str) -> PaletteItem {
    let q = js_trim(query);
    fallback_item(
        FALLBACK_SHOW_ALL_FILES_ID,
        format!("Show all files for “{q}”"),
        "folder",
        FallbackKind::Files,
        q,
        "Show all",
    )
}

/// Contextual "Search this folder for “…”" row when the palette opened over
/// File Explorer.
pub fn search_folder_item(query: &str) -> PaletteItem {
    let q = js_trim(query);
    fallback_item(
        FALLBACK_SEARCH_FOLDER_ID,
        format!("Search this folder for “{q}”"),
        "folder",
        FallbackKind::Files,
        q,
        "Search",
    )
}

/// Whether the query names a URL rather than a local path/file. Explicit
/// http/https schemes and bare hosts with common web TLDs are web intent.
fn looks_like_url(query: &str) -> bool {
    let q = js_trim(query);
    let lower = q.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return q.len() > if lower.starts_with("https://") { 8 } else { 7 };
    }
    let Some(token) = q.split_whitespace().last() else {
        return false;
    };
    let token_lower = token.to_ascii_lowercase();
    if token_lower.starts_with("http://") || token_lower.starts_with("https://") {
        return token_lower.len()
            > if token_lower.starts_with("https://") {
                8
            } else {
                7
            };
    }
    if token.is_empty() || token.contains(['/', '\\', '@', ':']) {
        return false;
    }
    let Some((host, tld)) = token.rsplit_once('.') else {
        return false;
    };
    if host.is_empty()
        || !matches!(
            tld.to_ascii_lowercase().as_str(),
            "com" | "org" | "net" | "io" | "dev" | "app" | "co" | "uk"
        )
    {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}

/// Whether the trimmed query looks like a path or names a file extension.
/// URLs and email addresses are treated as literal text, not files.
pub fn query_has_file_intent(query: &str) -> bool {
    let q = js_trim(query);
    if q.is_empty() {
        return false;
    }
    if looks_like_url(q) {
        return false;
    }
    if q.contains('/') || q.contains('\\') {
        return true;
    }
    let Some(token) = q.split_whitespace().last() else {
        return false;
    };
    if token.contains('@') {
        return false;
    }
    let Some((stem, extension)) = token.rsplit_once('.') else {
        return false;
    };
    (!stem.is_empty() || token.starts_with('.'))
        && (1..=8).contains(&extension.len())
        && extension.chars().all(|c| c.is_ascii_alphanumeric())
        && extension.chars().any(|c| c.is_ascii_alphabetic())
}

/// Inline file lookup runs for queries with three useful characters or clear
/// file intent (path separator / extension).
pub fn inline_file_eligible(query: &str) -> bool {
    if query_has_file_intent(query) {
        return true;
    }
    js_trim(query)
        .chars()
        .filter(|c| c.is_alphanumeric())
        .count()
        >= 3
}

/// Actionable fallback rows shown when a root query matches nothing. Browser
/// search leads for settled non-file queries.
pub fn build_fallback_items(query: &str) -> Vec<PaletteItem> {
    build_root_fallback_items(query, false, false)
}

/// Root fallback rows with safe ordering: while an inline file lookup is
/// pending or the query has file intent, "Search files" is row 0 and browser
/// search never leads. `explorer_folder` adds the contextual folder scope row.
pub fn build_root_fallback_items(
    query: &str,
    files_first: bool,
    explorer_folder: bool,
) -> Vec<PaletteItem> {
    let q = js_trim(query);
    if q.is_empty() {
        return Vec::new();
    }
    let files_first = files_first || query_has_file_intent(q);
    let web = fallback_item(
        "fallback:web",
        format!("Search the web for “{q}”"),
        "search",
        FallbackKind::Web,
        q,
        "Open",
    );
    let files = fallback_files_item(q);
    let github = fallback_item(
        "fallback:github",
        format!("Search GitHub for “{q}”"),
        "search",
        FallbackKind::GitHub,
        q,
        "Open",
    );
    let mut items = Vec::with_capacity(4);
    if files_first {
        items.push(files);
        if explorer_folder {
            items.push(search_folder_item(q));
        }
        items.push(web);
        items.push(github);
    } else {
        items.push(web);
        items.push(files);
        if explorer_folder {
            items.push(search_folder_item(q));
        }
        items.push(github);
    }
    items
}

// ── Query prefix modes ──────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct AtModeState {
    pub at_raw: Option<String>,
    pub at_token: Option<String>,
    pub at_rest: String,
    pub at_complete: bool,
    pub folder_mode: bool,
    pub folder_query: String,
    pub find_mode: bool,
    pub find_query: String,
    pub web_mode: bool,
    pub web_query: String,
    pub calc_mode: bool,
    pub calc_query: String,
    pub time_mode: bool,
    pub time_query: String,
}

/// Compatibility parser for the retired `@` prefixes. Only an exact legacy
/// token (`@find`, `@search`, `@web`, `@calc`, `@time`, case-insensitive)
/// followed by a space enters its mode; everything else stays ordinary
/// literal search. This is the single parser to delete when compatibility is
/// retired.
pub fn parse_at_query(query: &str, has_step: bool) -> AtModeState {
    let legacy = if has_step {
        None
    } else {
        query.find(' ').and_then(|space| {
            let token = query[..space].to_ascii_lowercase();
            LEGACY_AT_TOKENS
                .contains(&token.as_str())
                .then(|| (query.to_owned(), token, query[space + 1..].to_owned()))
        })
    };
    let (at_raw, at_token, at_rest) = match legacy {
        Some((raw, token, rest)) => (Some(raw), Some(token), rest),
        None => (None, None, String::new()),
    };
    let at_complete = at_raw.is_some();
    let folder_mode = at_complete && at_token.as_deref() == Some("@search");
    let find_mode = at_complete && at_token.as_deref() == Some("@find");
    let web_mode = at_complete && at_token.as_deref() == Some("@web");
    let calc_mode = at_complete && at_token.as_deref() == Some("@calc");
    let time_mode = at_complete && at_token.as_deref() == Some("@time");

    AtModeState {
        at_raw,
        at_token,
        at_rest: at_rest.clone(),
        at_complete,
        folder_mode,
        folder_query: if folder_mode {
            js_trim_start(&at_rest).to_owned()
        } else {
            String::new()
        },
        find_mode,
        find_query: if find_mode {
            js_trim_start(&at_rest).to_owned()
        } else {
            String::new()
        },
        web_mode,
        web_query: if web_mode {
            js_trim(&at_rest).to_owned()
        } else {
            String::new()
        },
        calc_mode,
        calc_query: if calc_mode {
            js_trim(&at_rest).to_owned()
        } else {
            String::new()
        },
        time_mode,
        time_query: if time_mode {
            js_trim(&at_rest).to_owned()
        } else {
            String::new()
        },
    }
}

/// Result of mode/result-list resolution. Ranking and fuzzy matching stay
/// outside this module and implement the two delegated variants.
#[derive(Clone, Debug, PartialEq)]
pub enum MatchedItems {
    Empty,
    Items(Vec<PaletteItem>),
    /// Matching belongs to ranking (`fuzzyFilter` over step/folder items).
    FilterStep {
        query: String,
    },
    /// Root ranking belongs to ranking (`buildQueryResults` / overrides); if
    /// the ranked result is empty, call [`root_results_or_fallback`].
    RankRoot {
        query: String,
        candidates: Vec<PaletteItem>,
    },
}

/// Merge root items and provider command rows, keeping the first occurrence of
/// each stable id (root wins dynamic collisions).
pub fn merge_root_candidates(
    raw_items: &[PaletteItem],
    provider_commands: &[Command],
) -> Vec<PaletteItem> {
    let mut seen = BTreeSet::new();
    let mut merged = Vec::with_capacity(raw_items.len() + provider_commands.len());
    for item in raw_items {
        if seen.insert(item.id.clone()) {
            merged.push(item.clone());
        }
    }
    for command in provider_commands {
        let item = command_to_item(command);
        if seen.insert(item.id.clone()) {
            merged.push(item);
        }
    }
    merged
}

/// Baseline `results.length === 0 ? buildFallbackItems(query) : results`.
pub fn root_results_or_fallback(query: &str, ranked: Vec<PaletteItem>) -> Vec<PaletteItem> {
    if ranked.is_empty() {
        build_fallback_items(query)
    } else {
        ranked
    }
}

/// Pure mode-shaping equivalent of `computeMatchedItems`, with ranking left to
/// the ranking owner via [`MatchedItems`].
pub fn resolve_matched_items(
    at: &AtModeState,
    current_step: Option<&Step>,
    raw_items: &[PaletteItem],
    query: &str,
    provider_commands: &[Command],
) -> MatchedItems {
    if current_step.is_some_and(|step| step.kind.suppresses_list_results()) {
        return MatchedItems::Empty;
    }
    if at.web_mode {
        if at.web_query.is_empty() {
            return MatchedItems::Empty;
        }
        return MatchedItems::Items(vec![PaletteItem {
            id: ItemId::new(format!("web:{}", at.web_query)),
            label: format!("Search the web for \"{}\"", at.web_query),
            sublabel: Some("Opens your browser".into()),
            icon: "search".into(),
            data: ItemPayload::WebQuery(at.web_query.clone()),
            action_label: Some("Search".into()),
            ..PaletteItem::default()
        }]);
    }
    if at.calc_mode || at.time_mode {
        return MatchedItems::Empty;
    }
    if at.find_mode {
        return MatchedItems::Items(raw_items.to_vec());
    }
    if current_step.is_some() || at.folder_mode {
        let query = if at.folder_mode {
            at.folder_query.clone()
        } else {
            query.to_owned()
        };
        return MatchedItems::FilterStep { query };
    }
    if !query.is_empty() {
        return MatchedItems::RankRoot {
            query: query.to_owned(),
            candidates: merge_root_candidates(raw_items, provider_commands),
        };
    }
    MatchedItems::Items(raw_items.to_vec())
}

// ── Selection helpers ───────────────────────────────────────────────────────

/// Clamp a raw selection index into `0..item_count` (or 0 for an empty list).
pub fn clamp_selection_index(index: i64, item_count: usize) -> usize {
    let max = item_count.saturating_sub(1) as i64;
    index.max(0).min(max) as usize
}

/// Baseline `matchedItems.slice(0, 50)`.
pub fn visible_slice(matched_items: &[PaletteItem]) -> &[PaletteItem] {
    &matched_items[..matched_items.len().min(MAX_VISIBLE_ITEMS)]
}

/// Baseline selection snapshot stored for step back-navigation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectionSnapshot {
    pub query: String,
    pub selected_index: usize,
}

/// Typed cache lanes; step cache keys preserve stable [`StepId`] bytes.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CacheKey {
    Root,
    RootFlat,
    Folder,
    Global,
    Step(StepId),
}

// ── Requests, effects, operations ──────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RequestLane {
    StepLoad,
    FolderLoad,
    GlobalFind,
    InlineFiles,
    ProviderSearch,
    SliderLoad,
    StepOperation,
    CommandAction,
    ExternalAction,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveRequest {
    pub id: RequestId,
    pub session: SessionId,
    pub step_id: Option<StepId>,
    pub step_instance: Option<StepInstanceId>,
    pub query: Option<String>,
    /// Monotonic root-query revision for inline file work (independent of
    /// `view_generation`).
    pub query_revision: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct RequestBook {
    pub next_id: u64,
    pub step_load: Option<ActiveRequest>,
    pub folder_load: Option<ActiveRequest>,
    pub global_find: Option<ActiveRequest>,
    pub inline_files: Option<ActiveRequest>,
    pub provider_search: Option<ActiveRequest>,
    pub slider_load: Option<ActiveRequest>,
}

/// Root scope entered without a visible prefix (Show all files / Search this
/// folder). The input keeps carrying the query; Escape restores the saved root
/// query, selected row and inline results.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RootScopeKind {
    Files,
    Folder,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RootScopeState {
    pub kind: RootScopeKind,
    pub return_query: String,
    pub return_selected_index: usize,
    pub return_selected_id: Option<ItemId>,
    pub return_query_revision: u64,
    pub return_inline_files: Option<InlineFileResults>,
}

/// Completed inline indexed file results for a query revision.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct InlineFileResults {
    pub query: String,
    /// Up to three strong file rows.
    pub items: Vec<PaletteItem>,
    /// More plausible matches exist beyond the inline cap.
    pub has_more: bool,
    /// Winning match class among the returned file rows, computed on the
    /// worker lane so the UI view model does not reclassify files.
    pub best_class: Option<MatchClass>,
}

/// Coherent snapshot of the highlighted row at activation time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivationSnapshot {
    pub session: SessionId,
    pub step_instance: Option<StepInstanceId>,
    pub query: String,
    pub selected_index: usize,
    pub item_id: Option<ItemId>,
    pub view_generation: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// Root dismissal, `done`, or successful terminal action: host hides palette.
    HidePalette,
    LoadStepItems {
        request: RequestId,
        session: SessionId,
        step_id: StepId,
        step_instance: StepInstanceId,
    },
    LoadFolderItems {
        request: RequestId,
        session: SessionId,
    },
    LoadGlobalFiles {
        request: RequestId,
        session: SessionId,
        query: String,
    },
    LoadInlineFiles {
        request: RequestId,
        session: SessionId,
        query: String,
        query_revision: u64,
    },
    SearchProviders {
        request: RequestId,
        session: SessionId,
        query: String,
    },
    LoadSliderValue {
        request: RequestId,
        session: SessionId,
        step_id: StepId,
        step_instance: StepInstanceId,
    },
    CancelRequest {
        request: RequestId,
        lane: RequestLane,
    },
    StepExited {
        step_id: StepId,
        step_instance: StepInstanceId,
    },
    SelectStepItem {
        request: RequestId,
        snapshot: ActivationSnapshot,
        step_id: StepId,
        step_instance: StepInstanceId,
        item_id: ItemId,
    },
    CommitQuery {
        request: RequestId,
        snapshot: ActivationSnapshot,
        step_id: StepId,
        step_instance: StepInstanceId,
        query: String,
    },
    RunCommandAction {
        request: RequestId,
        snapshot: ActivationSnapshot,
        command_id: CommandId,
        no_close: bool,
    },
    CreateRootStep {
        snapshot: ActivationSnapshot,
        command_id: CommandId,
    },
    OpenUrl {
        request: RequestId,
        snapshot: ActivationSnapshot,
        url: String,
        record_use: Option<ItemId>,
    },
    OpenFile {
        request: RequestId,
        snapshot: ActivationSnapshot,
        item_id: ItemId,
    },
    RefreshInlineOutput {
        key: String,
    },
    CopyText {
        text: String,
    },
    RecordUse {
        item_id: ItemId,
    },
    RecordLastCommand {
        command_id: CommandId,
    },
    ConfirmationResolved {
        request_id: ConfirmationRequestId,
        accepted: bool,
    },
    PersistSuppressedConfirm {
        key: String,
    },
    InvokeActionHandler {
        selected_item_id: Option<ItemId>,
        action_id: String,
        menu_path: Vec<String>,
    },
    SliderChanged {
        session: SessionId,
        step_id: StepId,
        step_instance: StepInstanceId,
        value: f64,
    },
    ToggleGameMode,
    OpenSettings,
    OpenVolumeMixer,
}

#[derive(Clone, Debug, PartialEq)]
pub enum OperationOutcome {
    Succeeded,
    StepResult(StepResult),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingOperation {
    CommandAction {
        request: RequestId,
        session: SessionId,
        snapshot: ActivationSnapshot,
        command_id: CommandId,
        no_close: bool,
    },
    StepSelect {
        request: RequestId,
        session: SessionId,
        snapshot: ActivationSnapshot,
        step_id: StepId,
        step_instance: StepInstanceId,
    },
    CommitQuery {
        request: RequestId,
        session: SessionId,
        snapshot: ActivationSnapshot,
        step_id: StepId,
        step_instance: StepInstanceId,
        query: String,
    },
    OpenUrl {
        request: RequestId,
        session: SessionId,
        snapshot: ActivationSnapshot,
        url: String,
        record_use: Option<ItemId>,
    },
    OpenFile {
        request: RequestId,
        session: SessionId,
        snapshot: ActivationSnapshot,
        item_id: ItemId,
    },
}

impl PendingOperation {
    pub fn request_id(&self) -> RequestId {
        match self {
            Self::CommandAction { request, .. }
            | Self::StepSelect { request, .. }
            | Self::CommitQuery { request, .. }
            | Self::OpenUrl { request, .. }
            | Self::OpenFile { request, .. } => *request,
        }
    }

    pub fn lane(&self) -> RequestLane {
        match self {
            Self::CommandAction { .. } => RequestLane::CommandAction,
            Self::StepSelect { .. } | Self::CommitQuery { .. } => RequestLane::StepOperation,
            Self::OpenUrl { .. } | Self::OpenFile { .. } => RequestLane::ExternalAction,
        }
    }

    pub fn snapshot(&self) -> &ActivationSnapshot {
        match self {
            Self::CommandAction { snapshot, .. }
            | Self::StepSelect { snapshot, .. }
            | Self::CommitQuery { snapshot, .. }
            | Self::OpenUrl { snapshot, .. }
            | Self::OpenFile { snapshot, .. } => snapshot,
        }
    }

    /// Usage to record once the operation has succeeded.
    fn record_completion(&self, effects: &mut Vec<Effect>) {
        match self {
            Self::CommandAction {
                command_id,
                no_close,
                ..
            } => {
                effects.push(Effect::RecordUse {
                    item_id: ItemId::new(command_id.as_str()),
                });
                if !no_close {
                    effects.push(Effect::RecordLastCommand {
                        command_id: command_id.clone(),
                    });
                }
            }
            Self::OpenUrl {
                record_use: Some(item_id),
                ..
            }
            | Self::OpenFile { item_id, .. } => effects.push(Effect::RecordUse {
                item_id: item_id.clone(),
            }),
            Self::OpenUrl {
                record_use: None, ..
            }
            | Self::StepSelect { .. }
            | Self::CommitQuery { .. } => {}
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum PaletteAction {
    // Baseline reducer actions.
    SetQuery {
        query: String,
    },
    SetItems {
        target: CacheKey,
        items: Vec<PaletteItem>,
        preserve_selection: bool,
    },
    PushStep {
        step: Step,
    },
    PopStep,
    ReplaceStep {
        step: Step,
        preserve_selection: bool,
    },
    SetSelection {
        index: i64,
    },
    SetLoading {
        loading: bool,
    },
    SetError {
        error: Option<String>,
    },
    Reset,
    /// Dismiss the whole palette session and hide the window.
    Dismiss,
    /// Reconcile stale selection against rendered/matched visible length.
    ReconcileSelection {
        visible_len: usize,
    },
    /// Re-run the current step's load in place.
    ReloadStep,
    /// Focus/show event: drop the cached `@search` folder list and cancel it.
    PaletteShown,
    /// Re-run the dynamic provider search for the current root query without
    /// changing the query or selection (used when a warmed snapshot changes).
    RefreshProviderSearch,
    /// Enter the dedicated find/folder view without typing a prefix. The query
    /// is carried into the scope; Escape restores the root query/selection.
    EnterRootScope {
        kind: RootScopeKind,
        query: String,
        return_selected_id: Option<ItemId>,
    },
    /// Leave a root scope and restore the saved root query and selection.
    ExitRootScope,
    // Request completions.
    CompleteInlineFiles {
        request: RequestId,
        session: SessionId,
        query_revision: u64,
        result: Result<InlineFileResults, String>,
    },
    CompleteStepLoad {
        request: RequestId,
        result: Result<Vec<PaletteItem>, String>,
    },
    CompleteFolderLoad {
        request: RequestId,
        result: Result<Vec<PaletteItem>, String>,
    },
    CompleteGlobalFind {
        request: RequestId,
        result: Result<Vec<PaletteItem>, String>,
    },
    CompleteProviderSearch {
        request: RequestId,
        result: Result<Vec<Arc<Command>>, String>,
    },
    CompleteSliderLoad {
        request: RequestId,
        result: Result<f64, String>,
    },
    SetSliderValue {
        value: f64,
    },
    SliderChangeFailed {
        session: SessionId,
        step_id: StepId,
        step_instance: StepInstanceId,
        error: String,
    },
    CompleteOperation {
        request: RequestId,
        outcome: OperationOutcome,
    },
    // Confirmations.
    RequestConfirm {
        options: ConfirmOptions,
    },
    ResolveConfirm {
        accepted: bool,
    },
    ToggleConfirmRemember,
    SetConfirmFocus {
        focus: ConfirmFocus,
    },
    // Action panel.
    OpenActionPanel {
        items: Vec<ActionItem>,
    },
    CloseActionPanel,
    SetActionSelection {
        index: i64,
    },
    PushActionSubmenu {
        item: ActionItem,
    },
    PopActionSubmenu,
    ActivateAction {
        index: usize,
        selected_item_id: Option<ItemId>,
    },
}

// ── State ───────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub struct PaletteState {
    pub query: String,
    pub step_stack: Vec<Step>,
    pub selection_stack: Vec<SelectionSnapshot>,
    pub item_cache: BTreeMap<CacheKey, Vec<PaletteItem>>,
    pub selected_index: usize,
    pub loading: bool,
    pub error: Option<String>,

    pub session_id: SessionId,
    pub step_instances: Vec<StepInstanceId>,
    pub next_step_instance: u64,
    pub requests: RequestBook,
    pub provider_commands: Arc<Vec<Arc<Command>>>,
    pub folder_loaded: bool,
    pub action_panel: ActionPanelState,
    pub confirmation: ConfirmationState,
    pub slider_value: f64,
    /// The operation the next Enter must not repeat.
    pub pending_operation: Option<PendingOperation>,
    /// Operations still running after the user typed or moved on. Their
    /// completion still counts, but they no longer block the next Enter.
    pub detached_operations: Vec<PendingOperation>,
    pub view_generation: u64,
    /// Monotonic query revision, independent of `view_generation`, used to tag
    /// inline file work and pointer activations.
    pub query_revision: u64,
    /// Bumped whenever the row-targeting surface changes: query, selection,
    /// action panel, step, root scope or session. Pointer presses capture this
    /// so a release cannot activate a row the press was not bound to.
    pub interaction_revision: u64,
    /// Root find/folder scope entered without a prefix.
    pub root_scope: Option<RootScopeState>,
    /// Completed inline indexed file results for the current root query.
    pub inline_files: Option<InlineFileResults>,
    /// Bumped whenever inline file state changes so view caches invalidate
    /// without coupling to selection `view_generation`.
    pub inline_revision: u64,
    /// Bumped when an asynchronous provider/file result lands; the view model
    /// uses it to keep the selected row's identity/position stable.
    pub async_result_revision: u64,
    /// True once the user navigated or pointed at a row for this query. Late
    /// results must then keep the selected row's identity and position.
    pub user_interacted: bool,
    /// One-shot anchor set when a root scope exits so the engine can resolve
    /// the restored selected row by id when row order changed.
    pub selection_anchor: Option<ItemId>,
}

pub fn initial_state() -> PaletteState {
    let mut item_cache = BTreeMap::new();
    item_cache.insert(CacheKey::Root, Vec::new());
    PaletteState {
        query: String::new(),
        step_stack: Vec::new(),
        selection_stack: Vec::new(),
        item_cache,
        selected_index: 0,
        loading: false,
        error: None,
        session_id: SessionId::new(1),
        step_instances: Vec::new(),
        next_step_instance: 0,
        requests: RequestBook::default(),
        provider_commands: Arc::new(Vec::new()),
        folder_loaded: false,
        action_panel: ActionPanelState::default(),
        confirmation: ConfirmationState::default(),
        slider_value: 0.0,
        pending_operation: None,
        detached_operations: Vec::new(),
        view_generation: 0,
        query_revision: 0,
        interaction_revision: 0,
        root_scope: None,
        inline_files: None,
        inline_revision: 0,
        async_result_revision: 0,
        user_interacted: false,
        selection_anchor: None,
    }
}

/// Initial state with previously remembered confirmation suppression keys.
pub fn initial_state_with_suppressed_confirms<I, S>(keys: I) -> PaletteState
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut state = initial_state();
    for key in keys {
        state.confirmation.suppressed_keys.insert(key.into());
    }
    state
}

impl Default for PaletteState {
    fn default() -> Self {
        initial_state()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CurrentStepInfo {
    id: StepId,
    instance: StepInstanceId,
    has_load: bool,
    has_on_exit: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DerivedKeys {
    current_step: Option<CurrentStepInfo>,
    folder_active: bool,
    find_query: Option<String>,
    inline_query: Option<(String, u64)>,
    provider_query: Option<String>,
    context_query: String,
    context_selected: usize,
    context_step_instance: Option<StepInstanceId>,
}

impl PaletteState {
    pub fn current_step(&self) -> Option<&Step> {
        self.step_stack.last()
    }

    pub fn current_step_instance(&self) -> Option<StepInstanceId> {
        if self.step_stack.is_empty() {
            None
        } else {
            self.step_instances.last().copied()
        }
    }

    pub fn at_mode(&self) -> AtModeState {
        let has_step = !self.step_stack.is_empty();
        let mut at = parse_at_query(&self.query, has_step);
        if !has_step && let Some(scope) = self.root_scope.as_ref() {
            let query = self.query.clone();
            at.at_raw = Some(query.clone());
            at.at_token = None;
            at.at_rest = query.clone();
            at.at_complete = true;
            at.find_mode = matches!(scope.kind, RootScopeKind::Files);
            at.find_query = if at.find_mode {
                query.clone()
            } else {
                String::new()
            };
            at.folder_mode = matches!(scope.kind, RootScopeKind::Folder);
            at.folder_query = if at.folder_mode { query } else { String::new() };
            at.web_mode = false;
            at.calc_mode = false;
            at.time_mode = false;
        }
        at
    }

    /// Whether an inline indexed file lookup is currently in flight for the
    /// visible root query.
    pub fn inline_pending(&self) -> bool {
        self.requests.inline_files.is_some()
    }

    /// Baseline `cacheKey = currentStep?.id ?? '__root__'`.
    pub fn step_cache_key(&self) -> CacheKey {
        match self.current_step() {
            Some(step) => CacheKey::Step(step.id.clone()),
            None => CacheKey::Root,
        }
    }

    pub fn cached_items(&self, key: &CacheKey) -> &[PaletteItem] {
        self.item_cache.get(key).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn clamped_selection(&self, visible_len: usize) -> usize {
        clamp_selection_index(self.selected_index as i64, visible_len)
    }

    /// The exact row Enter/hover/click should target for the rendered slice.
    pub fn selected_item<'a>(&self, visible_items: &'a [PaletteItem]) -> Option<&'a PaletteItem> {
        visible_items.get(self.clamped_selection(visible_items.len()))
    }

    pub fn current_action_menu(&self) -> &[ActionItem] {
        self.action_panel.current_menu()
    }

    pub fn effective_action_index(&self) -> usize {
        let len = self.current_action_menu().len();
        self.action_panel.selected_index.min(len.saturating_sub(1))
    }

    fn alloc_request_id(&mut self) -> RequestId {
        self.requests.next_id += 1;
        RequestId::new(self.requests.next_id)
    }

    fn alloc_confirmation_id(&mut self) -> ConfirmationRequestId {
        self.confirmation.alloc_request_id()
    }

    fn new_step_instance(&mut self) -> StepInstanceId {
        self.next_step_instance += 1;
        StepInstanceId::new(self.next_step_instance)
    }

    fn bump_view_generation(&mut self) {
        self.view_generation = self.view_generation.wrapping_add(1);
    }

    fn bump_interaction(&mut self) {
        self.interaction_revision = self.interaction_revision.wrapping_add(1);
    }

    fn recompute_loading(&mut self) {
        self.loading = self.requests.step_load.is_some()
            || self.requests.folder_load.is_some()
            || self.requests.global_find.is_some();
    }

    fn close_action_panel(&mut self) {
        if self.action_panel.open {
            self.bump_interaction();
        }
        self.action_panel = ActionPanelState::default();
    }

    fn derived_keys(&self) -> DerivedKeys {
        let has_step = !self.step_stack.is_empty();
        let at = self.at_mode();
        let current_step =
            self.step_stack
                .last()
                .zip(self.step_instances.last())
                .map(|(step, instance)| CurrentStepInfo {
                    id: step.id.clone(),
                    instance: *instance,
                    has_load: step.capabilities.has_load,
                    has_on_exit: step.capabilities.has_on_exit,
                });
        let ordinary_root = !has_step && at.at_raw.is_none();
        let provider_query = if ordinary_root && !js_trim(&self.query).is_empty() {
            Some(self.query.clone())
        } else {
            None
        };
        let inline_query = if ordinary_root && inline_file_eligible(&self.query) {
            Some((self.query.clone(), self.query_revision))
        } else {
            None
        };
        DerivedKeys {
            current_step,
            folder_active: at.folder_mode,
            find_query: if at.find_mode {
                Some(at.find_query.clone())
            } else {
                None
            },
            inline_query,
            provider_query,
            context_query: self.query.clone(),
            context_selected: self.selected_index,
            context_step_instance: self.current_step_instance(),
        }
    }

    /// Dispatch a state action and return the typed host effects it caused.
    pub fn apply(&mut self, action: PaletteAction) -> Vec<Effect> {
        let before = self.derived_keys();
        let mut effects = Vec::new();
        let mut hide = false;
        self.apply_core(action, &mut effects, &mut hide);
        self.sync_derived(&before, &mut effects);
        if hide {
            effects.push(Effect::HidePalette);
        }
        effects
    }

    fn reset_core(&mut self, effects: &mut Vec<Effect>) {
        if let Some(pending) = self.confirmation.pending.take() {
            effects.push(Effect::ConfirmationResolved {
                request_id: pending.request_id,
                accepted: false,
            });
        }
        self.query.clear();
        self.step_stack.clear();
        self.step_instances.clear();
        self.selection_stack.clear();
        self.selected_index = 0;
        self.loading = false;
        self.error = None;
        self.provider_commands = Arc::new(Vec::new());
        self.folder_loaded = false;
        self.item_cache.remove(&CacheKey::Folder);
        self.item_cache.remove(&CacheKey::Global);
        self.slider_value = 0.0;
        self.close_action_panel();
        self.root_scope = None;
        self.inline_files = None;
        self.inline_revision = self.inline_revision.wrapping_add(1);
        self.async_result_revision = self.async_result_revision.wrapping_add(1);
        self.user_interacted = false;
        self.selection_anchor = None;
        self.query_revision = self.query_revision.wrapping_add(1);
        self.session_id = SessionId::new(self.session_id.get() + 1);
        self.bump_interaction();
        self.bump_view_generation();
    }

    fn apply_step_result_core(
        &mut self,
        result: StepResult,
        preserve_selection_on_replace: bool,
        effects: &mut Vec<Effect>,
        hide: &mut bool,
    ) {
        match result {
            StepResult::Done => {
                self.reset_core(effects);
                *hide = true;
            }
            StepResult::Push(step) => {
                self.apply_core(PaletteAction::PushStep { step }, effects, hide);
            }
            StepResult::Replace(step) => {
                self.apply_core(
                    PaletteAction::ReplaceStep {
                        step,
                        preserve_selection: preserve_selection_on_replace,
                    },
                    effects,
                    hide,
                );
            }
            StepResult::Pop => {
                self.apply_core(PaletteAction::PopStep, effects, hide);
            }
            StepResult::Stay => {}
        }
    }

    fn apply_core(&mut self, action: PaletteAction, effects: &mut Vec<Effect>, hide: &mut bool) {
        match action {
            PaletteAction::SetQuery { query } => {
                if self.root_scope.is_some() && query.is_empty() {
                    // Clearing the query from a scoped view returns to the
                    // normal browsing root with an empty query.
                    self.root_scope = None;
                    self.query.clear();
                } else {
                    self.query = query;
                }
                self.selected_index = 0;
                self.error = None;
                self.user_interacted = false;
                self.selection_anchor = None;
                if self.inline_files.take().is_some() {
                    self.inline_revision = self.inline_revision.wrapping_add(1);
                }
                self.query_revision = self.query_revision.wrapping_add(1);
                self.bump_interaction();
                self.bump_view_generation();
            }
            PaletteAction::SetItems {
                target,
                items,
                preserve_selection,
            } => {
                self.item_cache.insert(target, items);
                self.loading = false;
                if !preserve_selection {
                    if self.selected_index != 0 {
                        self.bump_interaction();
                    }
                    self.selected_index = 0;
                }
                self.bump_view_generation();
            }
            PaletteAction::PushStep { step } => {
                let instance = self.new_step_instance();
                let selection = SelectionSnapshot {
                    query: std::mem::take(&mut self.query),
                    selected_index: std::mem::replace(&mut self.selected_index, 0),
                };
                self.step_stack.push(step);
                self.step_instances.push(instance);
                self.selection_stack.push(selection);
                self.loading = false;
                self.error = None;
                self.bump_interaction();
                self.bump_view_generation();
            }
            PaletteAction::PopStep => {
                let restored = self.selection_stack.pop();
                self.step_stack.pop();
                self.step_instances.pop();
                self.query = restored
                    .as_ref()
                    .map(|s| s.query.clone())
                    .unwrap_or_default();
                self.selected_index = restored.map(|s| s.selected_index).unwrap_or(0);
                self.loading = false;
                self.error = None;
                self.bump_interaction();
                self.bump_view_generation();
            }
            PaletteAction::ReplaceStep {
                step,
                preserve_selection,
            } => {
                self.step_stack.pop();
                self.step_stack.push(step);
                self.step_instances.pop();
                let instance = self.new_step_instance();
                self.step_instances.push(instance);
                if !preserve_selection {
                    self.query.clear();
                    self.selected_index = 0;
                }
                self.loading = false;
                self.error = None;
                self.bump_interaction();
                self.bump_view_generation();
            }
            PaletteAction::SetSelection { index } => {
                self.user_interacted = true;
                let next = index.max(0) as usize;
                if next != self.selected_index {
                    self.selected_index = next;
                    self.bump_view_generation();
                }
                self.bump_interaction();
            }
            PaletteAction::SetLoading { loading } => {
                self.loading = loading;
                self.error = None;
            }
            PaletteAction::SetError { error } => {
                self.error = error;
                self.loading = false;
            }
            PaletteAction::Reset => {
                self.reset_core(effects);
            }
            PaletteAction::Dismiss => {
                self.reset_core(effects);
                *hide = true;
            }
            PaletteAction::ReconcileSelection { visible_len } => {
                let clamped = self.clamped_selection(visible_len);
                if clamped != self.selected_index {
                    self.selected_index = clamped;
                    self.bump_interaction();
                    self.bump_view_generation();
                }
            }
            PaletteAction::ReloadStep => {
                let Some(step) = self.current_step().cloned() else {
                    return;
                };
                if !step.capabilities.has_load {
                    return;
                }
                if let Some(active) = self.requests.step_load.take() {
                    effects.push(Effect::CancelRequest {
                        request: active.id,
                        lane: RequestLane::StepLoad,
                    });
                }
                let Some(instance) = self.current_step_instance() else {
                    return;
                };
                let request = self.alloc_request_id();
                let session = self.session_id;
                self.requests.step_load = Some(ActiveRequest {
                    id: request,
                    session,
                    step_id: Some(step.id.clone()),
                    step_instance: Some(instance),
                    query: None,
                    query_revision: None,
                });
                self.loading = true;
                self.error = None;
                effects.push(Effect::LoadStepItems {
                    request,
                    session,
                    step_id: step.id,
                    step_instance: instance,
                });
            }
            PaletteAction::PaletteShown => {
                if let Some(active) = self.requests.folder_load.take() {
                    effects.push(Effect::CancelRequest {
                        request: active.id,
                        lane: RequestLane::FolderLoad,
                    });
                }
                self.item_cache.insert(CacheKey::Folder, Vec::new());
                self.folder_loaded = false;
                if self.selected_index != 0 {
                    self.bump_interaction();
                }
                self.selected_index = 0;
                self.error = None;
                self.recompute_loading();
                self.bump_view_generation();
            }
            PaletteAction::RefreshProviderSearch => {
                if let Some(active) = self.requests.provider_search.take() {
                    effects.push(Effect::CancelRequest {
                        request: active.id,
                        lane: RequestLane::ProviderSearch,
                    });
                }
                let at = self.at_mode();
                if self.step_stack.is_empty()
                    && at.at_raw.is_none()
                    && !js_trim(&self.query).is_empty()
                {
                    let query = self.query.clone();
                    let request = self.alloc_request_id();
                    let session = self.session_id;
                    self.requests.provider_search = Some(ActiveRequest {
                        id: request,
                        session,
                        step_id: None,
                        step_instance: None,
                        query: Some(query.clone()),
                        query_revision: None,
                    });
                    effects.push(Effect::SearchProviders {
                        request,
                        session,
                        query,
                    });
                }
            }
            PaletteAction::EnterRootScope {
                kind,
                query,
                return_selected_id,
            } => {
                if !self.step_stack.is_empty() || self.root_scope.is_some() {
                    return;
                }
                let return_query = self.query.clone();
                let return_selected_index = self.selected_index;
                let return_query_revision = self.query_revision;
                let return_inline_files = self.inline_files.take();
                self.inline_revision = self.inline_revision.wrapping_add(1);
                if self.query != query {
                    self.query = query;
                    self.query_revision = self.query_revision.wrapping_add(1);
                }
                self.root_scope = Some(RootScopeState {
                    kind,
                    return_query,
                    return_selected_index,
                    return_selected_id,
                    return_query_revision,
                    return_inline_files,
                });
                self.selected_index = 0;
                self.error = None;
                self.user_interacted = false;
                self.selection_anchor = None;
                self.bump_interaction();
                self.bump_view_generation();
            }
            PaletteAction::ExitRootScope => {
                let Some(scope) = self.root_scope.take() else {
                    return;
                };
                let query_changed = self.query != scope.return_query;
                self.query = scope.return_query;
                self.selected_index = scope.return_selected_index;
                self.selection_anchor = scope.return_selected_id;
                self.inline_files = scope.return_inline_files;
                self.inline_revision = self.inline_revision.wrapping_add(1);
                if query_changed {
                    self.query_revision = scope.return_query_revision;
                }
                self.user_interacted = true;
                self.error = None;
                self.bump_interaction();
                self.bump_view_generation();
            }
            PaletteAction::CompleteInlineFiles {
                request,
                session,
                query_revision,
                result,
            } => {
                let matches = self.requests.inline_files.as_ref().is_some_and(|active| {
                    active.id == request
                        && active.session == self.session_id
                        && active.session == session
                        && active.query_revision == Some(query_revision)
                        && self.query_revision == query_revision
                }) && self.step_stack.is_empty()
                    && self.root_scope.is_none()
                    && self.at_mode().at_raw.is_none();
                if !matches {
                    return;
                }
                self.requests.inline_files.take();
                match result {
                    Ok(results) => {
                        self.inline_files = Some(results);
                    }
                    Err(_) => {
                        self.inline_files = None;
                    }
                }
                self.inline_revision = self.inline_revision.wrapping_add(1);
                self.async_result_revision = self.async_result_revision.wrapping_add(1);
                self.bump_view_generation();
            }
            PaletteAction::CompleteStepLoad { request, result } => {
                let matches = self.requests.step_load.as_ref().is_some_and(|active| {
                    active.id == request
                        && active.session == self.session_id
                        && active.step_instance == self.current_step_instance()
                });
                if !matches {
                    return;
                }
                let active = self.requests.step_load.take().expect("validated");
                match result {
                    Ok(items) => {
                        let step_id = active.step_id.expect("step load carries step id");
                        self.item_cache.insert(CacheKey::Step(step_id), items);
                        self.recompute_loading();
                        self.bump_view_generation();
                    }
                    Err(error) => {
                        self.error = Some(error);
                        self.recompute_loading();
                    }
                }
            }
            PaletteAction::CompleteFolderLoad { request, result } => {
                let matches = self.requests.folder_load.as_ref().is_some_and(|active| {
                    active.id == request && active.session == self.session_id
                });
                if !matches {
                    return;
                }
                self.requests.folder_load.take();
                match result {
                    Ok(items) => {
                        self.item_cache.insert(CacheKey::Folder, items);
                        if !self.user_interacted && self.selected_index != 0 {
                            self.selected_index = 0;
                            self.bump_interaction();
                        }
                        self.folder_loaded = true;
                        self.recompute_loading();
                        self.bump_view_generation();
                    }
                    Err(error) => {
                        self.error = Some(error);
                        self.recompute_loading();
                    }
                }
            }
            PaletteAction::CompleteGlobalFind { request, result } => {
                let matches = self.requests.global_find.as_ref().is_some_and(|active| {
                    active.id == request && active.session == self.session_id
                });
                if !matches {
                    return;
                }
                self.requests.global_find.take();
                match result {
                    Ok(items) => {
                        self.item_cache.insert(CacheKey::Global, items);
                        if !self.user_interacted && self.selected_index != 0 {
                            self.selected_index = 0;
                            self.bump_interaction();
                        }
                        self.recompute_loading();
                        self.bump_view_generation();
                    }
                    Err(error) => {
                        self.error = Some(error);
                        self.recompute_loading();
                    }
                }
            }
            PaletteAction::CompleteProviderSearch { request, result } => {
                let matches = self
                    .requests
                    .provider_search
                    .as_ref()
                    .is_some_and(|active| {
                        active.id == request && active.session == self.session_id
                    });
                if !matches {
                    return;
                }
                self.requests.provider_search.take();
                if let Ok(commands) = result {
                    if self.provider_commands.as_slice() != commands.as_slice() {
                        self.provider_commands = Arc::new(commands);
                    }
                    self.async_result_revision = self.async_result_revision.wrapping_add(1);
                    self.bump_view_generation();
                }
            }
            PaletteAction::CompleteSliderLoad { request, result } => {
                let matches = self.requests.slider_load.as_ref().is_some_and(|active| {
                    active.id == request
                        && active.session == self.session_id
                        && active.step_instance == self.current_step_instance()
                });
                if !matches {
                    return;
                }
                self.requests.slider_load.take();
                if let Ok(value) = result {
                    self.slider_value = value;
                }
            }
            PaletteAction::SetSliderValue { value } => {
                let Some(step) = self.current_step().cloned() else {
                    return;
                };
                if !step.is_slider_step() {
                    return;
                }
                if let Some(active) = self.requests.slider_load.take() {
                    effects.push(Effect::CancelRequest {
                        request: active.id,
                        lane: RequestLane::SliderLoad,
                    });
                }
                self.slider_value = value;
                if step.capabilities.has_on_slider_change
                    && let Some(instance) = self.current_step_instance()
                {
                    effects.push(Effect::SliderChanged {
                        session: self.session_id,
                        step_id: step.id,
                        step_instance: instance,
                        value,
                    });
                }
            }
            PaletteAction::SliderChangeFailed {
                session,
                step_id,
                step_instance,
                error,
            } => {
                let current_matches = self.session_id == session
                    && self.current_step_instance() == Some(step_instance)
                    && self.current_step().is_some_and(|step| step.id == step_id);
                if current_matches {
                    self.error = Some(error);
                    self.loading = false;
                }
            }
            PaletteAction::CompleteOperation { request, outcome } => {
                let detached = self
                    .detached_operations
                    .iter()
                    .position(|pending| pending.request_id() == request);
                let pending = match detached {
                    Some(index) => &self.detached_operations[index],
                    None => match self.pending_operation.as_ref() {
                        Some(pending) if pending.request_id() == request => pending,
                        _ => return,
                    },
                };
                let compatible = matches!(
                    (pending, &outcome),
                    (
                        PendingOperation::StepSelect { .. } | PendingOperation::CommitQuery { .. },
                        OperationOutcome::StepResult(_) | OperationOutcome::Failed(_),
                    ) | (
                        PendingOperation::CommandAction { .. }
                            | PendingOperation::OpenUrl { .. }
                            | PendingOperation::OpenFile { .. },
                        OperationOutcome::Succeeded | OperationOutcome::Failed(_),
                    )
                );
                if !compatible {
                    return;
                }
                let pending = match detached {
                    Some(index) => self.detached_operations.remove(index),
                    None => self.pending_operation.take().expect("validated"),
                };
                if !self.in_place(pending.snapshot()) {
                    // The palette was closed or went elsewhere meanwhile. What
                    // ran still counts as used, but it must not touch the UI.
                    if outcome == OperationOutcome::Succeeded {
                        pending.record_completion(effects);
                    }
                    return;
                }
                if outcome == OperationOutcome::Succeeded {
                    pending.record_completion(effects);
                }
                match (pending, outcome) {
                    (
                        PendingOperation::CommandAction { no_close, .. },
                        OperationOutcome::Succeeded,
                    ) => {
                        if !no_close {
                            self.reset_core(effects);
                            *hide = true;
                        }
                    }
                    (
                        PendingOperation::StepSelect { step_id, .. },
                        OperationOutcome::StepResult(result),
                    ) => {
                        let preserve =
                            matches!(&result, StepResult::Replace(step) if step.id == step_id);
                        self.apply_step_result_core(result, preserve, effects, hide);
                    }
                    (
                        PendingOperation::CommitQuery { .. },
                        OperationOutcome::StepResult(result),
                    ) => {
                        // Commit query / form submit call applyStepResult without
                        // preserveSelectionOnReplace in the baseline.
                        self.apply_step_result_core(result, false, effects, hide);
                    }
                    (
                        PendingOperation::OpenUrl { .. } | PendingOperation::OpenFile { .. },
                        OperationOutcome::Succeeded,
                    ) => {
                        self.reset_core(effects);
                        *hide = true;
                    }
                    (
                        PendingOperation::CommandAction { .. }
                        | PendingOperation::StepSelect { .. }
                        | PendingOperation::CommitQuery { .. }
                        | PendingOperation::OpenUrl { .. }
                        | PendingOperation::OpenFile { .. },
                        OperationOutcome::Failed(error),
                    ) => {
                        self.error = Some(error);
                        self.loading = false;
                    }
                    _ => {}
                }
            }
            PaletteAction::RequestConfirm { options } => {
                let suppressed = options.key.as_deref().is_some_and(|key| {
                    !key.is_empty() && self.confirmation.suppressed_keys.contains(key)
                });
                if suppressed {
                    let request_id = self.alloc_confirmation_id();
                    effects.push(Effect::ConfirmationResolved {
                        request_id,
                        accepted: true,
                    });
                } else {
                    if let Some(pending) = self.confirmation.pending.take() {
                        effects.push(Effect::ConfirmationResolved {
                            request_id: pending.request_id,
                            accepted: false,
                        });
                    }
                    let request_id = self.alloc_confirmation_id();
                    self.confirmation.pending = Some(PendingConfirmation {
                        request_id,
                        operation: self
                            .pending_operation
                            .as_ref()
                            .map(PendingOperation::request_id),
                        options,
                        remember: false,
                        focus: ConfirmFocus::Confirm,
                    });
                }
            }
            PaletteAction::ResolveConfirm { accepted } => {
                if let Some(pending) = self.confirmation.pending.take() {
                    if accepted
                        && pending.remember
                        && let Some(key) =
                            pending.options.key.as_deref().filter(|key| !key.is_empty())
                    {
                        self.confirmation.suppressed_keys.insert(key.to_owned());
                        effects.push(Effect::PersistSuppressedConfirm {
                            key: key.to_owned(),
                        });
                    }
                    effects.push(Effect::ConfirmationResolved {
                        request_id: pending.request_id,
                        accepted,
                    });
                }
            }
            PaletteAction::ToggleConfirmRemember => {
                if let Some(pending) = self.confirmation.pending.as_mut()
                    && pending.options.has_key()
                {
                    pending.remember = !pending.remember;
                }
            }
            PaletteAction::SetConfirmFocus { focus } => {
                if let Some(pending) = self.confirmation.pending.as_mut() {
                    pending.focus = focus;
                }
            }
            PaletteAction::OpenActionPanel { items } => {
                if items.is_empty() {
                    return;
                }
                self.action_panel = ActionPanelState {
                    open: true,
                    selected_index: 0,
                    root_items: items,
                    menu_stack: Vec::new(),
                    target_item: None,
                };
                self.bump_interaction();
            }
            PaletteAction::CloseActionPanel => {
                self.close_action_panel();
            }
            PaletteAction::SetActionSelection { index } => {
                self.action_panel.selected_index = index.max(0) as usize;
            }
            PaletteAction::PushActionSubmenu { item } => {
                if self.action_panel.open && !item.submenu.is_empty() {
                    self.action_panel.menu_stack.push(item);
                    self.action_panel.selected_index = 0;
                }
            }
            PaletteAction::PopActionSubmenu => {
                if self.action_panel.open && self.action_panel.menu_stack.pop().is_some() {
                    self.action_panel.selected_index = 0;
                }
            }
            PaletteAction::ActivateAction {
                index,
                selected_item_id,
            } => {
                if !self.action_panel.open {
                    return;
                }
                let current_menu = self.current_action_menu().to_vec();
                let Some(item) = current_menu.get(index).cloned() else {
                    return;
                };
                if !item.submenu.is_empty() {
                    self.action_panel.menu_stack.push(item);
                    self.action_panel.selected_index = 0;
                    return;
                }
                let menu_path: Vec<String> = self
                    .action_panel
                    .menu_stack
                    .iter()
                    .map(|parent| parent.id.clone())
                    .collect();
                let action_id = item.id.clone();
                let selected_item_id = self
                    .action_panel
                    .target_item
                    .as_ref()
                    .map(|target| target.id.clone())
                    .or(selected_item_id);
                self.close_action_panel();
                if let Some(item_id) = selected_item_id.clone() {
                    effects.push(Effect::RecordUse { item_id });
                }
                effects.push(Effect::InvokeActionHandler {
                    selected_item_id,
                    action_id,
                    menu_path,
                });
            }
        }
    }

    fn sync_derived(&mut self, before: &DerivedKeys, effects: &mut Vec<Effect>) {
        let after = self.derived_keys();

        if before.current_step != after.current_step {
            if let Some(old) = &before.current_step
                && old.has_on_exit
            {
                effects.push(Effect::StepExited {
                    step_id: old.id.clone(),
                    step_instance: old.instance,
                });
            }
            if let Some(active) = self.requests.step_load.take() {
                effects.push(Effect::CancelRequest {
                    request: active.id,
                    lane: RequestLane::StepLoad,
                });
            }
            if let Some(active) = self.requests.slider_load.take() {
                effects.push(Effect::CancelRequest {
                    request: active.id,
                    lane: RequestLane::SliderLoad,
                });
            }
            let new_step = self.current_step().map(|step| {
                (
                    step.id.clone(),
                    step.kind.clone(),
                    step.capabilities.clone(),
                )
            });
            match new_step {
                Some((step_id, kind, capabilities)) => {
                    let instance = self.current_step_instance().expect("step instance");
                    let session = self.session_id;
                    if capabilities.has_load {
                        let request = self.alloc_request_id();
                        self.requests.step_load = Some(ActiveRequest {
                            id: request,
                            session,
                            step_id: Some(step_id.clone()),
                            step_instance: Some(instance),
                            query: None,
                            query_revision: None,
                        });
                        self.loading = true;
                        self.error = None;
                        effects.push(Effect::LoadStepItems {
                            request,
                            session,
                            step_id: step_id.clone(),
                            step_instance: instance,
                        });
                    }
                    if let StepKind::Slider(spec) = &kind {
                        self.slider_value = spec.min_or_default();
                        if capabilities.has_load_slider_value {
                            let request = self.alloc_request_id();
                            self.requests.slider_load = Some(ActiveRequest {
                                id: request,
                                session,
                                step_id: Some(step_id.clone()),
                                step_instance: Some(instance),
                                query: None,
                                query_revision: None,
                            });
                            effects.push(Effect::LoadSliderValue {
                                request,
                                session,
                                step_id,
                                step_instance: instance,
                            });
                        }
                    } else {
                        self.slider_value = 0.0;
                    }
                }
                None => {
                    self.slider_value = 0.0;
                }
            }
            self.recompute_loading();
        }

        if before.folder_active != after.folder_active {
            if after.folder_active {
                if !self.folder_loaded && self.requests.folder_load.is_none() {
                    let request = self.alloc_request_id();
                    let session = self.session_id;
                    self.requests.folder_load = Some(ActiveRequest {
                        id: request,
                        session,
                        step_id: None,
                        step_instance: None,
                        query: None,
                        query_revision: None,
                    });
                    self.loading = true;
                    self.error = None;
                    effects.push(Effect::LoadFolderItems { request, session });
                }
            } else {
                if let Some(active) = self.requests.folder_load.take() {
                    effects.push(Effect::CancelRequest {
                        request: active.id,
                        lane: RequestLane::FolderLoad,
                    });
                }
                self.error = None;
                self.recompute_loading();
            }
        }

        if before.find_query != after.find_query {
            if let Some(active) = self.requests.global_find.take() {
                effects.push(Effect::CancelRequest {
                    request: active.id,
                    lane: RequestLane::GlobalFind,
                });
            }
            if before.find_query.is_some() {
                self.error = None;
            }
            if let Some(find_query) = after.find_query.clone() {
                if js_trim(&find_query).is_empty() {
                    self.item_cache.insert(CacheKey::Global, Vec::new());
                    self.selected_index = 0;
                    self.bump_view_generation();
                } else {
                    // Never leave rows from the previous find query visible
                    // while the new query is loading; Enter must not open a
                    // stale file.
                    if self
                        .item_cache
                        .get(&CacheKey::Global)
                        .is_some_and(|items| !items.is_empty())
                    {
                        self.item_cache.insert(CacheKey::Global, Vec::new());
                        if !self.user_interacted {
                            self.selected_index = 0;
                        }
                        self.bump_view_generation();
                    }
                    let request = self.alloc_request_id();
                    let session = self.session_id;
                    self.requests.global_find = Some(ActiveRequest {
                        id: request,
                        session,
                        step_id: None,
                        step_instance: None,
                        query: Some(find_query.clone()),
                        query_revision: None,
                    });
                    self.loading = true;
                    self.error = None;
                    effects.push(Effect::LoadGlobalFiles {
                        request,
                        session,
                        query: find_query,
                    });
                }
            }
            self.recompute_loading();
        }

        if before.inline_query != after.inline_query {
            if let Some(active) = self.requests.inline_files.take() {
                effects.push(Effect::CancelRequest {
                    request: active.id,
                    lane: RequestLane::InlineFiles,
                });
            }
            let stale_inline = match &after.inline_query {
                Some((query, _)) => self
                    .inline_files
                    .as_ref()
                    .is_some_and(|results| results.query != *query),
                None => self.inline_files.is_some(),
            };
            if stale_inline && self.inline_files.take().is_some() {
                self.inline_revision = self.inline_revision.wrapping_add(1);
                self.bump_view_generation();
            }
            if let Some((query, query_revision)) = after.inline_query.clone() {
                let request = self.alloc_request_id();
                let session = self.session_id;
                self.requests.inline_files = Some(ActiveRequest {
                    id: request,
                    session,
                    step_id: None,
                    step_instance: None,
                    query: Some(query.clone()),
                    query_revision: Some(query_revision),
                });
                effects.push(Effect::LoadInlineFiles {
                    request,
                    session,
                    query,
                    query_revision,
                });
            }
        }

        if before.provider_query != after.provider_query {
            if let Some(active) = self.requests.provider_search.take() {
                effects.push(Effect::CancelRequest {
                    request: active.id,
                    lane: RequestLane::ProviderSearch,
                });
            }
            match &after.provider_query {
                Some(query) => {
                    let request = self.alloc_request_id();
                    let session = self.session_id;
                    self.requests.provider_search = Some(ActiveRequest {
                        id: request,
                        session,
                        step_id: None,
                        step_instance: None,
                        query: Some(query.clone()),
                        query_revision: None,
                    });
                    effects.push(Effect::SearchProviders {
                        request,
                        session,
                        query: query.clone(),
                    });
                }
                None => {
                    if !self.provider_commands.is_empty() {
                        self.provider_commands = Arc::new(Vec::new());
                        self.bump_view_generation();
                    }
                }
            }
        }

        let context_changed = before.context_query != self.query
            || before.context_selected != self.selected_index
            || before.context_step_instance != self.current_step_instance();
        if context_changed && self.action_panel.open {
            self.close_action_panel();
        }

        self.sync_operations(before, effects);
    }

    /// Whether the palette still shows the session and step an operation
    /// started from.
    fn in_place(&self, snapshot: &ActivationSnapshot) -> bool {
        snapshot.session == self.session_id
            && snapshot.step_instance == self.current_step_instance()
    }

    /// Commands, links and files keep running whatever the user does next, so
    /// only a step operation whose step is gone, or an operation still waiting
    /// for an answer about a target the user left, is cancelled.
    fn sync_operations(&mut self, before: &DerivedKeys, effects: &mut Vec<Effect>) {
        if let Some(pending) = self.pending_operation.take() {
            let snapshot = pending.snapshot();
            let in_place = self.in_place(snapshot);
            let query_changed = snapshot.query != self.query;
            let waiting = self
                .confirmation
                .pending
                .as_ref()
                .is_some_and(|confirm| confirm.operation == Some(pending.request_id()));
            if waiting {
                if in_place && !query_changed {
                    self.pending_operation = Some(pending);
                } else {
                    effects.push(Effect::CancelRequest {
                        request: pending.request_id(),
                        lane: pending.lane(),
                    });
                    let confirm = self
                        .confirmation
                        .pending
                        .take()
                        .expect("pending confirmation");
                    effects.push(Effect::ConfirmationResolved {
                        request_id: confirm.request_id,
                        accepted: false,
                    });
                }
            } else if in_place && !query_changed && before.context_selected == self.selected_index {
                self.pending_operation = Some(pending);
            } else {
                self.detached_operations.push(pending);
            }
        }

        for pending in std::mem::take(&mut self.detached_operations) {
            if pending.lane() == RequestLane::StepOperation && !self.in_place(pending.snapshot()) {
                effects.push(Effect::CancelRequest {
                    request: pending.request_id(),
                    lane: pending.lane(),
                });
            } else {
                self.detached_operations.push(pending);
            }
        }
    }

    fn resolve_command_cloned(&self, id: &str, view: &PaletteView<'_>) -> Option<Command> {
        if let Some(command) = view
            .commands
            .iter()
            .find(|command| command.id.as_str() == id)
        {
            return Some(command.clone());
        }
        let provider_commands = view
            .provider_commands
            .map_or(self.provider_commands.as_slice(), |commands| commands);
        provider_commands
            .iter()
            .find(|command| command.id.as_str() == id)
            .map(|command| command.as_ref().clone())
    }

    fn start_commit_query(&mut self, step: &Step, effects: &mut Vec<Effect>) {
        if self.pending_operation.is_some() {
            return;
        }
        let Some(instance) = self.current_step_instance() else {
            return;
        };
        let snapshot = ActivationSnapshot {
            session: self.session_id,
            step_instance: Some(instance),
            query: self.query.clone(),
            selected_index: self.selected_index,
            item_id: None,
            view_generation: self.view_generation,
        };
        let request = self.alloc_request_id();
        let session = self.session_id;
        self.pending_operation = Some(PendingOperation::CommitQuery {
            request,
            session,
            snapshot: snapshot.clone(),
            step_id: step.id.clone(),
            step_instance: instance,
            query: self.query.clone(),
        });
        effects.push(Effect::CommitQuery {
            request,
            snapshot,
            step_id: step.id.clone(),
            step_instance: instance,
            query: self.query.clone(),
        });
    }

    fn start_activation(
        &mut self,
        item: PaletteItem,
        selected_index: usize,
        view: &PaletteView<'_>,
        effects: &mut Vec<Effect>,
    ) -> bool {
        if self.pending_operation.is_some() {
            return false;
        }

        if let Some(step) = self.current_step().cloned() {
            let Some(instance) = self.current_step_instance() else {
                return false;
            };
            let snapshot = ActivationSnapshot {
                session: self.session_id,
                step_instance: Some(instance),
                query: self.query.clone(),
                selected_index,
                item_id: Some(item.id.clone()),
                view_generation: self.view_generation,
            };
            let request = self.alloc_request_id();
            let session = self.session_id;
            self.pending_operation = Some(PendingOperation::StepSelect {
                request,
                session,
                snapshot: snapshot.clone(),
                step_id: step.id.clone(),
                step_instance: instance,
            });
            effects.push(Effect::SelectStepItem {
                request,
                snapshot,
                step_id: step.id,
                step_instance: instance,
                item_id: item.id,
            });
            return true;
        }

        let id = item.id.as_str().to_owned();
        let snapshot = ActivationSnapshot {
            session: self.session_id,
            step_instance: None,
            query: self.query.clone(),
            selected_index,
            item_id: Some(item.id.clone()),
            view_generation: self.view_generation,
        };

        if id == "calc:result" || id == "time:result" {
            if let ItemPayload::Text(text) = &item.data {
                effects.push(Effect::CopyText { text: text.clone() });
            }
            return true;
        }
        if let Some(stripped) = id.strip_prefix("web:") {
            let query = match &item.data {
                ItemPayload::WebQuery(query) | ItemPayload::Text(query) => query.clone(),
                _ => stripped.to_owned(),
            };
            let url = format!(
                "https://www.google.com/search?q={}",
                encode_uri_component(&query)
            );
            let request = self.alloc_request_id();
            let session = self.session_id;
            self.pending_operation = Some(PendingOperation::OpenUrl {
                request,
                session,
                snapshot: snapshot.clone(),
                url: url.clone(),
                record_use: None,
            });
            effects.push(Effect::OpenUrl {
                request,
                snapshot,
                url,
                record_use: None,
            });
            return true;
        }
        if id.starts_with("file:") {
            let request = self.alloc_request_id();
            let session = self.session_id;
            let item_id = item.id.clone();
            self.pending_operation = Some(PendingOperation::OpenFile {
                request,
                session,
                snapshot: snapshot.clone(),
                item_id: item_id.clone(),
            });
            effects.push(Effect::OpenFile {
                request,
                snapshot,
                item_id,
            });
            return true;
        }
        if let Some(key) = item.live_output_key.clone() {
            effects.push(Effect::RefreshInlineOutput { key });
            return true;
        }
        if id.starts_with("fallback:") {
            if let ItemPayload::Fallback { kind, query } = &item.data {
                match kind {
                    FallbackKind::Files => {
                        let scope_kind = if id == FALLBACK_SEARCH_FOLDER_ID {
                            RootScopeKind::Folder
                        } else {
                            RootScopeKind::Files
                        };
                        effects.extend(self.apply(PaletteAction::EnterRootScope {
                            kind: scope_kind,
                            query: query.clone(),
                            return_selected_id: Some(item.id.clone()),
                        }));
                    }
                    FallbackKind::Web | FallbackKind::GitHub => {
                        let url = match kind {
                            FallbackKind::GitHub => format!(
                                "https://github.com/search?q={}",
                                encode_uri_component(query)
                            ),
                            _ => format!(
                                "https://www.google.com/search?q={}",
                                encode_uri_component(query)
                            ),
                        };
                        let request = self.alloc_request_id();
                        let session = self.session_id;
                        let record_use = Some(item.id.clone());
                        self.pending_operation = Some(PendingOperation::OpenUrl {
                            request,
                            session,
                            snapshot: snapshot.clone(),
                            url: url.clone(),
                            record_use: record_use.clone(),
                        });
                        effects.push(Effect::OpenUrl {
                            request,
                            snapshot,
                            url,
                            record_use,
                        });
                    }
                }
            }
            return true;
        }

        let Some(command) = self.resolve_command_cloned(&id, view) else {
            return true;
        };
        if command.has_action {
            let request = self.alloc_request_id();
            let session = self.session_id;
            self.pending_operation = Some(PendingOperation::CommandAction {
                request,
                session,
                snapshot: snapshot.clone(),
                command_id: command.id.clone(),
                no_close: command.no_close,
            });
            effects.push(Effect::RunCommandAction {
                request,
                snapshot,
                command_id: command.id,
                no_close: command.no_close,
            });
            return true;
        }
        if command.has_root_step {
            effects.push(Effect::RecordUse {
                item_id: ItemId::new(command.id.as_str()),
            });
            effects.push(Effect::CreateRootStep {
                snapshot,
                command_id: command.id,
            });
            return true;
        }
        true
    }

    /// Activate a row explicitly bound to a pressed pointer target. Verifies
    /// the pressed identity is still at `index` in the shown view and returns
    /// `None` when a confirmation, action panel or non-list step owns input.
    pub fn activate_row(
        &mut self,
        item_id: &ItemId,
        index: usize,
        view: &PaletteView<'_>,
    ) -> Option<Vec<Effect>> {
        if self.confirmation.pending.is_some() || self.action_panel.open {
            return None;
        }
        if self
            .current_step()
            .is_some_and(|step| step.kind.suppresses_list_results())
        {
            return None;
        }
        let item = view.visible_item(index)?.clone();
        if &item.id != item_id {
            return None;
        }
        let mut effects = Vec::new();
        let _ = self.start_activation(item, index, view, &mut effects);
        Some(effects)
    }

    /// Pure keyboard dispatch mirroring Palette.tsx's hierarchy with Onix and
    /// non-Windows branches removed.
    pub fn handle_key(&mut self, event: KeyEvent, view: &PaletteView<'_>) -> KeyOutcome {
        if self.confirmation.pending.is_some() {
            let mut effects = Vec::new();
            match event.key {
                Key::Escape => {
                    effects.extend(self.apply(PaletteAction::ResolveConfirm { accepted: false }));
                }
                Key::Enter => {
                    let accepted = self
                        .confirmation
                        .pending
                        .as_ref()
                        .is_some_and(|pending| pending.focus == ConfirmFocus::Confirm);
                    effects.extend(self.apply(PaletteAction::ResolveConfirm { accepted }));
                }
                Key::ArrowLeft | Key::ArrowRight | Key::Tab => {
                    if let Some(pending) = self.confirmation.pending.as_mut() {
                        pending.focus = match pending.focus {
                            ConfirmFocus::Confirm => ConfirmFocus::Cancel,
                            ConfirmFocus::Cancel => ConfirmFocus::Confirm,
                        };
                    }
                }
                Key::Character(character)
                    if character.eq_ignore_ascii_case(&'r') || character == ' ' =>
                {
                    if let Some(pending) = self.confirmation.pending.as_mut()
                        && pending.options.has_key()
                    {
                        pending.remember = !pending.remember;
                    }
                }
                _ => {}
            }
            return KeyOutcome {
                handled: true,
                effects,
            };
        }

        if self.action_panel.open {
            return self.handle_action_panel_key(event, view);
        }

        if event.key == Key::Escape {
            let action = if !self.step_stack.is_empty() {
                PaletteAction::PopStep
            } else if self.root_scope.is_some() {
                PaletteAction::ExitRootScope
            } else {
                PaletteAction::Dismiss
            };
            return KeyOutcome {
                handled: true,
                effects: self.apply(action),
            };
        }

        if event.ctrl
            && let Key::Character(character) = event.key
        {
            if character.eq_ignore_ascii_case(&'g') {
                return KeyOutcome {
                    handled: true,
                    effects: vec![Effect::ToggleGameMode],
                };
            }
            if character.eq_ignore_ascii_case(&'k') {
                let mut effects = Vec::new();
                let has_selected = view.selected_item(self).is_some();
                let suppress_actions = self.current_step().is_some_and(|step| {
                    step.is_input_step() || step.is_slider_step() || step.is_form_step()
                });
                if has_selected && !view.action_items.is_empty() && !suppress_actions {
                    let target_item = view.selected_item(self).cloned().map(Arc::new);
                    effects.extend(self.apply(PaletteAction::OpenActionPanel {
                        items: view.action_items.to_vec(),
                    }));
                    if self.action_panel.open {
                        self.action_panel.target_item = target_item;
                    }
                }
                return KeyOutcome {
                    handled: true,
                    effects,
                };
            }
            if character == ',' {
                let at = self.at_mode();
                let root_ok = self.current_step().is_none() && at.at_raw.is_none();
                let has_settings_step = view
                    .commands
                    .iter()
                    .find(|command| command.id.as_str() == SETTINGS_COMMAND_ID)
                    .is_some_and(|command| command.has_root_step);
                if root_ok && has_settings_step {
                    return KeyOutcome {
                        handled: true,
                        effects: vec![Effect::OpenSettings],
                    };
                }
            }
            if character.eq_ignore_ascii_case(&'m') {
                let at = self.at_mode();
                let root_ok = self.current_step().is_none()
                    && !self.current_step().is_some_and(|step| step.is_input_step())
                    && at.at_raw.is_none();
                let has_mixer_step = view
                    .commands
                    .iter()
                    .find(|command| command.id.as_str() == VOLUME_MIXER_COMMAND_ID)
                    .is_some_and(|command| command.has_root_step);
                if root_ok && has_mixer_step {
                    return KeyOutcome {
                        handled: true,
                        effects: vec![Effect::OpenVolumeMixer],
                    };
                }
            }
        }

        if event.key == Key::Backspace {
            if self.query.is_empty() {
                let action = if !self.step_stack.is_empty() {
                    PaletteAction::PopStep
                } else if self.root_scope.is_some() {
                    PaletteAction::ExitRootScope
                } else {
                    PaletteAction::Dismiss
                };
                return KeyOutcome {
                    handled: true,
                    effects: self.apply(action),
                };
            }
            return KeyOutcome {
                handled: false,
                effects: Vec::new(),
            };
        }

        if let Some(step) = self.current_step().cloned()
            && let StepKind::Slider(spec) = &step.kind
            && matches!(
                event.key,
                Key::ArrowLeft | Key::ArrowDown | Key::ArrowRight | Key::ArrowUp
            )
        {
            let min = spec.min_or_default();
            let max = spec.max_or_default();
            let step_by = spec.step_or_default();
            let delta = if matches!(event.key, Key::ArrowRight | Key::ArrowUp) {
                step_by
            } else {
                -step_by
            };
            let next = (self.slider_value + delta).max(min).min(max);
            let effects = if next == self.slider_value {
                Vec::new()
            } else {
                self.apply(PaletteAction::SetSliderValue { value: next })
            };
            return KeyOutcome {
                handled: true,
                effects,
            };
        }

        let is_grid = self.current_step().is_some_and(|step| step.is_grid_step());
        let list_surface = self
            .current_step()
            .is_none_or(|step| !step.kind.suppresses_list_results());
        if event.key == Key::ArrowLeft && self.query.is_empty() && !is_grid {
            let effects = if !self.step_stack.is_empty() {
                self.apply(PaletteAction::PopStep)
            } else {
                Vec::new()
            };
            return KeyOutcome {
                handled: true,
                effects,
            };
        }
        if event.key == Key::ArrowRight && self.query.is_empty() && !is_grid {
            let selected = view.selected_item(self).cloned();
            let opened_submenu = match &selected {
                Some(item) => {
                    if self.current_step().is_some() {
                        item.is_folder
                    } else {
                        self.resolve_command_cloned(item.id.as_str(), view)
                            .is_some_and(|command| command.has_root_step)
                    }
                }
                None => false,
            };
            let mut effects = Vec::new();
            if let Some(item) = selected
                && opened_submenu
            {
                let selected_index = self.clamped_selection(view.visible_len());
                let _ = self.start_activation(item, selected_index, view, &mut effects);
            }
            return KeyOutcome {
                handled: opened_submenu,
                effects,
            };
        }

        match event.key {
            Key::ArrowDown => {
                let len = view.visible_len();
                let current = self.clamped_selection(len);
                let next = (current + 1).min(len.saturating_sub(1));
                let effects = self.apply(PaletteAction::SetSelection { index: next as i64 });
                KeyOutcome {
                    handled: true,
                    effects,
                }
            }
            Key::ArrowUp => {
                let len = view.visible_len();
                let current = self.clamped_selection(len);
                let next = current.saturating_sub(1);
                let effects = self.apply(PaletteAction::SetSelection { index: next as i64 });
                KeyOutcome {
                    handled: true,
                    effects,
                }
            }
            Key::PageDown if list_surface => {
                let len = view.visible_len();
                let current = self.clamped_selection(len);
                let next = paged_selection(
                    current,
                    len,
                    event.page_size.max(1),
                    event.grid_columns,
                    true,
                );
                let effects = self.apply(PaletteAction::SetSelection { index: next as i64 });
                KeyOutcome {
                    handled: true,
                    effects,
                }
            }
            Key::PageUp if list_surface => {
                let len = view.visible_len();
                let current = self.clamped_selection(len);
                let next = paged_selection(
                    current,
                    len,
                    event.page_size.max(1),
                    event.grid_columns,
                    false,
                );
                let effects = self.apply(PaletteAction::SetSelection { index: next as i64 });
                KeyOutcome {
                    handled: true,
                    effects,
                }
            }
            Key::Home if event.ctrl && list_surface => {
                let effects = self.apply(PaletteAction::SetSelection { index: 0 });
                KeyOutcome {
                    handled: true,
                    effects,
                }
            }
            Key::End if event.ctrl && list_surface => {
                let len = view.visible_len();
                let next = len.saturating_sub(1) as i64;
                let effects = self.apply(PaletteAction::SetSelection { index: next });
                KeyOutcome {
                    handled: true,
                    effects,
                }
            }
            Key::Enter => {
                let mut effects = Vec::new();
                if self
                    .current_step()
                    .is_some_and(|step| step.is_slider_step())
                {
                    effects.extend(self.apply(PaletteAction::PopStep));
                    return KeyOutcome {
                        handled: true,
                        effects,
                    };
                }
                if let Some(step) = self.current_step().cloned()
                    && step.is_input_step()
                    && step.capabilities.has_commit_query
                {
                    self.start_commit_query(&step, &mut effects);
                    return KeyOutcome {
                        handled: true,
                        effects,
                    };
                }
                let at = self.at_mode();
                if (at.calc_mode || at.time_mode)
                    && let Some(preview) = view.live_preview
                {
                    effects.push(Effect::CopyText {
                        text: preview.copy.clone(),
                    });
                    return KeyOutcome {
                        handled: true,
                        effects,
                    };
                }
                if let Some(item) = view.selected_item(self).cloned() {
                    let selected_index = self.clamped_selection(view.visible_len());
                    let _ = self.start_activation(item, selected_index, view, &mut effects);
                }
                KeyOutcome {
                    handled: true,
                    effects,
                }
            }
            _ => KeyOutcome {
                handled: false,
                effects: Vec::new(),
            },
        }
    }

    fn action_panel_target_id(&self, view: &PaletteView<'_>) -> Option<ItemId> {
        self.action_panel
            .target_item
            .as_ref()
            .map(|target| target.id.clone())
            .or_else(|| view.selected_item(self).map(|item| item.id.clone()))
    }

    fn handle_action_panel_key(&mut self, event: KeyEvent, view: &PaletteView<'_>) -> KeyOutcome {
        match event.key {
            Key::Escape => {
                if !self.action_panel.menu_stack.is_empty() {
                    self.apply(PaletteAction::PopActionSubmenu);
                } else {
                    self.close_action_panel();
                }
                KeyOutcome {
                    handled: true,
                    effects: Vec::new(),
                }
            }
            Key::ArrowLeft => {
                if !self.action_panel.menu_stack.is_empty() {
                    self.apply(PaletteAction::PopActionSubmenu);
                    KeyOutcome {
                        handled: true,
                        effects: Vec::new(),
                    }
                } else {
                    KeyOutcome {
                        handled: false,
                        effects: Vec::new(),
                    }
                }
            }
            Key::ArrowDown => {
                let menu_len = self.current_action_menu().len();
                let next = (self.action_panel.selected_index + 1).min(menu_len.saturating_sub(1));
                self.action_panel.selected_index = next;
                KeyOutcome {
                    handled: true,
                    effects: Vec::new(),
                }
            }
            Key::ArrowUp => {
                self.action_panel.selected_index =
                    self.action_panel.selected_index.saturating_sub(1);
                KeyOutcome {
                    handled: true,
                    effects: Vec::new(),
                }
            }
            Key::Enter | Key::ArrowRight => {
                let menu_len = self.current_action_menu().len();
                let index = self.effective_action_index();
                let mut effects = Vec::new();
                if menu_len > 0 {
                    let selected_item_id = self.action_panel_target_id(view);
                    effects.extend(self.apply(PaletteAction::ActivateAction {
                        index,
                        selected_item_id,
                    }));
                } else if matches!(event.key, Key::Enter) {
                    self.close_action_panel();
                }
                KeyOutcome {
                    handled: true,
                    effects,
                }
            }
            Key::Character(character) => {
                if let Some(digit) = character.to_digit(10) {
                    if digit >= 1 {
                        let index = digit as usize - 1;
                        let menu_len = self.current_action_menu().len();
                        if index < menu_len {
                            let selected_item_id = self.action_panel_target_id(view);
                            let effects = self.apply(PaletteAction::ActivateAction {
                                index,
                                selected_item_id,
                            });
                            return KeyOutcome {
                                handled: true,
                                effects,
                            };
                        }
                    }
                    return KeyOutcome {
                        handled: false,
                        effects: Vec::new(),
                    };
                }
                if character.is_ascii_alphabetic() {
                    let lower = character.to_ascii_lowercase().to_string();
                    let found = self.current_action_menu().iter().position(|action| {
                        action
                            .shortcut
                            .as_ref()
                            .is_some_and(|shortcut| shortcut.to_lowercase() == lower)
                    });
                    if let Some(index) = found {
                        let selected_item_id = self.action_panel_target_id(view);
                        let effects = self.apply(PaletteAction::ActivateAction {
                            index,
                            selected_item_id,
                        });
                        return KeyOutcome {
                            handled: true,
                            effects,
                        };
                    }
                }
                KeyOutcome {
                    handled: false,
                    effects: Vec::new(),
                }
            }
            _ => KeyOutcome {
                handled: false,
                effects: Vec::new(),
            },
        }
    }
}

/// Apply a step result exactly like `applyStepResult`. Callers choose whether
/// same-id replacements preserve query/selection (handleSelect does; input
/// commit and form submit do not, matching Palette.tsx).
pub fn apply_step_result(
    state: &mut PaletteState,
    result: StepResult,
    preserve_selection_on_replace: bool,
) -> Vec<Effect> {
    let action = match result {
        StepResult::Done => PaletteAction::Dismiss,
        StepResult::Push(step) => PaletteAction::PushStep { step },
        StepResult::Replace(step) => PaletteAction::ReplaceStep {
            step,
            preserve_selection: preserve_selection_on_replace,
        },
        StepResult::Pop => PaletteAction::PopStep,
        StepResult::Stay => return Vec::new(),
    };
    state.apply(action)
}

/// Baseline `result.type === 'replace' && result.step.id === currentStep.id`.
pub fn preserve_selection_on_same_id_replace(
    current_step: Option<&Step>,
    result: &StepResult,
) -> bool {
    matches!(result, StepResult::Replace(step) if current_step.is_some_and(|current| current.id == step.id))
}

fn paged_selection(
    current: usize,
    len: usize,
    page_size: usize,
    grid_columns: usize,
    forward: bool,
) -> usize {
    if len == 0 {
        return 0;
    }
    if grid_columns <= 1 {
        return if forward {
            current.saturating_add(page_size).min(len.saturating_sub(1))
        } else {
            current.saturating_sub(page_size)
        };
    }
    let columns = grid_columns;
    let row = current / columns;
    let column = current % columns;
    let last_row = (len - 1) / columns;
    let page_rows = (page_size / columns).max(1);
    let target_row = if forward {
        row.saturating_add(page_rows).min(last_row)
    } else {
        row.saturating_sub(page_rows)
    };
    (target_row * columns + column).min(len - 1)
}

// ── Keyboard / view protocol ────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Escape,
    Enter,
    Backspace,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    PageUp,
    PageDown,
    Home,
    End,
    Tab,
    Character(char),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    pub key: Key,
    pub ctrl: bool,
    /// Number of rows/items moved by `PageUp`/`PageDown`.
    pub page_size: usize,
    /// Grid column count for column-preserving grid paging; 0 or 1 for lists.
    pub grid_columns: usize,
}

impl KeyEvent {
    pub fn new(key: Key) -> Self {
        Self {
            key,
            ctrl: false,
            page_size: 1,
            grid_columns: 0,
        }
    }

    pub fn ctrl(key: Key) -> Self {
        Self {
            key,
            ctrl: true,
            page_size: 1,
            grid_columns: 0,
        }
    }

    pub fn page(key: Key, page_size: usize) -> Self {
        Self {
            key,
            ctrl: false,
            page_size: page_size.max(1),
            grid_columns: 0,
        }
    }

    pub fn grid_page(key: Key, page_size: usize, columns: usize) -> Self {
        Self {
            key,
            ctrl: false,
            page_size: page_size.max(1),
            grid_columns: columns.max(2),
        }
    }
}

#[derive(Clone, Copy)]
pub struct PaletteView<'a> {
    visible_items: &'a [PaletteItem],
    visible_len: usize,
    visible_item: Option<&'a dyn Fn(usize) -> Option<&'a PaletteItem>>,
    pub action_items: &'a [ActionItem],
    pub commands: &'a [Command],
    /// Provider commands the shown view model was computed from. `None`
    /// falls back to the current state snapshot for non-key callers.
    pub provider_commands: Option<&'a [Arc<Command>]>,
    pub live_preview: Option<&'a LivePreview>,
}

impl fmt::Debug for PaletteView<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PaletteView")
            .field("visible_items", &self.visible_len())
            .field("action_items", &self.action_items.len())
            .field("commands", &self.commands.len())
            .field(
                "provider_commands",
                &self.provider_commands.map(|commands| commands.len()),
            )
            .field("live_preview", &self.live_preview.is_some())
            .finish()
    }
}

impl<'a> PaletteView<'a> {
    pub fn new(
        visible_items: &'a [PaletteItem],
        action_items: &'a [ActionItem],
        commands: &'a [Command],
    ) -> Self {
        Self {
            visible_items,
            visible_len: visible_items.len(),
            visible_item: None,
            action_items,
            commands,
            provider_commands: None,
            live_preview: None,
        }
    }

    /// Borrow visible rows without cloning their items, for example from a
    /// cached view-model row slice.
    pub fn from_row_items(
        visible_len: usize,
        visible_item: &'a dyn Fn(usize) -> Option<&'a PaletteItem>,
        action_items: &'a [ActionItem],
        commands: &'a [Command],
    ) -> Self {
        Self {
            visible_items: &[],
            visible_len,
            visible_item: Some(visible_item),
            action_items,
            commands,
            provider_commands: None,
            live_preview: None,
        }
    }

    pub fn with_provider_commands(mut self, commands: &'a [Arc<Command>]) -> Self {
        self.provider_commands = Some(commands);
        self
    }

    pub fn with_live_preview(mut self, preview: &'a LivePreview) -> Self {
        self.live_preview = Some(preview);
        self
    }

    pub fn visible_len(&self) -> usize {
        self.visible_len
    }

    pub fn visible_item(&self, index: usize) -> Option<&'a PaletteItem> {
        match self.visible_item {
            Some(source) => source(index),
            None => self.visible_items.get(index),
        }
    }

    pub fn selected_item(&self, state: &PaletteState) -> Option<&'a PaletteItem> {
        self.visible_item(state.clamped_selection(self.visible_len))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct KeyOutcome {
    /// Whether the palette consumed/prevented default for the key.
    pub handled: bool,
    pub effects: Vec<Effect>,
}

/// JavaScript `encodeURIComponent` equivalent for generated search URLs.
pub fn encode_uri_component(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(value.len());
    for &byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            encoded.push(byte as char);
        } else {
            encoded.push('%');
            encoded.push(HEX[(byte >> 4) as usize] as char);
            encoded.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    encoded
}

// ── Tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn step(id: &str) -> Step {
        Step::new(id, id, "", StepKind::List)
    }

    fn loadable_step(id: &str) -> Step {
        let mut step = step(id);
        step.capabilities.has_load = true;
        step
    }

    fn input_step(id: &str, commits: bool) -> Step {
        let mut step = Step::new(id, id, "Type...", StepKind::Input);
        step.capabilities.has_commit_query = commits;
        step
    }

    fn item(id: &str, label: &str) -> PaletteItem {
        PaletteItem::new(id, label, "script")
    }

    fn command(id: &str) -> Command {
        Command::new(id, id, "script")
    }

    fn mk_view<'a>(
        items: &'a [PaletteItem],
        actions: &'a [ActionItem],
        commands: &'a [Command],
    ) -> PaletteView<'a> {
        PaletteView::new(items, actions, commands)
    }

    fn step_load_request(effects: &[Effect]) -> RequestId {
        effects
            .iter()
            .find_map(|effect| match effect {
                Effect::LoadStepItems { request, .. } => Some(*request),
                _ => None,
            })
            .expect("LoadStepItems effect")
    }

    fn folder_load_request(effects: &[Effect]) -> RequestId {
        effects
            .iter()
            .find_map(|effect| match effect {
                Effect::LoadFolderItems { request, .. } => Some(*request),
                _ => None,
            })
            .expect("LoadFolderItems effect")
    }

    fn find_request(effects: &[Effect]) -> RequestId {
        effects
            .iter()
            .find_map(|effect| match effect {
                Effect::LoadGlobalFiles { request, .. } => Some(*request),
                _ => None,
            })
            .expect("LoadGlobalFiles effect")
    }

    fn provider_request(effects: &[Effect]) -> RequestId {
        effects
            .iter()
            .find_map(|effect| match effect {
                Effect::SearchProviders { request, .. } => Some(*request),
                _ => None,
            })
            .expect("SearchProviders effect")
    }

    fn operation_request(effects: &[Effect]) -> RequestId {
        effects
            .iter()
            .find_map(|effect| match effect {
                Effect::SelectStepItem { request, .. }
                | Effect::CommitQuery { request, .. }
                | Effect::RunCommandAction { request, .. }
                | Effect::OpenUrl { request, .. }
                | Effect::OpenFile { request, .. } => Some(*request),
                _ => None,
            })
            .expect("operation request effect")
    }

    fn has_cancel(effects: &[Effect], request: RequestId, lane: RequestLane) -> bool {
        effects.iter().any(|effect| {
            matches!(
                effect,
                Effect::CancelRequest {
                    request: r,
                    lane: l
                } if *r == request && *l == lane
            )
        })
    }

    // ── Baseline paletteReducer.test.ts regressions ─────────────────────────

    #[test]
    fn selection_sets_pointer_and_keyboard_absolutely() {
        let mut state = initial_state();
        state.selected_index = 12;
        state.apply(PaletteAction::SetSelection { index: 2 });
        assert_eq!(state.selected_index, 2);
        let clamped = state.clamped_selection(100);
        assert_eq!(clamped, 2);
    }

    #[test]
    fn clamps_stale_selection_after_list_shrinks() {
        assert_eq!(clamp_selection_index(12, 3), 2);
        assert_eq!(clamp_selection_index(12, 0), 0);
        assert_eq!(clamp_selection_index(-1, 3), 0);
    }

    #[test]
    fn clamp_is_applied_to_current_result_selection_and_enter() {
        let mut state = initial_state();
        state.step_stack.push(step("s"));
        state.step_instances.push(StepInstanceId::new(1));
        state.selected_index = 12;
        let items = [item("a", "A"), item("b", "B"), item("c", "C")];
        assert_eq!(state.clamped_selection(items.len()), 2);
        assert_eq!(
            state.selected_item(&items).map(|i| i.id.as_str()),
            Some("c")
        );

        let view = mk_view(&items, &[], &[]);
        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &view);
        assert!(outcome.handled);
        let snapshot = outcome
            .effects
            .iter()
            .find_map(|effect| match effect {
                Effect::SelectStepItem {
                    snapshot, item_id, ..
                } => Some((snapshot.clone(), item_id.clone())),
                _ => None,
            })
            .expect("step select");
        assert_eq!(snapshot.1.as_str(), "c");
        assert_eq!(snapshot.0.selected_index, 2);

        state.apply(PaletteAction::ReconcileSelection { visible_len: 3 });
        assert_eq!(state.selected_index, 2);
    }

    #[test]
    fn initial_state_matches_baseline_shape() {
        let state = initial_state();
        assert_eq!(state.query, "");
        assert!(state.step_stack.is_empty());
        assert!(state.selection_stack.is_empty());
        assert_eq!(state.item_cache.len(), 1);
        assert!(state.cached_items(&CacheKey::Root).is_empty());
        assert_eq!(state.selected_index, 0);
        assert!(!state.loading);
        assert_eq!(state.error, None);
    }

    #[test]
    fn baseline_reducer_actions_transition_state() {
        let mut state = initial_state();
        state.apply(PaletteAction::SetError {
            error: Some("boom".into()),
        });
        state.apply(PaletteAction::SetQuery {
            query: "abc".into(),
        });
        assert_eq!(state.query, "abc");
        assert_eq!(state.selected_index, 0);
        assert_eq!(state.error, None);

        state.apply(PaletteAction::SetSelection { index: 5 });
        state.apply(PaletteAction::SetItems {
            target: CacheKey::RootFlat,
            items: vec![item("a", "A"), item("b", "B")],
            preserve_selection: true,
        });
        assert_eq!(state.selected_index, 5);
        assert!(!state.loading);
        assert_eq!(state.cached_items(&CacheKey::RootFlat).len(), 2);

        state.apply(PaletteAction::SetItems {
            target: CacheKey::RootFlat,
            items: vec![item("a", "A")],
            preserve_selection: false,
        });
        assert_eq!(state.selected_index, 0);

        state.apply(PaletteAction::SetLoading { loading: true });
        state.apply(PaletteAction::SetError {
            error: Some("bad".into()),
        });
        assert!(!state.loading);
        assert_eq!(state.error.as_deref(), Some("bad"));
        state.apply(PaletteAction::SetLoading { loading: true });
        assert!(state.loading);
        assert_eq!(state.error, None);
    }

    #[test]
    fn push_pop_replace_preserve_and_restore_selection() {
        let mut state = initial_state();
        state.apply(PaletteAction::SetQuery {
            query: "root query".into(),
        });
        state.apply(PaletteAction::SetSelection { index: 4 });

        let effects = state.apply(PaletteAction::PushStep { step: step("s1") });
        // Leaving root non-@ query cancels in-flight root lane requests.
        assert!(effects.iter().all(|effect| matches!(
            effect,
            Effect::CancelRequest {
                lane: RequestLane::ProviderSearch | RequestLane::InlineFiles,
                ..
            }
        )));
        assert_eq!(state.step_stack.len(), 1);
        assert_eq!(state.step_instances.len(), 1);
        assert_eq!(state.query, "");
        assert_eq!(state.selected_index, 0);
        assert_eq!(
            state.selection_stack,
            vec![SelectionSnapshot {
                query: "root query".into(),
                selected_index: 4
            }]
        );

        state.apply(PaletteAction::SetQuery {
            query: "step query".into(),
        });
        state.apply(PaletteAction::SetSelection { index: 2 });
        state.apply(PaletteAction::ReplaceStep {
            step: step("s1"),
            preserve_selection: true,
        });
        assert_eq!(state.query, "step query");
        assert_eq!(state.selected_index, 2);
        assert_eq!(state.step_stack.len(), 1);
        assert_ne!(state.step_instances[0], StepInstanceId::new(1));

        state.apply(PaletteAction::ReplaceStep {
            step: step("s2"),
            preserve_selection: false,
        });
        assert_eq!(state.query, "");
        assert_eq!(state.selected_index, 0);
        assert_eq!(state.step_stack[0].id.as_str(), "s2");

        state.apply(PaletteAction::PopStep);
        assert!(state.step_stack.is_empty());
        assert_eq!(state.query, "root query");
        assert_eq!(state.selected_index, 4);
        assert_eq!(state.error, None);
    }

    #[test]
    fn replace_on_empty_stack_creates_step_without_selection_snapshot() {
        let mut state = initial_state();
        state.apply(PaletteAction::ReplaceStep {
            step: step("s"),
            preserve_selection: true,
        });
        assert_eq!(state.step_stack.len(), 1);
        assert!(state.selection_stack.is_empty());
        state.apply(PaletteAction::PopStep);
        assert!(state.step_stack.is_empty());
        assert_eq!(state.query, "");
        assert_eq!(state.selected_index, 0);
    }

    // ── Baseline paletteItems.test.ts regressions ───────────────────────────

    #[test]
    fn surfaces_search_only_commands_once_pinned_to_root() {
        let monitor_switch = Command {
            folder_name: Some("System".into()),
            search_only: true,
            ..command("x")
        };
        assert!(!is_shown_at_root(&monitor_switch, None));
        let show = CommandOverride {
            show_at_root: Some(true),
            ..Default::default()
        };
        assert!(is_shown_at_root(&monitor_switch, Some(&show)));
        let search_only = Command {
            search_only: true,
            ..command("x")
        };
        assert!(is_shown_at_root(&search_only, Some(&show)));
    }

    #[test]
    fn surfaces_folder_tagged_commands_only_when_shown_at_root() {
        let app = Command {
            folder_name: Some("Apps".into()),
            ..command("x")
        };
        assert!(!is_shown_at_root(&app, None));
        let show = CommandOverride {
            show_at_root: Some(true),
            ..Default::default()
        };
        assert!(is_shown_at_root(&app, Some(&show)));
        let hide = CommandOverride {
            show_at_root: Some(false),
            ..Default::default()
        };
        assert!(!is_shown_at_root(&app, Some(&hide)));
    }

    #[test]
    fn only_offers_show_in_root_toggle_where_it_changes_something() {
        let tools = Command {
            folder_name: Some("Tools".into()),
            ..command("x")
        };
        assert!(can_toggle_show_at_root(&tools));
        let search_only = Command {
            search_only: true,
            ..command("x")
        };
        assert!(can_toggle_show_at_root(&search_only));
        let script = Command {
            source: Some(CommandSource::Script),
            ..command("x")
        };
        assert!(!can_toggle_show_at_root(&script));
        assert!(is_shown_at_root(&script, None));
        let folder = Command {
            is_folder: true,
            folder_name: Some("Tools".into()),
            search_only: true,
            ..command("x")
        };
        assert!(!can_toggle_show_at_root(&folder));
        assert!(!is_shown_at_root(&folder, None));
        let empty_folder_name = Command {
            folder_name: Some(String::new()),
            ..command("x")
        };
        assert!(!can_toggle_show_at_root(&empty_folder_name));
    }

    #[test]
    fn command_to_item_and_flat_variants_match_baseline() {
        let plain = Command {
            description: Some("desc".into()),
            ..command("cmd:plain")
        };
        let converted = command_to_item(&plain);
        assert_eq!(converted.id.as_str(), "cmd:plain");
        assert_eq!(converted.sublabel.as_deref(), Some("desc"));
        assert_eq!(converted.search_text, None);
        assert_eq!(converted.data, ItemPayload::Text("cmd:plain".into()));
        assert_eq!(converted.source, None);

        let folder = Command {
            is_folder: true,
            description: Some("ignored sublabel".into()),
            ..command("cmd:folder")
        };
        assert_eq!(command_to_item(&folder).sublabel, None);

        let rich = Command {
            label: "Rich".into(),
            description: Some("Description".into()),
            keywords: vec!["k1".into(), String::new(), "k2".into()],
            aliases: vec!["a1".into()],
            data: Some(ItemPayload::Text("payload".into())),
            source: Some(CommandSource::Bookmark),
            action_label: Some("Open".into()),
            ..command("cmd:rich")
        };
        let rich_item = command_to_item(&rich);
        assert_eq!(
            rich_item.search_text.as_deref(),
            Some("Rich Description k1 k2 a1")
        );
        assert_eq!(rich_item.data, ItemPayload::Text("payload".into()));
        assert_eq!(rich_item.source, Some(CommandSource::Bookmark));
        assert_eq!(rich_item.action_label.as_deref(), Some("Open"));

        let flat_cmd = Command {
            folder_name: Some("Scripts".into()),
            description: Some("desc".into()),
            ..command("cmd:flat")
        };
        let flat = commands_to_flat_items(&[flat_cmd]);
        assert_eq!(flat[0].sublabel.as_deref(), Some("Scripts"));
        assert_eq!(
            flat[0].search_text.as_deref(),
            Some("Scripts cmd:flat desc")
        );

        assert_eq!(
            search_text_for(&plain, Some("Prefix")).as_deref(),
            Some("Prefix cmd:plain desc")
        );
        assert_eq!(search_text_for(&plain, Some("")).as_deref(), None);
    }

    #[test]
    fn build_fallback_items_matches_baseline_rows() {
        assert!(build_fallback_items("   ").is_empty());
        let items = build_fallback_items("  rust  ");
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].id.as_str(), "fallback:web");
        assert_eq!(items[0].label, "Search the web for “rust”");
        assert_eq!(items[0].icon, "search");
        assert_eq!(items[0].source, Some(CommandSource::Builtin));
        assert_eq!(
            items[0].data,
            ItemPayload::Fallback {
                kind: FallbackKind::Web,
                query: "rust".into()
            }
        );
        assert_eq!(items[0].action_label.as_deref(), Some("Open"));
        assert_eq!(items[1].id.as_str(), "fallback:files");
        assert_eq!(items[1].label, "Search files for “rust”");
        assert_eq!(items[1].icon, "folder");
        assert_eq!(items[1].action_label.as_deref(), Some("Search"));
        assert_eq!(items[2].id.as_str(), "fallback:github");
        assert_eq!(items[2].label, "Search GitHub for “rust”");
        assert_eq!(items[2].source, Some(CommandSource::Builtin));
    }

    // ── Query prefix modes ──────────────────────────────────────────────────

    #[test]
    fn parses_only_exact_legacy_at_tokens_followed_by_space() {
        for ordinary in [
            "@",
            "@f",
            "@fi",
            "@find",
            "@findx ",
            "@team",
            "@find.report",
        ] {
            let mode = parse_at_query(ordinary, false);
            assert_eq!(mode.at_raw, None, "{ordinary:?}");
            assert_eq!(mode.at_token, None, "{ordinary:?}");
            assert!(!mode.at_complete, "{ordinary:?}");
            assert!(!mode.find_mode, "{ordinary:?}");
            assert!(!mode.folder_mode, "{ordinary:?}");
            assert!(!mode.web_mode, "{ordinary:?}");
            assert!(!mode.calc_mode, "{ordinary:?}");
            assert!(!mode.time_mode, "{ordinary:?}");
        }
        assert_eq!(parse_at_query("alice@example.com", false).at_raw, None);

        let find = parse_at_query("@find  a b ", false);
        assert!(find.at_complete);
        assert!(find.find_mode);
        assert_eq!(find.find_query, "a b ");

        let upper = parse_at_query("@FIND x", false);
        assert!(upper.find_mode);
        assert_eq!(upper.find_query, "x");

        let folder = parse_at_query("@search  foo", false);
        assert!(folder.folder_mode);
        assert_eq!(folder.folder_query, "foo");

        let web = parse_at_query("@web  foo ", false);
        assert!(web.web_mode);
        assert_eq!(web.web_query, "foo");

        let calc = parse_at_query("@calc  1+2 ", false);
        assert!(calc.calc_mode);
        assert_eq!(calc.calc_query, "1+2");

        let time = parse_at_query("@time 4pm bst to est", false);
        assert!(time.time_mode);
        assert_eq!(time.time_query, "4pm bst to est");

        let hidden_in_step = parse_at_query("@find x", true);
        assert_eq!(hidden_in_step.at_raw, None);
        assert_eq!(hidden_in_step.at_token, None);
        assert!(!hidden_in_step.find_mode);

        let not_at = parse_at_query("hello @find x", false);
        assert_eq!(not_at.at_raw, None);
    }

    #[test]
    fn js_whitespace_trimming_matches_reference_queries() {
        let fallback = build_fallback_items("\u{feff}  hello\u{00a0}");
        assert_eq!(fallback.len(), 3);
        assert_eq!(fallback[0].label, "Search the web for “hello”");
        assert_eq!(fallback[1].label, "Search files for “hello”");
        assert_eq!(fallback[2].label, "Search GitHub for “hello”");
        assert!(build_fallback_items("\u{feff} \u{3000}").is_empty());

        let web = parse_at_query("@web \u{feff}hi\u{00a0}", false);
        assert_eq!(web.web_query, "hi");
        let calc = parse_at_query("@calc \u{3000}1+2\u{2028}", false);
        assert_eq!(calc.calc_query, "1+2");
        let find = parse_at_query("@find \u{feff} report", false);
        assert_eq!(find.find_query, "report");
        let folder = parse_at_query("@search \u{3000} abc", false);
        assert_eq!(folder.folder_query, "abc");
        // U+0085 is not ECMAScript whitespace.
        let nel = parse_at_query("@web \u{0085}x", false);
        assert_eq!(nel.web_query, "\u{0085}x");
    }

    #[test]
    fn matched_items_shaping_and_ranking_boundary() {
        let raw = vec![item("a", "A"), item("b", "B")];
        let provider = vec![
            Command {
                id: "a".into(),
                label: "Provider duplicate".into(),
                icon: "bolt".into(),
                ..Command::default()
            },
            Command {
                id: "p".into(),
                label: "Provider".into(),
                icon: "bolt".into(),
                ..Command::default()
            },
        ];

        let input = Step::new("in", "In", "", StepKind::Input);
        assert_eq!(
            resolve_matched_items(
                &parse_at_query("q", false),
                Some(&input),
                &raw,
                "q",
                &provider
            ),
            MatchedItems::Empty
        );
        let slider = Step::new("sl", "Sl", "", StepKind::Slider(SliderSpec::default()));
        assert_eq!(
            resolve_matched_items(
                &parse_at_query("q", false),
                Some(&slider),
                &raw,
                "q",
                &provider
            ),
            MatchedItems::Empty
        );
        let form = Step::new(
            "fo",
            "Fo",
            "",
            StepKind::Form {
                fields: vec![],
                submit_label: None,
                can_submit: true,
            },
        );
        assert_eq!(
            resolve_matched_items(
                &parse_at_query("q", false),
                Some(&form),
                &raw,
                "q",
                &provider
            ),
            MatchedItems::Empty
        );
        let mixer = Step::new("vm", "VM", "", StepKind::VolumeMixer);
        assert_eq!(
            resolve_matched_items(
                &parse_at_query("q", false),
                Some(&mixer),
                &raw,
                "q",
                &provider
            ),
            MatchedItems::Empty
        );

        // Non-legacy '@' text is ordinary literal root search (no suggestion
        // rows) and delegates to the normal ranker.
        for literal in ["@", "@f", "@team"] {
            match resolve_matched_items(
                &parse_at_query(literal, false),
                None,
                &raw,
                literal,
                &provider,
            ) {
                MatchedItems::RankRoot { query, candidates } => {
                    assert_eq!(query, literal);
                    // Duplicate id "a" from raw/provider is merged once.
                    assert_eq!(candidates.len(), 3);
                }
                other => panic!("expected literal root ranking for {literal:?}, got {other:?}"),
            }
        }

        // @web row / empty.
        let web = resolve_matched_items(
            &parse_at_query("@web rust", false),
            None,
            &raw,
            "@web rust",
            &provider,
        );
        match web {
            MatchedItems::Items(items) => {
                assert_eq!(items.len(), 1);
                assert_eq!(items[0].id.as_str(), "web:rust");
                assert_eq!(items[0].label, "Search the web for \"rust\"");
                assert_eq!(items[0].sublabel.as_deref(), Some("Opens your browser"));
                assert_eq!(items[0].data, ItemPayload::WebQuery("rust".into()));
            }
            other => panic!("expected web row, got {other:?}"),
        }
        assert_eq!(
            resolve_matched_items(
                &parse_at_query("@web  ", false),
                None,
                &raw,
                "@web  ",
                &provider
            ),
            MatchedItems::Empty
        );

        // @calc/@time have no rows.
        assert_eq!(
            resolve_matched_items(
                &parse_at_query("@calc 1+1", false),
                None,
                &raw,
                "@calc 1+1",
                &provider
            ),
            MatchedItems::Empty
        );
        assert_eq!(
            resolve_matched_items(
                &parse_at_query("@time 4pm bst to est", false),
                None,
                &raw,
                "@time 4pm bst to est",
                &provider
            ),
            MatchedItems::Empty
        );

        // @find passes pre-ranked items through.
        assert_eq!(
            resolve_matched_items(
                &parse_at_query("@find x", false),
                None,
                &raw,
                "@find x",
                &provider
            ),
            MatchedItems::Items(raw.clone())
        );

        // Step and folder mode delegate to ranking with the right query.
        let list = step("list");
        assert_eq!(
            resolve_matched_items(
                &parse_at_query("ignored", false),
                Some(&list),
                &raw,
                "my query",
                &provider
            ),
            MatchedItems::FilterStep {
                query: "my query".into()
            }
        );
        assert_eq!(
            resolve_matched_items(
                &parse_at_query("@search  foo  ", false),
                None,
                &raw,
                "@search  foo  ",
                &provider
            ),
            MatchedItems::FilterStep {
                query: "foo  ".into()
            }
        );

        // Root query merges raw + provider commands, dedupes by stable id.
        match resolve_matched_items(&parse_at_query("q", false), None, &raw, "q", &provider) {
            MatchedItems::RankRoot { query, candidates } => {
                assert_eq!(query, "q");
                let ids: Vec<_> = candidates.iter().map(|i| i.id.as_str()).collect();
                assert_eq!(ids, vec!["a", "b", "p"]);
                assert_eq!(candidates[2].label, "Provider");
                assert_eq!(candidates[2].data, ItemPayload::Text("p".into()));
            }
            other => panic!("expected root ranking handoff, got {other:?}"),
        }

        // Root browse passes raw items through.
        assert_eq!(
            resolve_matched_items(&parse_at_query("", false), None, &raw, "", &provider),
            MatchedItems::Items(raw.clone())
        );

        // Fallback substituted only when ranking yields no rows.
        let ranked = vec![item("ranked", "Ranked")];
        assert_eq!(root_results_or_fallback("query", ranked.clone()), ranked);
        assert_eq!(
            root_results_or_fallback("  rust ", vec![]),
            build_fallback_items("rust")
        );
    }

    #[test]
    fn visible_slice_caps_at_fifty() {
        let matched: Vec<_> = (0..60).map(|i| item(&format!("i{i}"), "x")).collect();
        let visible = visible_slice(&matched);
        assert_eq!(visible.len(), 50);
        assert_eq!(visible[49].id.as_str(), "i49");
    }

    // ── Request identities / stale protection ───────────────────────────────

    #[test]
    fn step_load_staleness_and_same_id_reopen_are_guarded() {
        let mut state = initial_state();
        let effects = state.apply(PaletteAction::PushStep {
            step: loadable_step("a"),
        });
        let r1 = step_load_request(&effects);
        assert!(state.loading);
        let a_instance = state.current_step_instance().unwrap();

        // Replace with the same step id: new instance + request, old cancelled.
        let effects = state.apply(PaletteAction::ReplaceStep {
            step: loadable_step("a"),
            preserve_selection: true,
        });
        let r2 = step_load_request(&effects);
        assert!(has_cancel(&effects, r1, RequestLane::StepLoad));
        assert_ne!(r1, r2);
        assert_ne!(state.current_step_instance(), Some(a_instance));
        assert!(state.loading);

        // Late success/error from r1 cannot write items/error/loading.
        let stale_success = state.apply(PaletteAction::CompleteStepLoad {
            request: r1,
            result: Ok(vec![item("old", "Old")]),
        });
        assert!(stale_success.is_empty());
        assert!(
            !state
                .item_cache
                .contains_key(&CacheKey::Step(StepId::from("a")))
        );
        assert!(state.loading);
        let stale_error = state.apply(PaletteAction::CompleteStepLoad {
            request: r1,
            result: Err("old error".into()),
        });
        assert!(stale_error.is_empty());
        assert_eq!(state.error, None);
        assert!(state.loading);

        // Current request resolves and preserves selection.
        state.selected_index = 1;
        let effects = state.apply(PaletteAction::CompleteStepLoad {
            request: r2,
            result: Ok(vec![item("new", "New"), item("new2", "New2")]),
        });
        assert!(effects.is_empty());
        assert!(!state.loading);
        assert_eq!(
            state.cached_items(&CacheKey::Step(StepId::from("a"))).len(),
            2
        );
        assert_eq!(state.selected_index, 1);
        // Duplicate completion is ignored.
        let effects = state.apply(PaletteAction::CompleteStepLoad {
            request: r2,
            result: Err("duplicate".into()),
        });
        assert!(effects.is_empty());
        assert_eq!(state.error, None);
    }

    #[test]
    fn step_error_is_lane_owned_and_cleared_by_new_load() {
        let mut state = initial_state();
        let effects = state.apply(PaletteAction::PushStep {
            step: loadable_step("a"),
        });
        let r1 = step_load_request(&effects);
        state.apply(PaletteAction::CompleteStepLoad {
            request: r1,
            result: Err("failed".into()),
        });
        assert_eq!(state.error.as_deref(), Some("failed"));
        assert!(!state.loading);

        let effects = state.apply(PaletteAction::ReloadStep);
        let r2 = step_load_request(&effects);
        assert_ne!(r1, r2);
        assert!(state.loading);
        assert_eq!(state.error, None);
        state.apply(PaletteAction::CompleteStepLoad {
            request: r2,
            result: Ok(vec![item("x", "X")]),
        });
        assert!(!state.loading);
        assert_eq!(state.error, None);
        // Stale failure from r1 after success is ignored.
        state.apply(PaletteAction::CompleteStepLoad {
            request: r1,
            result: Err("late".into()),
        });
        assert_eq!(state.error, None);
    }

    #[test]
    fn step_exit_and_load_cancellation_on_pop_and_reset() {
        let mut state = initial_state();
        let mut a = loadable_step("a");
        a.capabilities.has_on_exit = true;
        let effects = state.apply(PaletteAction::PushStep { step: a.clone() });
        let r1 = step_load_request(&effects);
        let inst_a = state.current_step_instance().unwrap();

        let mut b = loadable_step("b");
        b.capabilities.has_on_exit = true;
        let effects = state.apply(PaletteAction::PushStep { step: b });
        let r2 = step_load_request(&effects);
        assert!(has_cancel(&effects, r1, RequestLane::StepLoad));
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::StepExited {
                step_id,
                step_instance
            } if step_id.as_str() == "a" && *step_instance == inst_a
        )));

        // Popping B restores A and re-runs A's load effect (baseline behavior).
        let effects = state.apply(PaletteAction::PopStep);
        let r3 = step_load_request(&effects);
        assert!(has_cancel(&effects, r2, RequestLane::StepLoad));
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::StepExited { step_id, .. } if step_id.as_str() == "b"
        )));
        assert!(state.loading);
        let inst_a_again = state.current_step_instance().unwrap();
        assert_eq!(inst_a_again, inst_a);
        assert_ne!(r3, r1);

        // Old request cannot complete the reopened same step.
        state.apply(PaletteAction::CompleteStepLoad {
            request: r1,
            result: Ok(vec![item("stale", "Stale")]),
        });
        assert!(
            !state
                .item_cache
                .contains_key(&CacheKey::Step(StepId::from("a")))
        );
        assert!(state.loading);

        // Reset/dismiss cancels current load and emits onExit.
        let effects = state.apply(PaletteAction::Dismiss);
        assert!(has_cancel(&effects, r3, RequestLane::StepLoad));
        assert!(effects.iter().any(|e| matches!(e, Effect::HidePalette)));
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::StepExited { step_id, .. } if step_id.as_str() == "a"
        )));
        assert!(!state.loading);
        // Late completion after dismiss is ignored.
        state.apply(PaletteAction::CompleteStepLoad {
            request: r3,
            result: Err("late".into()),
        });
        assert_eq!(state.error, None);
    }

    #[test]
    fn folder_load_is_cached_cancelled_and_reset_on_show() {
        let mut state = initial_state();
        let effects = state.apply(PaletteAction::SetQuery {
            query: "@search ".into(),
        });
        let f1 = folder_load_request(&effects);
        assert!(state.loading);
        assert_eq!(state.error, None);

        // Typing within folder mode does not refetch or cancel.
        let effects = state.apply(PaletteAction::SetQuery {
            query: "@search foo".into(),
        });
        assert!(effects.is_empty());
        assert!(state.loading);

        state.apply(PaletteAction::CompleteFolderLoad {
            request: f1,
            result: Ok(vec![item("file:a", "A")]),
        });
        assert!(!state.loading);
        assert_eq!(state.cached_items(&CacheKey::Folder).len(), 1);
        assert_eq!(state.selected_index, 0);
        // Duplicate ignored.
        state.apply(PaletteAction::CompleteFolderLoad {
            request: f1,
            result: Err("dup".into()),
        });
        assert_eq!(state.error, None);

        // Leave and re-enter: cached result prevents a new request.
        state.apply(PaletteAction::SetQuery {
            query: "other".into(),
        });
        assert_eq!(state.error, None);
        let effects = state.apply(PaletteAction::SetQuery {
            query: "@search ".into(),
        });
        // Only root-lane cancellations from the intermediate query; no new load.
        assert!(effects.iter().all(|effect| matches!(
            effect,
            Effect::CancelRequest {
                lane: RequestLane::ProviderSearch | RequestLane::InlineFiles,
                ..
            }
        )));
        assert!(!state.loading);
        assert_eq!(state.cached_items(&CacheKey::Folder).len(), 1);

        // Palette show clears cache/token; old late completion is dropped.
        let effects = state.apply(PaletteAction::PaletteShown);
        assert!(effects.is_empty());
        assert!(state.cached_items(&CacheKey::Folder).is_empty());
        assert!(!state.folder_loaded);

        // Leave/re-enter folder mode starts a fresh request.
        state.apply(PaletteAction::SetQuery {
            query: "other".into(),
        });
        let effects = state.apply(PaletteAction::SetQuery {
            query: "@search ".into(),
        });
        let f2 = folder_load_request(&effects);
        assert_ne!(f1, f2);
        assert!(state.loading);
        // Stale completion from the oldest token cannot land.
        state.apply(PaletteAction::CompleteFolderLoad {
            request: f1,
            result: Ok(vec![item("file:stale", "Stale")]),
        });
        assert!(state.cached_items(&CacheKey::Folder).is_empty());
        assert!(state.loading);
        // Leaving cancels and clears loading; late error ignored.
        let effects = state.apply(PaletteAction::SetQuery {
            query: "plain".into(),
        });
        assert!(has_cancel(&effects, f2, RequestLane::FolderLoad));
        assert!(!state.loading);
        state.apply(PaletteAction::CompleteFolderLoad {
            request: f2,
            result: Err("late".into()),
        });
        assert_eq!(state.error, None);
    }

    #[test]
    fn global_find_is_debounced_sequenced_and_cancelled() {
        let mut state = initial_state();
        // Empty find query clears rows without loading or effect.
        let effects = state.apply(PaletteAction::SetQuery {
            query: "@find ".into(),
        });
        assert!(effects.is_empty());
        assert!(!state.loading);
        assert!(state.cached_items(&CacheKey::Global).is_empty());

        let effects = state.apply(PaletteAction::SetQuery {
            query: "@find a".into(),
        });
        let g1 = find_request(&effects);
        assert!(state.loading);
        assert_eq!(state.error, None);

        let effects = state.apply(PaletteAction::SetQuery {
            query: "@find ab".into(),
        });
        let g2 = find_request(&effects);
        assert!(has_cancel(&effects, g1, RequestLane::GlobalFind));
        assert!(state.loading);
        assert_eq!(state.error, None);

        // Stale result/error from g1 cannot overwrite g2 state.
        state.apply(PaletteAction::CompleteGlobalFind {
            request: g1,
            result: Err("old error".into()),
        });
        assert_eq!(state.error, None);
        assert!(state.loading);
        state.apply(PaletteAction::CompleteGlobalFind {
            request: g1,
            result: Ok(vec![item("file:old", "Old")]),
        });
        assert!(state.cached_items(&CacheKey::Global).is_empty());
        assert!(state.loading);

        state.apply(PaletteAction::CompleteGlobalFind {
            request: g2,
            result: Ok(vec![item("file:new", "New")]),
        });
        assert!(!state.loading);
        assert_eq!(state.cached_items(&CacheKey::Global).len(), 1);
        assert_eq!(state.selected_index, 0);
        state.apply(PaletteAction::CompleteGlobalFind {
            request: g2,
            result: Err("duplicate".into()),
        });
        assert_eq!(state.error, None);

        // Failure of current request sets error; changing query clears it.
        let effects = state.apply(PaletteAction::SetQuery {
            query: "@find abc".into(),
        });
        let g3 = find_request(&effects);
        state.apply(PaletteAction::CompleteGlobalFind {
            request: g3,
            result: Err("find failed".into()),
        });
        assert_eq!(state.error.as_deref(), Some("find failed"));
        assert!(!state.loading);
        let effects = state.apply(PaletteAction::SetQuery {
            query: "@find abcd".into(),
        });
        let g4 = find_request(&effects);
        assert_eq!(state.error, None);
        assert!(state.loading);
        // Switching to empty find clears cache/selection/loading and cancels.
        let effects = state.apply(PaletteAction::SetQuery {
            query: "@find ".into(),
        });
        assert!(has_cancel(&effects, g4, RequestLane::GlobalFind));
        assert!(!state.loading);
        assert!(state.cached_items(&CacheKey::Global).is_empty());
        state.apply(PaletteAction::CompleteGlobalFind {
            request: g4,
            result: Err("late".into()),
        });
        assert_eq!(state.error, None);
    }

    #[test]
    fn refresh_provider_search_reruns_current_query_without_resetting_selection() {
        let mut state = initial_state();
        let effects = state.apply(PaletteAction::SetQuery {
            query: "kill demo".into(),
        });
        let p1 = provider_request(&effects);
        state.apply(PaletteAction::CompleteProviderSearch {
            request: p1,
            result: Ok(vec![Arc::new(command("row"))]),
        });
        state.apply(PaletteAction::SetSelection { index: 1 });
        let effects = state.apply(PaletteAction::RefreshProviderSearch);
        let p2 = provider_request(&effects);
        assert_ne!(p1, p2);
        assert_eq!(state.query, "kill demo");
        assert_eq!(state.selected_index, 1);
        state.apply(PaletteAction::CompleteProviderSearch {
            request: p2,
            result: Ok(vec![Arc::new(command("row2"))]),
        });
        assert_eq!(state.provider_commands[0].id.as_str(), "row2");

        // No provider re-run when the root query is inactive.
        let effects = state.apply(PaletteAction::SetQuery { query: "".into() });
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::SearchProviders { .. }))
        );
        let effects = state.apply(PaletteAction::RefreshProviderSearch);
        assert!(effects.is_empty());
        state.apply(PaletteAction::PushStep { step: step("s") });
        let effects = state.apply(PaletteAction::RefreshProviderSearch);
        assert!(effects.is_empty());
        state.apply(PaletteAction::PopStep);
        state.apply(PaletteAction::SetQuery {
            query: "@find foo".into(),
        });
        let effects = state.apply(PaletteAction::RefreshProviderSearch);
        assert!(effects.is_empty());
    }

    #[test]
    fn provider_search_results_are_sequenced_and_inactive_modes_clear() {
        let mut state = initial_state();
        let effects = state.apply(PaletteAction::SetQuery { query: "ku".into() });
        let p1 = provider_request(&effects);
        assert!(!state.loading);

        let effects = state.apply(PaletteAction::SetQuery {
            query: "kub".into(),
        });
        let p2 = provider_request(&effects);
        assert!(has_cancel(&effects, p1, RequestLane::ProviderSearch));
        // Provider failure/results are gated by request id.
        state.apply(PaletteAction::CompleteProviderSearch {
            request: p1,
            result: Ok(vec![Arc::new(command("stale"))]),
        });
        assert!(state.provider_commands.is_empty());
        state.apply(PaletteAction::CompleteProviderSearch {
            request: p2,
            result: Ok(vec![Arc::new(command("fresh"))]),
        });
        assert_eq!(state.provider_commands.len(), 1);
        assert_eq!(state.provider_commands[0].id.as_str(), "fresh");
        assert!(!state.loading);
        assert_eq!(state.error, None);

        // Ordinary '@' text is literal search and DOES run providers.
        let effects = state.apply(PaletteAction::SetQuery {
            query: "@team".into(),
        });
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::SearchProviders { query, .. } if query == "@team"
        )));

        // Exact legacy mode disables provider search and clears provider rows.
        let effects = state.apply(PaletteAction::SetQuery {
            query: "@find ".into(),
        });
        assert!(state.provider_commands.is_empty());
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::SearchProviders { .. }))
        );

        // Root query with non-empty search again; pushing step clears/cancels.
        let effects = state.apply(PaletteAction::SetQuery {
            query: "kill x".into(),
        });
        let p3 = provider_request(&effects);
        let push_effects = state.apply(PaletteAction::PushStep { step: step("s") });
        assert!(has_cancel(&push_effects, p3, RequestLane::ProviderSearch));
        assert!(state.provider_commands.is_empty());
        state.apply(PaletteAction::CompleteProviderSearch {
            request: p3,
            result: Ok(vec![Arc::new(command("late"))]),
        });
        assert!(state.provider_commands.is_empty());

        // Empty query clears provider rows and cancels active request.
        state.apply(PaletteAction::PopStep);
        let effects = state.apply(PaletteAction::SetQuery { query: "x".into() });
        let p4 = provider_request(&effects);
        let effects = state.apply(PaletteAction::SetQuery { query: "".into() });
        assert!(has_cancel(&effects, p4, RequestLane::ProviderSearch));
        assert!(state.provider_commands.is_empty());
    }

    // ── Step transitions, input commit, commands, activation guard ──────────

    #[test]
    fn apply_step_result_maps_all_variants_and_preserves_same_id_replace() {
        let mut state = initial_state();
        // Stay is a no-op.
        assert!(apply_step_result(&mut state, StepResult::Stay, false).is_empty());
        assert_eq!(state.query, "");

        // Push + Pop via helper.
        apply_step_result(&mut state, StepResult::Push(step("s1")), false);
        assert_eq!(state.step_stack.len(), 1);
        apply_step_result(&mut state, StepResult::Pop, false);
        assert!(state.step_stack.is_empty());

        // Replace with same id and preserve flag keeps query/selection.
        state.apply(PaletteAction::PushStep { step: step("s") });
        state.apply(PaletteAction::SetQuery {
            query: "kept".into(),
        });
        state.apply(PaletteAction::SetSelection { index: 3 });
        let result = StepResult::Replace(step("s"));
        assert!(preserve_selection_on_same_id_replace(
            state.current_step(),
            &result
        ));
        apply_step_result(&mut state, result.clone(), true);
        assert_eq!(state.query, "kept");
        assert_eq!(state.selected_index, 3);
        assert!(!preserve_selection_on_same_id_replace(
            state.current_step(),
            &StepResult::Replace(step("other"))
        ));
        apply_step_result(&mut state, StepResult::Replace(step("other")), false);
        assert_eq!(state.query, "");
        assert_eq!(state.selected_index, 0);

        // Done resets and asks host to hide.
        let effects = apply_step_result(&mut state, StepResult::Done, false);
        assert!(effects.iter().any(|e| matches!(e, Effect::HidePalette)));
        assert!(state.step_stack.is_empty());
        assert_eq!(state.query, "");
        let session_after = state.session_id;
        assert_eq!(session_after.get(), 2);
    }

    #[test]
    fn step_selection_operation_is_single_flight_and_double_enter_safe() {
        let mut state = initial_state();
        state.apply(PaletteAction::PushStep { step: step("s") });
        let items = [item("row1", "Row 1"), item("row2", "Row 2")];
        let view = mk_view(&items, &[], &[]);

        let first = state.handle_key(KeyEvent::new(Key::Enter), &view);
        assert!(first.handled);
        let request = operation_request(&first.effects);
        assert!(matches!(
            first.effects.as_slice(),
            [Effect::SelectStepItem {
                item_id,
                snapshot,
                ..
            }, ..] if item_id.as_str() == "row1" && snapshot.session == state.session_id
        ));

        // Double Enter while in flight does not dispatch a second action.
        let second = state.handle_key(KeyEvent::new(Key::Enter), &view);
        assert!(second.handled);
        assert!(second.effects.is_empty());

        // Applying a Replace with same id preserves query/selection.
        state.apply(PaletteAction::SetSelection { index: 1 });
        // Moving the selection frees Enter, but the running selection still
        // applies its result, as the reference does.
        assert!(state.pending_operation.is_none());
        assert_eq!(state.detached_operations.len(), 1);
        state.apply(PaletteAction::CompleteOperation {
            request,
            outcome: OperationOutcome::StepResult(StepResult::Pop),
        });
        assert!(state.detached_operations.is_empty());
        assert!(state.step_stack.is_empty());
    }

    #[test]
    fn step_selection_results_and_errors_are_guarded_by_operation_id() {
        let mut state = initial_state();
        let mut s = step("s");
        s.capabilities.has_on_exit = true;
        state.apply(PaletteAction::PushStep { step: s });
        let items = [item("row", "Row")];
        let view = mk_view(&items, &[], &[]);

        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &view);
        let request = operation_request(&outcome.effects);

        // Wrong request id is ignored and leaves the operation pending.
        let wrong = state.apply(PaletteAction::CompleteOperation {
            request: RequestId::new(request.get() + 1),
            outcome: OperationOutcome::StepResult(StepResult::Stay),
        });
        assert!(wrong.is_empty());

        // Error sets error and clears loading; duplicate completion ignored.
        let effects = state.apply(PaletteAction::CompleteOperation {
            request,
            outcome: OperationOutcome::Failed("select failed".into()),
        });
        assert!(effects.is_empty());
        assert_eq!(state.error.as_deref(), Some("select failed"));
        assert!(!state.loading);
        let duplicate = state.apply(PaletteAction::CompleteOperation {
            request,
            outcome: OperationOutcome::StepResult(StepResult::Done),
        });
        assert!(duplicate.is_empty());
        assert_eq!(state.step_stack.len(), 1);

        // Clear error via SetQuery isn't needed; select again and push step.
        state.apply(PaletteAction::SetError { error: None });
        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &view);
        let request = operation_request(&outcome.effects);
        let mut next = step("next");
        next.capabilities.has_load = true;
        let effects = state.apply(PaletteAction::CompleteOperation {
            request,
            outcome: OperationOutcome::StepResult(StepResult::Push(next)),
        });
        let r_next = step_load_request(&effects);
        assert_eq!(state.step_stack.len(), 2);
        assert_eq!(state.step_stack[1].id.as_str(), "next");
        assert!(state.loading);
        assert_ne!(r_next, request);

        // Pop result restores parent selection/query and reload effect.
        let outcome = state.handle_key(
            KeyEvent::new(Key::Enter),
            &mk_view(&[item("inner", "Inner")], &[], &[]),
        );
        let request = operation_request(&outcome.effects);
        state.apply(PaletteAction::CompleteOperation {
            request,
            outcome: OperationOutcome::StepResult(StepResult::Pop),
        });
        assert_eq!(state.step_stack.len(), 1);
        assert_eq!(state.step_stack[0].id.as_str(), "s");
    }

    #[test]
    fn confirmation_during_step_operation_does_not_invalidate_pending_result() {
        let mut state = initial_state();
        state.apply(PaletteAction::PushStep { step: step("s") });
        let items = [item("rm", "Remove")];
        let view = mk_view(&items, &[], &[]);
        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &view);
        let request = operation_request(&outcome.effects);

        state.apply(PaletteAction::RequestConfirm {
            options: ConfirmOptions {
                key: Some("delete-note".into()),
                message: "Delete?".into(),
                danger: true,
                ..ConfirmOptions::default()
            },
        });
        let confirm_id = state.confirmation.pending.as_ref().unwrap().request_id;
        state.apply(PaletteAction::ToggleConfirmRemember);
        let effects = state.apply(PaletteAction::ResolveConfirm { accepted: true });
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::ConfirmationResolved {
                request_id,
                accepted: true
            } if *request_id == confirm_id
        )));
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::PersistSuppressedConfirm { key } if key == "delete-note"
        )));

        // Resolving the confirmation left the step operation request valid.
        state.apply(PaletteAction::CompleteOperation {
            request,
            outcome: OperationOutcome::StepResult(StepResult::Pop),
        });
        assert!(state.step_stack.is_empty());

        // Dismissing with a pending operation invalidates it.
        state.apply(PaletteAction::PushStep { step: step("s2") });
        let items2 = [item("row", "Row")];
        let view2 = mk_view(&items2, &[], &[]);
        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &view2);
        let request = operation_request(&outcome.effects);
        let effects = state.apply(PaletteAction::Dismiss);
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::CancelRequest {
                request: r,
                lane: RequestLane::StepOperation
            } if *r == request
        )));
        let late = state.apply(PaletteAction::CompleteOperation {
            request,
            outcome: OperationOutcome::StepResult(StepResult::Pop),
        });
        assert!(late.is_empty());
        assert!(state.step_stack.is_empty());
    }

    #[test]
    fn same_id_replace_preserves_query_and_selection_after_step_select() {
        let mut state = initial_state();
        state.apply(PaletteAction::PushStep { step: step("s") });
        state.apply(PaletteAction::SetItems {
            target: CacheKey::Step(StepId::from("s")),
            items: vec![item("a", "A"), item("b", "B")],
            preserve_selection: true,
        });
        let items = [item("a", "A"), item("b", "B")];
        let view = mk_view(&items, &[], &[]);
        state.apply(PaletteAction::SetQuery {
            query: "filter".into(),
        });
        state.apply(PaletteAction::SetSelection { index: 1 });
        // Note SetQuery bumps view gen, but this happens before activation.
        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &view);
        let request = operation_request(&outcome.effects);
        let mut replaced = step("s");
        replaced.capabilities.has_load = true;
        let effects = state.apply(PaletteAction::CompleteOperation {
            request,
            outcome: OperationOutcome::StepResult(StepResult::Replace(replaced)),
        });
        assert_eq!(state.query, "filter");
        assert_eq!(state.selected_index, 1);
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadStepItems { .. }))
        );

        // Different-id replace resets query and selection.
        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &view);
        let request = operation_request(&outcome.effects);
        state.apply(PaletteAction::CompleteOperation {
            request,
            outcome: OperationOutcome::StepResult(StepResult::Replace(step("other"))),
        });
        assert_eq!(state.query, "");
        assert_eq!(state.selected_index, 0);
        assert_eq!(state.step_stack[0].id.as_str(), "other");
    }

    #[test]
    fn input_commit_uses_operation_guard_and_does_not_preserve_replace() {
        let mut state = initial_state();
        state.apply(PaletteAction::PushStep {
            step: input_step("input", true),
        });
        state.apply(PaletteAction::SetQuery {
            query: "typed".into(),
        });
        let view = mk_view(&[], &[], &[]);
        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &view);
        assert!(outcome.handled);
        let _request = operation_request(&outcome.effects);
        assert!(matches!(
            outcome.effects.as_slice(),
            [Effect::CommitQuery { query, step_id, .. }, ..]
                if query == "typed" && step_id.as_str() == "input"
        ));
        // Second Enter is ignored while pending.
        let second = state.handle_key(KeyEvent::new(Key::Enter), &view);
        assert!(second.effects.is_empty());

        // Commit query replace does not preserve selection (baseline).
        state.apply(PaletteAction::SetSelection { index: 4 });
        // Changing selection invalidates pending; use a fresh commit.
        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &view);
        let _ = operation_request(&outcome.effects);

        // Start cleanly again without selection change invalidation.
        let mut state = initial_state();
        state.apply(PaletteAction::PushStep {
            step: input_step("input", true),
        });
        state.apply(PaletteAction::SetQuery {
            query: "typed".into(),
        });
        state.apply(PaletteAction::SetSelection { index: 4 });
        let view = mk_view(&[], &[], &[]);
        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &view);
        let request = operation_request(&outcome.effects);
        let mut replaced = input_step("input", true);
        replaced.label = "replaced".into();
        state.apply(PaletteAction::CompleteOperation {
            request,
            outcome: OperationOutcome::StepResult(StepResult::Replace(replaced)),
        });
        assert_eq!(state.query, "");
        assert_eq!(state.selected_index, 0);
        assert_eq!(state.step_stack.len(), 1);
    }

    #[test]
    fn input_commit_survives_a_query_edit_but_not_its_step() {
        for leave in [false, true] {
            let mut state = initial_state();
            state.apply(PaletteAction::PushStep {
                step: input_step("input", true),
            });
            state.apply(PaletteAction::SetQuery { query: "a".into() });
            let view = mk_view(&[], &[], &[]);
            let outcome = state.handle_key(KeyEvent::new(Key::Enter), &view);
            let request = operation_request(&outcome.effects);
            let effects = state.apply(PaletteAction::SetQuery { query: "ab".into() });
            assert!(
                !effects
                    .iter()
                    .any(|effect| matches!(effect, Effect::CancelRequest { .. }))
            );
            if leave {
                let effects = state.apply(PaletteAction::PopStep);
                assert!(effects.iter().any(|effect| matches!(
                    effect,
                    Effect::CancelRequest {
                        request: r,
                        lane: RequestLane::StepOperation
                    } if *r == request
                )));
            }
            let effects = state.apply(PaletteAction::CompleteOperation {
                request,
                outcome: OperationOutcome::Failed("no".into()),
            });
            assert!(effects.is_empty());
            assert_eq!(state.error.as_deref(), (!leave).then_some("no"));
        }
    }

    #[test]
    fn command_completion_survives_typing_moving_and_closing() {
        let commands = [Command {
            has_action: true,
            ..command("test:slow")
        }];
        let items = [item("test:slow", "Slow"), item("test:other", "Other")];
        let view = mk_view(&items, &[], &commands);
        let used = |effects: &[Effect]| {
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::RecordUse { .. }))
                && effects
                    .iter()
                    .any(|effect| matches!(effect, Effect::RecordLastCommand { .. }))
        };
        let hides = |effects: &[Effect]| {
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::HidePalette))
        };

        for action in [
            PaletteAction::SetQuery {
                query: "next".into(),
            },
            PaletteAction::SetSelection { index: 1 },
        ] {
            let mut state = initial_state();
            let outcome = state.handle_key(KeyEvent::new(Key::Enter), &view);
            let request = operation_request(&outcome.effects);
            let effects = state.apply(action);
            assert!(!effects.iter().any(
                |effect| matches!(effect, Effect::CancelRequest { request: r, .. } if *r == request)
            ));
            let effects = state.apply(PaletteAction::CompleteOperation {
                request,
                outcome: OperationOutcome::Succeeded,
            });
            assert!(used(&effects));
            assert!(hides(&effects));
        }

        // Closing the palette keeps the usage but leaves the next session alone.
        for (outcome, recorded) in [
            (OperationOutcome::Succeeded, true),
            (OperationOutcome::Failed("late".into()), false),
        ] {
            let mut state = initial_state();
            let enter = state.handle_key(KeyEvent::new(Key::Enter), &view);
            let request = operation_request(&enter.effects);
            state.apply(PaletteAction::Dismiss);
            state.apply(PaletteAction::SetQuery {
                query: "again".into(),
            });
            let effects = state.apply(PaletteAction::CompleteOperation { request, outcome });
            assert_eq!(used(&effects), recorded);
            assert!(!hides(&effects));
            assert_eq!(state.query, "again");
            assert_eq!(state.error, None);
        }
    }

    #[test]
    fn provider_refresh_preserves_a_confirmed_target_until_context_changes() {
        let mut state = initial_state();
        let effects = state.apply(PaletteAction::SetQuery {
            query: "remove".into(),
        });
        let provider_request = effects
            .iter()
            .find_map(|effect| match effect {
                Effect::SearchProviders { request, .. } => Some(*request),
                _ => None,
            })
            .expect("provider request");
        let commands = [Command {
            has_action: true,
            ..command("test:remove")
        }];
        let items = [item("test:remove", "Remove")];
        let view = mk_view(&items, &[], &commands);
        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &view);
        let operation = operation_request(&outcome.effects);
        state.apply(PaletteAction::RequestConfirm {
            options: ConfirmOptions {
                message: "Remove?".into(),
                ..ConfirmOptions::default()
            },
        });
        let confirmation = state.confirmation.pending.as_ref().unwrap().request_id;
        state.apply(PaletteAction::CompleteProviderSearch {
            request: provider_request,
            result: Ok(vec![Arc::new(command("test:another-result"))]),
        });
        assert_eq!(
            state.pending_operation.as_ref().unwrap().request_id(),
            operation
        );
        assert_eq!(
            state.confirmation.pending.as_ref().unwrap().request_id,
            confirmation
        );
        let effects = state.apply(PaletteAction::SetQuery {
            query: "different".into(),
        });
        assert!(effects.contains(&Effect::ConfirmationResolved {
            request_id: confirmation,
            accepted: false,
        }));
        assert!(state.pending_operation.is_none());
        assert!(state.confirmation.pending.is_none());
    }

    #[test]
    fn root_command_actions_guard_double_enter_and_stale_completion() {
        let mut state = initial_state();
        let commands = [Command {
            label: "Run".into(),
            has_action: true,
            ..command("test:run")
        }];
        let items = [item("test:run", "Run")];
        let view = mk_view(&items, &[], &commands);

        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &view);
        let request = operation_request(&outcome.effects);
        assert!(matches!(
            outcome.effects.as_slice(),
            [Effect::RunCommandAction { command_id, no_close, .. }, ..]
                if command_id.as_str() == "test:run" && !no_close
        ));
        let second = state.handle_key(KeyEvent::new(Key::Enter), &view);
        assert!(second.effects.is_empty());

        let effects = state.apply(PaletteAction::CompleteOperation {
            request,
            outcome: OperationOutcome::Succeeded,
        });
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::RecordUse { item_id } if item_id.as_str() == "test:run"
        )));
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::RecordLastCommand { command_id } if command_id.as_str() == "test:run"
        )));
        assert!(effects.iter().any(|e| matches!(e, Effect::HidePalette)));
        assert_eq!(state.step_stack.len(), 0);
        assert_eq!(state.session_id.get(), 2);
        // Replayed completion cannot hide a reopened session.
        let replay = state.apply(PaletteAction::CompleteOperation {
            request,
            outcome: OperationOutcome::Succeeded,
        });
        assert!(replay.is_empty());
        assert!(!replay.iter().any(|e| matches!(e, Effect::HidePalette)));
    }

    #[test]
    fn no_close_command_stays_open_and_failure_sets_error() {
        let mut state = initial_state();
        let commands = [Command {
            label: "Copy".into(),
            has_action: true,
            no_close: true,
            ..command("test:copy")
        }];
        let items = [item("test:copy", "Copy")];
        let view = mk_view(&items, &[], &commands);
        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &view);
        let request = operation_request(&outcome.effects);
        let effects = state.apply(PaletteAction::CompleteOperation {
            request,
            outcome: OperationOutcome::Succeeded,
        });
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::RecordUse { .. }))
        );
        assert!(!effects.iter().any(|e| matches!(e, Effect::HidePalette)));
        assert_eq!(state.session_id.get(), 1);

        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &view);
        let request = operation_request(&outcome.effects);
        state.apply(PaletteAction::CompleteOperation {
            request,
            outcome: OperationOutcome::Failed("nope".into()),
        });
        assert_eq!(state.error.as_deref(), Some("nope"));
        assert!(!state.loading);
        assert_eq!(state.session_id.get(), 1);

        // A late success after session dismissal is dropped (no hide/error).
        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &view);
        let request = operation_request(&outcome.effects);
        state.apply(PaletteAction::Dismiss);
        let session_after_dismiss = state.session_id;
        let effects = state.apply(PaletteAction::CompleteOperation {
            request,
            outcome: OperationOutcome::Failed("late".into()),
        });
        assert!(effects.is_empty());
        assert_eq!(state.error, None);
        assert_eq!(state.session_id, session_after_dismiss);
    }

    #[test]
    fn create_root_step_and_deep_link_root_step_preference() {
        let mut state = initial_state();
        let commands = [
            Command {
                label: "Open".into(),
                has_root_step: true,
                ..command("test:step")
            },
            Command {
                label: "Both".into(),
                has_action: true,
                has_root_step: true,
                ..command("test:both")
            },
        ];
        let items = [item("test:step", "Open"), item("test:both", "Both")];
        let view = mk_view(&items, &[], &commands);
        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &view);
        assert!(outcome.effects.iter().any(|e| matches!(
            e,
            Effect::RecordUse { item_id } if item_id.as_str() == "test:step"
        )));
        assert!(outcome.effects.iter().any(|e| matches!(
            e,
            Effect::CreateRootStep { command_id, .. } if command_id.as_str() == "test:step"
        )));
        assert!(
            !outcome
                .effects
                .iter()
                .any(|e| matches!(e, Effect::RunCommandAction { .. }))
        );

        // Command with both prefers direct action on selection (baseline).
        state.apply(PaletteAction::SetSelection { index: 1 });
        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &view);
        assert!(outcome.effects.iter().any(|e| matches!(
            e,
            Effect::RunCommandAction { command_id, .. } if command_id.as_str() == "test:both"
        )));
        assert!(
            !outcome
                .effects
                .iter()
                .any(|e| matches!(e, Effect::CreateRootStep { .. }))
        );
    }

    #[test]
    fn root_prefix_and_fallback_activations_route_to_typed_effects() {
        let mut state = initial_state();
        // Legacy AtPrefix rows are no longer produced and activating one must
        // not insert a prefix into the query.
        let suggestion = PaletteItem {
            id: ItemId::from("at:@find"),
            label: "@find".into(),
            icon: "folder".into(),
            data: ItemPayload::AtPrefix("@find".into()),
            action_label: Some("Use".into()),
            ..PaletteItem::default()
        };
        let suggestions = [suggestion];
        let view = mk_view(&suggestions, &[], &[]);
        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &view);
        assert!(outcome.effects.is_empty());
        assert_eq!(state.query, "");
        assert!(!state.loading);
        assert!(state.cached_items(&CacheKey::Global).is_empty());

        // Fallback files enters the dedicated find scope carrying the query
        // without typing a prefix into the input.
        state.apply(PaletteAction::SetQuery {
            query: "rust".into(),
        });
        let files_item = vec![fallback_files_item("rust")];
        let files_view = mk_view(&files_item, &[], &[]);
        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &files_view);
        assert!(outcome.effects.iter().any(|e| matches!(
            e,
            Effect::LoadGlobalFiles { query, .. } if query == "rust"
        )));
        assert_eq!(state.query, "rust");
        assert_eq!(
            state.root_scope.as_ref().map(|scope| scope.kind),
            Some(RootScopeKind::Files)
        );
        let at = state.at_mode();
        assert!(at.find_mode);
        assert_eq!(at.find_query, "rust");
        // Escape returns to the root query and previous selection.
        let escape_view = mk_view(&files_item, &[], &[]);
        let outcome = state.handle_key(KeyEvent::new(Key::Escape), &escape_view);
        assert!(outcome.handled);
        assert!(state.root_scope.is_none());
        assert_eq!(state.query, "rust");
        assert_eq!(state.selected_index, 0);

        // @web row opens Google URL through tracked operation.
        let mut state = initial_state();
        let web = PaletteItem {
            id: ItemId::from("web:rust ui"),
            label: "Search".into(),
            icon: "search".into(),
            data: ItemPayload::WebQuery("rust ui".into()),
            ..PaletteItem::default()
        };
        let web_items = [web];
        let web_view = mk_view(&web_items, &[], &[]);
        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &web_view);
        let request = operation_request(&outcome.effects);
        assert!(outcome.effects.iter().any(|e| matches!(
            e,
            Effect::OpenUrl { url, record_use: None, .. }
                if url == "https://www.google.com/search?q=rust%20ui"
        )));
        let effects = state.apply(PaletteAction::CompleteOperation {
            request,
            outcome: OperationOutcome::Succeeded,
        });
        assert!(effects.iter().any(|e| matches!(e, Effect::HidePalette)));
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::RecordUse { .. }))
        );

        // calc/time copy stays open.
        let mut state = initial_state();
        state.apply(PaletteAction::SetQuery {
            query: "@calc 1+1".into(),
        });
        let preview = LivePreview {
            label: "2".into(),
            sublabel: None,
            copy: "2".into(),
        };
        let calc_view = mk_view(&[], &[], &[]).with_live_preview(&preview);
        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &calc_view);
        assert!(
            outcome
                .effects
                .iter()
                .any(|e| matches!(e, Effect::CopyText { text } if text == "2"))
        );
        assert_eq!(state.query, "@calc 1+1");
        assert_eq!(state.session_id.get(), 1);
    }

    #[test]
    fn fallback_github_uses_tracked_open_url_and_records_use() {
        let mut state = initial_state();
        let items = [build_fallback_items("a b")[2].clone()];
        let view = mk_view(&items, &[], &[]);
        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &view);
        let request = operation_request(&outcome.effects);
        assert!(outcome.effects.iter().any(|e| matches!(
            e,
            Effect::OpenUrl { url, record_use: Some(id), .. }
                if url == "https://github.com/search?q=a%20b" && id.as_str() == "fallback:github"
        )));
        let effects = state.apply(PaletteAction::CompleteOperation {
            request,
            outcome: OperationOutcome::Succeeded,
        });
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::RecordUse { item_id } if item_id.as_str() == "fallback:github"
        )));
        assert!(effects.iter().any(|e| matches!(e, Effect::HidePalette)));
    }

    #[test]
    fn encode_uri_component_matches_js_subset() {
        assert_eq!(encode_uri_component("a b/c?d=e&f"), "a%20b%2Fc%3Fd%3De%26f");
        assert_eq!(encode_uri_component("AZaz09-_.!~*'()"), "AZaz09-_.!~*'()");
        assert_eq!(encode_uri_component("é"), "%C3%A9");
    }

    // ── Escape / dismiss hierarchy & action panel ───────────────────────────

    #[test]
    fn escape_hierarchy_walks_confirm_panel_menu_step_then_root() {
        let mut state = initial_state();
        state.apply(PaletteAction::PushStep { step: step("s") });
        let action_leaf = ActionItem {
            id: "leaf".into(),
            label: "Leaf".into(),
            ..ActionItem::default()
        };
        let submenu_item = ActionItem {
            id: "copy".into(),
            label: "Copy…".into(),
            shortcut: None,
            icon: None,
            has_handler: false,
            submenu: vec![action_leaf],
        };
        let root_items = vec![submenu_item.clone()];
        state.apply(PaletteAction::OpenActionPanel { items: root_items });
        state.apply(PaletteAction::PushActionSubmenu { item: submenu_item });
        state.apply(PaletteAction::RequestConfirm {
            options: ConfirmOptions {
                message: "Delete?".into(),
                ..ConfirmOptions::default()
            },
        });
        assert!(state.confirmation.pending.is_some());
        assert_eq!(state.action_panel.menu_stack.len(), 1);
        assert_eq!(state.step_stack.len(), 1);

        let empty = mk_view(&[], &[], &[]);
        // 1) Escape cancels confirmation only.
        let outcome = state.handle_key(KeyEvent::new(Key::Escape), &empty);
        assert!(outcome.handled);
        assert!(outcome.effects.iter().any(|e| matches!(
            e,
            Effect::ConfirmationResolved {
                accepted: false,
                ..
            }
        )));
        assert!(state.confirmation.pending.is_none());
        assert_eq!(state.action_panel.menu_stack.len(), 1);
        assert_eq!(state.step_stack.len(), 1);

        // 2) Escape pops action submenu, keeping panel open.
        let outcome = state.handle_key(KeyEvent::new(Key::Escape), &empty);
        assert!(outcome.handled);
        assert!(outcome.effects.is_empty());
        assert!(state.action_panel.open);
        assert!(state.action_panel.menu_stack.is_empty());
        assert_eq!(state.step_stack.len(), 1);

        // 3) Escape closes action panel.
        state.handle_key(KeyEvent::new(Key::Escape), &empty);
        assert!(!state.action_panel.open);
        assert_eq!(state.step_stack.len(), 1);

        // 4) Escape pops step, no hide.
        let outcome = state.handle_key(KeyEvent::new(Key::Escape), &empty);
        assert!(outcome.handled);
        assert!(
            !outcome
                .effects
                .iter()
                .any(|e| matches!(e, Effect::HidePalette))
        );
        assert!(state.step_stack.is_empty());

        // 5) Escape at root resets and hides.
        let outcome = state.handle_key(KeyEvent::new(Key::Escape), &empty);
        assert!(outcome.handled);
        assert!(
            outcome
                .effects
                .iter()
                .any(|e| matches!(e, Effect::HidePalette))
        );
        assert_eq!(state.session_id.get(), 2);
    }

    #[test]
    fn backspace_empty_backs_out_and_with_text_is_unhandled() {
        let mut state = initial_state();
        state.apply(PaletteAction::PushStep { step: step("s") });
        let empty = mk_view(&[], &[], &[]);
        let outcome = state.handle_key(KeyEvent::new(Key::Backspace), &empty);
        assert!(outcome.handled);
        assert!(state.step_stack.is_empty());
        assert!(
            !outcome
                .effects
                .iter()
                .any(|e| matches!(e, Effect::HidePalette))
        );

        state.apply(PaletteAction::SetQuery {
            query: "abc".into(),
        });
        let outcome = state.handle_key(KeyEvent::new(Key::Backspace), &empty);
        assert!(!outcome.handled);
        assert!(outcome.effects.is_empty());

        state.apply(PaletteAction::SetQuery {
            query: String::new(),
        });
        let outcome = state.handle_key(KeyEvent::new(Key::Backspace), &empty);
        assert!(outcome.handled);
        assert!(
            outcome
                .effects
                .iter()
                .any(|e| matches!(e, Effect::HidePalette))
        );
        assert_eq!(state.session_id.get(), 2);
    }

    #[test]
    fn arrow_navigation_clamps_without_wrapping_and_hover_is_absolute() {
        let mut state = initial_state();
        let items = [item("a", "A"), item("b", "B"), item("c", "C")];
        let view = mk_view(&items, &[], &[]);

        // Up at top stays at 0.
        state.handle_key(KeyEvent::new(Key::ArrowUp), &view);
        assert_eq!(state.selected_index, 0);
        // Down twice -> 2, third stays at 2 (no wrap).
        state.handle_key(KeyEvent::new(Key::ArrowDown), &view);
        state.handle_key(KeyEvent::new(Key::ArrowDown), &view);
        assert_eq!(state.selected_index, 2);
        state.handle_key(KeyEvent::new(Key::ArrowDown), &view);
        assert_eq!(state.selected_index, 2);
        // Pointer absolute selection.
        state.apply(PaletteAction::SetSelection { index: 1 });
        assert_eq!(state.selected_index, 1);

        // Empty list arrows clamp to 0.
        let empty_view = mk_view(&[], &[], &[]);
        state.handle_key(KeyEvent::new(Key::ArrowDown), &empty_view);
        assert_eq!(state.selected_index, 0);
        state.handle_key(KeyEvent::new(Key::ArrowUp), &empty_view);
        assert_eq!(state.selected_index, 0);
    }

    #[test]
    fn page_keys_and_ctrl_home_end_move_selection_without_wrapping() {
        let mut state = initial_state();
        let items: Vec<PaletteItem> = (0..20)
            .map(|index| item(&format!("i{index}"), &format!("Item {index}")))
            .collect();
        let view = mk_view(&items, &[], &[]);

        state.handle_key(KeyEvent::page(Key::PageDown, 8), &view);
        assert_eq!(state.selected_index, 8);
        state.handle_key(KeyEvent::page(Key::PageUp, 3), &view);
        assert_eq!(state.selected_index, 5);
        state.handle_key(KeyEvent::new(Key::End), &view);
        assert_eq!(state.selected_index, 5, "plain End must stay with input");
        let outcome = state.handle_key(KeyEvent::ctrl(Key::End), &view);
        assert!(outcome.handled);
        assert_eq!(state.selected_index, 19);
        state.handle_key(KeyEvent::page(Key::PageDown, 8), &view);
        assert_eq!(state.selected_index, 19);
        let outcome = state.handle_key(KeyEvent::new(Key::Home), &view);
        assert!(!outcome.handled, "plain Home must stay with input");
        let outcome = state.handle_key(KeyEvent::ctrl(Key::Home), &view);
        assert!(outcome.handled);
        assert_eq!(state.selected_index, 0);
        state.handle_key(KeyEvent::page(Key::PageUp, 8), &view);
        assert_eq!(state.selected_index, 0);

        // Grid page keys keep the column and move by visible rows.
        let mut grid_state = initial_state();
        let grid_step = Step::new("grid", "Grid", "", StepKind::Grid { columns: Some(3) });
        grid_state.apply(PaletteAction::PushStep { step: grid_step });
        grid_state.apply(PaletteAction::SetSelection { index: 1 });
        grid_state.handle_key(
            KeyEvent::grid_page(Key::PageDown, 6, 3),
            &mk_view(&items, &[], &[]),
        );
        assert_eq!(grid_state.selected_index, 7);
        grid_state.handle_key(
            KeyEvent::grid_page(Key::PageUp, 6, 3),
            &mk_view(&items, &[], &[]),
        );
        assert_eq!(grid_state.selected_index, 1);

        // Non-list surfaces leave these keys to their own handlers.
        let input_step = Step::new("input", "Input", "", StepKind::Input);
        state.apply(PaletteAction::PushStep { step: input_step });
        let outcome = state.handle_key(KeyEvent::page(Key::PageDown, 8), &view);
        assert!(!outcome.handled);
        let outcome = state.handle_key(KeyEvent::ctrl(Key::End), &view);
        assert!(!outcome.handled);
    }

    #[test]
    fn left_and_right_with_empty_query_respect_submenu_rules() {
        let mut state = initial_state();
        let commands = [
            Command {
                label: "Folder".into(),
                has_root_step: true,
                ..command("cmd:folder")
            },
            Command {
                label: "Leaf".into(),
                has_action: true,
                ..command("cmd:leaf")
            },
        ];
        let root_items = [
            PaletteItem {
                id: ItemId::from("cmd:folder"),
                label: "Folder".into(),
                icon: "folder".into(),
                is_folder: true,
                ..PaletteItem::default()
            },
            PaletteItem {
                id: ItemId::from("cmd:leaf"),
                label: "Leaf".into(),
                icon: "bolt".into(),
                ..PaletteItem::default()
            },
        ];
        let root_view = mk_view(&root_items, &[], &commands);

        // Left at root is consumed but no effect.
        let outcome = state.handle_key(KeyEvent::new(Key::ArrowLeft), &root_view);
        assert!(outcome.handled);
        assert!(outcome.effects.is_empty());

        // Right on a root command with createRootStep does NOT execute leaf action;
        // it emits CreateRootStep + RecordUse.
        let outcome = state.handle_key(KeyEvent::new(Key::ArrowRight), &root_view);
        assert!(outcome.handled);
        assert!(outcome.effects.iter().any(|e| matches!(
            e,
            Effect::CreateRootStep { command_id, .. } if command_id.as_str() == "cmd:folder"
        )));
        assert!(outcome.effects.iter().any(|e| matches!(
            e,
            Effect::RecordUse { item_id } if item_id.as_str() == "cmd:folder"
        )));
        assert!(
            !outcome
                .effects
                .iter()
                .any(|e| matches!(e, Effect::RunCommandAction { .. }))
        );

        // Right on a leaf action command does nothing (never runs).
        state.apply(PaletteAction::SetSelection { index: 1 });
        let outcome = state.handle_key(KeyEvent::new(Key::ArrowRight), &root_view);
        assert!(!outcome.handled);
        assert!(outcome.effects.is_empty());

        // With text, Left/Right are not consumed (caret movement).
        state.apply(PaletteAction::SetQuery { query: "x".into() });
        let outcome = state.handle_key(KeyEvent::new(Key::ArrowLeft), &root_view);
        assert!(!outcome.handled);
        let outcome = state.handle_key(KeyEvent::new(Key::ArrowRight), &root_view);
        assert!(!outcome.handled);

        // Within a step, Right only enters folder items (never runs leaf).
        let mut state = initial_state();
        state.apply(PaletteAction::PushStep { step: step("s") });
        let step_items = [
            PaletteItem {
                id: ItemId::from("f"),
                label: "Folder".into(),
                icon: "folder".into(),
                is_folder: true,
                ..PaletteItem::default()
            },
            item("leaf", "Leaf"),
        ];
        let step_view = mk_view(&step_items, &[], &[]);
        let outcome = state.handle_key(KeyEvent::new(Key::ArrowRight), &step_view);
        assert!(outcome.handled);
        assert!(outcome.effects.iter().any(|e| matches!(
            e,
            Effect::SelectStepItem { item_id, .. } if item_id.as_str() == "f"
        )));
        state.apply(PaletteAction::SetSelection { index: 1 });
        let outcome = state.handle_key(KeyEvent::new(Key::ArrowRight), &step_view);
        assert!(!outcome.handled);
        assert!(outcome.effects.is_empty());
        // Left pops step.
        let outcome = state.handle_key(KeyEvent::new(Key::ArrowLeft), &step_view);
        assert!(outcome.handled);
        assert!(state.step_stack.is_empty());

        // Grid steps keep Left/Right for grid navigation.
        let grid = Step::new("grid", "Grid", "", StepKind::Grid { columns: Some(4) });
        state.apply(PaletteAction::PushStep { step: grid });
        let outcome = state.handle_key(KeyEvent::new(Key::ArrowLeft), &mk_view(&[], &[], &[]));
        assert!(!outcome.handled);
        assert_eq!(state.step_stack.len(), 1);
    }

    #[test]
    fn action_panel_keyboard_navigation_and_submenus() {
        let mut state = initial_state();
        let items = [item("row", "Row")];
        let actions = vec![
            ActionItem {
                id: "a".into(),
                label: "Alpha".into(),
                shortcut: Some("A".into()),
                has_handler: true,
                ..ActionItem::default()
            },
            ActionItem {
                id: "copy".into(),
                label: "Copy…".into(),
                shortcut: Some("C".into()),
                submenu: vec![ActionItem {
                    id: "path".into(),
                    label: "Path".into(),
                    shortcut: Some("P".into()),
                    has_handler: true,
                    ..ActionItem::default()
                }],
                ..ActionItem::default()
            },
        ];
        let view = mk_view(&items, &actions, &[]);
        let outcome = state.handle_key(KeyEvent::ctrl(Key::Character('k')), &view);
        assert!(outcome.handled);
        assert!(outcome.effects.is_empty());
        assert!(state.action_panel.open);
        assert_eq!(state.current_action_menu().len(), 2);

        // Down clamps without wrap; Up clamps at 0.
        state.handle_key(KeyEvent::new(Key::ArrowDown), &view);
        assert_eq!(state.action_panel.selected_index, 1);
        state.handle_key(KeyEvent::new(Key::ArrowDown), &view);
        assert_eq!(state.action_panel.selected_index, 1);
        state.handle_key(KeyEvent::new(Key::ArrowUp), &view);
        assert_eq!(state.action_panel.selected_index, 0);
        state.handle_key(KeyEvent::new(Key::ArrowUp), &view);
        assert_eq!(state.action_panel.selected_index, 0);

        // Enter on submenu drills in; ArrowLeft pops back.
        state.apply(PaletteAction::SetActionSelection { index: 1 });
        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &view);
        assert!(outcome.handled);
        assert_eq!(state.action_panel.menu_stack.len(), 1);
        assert_eq!(state.current_action_menu().len(), 1);
        assert_eq!(state.current_action_menu()[0].id, "path");
        assert_eq!(state.action_panel.title(), Some("Copy…"));
        assert_eq!(state.action_panel.selected_index, 0);

        // ArrowLeft in submenu backs out one level.
        let outcome = state.handle_key(KeyEvent::new(Key::ArrowLeft), &view);
        assert!(outcome.handled);
        assert!(state.action_panel.menu_stack.is_empty());
        assert_eq!(state.current_action_menu().len(), 2);

        // ArrowLeft at root menu is not prevented and does nothing.
        let outcome = state.handle_key(KeyEvent::new(Key::ArrowLeft), &view);
        assert!(!outcome.handled);
        assert!(state.action_panel.open);

        // Digit shortcut 2 activates submenu, letter shortcut p activates leaf.
        let outcome = state.handle_key(KeyEvent::new(Key::Character('2')), &view);
        assert!(outcome.handled);
        assert_eq!(state.action_panel.menu_stack.len(), 1);
        let outcome = state.handle_key(KeyEvent::new(Key::Character('p')), &view);
        assert!(outcome.handled);
        assert!(!state.action_panel.open);
        assert!(outcome.effects.iter().any(|e| matches!(
            e,
            Effect::RecordUse { item_id } if item_id.as_str() == "row"
        )));
        assert!(outcome.effects.iter().any(|e| matches!(
            e,
            Effect::InvokeActionHandler { action_id, menu_path, selected_item_id: Some(id) }
                if action_id == "path" && menu_path == &vec!["copy".to_string()] && id.as_str() == "row"
        )));

        // Letter shortcut matching case-insensitively; missing shortcut unhandled.
        let outcome = state.handle_key(KeyEvent::ctrl(Key::Character('k')), &view);
        assert!(outcome.handled);
        let outcome = state.handle_key(KeyEvent::new(Key::Character('a')), &view);
        assert!(outcome.handled);
        assert!(!state.action_panel.open);
        assert!(outcome.effects.iter().any(|e| matches!(
            e,
            Effect::InvokeActionHandler { action_id, menu_path, .. }
                if action_id == "a" && menu_path.is_empty()
        )));

        // Open and press unmatched letter: not prevented, panel remains open.
        state.handle_key(KeyEvent::ctrl(Key::Character('k')), &view);
        let outcome = state.handle_key(KeyEvent::new(Key::Character('z')), &view);
        assert!(!outcome.handled);
        assert!(state.action_panel.open);

        // Enter on empty menu closes panel.
        state.apply(PaletteAction::CloseActionPanel);
        state.apply(PaletteAction::OpenActionPanel { items: vec![] });
        assert!(!state.action_panel.open);
    }

    #[test]
    fn action_panel_closes_on_selection_query_and_step_changes() {
        let mut state = initial_state();
        let items = [item("a", "A"), item("b", "B")];
        let actions = vec![ActionItem {
            id: "open".into(),
            label: "Open".into(),
            has_handler: true,
            ..ActionItem::default()
        }];
        let view = mk_view(&items, &actions, &[]);
        state.handle_key(KeyEvent::ctrl(Key::Character('k')), &view);
        assert!(state.action_panel.open);

        // Changing selection closes the panel.
        state.apply(PaletteAction::SetSelection { index: 1 });
        assert!(!state.action_panel.open);

        // Reopen then change query -> closes.
        state.handle_key(KeyEvent::ctrl(Key::Character('k')), &view);
        assert!(state.action_panel.open);
        state.apply(PaletteAction::SetQuery { query: "x".into() });
        assert!(!state.action_panel.open);

        // Reopen then push step -> closes.
        state.handle_key(KeyEvent::ctrl(Key::Character('k')), &view);
        assert!(state.action_panel.open);
        state.apply(PaletteAction::PushStep { step: step("s") });
        assert!(!state.action_panel.open);

        // Reopen then item cache replacement: the panel stays open, bound to
        // its original target snapshot.
        state.apply(PaletteAction::PopStep);
        state.apply(PaletteAction::SetQuery { query: "q".into() });
        state.handle_key(KeyEvent::ctrl(Key::Character('k')), &view);
        assert!(state.action_panel.open);
        let target = state
            .action_panel
            .target_item
            .as_ref()
            .map(|item| item.id.clone());
        state.apply(PaletteAction::SetItems {
            target: CacheKey::Root,
            items: vec![item("z", "Z")],
            preserve_selection: true,
        });
        assert!(state.action_panel.open);
        assert_eq!(
            state
                .action_panel
                .target_item
                .as_ref()
                .map(|item| item.id.clone()),
            target
        );

        // Ctrl+K is ignored for input/slider/form steps and empty actions.
        let input = Step::new("in", "In", "", StepKind::Input);
        state.apply(PaletteAction::PushStep { step: input });
        state.handle_key(KeyEvent::ctrl(Key::Character('k')), &view);
        assert!(!state.action_panel.open);
    }

    #[test]
    fn action_panel_keeps_its_painted_target_when_rows_and_selection_change() {
        let mut state = initial_state();
        let a = item("a", "A");
        let b = item("b", "B");
        let actions = vec![ActionItem {
            id: "run".into(),
            label: "Run".into(),
            has_handler: true,
            ..ActionItem::default()
        }];
        let painted = [a.clone(), b.clone()];
        let painted_view = mk_view(&painted, &actions, &[]);
        state.handle_key(KeyEvent::ctrl(Key::Character('k')), &painted_view);
        assert!(state.action_panel.open);
        assert_eq!(
            state
                .action_panel
                .target_item
                .as_ref()
                .map(|item| item.id.clone()),
            Some(a.id.clone())
        );

        // A refresh removes A and leaves B selected at index 0. Activating the
        // panel must still target painted A, not B.
        let refreshed = [b.clone()];
        let refreshed_view = mk_view(&refreshed, &actions, &[]);
        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &refreshed_view);
        assert!(outcome.effects.iter().any(|effect| matches!(
            effect,
            Effect::InvokeActionHandler {
                selected_item_id: Some(id),
                action_id,
                ..
            } if id.as_str() == "a" && action_id == "run"
        )));
    }

    // ── Confirmation lifetime ───────────────────────────────────────────────

    #[test]
    fn superseded_confirmation_settles_old_as_cancelled() {
        let mut state = initial_state();
        let effects = state.apply(PaletteAction::RequestConfirm {
            options: ConfirmOptions {
                message: "First".into(),
                ..ConfirmOptions::default()
            },
        });
        assert!(effects.is_empty());
        let first_id = state.confirmation.pending.as_ref().unwrap().request_id;

        let effects = state.apply(PaletteAction::RequestConfirm {
            options: ConfirmOptions {
                message: "Second".into(),
                ..ConfirmOptions::default()
            },
        });
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::ConfirmationResolved {
                request_id,
                accepted: false
            } if *request_id == first_id
        )));
        let second_id = state.confirmation.pending.as_ref().unwrap().request_id;
        assert_ne!(first_id, second_id);
        assert_eq!(
            state.confirmation.pending.as_ref().unwrap().options.message,
            "Second"
        );

        let effects = state.apply(PaletteAction::ResolveConfirm { accepted: true });
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::ConfirmationResolved {
                request_id,
                accepted: true
            } if *request_id == second_id
        )));
        // Resolving again is a no-op (resolved exactly once).
        let effects = state.apply(PaletteAction::ResolveConfirm { accepted: false });
        assert!(effects.is_empty());
    }

    #[test]
    fn reset_and_dismiss_cancel_pending_confirmation_without_remembering() {
        let mut state = initial_state();
        let effects = state.apply(PaletteAction::RequestConfirm {
            options: ConfirmOptions {
                key: Some("delete-note".into()),
                message: "Delete?".into(),
                danger: true,
                ..ConfirmOptions::default()
            },
        });
        assert!(effects.is_empty());
        state.apply(PaletteAction::ToggleConfirmRemember);
        assert!(state.confirmation.pending.as_ref().unwrap().remember);
        let id = state.confirmation.pending.as_ref().unwrap().request_id;

        let effects = state.apply(PaletteAction::Dismiss);
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::ConfirmationResolved {
                request_id,
                accepted: false
            } if *request_id == id
        )));
        assert!(effects.iter().any(|e| matches!(e, Effect::HidePalette)));
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::PersistSuppressedConfirm { .. }))
        );
        assert!(state.confirmation.pending.is_none());
        assert!(!state.confirmation.suppressed_keys.contains("delete-note"));
        // No repeat settlement.
        let effects = state.apply(PaletteAction::ResolveConfirm { accepted: true });
        assert!(effects.is_empty());
    }

    #[test]
    fn confirmation_focus_remember_and_keyboard_contract() {
        let mut state = initial_state();
        state.apply(PaletteAction::RequestConfirm {
            options: ConfirmOptions {
                key: Some("delete-quicklink".into()),
                message: "Delete?".into(),
                ..ConfirmOptions::default()
            },
        });
        let empty = mk_view(&[], &[], &[]);

        // Enter confirms default focus; ArrowLeft/Tab toggles to cancel.
        state.handle_key(KeyEvent::new(Key::ArrowLeft), &empty);
        assert_eq!(
            state.confirmation.pending.as_ref().unwrap().focus,
            ConfirmFocus::Cancel
        );
        state.handle_key(KeyEvent::new(Key::Tab), &empty);
        assert_eq!(
            state.confirmation.pending.as_ref().unwrap().focus,
            ConfirmFocus::Confirm
        );
        // R toggles remember, Space toggles too (keyed prompt).
        state.handle_key(KeyEvent::new(Key::Character('R')), &empty);
        assert!(state.confirmation.pending.as_ref().unwrap().remember);
        state.handle_key(KeyEvent::new(Key::Character(' ')), &empty);
        assert!(!state.confirmation.pending.as_ref().unwrap().remember);
        // Unrelated keys are consumed but do nothing.
        let outcome = state.handle_key(KeyEvent::new(Key::Character('x')), &empty);
        assert!(outcome.handled);
        assert!(state.confirmation.pending.is_some());
        // Escape cancels without accepting.
        let outcome = state.handle_key(KeyEvent::new(Key::Escape), &empty);
        assert!(outcome.handled);
        assert!(outcome.effects.iter().any(|e| matches!(
            e,
            Effect::ConfirmationResolved {
                accepted: false,
                ..
            }
        )));
        assert!(state.confirmation.pending.is_none());

        // Unkeyed prompt ignores R/Space remember toggles.
        state.apply(PaletteAction::RequestConfirm {
            options: ConfirmOptions {
                message: "Plain".into(),
                ..ConfirmOptions::default()
            },
        });
        state.handle_key(KeyEvent::new(Key::Character('r')), &empty);
        assert!(!state.confirmation.pending.as_ref().unwrap().remember);

        // Positive remembered keyed confirmation persists suppression once.
        let effects = state.apply(PaletteAction::ResolveConfirm { accepted: true });
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::PersistSuppressedConfirm { .. }))
        );
        state.apply(PaletteAction::RequestConfirm {
            options: ConfirmOptions {
                key: Some("delete-quicklink".into()),
                message: "Delete?".into(),
                ..ConfirmOptions::default()
            },
        });
        state.apply(PaletteAction::ToggleConfirmRemember);
        let effects = state.apply(PaletteAction::ResolveConfirm { accepted: true });
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::PersistSuppressedConfirm { key } if key == "delete-quicklink"
        )));
        assert!(
            state
                .confirmation
                .suppressed_keys
                .contains("delete-quicklink")
        );
        // Persist effect precedes Resolved.
        let persist_pos = effects
            .iter()
            .position(|e| matches!(e, Effect::PersistSuppressedConfirm { .. }))
            .unwrap();
        let resolved_pos = effects
            .iter()
            .position(|e| matches!(e, Effect::ConfirmationResolved { accepted: true, .. }))
            .unwrap();
        assert!(persist_pos < resolved_pos);

        // Future keyed request resolves immediately true without pending.
        let effects = state.apply(PaletteAction::RequestConfirm {
            options: ConfirmOptions {
                key: Some("delete-quicklink".into()),
                message: "Again?".into(),
                ..ConfirmOptions::default()
            },
        });
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::ConfirmationResolved { accepted: true, .. }))
        );
        assert!(state.confirmation.pending.is_none());

        // Negative answer never suppresses, even with remember ticked.
        state.apply(PaletteAction::RequestConfirm {
            options: ConfirmOptions {
                key: Some("other-key".into()),
                message: "Other?".into(),
                ..ConfirmOptions::default()
            },
        });
        state.apply(PaletteAction::ToggleConfirmRemember);
        let effects = state.apply(PaletteAction::ResolveConfirm { accepted: false });
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::PersistSuppressedConfirm { .. }))
        );
        assert!(!state.confirmation.suppressed_keys.contains("other-key"));
    }

    #[test]
    fn suppressed_request_does_not_supersede_existing_pending_confirm() {
        let mut state = initial_state_with_suppressed_confirms(["remembered"]);
        state.apply(PaletteAction::RequestConfirm {
            options: ConfirmOptions {
                message: "Pending".into(),
                ..ConfirmOptions::default()
            },
        });
        let pending_id = state.confirmation.pending.as_ref().unwrap().request_id;
        let effects = state.apply(PaletteAction::RequestConfirm {
            options: ConfirmOptions {
                key: Some("remembered".into()),
                message: "Already allowed".into(),
                ..ConfirmOptions::default()
            },
        });
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::ConfirmationResolved { accepted: true, .. }))
        );
        assert_eq!(
            state.confirmation.pending.as_ref().map(|p| p.request_id),
            Some(pending_id)
        );
    }

    #[test]
    fn confirmation_keyboard_enter_uses_focus_confirm_or_cancel() {
        let mut state = initial_state();
        let empty = mk_view(&[], &[], &[]);
        state.apply(PaletteAction::RequestConfirm {
            options: ConfirmOptions {
                message: "Go?".into(),
                ..ConfirmOptions::default()
            },
        });
        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &empty);
        assert!(
            outcome
                .effects
                .iter()
                .any(|e| matches!(e, Effect::ConfirmationResolved { accepted: true, .. }))
        );
        assert!(state.confirmation.pending.is_none());

        state.apply(PaletteAction::RequestConfirm {
            options: ConfirmOptions {
                message: "Go?".into(),
                ..ConfirmOptions::default()
            },
        });
        state.handle_key(KeyEvent::new(Key::ArrowRight), &empty);
        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &empty);
        assert!(outcome.effects.iter().any(|e| matches!(
            e,
            Effect::ConfirmationResolved {
                accepted: false,
                ..
            }
        )));
        assert!(state.confirmation.pending.is_none());
    }

    // ── Slider, shortcuts, provider/context ─────────────────────────────────

    #[test]
    fn slider_keyboard_clamps_emits_and_enter_pops() {
        let mut state = initial_state();
        let mut slider = Step::new(
            "vol",
            "Volume",
            "",
            StepKind::Slider(SliderSpec {
                min: Some(0.0),
                max: Some(100.0),
                step: Some(10.0),
                icon: None,
            }),
        );
        slider.capabilities.has_on_slider_change = true;
        state.apply(PaletteAction::PushStep { step: slider });
        assert_eq!(state.slider_value, 0.0);

        let empty = mk_view(&[], &[], &[]);

        let outcome = state.handle_key(KeyEvent::new(Key::ArrowRight), &empty);
        assert!(outcome.handled);
        assert_eq!(state.slider_value, 10.0);
        assert!(outcome.effects.iter().any(|e| matches!(
            e,
            Effect::SliderChanged { value, step_id, .. }
                if *value == 10.0 && step_id.as_str() == "vol"
        )));
        // Left at min does not emit an effect.
        state.slider_value = 0.0;
        let outcome = state.handle_key(KeyEvent::new(Key::ArrowLeft), &empty);
        assert!(outcome.handled);
        assert!(outcome.effects.is_empty());
        // Clamp at max (Right/Up increase, Left/Down decrease).
        state.slider_value = 100.0;
        let outcome = state.handle_key(KeyEvent::new(Key::ArrowRight), &empty);
        assert!(outcome.handled);
        assert!(outcome.effects.is_empty());
        assert_eq!(state.slider_value, 100.0);

        // Enter confirms and pops (value kept; no hide).
        state.slider_value = 50.0;
        let outcome = state.handle_key(KeyEvent::new(Key::Enter), &empty);
        assert!(outcome.handled);
        assert!(
            !outcome
                .effects
                .iter()
                .any(|e| matches!(e, Effect::HidePalette))
        );
        assert!(state.step_stack.is_empty());

        // Stale SliderChangeFailed after pop is ignored.
        let effects = state.apply(PaletteAction::SliderChangeFailed {
            session: state.session_id,
            step_id: StepId::from("vol"),
            step_instance: StepInstanceId::new(99),
            error: "late".into(),
        });
        assert!(effects.is_empty());
        assert_eq!(state.error, None);
    }

    #[test]
    fn slider_seed_loading_is_request_guarded() {
        let mut state = initial_state();
        let mut slider = Step::new(
            "slider",
            "Slider",
            "",
            StepKind::Slider(SliderSpec {
                min: Some(0.0),
                max: Some(10.0),
                step: Some(1.0),
                icon: None,
            }),
        );
        slider.capabilities.has_load_slider_value = true;
        let effects = state.apply(PaletteAction::PushStep { step: slider });
        let request = effects
            .iter()
            .find_map(|e| match e {
                Effect::LoadSliderValue { request, .. } => Some(*request),
                _ => None,
            })
            .expect("slider load effect");
        // Loading is not the global loading lane (baseline does not set it).
        assert!(!state.loading);
        state.apply(PaletteAction::CompleteSliderLoad {
            request,
            result: Ok(7.0),
        });
        assert_eq!(state.slider_value, 7.0);
        // Duplicate stale completion ignored.
        state.apply(PaletteAction::CompleteSliderLoad {
            request,
            result: Ok(3.0),
        });
        assert_eq!(state.slider_value, 7.0);

        // Pushing a new slider cancels old and ignores old completion.
        let mut next = Step::new(
            "slider2",
            "Slider2",
            "",
            StepKind::Slider(SliderSpec::default()),
        );
        next.capabilities.has_load_slider_value = true;
        let effects = state.apply(PaletteAction::PushStep { step: next });
        let next_request = effects
            .iter()
            .find_map(|e| match e {
                Effect::LoadSliderValue { request, .. } => Some(*request),
                _ => None,
            })
            .unwrap();
        assert_ne!(next_request, request);
        state.apply(PaletteAction::CompleteSliderLoad {
            request,
            result: Ok(9.0),
        });
        assert_eq!(state.slider_value, 0.0);
        let outcome = state.handle_key(KeyEvent::new(Key::ArrowRight), &mk_view(&[], &[], &[]));
        assert!(has_cancel(
            &outcome.effects,
            next_request,
            RequestLane::SliderLoad
        ));
        let edited = state.slider_value;
        assert!(edited > 0.0);
        state.apply(PaletteAction::CompleteSliderLoad {
            request: next_request,
            result: Ok(9.0),
        });
        assert_eq!(state.slider_value, edited);
    }

    #[test]
    fn windows_shortcuts_emit_typed_effects() {
        let mut state = initial_state();
        let commands = [
            Command {
                label: "Settings".into(),
                has_root_step: true,
                ..command(SETTINGS_COMMAND_ID)
            },
            Command {
                label: "Mixer".into(),
                has_root_step: true,
                ..command(VOLUME_MIXER_COMMAND_ID)
            },
        ];
        let view = mk_view(&[], &[], &commands);

        let outcome = state.handle_key(KeyEvent::ctrl(Key::Character('g')), &view);
        assert_eq!(outcome.effects, vec![Effect::ToggleGameMode]);

        let outcome = state.handle_key(KeyEvent::ctrl(Key::Character(',')), &view);
        assert_eq!(outcome.effects, vec![Effect::OpenSettings]);

        let outcome = state.handle_key(KeyEvent::ctrl(Key::Character('m')), &view);
        assert_eq!(outcome.effects, vec![Effect::OpenVolumeMixer]);

        // Exact legacy @find mode disables footer shortcuts.
        state.apply(PaletteAction::SetQuery {
            query: "@find ".into(),
        });
        let outcome = state.handle_key(KeyEvent::ctrl(Key::Character(',')), &view);
        assert!(!outcome.handled);
        assert!(outcome.effects.is_empty());
        let outcome = state.handle_key(KeyEvent::ctrl(Key::Character('m')), &view);
        assert!(!outcome.handled);

        // Inside a step shortcuts are unavailable.
        let mut state = initial_state();
        state.apply(PaletteAction::PushStep { step: step("s") });
        let outcome = state.handle_key(KeyEvent::ctrl(Key::Character(',')), &view);
        assert!(!outcome.handled);
        let outcome = state.handle_key(KeyEvent::ctrl(Key::Character('m')), &view);
        assert!(!outcome.handled);
    }

    #[test]
    fn public_protocol_surface_smoke() {
        // Provider search is immediate (warmed snapshots); only the costly
        // @find fallback coalesces before Everything/walk.
        assert_eq!(FIND_DEBOUNCE_MS, 50);
        assert_eq!(PROVIDER_DEBOUNCE_MS, 0);
        assert_eq!(CommandId::new("c").as_str(), "c");
        assert_eq!(StepId::new("s").as_str(), "s");
        assert_eq!(ConfirmationRequestId::new(7).get(), 7);
        assert_eq!(StepInstanceId::new(3).get(), 3);
        let sources = [
            (CommandSource::Builtin, "builtin"),
            (CommandSource::Script, "script"),
            (CommandSource::App, "app"),
            (CommandSource::Window, "window"),
            (CommandSource::File, "file"),
            (CommandSource::Calculator, "calculator"),
            (CommandSource::System, "system"),
            (CommandSource::Quicklink, "quicklink"),
            (CommandSource::Clipboard, "clipboard"),
            (CommandSource::Bookmark, "bookmark"),
            (CommandSource::Note, "note"),
        ];
        for (source, expected) in sources {
            assert_eq!(source.as_str(), expected);
        }
        let field = FormField {
            id: "f".into(),
            label: "F".into(),
            field_type: FormFieldType::Checkbox,
            placeholder: None,
            description: None,
            default_value: Some(FormValue::Bool(true)),
            options: vec![FormFieldOption {
                label: "Opt".into(),
                value: "opt".into(),
            }],
        };
        assert_eq!(FormFieldType::Text, FormFieldType::default());
        let _other_field_types = [FormFieldType::Textarea, FormFieldType::Dropdown];
        let _other_values = [FormValue::Null, FormValue::Text("t".into())];
        let form = Step::new(
            "f",
            "F",
            "",
            StepKind::Form {
                fields: vec![field],
                submit_label: Some("Save".into()),
                can_submit: true,
            },
        );
        assert!(form.is_form_step());
        let mixer = Step::new("m", "Mixer", "", StepKind::VolumeMixer);
        assert!(mixer.is_volume_mixer_step());
        let grid = Step::new("g", "Grid", "", StepKind::Grid { columns: Some(4) });
        assert!(grid.is_grid_step());
        let replacement = StepResult::Replace(step("next"));
        assert_eq!(
            replacement.replaced_step().map(|step| step.id.as_str()),
            Some("next")
        );
        assert!(StepResult::Stay.replaced_step().is_none());
        assert_eq!(commands_to_items(&[command("a")]).len(), 1);
        let mut state = initial_state();
        assert_eq!(state.step_cache_key(), CacheKey::Root);
        state.apply(PaletteAction::PushStep { step: step("s") });
        assert_eq!(state.step_cache_key(), CacheKey::Step(StepId::from("s")));

        state.action_panel = ActionPanelState {
            open: true,
            selected_index: 9,
            root_items: vec![ActionItem {
                id: "only".into(),
                label: "Only".into(),
                ..ActionItem::default()
            }],
            menu_stack: Vec::new(),
            target_item: None,
        };
        assert_eq!(state.action_panel.effective_index(), 0);
        assert_eq!(state.effective_action_index(), 0);

        state.apply(PaletteAction::RequestConfirm {
            options: ConfirmOptions {
                message: "Confirm".into(),
                ..ConfirmOptions::default()
            },
        });
        state.apply(PaletteAction::SetConfirmFocus {
            focus: ConfirmFocus::Cancel,
        });
        assert_eq!(
            state.confirmation.pending.as_ref().unwrap().focus,
            ConfirmFocus::Cancel
        );

        let mut slider_state = initial_state();
        let mut slider = Step::new(
            "slider",
            "Slider",
            "",
            StepKind::Slider(SliderSpec {
                min: Some(0.0),
                max: Some(10.0),
                step: Some(1.0),
                icon: None,
            }),
        );
        slider.capabilities.has_on_slider_change = true;
        slider_state.apply(PaletteAction::PushStep { step: slider });
        let effects = slider_state.apply(PaletteAction::SetSliderValue { value: 4.0 });
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::SliderChanged { value, .. } if *value == 4.0
        )));
        assert_eq!(slider_state.slider_value, 4.0);
    }

    #[test]
    fn reset_keeps_root_cache_and_suppression_but_clears_session_state() {
        let mut state = initial_state_with_suppressed_confirms(["remembered"]);
        state.apply(PaletteAction::SetItems {
            target: CacheKey::Root,
            items: vec![item("root", "Root")],
            preserve_selection: true,
        });
        state.apply(PaletteAction::SetItems {
            target: CacheKey::Folder,
            items: vec![item("folder", "Folder")],
            preserve_selection: false,
        });
        state.folder_loaded = true;
        state.query = "dirty".into();
        state.error = Some("err".into());
        state.loading = true;
        state.selected_index = 3;
        state.apply(PaletteAction::PushStep { step: step("s") });

        let effects = state.apply(PaletteAction::Reset);
        assert!(effects.is_empty());
        assert_eq!(state.query, "");
        assert!(state.step_stack.is_empty());
        assert!(state.selection_stack.is_empty());
        assert_eq!(state.selected_index, 0);
        assert!(!state.loading);
        assert_eq!(state.error, None);
        assert_eq!(state.session_id.get(), 2);
        assert_eq!(state.cached_items(&CacheKey::Root).len(), 1);
        assert!(state.cached_items(&CacheKey::Folder).is_empty());
        assert!(!state.folder_loaded);
        assert!(state.confirmation.suppressed_keys.contains("remembered"));
        assert!(state.confirmation.pending.is_none());
        assert!(!state.action_panel.open);
        assert!(state.provider_commands.is_empty());
    }

    #[test]
    fn literal_at_queries_run_providers_and_only_legacy_tokens_enter_modes() {
        let mut state = initial_state();
        for literal in ["@team", "alice@example.com"] {
            let effects = state.apply(PaletteAction::SetQuery {
                query: literal.into(),
            });
            assert!(effects.iter().any(|effect| matches!(
                effect,
                Effect::SearchProviders { query, .. } if query == literal
            )));
            assert!(
                !effects
                    .iter()
                    .any(|effect| matches!(effect, Effect::LoadGlobalFiles { .. }))
            );
            let at = state.at_mode();
            assert_eq!(at.at_raw, None);
            assert!(!at.find_mode && !at.folder_mode && !at.web_mode);
        }
        // Exact legacy token + space keeps the old mode silently.
        let effects = state.apply(PaletteAction::SetQuery {
            query: "@find report".into(),
        });
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::LoadGlobalFiles { query, .. } if query == "report"
        )));
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::SearchProviders { .. }))
        );
        assert!(
            effects
                .iter()
                .all(|effect| !matches!(effect, Effect::LoadInlineFiles { .. }))
        );
        // "@find" without the space is ordinary literal search.
        let effects = state.apply(PaletteAction::SetQuery {
            query: "@find".into(),
        });
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::SearchProviders { query, .. } if query == "@find"
        )));
        assert!(!state.at_mode().find_mode);
    }

    #[test]
    fn file_intent_and_pending_inline_lookup_keep_files_first() {
        assert!(query_has_file_intent("report.pdf"));
        assert!(query_has_file_intent("invoice april.xlsx"));
        assert!(query_has_file_intent("C:/docs/report"));
        assert!(query_has_file_intent("docs\\report"));
        assert!(query_has_file_intent("main.rs"));
        assert!(query_has_file_intent("C:\\x"));
        assert!(query_has_file_intent(".env"));
        assert!(!query_has_file_intent("weather tomorrow"));
        assert!(!query_has_file_intent("alice@example.com"));
        assert!(!query_has_file_intent("v1.2"));
        assert!(inline_file_eligible("abc"));
        assert!(inline_file_eligible("a/"));
        assert!(!inline_file_eligible("ab"));
        assert!(!inline_file_eligible("a b"));

        let pending = build_root_fallback_items("weather tomorrow", true, false);
        assert_eq!(pending[0].id.as_str(), FALLBACK_FILES_ID);
        assert_eq!(pending[1].id.as_str(), "fallback:web");
        let settled = build_root_fallback_items("weather tomorrow", false, false);
        assert_eq!(settled[0].id.as_str(), "fallback:web");
        assert_eq!(settled[1].id.as_str(), FALLBACK_FILES_ID);
        let intent = build_root_fallback_items("report.pdf", false, false);
        // File intent keeps files at row 0 even when the pending flag is off.
        assert_eq!(intent[0].id.as_str(), FALLBACK_FILES_ID);
        assert_eq!(intent[1].id.as_str(), "fallback:web");
        let intent_first = build_root_fallback_items("report.pdf", true, true);
        assert_eq!(intent_first[0].id.as_str(), FALLBACK_FILES_ID);
        assert_eq!(intent_first[1].id.as_str(), FALLBACK_SEARCH_FOLDER_ID);
        assert_eq!(intent_first[2].id.as_str(), "fallback:web");
        assert_eq!(intent_first[3].id.as_str(), "fallback:github");
    }

    #[test]
    fn urls_are_not_file_intent_and_settle_with_web_first() {
        for url in [
            "example.com",
            "example.org",
            "example.net",
            "sub.example.co.uk",
            "my-app.io",
            "site.dev",
            "app.app",
            "https://example.com",
            "http://example.com/path/to/report.pdf",
            "HTTPS://example.com/file.txt",
        ] {
            assert!(
                !query_has_file_intent(url),
                "{url:?} must not be treated as file intent"
            );
            let settled = build_root_fallback_items(url, false, false);
            assert_eq!(
                settled[0].id.as_str(),
                "fallback:web",
                "{url:?} settled fallback must lead with web search"
            );
        }
        // Relative-looking paths and non-web extensions remain file intent.
        for file in ["report.pdf", "main.rs", "C:\\x", ".env", "docs\\report.com"] {
            assert!(
                query_has_file_intent(file),
                "{file:?} must remain file intent"
            );
            let settled = build_root_fallback_items(file, false, false);
            assert_eq!(
                settled[0].id.as_str(),
                FALLBACK_FILES_ID,
                "{file:?} fallback must lead with files"
            );
        }
    }

    #[test]
    fn inline_requests_carry_revision_and_drop_stale_session_completions() {
        let mut state = initial_state();
        let effects = state.apply(PaletteAction::SetQuery {
            query: "alpha".into(),
        });
        let request_a = effects
            .iter()
            .find_map(|effect| match effect {
                Effect::LoadInlineFiles {
                    request,
                    session,
                    query,
                    query_revision,
                } => Some((*request, *session, query.clone(), *query_revision)),
                _ => None,
            })
            .expect("inline request");
        assert_eq!(request_a.2, "alpha");
        assert_eq!(request_a.3, state.query_revision);
        assert!(state.inline_pending());
        assert!(state.inline_files.is_none());

        // A -> B -> A: old completion carries the old request/revision.
        let effects = state.apply(PaletteAction::SetQuery {
            query: "beta".into(),
        });
        let request_b = effects
            .iter()
            .find_map(|effect| match effect {
                Effect::LoadInlineFiles { request, .. } => Some(*request),
                _ => None,
            })
            .expect("beta inline request");
        assert!(has_cancel(&effects, request_a.0, RequestLane::InlineFiles));
        let effects = state.apply(PaletteAction::SetQuery {
            query: "alpha".into(),
        });
        let request_a2 = effects
            .iter()
            .find_map(|effect| match effect {
                Effect::LoadInlineFiles {
                    request,
                    query_revision,
                    ..
                } => Some((*request, *query_revision)),
                _ => None,
            })
            .expect("second alpha inline request");
        assert_ne!(request_a2.0, request_a.0);
        assert_ne!(request_a2.1, request_a.3);
        let stale_result = InlineFileResults {
            query: "alpha".into(),
            items: vec![item("file:C:/stale.txt", "stale.txt")],
            has_more: false,
            best_class: None,
        };
        state.apply(PaletteAction::CompleteInlineFiles {
            request: request_a.0,
            session: request_a.1,
            query_revision: request_a.3,
            result: Ok(stale_result.clone()),
        });
        assert!(state.inline_files.is_none());
        assert!(state.inline_pending());
        // Wrong session/revision from the current request is also rejected.
        state.apply(PaletteAction::CompleteInlineFiles {
            request: request_a2.0,
            session: SessionId::new(state.session_id.get() + 99),
            query_revision: request_a2.1,
            result: Ok(stale_result.clone()),
        });
        state.apply(PaletteAction::CompleteInlineFiles {
            request: request_a2.0,
            session: state.session_id,
            query_revision: request_a2.1.wrapping_sub(1),
            result: Ok(stale_result.clone()),
        });
        assert!(state.inline_files.is_none());

        let fresh = InlineFileResults {
            query: "alpha".into(),
            items: vec![item("file:C:/fresh.txt", "fresh.txt")],
            has_more: false,
            best_class: None,
        };
        let effect_before = state.async_result_revision;
        state.apply(PaletteAction::CompleteInlineFiles {
            request: request_a2.0,
            session: state.session_id,
            query_revision: request_a2.1,
            result: Ok(fresh.clone()),
        });
        assert!(!state.inline_pending());
        assert_eq!(state.inline_files, Some(fresh));
        assert_eq!(state.async_result_revision, effect_before + 1);

        // Dismiss cancels in-flight work; the next session drops late results.
        let effects = state.apply(PaletteAction::SetQuery {
            query: "gamma".into(),
        });
        let request_g = effects
            .iter()
            .find_map(|effect| match effect {
                Effect::LoadInlineFiles { request, .. } => Some(*request),
                _ => None,
            })
            .unwrap();
        let effects = state.apply(PaletteAction::Dismiss);
        assert!(has_cancel(&effects, request_g, RequestLane::InlineFiles));
        let old_session = SessionId::new(state.session_id.get() - 1);
        state.apply(PaletteAction::CompleteInlineFiles {
            request: request_g,
            session: old_session,
            query_revision: state.query_revision,
            result: Ok(InlineFileResults {
                query: "gamma".into(),
                items: vec![item("file:C:/late.txt", "late.txt")],
                has_more: false,
                best_class: None,
            }),
        });
        assert!(state.inline_files.is_none());
        let _ = request_b;
    }

    #[test]
    fn root_scope_carries_query_restores_selection_and_clears_on_empty_query() {
        let mut state = initial_state();
        state.apply(PaletteAction::SetQuery {
            query: "report".into(),
        });
        state.apply(PaletteAction::SetSelection { index: 1 });
        let inline = InlineFileResults {
            query: "report".into(),
            items: vec![item("file:C:/report.txt", "report.txt")],
            has_more: true,
            best_class: None,
        };
        let request = state.requests.inline_files.as_ref().unwrap().id;
        state.apply(PaletteAction::CompleteInlineFiles {
            request,
            session: state.session_id,
            query_revision: state.query_revision,
            result: Ok(inline.clone()),
        });
        let anchor = ItemId::from("file:C:/report.txt");
        let effects = state.apply(PaletteAction::EnterRootScope {
            kind: RootScopeKind::Files,
            query: "report".into(),
            return_selected_id: Some(anchor.clone()),
        });
        assert_eq!(state.query, "report");
        assert_eq!(
            state.root_scope.as_ref().map(|scope| scope.kind),
            Some(RootScopeKind::Files)
        );
        assert!(state.at_mode().find_mode);
        assert_eq!(state.at_mode().find_query, "report");
        assert_eq!(state.selected_index, 0);
        assert!(state.inline_files.is_none());
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::LoadGlobalFiles { query, .. } if query == "report"
        )));
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::SearchProviders { .. }))
        );

        // Typing filters the dedicated view; Escape restores root query,
        // selection anchor and previous inline file rows.
        state.apply(PaletteAction::SetQuery {
            query: "rep".into(),
        });
        assert_eq!(state.at_mode().find_query, "rep");
        let effects = state.apply(PaletteAction::ExitRootScope);
        assert!(state.root_scope.is_none());
        assert_eq!(state.query, "report");
        assert_eq!(state.selected_index, 1);
        assert_eq!(state.selection_anchor, Some(anchor.clone()));
        assert_eq!(state.inline_files, Some(inline));
        assert!(state.user_interacted);
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::SearchProviders { query, .. } if query == "report"
        )));
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::LoadInlineFiles { query, .. } if query == "report"
        )));

        // Entering folder scope and clearing the query returns to normal root
        // browsing with an empty query.
        state.apply(PaletteAction::EnterRootScope {
            kind: RootScopeKind::Folder,
            query: "report".into(),
            return_selected_id: Some(anchor.clone()),
        });
        assert!(state.at_mode().folder_mode);
        let effects = state.apply(PaletteAction::SetQuery {
            query: String::new(),
        });
        assert!(state.root_scope.is_none());
        assert_eq!(state.query, "");
        assert_eq!(state.at_mode().at_raw, None);
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::SearchProviders { .. }))
        );
        assert!(state.provider_commands.is_empty());
    }
}
