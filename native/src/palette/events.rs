//! Engine event, input, and activation-intent routing into the palette.

use std::rc::Rc;

use commandeer_core::{
    palette::PaletteAction,
    perf::{self, Mark},
};
use commandeer_engine::{EngineEvent, ViewModel};
use commandeer_providers::FeatureFlags;
use commandeer_runtime::tray::{TrayEvent, TrayIntent, map_tray_event};
use gpui::{Context, Window};

use crate::{
    palette::{Palette, PaletteIntent, panel_visibility},
    views::ToastKind,
};

impl Palette {
    /// Input entity notifications also fire for caret moves and selection
    /// changes; only a changed query should reach the engine.
    pub(crate) fn on_input_observed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (query, composing) = {
            let input = self.input.read(cx);
            (input.query().to_owned(), input.composing())
        };
        if !self.visible {
            self.last_input_query = query;
            return;
        }
        if composing {
            self.last_input_query = query;
            self.request_paint(window, cx);
            return;
        }
        if query == self.state.query {
            let observed = self.last_input_query == query;
            self.last_input_query = query;
            if observed {
                self.request_paint(window, cx);
            }
            return;
        }
        self.on_query_changed(query, false, window, cx);
    }

    pub(crate) fn on_query_changed(
        &mut self,
        query: String,
        composing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.visible {
            self.last_input_query = query;
            return;
        }
        if composing {
            self.last_input_query = query;
            self.request_paint(window, cx);
            return;
        }
        let changed = self.state.query != query;
        let observed = self.last_input_query == query;
        self.last_input_query = query.clone();
        if !changed {
            if observed {
                self.request_paint(window, cx);
            }
            return;
        }
        perf::mark(Mark::QueryInput, query.encode_utf16().count() as i64, 0);
        self.apply_user_action_local(PaletteAction::SetQuery { query }, window, cx);
        self.request_paint(window, cx);
    }

    pub(crate) fn on_engine_event(
        &mut self,
        event: EngineEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            EngineEvent::Action(action) => {
                // Command hotkeys and deep links show the palette before they
                // ask for a step, so a step that arrives now is from a session
                // the user has already closed.
                if !self.visible && matches!(action, PaletteAction::PushStep { .. }) {
                    return;
                }
                let vm = self.engine.apply_action(&mut self.state, action);
                if self.already_shows(&vm, cx) {
                    return;
                }
                self.vm = Rc::new(vm);
                self.sync_ui(window, cx);
            }
            EngineEvent::CatalogChanged { .. } | EngineEvent::UsageChanged => {
                let vm = self.engine.observe(&self.state);
                self.adopt_async_vm(vm, window, cx);
            }
            EngineEvent::InlineOutput { .. } => {
                let vm = self.engine.observe(&self.state);
                self.adopt_async_vm(vm, window, cx);
            }
            EngineEvent::SliderFailed {
                session,
                step_id,
                step_instance,
                error,
            } => {
                let vm = self.engine.apply_action(
                    &mut self.state,
                    PaletteAction::SliderChangeFailed {
                        session,
                        step_id,
                        step_instance,
                        error,
                    },
                );
                self.adopt_async_vm(vm, window, cx);
            }
            EngineEvent::FeaturesChanged(features) => {
                self.sync_panel_visibility(features, cx);
                let vm = self.engine.observe(&self.state);
                self.adopt_async_vm(vm, window, cx);
            }
            EngineEvent::UiRequest(request) => {
                self.handle_ui_request(request, window, cx);
            }
        }
    }

    /// Async engine events update the target VM but not the painted/shown VM:
    /// Enter must keep targeting the rows the user actually saw until the next
    /// render adopts the new VM.
    pub(crate) fn adopt_async_vm(
        &mut self,
        vm: ViewModel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.already_shows(&vm, cx) {
            return;
        }
        self.vm = Rc::new(vm);
        self.sync_ui(window, cx);
    }

    /// User input updates both the target and shown VM synchronously so the
    /// next keystroke sees the same selection/query the input produced.
    pub(crate) fn apply_user_action(
        &mut self,
        action: PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_user_action_local(action, window, cx);
        self.request_paint(window, cx);
    }

    fn apply_user_action_local(
        &mut self,
        action: PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let vm = self.engine.apply_action(&mut self.state, action);
        if self.already_shows(&vm, cx) {
            self.shown_vm = Rc::clone(&self.vm);
            return;
        }
        let rc = Rc::new(vm);
        self.vm = Rc::clone(&rc);
        self.shown_vm = rc;
        self.sync_ui(window, cx);
    }

    pub(crate) fn dispatch_effect(
        &mut self,
        effect: commandeer_core::palette::Effect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let vm = self.engine.dispatch(vec![effect], &self.state);
        if self.already_shows(&vm, cx) {
            return;
        }
        self.vm = Rc::new(vm);
        self.sync_ui(window, cx);
        self.request_paint(window, cx);
    }

    pub(crate) fn sync_panel_visibility(&mut self, features: FeatureFlags, cx: &mut Context<Self>) {
        let visibility = panel_visibility(features);
        if visibility == self.last_panel_visibility {
            return;
        }
        self.last_panel_visibility = visibility;
        self.usage_panels
            .update(cx, |panels, cx| panels.set_visible(visibility, cx));
    }

    pub(crate) fn on_intent(
        &mut self,
        intent: PaletteIntent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match intent {
            PaletteIntent::Toggle => {
                if self.visible {
                    self.hide_palette(window, cx, true);
                } else {
                    self.open_palette(window, cx);
                }
            }
            PaletteIntent::Open => {
                if !self.visible {
                    self.open_palette(window, cx);
                }
            }
            PaletteIntent::NavigateCommand(command_id) => {
                if !self.visible {
                    self.open_palette(window, cx);
                }
                if self.visible {
                    self.reset_feedback(cx);
                    self.engine.deep_link(&command_id);
                    cx.notify();
                }
            }
            PaletteIntent::Screenshot(delay_ms) => {
                self.start_screenshot(delay_ms, None, window, cx);
            }
            PaletteIntent::CommandHotkey(command_id) => {
                if !self.visible {
                    self.open_palette(window, cx);
                }
                if self.visible {
                    self.engine.command_hotkey(&command_id);
                }
            }
            PaletteIntent::Shown(previous) => {
                if !self.visible {
                    let previous = self.runtime.take_pending_show().flatten().or(previous);
                    self.begin_show(previous, window, cx);
                    // Focus can move away again before this intent runs.
                    self.on_activation_changed(window, cx);
                } else {
                    let _ = self.runtime.take_pending_show();
                }
            }
            PaletteIntent::TraySetAutostart(enabled) => {
                self.on_tray_autostart(enabled, cx);
            }
            PaletteIntent::Quit => {
                self.shutdown_resources();
                cx.quit();
            }
        }
    }

    fn on_tray_autostart(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let Some(autostart) = self.autostart.as_ref().map(std::sync::Arc::clone) else {
            return;
        };
        let worker = cx
            .background_executor()
            .spawn(async move { autostart.set(enabled) });
        let task = cx.spawn(async move |this, cx| {
            let result = worker.await;
            let _ = this.update(cx, |palette, cx| {
                match result {
                    Ok(()) => {
                        palette
                            .autostart_enabled
                            .store(enabled, std::sync::atomic::Ordering::SeqCst);
                        if let Some(tray) = palette.tray.as_ref() {
                            tray.set_autostart_checked(enabled);
                        }
                    }
                    Err(error) => {
                        eprintln!("autostart toggle failed: {error}");
                        palette.push_toast_raw(
                            format!("Could not update Start at Login: {error}"),
                            ToastKind::Error,
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        });
        task.detach();
    }
}

pub(crate) fn tray_intent(
    item: commandeer_runtime::tray::TrayMenuItemId,
    enabled: bool,
) -> TrayIntent {
    map_tray_event(TrayEvent { item }, enabled)
}
