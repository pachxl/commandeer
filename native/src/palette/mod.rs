//! Native GPUI palette wired to the GPUI-free orchestration engine.
//!
//! The palette owns one [`PaletteState`], one [`Engine`], the text input,
//! scroll handles, forms, mixer and usage panels. It performs no ranking,
//! provider, formatting or action logic itself: input edits become
//! [`PaletteAction::SetQuery`], keys go through [`Engine::handle_key`], engine
//! events update state/UI, and the returned [`ViewModel`] drives every view.

mod detail;
mod events;
mod icons;
mod keys;
mod layout_calc;
mod lifecycle;
pub(crate) mod open;
mod render;
pub(crate) mod resize;
mod startup;
mod state;
mod sync;
mod ui_requests;

#[cfg(test)]
mod tests;

use std::{
    rc::Rc,
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::Duration,
};

use async_channel::Receiver;
use commandeer_core::palette::{Command, PaletteState, StepKind};
use commandeer_engine::{Engine, EngineEvent, ViewModel};
use commandeer_providers::ProviderCommand;
use commandeer_runtime::{
    focus::{AutoHidePolicy, ClickAwayBoundary},
    identity::ProfileIdentity,
};
use gpui::{
    AnyWindowHandle, App, Context, Entity, FocusHandle, ScrollHandle, Subscription, Task,
    UniformListScrollHandle, Window, WindowHandle, px,
};

use commandeer_services::AppPaths;

use crate::{
    autostart::Autostart,
    capture::Overlay,
    hotkeys::Hotkeys,
    input::TextInput,
    mixer::{self, Mixer},
    residents::Residents,
    shell::{self, Foreground},
    theme::{PaletteTheme, ThemeChoices},
    tray::Tray,
    usage_panels::{PanelVisibility, UsagePanels},
    views::{DetailContent, FormView, ToastMessage},
};

pub(crate) use state::{ActiveStep, HudState, PaletteInit, PaletteIntent, RuntimeShared};

pub(crate) const ROOT_PLACEHOLDER: &str = "Search commands...";

/// Provider commands an open action panel was rendered from. The panel can
/// outlive a provider refresh that changed the list underneath it; executing
/// its entries must still resolve the command the user opened actions for.
#[derive(Clone)]
pub(crate) struct ActionPanelSnapshot {
    provider_commands: Arc<Vec<Arc<Command>>>,
    provider_results: Arc<Vec<Arc<ProviderCommand>>>,
}

pub struct Palette {
    engine: Engine,
    state: PaletteState,
    vm: Rc<ViewModel>,
    /// The view model the user saw (or synchronously produced by user input).
    shown_vm: Rc<ViewModel>,
    rendered_vm: Rc<ViewModel>,
    action_panel_snapshot: Option<ActionPanelSnapshot>,
    input: Entity<TextInput>,
    mixer: Entity<Mixer>,
    usage_panels: Entity<UsagePanels>,
    form: Option<Entity<FormView>>,
    form_subs: Vec<Subscription>,
    form_observer: Option<(Entity<FormView>, Subscription)>,
    active_step: Option<ActiveStep>,
    root_focus: FocusHandle,
    window_handle: AnyWindowHandle,
    window_id: isize,
    overlay_handle: Option<WindowHandle<Overlay>>,
    runtime: Arc<RuntimeShared>,
    theme_choices: ThemeChoices,
    theme: PaletteTheme,
    scale: f64,
    transparency: Option<f64>,
    auto_hide: AutoHidePolicy,
    click_away: ClickAwayBoundary,
    visible: bool,
    restore_on_hide: bool,
    previous: Option<Foreground>,
    geometry: Rc<layout_calc::LayoutSnapshot>,
    resize: resize::ResizeController,
    resizer: Box<dyn resize::NativeResize>,
    resize_task: Option<Task<()>>,
    resize_task_token: Option<resize::ResizeToken>,
    native_open: Arc<dyn open::NativeOpen>,
    opening: Option<u64>,
    next_open_token: u64,
    last_input_query: String,
    refresh_catalog_on_focus: bool,
    paint_request_queued: bool,
    #[cfg(test)]
    catalog_refresh_calls: usize,
    startup_notice: Option<String>,
    toasts: Vec<ToastMessage>,
    next_toast_id: u64,
    hud: Option<HudState>,
    hud_generation: u64,
    icons: icons::IconLoader,
    icon_task: Option<Task<()>>,
    icon_worker: Option<Task<()>>,
    redraw: sync::RedrawState,
    detail: DetailContent,
    detail_cache: detail::DetailCache,
    detail_loader: detail::DetailLoader,
    detail_item_id: Option<String>,
    detail_generation: u64,
    detail_task: Option<Task<()>>,
    last_placeholder: String,
    last_panel_visibility: PanelVisibility,
    mixer_error: Option<String>,
    list_scroll: UniformListScrollHandle,
    grid_scroll: ScrollHandle,
    action_scroll: ScrollHandle,
    hotkeys: Option<Hotkeys>,
    tray: Option<Tray>,
    residents: Arc<Mutex<Option<Residents>>>,
    autostart: Option<Arc<Autostart>>,
    autostart_enabled: Arc<AtomicBool>,
    os_shell: bool,
    subscriptions: Vec<Subscription>,
    engine_task: Option<Task<()>>,
    intent_task: Option<Task<()>>,
    #[cfg(test)]
    pub(crate) last_prepare_timing: lifecycle::PrepareTiming,
}

impl Palette {
    fn install_observers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.input.clone();
        let input_obs = cx.observe_in(&input, window, |this, _input, window, cx| {
            this.on_input_observed(window, cx);
        });
        let panels = self.usage_panels.clone();
        let panels_obs = cx.observe_in(&panels, window, |this, _, window, cx| {
            this.on_child_layout_changed(window, cx);
        });
        let mixer = self.mixer.clone();
        let mixer_obs = cx.observe_in(&mixer, window, |this, _, window, cx| {
            this.on_mixer_changed(window, cx);
        });
        let mixer_closed =
            cx.subscribe_in(&mixer, window, |this, _, _: &mixer::Closed, window, cx| {
                this.on_mixer_closed(window, cx);
            });
        let activation_obs = cx.observe_window_activation(window, |this, window, cx| {
            this.on_activation_changed(window, cx);
        });
        // Alt+F4 hides the palette; the resident app keeps running.
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = weak.update(cx, |palette, cx| {
                if palette.visible {
                    palette.hide_palette(window, cx, true);
                }
            });
            false
        });
        let quit_obs = cx.on_app_quit(|this, _cx| {
            this.shutdown_resources();
            async move {}
        });
        self.subscriptions.push(input_obs);
        self.subscriptions.push(panels_obs);
        self.subscriptions.push(mixer_obs);
        self.subscriptions.push(mixer_closed);
        self.subscriptions.push(activation_obs);
        self.subscriptions.push(quit_obs);
        self.install_key_interceptor(window, cx);
    }

    fn start_tasks(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        events_rx: Receiver<EngineEvent>,
        intent_rx: Receiver<PaletteIntent>,
    ) {
        let engine_task = cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = events_rx.recv().await {
                if this
                    .update_in(cx, |palette, window, cx| {
                        palette.on_engine_event(event, window, cx);
                    })
                    .is_err()
                {
                    return;
                }
            }
        });
        let native_open = Arc::clone(&self.native_open);
        let intent_task = cx.spawn_in(window, async move |this, cx| {
            while let Ok(intent) = intent_rx.recv().await {
                let route = match intent {
                    PaletteIntent::Toggle => Ok(open::OpenRoute::Toggle),
                    PaletteIntent::Open => Ok(open::OpenRoute::Open),
                    PaletteIntent::NavigateCommand(command_id) => {
                        Ok(open::OpenRoute::NavigateCommand(command_id))
                    }
                    PaletteIntent::CommandHotkey(command_id) => {
                        Ok(open::OpenRoute::CommandHotkey(command_id))
                    }
                    PaletteIntent::Screenshot(delay_ms) => Err(PaletteIntent::Screenshot(delay_ms)),
                    PaletteIntent::TraySetAutostart(enabled) => {
                        Err(PaletteIntent::TraySetAutostart(enabled))
                    }
                    PaletteIntent::Quit => Err(PaletteIntent::Quit),
                };
                match route {
                    Ok(route) => {
                        let mut retried = false;
                        loop {
                            let outcome =
                                open::run_open_action(cx, &this, &native_open, route.clone());
                            if outcome == open::OpenRunOutcome::Fallback && !retried {
                                retried = true;
                                let timer =
                                    cx.background_executor().timer(Duration::from_millis(1));
                                timer.await;
                                continue;
                            }
                            if outcome == open::OpenRunOutcome::Fallback {
                                eprintln!("Palette open was not delivered: window unavailable");
                            }
                            break;
                        }
                    }
                    Err(intent) => {
                        if this
                            .update_in(cx, |palette, window, cx| {
                                palette.on_intent(intent, window, cx);
                            })
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            }
        });
        self.engine_task = Some(engine_task);
        self.intent_task = Some(intent_task);
    }

    fn apply_input_visuals(&self, cx: &mut Context<Self>) {
        let theme = self.theme;
        self.input.update(cx, |input, cx| {
            input.set_colors(
                theme.muted.into(),
                theme.accent.into(),
                theme.background_select.into(),
                cx,
            );
            input.set_text_metrics(15., px(20.), cx);
            input.set_placeholder(&self.last_placeholder, cx);
        });
    }

    fn on_activation_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        let focused = if self.os_shell || self.window_id != 0 {
            self.window_id != 0 && self.native_open.is_foreground(self.window_id)
        } else {
            true
        };
        if focused {
            let Some(generation) = self.click_away.visible_generation() else {
                return;
            };
            let _ = self.click_away.focus_changed(generation, true);
            if self.os_shell
                && let Some(transparency) = self.transparency
            {
                let _ = shell::set_transparency(self.window_id, transparency);
            }
            if self.refresh_catalog_on_focus {
                self.request_catalog_refresh();
            } else {
                self.refresh_catalog_on_focus = true;
            }
            return;
        }
        self.refresh_catalog_on_focus = true;
        let Some(generation) = self.click_away.visible_generation() else {
            return;
        };
        if let commandeer_runtime::focus::ClickAwayDecision::Dismiss(_) =
            self.click_away.focus_changed(generation, false)
        {
            self.hide_palette(window, cx, false);
        }
    }

    fn request_catalog_refresh(&mut self) {
        #[cfg(test)]
        {
            self.catalog_refresh_calls += 1;
        }
        self.engine.refresh_catalog();
    }

    fn show_palette_engine(&mut self, previous: Option<Foreground>) {
        #[cfg(test)]
        {
            self.catalog_refresh_calls += 1;
        }
        self.engine.palette_shown(previous.and_then(Foreground::id));
    }

    fn on_child_layout_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let changed = self.sync_window_height(window, cx);
        if changed && self.visible {
            cx.notify();
        }
    }

    fn on_mixer_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let error = self.mixer.read(cx).error().map(str::to_owned);
        if error != self.mixer_error {
            self.mixer_error = error.clone();
            let vm = self.engine.apply_action(
                &mut self.state,
                commandeer_core::palette::PaletteAction::SetError { error },
            );
            self.adopt_async_vm(vm, window, cx);
        } else {
            self.on_child_layout_changed(window, cx);
        }
    }

    fn on_mixer_closed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .active_step
            .as_ref()
            .is_some_and(|step| matches!(step.kind, StepKind::VolumeMixer))
        {
            self.apply_user_action(commandeer_core::palette::PaletteAction::PopStep, window, cx);
        }
    }

    fn shutdown_resources(&mut self) {
        self.runtime.uninstall_hotkey_bridge();
        self.icon_task = None;
        self.icon_worker = None;
        self.resize_task = None;
        self.resize_task_token = None;
        self.detail_task = None;
        self.engine_task = None;
        self.intent_task = None;
        self.engine.flush_writes();
        if let Some(mut residents) = self
            .residents
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        {
            residents.stop();
        }
        self.tray = None;
    }
}

impl Drop for Palette {
    fn drop(&mut self) {
        self.subscriptions.clear();
        self.shutdown_resources();
    }
}

pub(crate) fn panel_visibility(features: commandeer_providers::FeatureFlags) -> PanelVisibility {
    PanelVisibility {
        claude: features.claude_usage,
        codex: features.codex_usage,
        antigravity: features.antigravity_usage,
        system_stats: features.system_stats,
    }
}

pub fn start(
    paths: AppPaths,
    identity: ProfileIdentity,
    instance: commandeer_runtime::single_instance::PrimaryInstance,
    initial_intent: commandeer_runtime::intent::ActivationIntent,
    cx: &mut App,
) {
    startup::start(paths, identity, instance, initial_intent, cx);
}
