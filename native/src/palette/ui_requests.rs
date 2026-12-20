//! Typed one-shot UI requests from the engine host. Every variant replies
//! exactly once, on the GPUI foreground thread, without blocking on I/O.

use std::time::Duration;

use commandeer_engine::{UiReply, UiRequest};
use commandeer_providers::ToastTone;
use gpui::{Context, Task, Window};

use crate::{
    palette::{HudState, Palette, layout_calc},
    shell,
    theme::{self, PaletteTheme},
    views::{ToastKind, ToastMessage},
};

const TOAST_MS: u64 = 2000;
const HUD_MS: u64 = 1000;

fn schedule_toast_expiry<E: 'static>(
    cx: &mut Context<E>,
    is_visible: impl Fn(&E) -> bool + 'static,
    expire: impl Fn(&mut E) -> bool + 'static,
) -> Task<()> {
    let timer = cx
        .background_executor()
        .timer(Duration::from_millis(TOAST_MS));
    cx.spawn(async move |this, cx| {
        timer.await;
        let _ = this.update(cx, |this, cx| {
            if !is_visible(this) {
                return;
            }
            if expire(this) {
                cx.notify();
            }
        });
    })
}

impl Palette {
    pub(crate) fn apply_theme_colors(&mut self, theme: PaletteTheme, cx: &mut Context<Self>) {
        self.theme = theme;
        self.mixer
            .update(cx, |mixer, cx| mixer.set_theme(theme, cx));
        self.usage_panels
            .update(cx, |panels, cx| panels.set_theme(theme, cx));
        if let Some(form) = self.form.clone() {
            form.update(cx, |form, cx| form.set_theme(theme, cx));
        }
        self.apply_input_visuals(cx);
        commandeer_windows::alt_tab::set_alt_tab_theme(theme::alt_tab_theme(&theme));
        cx.notify();
    }

    pub(crate) fn push_toast_raw(
        &mut self,
        message: String,
        kind: ToastKind,
        cx: &mut Context<Self>,
    ) {
        self.next_toast_id = self.next_toast_id.wrapping_add(1);
        let id = self.next_toast_id;
        self.toasts.push(ToastMessage {
            id,
            message,
            kind,
            timer: None,
        });
        if !self.visible {
            return;
        }
        let task = schedule_toast_expiry(
            cx,
            |palette| palette.visible,
            move |palette| {
                let Some(index) = palette.toasts.iter().position(|toast| toast.id == id) else {
                    return false;
                };
                let mut toast = palette.toasts.remove(index);
                if let Some(timer) = toast.timer.take() {
                    timer.detach();
                }
                true
            },
        );
        if let Some(toast) = self.toasts.iter_mut().rev().find(|toast| toast.id == id) {
            toast.timer = Some(task);
        } else {
            task.detach();
        }
        cx.notify();
    }

    pub(crate) fn start_screenshot(
        &mut self,
        delay_ms: Option<u64>,
        reply: Option<UiReply<()>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut delay = delay_ms.unwrap_or(0);
        if self.visible {
            self.hide_palette(window, cx, true);
            // Give the compositor time to unmap the palette before the capture.
            delay = delay.max(220);
        }
        let started = self.overlay_handle.is_some_and(|overlay| {
            overlay
                .update(cx, |overlay, window, cx| {
                    overlay.start_after(delay, window, cx);
                })
                .inspect_err(|error| eprintln!("Screenshot overlay: {error:#}"))
                .is_ok()
        });
        if let Some(reply) = reply {
            if started {
                reply.send(());
            } else {
                reply.fail("Screenshot overlay is unavailable");
            }
        }
    }

    pub(crate) fn handle_ui_request(
        &mut self,
        request: UiRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match request {
            UiRequest::SetGlobalHotkey {
                hotkey,
                game_hotkey,
                game_mode,
                reply,
            } => {
                let result = match self.hotkeys.as_mut() {
                    Some(hotkeys) => hotkeys.set_global(&hotkey, Some(&game_hotkey), game_mode),
                    None => Err("Global hotkeys are unavailable".to_string()),
                };
                match result {
                    Ok(()) => {
                        reply.send(());
                    }
                    Err(error) => {
                        reply.fail(error);
                    }
                }
            }
            UiRequest::SetScreenshotHotkey { hotkey, reply } => {
                let result = match self.hotkeys.as_mut() {
                    Some(hotkeys) => hotkeys.set_screenshot(&hotkey),
                    None => Err("Global hotkeys are unavailable".to_string()),
                };
                match result {
                    Ok(()) => {
                        reply.send(());
                    }
                    Err(error) => {
                        reply.fail(error);
                    }
                }
            }
            UiRequest::SetCommandHotkey {
                command_id,
                hotkey,
                reply,
            } => {
                let result = match self.hotkeys.as_mut() {
                    Some(hotkeys) => hotkeys.set_command(&command_id, hotkey.as_deref()),
                    None => Err("Global hotkeys are unavailable".to_string()),
                };
                match result {
                    Ok(()) => {
                        reply.send(());
                    }
                    Err(error) => {
                        reply.fail(error);
                    }
                }
            }
            UiRequest::SetGameMode { enabled, reply } => {
                let result = match self.hotkeys.as_mut() {
                    Some(hotkeys) => hotkeys.set_game_mode(enabled),
                    None => Err("Global hotkeys are unavailable".to_string()),
                };
                self.engine.refresh_features_async();
                match result {
                    Ok(()) => {
                        reply.send(());
                    }
                    Err(error) => {
                        reply.fail(error);
                    }
                }
                cx.notify();
            }
            UiRequest::SetUserThemes { themes, reply } => {
                self.theme_choices = theme::choices(themes);
                reply.send(());
            }
            UiRequest::PreviewTheme { name, reply } => {
                let colors = theme::resolve(Some(&name), &self.theme_choices);
                self.apply_theme_colors(colors, cx);
                reply.send(());
            }
            UiRequest::ApplyTheme { name, reply } => {
                let colors = theme::resolve(Some(&name), &self.theme_choices);
                self.apply_theme_colors(colors, cx);
                reply.send(());
            }
            UiRequest::ApplyThemeByName { name, reply } => {
                let colors = theme::resolve(name.as_deref(), &self.theme_choices);
                self.apply_theme_colors(colors, cx);
                reply.send(());
            }
            UiRequest::ApplyStyle { style, reply } => {
                if let Some(style) = style.as_deref()
                    && !style.eq_ignore_ascii_case("default")
                {
                    eprintln!("UI style '{style}' is not implemented; using Default");
                }
                reply.send(());
            }
            UiRequest::SetWindowTransparency {
                transparency,
                reply,
            } => {
                self.transparency = Some(transparency);
                let result = if self.os_shell && self.window_id != 0 {
                    shell::set_transparency(self.window_id, transparency)
                        .map_err(|error| error.to_string())
                } else {
                    Ok(())
                };
                match result {
                    Ok(()) => {
                        reply.send(());
                    }
                    Err(error) => {
                        reply.fail(error);
                    }
                }
                cx.notify();
            }
            UiRequest::SetPaletteScale { scale, reply } => {
                let clamped = shell::clamp_palette_scale(scale);
                self.scale = clamped;
                self.runtime.set_scale(clamped);
                layout_calc::set_scale(clamped);
                self.sync_window_height(window, cx);
                reply.send(());
                cx.notify();
            }
            UiRequest::HidePalette { reply } => {
                let restore = std::mem::take(&mut self.restore_on_hide);
                if self.visible {
                    self.hide_palette(window, cx, restore);
                } else {
                    self.reset_feedback(cx);
                }
                reply.send(());
            }
            UiRequest::Toast {
                message,
                tone,
                reply,
            } => {
                let kind = match tone {
                    ToastTone::Success => ToastKind::Success,
                    ToastTone::Error => ToastKind::Error,
                    ToastTone::Info => ToastKind::Info,
                };
                self.push_toast_raw(message, kind, cx);
                reply.send(());
            }
            UiRequest::ShowHud {
                message,
                icon,
                reply,
            } => {
                let changed = self
                    .hud
                    .as_ref()
                    .is_none_or(|hud| hud.message != message || hud.icon != icon);
                self.hud_generation = self.hud_generation.wrapping_add(1);
                let generation = self.hud_generation;
                self.hud = Some(HudState { message, icon });
                if self.visible {
                    let timer = cx
                        .background_executor()
                        .timer(Duration::from_millis(HUD_MS));
                    let task = cx.spawn(async move |this, cx| {
                        timer.await;
                        let _ = this.update_in(cx, |palette, window, cx| {
                            if !palette.visible
                                || palette.hud_generation != generation
                                || palette.hud.is_none()
                            {
                                return;
                            }
                            palette.hud = None;
                            palette.hide_palette(window, cx, false);
                        });
                    });
                    task.detach();
                    if changed {
                        cx.notify();
                    }
                }
                reply.send(());
            }
            UiRequest::StartScreenshot { delay_ms, reply } => {
                self.start_screenshot(delay_ms, Some(reply), window, cx);
            }
            UiRequest::ReloadCurrentStep { reply } => {
                reply.send(());
            }
            UiRequest::RefreshCommands { reply } => {
                reply.send(());
            }
            UiRequest::PasteToPrevious { text, reply } => {
                let previous = self.previous;
                if self.visible {
                    self.hide_palette(window, cx, true);
                }
                let Some(previous) = previous else {
                    reply.fail("no previous window to paste into");
                    return;
                };
                let worker = cx
                    .background_executor()
                    .spawn(async move { previous.paste(text) });
                let task = cx.spawn(async move |_this, _cx| {
                    let result = worker.await;
                    match result {
                        Ok(()) => {
                            reply.send(true);
                        }
                        Err(error) => {
                            reply.fail(error.to_string());
                        }
                    }
                });
                task.detach();
            }
            UiRequest::SystemAction { action, reply } => {
                // Sleep and hibernate return only after the PC wakes up.
                cx.background_executor()
                    .spawn(async move {
                        match commandeer_windows::system::system_action(action.to_windows_action())
                        {
                            Ok(()) => {
                                reply.send(());
                            }
                            Err(error) => {
                                reply.fail(error);
                            }
                        }
                    })
                    .detach();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc, time::Duration};

    use gpui::{App, AppContext, Context, Entity, TestAppContext};

    use super::*;

    struct ToastHost {
        visible: bool,
        toasts: Vec<ToastMessage>,
    }

    impl ToastHost {
        fn push(&mut self, id: u64, cx: &mut Context<Self>) {
            self.toasts.push(ToastMessage {
                id,
                message: "Saved".into(),
                kind: ToastKind::Success,
                timer: None,
            });
            if !self.visible {
                return;
            }
            let task = schedule_toast_expiry(
                cx,
                |host| host.visible,
                move |host| {
                    let Some(index) = host.toasts.iter().position(|toast| toast.id == id) else {
                        return false;
                    };
                    let mut toast = host.toasts.remove(index);
                    if let Some(timer) = toast.timer.take() {
                        timer.detach();
                    }
                    true
                },
            );
            if let Some(toast) = self.toasts.iter_mut().find(|toast| toast.id == id) {
                toast.timer = Some(task);
            }
            cx.notify();
        }
    }

    fn notifications(cx: &mut TestAppContext, entity: &Entity<ToastHost>) -> Rc<Cell<u32>> {
        let count = Rc::new(Cell::new(0));
        let counter = count.clone();
        cx.update(|cx: &mut App| {
            cx.observe(entity, move |_, _| counter.set(counter.get() + 1))
                .detach();
        });
        count
    }

    #[gpui::test]
    fn toast_expiry_notifies_once_and_hidden_toasts_expire_silently(cx: &mut TestAppContext) {
        let host = cx.update(|cx| {
            cx.new(|_| ToastHost {
                visible: true,
                toasts: Vec::new(),
            })
        });
        let notifies = notifications(cx, &host);
        host.update(cx, |host, cx| host.push(1, cx));
        assert_eq!(notifies.get(), 1);
        notifies.set(0);

        cx.executor().advance_clock(Duration::from_millis(1999));
        cx.run_until_parked();
        assert_eq!(cx.read(|app| host.read(app).toasts.len()), 1);
        assert_eq!(notifies.get(), 0);

        cx.executor().advance_clock(Duration::from_millis(1));
        cx.run_until_parked();
        assert_eq!(cx.read(|app| host.read(app).toasts.len()), 0);
        assert_eq!(notifies.get(), 1);

        host.update(cx, |host, cx| host.push(2, cx));
        notifies.set(0);
        host.update(cx, |host, _| {
            host.visible = false;
            host.toasts.clear();
        });
        cx.run_until_parked();
        notifies.set(0);
        cx.executor().advance_clock(Duration::from_secs(600));
        cx.run_until_parked();
        assert_eq!(notifies.get(), 0, "hidden/cancelled toast must do nothing");
        assert_eq!(cx.read(|app| host.read(app).toasts.len()), 0);
    }

    #[gpui::test]
    fn hidden_toast_push_schedules_no_timer(cx: &mut TestAppContext) {
        let host = cx.update(|cx| {
            cx.new(|_| ToastHost {
                visible: false,
                toasts: Vec::new(),
            })
        });
        let notifies = notifications(cx, &host);
        host.update(cx, |host, cx| host.push(3, cx));
        assert_eq!(notifies.get(), 0);
        cx.executor().advance_clock(Duration::from_secs(600));
        cx.run_until_parked();
        assert_eq!(notifies.get(), 0);
        assert_eq!(cx.read(|app| host.read(app).toasts.len()), 1);
    }
}
