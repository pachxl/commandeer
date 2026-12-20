//! Palette construction, show/hide sessions and feedback reset.

use std::rc::Rc;

use commandeer_core::{
    palette::initial_state_with_suppressed_confirms,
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

impl Palette {
    pub(crate) fn new(window: &mut Window, init: PaletteInit, cx: &mut Context<Self>) -> Self {
        layout_calc::set_scale(init.scale);
        let theme = init.theme;
        let usage_session = init.usage_session;
        let features = init.engine.features();
        let visibility = panel_visibility(features);
        let input = cx.new(|cx| {
            let mut input = TextInput::new(cx);
            input.configure(false, ROOT_PLACEHOLDER, 15., px(20.), "Search commands");
            input
        });
        let mixer = cx.new(Mixer::new);
        mixer.update(cx, |mixer, cx| mixer.set_theme(theme, cx));
        let usage_panels = cx.new(|cx| {
            let mut panels = UsagePanels::new_with(
                cx,
                usage_session,
                std::sync::Arc::new(commandeer_windows::stats::system_stats),
            );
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
        init.runtime.set_scale(init.scale);
        let root_focus = cx.focus_handle();
        let resizer: Box<dyn NativeResize> = if init.os_shell && window_id != 0 {
            Box::new(shell::ShellResizer::new(window_id))
        } else {
            Box::new(VirtualResize::new())
        };
        let mut palette = Self {
            engine: init.engine,
            state,
            vm: Rc::clone(&vm),
            shown_vm: Rc::clone(&vm),
            rendered_vm: vm,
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
            startup_notice: init.startup_notice,
            toasts: Vec::new(),
            next_toast_id: 0,
            hud: None,
            hud_generation: 0,
            icons: icons::IconLoader::new(init.enable_icons),
            icon_task: None,
            icon_worker: None,
            icon_request_signature: String::new(),
            detail: DetailContent::default(),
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
        palette
    }

    pub(crate) fn attach_shell(&mut self, hotkeys: Option<Hotkeys>, tray: Option<Tray>) {
        self.hotkeys = hotkeys;
        self.tray = tray;
    }

    pub(crate) fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.visible {
            return;
        }
        let previous = if let Some(previous) = self.runtime.take_pending_show() {
            previous
        } else if self.os_shell && self.window_id != 0 {
            match shell::show_scaled(self.window_id, self.geometry.window_height, self.scale) {
                Ok((previous, outcome)) => {
                    if matches!(outcome, ResizeOutcome::Applied(_)) {
                        // The resize callback cannot reach GPUI during this update.
                        window.defer(cx, |window, cx| window.bounds_changed(cx));
                    }
                    previous
                }
                Err(error) => {
                    eprintln!("Could not show palette: {error:#}");
                    return;
                }
            }
        } else {
            None
        };
        self.begin_show(previous, window, cx);
    }

    pub(crate) fn begin_show(
        &mut self,
        previous: Option<Foreground>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.previous = previous;
        self.visible = true;
        self.restore_on_hide = false;
        self.reset_feedback(cx);
        if let Some(notice) = self.startup_notice.take() {
            self.push_toast_raw(notice, ToastKind::Error, cx);
        }
        self.click_away = ClickAwayBoundary::new(ResidentSurface::Palette, self.auto_hide);
        let _ = self.click_away.shown_focused();
        let mut vm = self.engine.apply_action(
            &mut self.state,
            commandeer_core::palette::PaletteAction::PaletteShown,
        );
        // The hotkey callback shows and focuses the native window before the
        // queued `Shown` intent runs. Windows can deliver the first WM_CHAR
        // during that gap, inserting text directly into the input while the
        // palette is still marked hidden. Adopt that text instead of letting
        // the sync below clear it.
        let pending_input = self.input.read(cx).query().to_owned();
        perf::mark(Mark::Show, i64::from(!pending_input.is_empty()), 0);
        if !pending_input.is_empty() && pending_input != self.state.query {
            vm = self.engine.apply_action(
                &mut self.state,
                commandeer_core::palette::PaletteAction::SetQuery {
                    query: pending_input,
                },
            );
        }
        let rc = Rc::new(vm);
        self.shown_vm = Rc::clone(&rc);
        self.vm = rc;
        self.engine.palette_shown(previous.and_then(Foreground::id));
        self.usage_panels
            .update(cx, |panels, cx| panels.set_palette_visible(true, cx));
        if self.os_shell
            && self.window_id != 0
            && let Some(transparency) = self.transparency
        {
            let _ = shell::set_transparency(self.window_id, transparency);
        }
        self.sync_ui(window, cx);
        self.show_palette_geometry(window, cx);
        self.focus_current_step(window, cx);
        cx.notify();
    }

    pub(crate) fn hide_palette(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        restore: bool,
    ) {
        let owned_focus = if self.os_shell {
            self.window_id != 0 && shell::is_foreground(self.window_id)
        } else {
            true
        };
        self.visible = false;
        self.restore_on_hide = false;
        // Hide first: resetting the session below takes a few milliseconds.
        let previous = self.previous.take();
        if self.os_shell {
            shell::hide(window);
            if restore
                && owned_focus
                && let Some(previous) = previous
            {
                previous.restore();
            }
        }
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
        self.icon_request_signature.clear();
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
        self.shown_vm = vm;
        let placeholder = self.vm.placeholder.clone();
        self.last_placeholder = placeholder.clone();
        self.input.update(cx, |input, cx| {
            input.reset(window, cx);
            input.set_placeholder(&placeholder, cx);
        });
        self.sync_window_height(window, cx);
        perf::mark(Mark::Hide, 0, 0);
        perf::flush();
        cx.notify();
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
