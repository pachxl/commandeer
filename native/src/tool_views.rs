//! Auxiliary read-only Windows-native tool pages for the GPUI palette.
//!
//! This module provides one self-contained GPUI entity, [`ToolViews`], with
//! keyboard-first browse pages for System Stats, Processes, and Clipboard
//! History. It follows the same focus/worker shape as `mixer.rs`: callers call
//! [`ToolViews::show`] with a [`ToolPage`] and receive [`Closed`] when Escape is
//! pressed. Data arrives from explicit [`ToolSources`] callbacks on a worker
//! thread; the view never touches process termination, clipboard writes, or the
//! live clipboard monitor.

use std::{
    collections::HashMap,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, mpsc},
    time::Duration,
};

use commandeer_services::{AppPaths, CLIPBOARD_MAX_HISTORY, ClipboardDb, ClipboardItem};
use commandeer_windows::{
    process::{self, ProcessInfo},
    stats::{self, SystemStats},
};
use gpui::{
    App, Context, EventEmitter, FocusHandle, KeyBinding, Rgba, Role, SharedString, Task, Window,
    actions, div, prelude::*, px, relative, rgb, rgba,
};

actions!(tool_views, [Close, Previous, Next, Refresh]);

const POLL_INTERVAL: Duration = Duration::from_secs(1);
const MIB: f64 = 1024.0 * 1024.0;
const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// Emitted when a tool page asks the host palette to return to the root list.
pub struct Closed;

/// Stable identity and labels for the tool pages that can be shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolPage {
    SystemStats,
    Processes,
    ClipboardHistory,
}

impl ToolPage {
    pub const ALL: [Self; 3] = [Self::SystemStats, Self::Processes, Self::ClipboardHistory];

    pub fn command_id(self) -> &'static str {
        match self {
            Self::SystemStats => "tool:system-stats",
            Self::Processes => "tool:processes",
            Self::ClipboardHistory => "tool:clipboard-history",
        }
    }

    /// Canonical IDs plus the legacy step/command IDs used by the reference.
    pub fn from_command_id(id: &str) -> Option<Self> {
        match id {
            "tool:system-stats" | "builtin:system-stats" | "system:stats" => {
                Some(Self::SystemStats)
            }
            "tool:processes" | "builtin:kill-process" | "process:kill" => Some(Self::Processes),
            "tool:clipboard-history" | "clipboard:history" => Some(Self::ClipboardHistory),
            _ => None,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::SystemStats => "System Stats",
            Self::Processes => "Processes",
            Self::ClipboardHistory => "Clipboard History",
        }
    }
}

pub type ToolResult<T> = Result<T, String>;

/// Typed data callbacks injected by the composition root.
///
/// Closures run on the tool worker thread. `windows` uses only read-only
/// service entry points: `stats::system_stats`, `process::list_processes`, and
/// `ClipboardDb::{open, read_all}`. It never calls `kill_process`, never starts
/// the clipboard monitor, never reads or writes the live clipboard, and never
/// mutates clipboard history.
#[derive(Clone)]
pub struct ToolSources {
    pub system_stats: Arc<dyn Fn() -> ToolResult<SystemStats> + Send + Sync>,
    pub processes: Arc<dyn Fn() -> ToolResult<Vec<ProcessInfo>> + Send + Sync>,
    pub clipboard_history: Arc<dyn Fn() -> ToolResult<Vec<ClipboardItem>> + Send + Sync>,
}

impl ToolSources {
    pub fn new(
        system_stats: impl Fn() -> ToolResult<SystemStats> + Send + Sync + 'static,
        processes: impl Fn() -> ToolResult<Vec<ProcessInfo>> + Send + Sync + 'static,
        clipboard_history: impl Fn() -> ToolResult<Vec<ClipboardItem>> + Send + Sync + 'static,
    ) -> Self {
        Self {
            system_stats: Arc::new(system_stats),
            processes: Arc::new(processes),
            clipboard_history: Arc::new(clipboard_history),
        }
    }

    pub fn windows(paths: AppPaths) -> Self {
        Self::new(
            || Ok(stats::system_stats()),
            process::list_processes,
            move || {
                let db = ClipboardDb::open(&paths)?;
                db.read_all(CLIPBOARD_MAX_HISTORY)
            },
        )
    }
}

/// Default visual tokens matching the Default palette, with legacy semantic
/// utilization colors. Callers may replace only the palette colors via
/// [`ToolViews::set_theme`].
#[derive(Clone, Copy)]
pub struct ToolTheme {
    pub background: Rgba,
    pub foreground: Rgba,
    pub muted: Rgba,
    pub accent: Rgba,
    pub divider: Rgba,
    pub border: Rgba,
    pub healthy: Rgba,
    pub warning: Rgba,
    pub critical: Rgba,
}

impl Default for ToolTheme {
    fn default() -> Self {
        Self {
            background: rgba(0x1a1b26d9),
            foreground: rgb(0xc0caf5),
            muted: rgb(0x565f89),
            accent: rgb(0x7aa2f7),
            divider: rgba(0x565f8940),
            border: rgba(0x565f8973),
            healthy: rgb(0x30d158),
            warning: rgb(0xff9f0a),
            critical: rgb(0xff453a),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatLevel {
    Pending,
    Healthy,
    Warning,
    Critical,
}

impl StatLevel {
    pub fn color(self, theme: ToolTheme) -> Rgba {
        match self {
            Self::Pending => theme.muted,
            Self::Healthy => theme.healthy,
            Self::Warning => theme.warning,
            Self::Critical => theme.critical,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatCell {
    pub id: &'static str,
    pub label: &'static str,
    pub percent: Option<u8>,
    pub detail: Option<String>,
    pub level: StatLevel,
}

/// Clamp and round like the reference `StatCell`: non-finite and missing values
/// stay pending instead of rendering a bogus gauge.
pub fn normalized_percent(value: f32) -> Option<u8> {
    if !value.is_finite() {
        return None;
    }
    Some(value.clamp(0.0, 100.0).round() as u8)
}

pub fn stat_level(percent: u8) -> StatLevel {
    if percent >= 90 {
        StatLevel::Critical
    } else if percent >= 75 {
        StatLevel::Warning
    } else {
        StatLevel::Healthy
    }
}

pub fn format_gb(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / GIB)
}

fn stat_cell(
    id: &'static str,
    label: &'static str,
    value: Option<f32>,
    detail: Option<String>,
) -> StatCell {
    let percent = value.and_then(normalized_percent);
    let level = percent.map_or(StatLevel::Pending, stat_level);
    StatCell {
        id,
        label,
        percent,
        detail,
        level,
    }
}

/// Build the three Default stat cells (CPU, RAM, GPU) from an optional snapshot.
pub fn stat_cells(stats: Option<&SystemStats>) -> Vec<StatCell> {
    let ram_detail = stats.filter(|stats| stats.mem_total > 0).map(|stats| {
        format!(
            "{}/{} GB",
            format_gb(stats.mem_used),
            format_gb(stats.mem_total)
        )
    });
    vec![
        stat_cell("cpu", "CPU", stats.map(|stats| stats.cpu), None),
        stat_cell(
            "ram",
            "RAM",
            stats.map(|stats| stats.mem_percent),
            ram_detail,
        ),
        stat_cell("gpu", "GPU", stats.and_then(|stats| stats.gpu), None),
    ]
}

/// Process rows grouped by executable name without losing the first spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessGroup {
    pub id: String,
    pub name: String,
    pub pids: Vec<u32>,
    pub memory_bytes: u64,
    pub exe_path: Option<String>,
}

pub fn format_memory(bytes: u64) -> String {
    let bytes = bytes as f64;
    if bytes >= GIB {
        format!("{:.1} GB", bytes / GIB)
    } else {
        format!("{} MB", (bytes / MIB).round() as u64)
    }
}

pub fn process_group_sublabel(group: &ProcessGroup) -> String {
    let memory = format_memory(group.memory_bytes);
    if group.pids.len() > 1 {
        format!("{} processes · {memory}", group.pids.len())
    } else {
        memory
    }
}

/// Group processes case-insensitively by name, sum working sets, and sort by
/// descending memory while preserving first-seen order for equal memory.
pub fn group_processes(processes: &[ProcessInfo]) -> Vec<ProcessGroup> {
    let mut index_by_name: HashMap<String, usize> = HashMap::new();
    let mut groups: Vec<ProcessGroup> = Vec::new();
    for process in processes {
        let key = process.name.to_lowercase();
        let index = match index_by_name.get(&key) {
            Some(&index) => index,
            None => {
                let index = groups.len();
                groups.push(ProcessGroup {
                    id: format!("process:{key}"),
                    name: process.name.clone(),
                    pids: Vec::new(),
                    memory_bytes: 0,
                    exe_path: None,
                });
                index_by_name.insert(key, index);
                index
            }
        };
        let group = &mut groups[index];
        group.pids.push(process.pid);
        group.memory_bytes = group.memory_bytes.saturating_add(process.memory_bytes);
        if group.exe_path.is_none() {
            group.exe_path = process.exe_path.clone();
        }
    }
    groups.sort_by_key(|group| std::cmp::Reverse(group.memory_bytes));
    groups
}

fn process_ids(groups: &[ProcessGroup]) -> Vec<String> {
    groups.iter().map(|group| group.id.clone()).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardKind {
    Link,
    Email,
    Text,
}

impl ClipboardKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Link => "link",
            Self::Email => "email",
            Self::Text => "text",
        }
    }
}

fn is_email(text: &str) -> bool {
    if text
        .chars()
        .any(|character| character.is_whitespace() || character == '\u{feff}')
    {
        return false;
    }
    let Some((local, domain)) = text.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return false;
    }
    domain
        .match_indices('.')
        .any(|(index, _)| index > 0 && index + 1 < domain.len())
}

pub fn clipboard_kind(text: &str) -> ClipboardKind {
    let bytes = text.as_bytes();
    let link = (bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://"))
        || (bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://"));
    if link {
        ClipboardKind::Link
    } else if is_email(text) {
        ClipboardKind::Email
    } else {
        ClipboardKind::Text
    }
}

fn take_utf16_units(text: &str, limit: usize) -> String {
    let mut used = 0;
    let mut output = String::new();
    for character in text.chars() {
        let width = character.len_utf16();
        if used + width > limit {
            break;
        }
        used += width;
        output.push(character);
    }
    output
}

/// One-line clipboard label matching the reference's 80-unit slice and LF
/// replacement without ever splitting a surrogate pair.
pub fn clipboard_label(text: &str) -> String {
    take_utf16_units(text, 80).replace('\n', " ")
}

/// JS string length equivalent (`text.length` counts UTF-16 units).
pub fn clipboard_length(text: &str) -> usize {
    text.encode_utf16().count()
}

pub fn clipboard_time_label(copied_at: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(copied_at)
        .map(|timestamp| {
            timestamp
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|_| copied_at.to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardRow {
    pub id: String,
    pub label: String,
    pub copied_label: String,
    pub kind: ClipboardKind,
    pub length: usize,
}

impl ClipboardRow {
    fn from_item(item: ClipboardItem) -> Self {
        let label = clipboard_label(&item.text);
        let kind = clipboard_kind(&item.text);
        let length = clipboard_length(&item.text);
        let copied_label = clipboard_time_label(&item.copied_at);
        Self {
            id: format!("clipboard:{}", item.id),
            label,
            copied_label,
            kind,
            length,
        }
    }
}

pub fn clipboard_rows(items: Vec<ClipboardItem>) -> Vec<ClipboardRow> {
    items.into_iter().map(ClipboardRow::from_item).collect()
}

fn clipboard_ids(rows: &[ClipboardRow]) -> Vec<String> {
    rows.iter().map(|row| row.id.clone()).collect()
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Selection {
    index: usize,
    id: Option<String>,
}

impl Selection {
    /// Keep selection on the same stable row ID when rows are reordered or
    /// refreshed; if it disappeared, clamp the previous index into the new list.
    fn reconcile(&mut self, ids: &[String]) {
        if ids.is_empty() {
            self.index = 0;
            self.id = None;
            return;
        }
        if let Some(index) = self
            .id
            .as_deref()
            .and_then(|selected| ids.iter().position(|id| id == selected))
        {
            self.index = index;
            return;
        }
        let index = self.index.min(ids.len() - 1);
        self.index = index;
        self.id = Some(ids[index].clone());
    }

    fn select(&mut self, index: usize, id: String) {
        self.index = index;
        self.id = Some(id);
    }

    fn step(&mut self, delta: isize, ids: &[String]) {
        if ids.is_empty() {
            self.index = 0;
            self.id = None;
            return;
        }
        let last = ids.len() - 1;
        let index = if delta < 0 {
            self.index.min(last).saturating_sub(1)
        } else {
            (self.index.min(last) + 1).min(last)
        };
        self.index = index;
        self.id = Some(ids[index].clone());
    }
}

struct PageState<T> {
    data: Option<T>,
    loading: bool,
    error: Option<String>,
}

impl<T> Default for PageState<T> {
    fn default() -> Self {
        Self {
            data: None,
            loading: false,
            error: None,
        }
    }
}

impl<T> PageState<T> {
    fn loading() -> Self {
        Self {
            data: None,
            loading: true,
            error: None,
        }
    }

    fn reset(&mut self) {
        *self = Self::default();
    }

    fn begin_refresh(&mut self) {
        self.loading = true;
        self.error = None;
    }

    fn succeed(&mut self, data: T) {
        self.data = Some(data);
        self.loading = false;
        self.error = None;
    }

    fn fail(&mut self, error: String) {
        self.loading = false;
        self.error = Some(error);
    }
}

#[derive(Debug, Clone)]
pub enum ToolSnapshot {
    SystemStats(Result<SystemStats, String>),
    Processes(Result<Vec<ProcessInfo>, String>),
    ClipboardHistory(Result<Vec<ClipboardItem>, String>),
}

struct Publication {
    page: ToolPage,
    generation: u64,
    snapshot: ToolSnapshot,
}

#[derive(Clone, Copy)]
enum Request {
    Refresh,
}

struct Worker {
    requests: mpsc::Sender<Request>,
    _task: Task<()>,
}

fn guarded<T>(run: impl FnOnce() -> ToolResult<T>) -> ToolResult<T> {
    match catch_unwind(AssertUnwindSafe(run)) {
        Ok(result) => result,
        Err(_) => Err("The data source stopped unexpectedly".to_owned()),
    }
}

fn sample_snapshot(page: ToolPage, sources: &ToolSources) -> ToolSnapshot {
    match page {
        ToolPage::SystemStats => ToolSnapshot::SystemStats(guarded(|| (sources.system_stats)())),
        ToolPage::Processes => ToolSnapshot::Processes(guarded(|| (sources.processes)())),
        ToolPage::ClipboardHistory => {
            ToolSnapshot::ClipboardHistory(guarded(|| (sources.clipboard_history)()))
        }
    }
}

fn run_worker(
    page: ToolPage,
    generation: u64,
    sources: ToolSources,
    requests: mpsc::Receiver<Request>,
    publications: async_channel::Sender<Publication>,
) {
    loop {
        let snapshot = sample_snapshot(page, &sources);
        if publications
            .send_blocking(Publication {
                page,
                generation,
                snapshot,
            })
            .is_err()
        {
            return;
        }
        match page {
            ToolPage::SystemStats => match requests.recv_timeout(POLL_INTERVAL) {
                Ok(Request::Refresh) | Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            },
            ToolPage::Processes | ToolPage::ClipboardHistory => match requests.recv() {
                Ok(Request::Refresh) => continue,
                Err(_) => return,
            },
        }
    }
}

fn list_note(loading: bool, count: Option<usize>, noun: &str) -> String {
    match (loading, count) {
        (true, None) => "Loading…".to_owned(),
        (true, Some(_)) => "Refreshing…".to_owned(),
        (false, Some(count)) => format!("{count} {noun}"),
        (false, None) => String::new(),
    }
}

pub struct ToolViews {
    focus: FocusHandle,
    page: Option<ToolPage>,
    sources: ToolSources,
    generation: u64,
    worker: Option<Worker>,
    stats: PageState<SystemStats>,
    processes: PageState<Vec<ProcessGroup>>,
    clipboard: PageState<Vec<ClipboardRow>>,
    process_selection: Selection,
    clipboard_selection: Selection,
    theme: ToolTheme,
}

impl EventEmitter<Closed> for ToolViews {}

impl ToolViews {
    pub fn new(cx: &mut Context<Self>, sources: ToolSources) -> Self {
        Self {
            focus: cx.focus_handle(),
            page: None,
            sources,
            generation: 0,
            worker: None,
            stats: PageState::default(),
            processes: PageState::default(),
            clipboard: PageState::default(),
            process_selection: Selection::default(),
            clipboard_selection: Selection::default(),
            theme: ToolTheme::default(),
        }
    }

    pub fn set_theme(&mut self, theme: ToolTheme, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    pub fn show(&mut self, page: ToolPage, window: &mut Window, cx: &mut Context<Self>) {
        if self.page == Some(page) && self.worker.is_some() {
            window.focus(&self.focus, cx);
            return;
        }
        self.worker = None;
        self.page = Some(page);
        self.reset_page(page);
        window.focus(&self.focus, cx);
        self.start_worker(page, cx);
        cx.notify();
    }

    pub fn hide(&mut self) {
        self.worker = None;
        self.page = None;
        self.generation = self.generation.wrapping_add(1);
        self.stats.reset();
        self.processes.reset();
        self.clipboard.reset();
        self.process_selection = Selection::default();
        self.clipboard_selection = Selection::default();
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.page else {
            return;
        };
        let sent = self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.requests.send(Request::Refresh).is_ok());
        if sent {
            self.begin_refresh(page);
        } else {
            self.worker = None;
            self.reset_page(page);
            self.start_worker(page, cx);
        }
        cx.notify();
    }

    fn reset_page(&mut self, page: ToolPage) {
        match page {
            ToolPage::SystemStats => self.stats = PageState::loading(),
            ToolPage::Processes => {
                self.processes = PageState::loading();
                self.process_selection = Selection::default();
            }
            ToolPage::ClipboardHistory => {
                self.clipboard = PageState::loading();
                self.clipboard_selection = Selection::default();
            }
        }
    }

    fn begin_refresh(&mut self, page: ToolPage) {
        match page {
            ToolPage::SystemStats => self.stats.begin_refresh(),
            ToolPage::Processes => self.processes.begin_refresh(),
            ToolPage::ClipboardHistory => self.clipboard.begin_refresh(),
        }
    }

    fn fail_page(&mut self, page: ToolPage, error: String) {
        match page {
            ToolPage::SystemStats => self.stats.fail(error),
            ToolPage::Processes => self.processes.fail(error),
            ToolPage::ClipboardHistory => self.clipboard.fail(error),
        }
    }

    fn start_worker(&mut self, page: ToolPage, cx: &mut Context<Self>) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let (request_tx, request_rx) = mpsc::channel();
        let (state_tx, state_rx) = async_channel::bounded(2);
        let sources = self.sources.clone();
        match std::thread::Builder::new()
            .name("commandeer-tool-views".into())
            .spawn(move || run_worker(page, generation, sources, request_rx, state_tx))
        {
            Ok(_) => {}
            Err(error) => {
                self.fail_page(page, format!("Could not start the data worker: {error}"));
                return;
            }
        }
        let listener = cx.spawn(async move |this, cx| {
            while let Ok(publication) = state_rx.recv().await {
                if this
                    .update(cx, |this, cx| this.apply_publication(publication, cx))
                    .is_err()
                {
                    return;
                }
            }
        });
        self.worker = Some(Worker {
            requests: request_tx,
            _task: listener,
        });
    }

    fn apply_publication(&mut self, publication: Publication, cx: &mut Context<Self>) -> bool {
        if self.page != Some(publication.page) || publication.generation != self.generation {
            return false;
        }
        match publication.snapshot {
            ToolSnapshot::SystemStats(result) => match result {
                Ok(stats) => self.stats.succeed(stats),
                Err(error) => self.stats.fail(error),
            },
            ToolSnapshot::Processes(result) => match result {
                Ok(processes) => {
                    let groups = group_processes(&processes);
                    let ids = process_ids(&groups);
                    self.process_selection.reconcile(&ids);
                    self.processes.succeed(groups);
                }
                Err(error) => self.processes.fail(error),
            },
            ToolSnapshot::ClipboardHistory(result) => match result {
                Ok(items) => {
                    let rows = clipboard_rows(items);
                    let ids = clipboard_ids(&rows);
                    self.clipboard_selection.reconcile(&ids);
                    self.clipboard.succeed(rows);
                }
                Err(error) => self.clipboard.fail(error),
            },
        }
        cx.notify();
        true
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        match self.page {
            Some(ToolPage::Processes) => {
                let ids = self
                    .processes
                    .data
                    .as_ref()
                    .map(|rows| process_ids(rows))
                    .unwrap_or_default();
                self.process_selection.step(delta, &ids);
                cx.notify();
            }
            Some(ToolPage::ClipboardHistory) => {
                let ids = self
                    .clipboard
                    .data
                    .as_ref()
                    .map(|rows| clipboard_ids(rows))
                    .unwrap_or_default();
                self.clipboard_selection.step(delta, &ids);
                cx.notify();
            }
            Some(ToolPage::SystemStats) | None => {}
        }
    }

    fn header_note(&self, page: ToolPage) -> String {
        match page {
            ToolPage::SystemStats => {
                if self.stats.loading {
                    if self.stats.data.is_some() {
                        "Refreshing…".to_owned()
                    } else {
                        "Loading…".to_owned()
                    }
                } else if self.stats.data.is_some() {
                    "Updates every second".to_owned()
                } else {
                    String::new()
                }
            }
            ToolPage::Processes => list_note(
                self.processes.loading,
                self.processes.data.as_ref().map(Vec::len),
                "groups",
            ),
            ToolPage::ClipboardHistory => list_note(
                self.clipboard.loading,
                self.clipboard.data.as_ref().map(Vec::len),
                "items",
            ),
        }
    }

    fn render_stats(&self, theme: ToolTheme) -> impl IntoElement {
        let cells = stat_cells(self.stats.data.as_ref());
        let error = self.stats.error.clone();
        let loading = self.stats.loading && self.stats.data.is_none();
        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(10.))
            .px(px(12.))
            .py(px(10.))
            .children(error.map(|error| {
                div()
                    .text_size(px(11.))
                    .text_color(theme.critical)
                    .child(format!("Could not read system stats: {error}"))
            }))
            .children(loading.then(|| {
                div()
                    .text_size(px(11.))
                    .text_color(theme.muted)
                    .child("Loading system stats…")
            }))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(16.))
                    .children(cells.into_iter().map(move |cell| {
                        let pct = cell.percent;
                        let level_color = cell.level.color(theme);
                        let value_color = if pct.is_some_and(|value| value >= 75) {
                            level_color
                        } else {
                            theme.foreground
                        };
                        let value_text = pct
                            .map(|value| format!("{value}%"))
                            .unwrap_or_else(|| "—".to_owned());
                        let aria_value = pct
                            .map(|value| format!("{value}%"))
                            .unwrap_or_else(|| "Waiting for data".to_owned());
                        let width = relative(pct.unwrap_or(0) as f32 / 100.);
                        div()
                            .id(SharedString::from(format!("stat-cell-{}", cell.id)))
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .justify_between()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(theme.foreground)
                                            .child(cell.label),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_baseline()
                                            .gap(px(4.))
                                            .text_size(px(10.))
                                            .text_color(theme.muted)
                                            .children(
                                                cell.detail
                                                    .clone()
                                                    .map(|detail| div().child(detail)),
                                            )
                                            .children(
                                                cell.detail.as_ref().map(|_| div().child("·")),
                                            )
                                            .child(div().text_color(value_color).child(value_text)),
                                    ),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("stat-track-{}", cell.id)))
                                    .role(Role::ProgressIndicator)
                                    .aria_label(SharedString::from(format!(
                                        "{} utilization",
                                        cell.label
                                    )))
                                    .aria_min_numeric_value(0.)
                                    .aria_max_numeric_value(100.)
                                    .aria_numeric_value(pct.unwrap_or(0) as f64)
                                    .aria_value(SharedString::from(aria_value))
                                    .w(relative(1.))
                                    .h(px(4.))
                                    .rounded(px(2.))
                                    .bg(rgba(0xffffff10))
                                    .child(div().h_full().w(width).rounded(px(2.)).bg(level_color)),
                            )
                    })),
            )
    }

    fn render_processes(&self, theme: ToolTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.processes.data.as_ref();
        let selected_index = self.process_selection.index;
        let selected_exe = rows
            .and_then(|rows| rows.get(selected_index))
            .and_then(|group| group.exe_path.clone());
        let error = self.processes.error.clone();
        let has_error = error.is_some();
        let initial_loading = self.processes.loading && rows.is_none();
        let empty = !initial_loading && !has_error && rows.is_some_and(Vec::is_empty);
        let error_banner = error.map(|error| {
            div()
                .mx(px(6.))
                .mt(px(6.))
                .px(px(8.))
                .py(px(6.))
                .rounded(px(5.))
                .bg(rgba(0xff453a1f))
                .text_size(px(11.))
                .text_color(theme.critical)
                .child(format!(
                    "Could not load processes: {error}. Press F5 to try again."
                ))
        });
        div()
            .flex_1()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .children(error_banner)
            .child(
                div()
                    .id("processes-list")
                    .role(Role::List)
                    .aria_label("Processes")
                    .flex_1()
                    .overflow_y_scroll()
                    .px(px(6.))
                    .py(px(6.))
                    .children(initial_loading.then(|| {
                        div()
                            .px(px(10.))
                            .py(px(8.))
                            .text_size(px(12.))
                            .text_color(theme.muted)
                            .child("Loading processes…")
                    }))
                    .children(empty.then(|| {
                        div()
                            .px(px(10.))
                            .py(px(8.))
                            .text_size(px(12.))
                            .text_color(theme.muted)
                            .child("No processes")
                    }))
                    .children(rows.map(|rows| {
                        div()
                            .flex()
                            .flex_col()
                            .children(rows.iter().enumerate().map(|(row, group)| {
                                let selected = row == selected_index;
                                let id = group.id.clone();
                                let label = SharedString::from(group.name.clone());
                                let sublabel = SharedString::from(process_group_sublabel(group));
                                div()
                                    .id(SharedString::from(id.clone()))
                                    .role(Role::ListBoxOption)
                                    .aria_label(label.clone())
                                    .aria_selected(selected)
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .px(px(10.))
                                    .h(px(30.))
                                    .text_size(px(13.))
                                    .rounded(px(5.))
                                    .when(selected, |row| {
                                        row.bg(theme.accent).text_color(rgb(0xffffff))
                                    })
                                    .child(div().flex_1().min_w(px(0.)).truncate().child(label))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(11.))
                                            .text_color(if selected {
                                                rgba(0xffffffc7)
                                            } else {
                                                theme.muted
                                            })
                                            .child(sublabel),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let matches = this
                                            .processes
                                            .data
                                            .as_ref()
                                            .and_then(|rows| rows.get(row))
                                            .is_some_and(|current| current.id == id);
                                        if matches {
                                            this.process_selection.select(row, id.clone());
                                            cx.notify();
                                        }
                                    }))
                            }))
                    })),
            )
            .children(selected_exe.map(|path| {
                div()
                    .flex()
                    .items_center()
                    .px(px(12.))
                    .py(px(6.))
                    .border_t_1()
                    .border_color(theme.divider)
                    .text_size(px(11.))
                    .text_color(theme.muted)
                    .truncate()
                    .child(SharedString::from(path))
            }))
    }

    fn render_clipboard(&self, theme: ToolTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.clipboard.data.as_ref();
        let selected_index = self.clipboard_selection.index;
        let selected_detail = rows
            .and_then(|rows| rows.get(selected_index))
            .map(|row| format!("Length: {} chars · Type: {}", row.length, row.kind.label()));
        let error = self.clipboard.error.clone();
        let has_error = error.is_some();
        let initial_loading = self.clipboard.loading && rows.is_none();
        let empty = !initial_loading && !has_error && rows.is_some_and(Vec::is_empty);
        let error_banner = error.map(|error| {
            div()
                .mx(px(6.))
                .mt(px(6.))
                .px(px(8.))
                .py(px(6.))
                .rounded(px(5.))
                .bg(rgba(0xff453a1f))
                .text_size(px(11.))
                .text_color(theme.critical)
                .child(format!(
                    "Could not load clipboard history: {error}. Press F5 to try again."
                ))
        });
        div()
            .flex_1()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .children(error_banner)
            .child(
                div()
                    .id("clipboard-list")
                    .role(Role::List)
                    .aria_label("Clipboard History")
                    .flex_1()
                    .overflow_y_scroll()
                    .px(px(6.))
                    .py(px(6.))
                    .children(initial_loading.then(|| {
                        div()
                            .px(px(10.))
                            .py(px(8.))
                            .text_size(px(12.))
                            .text_color(theme.muted)
                            .child("Loading clipboard history…")
                    }))
                    .children(empty.then(|| {
                        div()
                            .px(px(10.))
                            .py(px(8.))
                            .text_size(px(12.))
                            .text_color(theme.muted)
                            .child("No clipboard history")
                    }))
                    .children(rows.map(|rows| {
                        div()
                            .flex()
                            .flex_col()
                            .children(rows.iter().enumerate().map(|(row, item)| {
                                let selected = row == selected_index;
                                let id = item.id.clone();
                                let label = SharedString::from(item.label.clone());
                                let copied = SharedString::from(item.copied_label.clone());
                                let kind = item.kind.label();
                                let description = SharedString::from(format!(
                                    "{} chars, {}",
                                    item.length,
                                    item.kind.label()
                                ));
                                div()
                                    .id(SharedString::from(id.clone()))
                                    .role(Role::ListBoxOption)
                                    .aria_label(label.clone())
                                    .aria_description(description)
                                    .aria_selected(selected)
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .px(px(10.))
                                    .h(px(30.))
                                    .text_size(px(13.))
                                    .rounded(px(5.))
                                    .when(selected, |row| {
                                        row.bg(theme.accent).text_color(rgb(0xffffff))
                                    })
                                    .child(div().flex_1().min_w(px(0.)).truncate().child(label))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .h(px(18.))
                                            .px(px(6.))
                                            .rounded(px(4.))
                                            .bg(if selected {
                                                rgba(0xffffff26)
                                            } else {
                                                rgba(0x565f8926)
                                            })
                                            .text_size(px(10.))
                                            .text_color(if selected {
                                                rgba(0xffffffc7)
                                            } else {
                                                theme.muted
                                            })
                                            .child(kind),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .w(px(128.))
                                            .truncate()
                                            .text_right()
                                            .text_size(px(11.))
                                            .text_color(if selected {
                                                rgba(0xffffffc7)
                                            } else {
                                                theme.muted
                                            })
                                            .child(copied),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let matches = this
                                            .clipboard
                                            .data
                                            .as_ref()
                                            .and_then(|rows| rows.get(row))
                                            .is_some_and(|current| current.id == id);
                                        if matches {
                                            this.clipboard_selection.select(row, id.clone());
                                            cx.notify();
                                        }
                                    }))
                            }))
                    })),
            )
            .children(selected_detail.map(|detail| {
                div()
                    .px(px(12.))
                    .py(px(6.))
                    .border_t_1()
                    .border_color(theme.divider)
                    .text_size(px(11.))
                    .text_color(theme.muted)
                    .child(detail)
            }))
    }
}

impl Render for ToolViews {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let page = self.page;
        let title = page.map(ToolPage::title).unwrap_or("Tools");
        let note = page.map(|page| self.header_note(page)).unwrap_or_default();
        let body = match page {
            Some(ToolPage::SystemStats) => self.render_stats(theme).into_any_element(),
            Some(ToolPage::Processes) => self.render_processes(theme, cx).into_any_element(),
            Some(ToolPage::ClipboardHistory) => self.render_clipboard(theme, cx).into_any_element(),
            None => div().into_any_element(),
        };
        let footer_hint = match page {
            Some(ToolPage::SystemStats) => "Updates every second · F5 Refresh",
            Some(ToolPage::Processes | ToolPage::ClipboardHistory) => "↑↓ Select · F5 Refresh",
            None => "",
        };
        div()
            .id("tool-views")
            .role(Role::Application)
            .aria_label(SharedString::from(title))
            .key_context("ToolViews")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(8.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family("Segoe UI")
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(Closed)))
            .on_action(cx.listener(|this, _: &Previous, _, cx| {
                this.move_selection(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &Next, _, cx| {
                this.move_selection(1, cx);
            }))
            .on_action(cx.listener(|this, _: &Refresh, _, cx| this.refresh(cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .px(px(14.))
                    .py(px(8.))
                    .child(div().text_size(px(15.)).child(title))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(theme.muted)
                            .child(note),
                    ),
            )
            .child(body)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(26.))
                    .px(px(10.))
                    .border_t_1()
                    .border_color(theme.divider)
                    .text_size(px(11.))
                    .text_color(theme.muted)
                    .child(footer_hint)
                    .child("Esc Back"),
            )
    }
}

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Close, Some("ToolViews")),
        KeyBinding::new("up", Previous, Some("ToolViews")),
        KeyBinding::new("down", Next, Some("ToolViews")),
        KeyBinding::new("f5", Refresh, Some("ToolViews")),
        KeyBinding::new("ctrl-r", Refresh, Some("ToolViews")),
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn process(pid: u32, name: &str, memory_bytes: u64, exe_path: Option<&str>) -> ProcessInfo {
        ProcessInfo {
            pid,
            name: name.to_owned(),
            memory_bytes,
            exe_path: exe_path.map(str::to_owned),
        }
    }

    fn clipboard_item(id: &str, text: &str, copied_at: &str) -> ClipboardItem {
        ClipboardItem {
            id: id.to_owned(),
            text: text.to_owned(),
            copied_at: copied_at.to_owned(),
        }
    }

    #[test]
    fn tool_page_ids_roundtrip_and_accept_legacy_aliases() {
        for page in ToolPage::ALL {
            assert_eq!(ToolPage::from_command_id(page.command_id()), Some(page));
            assert!(!page.title().is_empty());
        }
        assert_eq!(
            ToolPage::from_command_id("builtin:kill-process"),
            Some(ToolPage::Processes)
        );
        assert_eq!(
            ToolPage::from_command_id("process:kill"),
            Some(ToolPage::Processes)
        );
        assert_eq!(
            ToolPage::from_command_id("clipboard:history"),
            Some(ToolPage::ClipboardHistory)
        );
        assert_eq!(ToolPage::from_command_id("unknown"), None);
    }

    #[test]
    fn stat_percentages_clamp_round_and_use_legacy_thresholds() {
        assert_eq!(normalized_percent(74.0), Some(74));
        assert_eq!(normalized_percent(74.6), Some(75));
        assert_eq!(normalized_percent(-4.0), Some(0));
        assert_eq!(normalized_percent(120.0), Some(100));
        assert_eq!(normalized_percent(f32::NAN), None);
        assert_eq!(normalized_percent(f32::INFINITY), None);

        assert_eq!(stat_level(0), StatLevel::Healthy);
        assert_eq!(stat_level(74), StatLevel::Healthy);
        assert_eq!(stat_level(75), StatLevel::Warning);
        assert_eq!(stat_level(89), StatLevel::Warning);
        assert_eq!(stat_level(90), StatLevel::Critical);
        assert_eq!(stat_level(100), StatLevel::Critical);
    }

    #[test]
    fn stat_cells_match_reference_labels_details_and_levels() {
        let pending = stat_cells(None);
        assert_eq!(
            pending
                .iter()
                .map(|cell| (cell.id, cell.label, cell.percent, cell.level))
                .collect::<Vec<_>>(),
            vec![
                ("cpu", "CPU", None, StatLevel::Pending),
                ("ram", "RAM", None, StatLevel::Pending),
                ("gpu", "GPU", None, StatLevel::Pending),
            ]
        );

        let stats = SystemStats {
            cpu: 32.4,
            mem_used: 12 * 1024 * 1024 * 1024,
            mem_total: 16 * 1024 * 1024 * 1024,
            mem_percent: 78.2,
            gpu: Some(94.0),
        };
        let cells = stat_cells(Some(&stats));
        assert_eq!(cells[0].percent, Some(32));
        assert_eq!(cells[0].level, StatLevel::Healthy);
        assert_eq!(cells[0].detail, None);
        assert_eq!(cells[1].percent, Some(78));
        assert_eq!(cells[1].level, StatLevel::Warning);
        assert_eq!(cells[1].detail.as_deref(), Some("12.0/16.0 GB"));
        assert_eq!(cells[2].percent, Some(94));
        assert_eq!(cells[2].level, StatLevel::Critical);

        let gpu_missing = SystemStats {
            cpu: f32::NAN,
            mem_used: 0,
            mem_total: 0,
            mem_percent: 120.0,
            gpu: None,
        };
        let cells = stat_cells(Some(&gpu_missing));
        assert_eq!(cells[0].percent, None);
        assert_eq!(cells[0].level, StatLevel::Pending);
        assert_eq!(cells[1].percent, Some(100));
        assert_eq!(cells[1].level, StatLevel::Critical);
        assert_eq!(cells[1].detail, None);
        assert_eq!(cells[2].percent, None);
        assert_eq!(cells[2].level, StatLevel::Pending);
    }

    #[test]
    fn process_groups_group_case_insensitively_sum_memory_and_stably_sort() {
        let processes = vec![
            process(1, "Alpha", 100 * 1024 * 1024, None),
            process(2, "beta", 300 * 1024 * 1024, None),
            process(3, "ALPHA", 250 * 1024 * 1024, Some("C:/alpha.exe")),
            process(4, "Gamma", 300 * 1024 * 1024, Some("C:/gamma.exe")),
        ];
        let groups = group_processes(&processes);
        assert_eq!(
            groups
                .iter()
                .map(|group| (group.id.as_str(), group.name.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("process:alpha", "Alpha"),
                ("process:beta", "beta"),
                ("process:gamma", "Gamma"),
            ]
        );
        assert_eq!(groups[0].pids, vec![1, 3]);
        assert_eq!(groups[0].memory_bytes, 350 * 1024 * 1024);
        assert_eq!(groups[0].exe_path.as_deref(), Some("C:/alpha.exe"));
        assert_eq!(process_group_sublabel(&groups[0]), "2 processes · 350 MB");
        assert_eq!(process_group_sublabel(&groups[1]), "300 MB");
    }

    #[test]
    fn memory_formatting_uses_reference_units_and_threshold() {
        assert_eq!(format_memory(0), "0 MB");
        assert_eq!(format_memory(512 * 1024 * 1024), "512 MB");
        assert_eq!(format_memory(1024 * 1024 * 1024), "1.0 GB");
        assert_eq!(format_memory(3 * 1024 * 1024 * 1024 / 2), "1.5 GB");
        assert_eq!(format_memory(1024 * 1024 * 1024 - 1), "1024 MB");
        assert_eq!(format_gb(12 * 1024 * 1024 * 1024), "12.0");
    }

    #[test]
    fn clipboard_kind_and_label_match_reference_rules() {
        assert_eq!(clipboard_kind("HTTP://example.test"), ClipboardKind::Link);
        assert_eq!(
            clipboard_kind("https://example.test/path"),
            ClipboardKind::Link
        );
        assert_eq!(clipboard_kind("https://"), ClipboardKind::Link);
        assert_eq!(clipboard_kind("a@b.c"), ClipboardKind::Email);
        assert_eq!(
            clipboard_kind("A.B+c@sub.example.test"),
            ClipboardKind::Email
        );
        assert_eq!(clipboard_kind("a@@b.c"), ClipboardKind::Text);
        assert_eq!(clipboard_kind("@b.c"), ClipboardKind::Text);
        assert_eq!(clipboard_kind("a@b"), ClipboardKind::Text);
        assert_eq!(clipboard_kind("a@.c"), ClipboardKind::Text);
        assert_eq!(clipboard_kind("a@b."), ClipboardKind::Text);
        assert_eq!(clipboard_kind("a b@c.d"), ClipboardKind::Text);
        assert_eq!(clipboard_kind("plain\ntext"), ClipboardKind::Text);
        assert_eq!(clipboard_kind("🚀"), ClipboardKind::Text);

        assert_eq!(clipboard_label("a\nb\nc"), "a b c");
        assert_eq!(clipboard_label(&"x".repeat(100)), "x".repeat(80));
        let emoji = "🚀".repeat(41);
        assert_eq!(clipboard_label(&emoji), "🚀".repeat(40));
        assert_eq!(clipboard_length("a🚀"), 3);
        assert_eq!(clipboard_time_label("not-a-timestamp"), "not-a-timestamp");
        assert_eq!(clipboard_time_label("2026-01-02T03:04:05Z").len(), 16);
    }

    #[test]
    fn clipboard_rows_preserve_order_ids_and_metadata() {
        let rows = clipboard_rows(vec![
            clipboard_item(
                "b",
                "https://example.test\nsecond line",
                "2026-01-02T03:04:05Z",
            ),
            clipboard_item("a", "user@example.test", "bad-date"),
        ]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "clipboard:b");
        assert_eq!(rows[0].label, "https://example.test second line");
        assert_eq!(rows[0].kind, ClipboardKind::Link);
        assert_eq!(rows[0].length, 32);
        assert_eq!(rows[1].id, "clipboard:a");
        assert_eq!(rows[1].kind, ClipboardKind::Email);
        assert_eq!(rows[1].copied_label, "bad-date");
    }

    #[test]
    fn selection_tracks_stable_ids_and_clamps_without_wrapping() {
        let mut selection = Selection::default();
        selection.reconcile(&ids(&["a", "b", "c"]));
        assert_eq!(selection.index, 0);
        assert_eq!(selection.id.as_deref(), Some("a"));

        selection.step(1, &ids(&["a", "b", "c"]));
        selection.step(1, &ids(&["a", "b", "c"]));
        assert_eq!(selection.index, 2);
        selection.step(1, &ids(&["a", "b", "c"]));
        assert_eq!(selection.index, 2);
        assert_eq!(selection.id.as_deref(), Some("c"));

        selection.reconcile(&ids(&["d", "c", "e"]));
        assert_eq!(selection.index, 1);
        assert_eq!(selection.id.as_deref(), Some("c"));

        selection.reconcile(&ids(&["x"]));
        assert_eq!(selection.index, 0);
        assert_eq!(selection.id.as_deref(), Some("x"));
        selection.step(-1, &ids(&["x"]));
        assert_eq!(selection.index, 0);

        selection.select(1, "b".to_owned());
        assert_eq!(selection.index, 1);
        assert_eq!(selection.id.as_deref(), Some("b"));
        selection.step(-1, &ids(&["a", "b"]));
        assert_eq!(selection.index, 0);
        assert_eq!(selection.id.as_deref(), Some("a"));

        selection.reconcile(&[]);
        assert_eq!(selection.index, 0);
        assert_eq!(selection.id, None);
        selection.step(1, &[]);
        assert_eq!(selection.index, 0);
    }

    #[test]
    fn page_state_keeps_last_good_data_when_refresh_fails() {
        let mut state: PageState<u32> = PageState::loading();
        assert!(state.loading);
        assert!(state.data.is_none());
        assert!(state.error.is_none());

        state.succeed(5);
        assert_eq!(state.data, Some(5));
        assert!(!state.loading);

        state.begin_refresh();
        assert!(state.loading);
        assert_eq!(state.data, Some(5));

        state.fail("offline".to_owned());
        assert!(!state.loading);
        assert_eq!(state.error.as_deref(), Some("offline"));
        assert_eq!(state.data, Some(5));

        state.succeed(9);
        assert!(state.error.is_none());
        assert_eq!(state.data, Some(9));

        state.reset();
        assert!(state.data.is_none());
        assert!(!state.loading);
        assert!(state.error.is_none());
    }

    #[test]
    fn list_header_notes_cover_loading_refresh_and_counts() {
        assert_eq!(list_note(true, None, "items"), "Loading…");
        assert_eq!(list_note(true, Some(3), "items"), "Refreshing…");
        assert_eq!(list_note(false, Some(3), "items"), "3 items");
        assert_eq!(list_note(false, None, "items"), "");
    }
}
