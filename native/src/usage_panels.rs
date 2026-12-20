//! Claude, Codex, Antigravity and System Stats panels rendered between the
//! palette results and footer, with the reference focus-gated polling rules.
//!
//! The entity owns only display state. Command I/O, credential lookup, caching
//! and backoff live in `commandeer_usage` and run on the GPUI background
//! executor. A visibility generation guards every in-flight task so late
//! results from a previous palette visibility session are dropped.

use std::{sync::Arc, time::Duration};

use commandeer_services::AppPaths;
use commandeer_usage::{
    AntigravityUsage, ClaudeLimit, ClaudeUsage, CodexUsage, FileStore, UsageContext, UsageSession,
    format::{
        StatLevel, format_duration_ms, format_gb, format_reset_epoch, format_reset_iso,
        group_label, normalized_percent, plan_label, stat_level, window_label,
    },
};
use commandeer_windows::stats::SystemStats;
use gpui::{
    AnyView, App, Context, Div, Entity, FontWeight, Render, Rgba, Role, SharedString, Stateful,
    Task, TimedTransformation, Transformation, Window, div, prelude::*, relative, svg,
};

use crate::theme::{PaletteTheme, font_family_mono};
use crate::views::{
    icons::{SPINNER_MAX_FPS, delayed_spinner},
    layout::scaled_px as px,
};

const MONO_11_LINE: f32 = 13.0;
const MONO_10_LINE: f32 = 12.0;
const MONO_9_LINE: f32 = 11.0;

const PANEL_BORDER: f32 = 1.0;
const PANEL_PAD_TOP: f32 = 8.0;
const PANEL_PAD_BOTTOM: f32 = 10.0;
const PANEL_CHROME: f32 = PANEL_BORDER + PANEL_PAD_TOP + PANEL_PAD_BOTTOM;
const PANEL_GAP: f32 = 8.0;
const PANEL_HEADER_H: f32 = 13.0;

const LIMIT_HEADER_H: f32 = 13.0;
const LIMIT_HEADER_GAP: f32 = 4.0;
const LIMIT_TRACK_H: f32 = 4.0;
const LIMIT_ROW_H: f32 = LIMIT_HEADER_H + LIMIT_HEADER_GAP + LIMIT_TRACK_H;
const LIMIT_GAP: f32 = 10.0;

const RATE_NOTICE_H: f32 = 2.0 + MONO_10_LINE + 2.0;
const ERROR_NOTICE_H: f32 = 4.0 + 15.0 + 4.0;
const EMPTY_NOTICE_H: f32 = 4.0 + MONO_11_LINE + 4.0;
const CREDITS_H: f32 = MONO_10_LINE;

const STATS_PANEL_H: f32 = PANEL_CHROME + PANEL_HEADER_H + LIMIT_HEADER_GAP + LIMIT_TRACK_H;

// Minimum layout heights are reserved from panel visibility so the common
// loading -> loaded transition with two limit rows never resizes the palette
// window. Content larger than this minimum (for example rate/error notices)
// still grows the panel normally and is never clipped.
const CLAUDE_PANEL_H: f32 =
    PANEL_CHROME + PANEL_HEADER_H + PANEL_GAP + LIMIT_ROW_H * 2.0 + LIMIT_GAP;
const CODEX_PANEL_H: f32 = PANEL_CHROME
    + PANEL_HEADER_H
    + PANEL_GAP
    + LIMIT_ROW_H * 2.0
    + LIMIT_GAP
    + PANEL_GAP
    + CREDITS_H;
const ANTIGRAVITY_PANEL_H: f32 =
    PANEL_CHROME + PANEL_HEADER_H + PANEL_GAP + LIMIT_ROW_H * 2.0 + LIMIT_GAP;

const TRACK_BG: Rgba = Rgba {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 0.06,
};

const COLOR_BLUE: Rgba = Rgba {
    r: 74.0 / 255.0,
    g: 158.0 / 255.0,
    b: 1.0,
    a: 1.0,
};
const COLOR_YELLOW: Rgba = Rgba {
    r: 245.0 / 255.0,
    g: 197.0 / 255.0,
    b: 66.0 / 255.0,
    a: 1.0,
};
const COLOR_RED: Rgba = Rgba {
    r: 247.0 / 255.0,
    g: 72.0 / 255.0,
    b: 79.0 / 255.0,
    a: 1.0,
};
const COLOR_ERROR_TEXT: Rgba = Rgba {
    r: 247.0 / 255.0,
    g: 118.0 / 255.0,
    b: 142.0 / 255.0,
    a: 1.0,
};
const STAT_HEALTHY: Rgba = Rgba {
    r: 48.0 / 255.0,
    g: 209.0 / 255.0,
    b: 88.0 / 255.0,
    a: 1.0,
};
const STAT_WARNING: Rgba = Rgba {
    r: 1.0,
    g: 159.0 / 255.0,
    b: 10.0 / 255.0,
    a: 1.0,
};
const STAT_CRITICAL: Rgba = Rgba {
    r: 1.0,
    g: 69.0 / 255.0,
    b: 58.0 / 255.0,
    a: 1.0,
};

const SPINNER_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a9 9 0 1 1-6.219-8.56"/></svg>"##;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanelVisibility {
    pub claude: bool,
    pub codex: bool,
    pub antigravity: bool,
    pub system_stats: bool,
}

impl Default for PanelVisibility {
    fn default() -> Self {
        Self {
            claude: false,
            codex: false,
            antigravity: false,
            system_stats: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrafficColor {
    Blue,
    Yellow,
    Red,
}

impl TrafficColor {
    fn rgba(self) -> Rgba {
        match self {
            Self::Blue => COLOR_BLUE,
            Self::Yellow => COLOR_YELLOW,
            Self::Red => COLOR_RED,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct LimitView {
    label: String,
    percent: u8,
    reset: String,
    color: TrafficColor,
    description: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
struct ClaudeView {
    loading: bool,
    limits: Vec<LimitView>,
    rate_notice: Option<String>,
    error_notice: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
struct CodexView {
    loading: bool,
    plan: Option<String>,
    limits: Vec<LimitView>,
    credits: Option<String>,
    rate_notice: Option<String>,
    error_notice: Option<String>,
    empty_notice: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct AntigravityView {
    loading: bool,
    limits: Vec<LimitView>,
    error_notice: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
struct StatCellView {
    id: &'static str,
    label: &'static str,
    percent: Option<u8>,
    detail: Option<String>,
    level: StatLevel,
}

#[derive(Debug, Clone, PartialEq)]
struct StatsView {
    cells: Vec<StatCellView>,
}

#[derive(Debug, Clone, PartialEq)]
struct Views {
    claude: Option<ClaudeView>,
    codex: Option<CodexView>,
    antigravity: Option<AntigravityView>,
    system_stats: Option<StatsView>,
}

fn with_alpha(color: Rgba, factor: f32) -> Rgba {
    Rgba {
        a: (color.a * factor).clamp(0.0, 1.0),
        ..color
    }
}

fn stat_color(level: StatLevel) -> Rgba {
    match level {
        StatLevel::Pending | StatLevel::Healthy => STAT_HEALTHY,
        StatLevel::Warning => STAT_WARNING,
        StatLevel::Critical => STAT_CRITICAL,
    }
}

fn clamp_round_percent(value: f64) -> u8 {
    if !value.is_finite() {
        return 0;
    }
    value.round().clamp(0.0, 100.0) as u8
}

fn claude_limit_label(limit: &ClaudeLimit) -> String {
    match limit.kind.as_str() {
        "session" => "Current session".to_owned(),
        "weekly_all" => "Current week (all models)".to_owned(),
        _ => {
            let model = limit
                .scope
                .as_ref()
                .and_then(|scope| scope.model.as_ref())
                .and_then(|model| model.display_name.as_deref())
                .filter(|name| !name.is_empty());
            match model {
                Some(model) => format!("Current week ({model})"),
                None => "Current week".to_owned(),
            }
        }
    }
}

fn claude_limit_view(limit: &ClaudeLimit, now: u64) -> LimitView {
    let percent = clamp_round_percent(limit.percent);
    let color =
        if limit.severity == "error" || limit.severity == "exceeded" || limit.percent >= 90.0 {
            TrafficColor::Red
        } else if limit.severity == "warning" || limit.percent >= 75.0 {
            TrafficColor::Yellow
        } else {
            TrafficColor::Blue
        };
    LimitView {
        label: claude_limit_label(limit),
        percent,
        reset: format_reset_iso(&limit.resets_at, now),
        color,
        description: None,
    }
}

fn codex_period_label(window: &commandeer_usage::CodexRateLimitWindow) -> String {
    let seconds = window.limit_window_seconds.unwrap_or(0);
    if seconds == 0 {
        return "usage".to_owned();
    }
    if seconds <= 6 * 60 * 60 {
        return "session".to_owned();
    }
    if (6 * 24 * 60 * 60..=8 * 24 * 60 * 60).contains(&seconds) {
        return "week".to_owned();
    }
    if seconds.is_multiple_of(24 * 60 * 60) {
        return format!("{} days", seconds / (24 * 60 * 60));
    }
    if seconds.is_multiple_of(60 * 60) {
        return format!("{} hours", seconds / (60 * 60));
    }
    "usage".to_owned()
}

fn codex_limit_views(data: &CodexUsage, now: u64) -> Vec<LimitView> {
    let mut views = Vec::new();
    let Some(rate_limit) = &data.rate_limit else {
        return views;
    };
    for window in [&rate_limit.primary_window, &rate_limit.secondary_window] {
        let Some(window) = window else {
            continue;
        };
        let period = codex_period_label(window);
        let label = if period == "session" {
            "Current session".to_owned()
        } else if period == "week" {
            "Current week".to_owned()
        } else {
            "Current usage".to_owned()
        };
        let percent = window.used_percent.min(100) as u8;
        let exceeded = rate_limit.limit_reached || !rate_limit.allowed;
        let color = if exceeded || percent >= 90 {
            TrafficColor::Red
        } else if percent >= 75 {
            TrafficColor::Yellow
        } else {
            TrafficColor::Blue
        };
        views.push(LimitView {
            label,
            percent,
            reset: format_reset_epoch(window.reset_at, now),
            color,
            description: None,
        });
    }
    views
}

fn antigravity_limit_views(usage: &AntigravityUsage, now: u64) -> Vec<LimitView> {
    let mut views = Vec::new();
    for group in &usage.groups {
        let group_label_text = group_label(&group.name);
        for limit in &group.limits {
            let percent = clamp_round_percent(limit.percent_used);
            let color = if percent >= 90 {
                TrafficColor::Red
            } else if percent >= 75 {
                TrafficColor::Yellow
            } else {
                TrafficColor::Blue
            };
            views.push(LimitView {
                label: format!("{group_label_text} · {}", window_label(&limit.window)),
                percent,
                reset: format_reset_iso(&limit.resets_at, now),
                color,
                description: (!group.models.is_empty()).then(|| group.models.clone()),
            });
        }
    }
    views
}

fn rate_notice(rate_limited_until: u64, now: u64) -> Option<String> {
    (rate_limited_until > now).then(|| {
        format!(
            "Rate limited — retrying in {}",
            format_duration_ms(rate_limited_until as i128 - now as i128)
        )
    })
}

fn codex_credits_text(data: &CodexUsage) -> Option<String> {
    let credits = data.credits.as_ref()?;
    if credits.unlimited {
        return Some("Credits: unlimited".to_owned());
    }
    if credits.has_credits
        && let Some(balance) = credits
            .balance
            .as_deref()
            .filter(|balance| !balance.is_empty())
    {
        return Some(format!("Credits: {balance}"));
    }
    None
}

fn stat_cells(stats: Option<&SystemStats>) -> Vec<StatCellView> {
    let ram_detail = stats.filter(|stats| stats.mem_total > 0).map(|stats| {
        format!(
            "{}/{} GB",
            format_gb(stats.mem_used),
            format_gb(stats.mem_total)
        )
    });
    let cell =
        |id: &'static str, label: &'static str, value: Option<f32>, detail: Option<String>| {
            let percent = value.and_then(normalized_percent);
            let level = percent.map_or(StatLevel::Pending, stat_level);
            StatCellView {
                id,
                label,
                percent,
                detail,
                level,
            }
        };
    vec![
        cell("cpu", "CPU", stats.map(|stats| stats.cpu), None),
        cell(
            "ram",
            "RAM",
            stats.map(|stats| stats.mem_percent),
            ram_detail,
        ),
        cell("gpu", "GPU", stats.and_then(|stats| stats.gpu), None),
    ]
}

fn panel_height(children: &[f32]) -> f32 {
    if children.is_empty() {
        return 0.0;
    }
    PANEL_CHROME
        + children.iter().sum::<f32>()
        + PANEL_GAP * (children.len().saturating_sub(1)) as f32
}

fn limits_height(count: usize) -> f32 {
    if count == 0 {
        return 0.0;
    }
    LIMIT_ROW_H * count as f32 + LIMIT_GAP * (count - 1) as f32
}

fn claude_height(view: &ClaudeView) -> f32 {
    let mut children = vec![PANEL_HEADER_H];
    if !view.limits.is_empty() {
        children.push(limits_height(view.limits.len()));
    }
    if view.rate_notice.is_some() {
        children.push(RATE_NOTICE_H);
    }
    if view.error_notice.is_some() {
        children.push(ERROR_NOTICE_H);
    }
    panel_height(&children)
}

fn codex_height(view: &CodexView) -> f32 {
    let mut children = vec![PANEL_HEADER_H];
    if !view.limits.is_empty() {
        children.push(limits_height(view.limits.len()));
    }
    if view.credits.is_some() {
        children.push(CREDITS_H);
    }
    if view.rate_notice.is_some() {
        children.push(RATE_NOTICE_H);
    }
    if view.error_notice.is_some() {
        children.push(ERROR_NOTICE_H);
    }
    if view.empty_notice {
        children.push(EMPTY_NOTICE_H);
    }
    panel_height(&children)
}

fn antigravity_height(view: &AntigravityView) -> f32 {
    let mut children = vec![PANEL_HEADER_H];
    if !view.limits.is_empty() {
        children.push(limits_height(view.limits.len()));
    }
    if view.error_notice.is_some() {
        children.push(ERROR_NOTICE_H);
    }
    panel_height(&children)
}

/// Paint-only display snapshot. It is rendered as a child entity so text/bar
/// updates invalidate the window without notifying the parent palette's layout
/// observer; `UsagePanels` only notifies its parent when the panel height
/// changes.
struct UsageContent {
    views: Views,
    theme: PaletteTheme,
}

impl Render for UsageContent {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let views = &self.views;
        div()
            .id("usage-panels")
            .debug_selector(|| "usage-panels".into())
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w_full()
            .font_family(font_family_mono())
            .text_color(theme.foreground)
            .children(views.claude.as_ref().map(|view| render_claude(view, theme)))
            .children(views.codex.as_ref().map(|view| render_codex(view, theme)))
            .children(
                views
                    .antigravity
                    .as_ref()
                    .map(|view| render_antigravity(view, theme)),
            )
            .children(
                views
                    .system_stats
                    .as_ref()
                    .map(|view| render_stats(view, theme)),
            )
    }
}

pub struct UsagePanels {
    session: UsageSession,
    stats_source: Arc<dyn Fn() -> SystemStats + Send + Sync>,
    visibility: PanelVisibility,
    palette_visible: bool,
    theme: PaletteTheme,
    now: u64,
    claude_loading: bool,
    codex_loading: bool,
    antigravity_loading: bool,
    claude_in_flight: bool,
    codex_in_flight: bool,
    antigravity_in_flight: bool,
    claude_generation: u64,
    codex_generation: u64,
    antigravity_generation: u64,
    stats_generation: u64,
    clock_generation: u64,
    claude_task: Option<Task<()>>,
    codex_task: Option<Task<()>>,
    antigravity_task: Option<Task<()>>,
    stats_task: Option<Task<()>>,
    clock_task: Option<Task<()>>,
    stats: Option<SystemStats>,
    last_views: Option<Views>,
    content: Entity<UsageContent>,
    #[cfg(test)]
    test_claude: Option<ClaudeView>,
}

impl UsagePanels {
    /// Open the persisted usage cache. Performs filesystem I/O and spawns the
    /// cache writer, so call this on a background worker (never the UI thread).
    pub fn open_session(paths: &AppPaths) -> UsageSession {
        let context = UsageContext::system_defaults(paths.cache_dir.clone());
        let store = Arc::new(FileStore::open(paths.data_dir.join("usage-cache.json")));
        UsageSession::new(context, Some(store))
    }

    pub fn new_with(
        cx: &mut Context<Self>,
        session: UsageSession,
        stats_source: Arc<dyn Fn() -> SystemStats + Send + Sync>,
    ) -> Self {
        let now = session.now_ms();
        let claude_loading = session.claude_initial_loading(now);
        let codex_loading = session.codex_initial_loading(now);
        let antigravity_loading = session.antigravity_initial_loading(now);
        let mut panels = Self {
            session,
            stats_source,
            visibility: PanelVisibility::default(),
            palette_visible: false,
            theme: PaletteTheme::default(),
            now,
            claude_loading,
            codex_loading,
            antigravity_loading,
            claude_in_flight: false,
            codex_in_flight: false,
            antigravity_in_flight: false,
            claude_generation: 0,
            codex_generation: 0,
            antigravity_generation: 0,
            stats_generation: 0,
            clock_generation: 0,
            claude_task: None,
            codex_task: None,
            antigravity_task: None,
            stats_task: None,
            clock_task: None,
            stats: None,
            last_views: None,
            content: cx.new(|_| UsageContent {
                views: Views {
                    claude: None,
                    codex: None,
                    antigravity: None,
                    system_stats: None,
                },
                theme: PaletteTheme::default(),
            }),
            #[cfg(test)]
            test_claude: None,
        };
        let initial = panels.views();
        panels.publish_views(&initial, cx);
        panels.last_views = Some(initial);
        panels
    }

    pub fn set_visible(&mut self, visibility: PanelVisibility, cx: &mut Context<Self>) {
        if self.visibility == visibility {
            return;
        }
        let previous = self.visibility;
        self.visibility = visibility;
        if previous.claude && !visibility.claude {
            self.deactivate_claude();
            self.session.reset_claude_ephemeral();
        } else if self.palette_visible && !previous.claude && visibility.claude {
            self.now = self.session.now_ms();
            self.activate_claude(cx);
        }
        if previous.codex && !visibility.codex {
            self.deactivate_codex();
            self.session.reset_codex_ephemeral();
        } else if self.palette_visible && !previous.codex && visibility.codex {
            self.now = self.session.now_ms();
            self.activate_codex(cx);
        }
        if previous.antigravity && !visibility.antigravity {
            self.deactivate_antigravity();
        } else if self.palette_visible && !previous.antigravity && visibility.antigravity {
            self.now = self.session.now_ms();
            self.activate_antigravity(cx);
        }
        if previous.system_stats && !visibility.system_stats {
            self.deactivate_stats();
            self.stats = None;
        } else if self.palette_visible && !previous.system_stats && visibility.system_stats {
            self.now = self.session.now_ms();
            self.activate_stats(cx);
        }
        if self.palette_visible {
            self.reschedule_clock(cx);
        }
        self.notify_if_changed(cx);
    }

    /// Synchronous pre-reveal state: mark panels visible, recompute cached
    /// loading/error views and publish them without scheduling any polling,
    /// stats or clock tasks.
    pub(crate) fn prepare_visible(&mut self, cx: &mut Context<Self>) {
        if self.palette_visible {
            return;
        }
        self.palette_visible = true;
        self.now = self.session.now_ms();
        if self.visibility.claude {
            self.claude_generation = self.claude_generation.wrapping_add(1);
            self.claude_task = None;
            self.claude_in_flight = false;
            self.claude_loading = self.now >= self.session.claude_next_allowed_at();
        }
        if self.visibility.codex {
            self.codex_generation = self.codex_generation.wrapping_add(1);
            self.codex_task = None;
            self.codex_in_flight = false;
            if self.now < self.session.codex_next_allowed_at() {
                self.codex_loading = false;
            } else {
                self.session.begin_codex_refresh();
                self.codex_loading = true;
            }
        }
        if self.visibility.antigravity {
            self.antigravity_generation = self.antigravity_generation.wrapping_add(1);
            self.antigravity_task = None;
            self.antigravity_in_flight = false;
            self.antigravity_loading = self.now >= self.session.antigravity_next_allowed_at();
        }
        if self.visibility.system_stats {
            self.stats_generation = self.stats_generation.wrapping_add(1);
            self.stats_task = None;
        }
        self.notify_if_changed(cx);
    }

    /// Start the background work for a palette that was prepared by
    /// [`Self::prepare_visible`]: due usage fetches, stats sampling and the
    /// next displayed countdown wake.
    pub(crate) fn start_polling(&mut self, cx: &mut Context<Self>) {
        if !self.palette_visible {
            return;
        }
        if self.visibility.claude && self.claude_loading && !self.claude_in_flight {
            self.spawn_claude_fetch(self.claude_generation, cx);
        }
        if self.visibility.codex && self.codex_loading && !self.codex_in_flight {
            self.spawn_codex_fetch(self.codex_generation, cx);
        }
        if self.visibility.antigravity && self.antigravity_loading && !self.antigravity_in_flight {
            self.spawn_antigravity_fetch(self.antigravity_generation, cx);
        }
        if self.visibility.system_stats && self.stats_task.is_none() {
            self.activate_stats(cx);
        }
        self.reschedule_clock(cx);
    }

    pub fn set_palette_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.palette_visible == visible {
            return;
        }
        if visible {
            self.prepare_visible(cx);
            self.start_polling(cx);
            return;
        }
        self.palette_visible = false;
        self.deactivate_claude();
        self.deactivate_codex();
        self.deactivate_antigravity();
        self.deactivate_stats();
        self.cancel_clock();
        self.notify_if_changed(cx);
    }

    /// Render synthetic system stats without spawning the polling worker.
    #[cfg(test)]
    pub(crate) fn set_test_system_stats(&mut self, stats: SystemStats, cx: &mut Context<Self>) {
        let previous_height = self.height();
        self.visibility.system_stats = true;
        self.stats_generation = self.stats_generation.wrapping_add(1);
        self.stats = Some(stats);
        let views = self.views();
        let height = views_height(&views);
        self.last_views = Some(views.clone());
        self.publish_views(&views, cx);
        if (height - previous_height).abs() > f32::EPSILON {
            self.notify_parent(cx);
        }
    }

    /// Render a synthetic Claude limit row (including its tooltip path)
    /// without reading credentials or starting a poll worker.
    #[cfg(test)]
    pub(crate) fn set_test_claude_limit(&mut self, cx: &mut Context<Self>) {
        let previous_height = self.height();
        self.visibility.claude = true;
        self.test_claude = Some(ClaudeView {
            loading: false,
            limits: vec![LimitView {
                label: "Current session".into(),
                percent: 42,
                reset: String::new(),
                color: TrafficColor::Blue,
                description: Some("Synthetic usage detail".into()),
            }],
            rate_notice: None,
            error_notice: None,
        });
        let views = self.views();
        let height = views_height(&views);
        self.last_views = Some(views.clone());
        self.publish_views(&views, cx);
        if (height - previous_height).abs() > f32::EPSILON {
            self.notify_parent(cx);
        }
    }

    pub fn set_theme(&mut self, theme: PaletteTheme, cx: &mut Context<Self>) {
        let changed = self.theme.background != theme.background
            || self.theme.foreground != theme.foreground
            || self.theme.muted != theme.muted
            || self.theme.accent != theme.accent
            || self.theme.divider != theme.divider
            || self.theme.border != theme.border;
        if !changed {
            return;
        }
        self.theme = theme;
        let palette_visible = self.palette_visible;
        self.content.update(cx, |content, cx| {
            content.theme = theme;
            if palette_visible {
                cx.notify();
            }
        });
    }

    pub fn height(&self) -> f32 {
        views_height(&self.views())
    }

    pub(crate) fn visibility(&self) -> PanelVisibility {
        self.visibility
    }

    fn views(&self) -> Views {
        #[cfg(test)]
        if let Some(claude) = self.test_claude.clone() {
            return Views {
                claude: Some(claude),
                codex: None,
                antigravity: None,
                system_stats: self.stats_view(),
            };
        }
        Views {
            claude: self.claude_view(),
            codex: self.codex_view(),
            antigravity: self.antigravity_view(),
            system_stats: self.stats_view(),
        }
    }

    fn claude_view(&self) -> Option<ClaudeView> {
        if !self.visibility.claude {
            return None;
        }
        let limits: Vec<LimitView> = self
            .session
            .claude_cache()
            .map(|cache| {
                cache
                    .limits
                    .iter()
                    .map(|limit| claude_limit_view(limit, self.now))
                    .collect()
            })
            .unwrap_or_default();
        let notice = rate_notice(self.session.claude_rate_limited_until(), self.now);
        let error = self
            .session
            .claude_error()
            .filter(|error| !error.is_empty());
        let error_notice = error
            .filter(|_| notice.is_none() && limits.is_empty())
            .map(str::to_owned);
        Some(ClaudeView {
            loading: self.claude_loading,
            limits,
            rate_notice: notice,
            error_notice,
        })
    }

    fn codex_view(&self) -> Option<CodexView> {
        if !self.visibility.codex {
            return None;
        }
        let cache = self.session.codex_cache();
        let limits = cache
            .map(|cache| codex_limit_views(&cache.data, self.now))
            .unwrap_or_default();
        let plan = cache
            .and_then(|cache| cache.data.plan_type.as_deref())
            .filter(|plan| !plan.is_empty())
            .map(plan_label);
        let credits = cache.and_then(|cache| codex_credits_text(&cache.data));
        let notice = rate_notice(self.session.codex_rate_limited_until(), self.now);
        let error = self.session.codex_error().filter(|error| !error.is_empty());
        let error_notice = error
            .filter(|_| notice.is_none() && limits.is_empty())
            .map(str::to_owned);
        let has_error = error.is_some();
        let empty_notice =
            !has_error && limits.is_empty() && !self.codex_loading && notice.is_none();
        Some(CodexView {
            loading: self.codex_loading,
            plan,
            limits,
            credits,
            rate_notice: notice,
            error_notice,
            empty_notice,
        })
    }

    fn antigravity_view(&self) -> Option<AntigravityView> {
        if !self.visibility.antigravity {
            return None;
        }
        let cache = self.session.antigravity_cache();
        let has_groups = cache.is_some_and(|cache| !cache.groups.is_empty());
        let limits = cache
            .map(|cache| {
                antigravity_limit_views(
                    &AntigravityUsage {
                        groups: cache.groups.clone(),
                    },
                    self.now,
                )
            })
            .unwrap_or_default();
        let error = self
            .session
            .antigravity_error()
            .filter(|error| !error.is_empty());
        let error_notice = error.filter(|_| !has_groups).map(str::to_owned);
        Some(AntigravityView {
            loading: self.antigravity_loading,
            limits,
            error_notice,
        })
    }

    fn stats_view(&self) -> Option<StatsView> {
        self.visibility.system_stats.then(|| StatsView {
            cells: stat_cells(self.stats.as_ref()),
        })
    }

    fn publish_views(&mut self, views: &Views, cx: &mut Context<Self>) {
        let visible = self.palette_visible;
        self.content.update(cx, |content, cx| {
            if content.views != *views {
                content.views = views.clone();
                if visible {
                    cx.notify();
                }
            }
        });
    }

    fn notify_parent(&mut self, cx: &mut Context<Self>) {
        if self.palette_visible {
            cx.notify();
        }
    }

    fn notify_if_changed(&mut self, cx: &mut Context<Self>) {
        let views = self.views();
        if self.last_views.as_ref() == Some(&views) {
            return;
        }
        let previous_height = self
            .last_views
            .as_ref()
            .map(views_height)
            .unwrap_or_default();
        let height = views_height(&views);
        self.last_views = Some(views.clone());
        self.publish_views(&views, cx);
        if (height - previous_height).abs() > f32::EPSILON {
            self.notify_parent(cx);
        }
    }

    /// Next moment (Unix ms) at which a displayed reset countdown or rate-limit
    /// notice changes text.
    fn next_clock_wake_at(&self, now: u64) -> Option<u64> {
        if !self.palette_visible {
            return None;
        }
        let mut next = None;
        if self.visibility.claude {
            if let Some(cache) = self.session.claude_cache() {
                for limit in &cache.limits {
                    merge_deadline(
                        &mut next,
                        iso_reset_ms(&limit.resets_at)
                            .and_then(|target| next_reset_change_at(target, now)),
                    );
                }
            }
            merge_deadline(
                &mut next,
                next_rate_notice_change_at(self.session.claude_rate_limited_until(), now),
            );
        }
        if self.visibility.codex
            && let Some(cache) = self.session.codex_cache()
            && let Some(rate_limit) = &cache.data.rate_limit
        {
            for window in [&rate_limit.primary_window, &rate_limit.secondary_window]
                .into_iter()
                .flatten()
            {
                merge_deadline(
                    &mut next,
                    window
                        .reset_at
                        .filter(|seconds| *seconds != 0)
                        .and_then(|seconds| next_reset_change_at(seconds as i128 * 1000, now)),
                );
            }
        }
        if self.visibility.codex {
            merge_deadline(
                &mut next,
                next_rate_notice_change_at(self.session.codex_rate_limited_until(), now),
            );
        }
        if self.visibility.antigravity
            && let Some(cache) = self.session.antigravity_cache()
        {
            for group in &cache.groups {
                for limit in &group.limits {
                    merge_deadline(
                        &mut next,
                        iso_reset_ms(&limit.resets_at)
                            .and_then(|target| next_reset_change_at(target, now)),
                    );
                }
            }
        }
        next
    }

    fn activate_claude(&mut self, cx: &mut Context<Self>) {
        self.claude_generation = self.claude_generation.wrapping_add(1);
        let generation = self.claude_generation;
        self.claude_in_flight = false;
        self.claude_task = None;
        self.refresh_claude(generation, cx);
    }

    fn deactivate_claude(&mut self) {
        self.claude_generation = self.claude_generation.wrapping_add(1);
        self.claude_task = None;
        self.claude_in_flight = false;
        self.claude_loading = false;
    }

    fn refresh_claude(&mut self, generation: u64, cx: &mut Context<Self>) {
        if self.claude_in_flight {
            return;
        }
        self.now = self.session.now_ms();
        if self.now < self.session.claude_next_allowed_at() {
            self.claude_loading = false;
            return;
        }
        self.spawn_claude_fetch(generation, cx);
    }

    fn spawn_claude_fetch(&mut self, generation: u64, cx: &mut Context<Self>) {
        self.claude_loading = true;
        self.claude_in_flight = true;
        let context = self.session.context().clone();
        let task = cx
            .background_executor()
            .spawn(async move { commandeer_usage::claude::fetch_claude_usage(&context) });
        let listener = cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| this.finish_claude(generation, result, cx));
        });
        self.claude_task = Some(listener);
    }

    fn finish_claude(
        &mut self,
        generation: u64,
        result: Result<ClaudeUsage, String>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.claude_generation || !self.palette_visible || !self.visibility.claude
        {
            return;
        }
        self.claude_in_flight = false;
        self.claude_loading = false;
        self.session.complete_claude(result);
        self.now = self.session.now_ms();
        self.notify_if_changed(cx);
        self.reschedule_clock(cx);
    }

    fn activate_codex(&mut self, cx: &mut Context<Self>) {
        self.codex_generation = self.codex_generation.wrapping_add(1);
        let generation = self.codex_generation;
        self.codex_in_flight = false;
        self.codex_task = None;
        self.refresh_codex(generation, cx);
    }

    fn deactivate_codex(&mut self) {
        self.codex_generation = self.codex_generation.wrapping_add(1);
        self.codex_task = None;
        self.codex_in_flight = false;
        self.codex_loading = false;
    }

    fn refresh_codex(&mut self, generation: u64, cx: &mut Context<Self>) {
        if self.codex_in_flight {
            return;
        }
        self.now = self.session.now_ms();
        if self.now < self.session.codex_next_allowed_at() {
            self.codex_loading = false;
            return;
        }
        self.session.begin_codex_refresh();
        self.spawn_codex_fetch(generation, cx);
    }

    fn spawn_codex_fetch(&mut self, generation: u64, cx: &mut Context<Self>) {
        self.codex_loading = true;
        self.codex_in_flight = true;
        let context = self.session.context().clone();
        let task = cx
            .background_executor()
            .spawn(async move { commandeer_usage::codex::fetch_codex_usage(&context) });
        let listener = cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| this.finish_codex(generation, result, cx));
        });
        self.codex_task = Some(listener);
    }

    fn finish_codex(
        &mut self,
        generation: u64,
        result: Result<CodexUsage, String>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.codex_generation || !self.palette_visible || !self.visibility.codex {
            return;
        }
        self.codex_in_flight = false;
        self.codex_loading = false;
        self.session.complete_codex(result);
        self.now = self.session.now_ms();
        self.notify_if_changed(cx);
        self.reschedule_clock(cx);
    }

    fn activate_antigravity(&mut self, cx: &mut Context<Self>) {
        self.antigravity_generation = self.antigravity_generation.wrapping_add(1);
        let generation = self.antigravity_generation;
        self.antigravity_in_flight = false;
        self.antigravity_task = None;
        self.refresh_antigravity(generation, cx);
    }

    fn deactivate_antigravity(&mut self) {
        self.antigravity_generation = self.antigravity_generation.wrapping_add(1);
        self.antigravity_task = None;
        self.antigravity_in_flight = false;
        self.antigravity_loading = false;
    }

    fn refresh_antigravity(&mut self, generation: u64, cx: &mut Context<Self>) {
        if self.antigravity_in_flight {
            return;
        }
        self.now = self.session.now_ms();
        if self.now < self.session.antigravity_next_allowed_at() {
            self.antigravity_loading = false;
            return;
        }
        self.spawn_antigravity_fetch(generation, cx);
    }

    fn spawn_antigravity_fetch(&mut self, generation: u64, cx: &mut Context<Self>) {
        self.antigravity_loading = true;
        self.antigravity_in_flight = true;
        let context = self.session.context().clone();
        let task = cx
            .background_executor()
            .spawn(async move { commandeer_usage::antigravity::fetch_antigravity_usage(&context) });
        let listener = cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.finish_antigravity(generation, result, cx)
            });
        });
        self.antigravity_task = Some(listener);
    }

    fn finish_antigravity(
        &mut self,
        generation: u64,
        result: Result<AntigravityUsage, String>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.antigravity_generation
            || !self.palette_visible
            || !self.visibility.antigravity
        {
            return;
        }
        self.antigravity_in_flight = false;
        self.antigravity_loading = false;
        self.session.complete_antigravity(result);
        self.now = self.session.now_ms();
        self.notify_if_changed(cx);
        self.reschedule_clock(cx);
    }

    fn activate_stats(&mut self, cx: &mut Context<Self>) {
        self.stats_generation = self.stats_generation.wrapping_add(1);
        let generation = self.stats_generation;
        self.stats_task = None;
        let source = self.stats_source.clone();
        let executor = cx.background_executor().clone();
        let mut last_display = self.stats.as_ref().map(|stats| stat_cells(Some(stats)));
        let task = cx.spawn(async move |this, cx| {
            loop {
                let source = source.clone();
                let fetch = executor.spawn(async move { source() });
                let sampled = fetch.await;
                let display = stat_cells(Some(&sampled));
                if last_display.as_ref() != Some(&display) {
                    last_display = Some(display);
                    let keep = this
                        .update(cx, |this, cx| {
                            if this.stats_generation != generation
                                || !this.palette_visible
                                || !this.visibility.system_stats
                            {
                                return false;
                            }
                            this.stats = Some(sampled);
                            this.notify_if_changed(cx);
                            true
                        })
                        .unwrap_or(false);
                    if !keep {
                        break;
                    }
                }
                executor.timer(Duration::from_secs(1)).await;
            }
        });
        self.stats_task = Some(task);
    }

    fn deactivate_stats(&mut self) {
        self.stats_generation = self.stats_generation.wrapping_add(1);
        self.stats_task = None;
    }

    fn cancel_clock(&mut self) {
        self.clock_generation = self.clock_generation.wrapping_add(1);
        self.clock_task = None;
    }

    fn reschedule_clock(&mut self, cx: &mut Context<Self>) {
        self.cancel_clock();
        if !self.palette_visible {
            return;
        }
        let now = self.session.now_ms();
        let Some(deadline) = self.next_clock_wake_at(now) else {
            return;
        };
        let generation = self.clock_generation;
        let executor = cx.background_executor().clone();
        let task = cx.spawn(async move |this, cx| {
            let mut deadline = deadline;
            let mut delay = Duration::from_millis(deadline.saturating_sub(now).max(1));
            loop {
                executor.timer(delay).await;
                let wake_at = deadline;
                let next = this
                    .update(cx, |this, cx| {
                        if this.clock_generation != generation || !this.palette_visible {
                            return None;
                        }
                        let now = this.session.now_ms().max(wake_at);
                        this.now = now;
                        this.notify_if_changed(cx);
                        this.next_clock_wake_at(now).map(|next| (next, now))
                    })
                    .ok()
                    .flatten();
                let Some((next_deadline, now)) = next else {
                    break;
                };
                deadline = next_deadline;
                delay = Duration::from_millis(deadline.saturating_sub(now).max(1));
            }
        });
        self.clock_task = Some(task);
    }
}

fn merge_deadline(next: &mut Option<u64>, deadline: Option<u64>) {
    if let Some(deadline) = deadline {
        *next = Some(next.map_or(deadline, |current| current.min(deadline)));
    }
}

fn iso_reset_ms(iso: &str) -> Option<i128> {
    if iso.is_empty() {
        return None;
    }
    chrono::DateTime::parse_from_rfc3339(iso)
        .ok()
        .map(|parsed| parsed.timestamp_millis() as i128)
}

/// Next Unix ms at which `format_reset_iso` / `format_reset_epoch` changes
/// text for a reset at `target_ms` while the clock reads `now`.
fn next_reset_change_at(target_ms: i128, now: u64) -> Option<u64> {
    const DAY_MS: i128 = 24 * 60 * 60 * 1000;
    let diff = target_ms - now as i128;
    if diff <= 0 {
        return None;
    }
    let delta = if diff >= DAY_MS {
        // Date-only label until the countdown crosses under 24 hours.
        diff - (DAY_MS - 1)
    } else {
        // Ceiling-second countdown label; changes when `diff` crosses the next
        // lower whole second.
        let total_seconds = (diff + 999) / 1000;
        diff - (total_seconds - 1) * 1000
    };
    Some(now.saturating_add(delta.max(1) as u64))
}

fn next_rate_notice_change_at(until: u64, now: u64) -> Option<u64> {
    if until <= now {
        return None;
    }
    let diff = until - now;
    let total_seconds = diff.div_ceil(1000);
    let delta = diff - total_seconds.saturating_sub(1) * 1000;
    Some(now.saturating_add(delta.max(1)))
}

fn views_height(views: &Views) -> f32 {
    let mut height = 0.0;
    if let Some(view) = &views.claude {
        height += claude_height(view).max(CLAUDE_PANEL_H);
    }
    if let Some(view) = &views.codex {
        height += codex_height(view).max(CODEX_PANEL_H);
    }
    if let Some(view) = &views.antigravity {
        height += antigravity_height(view).max(ANTIGRAVITY_PANEL_H);
    }
    if views.system_stats.is_some() {
        height += STATS_PANEL_H;
    }
    height
}

fn spinner(theme: PaletteTheme) -> impl IntoElement {
    delayed_spinner(
        "usage-panel-spinner",
        "usage-spinner",
        12.0,
        move || div().into_any_element(),
        move || {
            svg()
                .data(SPINNER_SVG)
                .size(px(12.0))
                .text_color(theme.foreground)
                .with_timed_transformation(
                    TimedTransformation::rotation(
                        Duration::from_secs(1),
                        Transformation::default(),
                    )
                    .with_max_fps(SPINNER_MAX_FPS),
                )
                .into_any_element()
        },
    )
}

fn brand(brand: &'static str, theme: PaletteTheme) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            div()
                .text_size(px(11.0))
                .line_height(px(MONO_11_LINE))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(brand),
        )
        .child(
            div()
                .text_size(px(11.0))
                .line_height(px(MONO_11_LINE))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.muted)
                .child("Usage"),
        )
}

fn panel_root(id: &'static str, label: &'static str, theme: PaletteTheme) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Region)
        .aria_label(label)
        .flex()
        .flex_col()
        .flex_shrink_0()
        .gap(px(PANEL_GAP))
        .pt(px(PANEL_PAD_TOP))
        .pb(px(PANEL_PAD_BOTTOM))
        .px(px(12.0))
        .border_t_1()
        .border_color(theme.divider)
}

fn render_limit_row(id: String, limit: &LimitView, theme: PaletteTheme) -> Stateful<Div> {
    let color = limit.color.rgba();
    let reset = limit.reset.clone();
    let description = limit.description.clone();
    let debug_row = id.clone();
    let debug_track = format!("{id}-track");
    let row = div()
        .id(SharedString::from(id.clone()))
        .debug_selector(move || debug_row)
        .flex()
        .flex_col()
        .h(px(LIMIT_ROW_H))
        .child(
            div()
                .flex()
                .items_baseline()
                .justify_between()
                .h(px(LIMIT_HEADER_H))
                .mb(px(LIMIT_HEADER_GAP))
                .child(
                    div()
                        .text_size(px(11.0))
                        .line_height(px(MONO_11_LINE))
                        .text_color(theme.foreground)
                        .whitespace_nowrap()
                        .child(limit.label.clone()),
                )
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .whitespace_nowrap()
                        .text_size(px(10.0))
                        .line_height(px(MONO_10_LINE))
                        .text_color(theme.muted)
                        .child(
                            div()
                                .text_color(if limit.percent >= 75 {
                                    color
                                } else {
                                    theme.foreground
                                })
                                .child(format!("{}% used", limit.percent)),
                        )
                        .when(!reset.is_empty(), |row| {
                            row.child(
                                div()
                                    .mx(px(4.0))
                                    .text_color(with_alpha(theme.muted, 0.5))
                                    .child("·"),
                            )
                            .child(
                                div()
                                    .text_color(with_alpha(theme.foreground, 0.9))
                                    .child(reset),
                            )
                        }),
                ),
        )
        .child(
            div()
                .id(SharedString::from(format!("{id}-track")))
                .debug_selector(move || debug_track)
                .role(Role::ProgressIndicator)
                .aria_label(SharedString::from(format!("{} usage", limit.label)))
                .aria_min_numeric_value(0.0)
                .aria_max_numeric_value(100.0)
                .aria_numeric_value(limit.percent as f64)
                .w_full()
                .h(px(LIMIT_TRACK_H))
                .rounded(px(2.0))
                .bg(TRACK_BG)
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(relative(limit.percent as f32 / 100.0))
                        .rounded(px(2.0))
                        .bg(color),
                ),
        );
    row.when_some(description, |row, description| {
        let shared = SharedString::from(description);
        let builder = tooltip_builder(shared.clone(), theme);
        row.aria_description(shared)
            .tooltip(move |window, cx| builder(window, cx))
    })
}

struct UsageTooltip {
    text: SharedString,
    theme: PaletteTheme,
}

impl Render for UsageTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(7.0))
            .py(px(3.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(self.theme.border)
            .bg(self.theme.background)
            .text_color(self.theme.foreground)
            .text_size(px(10.0))
            .line_height(px(12.0))
            .child(self.text.clone())
    }
}

fn tooltip_builder(
    text: SharedString,
    theme: PaletteTheme,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |_window, cx| {
        let text = text.clone();
        cx.new(|_| UsageTooltip { text, theme }).into()
    }
}

fn render_limits(prefix: &str, limits: &[LimitView], theme: PaletteTheme) -> Div {
    div().flex().flex_col().gap(px(LIMIT_GAP)).children(
        limits.iter().enumerate().map(|(index, limit)| {
            render_limit_row(format!("{prefix}-limit-{index}"), limit, theme)
        }),
    )
}

fn render_rate_notice(text: String, theme: PaletteTheme) -> Div {
    div()
        .pt(px(2.0))
        .pb(px(2.0))
        .text_size(px(10.0))
        .line_height(px(MONO_10_LINE))
        .text_color(theme.muted)
        .child(text)
}

fn render_error_notice(id: &'static str, text: String) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Alert)
        .pt(px(4.0))
        .pb(px(4.0))
        .text_size(px(11.0))
        .line_height(px(15.0))
        .text_color(COLOR_ERROR_TEXT)
        .child(text)
}

fn render_claude(view: &ClaudeView, theme: PaletteTheme) -> Stateful<Div> {
    panel_root("claude-usage-panel", "Claude usage", theme)
        .min_h(px(CLAUDE_PANEL_H))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .h(px(PANEL_HEADER_H))
                .child(brand("Claude", theme))
                .when(view.loading, |row| row.child(spinner(theme))),
        )
        .when(!view.limits.is_empty(), |panel| {
            panel.child(render_limits("claude", &view.limits, theme))
        })
        .children(
            view.rate_notice
                .as_ref()
                .map(|notice| render_rate_notice(notice.clone(), theme)),
        )
        .children(
            view.error_notice
                .as_ref()
                .map(|error| render_error_notice("claude-usage-error", error.clone())),
        )
}

fn render_codex(view: &CodexView, theme: PaletteTheme) -> Stateful<Div> {
    panel_root("codex-usage-panel", "Codex usage", theme)
        .min_h(px(CODEX_PANEL_H))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .h(px(PANEL_HEADER_H))
                .child(brand("Codex", theme))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .children(view.plan.as_ref().map(|plan| {
                            div()
                                .text_size(px(9.0))
                                .line_height(px(MONO_9_LINE))
                                .text_color(theme.muted)
                                .child(plan.clone())
                        }))
                        .when(view.loading, |row| row.child(spinner(theme))),
                ),
        )
        .when(!view.limits.is_empty(), |panel| {
            panel.child(render_limits("codex", &view.limits, theme))
        })
        .children(view.credits.as_ref().map(|credits| {
            div()
                .text_size(px(10.0))
                .line_height(px(MONO_10_LINE))
                .text_color(theme.muted)
                .child(credits.clone())
        }))
        .children(
            view.rate_notice
                .as_ref()
                .map(|notice| render_rate_notice(notice.clone(), theme)),
        )
        .children(
            view.error_notice
                .as_ref()
                .map(|error| render_error_notice("codex-usage-error", error.clone())),
        )
        .when(view.empty_notice, |panel| {
            panel.child(
                div()
                    .pt(px(4.0))
                    .pb(px(4.0))
                    .text_size(px(11.0))
                    .line_height(px(MONO_11_LINE))
                    .text_color(theme.muted)
                    .child("No usage data available."),
            )
        })
}

fn render_antigravity(view: &AntigravityView, theme: PaletteTheme) -> Stateful<Div> {
    panel_root("antigravity-usage-panel", "Antigravity usage", theme)
        .min_h(px(ANTIGRAVITY_PANEL_H))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .h(px(PANEL_HEADER_H))
                .child(brand("Antigravity", theme))
                .when(view.loading, |row| row.child(spinner(theme))),
        )
        .when(!view.limits.is_empty(), |panel| {
            panel.child(render_limits("antigravity", &view.limits, theme))
        })
        .children(
            view.error_notice
                .as_ref()
                .map(|error| render_error_notice("antigravity-usage-error", error.clone())),
        )
}

fn render_stats(view: &StatsView, theme: PaletteTheme) -> Stateful<Div> {
    div()
        .id("system-stats")
        .debug_selector(|| "system-stats".into())
        .role(Role::Region)
        .aria_label("System utilization")
        .flex()
        .flex_row()
        .flex_shrink_0()
        .gap(px(16.0))
        .pt(px(PANEL_PAD_TOP))
        .pb(px(PANEL_PAD_BOTTOM))
        .px(px(12.0))
        .border_t_1()
        .border_color(theme.divider)
        .children(view.cells.iter().map(|cell| {
            let level_color = stat_color(cell.level);
            let value_text = cell
                .percent
                .map(|percent| format!("{percent}%"))
                .unwrap_or_else(|| "—".to_owned());
            let aria_text = match (cell.percent, cell.detail.as_deref()) {
                (None, _) => "Waiting for data".to_owned(),
                (Some(percent), Some(detail)) => format!("{percent}%, {detail}"),
                (Some(percent), None) => format!("{percent}%"),
            };
            let width = relative(cell.percent.unwrap_or(0) as f32 / 100.0);
            div()
                .id(SharedString::from(format!("stat-cell-{}", cell.id)))
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .justify_between()
                        .mb(px(LIMIT_HEADER_GAP))
                        .h(px(LIMIT_HEADER_H))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .line_height(px(MONO_11_LINE))
                                .text_color(theme.foreground)
                                .child(cell.label),
                        )
                        .child(
                            div()
                                .flex()
                                .items_baseline()
                                .text_size(px(10.0))
                                .line_height(px(MONO_10_LINE))
                                .text_color(theme.muted)
                                .children(
                                    cell.detail
                                        .as_ref()
                                        .map(|detail| div().child(detail.clone())),
                                )
                                .children(cell.detail.as_ref().map(|_| {
                                    div()
                                        .mx(px(4.0))
                                        .text_color(with_alpha(theme.muted, 0.5))
                                        .child("·")
                                }))
                                .child(
                                    div()
                                        .text_color(
                                            if cell.percent.is_some_and(|percent| percent >= 75) {
                                                level_color
                                            } else {
                                                theme.foreground
                                            },
                                        )
                                        .child(value_text),
                                ),
                        ),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("stat-track-{}", cell.id)))
                        .role(Role::ProgressIndicator)
                        .aria_label(SharedString::from(format!("{} utilization", cell.label)))
                        .aria_min_numeric_value(0.0)
                        .aria_max_numeric_value(100.0)
                        .when_some(cell.percent, |track, percent| {
                            track
                                .aria_numeric_value(percent as f64)
                                .aria_value(SharedString::from(aria_text.clone()))
                        })
                        .when(cell.percent.is_none(), |track| {
                            track.aria_value(SharedString::from(aria_text.clone()))
                        })
                        .w_full()
                        .h(px(LIMIT_TRACK_H))
                        .rounded(px(2.0))
                        .bg(TRACK_BG)
                        .overflow_hidden()
                        .child(div().h_full().w(width).rounded(px(2.0)).bg(level_color)),
                )
        }))
}

impl Render for UsagePanels {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.content.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use commandeer_usage::{
        AntigravityGroup, AntigravityLimit, ClaudeModel, ClaudeScope, CodexCredits, CodexRateLimit,
        CodexRateLimitWindow,
    };

    #[test]
    fn claude_labels_and_colors_follow_reference_rules() {
        let session = ClaudeLimit {
            kind: "session".into(),
            percent: 74.6,
            severity: "normal".into(),
            resets_at: String::new(),
            scope: None,
        };
        let view = claude_limit_view(&session, 1_000_000);
        assert_eq!(view.label, "Current session");
        assert_eq!(view.percent, 75);
        // barColor uses the raw percent: 74.6 rounds to 75% for display but
        // stays in the blue band.
        assert_eq!(view.color, TrafficColor::Blue);
        let warning_percent = ClaudeLimit {
            percent: 75.0,
            ..session
        };
        assert_eq!(
            claude_limit_view(&warning_percent, 0).color,
            TrafficColor::Yellow
        );

        let weekly = ClaudeLimit {
            kind: "weekly_all".into(),
            percent: 10.0,
            severity: "normal".into(),
            resets_at: String::new(),
            scope: None,
        };
        assert_eq!(claude_limit_label(&weekly), "Current week (all models)");

        let scoped = ClaudeLimit {
            kind: "weekly_scoped".into(),
            percent: 95.0,
            severity: "normal".into(),
            resets_at: String::new(),
            scope: Some(ClaudeScope {
                model: Some(ClaudeModel {
                    display_name: Some("Fable".into()),
                }),
            }),
        };
        assert_eq!(claude_limit_label(&scoped), "Current week (Fable)");
        assert_eq!(claude_limit_view(&scoped, 0).color, TrafficColor::Red);

        let warning = ClaudeLimit {
            severity: "warning".into(),
            percent: 10.0,
            ..weekly.clone()
        };
        assert_eq!(claude_limit_view(&warning, 0).color, TrafficColor::Yellow);
        let exceeded = ClaudeLimit {
            severity: "exceeded".into(),
            percent: 10.0,
            ..weekly
        };
        assert_eq!(claude_limit_view(&exceeded, 0).color, TrafficColor::Red);
    }

    #[test]
    fn codex_windows_labels_credits_and_periods() {
        let data = CodexUsage {
            plan_type: Some("pro_plus".into()),
            rate_limit: Some(CodexRateLimit {
                allowed: true,
                limit_reached: false,
                primary_window: Some(CodexRateLimitWindow {
                    used_percent: 7,
                    limit_window_seconds: Some(18_000),
                    reset_at: Some(1_000_000),
                }),
                secondary_window: Some(CodexRateLimitWindow {
                    used_percent: 80,
                    limit_window_seconds: Some(604_800),
                    reset_at: None,
                }),
            }),
            additional_rate_limits: Vec::new(),
            credits: Some(CodexCredits {
                has_credits: true,
                unlimited: false,
                balance: Some("12.50".into()),
            }),
        };
        let views = codex_limit_views(&data, 0);
        assert_eq!(views.len(), 2);
        assert_eq!(views[0].label, "Current session");
        assert_eq!(views[0].color, TrafficColor::Blue);
        assert_eq!(views[1].label, "Current week");
        assert_eq!(views[1].color, TrafficColor::Yellow);
        let exceeded = CodexUsage {
            rate_limit: Some(CodexRateLimit {
                allowed: false,
                limit_reached: false,
                primary_window: Some(CodexRateLimitWindow {
                    used_percent: 1,
                    limit_window_seconds: Some(18_000),
                    reset_at: None,
                }),
                secondary_window: None,
            }),
            ..CodexUsage::default()
        };
        assert_eq!(codex_limit_views(&exceeded, 0)[0].color, TrafficColor::Red);
        assert_eq!(codex_credits_text(&data).as_deref(), Some("Credits: 12.50"));
        assert_eq!(plan_label("pro_plus"), "Pro Plus");

        let unlimited = CodexUsage {
            credits: Some(CodexCredits {
                has_credits: false,
                unlimited: true,
                balance: None,
            }),
            ..CodexUsage::default()
        };
        assert_eq!(
            codex_credits_text(&unlimited).as_deref(),
            Some("Credits: unlimited")
        );
        let zero = CodexUsage {
            credits: Some(CodexCredits {
                has_credits: true,
                unlimited: false,
                balance: Some("0".into()),
            }),
            ..CodexUsage::default()
        };
        assert_eq!(codex_credits_text(&zero).as_deref(), Some("Credits: 0"));
    }

    #[test]
    fn codex_period_label_formats_days_and_hours() {
        let window = |seconds| CodexRateLimitWindow {
            used_percent: 0,
            limit_window_seconds: Some(seconds),
            reset_at: None,
        };
        assert_eq!(codex_period_label(&window(0)), "usage");
        assert_eq!(codex_period_label(&window(18_000)), "session");
        assert_eq!(codex_period_label(&window(3 * 3_600)), "session");
        assert_eq!(codex_period_label(&window(604_800)), "week");
        assert_eq!(codex_period_label(&window(2 * 86_400)), "2 days");
        assert_eq!(codex_period_label(&window(7 * 3_600)), "7 hours");
        assert_eq!(codex_period_label(&window(8 * 3_600 + 1)), "usage");
    }

    #[test]
    fn antigravity_labels_match_group_and_window_rules() {
        let usage = AntigravityUsage {
            groups: vec![AntigravityGroup {
                name: "Gemini Models".into(),
                models: "Gemini 4 Neon".into(),
                limits: vec![
                    AntigravityLimit {
                        id: "gemini-5h".into(),
                        window: "5h".into(),
                        percent_used: 4.2,
                        resets_at: String::new(),
                    },
                    AntigravityLimit {
                        id: "gemini-weekly".into(),
                        window: "weekly".into(),
                        percent_used: 80.0,
                        resets_at: String::new(),
                    },
                ],
            }],
        };
        let views = antigravity_limit_views(&usage, 0);
        assert_eq!(views[0].label, "Gemini · 5-hour limit");
        assert_eq!(views[0].percent, 4);
        assert_eq!(views[0].color, TrafficColor::Blue);
        assert_eq!(views[1].label, "Gemini · Weekly limit");
        assert_eq!(views[1].color, TrafficColor::Yellow);
        assert_eq!(views[0].description.as_deref(), Some("Gemini 4 Neon"));
    }

    #[test]
    fn system_stat_cells_use_reference_thresholds_and_details() {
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
        assert_eq!(cells[1].percent, Some(78));
        assert_eq!(cells[1].level, StatLevel::Warning);
        assert_eq!(cells[1].detail.as_deref(), Some("12.0/16.0 GB"));
        assert_eq!(cells[2].percent, Some(94));
        assert_eq!(cells[2].level, StatLevel::Critical);
        assert_eq!(stat_color(StatLevel::Healthy), STAT_HEALTHY);
        assert_eq!(stat_color(StatLevel::Warning), STAT_WARNING);
        assert_eq!(stat_color(StatLevel::Critical), STAT_CRITICAL);
    }

    #[test]
    fn heights_match_reference_box_model() {
        let empty_claude = ClaudeView {
            loading: true,
            limits: Vec::new(),
            rate_notice: None,
            error_notice: None,
        };
        // 1px border + 8 top + 10 bottom + 13 header.
        assert_eq!(claude_height(&empty_claude), 32.0);

        let two_limits = ClaudeView {
            loading: false,
            limits: vec![
                LimitView {
                    label: "a".into(),
                    percent: 0,
                    reset: String::new(),
                    color: TrafficColor::Blue,
                    description: None,
                },
                LimitView {
                    label: "b".into(),
                    percent: 0,
                    reset: String::new(),
                    color: TrafficColor::Blue,
                    description: None,
                },
            ],
            rate_notice: None,
            error_notice: None,
        };
        // 19 chrome + 13 header + 8 gap + (21*2 + 10) limits.
        assert_eq!(claude_height(&two_limits), 19.0 + 13.0 + 8.0 + 52.0);

        let with_notices = ClaudeView {
            loading: false,
            limits: Vec::new(),
            rate_notice: Some("Rate limited — retrying in 5s".into()),
            error_notice: None,
        };
        assert_eq!(claude_height(&with_notices), 19.0 + 13.0 + 8.0 + 16.0);

        assert_eq!(STATS_PANEL_H, 40.0);
    }

    #[test]
    fn layout_height_uses_reserved_minimums_and_grows_for_notices() {
        let limit = LimitView {
            label: "Current session".into(),
            percent: 42,
            reset: String::new(),
            color: TrafficColor::Blue,
            description: None,
        };
        let loading = Views {
            claude: Some(ClaudeView {
                loading: true,
                limits: Vec::new(),
                rate_notice: None,
                error_notice: None,
            }),
            codex: Some(CodexView {
                loading: true,
                plan: None,
                limits: Vec::new(),
                credits: None,
                rate_notice: None,
                error_notice: None,
                empty_notice: false,
            }),
            antigravity: Some(AntigravityView {
                loading: true,
                limits: Vec::new(),
                error_notice: None,
            }),
            system_stats: Some(StatsView {
                cells: stat_cells(None),
            }),
        };
        let loaded = Views {
            claude: Some(ClaudeView {
                loading: false,
                limits: vec![limit.clone(), limit.clone()],
                rate_notice: None,
                error_notice: None,
            }),
            codex: Some(CodexView {
                loading: false,
                plan: Some("Plus".into()),
                limits: vec![limit.clone(), limit.clone()],
                credits: Some("Credits: 12.50".into()),
                rate_notice: None,
                error_notice: None,
                empty_notice: false,
            }),
            antigravity: Some(AntigravityView {
                loading: false,
                limits: vec![limit.clone(), limit.clone()],
                error_notice: None,
            }),
            system_stats: Some(StatsView {
                cells: stat_cells(Some(&SystemStats {
                    cpu: 42.0,
                    mem_used: 8 * 1024 * 1024 * 1024,
                    mem_total: 16 * 1024 * 1024 * 1024,
                    mem_percent: 50.0,
                    gpu: Some(10.0),
                })),
            }),
        };
        assert_eq!(views_height(&loading), views_height(&loaded));
        assert_eq!(
            views_height(&loaded),
            CLAUDE_PANEL_H + CODEX_PANEL_H + ANTIGRAVITY_PANEL_H + STATS_PANEL_H
        );
        assert_eq!(
            CLAUDE_PANEL_H,
            claude_height(&loaded.claude.clone().unwrap())
        );
        assert_eq!(CODEX_PANEL_H, codex_height(&loaded.codex.clone().unwrap()));
        assert_eq!(
            ANTIGRAVITY_PANEL_H,
            antigravity_height(&loaded.antigravity.clone().unwrap())
        );
        let mut with_notice = loaded.clone();
        with_notice.claude = Some(ClaudeView {
            loading: false,
            limits: vec![limit.clone(), limit.clone()],
            rate_notice: Some("Rate limited — retrying in 5s".into()),
            error_notice: None,
        });
        assert!(views_height(&with_notice) > views_height(&loaded));
        let mut fewer = loaded;
        fewer.codex = None;
        assert_eq!(
            views_height(&fewer),
            CLAUDE_PANEL_H + ANTIGRAVITY_PANEL_H + STATS_PANEL_H
        );
    }

    #[test]
    fn rate_limit_notice_only_shows_while_pending() {
        assert_eq!(
            rate_notice(10_000, 5_500).as_deref(),
            Some("Rate limited — retrying in 5s")
        );
        assert_eq!(rate_notice(10_000, 10_000), None);
        assert_eq!(rate_notice(0, 100), None);
    }

    use std::{
        cell::Cell,
        rc::Rc,
        sync::{
            Arc, Mutex,
            atomic::{AtomicU64, AtomicUsize, Ordering},
        },
        time::Duration,
    };

    use commandeer_core::perf::{self, Mark};
    use commandeer_usage::{
        Clock, HttpClient, HttpRequest, HttpResponse, ProcessError, ProcessLauncher, ProcessOutput,
        ProcessSpec, RandomSource, UsageContext, UsageEnvironment,
    };
    use gpui::{Context, Entity, Render, Subscription, TestAppContext, VisualTestContext, Window};

    struct PanelsHost {
        panels: Entity<UsagePanels>,
        _observer: Subscription,
    }

    impl Render for PanelsHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            perf::mark(Mark::RenderStart, 0, 0);
            div().size_full().child(self.panels.clone())
        }
    }

    struct TestClock(Arc<AtomicU64>);
    impl Clock for TestClock {
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    struct FixedRandom(f64);
    impl RandomSource for FixedRandom {
        fn next_unit(&self) -> f64 {
            self.0
        }
    }

    struct NoHttp;
    impl HttpClient for NoHttp {
        fn get(&self, _: &HttpRequest) -> Result<HttpResponse, String> {
            Err("not used".into())
        }
    }

    struct NoProcess;
    impl ProcessLauncher for NoProcess {
        fn run(&self, _: &ProcessSpec) -> Result<ProcessOutput, ProcessError> {
            Err(ProcessError::Failed("not used".into()))
        }
    }

    fn test_session(now: Arc<AtomicU64>) -> UsageSession {
        let clock: Arc<dyn Clock> = Arc::new(TestClock(now));
        let context = UsageContext::new(
            UsageEnvironment::default(),
            std::path::PathBuf::new(),
            clock,
            Arc::new(FixedRandom(0.0)),
            Arc::new(NoHttp),
            Arc::new(NoProcess),
        );
        UsageSession::new(context, None)
    }

    fn add_host(
        cx: &mut TestAppContext,
        panels: Entity<UsagePanels>,
    ) -> (Entity<PanelsHost>, &mut VisualTestContext) {
        cx.add_window_view(move |window, cx| {
            let observer = cx.observe_in(&panels, window, |_: &mut PanelsHost, _, _, cx| {
                perf::mark(Mark::Layout, 0, 0);
                cx.notify();
            });
            PanelsHost {
                panels,
                _observer: observer,
            }
        })
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    fn observe_count<T: 'static>(cx: &mut VisualTestContext, entity: &Entity<T>) -> Rc<Cell<u32>> {
        let count = Rc::new(Cell::new(0));
        let counter = count.clone();
        cx.update(|_, cx| {
            cx.observe(entity, move |_, _| counter.set(counter.get() + 1))
                .detach();
        });
        count
    }

    #[gpui::test]
    fn unchanged_stats_notify_nothing_and_changed_stats_notify_once(cx: &mut TestAppContext) {
        let calls = Arc::new(AtomicUsize::new(0));
        let current = Arc::new(Mutex::new(SystemStats {
            cpu: 32.4,
            mem_used: 12 * 1024 * 1024 * 1024,
            mem_total: 16 * 1024 * 1024 * 1024,
            mem_percent: 78.2,
            gpu: Some(22.0),
        }));
        let source = {
            let calls = calls.clone();
            let current = current.clone();
            Arc::new(move || {
                calls.fetch_add(1, Ordering::SeqCst);
                current.lock().unwrap().clone()
            }) as Arc<dyn Fn() -> SystemStats + Send + Sync>
        };
        let session = test_session(Arc::new(AtomicU64::new(1_000_000)));
        let panels =
            cx.update(|cx| cx.new(|cx| UsagePanels::new_with(cx, session, source.clone())));
        let (_, cx) = add_host(cx, panels.clone());
        panels.update(cx, |panels, cx| {
            panels.set_visible(
                PanelVisibility {
                    system_stats: true,
                    ..PanelVisibility::default()
                },
                cx,
            );
            panels.set_palette_visible(true, cx);
        });
        for _ in 0..10 {
            cx.run_until_parked();
            if calls.load(Ordering::SeqCst) > 0 {
                break;
            }
            cx.executor().advance_clock(Duration::from_millis(1));
        }
        draw(cx);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let content = cx.read(|app| panels.read(app).content.clone());
        let outer_notifies = observe_count(cx, &panels);
        let inner_notifies = observe_count(cx, &content);
        let layout_before = perf::count(Mark::Layout);
        let render_before = perf::count(Mark::RenderStart);
        let calls_before = calls.load(Ordering::SeqCst);

        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(calls.load(Ordering::SeqCst), calls_before + 1);
        assert_eq!(outer_notifies.get(), 0);
        assert_eq!(inner_notifies.get(), 0);
        assert_eq!(perf::count(Mark::Layout), layout_before);
        assert_eq!(perf::count(Mark::RenderStart), render_before);

        current.lock().unwrap().cpu = 81.2;
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(calls.load(Ordering::SeqCst), calls_before + 2);
        assert_eq!(
            outer_notifies.get(),
            0,
            "text-only change must not re-layout"
        );
        assert_eq!(inner_notifies.get(), 1);
        assert_eq!(perf::count(Mark::Layout), layout_before);
        assert_eq!(perf::count(Mark::RenderStart), render_before + 1);
    }

    #[gpui::test]
    fn clock_wakes_only_when_displayed_labels_change(cx: &mut TestAppContext) {
        let now = Arc::new(AtomicU64::new(1_000_000));
        let mut session = test_session(now.clone());
        let reset = chrono::DateTime::from_timestamp_millis(1_003_500)
            .unwrap()
            .to_rfc3339();
        session.complete_claude(Ok(ClaudeUsage {
            limits: vec![ClaudeLimit {
                kind: "session".into(),
                percent: 42.0,
                severity: "normal".into(),
                resets_at: reset,
                scope: None,
            }],
        }));
        let source: Arc<dyn Fn() -> SystemStats + Send + Sync> = Arc::new(|| unreachable!());
        let panels = cx.update(|cx| cx.new(|cx| UsagePanels::new_with(cx, session, source)));
        let (_, cx) = add_host(cx, panels.clone());
        panels.update(cx, |panels, cx| {
            panels.set_visible(
                PanelVisibility {
                    claude: true,
                    system_stats: false,
                    ..PanelVisibility::default()
                },
                cx,
            );
            panels.set_palette_visible(true, cx);
        });
        draw(cx);
        let content = cx.read(|app| panels.read(app).content.clone());
        let outer_notifies = observe_count(cx, &panels);
        let inner_notifies = observe_count(cx, &content);
        let layout_before = perf::count(Mark::Layout);
        let render_before = perf::count(Mark::RenderStart);

        cx.executor().advance_clock(Duration::from_millis(499));
        cx.run_until_parked();
        assert_eq!(inner_notifies.get(), 0);
        assert_eq!(outer_notifies.get(), 0);
        assert_eq!(perf::count(Mark::Layout), layout_before);
        assert_eq!(perf::count(Mark::RenderStart), render_before);

        cx.executor().advance_clock(Duration::from_millis(1));
        cx.run_until_parked();
        assert_eq!(inner_notifies.get(), 1);
        assert_eq!(outer_notifies.get(), 0, "label change must not re-layout");
        assert_eq!(perf::count(Mark::Layout), layout_before);
        assert_eq!(perf::count(Mark::RenderStart), render_before + 1);

        cx.executor().advance_clock(Duration::from_millis(999));
        cx.run_until_parked();
        assert_eq!(inner_notifies.get(), 1);
        cx.executor().advance_clock(Duration::from_millis(1));
        cx.run_until_parked();
        assert_eq!(inner_notifies.get(), 2);
    }

    #[gpui::test]
    fn hidden_panels_do_no_work_and_reopen_with_current_values(cx: &mut TestAppContext) {
        let calls = Arc::new(AtomicUsize::new(0));
        let current = Arc::new(Mutex::new(SystemStats {
            cpu: 20.0,
            mem_used: 4 * 1024 * 1024 * 1024,
            mem_total: 16 * 1024 * 1024 * 1024,
            mem_percent: 25.0,
            gpu: Some(10.0),
        }));
        let source = {
            let calls = calls.clone();
            let current = current.clone();
            Arc::new(move || {
                calls.fetch_add(1, Ordering::SeqCst);
                current.lock().unwrap().clone()
            }) as Arc<dyn Fn() -> SystemStats + Send + Sync>
        };
        let now = Arc::new(AtomicU64::new(1_000_000));
        let mut session = test_session(now);
        session.complete_claude(Ok(ClaudeUsage {
            limits: vec![ClaudeLimit {
                kind: "session".into(),
                percent: 42.0,
                severity: "normal".into(),
                resets_at: chrono::DateTime::from_timestamp_millis(1_003_500)
                    .unwrap()
                    .to_rfc3339(),
                scope: None,
            }],
        }));
        let panels =
            cx.update(|cx| cx.new(|cx| UsagePanels::new_with(cx, session, source.clone())));
        let (_, cx) = add_host(cx, panels.clone());
        panels.update(cx, |panels, cx| {
            panels.set_visible(
                PanelVisibility {
                    claude: true,
                    system_stats: true,
                    ..PanelVisibility::default()
                },
                cx,
            );
            panels.set_palette_visible(true, cx);
        });
        for _ in 0..10 {
            cx.run_until_parked();
            if calls.load(Ordering::SeqCst) > 0 {
                break;
            }
            cx.executor().advance_clock(Duration::from_millis(1));
        }
        draw(cx);
        let calls_before_hide = calls.load(Ordering::SeqCst);
        let content = cx.read(|app| panels.read(app).content.clone());
        let outer_notifies = observe_count(cx, &panels);
        let inner_notifies = observe_count(cx, &content);
        panels.update(cx, |panels, cx| panels.set_palette_visible(false, cx));
        cx.run_until_parked();
        draw(cx);
        outer_notifies.set(0);
        inner_notifies.set(0);
        let layout_before = perf::count(Mark::Layout);
        let render_before = perf::count(Mark::RenderStart);

        cx.executor().advance_clock(Duration::from_secs(600));
        cx.run_until_parked();
        assert_eq!(calls.load(Ordering::SeqCst), calls_before_hide);
        assert_eq!(outer_notifies.get(), 0);
        assert_eq!(inner_notifies.get(), 0);
        assert_eq!(perf::count(Mark::Layout), layout_before);
        assert_eq!(perf::count(Mark::RenderStart), render_before);

        current.lock().unwrap().cpu = 88.0;
        panels.update(cx, |panels, cx| panels.set_palette_visible(true, cx));
        let views_before_poll = panels.read_with(cx, |panels, _| panels.views());
        assert_eq!(
            views_before_poll
                .system_stats
                .as_ref()
                .and_then(|view| view.cells.first())
                .and_then(|cell| cell.percent),
            Some(20),
            "reopening must not flash an empty stats panel"
        );
        for _ in 0..10 {
            cx.run_until_parked();
            if calls.load(Ordering::SeqCst) > calls_before_hide {
                break;
            }
            cx.executor().advance_clock(Duration::from_millis(1));
        }
        draw(cx);
        let views_after_poll = panels.read_with(cx, |panels, _| panels.views());
        assert_eq!(
            views_after_poll
                .system_stats
                .as_ref()
                .and_then(|view| view.cells.first())
                .and_then(|cell| cell.percent),
            Some(88)
        );
        assert!(calls.load(Ordering::SeqCst) > calls_before_hide);
    }
}
