//! Palette construction, open orchestration, hide sessions and feedback reset.

use std::{rc::Rc, sync::Arc};

#[cfg(test)]
use std::time::Instant;

use commandeer_core::{
    palette::{PaletteAction, initial_state_with_suppressed_confirms},
    perf::{self, Mark},
};
use commandeer_runtime::focus::{ClickAwayBoundary, ResidentSurface};
use gpui::{AppContext, Context, Focusable, ScrollHandle, UniformListScrollHandle, Window, px};

use crate::{
    hotkeys::Hotkeys,
    input::TextInput,
    mixer::Mixer,
    palette::{
        Palette, PaletteInit, ROOT_PLACEHOLDER, icons, layout_calc, panel_visibility,
        resize::{NativeResize, ResizeController, ResizeOutcome, VirtualResize},
    },
    shell::{self, Foreground},
    theme,
    tray::Tray,
    usage_panels::UsagePanels,
    views::{DetailContent, ToastKind},
    window_frame,
};

#[cfg(test)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PrepareTiming {
    pub apply_shown_ms: f64,
    pub view_model_ms: f64,
    pub engine_shown_ms: f64,
    pub usage_ms: f64,
    pub transparency_ms: f64,
    pub sync_ui_ms: f64,
    pub focus_ms: f64,
    pub finish_ms: f64,
    pub finish_geometry_ms: f64,
    pub finish_engine_shown_ms: f64,
    pub finish_usage_ms: f64,
    pub finish_transparency_ms: f64,
}

impl Palette {
    pub(crate) fn new(window: &mut Window, init: PaletteInit, cx: &mut Context<Self>) -> Self {
        layout_calc::set_scale(init.scale);
        let theme = init.theme;
        let usage_session = init.usage_session;
        let features = init.engine.features();
        let visibility = panel_visibility(features);
        let input = cx.new(|cx| {
            let mut input = TextInput::new(cx);
            input.configure(
                false,
                ROOT_PLACEHOLDER,
                15.,
                px(20.),
                "Search apps, commands, and files",
            );
            input
        });
        let mixer = cx.new(Mixer::new);
        mixer.update(cx, |mixer, cx| mixer.set_theme(theme, cx));
        let stats_source = init
            .stats_source
            .unwrap_or_else(|| Arc::new(commandeer_windows::stats::system_stats));
        let usage_panels = cx.new(|cx| {
            let mut panels = UsagePanels::new_with(cx, usage_session, stats_source);
            panels.set_visible(visibility, cx);
            panels.set_palette_visible(false, cx);
            panels.set_theme(theme, cx);
            panels
        });
        let state = initial_state_with_suppressed_confirms(init.suppressed_keys);
        let vm = Rc::new(init.engine.view_model(&state));
        let window_handle = window.window_handle();
        let window_id = if init.os_shell {
            shell::window_id(window).unwrap_or(0)
        } else {
            0
        };
        init.runtime.set_window_id(window_id);
        let root_focus = cx.focus_handle();
        let resizer: Box<dyn NativeResize> = if init.os_shell && window_id != 0 {
            Box::new(shell::ShellResizer::new(window_id))
        } else {
            Box::new(VirtualResize::new())
        };
        let native_open: Arc<dyn crate::palette::open::NativeOpen> = match init.native_open {
            Some(native) => native,
            None if init.os_shell && window_id != 0 => Arc::new(shell::ShellOpen),
            None => Arc::new(crate::palette::open::VirtualOpen::new()),
        };
        let detail_loader = init
            .detail_loader
            .unwrap_or_else(crate::palette::detail::default_loader);
        let mut palette = Self {
            engine: init.engine,
            state,
            vm: Rc::clone(&vm),
            shown_vm: Rc::clone(&vm),
            rendered_vm: vm,
            action_panel_snapshot: None,
            input,
            mixer,
            usage_panels,
            form: None,
            form_subs: Vec::new(),
            form_observer: None,
            active_step: None,
            root_focus,
            window_handle,
            window_id,
            overlay_handle: init.overlay_handle,
            runtime: init.runtime,
            theme_choices: init.theme_choices,
            theme,
            scale: init.scale,
            transparency: init.transparency,
            auto_hide: init.auto_hide,
            click_away: ClickAwayBoundary::new(ResidentSurface::Palette, init.auto_hide),
            visible: false,
            restore_on_hide: false,
            previous: None,
            geometry: Rc::new(layout_calc::LayoutSnapshot::empty()),
            resize: ResizeController::new(layout_calc::SHRINK_DEBOUNCE),
            resizer,
            resize_task: None,
            resize_task_token: None,
            native_open,
            opening: None,
            next_open_token: 1,
            last_input_query: String::new(),
            refresh_catalog_on_focus: false,
            paint_request_queued: false,
            #[cfg(test)]
            catalog_refresh_calls: 0,
            startup_notice: init.startup_notice,
            toasts: Vec::new(),
            next_toast_id: 0,
            hud: None,
            hud_generation: 0,
            icons: icons::IconLoader::new(init.enable_icons),
            icon_task: None,
            icon_worker: None,
            redraw: Default::default(),
            detail: DetailContent::default(),
            detail_cache: crate::palette::detail::DetailCache::default(),
            detail_loader,
            detail_item_id: None,
            detail_generation: 0,
            detail_task: None,
            last_placeholder: ROOT_PLACEHOLDER.to_owned(),
            last_panel_visibility: visibility,
            mixer_error: None,
            list_scroll: UniformListScrollHandle::new(),
            grid_scroll: ScrollHandle::new(),
            action_scroll: ScrollHandle::new(),
            hotkeys: None,
            tray: None,
            residents: init.residents,
            autostart: init.autostart,
            autostart_enabled: init.autostart_enabled,
            os_shell: init.os_shell,
            subscriptions: Vec::new(),
            engine_task: None,
            intent_task: None,
            #[cfg(test)]
            last_prepare_timing: PrepareTiming::default(),
        };
        let input_handle = palette.input.read(cx).focus_handle(cx);
        window.focus(&input_handle, cx);
        palette.apply_input_visuals(cx);
        commandeer_windows::alt_tab::set_alt_tab_theme(theme::alt_tab_theme(&theme));
        palette.install_observers(window, cx);
        palette.install_resize_observer(window, cx);
        palette.start_tasks(window, cx, init.engine_events, init.intent_rx);
        palette.sync_window_height(window, cx);
        let desired = palette.geometry.window_height;
        if palette.os_shell && palette.window_id != 0 {
            if let Err(error) = window_frame::use_borderless_popup(palette.window_id) {
                eprintln!("palette frame: {error:#}");
            }
            if let Some(transparency) = palette.transparency
                && let Err(error) = shell::set_transparency(palette.window_id, transparency)
            {
                eprintln!("palette transparency: {error:#}");
            }
            match shell::prepare_scaled(palette.window_id, desired, palette.scale) {
                Ok(ResizeOutcome::Applied(_)) => {
                    window.defer(cx, |window, cx| window.bounds_changed(cx));
                }
                Ok(ResizeOutcome::Failed) => eprintln!("palette prepare failed"),
                Ok(ResizeOutcome::Unchanged) => {}
                Err(error) => eprintln!("palette prepare: {error:#}"),
            }
            if let Err(error) = shell::set_rounded_corners(palette.window_id) {
                eprintln!("palette corners: {error:#}");
            }
        }
        let bridge = Arc::new(crate::palette::open::HotkeyBridge::new(
            window.to_async(cx),
            cx.weak_entity(),
            Arc::clone(&palette.native_open),
        ));
        palette.runtime.install_hotkey_bridge(bridge);
        palette
    }

    pub(crate) fn attach_shell(&mut self, hotkeys: Option<Hotkeys>, tray: Option<Tray>) {
        self.hotkeys = hotkeys;
        self.tray = tray;
    }

    fn prepare_session(
        &mut self,
        previous: Option<Foreground>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> crate::palette::open::PreparedOpen {
        let token = self.next_open_token;
        self.next_open_token = self.next_open_token.wrapping_add(1).max(1);
        self.previous = previous;
        self.visible = true;
        self.restore_on_hide = false;
        self.opening = Some(token);
        self.refresh_catalog_on_focus = false;
        self.reset_feedback(cx);
        if let Some(notice) = self.startup_notice.take() {
            self.push_toast_raw(notice, ToastKind::Error, cx);
        }
        self.click_away = ClickAwayBoundary::new(ResidentSurface::Palette, self.auto_hide);
        let _ = self.click_away.shown_focused();
        #[cfg(test)]
        let mut timing = PrepareTiming::default();
        #[cfg(test)]
        let mut started = Instant::now();
        let effects = self.state.apply(PaletteAction::PaletteShown);
        #[cfg(test)]
        {
            timing.apply_shown_ms = started.elapsed().as_secs_f64() * 1000.0;
            started = Instant::now();
        }
        let mut vm = self.engine.dispatch(effects, &self.state);
        #[cfg(test)]
        {
            timing.view_model_ms = started.elapsed().as_secs_f64() * 1000.0;
            started = Instant::now();
        }
        // Text can arrive in the input while hidden before a deferred Toggle
        // runs; adopt it instead of letting the sync below clear it.
        let pending_input = self.input.read(cx).query().to_owned();
        perf::mark(Mark::Show, i64::from(!pending_input.is_empty()), 0);
        if !pending_input.is_empty() && pending_input != self.state.query {
            vm = self.engine.apply_action(
                &mut self.state,
                PaletteAction::SetQuery {
                    query: pending_input,
                },
            );
            #[cfg(test)]
            {
                timing.view_model_ms += started.elapsed().as_secs_f64() * 1000.0;
                started = Instant::now();
            }
        }
        let rc = Rc::new(vm);
        self.shown_vm = Rc::clone(&rc);
        self.vm = rc;
        self.engine.prepare_palette_open();
        #[cfg(test)]
        {
            timing.engine_shown_ms = started.elapsed().as_secs_f64() * 1000.0;
            started = Instant::now();
        }
        self.usage_panels
            .update(cx, |panels, cx| panels.prepare_visible(cx));
        #[cfg(test)]
        {
            timing.usage_ms = started.elapsed().as_secs_f64() * 1000.0;
            started = Instant::now();
        }
        self.preload_detail_for_open(window, cx);
        self.sync_ui(window, cx);
        #[cfg(test)]
        {
            timing.sync_ui_ms = started.elapsed().as_secs_f64() * 1000.0;
            started = Instant::now();
        }
        self.focus_current_step(window, cx);
        #[cfg(test)]
        {
            timing.focus_ms = started.elapsed().as_secs_f64() * 1000.0;
            self.last_prepare_timing = timing;
        }
        self.last_input_query = self.input.read(cx).query().to_owned();
        crate::palette::open::PreparedOpen {
            token,
            height: self.geometry.window_height,
            scale: self.scale,
            window_id: self.window_id,
            previous,
        }
    }

    pub(crate) fn prepare_open(
        &mut self,
        route: crate::palette::open::OpenRoute,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> crate::palette::open::PrepareOutcome {
        use crate::palette::open::{OpenRoute, PrepareOutcome};
        match route {
            OpenRoute::Toggle => {
                if self.visible
                    || self.opening.is_some()
                    || self.native_open.is_visible(self.window_id)
                {
                    self.hide_palette(window, cx, true);
                    PrepareOutcome::Handled
                } else {
                    let previous = self.native_open.capture_foreground();
                    PrepareOutcome::Prepared(self.prepare_session(previous, window, cx))
                }
            }
            OpenRoute::Open => {
                if self.visible || self.opening.is_some() {
                    return PrepareOutcome::Handled;
                }
                let previous = self.native_open.capture_foreground();
                PrepareOutcome::Prepared(self.prepare_session(previous, window, cx))
            }
            OpenRoute::NavigateCommand(command_id) => {
                if self.visible || self.opening.is_some() {
                    if self.visible {
                        self.reset_feedback(cx);
                        self.engine.deep_link(&command_id);
                        cx.notify();
                    }
                    return PrepareOutcome::Handled;
                }
                let previous = self.native_open.capture_foreground();
                let prepared = self.prepare_session(previous, window, cx);
                self.reset_feedback(cx);
                self.engine.deep_link(&command_id);
                cx.notify();
                PrepareOutcome::Prepared(prepared)
            }
            OpenRoute::CommandHotkey(command_id) => {
                if self.visible || self.opening.is_some() {
                    if self.visible {
                        self.engine.command_hotkey(&command_id);
                    }
                    return PrepareOutcome::Handled;
                }
                let previous = self.native_open.capture_foreground();
                let prepared = self.prepare_session(previous, window, cx);
                self.engine.command_hotkey(&command_id);
                PrepareOutcome::Prepared(prepared)
            }
        }
    }

    pub(crate) fn finish_open(
        &mut self,
        token: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.opening != Some(token) || !self.visible {
            return false;
        }
        #[cfg(test)]
        let finish_started = Instant::now();
        #[cfg(test)]
        let mut started = Instant::now();
        self.opening = None;
        self.show_palette_geometry(window, cx);
        #[cfg(test)]
        {
            self.last_prepare_timing.finish_geometry_ms = started.elapsed().as_secs_f64() * 1000.0;
            started = Instant::now();
        }
        self.show_palette_engine(self.previous);
        #[cfg(test)]
        {
            self.last_prepare_timing.finish_engine_shown_ms =
                started.elapsed().as_secs_f64() * 1000.0;
            started = Instant::now();
        }
        self.usage_panels
            .update(cx, |panels, cx| panels.start_polling(cx));
        #[cfg(test)]
        {
            self.last_prepare_timing.finish_usage_ms = started.elapsed().as_secs_f64() * 1000.0;
            started = Instant::now();
        }
        if self.os_shell
            && self.window_id != 0
            && let Some(transparency) = self.transparency
        {
            let _ = shell::set_transparency(self.window_id, transparency);
        }
        #[cfg(test)]
        {
            self.last_prepare_timing.finish_transparency_ms =
                started.elapsed().as_secs_f64() * 1000.0;
            self.last_prepare_timing.finish_ms = finish_started.elapsed().as_secs_f64() * 1000.0;
        }
        true
    }

    pub(crate) fn rollback_open(
        &mut self,
        token: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.opening != Some(token) {
            return;
        }
        self.opening = None;
        self.visible = false;
        self.reset_session_state(window, cx);
    }

    #[cfg(test)]
    pub(crate) fn begin_show(
        &mut self,
        previous: Option<Foreground>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.visible || self.opening.is_some() {
            return;
        }
        let prepared = self.prepare_session(previous, window, cx);
        let _ = self.finish_open(prepared.token, window, cx);
    }

    fn reset_session_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.opening = None;
        self.previous = None;
        self.restore_on_hide = false;
        self.refresh_catalog_on_focus = false;
        self.paint_request_queued = false;
        self.action_panel_snapshot = None;
        self.redraw.pointer_press = None;
        self.redraw.root_scope_scroll = None;
        self.redraw.restore_scope_scroll_pending = false;
        self.resize.hidden();
        self.resize_task = None;
        self.resize_task_token = None;
        self.click_away.hidden();
        self.reset_feedback(cx);
        self.engine.palette_hidden();
        self.usage_panels
            .update(cx, |panels, cx| panels.set_palette_visible(false, cx));
        self.mixer.update(cx, |mixer, _| mixer.hide());
        self.mixer_error = None;
        self.clear_form(cx);
        self.active_step = None;
        self.icons.pause();
        self.icon_task = None;
        self.icon_worker = None;
        self.detail_generation = self.detail_generation.wrapping_add(1);
        self.detail_task = None;
        self.detail = DetailContent::default();
        self.detail_item_id = None;
        if self.state.confirmation.pending.is_some() {
            let _ = self.engine.apply_action(
                &mut self.state,
                commandeer_core::palette::PaletteAction::ResolveConfirm { accepted: false },
            );
        }
        let vm = self.engine.apply_action(
            &mut self.state,
            commandeer_core::palette::PaletteAction::Reset,
        );
        let vm = Rc::new(vm);
        self.vm = Rc::clone(&vm);
        self.shown_vm = Rc::clone(&vm);
        self.rendered_vm = vm;
        self.action_panel_snapshot = None;
        let placeholder = self.vm.placeholder.clone();
        self.last_placeholder = placeholder.clone();
        self.input.update(cx, |input, cx| {
            input.reset(window, cx);
            input.set_placeholder(&placeholder, cx);
        });
        self.last_input_query = self.input.read(cx).query().to_owned();
        self.sync_window_height(window, cx);
    }

    pub(crate) fn hide_palette(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        restore: bool,
    ) {
        let owned_focus = if self.os_shell || self.window_id != 0 {
            self.window_id != 0 && self.native_open.is_foreground(self.window_id)
        } else {
            true
        };
        self.visible = false;
        self.restore_on_hide = false;
        let previous = self.previous.take();
        let restore_previous = if restore && owned_focus {
            previous
        } else {
            None
        };
        self.native_open.hide(self.window_id, restore_previous);
        self.reset_session_state(window, cx);
        perf::mark(Mark::Hide, 0, 0);
        perf::flush();
    }

    pub(crate) fn clear_form(&mut self, cx: &mut Context<Self>) {
        self.form = None;
        self.form_subs.clear();
        let _ = cx;
    }

    pub(crate) fn reset_feedback(&mut self, cx: &mut Context<Self>) {
        self.hud_generation = self.hud_generation.wrapping_add(1);
        self.hud = None;
        self.toasts.clear();
        if self.state.confirmation.pending.is_some() {
            let _ = self.engine.apply_action(
                &mut self.state,
                commandeer_core::palette::PaletteAction::ResolveConfirm { accepted: false },
            );
        }
        let _ = cx;
    }
}
