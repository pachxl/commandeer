//! Typed one-shot UI requests from the engine host. Every variant replies
//! exactly once, on the GPUI foreground thread, without blocking on I/O.

use std::time::Duration;

use commandeer_engine::{UiReply, UiRequest};
use commandeer_providers::ToastTone;
use gpui::{Context, Window};

use crate::{
    palette::{HudState, Palette, layout_calc},
    shell,
    theme::{self, PaletteTheme},
    views::{ToastKind, ToastMessage},
};

const TOAST_MS: u64 = 2000;
const HUD_MS: u64 = 1000;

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
        self.toasts.push(ToastMessage { id, message, kind });
        let timer = cx
            .background_executor()
            .timer(Duration::from_millis(TOAST_MS));
        let task = cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |palette, cx| {
                palette.toasts.retain(|toast| toast.id != id);
                cx.notify();
            });
        });
        task.detach();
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
        let palette_visible = self.visible;
        let overlay_id = self.runtime.overlay_id();
        let overlay_visible = overlay_id != 0 && shell::is_visible(overlay_id);
        if palette_visible {
            self.hide_palette(window, cx, true);
        }
        if palette_visible || overlay_visible {
            delay = delay.max(220);
        }
        let overlay = self.overlay_handle;
        let timer = cx.background_executor().timer(Duration::from_millis(delay));
        let task = cx.spawn_in(window, async move |_this, cx| {
            timer.await;
            let started = match overlay {
                Some(overlay) => cx
                    .update(|_, cx| {
                        overlay.update(cx, |overlay, window, cx| overlay.start(window, cx))
                    })
                    .ok()
                    .and_then(|result| result.ok())
                    .is_some(),
                None => false,
            };
            if let Some(reply) = reply {
                if started {
                    reply.send(());
                } else {
                    reply.fail("Screenshot overlay is unavailable");
                }
            }
        });
        task.detach();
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
                    cx.notify();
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
                self.hud_generation = self.hud_generation.wrapping_add(1);
                let generation = self.hud_generation;
                self.hud = Some(HudState { message, icon });
                let timer = cx
                    .background_executor()
                    .timer(Duration::from_millis(HUD_MS));
                let task = cx.spawn(async move |this, cx| {
                    timer.await;
                    let _ = this.update_in(cx, |palette, window, cx| {
                        if palette.hud_generation != generation {
                            return;
                        }
                        palette.hud = None;
                        palette.hide_palette(window, cx, false);
                    });
                });
                task.detach();
                reply.send(());
                cx.notify();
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
                match commandeer_windows::system::system_action(action.to_windows_action()) {
                    Ok(()) => {
                        reply.send(());
                    }
                    Err(error) => {
                        reply.fail(error);
                    }
                }
            }
        }
    }
}
