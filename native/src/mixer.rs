//! Session mixer backed by one Windows Core Audio worker while the step is open.
//! Mirrors `src/components/VolumeMixer.tsx`: optimistic session updates, per-app
//! coalesced writes, two-second refreshes, keyboard navigation and app icons.

use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use commandeer_files::IconService;
use commandeer_windows::audio::{self, AudioSession};
use gpui::{
    AnyView, App, Bounds, BoxShadow, Context, EventEmitter, FocusHandle, FontWeight, KeyBinding,
    MouseButton, MouseDownEvent, Pixels, Render, RenderImage, Rgba, Role, ScrollHandle,
    SharedString, Stateful, Task, Window, actions, canvas, div, img, linear_color_stop,
    linear_gradient, prelude::*, relative, rgb, rgba, svg,
};

use crate::theme::{PaletteTheme, font_family_mono};
use crate::views::layout::scaled_px as px;

actions!(
    mixer,
    [
        Close,
        Previous,
        Next,
        Quieter,
        Louder,
        QuieterByTen,
        LouderByTen,
        Mute
    ]
);

pub struct Closed;

const REFRESH_INTERVAL: Duration = Duration::from_secs(2);
const MIXER_HEADER_H: f32 = 57.0;
const MIXER_BODY_PAD: f32 = 14.0;
const MIXER_ROW_H: f32 = 52.0;
const MIXER_MAX_BODY_H: f32 = 350.0;
const MIXER_EMPTY_BLOCK_H: f32 = 97.0;

const VOLUME_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><path d="M15.54 8.46a5 5 0 0 1 0 7.07"/><path d="M19.07 4.93a10 10 0 0 1 0 14.14"/></svg>"##;
const VOLUME_OFF_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><line x1="22" x2="16" y1="9" y2="15"/><line x1="16" x2="22" y1="9" y2="15"/></svg>"##;

const SELECTED_FG: Rgba = Rgba {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 1.0,
};
const SELECTED_SUBLABEL_FG: Rgba = Rgba {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 0.78,
};
const ACTIVE_INDICATOR: Rgba = Rgba {
    r: 48.0 / 255.0,
    g: 209.0 / 255.0,
    b: 88.0 / 255.0,
    a: 1.0,
};
const MUTE_ACCENT: Rgba = Rgba {
    r: 247.0 / 255.0,
    g: 118.0 / 255.0,
    b: 142.0 / 255.0,
    a: 1.0,
};
const TRANSPARENT: Rgba = Rgba {
    r: 0.0,
    g: 0.0,
    b: 0.0,
    a: 0.0,
};

type Icon = Arc<RenderImage>;

#[derive(Clone, Copy, PartialEq)]
struct MixerTheme {
    background: Rgba,
    foreground: Rgba,
    muted: Rgba,
    accent: Rgba,
    divider: Rgba,
    border: Rgba,
    bg_tab: Rgba,
    bg_select: Rgba,
}

impl MixerTheme {
    fn blend(base: Rgba, top: Rgba, amount: f32, alpha: f32) -> Rgba {
        Rgba {
            r: base.r + (top.r - base.r) * amount,
            g: base.g + (top.g - base.g) * amount,
            b: base.b + (top.b - base.b) * amount,
            a: alpha,
        }
    }
}

impl Default for MixerTheme {
    fn default() -> Self {
        Self::from(PaletteTheme::default())
    }
}

impl From<PaletteTheme> for MixerTheme {
    fn from(palette: PaletteTheme) -> Self {
        let defaults = PaletteTheme::default();
        let default_tokyo = palette.background == defaults.background
            && palette.foreground == defaults.foreground
            && palette.muted == defaults.muted
            && palette.accent == defaults.accent
            && palette.divider == defaults.divider
            && palette.border == defaults.border;
        let bg_tab = if default_tokyo {
            Rgba {
                r: 36.0 / 255.0,
                g: 40.0 / 255.0,
                b: 59.0 / 255.0,
                a: 0.9,
            }
        } else {
            Self::blend(palette.background, palette.foreground, 0.06, 0.9)
        };
        let bg_select = if default_tokyo {
            Rgba {
                a: 0.14,
                ..rgb(0x7aa2f7)
            }
        } else {
            Rgba {
                a: 0.14,
                ..palette.accent
            }
        };
        Self {
            background: palette.background,
            foreground: palette.foreground,
            muted: palette.muted,
            accent: palette.accent,
            divider: palette.divider,
            border: palette.border,
            bg_tab,
            bg_select,
        }
    }
}

fn alpha(color: Rgba, factor: f32) -> Rgba {
    Rgba {
        a: (color.a * factor).clamp(0.0, 1.0),
        ..color
    }
}

enum Request {
    Volume { id: String, level: f32 },
    Mute { id: String },
}

enum WriteOutcome {
    Volume,
    Mute(bool),
}

enum WorkerEvent {
    Snapshot {
        initial: bool,
        result: Result<Vec<AudioSession>, String>,
    },
    WriteDone {
        id: String,
        result: Result<WriteOutcome, String>,
    },
}

struct MixerTooltip {
    text: SharedString,
    theme: MixerTheme,
}

impl Render for MixerTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(7.0))
            .py(px(3.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(self.theme.border)
            .bg(rgb(0x1a1b26))
            .text_color(self.theme.foreground)
            .text_size(px(10.0))
            .line_height(px(12.0))
            .child(self.text.clone())
    }
}

pub struct Mixer {
    focus: FocusHandle,
    sessions: Vec<AudioSession>,
    selected_id: Option<String>,
    state: Option<(mpsc::Sender<Request>, Task<()>)>,
    loading: bool,
    error: Option<String>,
    pending: HashMap<String, u32>,
    theme: MixerTheme,
    scroll: ScrollHandle,
    icon_service: Arc<IconService>,
    icons: HashMap<String, Option<Icon>>,
    icon_pending: HashSet<String>,
    active: bool,
    #[cfg(test)]
    test_sessions: Option<Vec<AudioSession>>,
}

impl EventEmitter<Closed> for Mixer {}

impl Mixer {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            sessions: Vec::new(),
            selected_id: None,
            state: None,
            loading: true,
            error: None,
            pending: HashMap::new(),
            theme: MixerTheme::default(),
            scroll: ScrollHandle::new(),
            icon_service: Arc::new(IconService::windows(
                std::env::current_exe().ok(),
                Some(include_bytes!("../../src-tauri/icons/128x128.png")),
            )),
            icons: HashMap::new(),
            icon_pending: HashSet::new(),
            active: false,
            #[cfg(test)]
            test_sessions: None,
        }
    }

    /// Seed synthetic sessions instead of spawning the Core Audio worker.
    #[cfg(test)]
    pub(crate) fn set_test_sessions(&mut self, sessions: Vec<AudioSession>) {
        self.test_sessions = Some(sessions);
    }

    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    #[cfg(test)]
    pub(crate) fn set_test_error(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        self.error = error;
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn test_selected_id(&self) -> Option<String> {
        self.selected_id.clone()
    }

    #[cfg(test)]
    pub(crate) fn test_session_state(&self, id: &str) -> Option<(f32, bool)> {
        self.sessions
            .iter()
            .find(|session| session.id == id)
            .map(|session| (session.volume, session.muted))
    }

    pub fn set_theme(&mut self, theme: PaletteTheme, cx: &mut Context<Self>) {
        let mapped = MixerTheme::from(theme);
        if mapped != self.theme {
            self.theme = mapped;
            cx.notify();
        }
    }

    pub fn height(&self) -> f32 {
        content_height(self.sessions.len(), self.loading, self.error.is_some())
    }

    pub fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.is_some() {
            return;
        }
        #[cfg(test)]
        if let Some(sessions) = self.test_sessions.take() {
            window.focus(&self.focus, cx);
            self.active = true;
            self.loading = false;
            self.error = None;
            self.sessions = sessions;
            self.selected_id = self.sessions.first().map(|session| session.id.clone());
            self.pending.clear();
            self.ensure_icons(cx);
            cx.notify();
            return;
        }
        self.active = true;
        window.focus(&self.focus, cx);
        self.loading = true;
        self.error = None;
        let (request_tx, request_rx) = mpsc::channel();
        let (event_tx, event_rx) = async_channel::bounded(64);
        if let Err(error) = std::thread::Builder::new()
            .name("commandeer-mixer".into())
            .spawn(move || run_worker(request_rx, event_tx))
        {
            self.active = false;
            self.loading = false;
            self.error = Some(format!("Could not start the audio worker: {error}"));
            cx.notify();
            return;
        }
        let listener = cx.spawn(async move |this, cx| {
            while let Ok(event) = event_rx.recv().await {
                if this
                    .update(cx, |this, cx| this.handle_event(event, cx))
                    .is_err()
                {
                    return;
                }
            }
        });
        self.state = Some((request_tx, listener));
        cx.notify();
    }

    pub fn hide(&mut self) {
        self.active = false;
        self.state = None;
        self.sessions.clear();
        self.selected_id = None;
        self.loading = true;
        self.error = None;
        self.pending.clear();
        self.scroll = ScrollHandle::new();
    }

    fn selected_index(&self) -> usize {
        self.selected_id
            .as_deref()
            .and_then(|id| self.sessions.iter().position(|session| session.id == id))
            .unwrap_or(0)
    }

    fn handle_event(&mut self, event: WorkerEvent, cx: &mut Context<Self>) {
        match event {
            WorkerEvent::Snapshot { initial, result } => {
                let mut changed = false;
                match result {
                    Ok(incoming) => {
                        let next: Vec<AudioSession> = if self.pending.is_empty() {
                            incoming
                        } else {
                            let previous: HashMap<String, AudioSession> = self
                                .sessions
                                .iter()
                                .cloned()
                                .map(|session| (session.id.clone(), session))
                                .collect();
                            incoming
                                .into_iter()
                                .map(|session| {
                                    if self.pending.get(&session.id).copied().unwrap_or_default()
                                        > 0
                                        && let Some(previous) = previous.get(&session.id)
                                    {
                                        return AudioSession {
                                            volume: previous.volume,
                                            muted: previous.muted,
                                            ..session
                                        };
                                    }
                                    session
                                })
                                .collect()
                        };
                        let sessions_changed = !sessions_visibly_equal(&self.sessions, &next);
                        let previous_selected = self.selected_id.clone();
                        let selected_present = previous_selected
                            .as_deref()
                            .is_some_and(|id| next.iter().any(|session| session.id == id));
                        let next_selected = if selected_present {
                            previous_selected.clone()
                        } else {
                            next.first().map(|session| session.id.clone())
                        };
                        let selection_changed = previous_selected != next_selected;
                        let error_cleared = self.error.is_some();
                        self.sessions = next;
                        self.selected_id = next_selected;
                        self.error = None;
                        if sessions_changed || selection_changed {
                            self.ensure_icons(cx);
                        }
                        changed = sessions_changed || selection_changed || error_cleared;
                    }
                    Err(error) => {
                        if self.error.as_deref() != Some(error.as_str()) {
                            self.error = Some(error);
                            changed = true;
                        }
                    }
                }
                if initial && self.loading {
                    self.loading = false;
                    changed = true;
                }
                if changed {
                    cx.notify();
                }
            }
            WorkerEvent::WriteDone { id, result } => {
                let pending_left = match self.pending.get_mut(&id) {
                    Some(count) if *count <= 1 => 0,
                    Some(count) => {
                        *count -= 1;
                        *count
                    }
                    None => 0,
                };
                if pending_left == 0 {
                    self.pending.remove(&id);
                }
                let mut changed = false;
                match result {
                    Ok(WriteOutcome::Mute(muted)) => {
                        // A newer optimistic toggle may still be in flight; only
                        // adopt the worker's result once the queue settles.
                        if pending_left == 0
                            && let Some(session) =
                                self.sessions.iter_mut().find(|session| session.id == id)
                            && session.muted != muted
                        {
                            session.muted = muted;
                            changed = true;
                        }
                    }
                    Ok(WriteOutcome::Volume) => {}
                    Err(error) => {
                        if self.error.as_deref() != Some(error.as_str()) {
                            self.error = Some(error);
                            changed = true;
                        }
                    }
                }
                if changed {
                    cx.notify();
                }
            }
        }
    }

    fn ensure_icons(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<String> = self
            .sessions
            .iter()
            .filter_map(|session| session.exe_path.clone())
            .collect();
        for path in paths {
            let key = path.to_lowercase();
            if self.icons.contains_key(&key) || !self.icon_pending.insert(key.clone()) {
                continue;
            }
            let service = self.icon_service.clone();
            let task = cx.background_executor().spawn(async move {
                service
                    .path_icon(&path)
                    .and_then(|url| decode_icon_data_url(&url))
            });
            cx.spawn(async move |this, cx| {
                let icon = task.await;
                let _ = this.update(cx, |this, cx| {
                    this.icon_pending.remove(&key);
                    let had_icon = matches!(this.icons.get(&key), Some(Some(_)));
                    let shows_icon = icon.is_some();
                    this.icons.insert(key.clone(), icon);
                    let visible = this.active
                        && !had_icon
                        && shows_icon
                        && this.sessions.iter().any(|session| {
                            session
                                .exe_path
                                .as_deref()
                                .is_some_and(|path| path.eq_ignore_ascii_case(&key))
                        });
                    if visible {
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    fn move_selection(&mut self, direction: i8, cx: &mut Context<Self>) {
        let current = self.selected_index();
        let next = next_mixer_index(current, self.sessions.len(), direction);
        if let Some(session) = self.sessions.get(next) {
            if self.selected_id.as_deref() == Some(session.id.as_str()) {
                return;
            }
            self.selected_id = Some(session.id.clone());
            self.scroll.scroll_to_item(next);
            cx.notify();
        }
    }

    fn adjust(&mut self, delta: f32, cx: &mut Context<Self>) {
        if self.sessions.is_empty() {
            return;
        }
        let index = self.selected_index().min(self.sessions.len() - 1);
        let id = self.sessions[index].id.clone();
        let volume = clamp_mixer_volume(self.sessions[index].volume + delta);
        if volume == self.sessions[index].volume {
            return;
        }
        self.sessions[index].volume = volume;
        self.queue_write(
            &id,
            Request::Volume {
                id: id.clone(),
                level: volume,
            },
        );
        cx.notify();
    }

    fn toggle_selected_mute(&mut self, cx: &mut Context<Self>) {
        if self.sessions.is_empty() {
            return;
        }
        let index = self.selected_index().min(self.sessions.len() - 1);
        let id = self.sessions[index].id.clone();
        self.toggle_mute(&id, cx);
    }

    fn toggle_mute(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(session) = self.sessions.iter_mut().find(|session| session.id == id) else {
            return;
        };
        session.muted = !session.muted;
        self.queue_write(id, Request::Mute { id: id.to_owned() });
        cx.notify();
    }

    fn queue_write(&mut self, id: &str, request: Request) {
        *self.pending.entry(id.to_owned()).or_insert(0) += 1;
        let sent = self
            .state
            .as_ref()
            .is_some_and(|(sender, _)| sender.send(request).is_ok());
        if !sent {
            if let Some(count) = self.pending.get_mut(id) {
                if *count <= 1 {
                    self.pending.remove(id);
                } else {
                    *count -= 1;
                }
            }
            if self.state.is_some() {
                self.error = Some("The audio mixer worker stopped unexpectedly".to_owned());
            }
        }
    }

    fn select_session(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.sessions.iter().position(|session| session.id == id) else {
            return;
        };
        let changed = self.selected_id.as_deref() != Some(id);
        self.selected_id = Some(id.to_owned());
        window.focus(&self.focus, cx);
        if changed {
            self.scroll.scroll_to_item(index);
            cx.notify();
        }
    }

    fn select_and_set_volume(
        &mut self,
        id: &str,
        level: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.sessions.iter().position(|session| session.id == id) else {
            return;
        };
        let volume = clamp_mixer_volume(level);
        let changed_selection = self.selected_id.as_deref() != Some(id);
        let changed_volume = volume != self.sessions[index].volume;
        self.selected_id = Some(id.to_owned());
        if changed_volume {
            self.sessions[index].volume = volume;
            self.queue_write(
                id,
                Request::Volume {
                    id: id.to_owned(),
                    level: volume,
                },
            );
        }
        window.focus(&self.focus, cx);
        if changed_selection {
            self.scroll.scroll_to_item(index);
        }
        if changed_selection || changed_volume {
            cx.notify();
        }
    }

    fn select_and_toggle_mute(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.sessions.iter().position(|session| session.id == id) else {
            return;
        };
        let changed_selection = self.selected_id.as_deref() != Some(id);
        self.selected_id = Some(id.to_owned());
        self.toggle_mute(id, cx);
        window.focus(&self.focus, cx);
        if changed_selection {
            self.scroll.scroll_to_item(index);
        }
    }

    fn tooltip(
        &self,
        text: impl Into<SharedString>,
        theme: MixerTheme,
    ) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
        let text = text.into();
        move |_window, cx| {
            cx.new(|_| MixerTooltip {
                text: text.clone(),
                theme,
            })
            .into()
        }
    }
}

pub fn clamp_mixer_volume(value: f32) -> f32 {
    value.clamp(0.0, 1.0)
}

fn volume_percent(value: f32) -> u32 {
    (clamp_mixer_volume(value) * 100.0).round() as u32
}

fn session_visibly_equal(a: &AudioSession, b: &AudioSession) -> bool {
    a.id == b.id
        && a.name == b.name
        && a.muted == b.muted
        && a.active == b.active
        && a.exe_path == b.exe_path
        && volume_percent(a.volume) == volume_percent(b.volume)
}

fn sessions_visibly_equal(a: &[AudioSession], b: &[AudioSession]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(left, right)| session_visibly_equal(left, right))
}

pub fn next_mixer_index(current: usize, count: usize, direction: i8) -> usize {
    if count == 0 {
        return 0;
    }
    let next = current as isize + direction as isize;
    next.clamp(0, count as isize - 1) as usize
}

fn content_height(session_count: usize, loading: bool, _has_error: bool) -> f32 {
    let body = if session_count == 0 {
        if loading {
            MIXER_BODY_PAD
        } else {
            MIXER_BODY_PAD + MIXER_EMPTY_BLOCK_H
        }
    } else {
        (MIXER_BODY_PAD + MIXER_ROW_H * session_count as f32).min(MIXER_MAX_BODY_H)
    };
    MIXER_HEADER_H + body
}

fn run_worker(requests: mpsc::Receiver<Request>, events: async_channel::Sender<WorkerEvent>) {
    let initial = audio::list_audio_sessions();
    if events
        .send_blocking(WorkerEvent::Snapshot {
            initial: true,
            result: initial,
        })
        .is_err()
    {
        return;
    }
    let mut next_poll = Instant::now() + REFRESH_INTERVAL;
    loop {
        let timeout = next_poll.saturating_duration_since(Instant::now());
        match requests.recv_timeout(timeout) {
            Ok(request) => {
                let (id, result) = match request {
                    Request::Volume { id, level } => {
                        let result =
                            audio::set_audio_session_volume(&id, clamp_mixer_volume(level))
                                .map(|()| WriteOutcome::Volume);
                        (id, result)
                    }
                    Request::Mute { id } => {
                        let result = audio::toggle_audio_session_mute(&id).map(WriteOutcome::Mute);
                        (id, result)
                    }
                };
                let failed = result.is_err();
                if events
                    .send_blocking(WorkerEvent::WriteDone { id, result })
                    .is_err()
                {
                    return;
                }
                if failed {
                    let refreshed = audio::list_audio_sessions();
                    if events
                        .send_blocking(WorkerEvent::Snapshot {
                            initial: false,
                            result: refreshed,
                        })
                        .is_err()
                    {
                        return;
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let snapshot = audio::list_audio_sessions();
                if events
                    .send_blocking(WorkerEvent::Snapshot {
                        initial: false,
                        result: snapshot,
                    })
                    .is_err()
                {
                    return;
                }
                next_poll = Instant::now() + REFRESH_INTERVAL;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn decode_icon_data_url(data_url: &str) -> Option<Icon> {
    let payload = data_url.strip_prefix("data:image/png;base64,")?;
    let bytes = STANDARD.decode(payload).ok()?;
    let mut pixels = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
        .ok()?
        .into_rgba8();
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new([image::Frame::new(pixels)])))
}

fn render_volume_svg(muted: bool, size: f32, color: Rgba) -> impl IntoElement {
    svg()
        .data(if muted { VOLUME_OFF_SVG } else { VOLUME_SVG })
        .size(px(size))
        .text_color(color)
}

fn render_app_icon(
    icon: Option<&Icon>,
    muted: bool,
    selected: bool,
    theme: MixerTheme,
) -> impl IntoElement {
    let color = if selected { SELECTED_FG } else { theme.muted };
    div()
        .size(px(30.0))
        .flex_none()
        .rounded(px(7.0))
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .bg(if selected { TRANSPARENT } else { theme.bg_tab })
        .text_color(color)
        .opacity(if muted { 0.55 } else { 1.0 })
        .children(icon.cloned().map(|icon| img(icon).size(px(24.0))))
        .when(icon.is_none(), |well| {
            well.child(render_volume_svg(muted, 17.0, color))
        })
}

impl Mixer {
    fn render_row(&self, session: &AudioSession, cx: &mut Context<Self>) -> Stateful<gpui::Div> {
        let theme = self.theme;
        let selected = self.selected_id.as_deref() == Some(session.id.as_str());
        let percent = volume_percent(session.volume);
        let fill = if session.muted { 0 } else { percent };
        let fill_color = if session.muted {
            if selected {
                SELECTED_SUBLABEL_FG
            } else {
                theme.muted
            }
        } else if selected {
            SELECTED_FG
        } else {
            theme.accent
        };
        let name_color = if selected {
            SELECTED_FG
        } else {
            theme.foreground
        };
        let sublabel_color = if selected {
            SELECTED_SUBLABEL_FG
        } else if session.active {
            ACTIVE_INDICATOR
        } else {
            theme.muted
        };
        let percent_color = if selected {
            if session.muted {
                SELECTED_SUBLABEL_FG
            } else {
                SELECTED_FG
            }
        } else if session.muted {
            theme.muted
        } else {
            theme.foreground
        };
        let track_bg = if selected {
            SELECTED_SUBLABEL_FG
        } else {
            theme.border
        };
        let thumb_border = if selected {
            theme.accent
        } else {
            theme.background
        };
        let icon: Option<&Icon> = session
            .exe_path
            .as_ref()
            .and_then(|path| self.icons.get(&path.to_lowercase()))
            .and_then(Option::as_ref);
        let row_id = session.id.clone();
        let select_id = session.id.clone();
        let slider_id = session.id.clone();
        let mute_id = session.id.clone();
        let slider_bounds: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::new(Cell::new(None));
        let bounds_for_canvas = slider_bounds.clone();
        let tooltip = self.tooltip(
            if session.muted {
                "Unmute (Space)"
            } else {
                "Mute (Space)"
            },
            theme,
        );
        let tooltip = Rc::new(tooltip);
        let tooltip_for_button = tooltip.clone();
        let mute_label = if session.muted {
            format!("Unmute {}", session.name)
        } else {
            format!("Mute {}", session.name)
        };
        let slider_label = format!("{} volume", session.name);
        let debug_row = format!("mixer-row-{row_id}");
        let debug_slider = format!("mixer-slider-{slider_id}");
        let debug_mute = format!("mixer-mute-{mute_id}");
        let active_shadow = (session.active && !selected).then(|| {
            vec![BoxShadow::new(px(0.0), px(0.0), ACTIVE_INDICATOR.into()).blur_radius(px(4.0))]
        });
        div()
            .id(SharedString::from(format!("mixer-row-{row_id}")))
            .debug_selector(move || debug_row)
            .accessibility_id(SharedString::from(format!("mixer-session-{row_id}")))
            .flex()
            .items_center()
            .gap(px(10.0))
            .h(px(MIXER_ROW_H))
            .px(px(9.0))
            .py(px(7.0))
            .rounded(px(5.0))
            .bg(if selected { theme.accent } else { TRANSPARENT })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select_session(&select_id, window, cx);
            }))
            .child(render_app_icon(icon, session.muted, selected, theme))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w(px(105.0))
                    .flex_grow(0.8)
                    .flex_shrink(1.0)
                    .flex_basis(px(0.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .w_full()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(12.0))
                            .line_height(px(16.0))
                            .text_color(name_color)
                            .child(session.name.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .mt(px(3.0))
                            .text_size(px(9.0))
                            .line_height(px(12.0))
                            .text_color(sublabel_color)
                            .child(
                                div()
                                    .size(px(5.0))
                                    .rounded(px(2.5))
                                    .bg(sublabel_color)
                                    .when_some(active_shadow, |dot, shadow| dot.shadow(shadow)),
                            )
                            .child(if session.active { "Playing" } else { "Ready" }),
                    ),
            )
            .child(
                div()
                    .id(SharedString::from(format!("mixer-slider-{slider_id}")))
                    .debug_selector(move || debug_slider)
                    .role(Role::Slider)
                    .aria_label(SharedString::from(slider_label))
                    .aria_min_numeric_value(0.0)
                    .aria_max_numeric_value(100.0)
                    .aria_numeric_value(percent as f64)
                    .relative()
                    .h(px(20.0))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .flex_grow(1.4)
                    .flex_shrink(1.0)
                    .flex_basis(px(0.0))
                    .min_w(px(150.0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            let Some(bounds) = bounds_for_canvas.get() else {
                                return;
                            };
                            if bounds.size.width <= px(0.0) {
                                return;
                            }
                            let fraction = ((event.position.x.as_f32() - bounds.origin.x.as_f32())
                                / bounds.size.width.as_f32())
                            .clamp(0.0, 1.0);
                            this.select_and_set_volume(&slider_id, fraction, window, cx);
                        }),
                    )
                    .child(
                        canvas(
                            move |bounds, _window, _cx| {
                                slider_bounds.set(Some(bounds));
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .top(px(0.0))
                        .left(px(0.0))
                        .size_full(),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(4.0))
                            .rounded(px(999.0))
                            .bg(track_bg)
                            .opacity(if selected { 0.55 } else { 1.0 })
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(fill as f32 / 100.0))
                                    .rounded(px(999.0))
                                    .bg(fill_color),
                            ),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(px(5.0))
                            .left(relative(fill as f32 / 100.0))
                            .ml(px(-5.0))
                            .size(px(10.0))
                            .rounded(px(5.0))
                            .border_2()
                            .border_color(thumb_border)
                            .bg(fill_color)
                            .shadow(vec![
                                BoxShadow::new(px(0.0), px(1.0), rgba(0x0000004d).into())
                                    .blur_radius(px(4.0)),
                            ]),
                    ),
            )
            .child(
                div()
                    .w(px(42.0))
                    .flex_none()
                    .text_right()
                    .font_family(font_family_mono())
                    .text_size(px(10.0))
                    .line_height(px(12.0))
                    .text_color(percent_color)
                    .child(format!("{percent}%")),
            )
            .child(
                div().w(px(28.0)).flex_none().flex().items_center().child(
                    div()
                        .id(SharedString::from(format!("mixer-mute-{mute_id}")))
                        .debug_selector(move || debug_mute)
                        .role(Role::Button)
                        .aria_label(SharedString::from(mute_label))
                        .aria_description(if session.muted {
                            "Unmute (Space)"
                        } else {
                            "Mute (Space)"
                        })
                        .size(px(26.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .bg(if session.muted {
                            if selected {
                                alpha(SELECTED_FG, 0.12)
                            } else {
                                theme.bg_select
                            }
                        } else {
                            TRANSPARENT
                        })
                        .text_color(if session.muted {
                            if selected { SELECTED_FG } else { MUTE_ACCENT }
                        } else if selected {
                            SELECTED_SUBLABEL_FG
                        } else {
                            theme.muted
                        })
                        .tooltip(move |window, cx| (tooltip_for_button)(window, cx))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.select_and_toggle_mute(&mute_id, window, cx);
                        }))
                        .child(render_volume_svg(
                            session.muted,
                            14.0,
                            if session.muted {
                                if selected { SELECTED_FG } else { MUTE_ACCENT }
                            } else if selected {
                                SELECTED_SUBLABEL_FG
                            } else {
                                theme.muted
                            },
                        )),
                ),
            )
    }
}

impl Render for Mixer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let loading_label = if self.loading {
            "Loading…".to_owned()
        } else {
            format!(
                "{} {}",
                self.sessions.len(),
                if self.sessions.len() == 1 {
                    "app"
                } else {
                    "apps"
                }
            )
        };
        let header_gradient = linear_gradient(
            180.0,
            linear_color_stop(theme.bg_tab, 0.0),
            linear_color_stop(alpha(theme.bg_tab, 0.0), 1.0),
        );
        div()
            .id("volume-mixer")
            .role(Role::Application)
            .aria_label("Volume Mixer")
            .key_context("VolumeMixer")
            .track_focus(&self.focus)
            .size_full()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .font_family("Segoe UI")
            .text_color(theme.foreground)
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(Closed)))
            .on_action(cx.listener(|this, _: &Previous, _, cx| {
                this.move_selection(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &Next, _, cx| {
                this.move_selection(1, cx);
            }))
            .on_action(cx.listener(|this, _: &Quieter, _, cx| {
                this.adjust(-0.02, cx);
            }))
            .on_action(cx.listener(|this, _: &Louder, _, cx| {
                this.adjust(0.02, cx);
            }))
            .on_action(cx.listener(|this, _: &QuieterByTen, _, cx| {
                this.adjust(-0.10, cx);
            }))
            .on_action(cx.listener(|this, _: &LouderByTen, _, cx| {
                this.adjust(0.10, cx);
            }))
            .on_action(cx.listener(|this, _: &Mute, _, cx| {
                this.toggle_selected_mute(cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pt(px(12.0))
                    .pb(px(10.0))
                    .px(px(14.0))
                    .border_b_1()
                    .border_color(theme.divider)
                    .bg(header_gradient)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .size(px(32.0))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(9.0))
                                    .bg(theme.bg_select)
                                    .text_color(theme.accent)
                                    .child(render_volume_svg(false, 18.0, theme.accent)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(px(15.0))
                                            .line_height(px(19.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.foreground)
                                            .child("Volume Mixer"),
                                    )
                                    .child(
                                        div()
                                            .mt(px(2.0))
                                            .text_size(px(10.0))
                                            .line_height(px(13.0))
                                            .text_color(theme.muted)
                                            .child("↑↓ select · ←→ adjust · Shift for 10% · Space mute"),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded(px(999.0))
                            .border_1()
                            .border_color(theme.divider)
                            .bg(theme.bg_tab)
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .text_color(theme.muted)
                            .child(loading_label),
                    ),
            )
            .child(
                div()
                    .id("mixer-sessions")
                    .flex()
                    .flex_col()
                    .max_h(px(MIXER_MAX_BODY_H))
                    .overflow_y_scroll()
                    .px(px(8.0))
                    .py(px(7.0))
                    .track_scroll(&self.scroll)
                    .when(!self.loading && self.sessions.is_empty(), |body| {
                        body.child(
                            div()
                                .flex()
                                .flex_col()
                                .items_center()
                                .pt(px(28.0))
                                .pb(px(32.0))
                                .px(px(18.0))
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .line_height(px(17.0))
                                        .text_color(theme.foreground)
                                        .child("No application audio sessions"),
                                )
                                .child(
                                    div()
                                        .mt(px(5.0))
                                        .text_size(px(11.0))
                                        .line_height(px(15.0))
                                        .text_color(theme.muted)
                                        .child(
                                            "Start playback in an app and it will appear here automatically.",
                                        ),
                                ),
                        )
                    })
                    .children(self.sessions.iter().map(|session| self.render_row(session, cx))),
            )
    }
}

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Close, Some("VolumeMixer")),
        KeyBinding::new("up", Previous, Some("VolumeMixer")),
        KeyBinding::new("down", Next, Some("VolumeMixer")),
        KeyBinding::new("left", Quieter, Some("VolumeMixer")),
        KeyBinding::new("right", Louder, Some("VolumeMixer")),
        KeyBinding::new("shift-left", QuieterByTen, Some("VolumeMixer")),
        KeyBinding::new("shift-right", LouderByTen, Some("VolumeMixer")),
        KeyBinding::new("enter", Mute, Some("VolumeMixer")),
        KeyBinding::new("space", Mute, Some("VolumeMixer")),
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, rc::Rc};

    use commandeer_core::perf::{self, Mark};
    use gpui::{Entity, Render, Subscription, TestAppContext, VisualTestContext};

    struct MixerHost {
        mixer: Entity<Mixer>,
        _observer: Subscription,
    }

    impl Render for MixerHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            perf::mark(Mark::RenderStart, 0, 0);
            div().size_full().child(self.mixer.clone())
        }
    }

    fn session(id: &str, name: &str, volume: f32, muted: bool, active: bool) -> AudioSession {
        AudioSession {
            id: id.to_owned(),
            name: name.to_owned(),
            volume,
            muted,
            active,
            pid: 0,
            exe_path: None,
        }
    }

    fn add_host(
        cx: &mut TestAppContext,
        sessions: Vec<AudioSession>,
    ) -> (Entity<Mixer>, Entity<MixerHost>, &mut VisualTestContext) {
        let mixer = cx.update(|cx| {
            cx.new(|cx| {
                let mut mixer = Mixer::new(cx);
                mixer.set_test_sessions(sessions);
                mixer
            })
        });
        let mixer_for_view = mixer.clone();
        let (host, cx) = cx.add_window_view(move |window, cx| {
            let observer = cx.observe_in(&mixer_for_view, window, |_: &mut MixerHost, _, _, cx| {
                perf::mark(Mark::Layout, 0, 0);
                cx.notify();
            });
            mixer_for_view.update(cx, |mixer, cx| mixer.show(window, cx));
            MixerHost {
                mixer: mixer_for_view,
                _observer: observer,
            }
        });
        (mixer, host, cx)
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
    fn unchanged_poll_does_not_notify_or_layout_and_changed_volume_notifies_once(
        cx: &mut TestAppContext,
    ) {
        let sessions = vec![
            session("a", "Alpha", 0.5, false, true),
            session("b", "Bravo", 0.25, false, false),
        ];
        let (mixer, _host, cx) = add_host(cx, sessions.clone());
        draw(cx);
        let notifies = observe_count(cx, &mixer);
        let layout_before = perf::count(Mark::Layout);
        let render_before = perf::count(Mark::RenderStart);

        mixer.update(cx, |mixer, cx| {
            mixer.handle_event(
                WorkerEvent::Snapshot {
                    initial: false,
                    result: Ok(sessions.clone()),
                },
                cx,
            );
        });
        cx.run_until_parked();
        assert_eq!(notifies.get(), 0);
        assert_eq!(perf::count(Mark::Layout), layout_before);
        assert_eq!(perf::count(Mark::RenderStart), render_before);

        let mut changed = sessions.clone();
        changed[0].volume = 0.8;
        mixer.update(cx, |mixer, cx| {
            mixer.handle_event(
                WorkerEvent::Snapshot {
                    initial: false,
                    result: Ok(changed),
                },
                cx,
            );
        });
        cx.run_until_parked();
        assert_eq!(notifies.get(), 1);
        assert_eq!(perf::count(Mark::Layout), layout_before + 1);
        assert_eq!(perf::count(Mark::RenderStart), render_before + 1);
    }

    #[gpui::test]
    fn selection_stays_by_identity_and_pending_drag_survives_poll(cx: &mut TestAppContext) {
        let sessions = vec![
            session("a", "Alpha", 0.5, false, true),
            session("b", "Bravo", 0.4, false, false),
            session("c", "Charlie", 0.3, false, false),
        ];
        let (mixer, _host, cx) = add_host(cx, sessions);
        draw(cx);
        mixer.update(cx, |mixer, cx| mixer.move_selection(1, cx));
        cx.run_until_parked();
        assert_eq!(
            cx.read(|app| mixer.read(app).test_selected_id()),
            Some("b".to_owned())
        );

        // A poll that reorders sessions and adds a new one keeps Bravo selected.
        let reordered = vec![
            session("d", "Delta", 0.1, false, false),
            session("b", "Bravo", 0.4, false, false),
            session("a", "Alpha", 0.5, false, true),
        ];
        mixer.update(cx, |mixer, cx| {
            mixer.handle_event(
                WorkerEvent::Snapshot {
                    initial: false,
                    result: Ok(reordered),
                },
                cx,
            );
        });
        cx.run_until_parked();
        assert_eq!(
            cx.read(|app| mixer.read(app).test_selected_id()),
            Some("b".to_owned())
        );
        assert_eq!(
            cx.read(|app| mixer.read(app).selected_index()),
            1,
            "Bravo is now the second row but remains selected"
        );

        // An in-flight optimistic slider value is not overwritten by an older poll.
        mixer.update(cx, |mixer, _| {
            if let Some(session) = mixer.sessions.iter_mut().find(|session| session.id == "b") {
                session.volume = 0.9;
            }
            mixer.pending.insert("b".into(), 1);
        });
        let stale = vec![
            session("d", "Delta", 0.1, false, false),
            session("b", "Bravo", 0.2, false, false),
            session("a", "Alpha", 0.5, false, true),
        ];
        mixer.update(cx, |mixer, cx| {
            mixer.handle_event(
                WorkerEvent::Snapshot {
                    initial: false,
                    result: Ok(stale),
                },
                cx,
            );
        });
        cx.run_until_parked();
        assert_eq!(
            cx.read(|app| mixer.read(app).test_session_state("b")),
            Some((0.9, false))
        );
        assert_eq!(
            cx.read(|app| mixer.read(app).test_selected_id()),
            Some("b".to_owned())
        );
    }

    #[test]
    fn clamps_session_volume_to_the_core_audio_range() {
        assert_eq!(clamp_mixer_volume(-0.2), 0.0);
        assert_eq!(clamp_mixer_volume(0.42), 0.42);
        assert_eq!(clamp_mixer_volume(1.2), 1.0);
    }

    #[test]
    fn moves_selection_without_escaping_the_visible_session_list() {
        assert_eq!(next_mixer_index(1, 3, 1), 2);
        assert_eq!(next_mixer_index(2, 3, 1), 2);
        assert_eq!(next_mixer_index(0, 3, -1), 0);
        assert_eq!(next_mixer_index(1, 3, -1), 0);
        assert_eq!(next_mixer_index(0, 0, 1), 0);
    }

    #[test]
    fn default_theme_matches_tokyo_night_variables() {
        let theme = MixerTheme::default();
        assert_eq!(
            theme.bg_tab,
            Rgba {
                r: 36.0 / 255.0,
                g: 40.0 / 255.0,
                b: 59.0 / 255.0,
                a: 0.9,
            }
        );
        assert_eq!(
            theme.bg_select,
            Rgba {
                a: 0.14,
                ..rgb(0x7aa2f7)
            }
        );
        assert_eq!(theme.accent, rgb(0x7aa2f7));
    }

    #[test]
    fn content_height_matches_reference_headers_rows_and_caps() {
        assert_eq!(content_height(0, true, false), 71.0);
        assert_eq!(content_height(0, false, false), 168.0);
        assert_eq!(content_height(1, false, false), 57.0 + 14.0 + 52.0);
        assert_eq!(content_height(6, false, false), 57.0 + 14.0 + 6.0 * 52.0);
        assert_eq!(content_height(7, false, false), 57.0 + 350.0);
        // Mixer errors render in the palette error panel, not inside the
        // mixer body, so they never add rows or height here.
        assert_eq!(content_height(7, false, true), 57.0 + 350.0);
        assert_eq!(content_height(0, false, true), 57.0 + 14.0 + 97.0);
    }
}
