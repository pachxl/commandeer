//! Session mixer backed by one Windows Core Audio worker while the step is open.

use std::{sync::mpsc, time::Duration};

use commandeer_windows::audio::{self, AudioSession};
use gpui::{
    App, Context, EventEmitter, FocusHandle, KeyBinding, Role, Task, Window, actions, div,
    prelude::*, px, relative, rgb, rgba,
};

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

enum Request {
    Volume { id: String, delta: f32 },
    Mute { id: String },
}

type Snapshot = Result<Vec<AudioSession>, String>;

pub struct Mixer {
    focus: FocusHandle,
    sessions: Vec<AudioSession>,
    selected: usize,
    state: Option<(mpsc::Sender<Request>, Task<()>)>,
    error: Option<String>,
    loading: bool,
}

impl EventEmitter<Closed> for Mixer {}

impl Mixer {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            sessions: Vec::new(),
            selected: 0,
            state: None,
            error: None,
            loading: true,
        }
    }

    pub fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.is_some() {
            return;
        }
        window.focus(&self.focus, cx);
        self.loading = true;
        let (request_tx, request_rx) = mpsc::channel();
        let (state_tx, state_rx) = async_channel::bounded(2);
        std::thread::spawn(move || run_worker(request_rx, state_tx));
        let listener = cx.spawn(async move |this, cx| {
            while let Ok(snapshot) = state_rx.recv().await {
                if this
                    .update(cx, |this, cx| this.update_sessions(snapshot, cx))
                    .is_err()
                {
                    return;
                }
            }
        });
        self.state = Some((request_tx, listener));
    }

    pub fn hide(&mut self) {
        self.state = None;
        self.sessions.clear();
        self.selected = 0;
        self.loading = true;
        self.error = None;
    }

    fn update_sessions(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        self.loading = false;
        match snapshot {
            Ok(sessions) => {
                let previous = self
                    .sessions
                    .get(self.selected)
                    .map(|session| session.id.as_str());
                self.selected = previous
                    .and_then(|id| sessions.iter().position(|session| session.id == id))
                    .unwrap_or_else(|| self.selected.min(sessions.len().saturating_sub(1)));
                self.sessions = sessions;
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
        cx.notify();
    }

    fn adjust(&mut self, delta: f32) {
        if let (Some(session), Some((tx, _))) = (self.sessions.get(self.selected), &self.state) {
            let _ = tx.send(Request::Volume {
                id: session.id.clone(),
                delta,
            });
        }
    }

    fn mute(&mut self) {
        if let (Some(session), Some((tx, _))) = (self.sessions.get(self.selected), &self.state) {
            let _ = tx.send(Request::Mute {
                id: session.id.clone(),
            });
        }
    }
}

fn run_worker(requests: mpsc::Receiver<Request>, snapshots: async_channel::Sender<Snapshot>) {
    let mut current = audio::list_audio_sessions();
    loop {
        if snapshots.send_blocking(current.clone()).is_err() {
            return;
        }
        let request = match requests.recv_timeout(Duration::from_secs(2)) {
            Ok(request) => request,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                current = audio::list_audio_sessions();
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        };
        let result = match request {
            Request::Volume { id, delta } => current
                .as_ref()
                .ok()
                .and_then(|sessions| sessions.iter().find(|session| session.id == id))
                .map_or(Ok(()), |session| {
                    audio::set_audio_session_volume(&id, (session.volume + delta).clamp(0.0, 1.0))
                }),
            Request::Mute { id } => audio::toggle_audio_session_mute(&id).map(|_| ()),
        };
        current = result.and_then(|()| audio::list_audio_sessions());
    }
}

impl Render for Mixer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self.error.as_deref().or(if self.loading {
            Some("Loading audio sessions…")
        } else if self.sessions.is_empty() {
            Some("No audio sessions")
        } else {
            None
        });
        div()
            .id("volume-mixer")
            .role(Role::Application)
            .aria_label("Volume Mixer")
            .key_context("VolumeMixer")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .rounded(px(8.))
            .border_1()
            .border_color(rgba(0x565f8973))
            .bg(rgba(0x1a1b26d9))
            .text_color(rgb(0xc0caf5))
            .font_family("Segoe UI")
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(Closed)))
            .on_action(cx.listener(|this, _: &Previous, _, cx| {
                this.selected = this.selected.saturating_sub(1);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &Next, _, cx| {
                this.selected = (this.selected + 1).min(this.sessions.len().saturating_sub(1));
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &Quieter, _, _| this.adjust(-0.01)))
            .on_action(cx.listener(|this, _: &Louder, _, _| this.adjust(0.01)))
            .on_action(cx.listener(|this, _: &QuieterByTen, _, _| this.adjust(-0.10)))
            .on_action(cx.listener(|this, _: &LouderByTen, _, _| this.adjust(0.10)))
            .on_action(cx.listener(|this, _: &Mute, _, _| this.mute()))
            .child(
                div()
                    .px(px(14.))
                    .py(px(8.))
                    .text_size(px(15.))
                    .child("Volume Mixer"),
            )
            .child(
                div()
                    .id("sessions")
                    .flex_1()
                    .overflow_y_scroll()
                    .px(px(6.))
                    .children(status.map(|status| div().px(px(10.)).child(status.to_owned())))
                    .children(self.sessions.iter().enumerate().map(|(row, session)| {
                        let id = session.id.clone();
                        let selected = row == self.selected;
                        div()
                            .id(gpui::SharedString::from(id.clone()))
                            .role(Role::ListBoxOption)
                            .aria_label(gpui::SharedString::from(session.name.clone()))
                            .aria_selected(selected)
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .px(px(10.))
                            .h(px(30.))
                            .text_size(px(13.))
                            .rounded(px(5.))
                            .when(selected, |row| row.bg(rgba(0x7aa2f740)))
                            .child(div().w(px(172.)).truncate().child(session.name.clone()))
                            .child(
                                div()
                                    .flex_1()
                                    .h(px(4.))
                                    .rounded(px(2.))
                                    .bg(rgba(0xffffff20))
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(session.volume))
                                            .bg(rgb(0x7aa2f7)),
                                    ),
                            )
                            .child(div().w(px(60.)).text_right().child(if session.muted {
                                "Muted".into()
                            } else {
                                format!("{:.0}%", session.volume * 100.)
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(index) =
                                    this.sessions.iter().position(|session| session.id == id)
                                {
                                    this.selected = index;
                                    cx.notify();
                                }
                            }))
                    })),
            )
            .child(
                div()
                    .px(px(10.))
                    .py(px(4.))
                    .text_size(px(11.))
                    .child("← → Adjust    Shift ±10%    Enter Mute    Esc Back"),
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
