//! Keeps the live GPUI entities (input, form, mixer, icons, detail pane and
//! window size) in step with the engine state and view model.

use std::{
    rc::Rc,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use commandeer_core::{
    palette::{
        ConfirmFocus, ConfirmationRequestId, ItemId, PaletteAction, PaletteItem, SessionId,
        StepKind,
    },
    perf::{self, Mark},
};
use commandeer_engine::{FooterViewModel, ViewModel, ViewModelRow};
use gpui::{
    App, AppContext, Context, FocusHandle, Focusable, Pixels, Point, Role, SharedString, Window,
};

use crate::{
    palette::{ActiveStep, Palette, detail, icons, icons::IconResult},
    views::{
        ActiveDescendant, ConfirmFocusHandles, DetailContent, FormCancelled, FormSubmitted,
        FormView,
        layout::{
            GRID_CELL_MIN_HEIGHT, GRID_COLUMNS, RESULT_ROW_HEIGHT, RESULTS_LIST_PADDING_Y,
            palette_scale, results_list_height,
        },
        result_row::{RowDisplays, row_displays},
    },
};

/// Hard upper bound on the pre-reveal detail wait. Opening latency wins over
/// presentation, so a miss that takes longer reveals immediately and lets the
/// async result resize the window afterwards.
pub(crate) const DETAIL_PRELOAD_BUDGET: Duration = Duration::from_millis(6);

type LoadedDetail = (DetailContent, Option<detail::FileStamp>);
type DetailSlot = Arc<Mutex<Option<LoadedDetail>>>;

#[derive(Default)]
struct ScrollGate {
    valid: bool,
    session: u64,
    rows: Option<Arc<Vec<ViewModelRow>>>,
    selected: usize,
    viewport: f32,
    grid: bool,
    columns: u32,
}

#[derive(Clone, Default)]
pub(crate) struct FooterStrings {
    pub(crate) selected_icon: Option<SharedString>,
    pub(crate) primary_action: Option<SharedString>,
    pub(crate) navigation_title: Option<SharedString>,
    pub(crate) navigation_icon: Option<SharedString>,
}

/// Pointer-down target bound to the query revision, interaction surface and
/// painted row identity.
#[derive(Clone)]
pub(crate) struct PointerPress {
    pub(crate) session: SessionId,
    pub(crate) query_revision: u64,
    pub(crate) interaction_revision: u64,
    pub(crate) item_id: ItemId,
    pub(crate) index: usize,
}

#[derive(Default)]
pub(crate) struct RedrawState {
    pub(crate) last_pointer: Option<Point<Pixels>>,
    keyboard_scroll: bool,
    scroll: ScrollGate,
    display_cache: Option<(Arc<Vec<ViewModelRow>>, RowDisplays)>,
    footer: FooterStrings,
    pub(crate) confirm_handles: Option<ConfirmFocusHandles>,
    confirm_request: Option<ConfirmationRequestId>,
    confirm_restore_focus: Option<FocusHandle>,
    pub(crate) slider_label: SharedString,
    pub(crate) pointer_press: Option<PointerPress>,
    pub(crate) root_scope_scroll: Option<Point<Pixels>>,
    pub(crate) restore_scope_scroll_pending: bool,
}

/// Fast equality for async results: identical shared rows plus equal remaining
/// fields. A different rows Arc is treated as possibly different elsewhere.
fn same_view_model(a: &ViewModel, b: &ViewModel) -> bool {
    // Provider snapshots decide what a painted dynamic row runs; a refresh that
    // changes a command's action but not its row must still be adopted.
    Arc::ptr_eq(&a.rows, &b.rows)
        && Arc::ptr_eq(&a.provider_commands, &b.provider_commands)
        && Arc::ptr_eq(&a.provider_results, &b.provider_results)
        && a.total_matches == b.total_matches
        && a.selected_index == b.selected_index
        && a.selection_needs_reconcile == b.selection_needs_reconcile
        && a.selected_item == b.selected_item
        && a.highlight_query == b.highlight_query
        && a.live_preview == b.live_preview
        && a.placeholder == b.placeholder
        && a.breadcrumb == b.breadcrumb
        && a.footer == b.footer
        && a.error == b.error
        && a.loading == b.loading
        && a.empty == b.empty
        && a.is_input_step == b.is_input_step
        && a.is_slider_step == b.is_slider_step
        && a.is_form_step == b.is_form_step
        && a.is_grid_step == b.is_grid_step
        && a.is_volume_mixer_step == b.is_volume_mixer_step
        && a.slider == b.slider
        && a.confirm == b.confirm
        && a.action_panel == b.action_panel
        && a.detail_visible == b.detail_visible
}

impl Palette {
    /// Whether adopting `vm` would change nothing. The view model alone is not
    /// enough: a step can be replaced by one that looks the same, and the
    /// engine can change the query without changing the rows.
    pub(crate) fn already_shows(&self, vm: &ViewModel, cx: &App) -> bool {
        let step = self
            .active_step
            .as_ref()
            .map(|step| (&step.id, step.instance));
        let current = self
            .state
            .current_step()
            .map(|step| &step.id)
            .zip(self.state.current_step_instance());
        let input = self.input.read(cx);
        step == current
            && (!self.visible || input.composing() || input.query() == self.state.query)
            && same_view_model(&self.vm, vm)
    }

    pub(crate) fn sync_ui(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let vm = Rc::clone(&self.vm);
        perf::mark(Mark::Adopt, vm.rows.len() as i64, vm.selected_index as i64);
        let composing = self.input.read(cx).composing();
        if !composing {
            // While hidden, the input can already hold text typed before a
            // deferred Toggle runs. Preparing the open adopts it, so a late
            // catalog event must not clear it first.
            if self.visible && self.input.read(cx).query() != self.state.query {
                let query = self.state.query.clone();
                self.input
                    .update(cx, |input, cx| input.set_query(query, window, cx));
            }
            if vm.placeholder != self.last_placeholder {
                let placeholder = vm.placeholder.clone();
                self.last_placeholder = placeholder.clone();
                self.input
                    .update(cx, |input, cx| input.set_placeholder(&placeholder, cx));
            }
        }

        let current_step = self.state.current_step();
        let instance = self.state.current_step_instance();
        let changed = match (&self.active_step, current_step, instance) {
            (None, None, _) => false,
            (Some(active), Some(step), Some(instance)) => {
                active.id != step.id || active.instance != instance || active.kind != step.kind
            }
            _ => true,
        };
        let next_step = if changed {
            current_step.and_then(|step| {
                instance.map(|instance| (step.id.clone(), instance, step.kind.clone()))
            })
        } else {
            None
        };
        if changed {
            self.active_step =
                next_step.map(|(id, instance, kind)| ActiveStep { id, instance, kind });
            self.clear_form(cx);
            match self.active_step.as_ref().map(|step| step.kind.clone()) {
                Some(StepKind::Form {
                    fields,
                    submit_label,
                    ..
                }) => {
                    let theme = self.theme;
                    let form = cx.new(|cx| {
                        let mut form = FormView::new(fields, submit_label, cx);
                        form.set_theme(theme, cx);
                        form
                    });
                    let submitted = cx.subscribe_in(
                        &form,
                        window,
                        |this, _, event: &FormSubmitted, window, cx| {
                            this.on_form_submitted(event.0.clone(), window, cx);
                        },
                    );
                    let cancelled =
                        cx.subscribe_in(&form, window, |this, _, _: &FormCancelled, window, cx| {
                            this.on_form_cancelled(window, cx);
                        });
                    self.form = Some(form);
                    self.form_subs.push(submitted);
                    self.form_subs.push(cancelled);
                    self.mixer.update(cx, |mixer, _| mixer.hide());
                }
                Some(StepKind::VolumeMixer) => {
                    self.mixer.update(cx, |mixer, cx| mixer.show(window, cx));
                }
                _ => {
                    self.mixer.update(cx, |mixer, _| mixer.hide());
                }
            }
            self.focus_current_step(window, cx);
        }

        self.sync_root_scope_scroll();
        if self.visible {
            self.sync_icons(cx);
            self.sync_detail(window, cx);
        }
        self.sync_window_height(window, cx);
        self.sync_confirm_focus(window, cx);
        self.sync_active_descendant(cx);
        if self.visible {
            cx.notify();
        }
    }

    fn sync_confirm_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pending = self
            .state
            .confirmation
            .pending
            .as_ref()
            .map(|pending| (pending.request_id, pending.focus));
        match pending {
            Some((request_id, focus)) => {
                if self.redraw.confirm_handles.is_none() {
                    self.redraw.confirm_handles = Some(ConfirmFocusHandles {
                        confirm: cx.focus_handle(),
                        cancel: cx.focus_handle(),
                    });
                }
                if self.redraw.confirm_request != Some(request_id) {
                    if self.redraw.confirm_request.is_none() {
                        self.redraw.confirm_restore_focus = window.focused(cx);
                    }
                    self.redraw.confirm_request = Some(request_id);
                }
                let handle = {
                    let handles = self
                        .redraw
                        .confirm_handles
                        .as_ref()
                        .expect("confirmation focus handles");
                    match focus {
                        ConfirmFocus::Confirm => handles.confirm.clone(),
                        ConfirmFocus::Cancel => handles.cancel.clone(),
                    }
                };
                if !handle.is_focused(window) {
                    window.focus(&handle, cx);
                }
            }
            None => {
                if self.redraw.confirm_request.take().is_some() {
                    if let Some(previous) = self.redraw.confirm_restore_focus.take() {
                        window.focus(&previous, cx);
                    } else {
                        self.focus_current_step(window, cx);
                    }
                }
            }
        }
    }

    fn sync_active_descendant(&mut self, cx: &mut Context<Self>) {
        let active = self.build_active_descendant();
        let same = self.input.read(cx).active_descendant() == active.as_ref();
        if !same {
            self.input
                .update(cx, |input, cx| input.set_active_descendant(active, cx));
        }
    }

    fn build_active_descendant(&mut self) -> Option<ActiveDescendant> {
        if !self.visible {
            return None;
        }
        let vm = Rc::clone(&self.vm);
        if vm.confirm.is_some() {
            return None;
        }
        if let Some(panel) = vm.action_panel.as_ref() {
            let index = panel
                .effective_index
                .min(panel.items.len().saturating_sub(1));
            let item = panel.items.get(index)?;
            return Some(ActiveDescendant {
                key: SharedString::from(format!("action-row-{index}-{}", item.id)),
                role: Role::MenuItem,
                label: SharedString::from(item.label.as_str()),
                description: (!item.submenu.is_empty())
                    .then(|| SharedString::new_static("Submenu")),
                position: index + 1,
                size: panel.items.len(),
                keyshortcuts: item.shortcut.as_deref().map(SharedString::from),
            });
        }
        let show_results = !vm.is_input_step
            && !vm.is_slider_step
            && !vm.is_form_step
            && !vm.is_volume_mixer_step
            && !vm.rows.is_empty();
        if !show_results {
            return None;
        }
        let displays = self.row_displays(&vm.rows);
        let index = vm.selected_index.min(vm.rows.len() - 1);
        let display = displays.get(index)?;
        Some(ActiveDescendant {
            key: if vm.is_grid_step {
                display.grid_id.clone()
            } else {
                display.row_id.clone()
            },
            role: Role::ListBoxOption,
            label: display.aria_label.clone(),
            description: (!display.aria_description.is_empty())
                .then(|| display.aria_description.clone()),
            position: index + 1,
            size: vm.rows.len(),
            keyshortcuts: None,
        })
    }

    pub(crate) fn focus_current_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        match self.active_step.as_ref().map(|step| &step.kind) {
            Some(StepKind::Form { .. }) => {
                if let Some(form) = self.form.clone() {
                    form.update(cx, |form, cx| form.focus_first(window, cx));
                }
            }
            Some(StepKind::VolumeMixer) => {}
            Some(StepKind::Slider(_)) => {
                window.focus(&self.root_focus, cx);
            }
            _ => {
                let handle = self.input.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
        }
    }

    fn on_form_submitted(
        &mut self,
        values: std::collections::BTreeMap<String, commandeer_core::palette::FormValue>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self
            .active_step
            .as_ref()
            .is_some_and(|step| matches!(step.kind, StepKind::Form { .. }))
        {
            return;
        }
        let vm = self.engine.submit_form(&mut self.state, values);
        self.vm = Rc::new(vm);
        self.sync_ui(window, cx);
    }

    fn on_form_cancelled(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self
            .active_step
            .as_ref()
            .is_some_and(|step| matches!(step.kind, StepKind::Form { .. }))
        {
            return;
        }
        self.apply_user_action(PaletteAction::PopStep, window, cx);
    }

    pub(crate) fn sync_icons(&mut self, cx: &mut Context<Self>) {
        if !self.visible || !self.icons.enabled() {
            return;
        }
        if self.active_step.as_ref().is_some_and(|step| {
            matches!(
                step.kind,
                StepKind::Form { .. }
                    | StepKind::VolumeMixer
                    | StepKind::Slider(_)
                    | StepKind::Input
            )
        }) {
            return;
        }
        let rows = Arc::clone(&self.vm.rows);
        let order = self.icon_request_order(&rows);
        let jobs = self.icons.take_jobs(&rows, &order);
        if jobs.is_empty() {
            return;
        }
        self.ensure_icon_worker(cx);
        self.icons.send_jobs(jobs);
    }

    fn icon_request_order(&self, rows: &[ViewModelRow]) -> Vec<usize> {
        let count = rows.len();
        if count == 0 {
            return Vec::new();
        }
        let selected = self.vm.selected_index.min(count - 1);
        let (top, visible) = if self.vm.is_grid_step {
            let columns = match self.state.current_step().map(|step| &step.kind) {
                Some(StepKind::Grid { columns }) => columns.unwrap_or(GRID_COLUMNS).max(1) as usize,
                _ => GRID_COLUMNS as usize,
            };
            let top_item = self.grid_scroll.top_item();
            let top = (top_item / columns) * columns;
            let viewport = self.grid_scroll.bounds().size.height.to_f64();
            let cell = (GRID_CELL_MIN_HEIGHT * palette_scale()) as f64;
            let visible_rows = if viewport > 0.0 && cell > 0.0 {
                (viewport / cell).ceil().max(1.0) as usize
            } else {
                2
            };
            (top.min(count), (visible_rows * columns).max(columns))
        } else {
            let state = self.list_scroll.0.borrow();
            let item_height = state
                .last_item_size
                .and_then(|size| {
                    let height = size.contents.height.to_f64() / count as f64;
                    (height > 0.0).then_some(height)
                })
                .unwrap_or((RESULT_ROW_HEIGHT * palette_scale()) as f64);
            let viewport = state
                .last_item_size
                .map(|size| size.item.height.to_f64())
                .filter(|height| *height > 0.0)
                .unwrap_or_else(|| (results_list_height(count) * palette_scale()) as f64);
            let offset = (-state.base_handle.offset().y.to_f64()).max(0.0);
            let padding = (RESULTS_LIST_PADDING_Y * palette_scale()) as f64;
            let top = ((offset - padding).max(0.0) / item_height).floor() as usize;
            let visible = ((viewport / item_height).ceil() as usize + 2).max(1);
            (top.min(count), visible)
        };
        let mut seen = vec![false; count];
        let mut order = Vec::with_capacity(count);
        let push = |index: usize, seen: &mut Vec<bool>, order: &mut Vec<usize>| {
            if index < count && !seen[index] {
                seen[index] = true;
                order.push(index);
            }
        };
        push(selected, &mut seen, &mut order);
        for index in top..(top + visible).min(count) {
            push(index, &mut seen, &mut order);
        }
        let half = visible / 2;
        let around_start = selected.saturating_sub(half);
        let around_end = (selected + half + 1).min(count);
        for index in around_start..around_end {
            push(index, &mut seen, &mut order);
        }
        for index in 0..count {
            push(index, &mut seen, &mut order);
        }
        order
    }

    fn ensure_icon_worker(&mut self, cx: &mut Context<Self>) {
        if self.icon_worker.is_some() && self.icon_task.is_some() && self.icons.has_worker() {
            return;
        }
        let (jobs_tx, jobs_rx) = async_channel::unbounded::<icons::IconJob>();
        let (results_tx, results_rx) = async_channel::unbounded::<IconResult>();
        self.icons.attach_worker(jobs_tx);
        let resolver = self.icons.resolver();
        let worker = cx.background_executor().spawn(async move {
            while let Ok(job) = jobs_rx.recv().await {
                let result = icons::resolve_job(job, &resolver);
                if results_tx.send(result).await.is_err() {
                    break;
                }
            }
        });
        self.icon_worker = Some(worker);
        let epoch = self.icons.session();
        let task = cx.spawn(async move |this, cx| {
            while let Ok(first) = results_rx.recv().await {
                let mut batch = vec![first];
                while let Ok(next) = results_rx.try_recv() {
                    batch.push(next);
                }
                let keep_going = this
                    .update(cx, |palette, cx| {
                        palette.apply_icon_results(epoch, batch, cx)
                    })
                    .unwrap_or(false);
                if !keep_going {
                    return;
                }
            }
        });
        self.icon_task = Some(task);
    }

    pub(crate) fn apply_icon_results(
        &mut self,
        epoch: u64,
        batch: Vec<IconResult>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.visible || epoch != self.icons.session() {
            perf::mark(Mark::StaleDrop, batch.len() as i64, 0);
            return false;
        }
        let count = batch.len() as i64;
        let mut used = false;
        for (key, icon) in batch {
            used |= self.icons.cache_result(&key, icon);
        }
        perf::mark(Mark::IconBatch, count, 0);
        if used {
            cx.notify();
        }
        // Results for rows the user already left were cached quietly; only
        // keys used by displayed rows may repaint the palette.
        self.sync_icons(cx);
        true
    }

    pub(crate) fn row_displays(&mut self, rows: &Arc<Vec<ViewModelRow>>) -> RowDisplays {
        if let Some((cached_rows, displays)) = &self.redraw.display_cache {
            if Arc::ptr_eq(cached_rows, rows) {
                return Rc::clone(displays);
            }
            if cached_rows.as_ref() == rows.as_ref() {
                let displays = Rc::clone(displays);
                self.redraw.display_cache = Some((Arc::clone(rows), Rc::clone(&displays)));
                return displays;
            }
        }
        let displays = row_displays(rows);
        self.redraw.display_cache = Some((Arc::clone(rows), Rc::clone(&displays)));
        displays
    }

    /// Remember the root list scroll offset while a find/folder scope is open
    /// and restore it when Escape returns to the root query.
    fn sync_root_scope_scroll(&mut self) {
        let in_scope = self.state.root_scope.is_some();
        if in_scope && self.redraw.root_scope_scroll.is_none() {
            let offset = self.list_scroll.0.borrow().base_handle.offset();
            self.redraw.root_scope_scroll = Some(offset);
        } else if !in_scope && let Some(offset) = self.redraw.root_scope_scroll.take() {
            self.list_scroll.0.borrow().base_handle.set_offset(offset);
            self.redraw.restore_scope_scroll_pending = true;
        }
    }

    pub(crate) fn scroll_gate(
        &mut self,
        vm: &ViewModel,
        viewport: f32,
        columns: Option<u32>,
    ) -> bool {
        let session = self.state.session_id.get();
        let grid = vm.is_grid_step;
        let columns = columns.unwrap_or(GRID_COLUMNS).max(1);
        let keyboard_scroll = self.redraw.keyboard_scroll;
        self.redraw.keyboard_scroll = false;
        let restore_scope_scroll = std::mem::take(&mut self.redraw.restore_scope_scroll_pending);
        let gate = &mut self.redraw.scroll;
        let rows_changed = match &gate.rows {
            Some(prev) => !(Arc::ptr_eq(prev, &vm.rows) || prev.as_ref() == vm.rows.as_ref()),
            None => true,
        };
        let selection_changed = gate.selected != vm.selected_index;
        let session_changed = !gate.valid || gate.session != session;
        let viewport_changed = !gate.valid
            || gate.viewport != viewport
            || gate.grid != grid
            || gate.columns != columns;
        let should_scroll = !restore_scope_scroll
            && (!gate.valid
                || session_changed
                || rows_changed
                || viewport_changed
                || (keyboard_scroll && selection_changed));
        gate.valid = true;
        gate.session = session;
        gate.rows = Some(Arc::clone(&vm.rows));
        gate.selected = vm.selected_index;
        gate.viewport = viewport;
        gate.grid = grid;
        gate.columns = columns;
        should_scroll
    }

    pub(crate) fn reset_scroll_gate(&mut self) {
        self.redraw.scroll = ScrollGate::default();
        self.redraw.keyboard_scroll = false;
    }

    pub(crate) fn note_keyboard_selection(&mut self) {
        self.redraw.keyboard_scroll = true;
    }

    pub(crate) fn shared_footer(&mut self, footer: &FooterViewModel) -> FooterStrings {
        fn sync(slot: &mut Option<SharedString>, value: Option<&String>) {
            match (slot.as_ref(), value) {
                (Some(existing), Some(value)) if existing.as_ref() == value => {}
                (None, None) => {}
                (_, Some(value)) => *slot = Some(SharedString::from(value.as_str())),
                (_, None) => *slot = None,
            }
        }
        sync(
            &mut self.redraw.footer.selected_icon,
            footer.selected_icon.as_ref(),
        );
        sync(
            &mut self.redraw.footer.primary_action,
            footer.primary_action.as_ref(),
        );
        sync(
            &mut self.redraw.footer.navigation_title,
            footer.navigation_title.as_ref(),
        );
        sync(
            &mut self.redraw.footer.navigation_icon,
            footer.navigation_icon.as_ref(),
        );
        self.redraw.footer.clone()
    }

    fn apply_loaded_detail(
        &mut self,
        key: &detail::DetailCacheKey,
        stamp: Option<detail::FileStamp>,
        content: DetailContent,
    ) {
        self.detail_cache
            .insert(key.clone(), stamp, content.clone());
        self.detail = content;
        self.detail_item_id = Some(key.item_id.clone());
    }

    /// Resolve the opening selection's detail pane before the first layout
    /// snapshot. A warm cache entry (same item id + path, validated with
    /// `std::fs::metadata` size+mtime only) is used without calling the loader.
    /// On a miss the loader runs on a helper thread off the UI thread; the
    /// prepared open waits at most [`DETAIL_PRELOAD_BUDGET`] and otherwise
    /// reveals immediately while the normal late result lands afterwards.
    pub(crate) fn preload_detail_for_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self
            .vm
            .detail_visible
            .then(|| self.vm.selected_item.clone())
            .flatten()
        else {
            return;
        };
        let key = detail::DetailCacheKey::for_item(&item);
        self.detail_item_id = Some(key.item_id.clone());
        self.detail_generation = self.detail_generation.wrapping_add(1);
        self.detail_task = None;
        let generation = self.detail_generation;
        if let Some(content) = self.detail_cache.get(&key) {
            self.detail = content;
            return;
        }
        self.detail = detail::base_content(&item);

        let fallback_item = item.clone();
        let loader = Arc::clone(&self.detail_loader);
        let path = key.path.clone();
        let slot: DetailSlot = Arc::new(Mutex::new(None));
        let (ready_tx, ready_rx) = mpsc::sync_channel::<()>(1);
        let (late_tx, late_rx) = async_channel::bounded::<()>(1);
        let thread_slot = Arc::clone(&slot);
        let spawned = std::thread::Builder::new()
            .name("commandeer-detail-preload".into())
            .spawn(move || {
                let content = loader(item);
                let stamp = path.as_deref().and_then(detail::FileStamp::read);
                if let Ok(mut slot) = thread_slot.lock() {
                    *slot = Some((content, stamp));
                }
                let _ = ready_tx.send(());
                let _ = late_tx.try_send(());
            });
        if spawned.is_err() {
            self.start_async_detail_load(fallback_item, key, generation, window, cx);
            return;
        }

        match ready_rx.recv_timeout(DETAIL_PRELOAD_BUDGET) {
            Ok(()) => {
                let loaded = slot.lock().ok().and_then(|mut slot| slot.take());
                if let Some((content, stamp)) = loaded {
                    self.apply_loaded_detail(&key, stamp, content);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let slot = Arc::clone(&slot);
                let task = cx.spawn_in(window, async move |this, cx| {
                    if late_rx.recv().await.is_err() {
                        return;
                    }
                    let loaded = slot.lock().ok().and_then(|mut slot| slot.take());
                    let Some((content, stamp)) = loaded else {
                        return;
                    };
                    let _ = this.update_in(cx, |palette, window, cx| {
                        if palette.detail_generation != generation {
                            perf::mark(Mark::StaleDrop, 1, 0);
                            return;
                        }
                        palette.apply_loaded_detail(&key, stamp, content);
                        palette.sync_window_height(window, cx);
                        cx.notify();
                    });
                });
                self.detail_task = Some(task);
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {}
        }
    }

    fn start_async_detail_load(
        &mut self,
        item: PaletteItem,
        key: detail::DetailCacheKey,
        generation: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let loader = Arc::clone(&self.detail_loader);
        let path = key.path.clone();
        let worker = cx.background_executor().spawn(async move {
            let content = loader(item);
            let stamp = path.as_deref().and_then(detail::FileStamp::read);
            (content, stamp)
        });
        let task = cx.spawn_in(window, async move |this, cx| {
            let (content, stamp) = worker.await;
            let _ = this.update_in(cx, |palette, window, cx| {
                if palette.detail_generation != generation {
                    perf::mark(Mark::StaleDrop, 1, 0);
                    return;
                }
                palette.apply_loaded_detail(&key, stamp, content);
                palette.sync_window_height(window, cx);
                cx.notify();
            });
        });
        self.detail_task = Some(task);
    }

    fn sync_detail(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current_id = if self.vm.detail_visible {
            self.vm.selected_item.as_ref().map(|item| item.id.as_str())
        } else {
            None
        };
        let Some(id) = current_id else {
            if self.detail_item_id.is_some() || self.detail.has_content() {
                self.detail_item_id = None;
                self.detail_generation = self.detail_generation.wrapping_add(1);
                self.detail_task = None;
                self.detail = DetailContent::default();
            }
            return;
        };
        if self.detail_item_id.as_deref() == Some(id) {
            return;
        }
        let Some(item) = self.vm.selected_item.clone() else {
            return;
        };
        let key = detail::DetailCacheKey::for_item(&item);
        self.detail_item_id = Some(id.to_owned());
        self.detail_generation = self.detail_generation.wrapping_add(1);
        let generation = self.detail_generation;
        self.detail = detail::base_content(&item);
        self.start_async_detail_load(item, key, generation, window, cx);
    }
}
