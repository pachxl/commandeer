//! Keyboard interception and pointer callbacks. Keys run through the pure
//! reducer via `Engine::handle_key`; the input remains the source of typed text
//! except when the reducer owns a key (confirm, action panel, list navigation).
//!
//! Intentional scope notes compared with the Tauri reference:
//! - `PageUp`/`PageDown` move by one visible page in list and grid steps;
//!   `Ctrl+Home`/`Ctrl+End` jump to the first/last row. Plain `Home`/`End`
//!   stay bound to the text input.
//! - Outside `FormView` there is no distinct `Shift+Enter` or `Ctrl+Enter`
//!   binding; both normalize to `Enter`, matching the reference's
//!   `e.key === 'Enter'` checks.
//! - `Tab` toggles controls only in the confirmation dialog and moves fields
//!   only inside `FormView`; at the root it is not a navigation key.

use std::{rc::Rc, sync::Arc};

use commandeer_core::{
    palette::{
        Effect, Key, KeyEvent, PaletteAction, RootScopeKind, SessionId, StepInstanceId, StepKind,
    },
    perf::{self, Mark},
};
use commandeer_engine::ViewModel;
use gpui::{Context, KeystrokeEvent, Pixels, Point, Window};

use commandeer_providers::ProviderCommand;

use crate::{
    palette::{ActionPanelSnapshot, Palette},
    views::layout::{
        GRID_COLUMNS, GRID_GAP, GRID_PADDING_Y, RESULT_ROW_HEIGHT, RESULTS_LIST_PADDING_Y,
        ResultsLayout, palette_scale, results_list_height,
    },
};

fn with_provider_snapshots(
    vm: Rc<ViewModel>,
    provider_commands: &Arc<Vec<Arc<commandeer_core::palette::Command>>>,
    provider_results: &Arc<Vec<Arc<ProviderCommand>>>,
) -> Rc<ViewModel> {
    if Arc::ptr_eq(&vm.provider_commands, provider_commands)
        && Arc::ptr_eq(&vm.provider_results, provider_results)
    {
        return vm;
    }
    let mut view = (*vm).clone();
    view.provider_commands = Arc::clone(provider_commands);
    view.provider_results = Arc::clone(provider_results);
    Rc::new(view)
}

fn with_painted_snapshots(vm: Rc<ViewModel>, painted: &ViewModel) -> Rc<ViewModel> {
    with_provider_snapshots(vm, &painted.provider_commands, &painted.provider_results)
}

type SurfaceKey = (
    SessionId,
    u64,
    Option<StepInstanceId>,
    Option<RootScopeKind>,
);

fn painted_with_selection(vm: &ViewModel, index: usize) -> ViewModel {
    let mut selected = vm.clone();
    selected.selected_index = index;
    selected.selected_item = vm.rows.get(index).map(|row| row.item.clone());
    selected.selection_needs_reconcile = false;
    selected
}

impl Palette {
    pub(crate) fn install_key_interceptor(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        let subscription = cx.intercept_keystrokes(move |event, window, cx| {
            let Some(entity) = weak.upgrade() else {
                return;
            };
            let handled = entity.update(cx, |palette, cx| palette.on_keystroke(event, window, cx));
            if handled {
                cx.stop_propagation();
            }
        });
        self.subscriptions.push(subscription);
    }

    pub(crate) fn on_keystroke(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.visible {
            return false;
        }
        if window.window_handle() != self.window_handle {
            return false;
        }
        if self.input.read(cx).composing() {
            return false;
        }

        // The input may hold a just-typed character whose observer has not run
        // yet; fold it into the reducer before an immediate Enter/arrow.
        let pending_query = self.input.read(cx).query().to_owned();
        if pending_query != self.state.query {
            self.apply_user_action(
                PaletteAction::SetQuery {
                    query: pending_query,
                },
                window,
                cx,
            );
        }

        let Some(key_event) = map_keystroke(event) else {
            return false;
        };

        if self.state.confirmation.pending.is_some() {
            self.dispatch_key_event(key_event, window, cx);
            return true;
        }

        if self
            .state
            .current_step()
            .is_some_and(|step| step.is_form_step())
        {
            // FormView owns field navigation, typing, submit and cancel.
            self.request_paint(window, cx);
            return false;
        }

        if self.state.action_panel.open {
            return self.dispatch_key(event, window, cx);
        }

        if self
            .state
            .current_step()
            .is_some_and(|step| matches!(step.kind, StepKind::VolumeMixer))
        {
            let mixer_owned =
                matches!(key_event.key, Key::Escape | Key::Backspace) || key_event.ctrl;
            if !mixer_owned {
                return false;
            }
            return self.dispatch_key(event, window, cx);
        }

        // Escape or Backspace-on-empty at a clean root dismisses the session;
        // remember that the previous foreground window should be restored.
        let root_dismiss = self.state.step_stack.is_empty()
            && (matches!(key_event.key, Key::Escape)
                || (matches!(key_event.key, Key::Backspace) && self.state.query.is_empty()));
        if root_dismiss {
            self.restore_on_hide = true;
        }
        let handled = self.dispatch_key_event(key_event, window, cx);
        if !handled {
            self.restore_on_hide = false;
        }
        handled
    }

    fn dispatch_key(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(key_event) = map_keystroke(event) else {
            return false;
        };
        self.dispatch_key_event(key_event, window, cx)
    }

    /// Whether a key can target or consume the selected row. Keys that cannot
    /// (typing, Ctrl+A, Ctrl+G, dismissal, ...) must not reconcile/rewrite
    /// `state.selected_index` or force an extra view-model computation before
    /// the next paint; a rejected reconciliation is restored in the caller.
    fn key_consumes_selection(&self, event: &KeyEvent) -> bool {
        if self.state.confirmation.pending.is_some() {
            return false;
        }
        if self.state.action_panel.open {
            return !matches!(event.key, Key::Escape);
        }
        match event.key {
            Key::Enter
            | Key::ArrowUp
            | Key::ArrowDown
            | Key::ArrowLeft
            | Key::ArrowRight
            | Key::PageUp
            | Key::PageDown => true,
            Key::Home | Key::End => event.ctrl,
            Key::Character(character) => event.ctrl && character.eq_ignore_ascii_case(&'k'),
            _ => false,
        }
    }

    /// Resolve the view model handed to the engine for a key event. Async
    /// updates can advance `vm` (rows and `state.selected_index`) before the
    /// next paint; keyboard activation and navigation must still start from
    /// the row identity painted as selected in `shown_vm`, and dynamic
    /// commands must resolve against the provider snapshots painted there.
    fn keyboard_view_model(&mut self) -> Rc<ViewModel> {
        if Rc::ptr_eq(&self.shown_vm, &self.vm) {
            return Rc::clone(&self.shown_vm);
        }
        let painted = Rc::clone(&self.shown_vm);
        let painted_id = painted
            .selected_item
            .as_ref()
            .map(|item| item.id.clone())
            .or_else(|| {
                painted
                    .rows
                    .get(painted.selected_index)
                    .map(|row| row.item.id.clone())
            });
        if let Some(id) = painted_id.as_ref()
            && let Some(index) = self.vm.rows.iter().position(|row| row.item.id == *id)
        {
            if self.state.selected_index != index {
                self.state.selected_index = index;
                self.state.view_generation = self.state.view_generation.wrapping_add(1);
            }
            if self.vm.selected_index == index
                && self
                    .vm
                    .selected_item
                    .as_ref()
                    .is_some_and(|item| item.id == *id)
            {
                return with_painted_snapshots(Rc::clone(&self.vm), &painted);
            }
            let mut vm = self.engine.view_model(&self.state);
            vm.provider_commands = Arc::clone(&painted.provider_commands);
            vm.provider_results = Arc::clone(&painted.provider_results);
            return Rc::new(vm);
        }
        // The painted selection is no longer present in the current rows.
        // Keep targeting the painted row at its painted index, which is the
        // row list the engine receives through `shown`.
        let painted_index = painted_id
            .as_ref()
            .and_then(|id| painted.rows.iter().position(|row| row.item.id == *id))
            .unwrap_or_else(|| {
                painted
                    .selected_index
                    .min(painted.rows.len().saturating_sub(1))
            });
        if self.state.selected_index != painted_index {
            self.state.selected_index = painted_index;
            self.state.view_generation = self.state.view_generation.wrapping_add(1);
        }
        painted
    }

    fn with_panel_provider_snapshots(&self, vm: Rc<ViewModel>) -> Rc<ViewModel> {
        match self.action_panel_snapshot.as_ref() {
            Some(snapshot) => {
                with_provider_snapshots(vm, &snapshot.provider_commands, &snapshot.provider_results)
            }
            None => vm,
        }
    }

    fn surface_key(&self) -> SurfaceKey {
        (
            self.state.session_id,
            self.state.query_revision,
            self.state.current_step_instance(),
            self.state.root_scope.as_ref().map(|scope| scope.kind),
        )
    }

    pub(crate) fn cancel_row_press(&mut self) {
        self.redraw.pointer_press = None;
    }

    fn dispatch_key_event(
        &mut self,
        mut key_event: KeyEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        perf::mark(Mark::KeyInput, 0, 0);
        let consumes_selection = self.key_consumes_selection(&key_event);
        let panel_was_open = self.state.action_panel.open;
        let saved_selection = (self.state.selected_index, self.state.view_generation);
        let keyboard_navigation = matches!(
            key_event.key,
            Key::ArrowUp
                | Key::ArrowDown
                | Key::ArrowLeft
                | Key::ArrowRight
                | Key::PageUp
                | Key::PageDown
                | Key::Home
                | Key::End
        );
        let list_surface = self
            .state
            .current_step()
            .is_none_or(|step| !step.kind.suppresses_list_results());
        let painted_vm = Rc::clone(&self.shown_vm);
        let stale_navigation = keyboard_navigation
            && consumes_selection
            && !panel_was_open
            && list_surface
            && !Rc::ptr_eq(&self.shown_vm, &self.vm);
        let mut shown = if stale_navigation {
            Rc::clone(&self.shown_vm)
        } else if consumes_selection {
            self.keyboard_view_model()
        } else {
            Rc::clone(&self.shown_vm)
        };
        if panel_was_open {
            shown = self.with_panel_provider_snapshots(shown);
        }
        if matches!(key_event.key, Key::PageUp | Key::PageDown) {
            let (page_size, grid_columns) = self.keyboard_page_size(&shown, window);
            key_event.page_size = page_size;
            key_event.grid_columns = grid_columns;
        }
        let previous_selection = shown.selected_index;
        let before_surface = self.surface_key();
        let saved_interacted = self.state.user_interacted;
        if stale_navigation {
            // Navigate the painted row list, then map the destination row
            // identity into the live rows so unseen async rows cannot become
            // the destination or Enter target before repaint.
            self.state.selected_index = shown.selected_index;
            let outcome = self
                .engine
                .resolve_navigation_key(&mut self.state, key_event, &shown);
            if !outcome.handled {
                self.state.selected_index = saved_selection.0;
                self.state.view_generation = saved_selection.1;
                self.state.user_interacted = saved_interacted;
                return false;
            }
            if !outcome.effects.is_empty() {
                let next_vm = self.engine.dispatch(outcome.effects, &self.state);
                self.commit_dispatch(
                    next_vm,
                    &shown,
                    &painted_vm,
                    before_surface,
                    panel_was_open,
                    false,
                    keyboard_navigation,
                    previous_selection,
                    window,
                    cx,
                );
                return true;
            }
            return self.commit_stale_navigation(
                &shown,
                saved_selection,
                saved_interacted,
                previous_selection,
                window,
                cx,
            );
        }
        let result = self.engine.handle_key(&mut self.state, key_event, &shown);
        if !result.handled {
            if consumes_selection {
                self.state.selected_index = saved_selection.0;
                self.state.view_generation = saved_selection.1;
            }
            return false;
        }
        self.commit_dispatch(
            result.view_model,
            &shown,
            &painted_vm,
            before_surface,
            panel_was_open,
            consumes_selection,
            keyboard_navigation,
            previous_selection,
            window,
            cx,
        );
        true
    }

    fn commit_stale_navigation(
        &mut self,
        painted: &ViewModel,
        saved_selection: (usize, u64),
        saved_interacted: bool,
        previous_selection: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let painted_dest = self.state.clamped_selection(painted.rows.len());
        let Some(dest_row) = painted.rows.get(painted_dest) else {
            self.state.selected_index = saved_selection.0;
            self.state.view_generation = saved_selection.1;
            self.state.user_interacted = saved_interacted;
            return true;
        };
        let dest_id = dest_row.item.id.clone();
        let Some(live_index) = self.vm.rows.iter().position(|row| row.item.id == dest_id) else {
            // The painted destination disappeared before repaint: cancel.
            self.state.selected_index = saved_selection.0;
            self.state.view_generation = saved_selection.1;
            self.state.user_interacted = saved_interacted;
            return true;
        };
        self.state.selected_index = live_index;
        self.state.view_generation = if live_index != saved_selection.0 {
            saved_selection.1.wrapping_add(1)
        } else {
            saved_selection.1
        };
        let live_vm = Rc::new(self.engine.view_model(&self.state));
        let selected_painted = Rc::new(painted_with_selection(painted, painted_dest));
        self.vm = live_vm;
        self.shown_vm = selected_painted;
        if painted_dest != previous_selection {
            self.note_keyboard_selection();
        }
        self.sync_ui(window, cx);
        self.request_paint(window, cx);
        true
    }

    /// Shared adoption path for keyboard and pointer dispatches: keep the
    /// painted selection invariant, pin the action panel provider snapshot,
    /// and skip work when the resulting view model changes nothing.
    #[allow(clippy::too_many_arguments)]
    fn commit_dispatch(
        &mut self,
        next_vm: ViewModel,
        shown: &ViewModel,
        painted: &ViewModel,
        before_surface: SurfaceKey,
        panel_was_open: bool,
        sync_selection: bool,
        keyboard_navigation: bool,
        previous_selection: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A key action that leaves the row surface on the same query, step,
        // scope and session must not promote unrelated async rows into the
        // shown snapshot before the next paint.
        let unpainted_rows =
            self.surface_key() == before_surface && !Arc::ptr_eq(&next_vm.rows, &painted.rows);
        if sync_selection && !unpainted_rows && self.state.selected_index != next_vm.selected_index
        {
            self.state.selected_index = next_vm.selected_index;
            self.state.view_generation = self.state.view_generation.wrapping_add(1);
        }
        if next_vm.action_panel.is_some() {
            if !panel_was_open || self.action_panel_snapshot.is_none() {
                self.action_panel_snapshot = Some(ActionPanelSnapshot {
                    provider_commands: Arc::clone(&shown.provider_commands),
                    provider_results: Arc::clone(&shown.provider_results),
                });
            }
        } else {
            self.action_panel_snapshot = None;
        }
        if self.already_shows(&next_vm, cx) {
            if !unpainted_rows {
                self.shown_vm = Rc::clone(&self.vm);
            }
            return;
        }
        if keyboard_navigation && next_vm.selected_index != previous_selection {
            self.note_keyboard_selection();
        }
        let vm = Rc::new(next_vm);
        self.vm = Rc::clone(&vm);
        if !unpainted_rows {
            self.shown_vm = vm;
        }
        self.sync_ui(window, cx);
        self.request_paint(window, cx);
    }

    pub(crate) fn record_pointer_position(&mut self, position: Point<Pixels>) {
        self.redraw.last_pointer = Some(position);
    }

    fn pointer_moved(&mut self, window: &Window) -> bool {
        let position = window.mouse_position();
        if self.redraw.last_pointer == Some(position) {
            return false;
        }
        self.redraw.last_pointer = Some(position);
        true
    }

    /// Pointer-down binds activation to the painted row identity and current
    /// query revision. Results arriving before pointer-up can only cancel it.
    pub(crate) fn on_row_press(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.visible
            || self.input.read(cx).composing()
            || self.state.confirmation.pending.is_some()
        {
            return;
        }
        self.record_pointer_position(window.mouse_position());
        if self.action_panel_open() {
            let _ = self
                .engine
                .apply_action(&mut self.state, PaletteAction::CloseActionPanel);
            self.action_panel_snapshot = None;
        }
        let Some(row) = self.rendered_vm.rows.get(index) else {
            self.redraw.pointer_press = None;
            return;
        };
        let item_id = row.item.id.clone();
        // Pointer contact counts as user interaction: late results must keep
        // the row the user pressed on stable.
        let _ = self.engine.apply_action(
            &mut self.state,
            PaletteAction::SetSelection {
                index: index as i64,
            },
        );
        self.redraw.pointer_press = Some(crate::palette::sync::PointerPress {
            session: self.state.session_id,
            query_revision: self.state.query_revision,
            interaction_revision: self.state.interaction_revision,
            item_id,
            index,
        });
    }

    pub(crate) fn on_row_release(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(press) = self.redraw.pointer_press.take() else {
            return;
        };
        if !self.visible
            || self.input.read(cx).composing()
            || self.state.confirmation.pending.is_some()
            || self.state.action_panel.open
        {
            return;
        }
        if press.index != index
            || press.session != self.state.session_id
            || press.query_revision != self.state.query_revision
            || press.interaction_revision != self.state.interaction_revision
        {
            return;
        }
        // The painted row and the live row at this position must still be the
        // exact row pressed; a replacement row is never activated.
        let painted_ok = self
            .rendered_vm
            .rows
            .get(index)
            .is_some_and(|row| row.item.id == press.item_id);
        let live_ok = self
            .vm
            .rows
            .get(index)
            .is_some_and(|row| row.item.id == press.item_id);
        if !painted_ok || !live_ok {
            return;
        }
        let painted = Rc::clone(&self.rendered_vm);
        let shown = Rc::clone(&self.rendered_vm);
        let before_surface = self.surface_key();
        let Some(next_vm) =
            self.engine
                .activate_item(&mut self.state, &press.item_id, index, &shown)
        else {
            return;
        };
        self.commit_dispatch(
            next_vm,
            &shown,
            &painted,
            before_surface,
            false,
            false,
            false,
            0,
            window,
            cx,
        );
    }

    #[cfg(test)]
    pub(crate) fn on_row_click(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.on_row_press(index, window, cx);
        self.on_row_release(index, window, cx);
    }

    pub(crate) fn on_row_hover(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.pointer_moved(window) {
            return;
        }
        if !self.visible
            || self.input.read(cx).composing()
            || self.state.confirmation.pending.is_some()
            || self.state.selected_index == index
        {
            return;
        }
        self.apply_user_action(
            PaletteAction::SetSelection {
                index: index as i64,
            },
            window,
            cx,
        );
    }

    pub(crate) fn on_action_click(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.visible {
            return;
        }
        let rendered = self.rendered_vm.action_panel.clone();
        let current = self.vm.action_panel.clone();
        let (Some(rendered), Some(current)) = (rendered, current) else {
            return;
        };
        let Some(rendered_item) = rendered.items.get(index) else {
            return;
        };
        let Some(current_item) = current.items.get(index) else {
            return;
        };
        // The painted panel must be the live panel: same target row, same
        // submenu and same action. Otherwise a panel reopened for another row
        // before repaint could run that row's action from a stale click.
        if rendered_item.id != current_item.id
            || rendered.target_id != current.target_id
            || rendered.title != current.title
        {
            return;
        }
        let selected_item_id = self
            .rendered_vm
            .selected_item
            .as_ref()
            .map(|item| item.id.clone());
        let panel_was_open = self.state.action_panel.open;
        let painted = Rc::clone(&self.rendered_vm);
        let shown = self.with_panel_provider_snapshots(Rc::clone(&self.rendered_vm));
        let before_surface = self.surface_key();
        let next_vm = self.engine.handle_action(
            &mut self.state,
            PaletteAction::ActivateAction {
                index,
                selected_item_id,
            },
            &shown,
        );
        self.commit_dispatch(
            next_vm,
            &shown,
            &painted,
            before_surface,
            panel_was_open,
            false,
            false,
            0,
            window,
            cx,
        );
    }

    pub(crate) fn on_action_hover(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.pointer_moved(window) || !self.visible || !self.action_panel_open() {
            return;
        }
        self.apply_user_action(
            PaletteAction::SetActionSelection {
                index: index as i64,
            },
            window,
            cx,
        );
    }

    pub(crate) fn on_action_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.visible && self.action_panel_open() {
            self.apply_user_action(PaletteAction::PopActionSubmenu, window, cx);
        }
    }

    pub(crate) fn on_toggle_confirm_remember(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.confirmation.pending.is_some() {
            let vm = self
                .engine
                .apply_action(&mut self.state, PaletteAction::ToggleConfirmRemember);
            let rc = Rc::new(vm);
            self.vm = Rc::clone(&rc);
            self.shown_vm = rc;
            cx.notify();
            self.request_paint(window, cx);
        }
    }

    pub(crate) fn on_resolve_confirm(
        &mut self,
        accepted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.confirmation.pending.is_some() {
            self.apply_user_action(PaletteAction::ResolveConfirm { accepted }, window, cx);
        }
    }

    pub(crate) fn on_footer_effect(
        &mut self,
        effect: Effect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch_effect(effect, window, cx);
    }

    fn action_panel_open(&self) -> bool {
        self.state.action_panel.open
    }

    fn keyboard_page_size(&self, vm: &ViewModel, window: &Window) -> (usize, usize) {
        let count = vm.rows.len().max(1);
        if !vm.is_grid_step {
            let inner =
                (results_list_height(count) - 2.0 * RESULTS_LIST_PADDING_Y).max(RESULT_ROW_HEIGHT);
            let rows = (inner / RESULT_ROW_HEIGHT).floor().max(1.0) as usize;
            return (rows.min(count), 0);
        }
        let columns = match self.state.current_step().map(|step| &step.kind) {
            Some(StepKind::Grid { columns }) => columns.unwrap_or(GRID_COLUMNS).max(1) as usize,
            _ => GRID_COLUMNS as usize,
        };
        let ResultsLayout::Grid { cell_heights, .. } = &self.geometry.layout.results else {
            return (1, columns);
        };
        let scale = palette_scale();
        let content_height = self.geometry.results_height() * scale;
        let non_results = (self.geometry.window_height as f32 - content_height).max(0.0);
        let viewport_height = window.viewport_size().height.to_f64() as f32;
        let visible_height = (viewport_height - non_results).min(content_height).max(0.0);
        let gap = GRID_GAP * scale;
        let mut remaining = visible_height - 2.0 * GRID_PADDING_Y * scale;
        let mut rows = 0usize;
        for chunk in cell_heights.chunks(columns) {
            let row_height = chunk.iter().copied().fold(0.0f32, f32::max) * scale;
            if rows == 0 || remaining >= row_height {
                remaining -= row_height + gap;
                rows += 1;
            } else {
                break;
            }
        }
        let page_rows = rows.max(1).min(count.div_ceil(columns).max(1));
        (page_rows * columns, columns)
    }
}

fn map_keystroke(event: &KeystrokeEvent) -> Option<KeyEvent> {
    let keystroke = &event.keystroke;
    let key_name = keystroke.key.to_ascii_lowercase();
    let ctrl = keystroke.modifiers.control || keystroke.modifiers.platform;
    let key = match key_name.as_str() {
        "escape" | "esc" => Key::Escape,
        "enter" | "return" => Key::Enter,
        "tab" => Key::Tab,
        "backspace" => Key::Backspace,
        "up" | "uparrow" | "arrowup" => Key::ArrowUp,
        "down" | "downarrow" | "arrowdown" => Key::ArrowDown,
        "left" | "leftarrow" | "arrowleft" => Key::ArrowLeft,
        "right" | "rightarrow" | "arrowright" => Key::ArrowRight,
        "pageup" | "page-up" => Key::PageUp,
        "pagedown" | "page-down" => Key::PageDown,
        "home" if ctrl => Key::Home,
        "end" if ctrl => Key::End,
        "home" | "end" => return None,
        "space" | " " => Key::Character(' '),
        "shift" | "control" | "ctrl" | "alt" | "option" | "platform" | "super" | "meta" | "win"
        | "cmd" | "command" | "function" | "fn" => return None,
        _ => {
            let text = keystroke
                .key_char
                .as_deref()
                .filter(|text| !text.is_empty())
                .unwrap_or(keystroke.key.as_str());
            let mut chars = text.chars();
            let first = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            Key::Character(first)
        }
    };
    Some(KeyEvent {
        key,
        ctrl,
        page_size: 1,
        grid_columns: 0,
    })
}
