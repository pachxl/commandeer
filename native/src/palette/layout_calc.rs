//! Layout snapshot + window resize integration for the palette window.
//! Geometry is computed once per change into an immutable snapshot used by both
//! sizing and painting; the pure controller in `resize.rs` owns the policy.

use std::{rc::Rc, time::Instant};

use commandeer_core::{
    palette::{StepId, StepInstanceId, StepKind},
    perf::{self, Mark},
};
use gpui::{App, Context, Window};

use crate::{
    palette::{
        Palette,
        resize::{LogicalSize, PhysicalBounds, ResizeDecision, ResizeOutcome, ResizeToken},
    },
    shell,
    views::{
        detail_pane::detail_pane_height,
        layout::{
            self, BASE_WIDTH, FormLayout, GRID_COLUMNS, HeaderLayout, PaletteLayout, ResultsLayout,
            content_height, grid_cell_height, palette_scale,
        },
    },
};

pub(crate) const SHRINK_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(100);

pub(crate) fn set_scale(scale: f64) -> f64 {
    let clamped = shell::clamp_palette_scale(scale);
    layout::set_palette_scale(clamped as f32);
    clamped
}

/// One immutable layout snapshot per geometry revision. `render` reads only
/// this snapshot; sizing computes it once and feeds the resize controller.
#[derive(Clone)]
pub(crate) struct LayoutSnapshot {
    pub(crate) layout: Rc<PaletteLayout>,
    mixer_height: f32,
    pub(crate) window_height: i32,
    pub(crate) scale: f64,
    pub(crate) step: Option<(StepId, StepInstanceId)>,
    pub(crate) holding: bool,
}

impl LayoutSnapshot {
    pub(crate) fn empty() -> Self {
        Self {
            layout: Rc::new(PaletteLayout::default()),
            mixer_height: 0.0,
            window_height: 0,
            scale: 1.0,
            step: None,
            holding: false,
        }
    }

    pub(crate) fn results_height(&self) -> f32 {
        self.layout.results.height()
    }

    pub(crate) fn mixer_height(&self) -> f32 {
        self.mixer_height
    }
}

impl Palette {
    fn build_palette_layout(&self) -> PaletteLayout {
        let vm = &self.vm;
        let header = if vm.is_slider_step && vm.slider.is_some() {
            HeaderLayout::Slider
        } else if vm.is_form_step || vm.is_volume_mixer_step {
            HeaderLayout::None
        } else {
            HeaderLayout::Search {
                preview_has_sublabel: vm
                    .live_preview
                    .as_ref()
                    .and_then(|preview| preview.sublabel.as_ref())
                    .is_some(),
            }
        };
        let detail_height = if vm.detail_visible && self.detail.has_content() {
            detail_pane_height(&self.detail, BASE_WIDTH)
        } else {
            0.0
        };
        let show_results = !vm.is_input_step
            && !vm.is_slider_step
            && !vm.is_form_step
            && !vm.is_volume_mixer_step
            && !vm.rows.is_empty();
        let results = if show_results {
            if vm.is_grid_step {
                let columns = match self.state.current_step().map(|step| &step.kind) {
                    Some(StepKind::Grid { columns }) => columns.unwrap_or(GRID_COLUMNS).max(1),
                    _ => GRID_COLUMNS,
                };
                let cell_heights = vm
                    .rows
                    .iter()
                    .map(|row| {
                        let item = &row.item;
                        let has_icon = !item.icon.is_empty()
                            || item.icon.starts_with("data:")
                            || item.icon_path.is_some();
                        let lines = approx_label_lines(&item.label);
                        grid_cell_height(has_icon, item.sublabel.is_some(), lines)
                    })
                    .collect();
                ResultsLayout::Grid {
                    columns,
                    cell_heights,
                    detail_height,
                }
            } else {
                ResultsLayout::List {
                    item_count: vm.rows.len(),
                    detail_height,
                }
            }
        } else {
            ResultsLayout::None
        };
        let form = if vm.is_form_step {
            match self.state.current_step().map(|step| &step.kind) {
                Some(StepKind::Form {
                    fields,
                    submit_label,
                    ..
                }) => Some(FormLayout {
                    fields: fields.clone(),
                    submit_label: submit_label.clone(),
                }),
                _ => None,
            }
        } else {
            None
        };
        PaletteLayout {
            header,
            show_error: vm.error.is_some(),
            show_breadcrumb: !vm.breadcrumb.is_empty(),
            show_loading_state: vm.loading.is_some(),
            show_empty_state: vm.empty.is_some(),
            results,
            form,
            show_footer: true,
        }
    }

    fn compute_layout_snapshot(&self, cx: &App) -> LayoutSnapshot {
        let layout = self.build_palette_layout();
        let usage_height = self.usage_panels.read(cx).height();
        let mixer_height = if self.vm.is_volume_mixer_step {
            self.mixer.read(cx).height()
        } else {
            0.0
        };
        let unscaled = content_height(&layout) + usage_height + mixer_height;
        let height = (unscaled * palette_scale()).ceil().max(1.0) as i32;
        let step = self
            .state
            .current_step()
            .zip(self.state.current_step_instance())
            .map(|(step, instance)| (step.id.clone(), instance));
        perf::mark(Mark::Layout, i64::from(height), 0);
        LayoutSnapshot {
            layout: Rc::new(layout),
            mixer_height,
            window_height: height,
            scale: self.scale,
            step,
            holding: false,
        }
    }

    fn window_dpi(&self, window: &Window) -> u32 {
        if self.os_shell && self.window_id != 0 {
            shell::dpi_for_window(self.window_id)
        } else {
            (f64::from(window.scale_factor()) * 96.0).round().max(96.0) as u32
        }
    }

    fn physical_window_bounds(&self, window: &Window) -> Option<PhysicalBounds> {
        if self.os_shell && self.window_id != 0 {
            return shell::physical_bounds(window);
        }
        let bounds = window.bounds();
        let scale = f64::from(window.scale_factor());
        Some(PhysicalBounds {
            x: (f64::from(bounds.origin.x.as_f32()) * scale).round() as i32,
            y: (f64::from(bounds.origin.y.as_f32()) * scale).round() as i32,
            width: (f64::from(bounds.size.width.as_f32()) * scale).round() as i32,
            height: (f64::from(bounds.size.height.as_f32()) * scale).round() as i32,
            monitor: 0,
        })
    }

    fn ensure_form_observer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.form.as_ref().map(|form| form.entity_id());
        let observed = self
            .form_observer
            .as_ref()
            .map(|(form, _)| form.entity_id());
        if current == observed {
            return;
        }
        self.form_observer = None;
        if let Some(form) = self.form.clone() {
            let subscription = cx.observe_in(&form, window, |this, _, window, cx| {
                this.on_child_layout_changed(window, cx);
            });
            self.form_observer = Some((form, subscription));
        }
    }

    /// Recompute the layout snapshot and apply the resize policy. Returns
    /// `true` when the desired content height changed.
    pub(crate) fn sync_window_height(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.ensure_form_observer(window, cx);
        let snapshot = self.compute_layout_snapshot(cx);
        let desired_changed = snapshot.window_height != self.geometry.window_height;
        let step_changed = snapshot.step != self.geometry.step;
        let scale_changed = (snapshot.scale - self.geometry.scale).abs() > 1e-9;
        let target_logical = LogicalSize {
            width: shell::width_for_scale(snapshot.scale),
            height: snapshot.window_height,
        };
        let target_height = snapshot.window_height;
        let dpi = self.window_dpi(window);
        let now = cx.background_executor().now();
        self.runtime.set_height(target_height);
        self.runtime.set_scale(self.scale);
        self.geometry = Rc::new(snapshot);
        if !self.visible {
            let _ = self.resize.scale_dpi_changed(target_logical, dpi, now);
            return desired_changed;
        }
        let decision = if scale_changed || dpi != self.resize.dpi() {
            self.resize.scale_dpi_changed(target_logical, dpi, now)
        } else if step_changed {
            self.resize.step_changed(target_logical, now)
        } else {
            self.resize.set_target(target_logical, now)
        };
        if desired_changed
            && matches!(decision, ResizeDecision::Nothing)
            && self.resize.is_visible()
            && self.resize.confirmed_bounds().is_some()
        {
            perf::mark(Mark::ResizeSkip, 0, 0);
        }
        self.drive_resize(decision, window, cx);
        desired_changed
    }

    pub(crate) fn install_resize_observer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let subscription = cx.observe_window_bounds(window, |this, window, cx| {
            this.on_window_bounds_changed(window, cx);
        });
        self.subscriptions.push(subscription);
    }

    pub(crate) fn show_palette_geometry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dpi = self.window_dpi(window);
        let bounds = self.physical_window_bounds(window);
        let now = cx.background_executor().now();
        let decision = self.resize.shown(bounds, dpi, now);
        self.drive_resize(decision, window, cx);
    }

    fn on_window_bounds_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        let dpi = self.window_dpi(window);
        let Some(bounds) = self.physical_window_bounds(window) else {
            return;
        };
        let now = cx.background_executor().now();
        let was_holding = self.geometry.holding;
        let decision = self.resize.external_resize(bounds, dpi, now);
        self.drive_resize(decision, window, cx);
        if self.geometry.holding != was_holding {
            cx.notify();
        }
    }

    pub(crate) fn request_paint(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.visible || self.paint_request_queued {
            return;
        }
        self.paint_request_queued = true;
        perf::mark(Mark::PaintRequest, 0, 0);
        if self.os_shell && self.window_id != 0 {
            shell::request_paint(self.window_id);
        }
        let weak = cx.weak_entity();
        window.defer(cx, move |_, cx| {
            if let Some(palette) = weak.upgrade() {
                palette.update(cx, |palette, _| palette.paint_request_queued = false);
            }
        });
    }

    pub(crate) fn drive_resize(
        &mut self,
        mut decision: ResizeDecision,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        loop {
            match decision {
                ResizeDecision::Nothing => {
                    self.update_geometry_holding();
                    break;
                }
                ResizeDecision::WaitUntil { deadline, token } => {
                    self.update_geometry_holding();
                    self.ensure_resize_timer(deadline, token, window, cx);
                    break;
                }
                ResizeDecision::ApplyNow(target) => {
                    perf::mark(
                        Mark::ResizeRequest,
                        i64::from(self.resize.desired_logical().height),
                        0,
                    );
                    let outcome = self.resizer.resize(target);
                    match outcome {
                        ResizeOutcome::Applied(bounds) => perf::mark(
                            Mark::ResizeWrite,
                            i64::from(bounds.width),
                            i64::from(bounds.height),
                        ),
                        ResizeOutcome::Unchanged => perf::mark(Mark::ResizeSkip, 0, 0),
                        ResizeOutcome::Failed => {}
                    }
                    let native_write = self.os_shell
                        && self.window_id != 0
                        && matches!(outcome, ResizeOutcome::Applied(_));
                    let resized = matches!(outcome, ResizeOutcome::Applied(_));
                    let now = cx.background_executor().now();
                    decision = self.resize.apply_result(target, outcome, now);
                    if native_write {
                        // The resize callback cannot reach GPUI during this update.
                        window.defer(cx, |window, cx| window.bounds_changed(cx));
                    }
                    if resized {
                        self.request_paint(window, cx);
                    }
                    self.update_geometry_holding();
                }
            }
        }
    }

    fn ensure_resize_timer(
        &mut self,
        deadline: Instant,
        token: ResizeToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.resize_task_token == Some(token) && self.resize_task.is_some() {
            return;
        }
        let delay = deadline.saturating_duration_since(cx.background_executor().now());
        let timer = cx.background_executor().timer(delay);
        let task = cx.spawn_in(window, async move |this, cx| {
            timer.await;
            let _ = this.update_in(cx, |palette, window, cx| {
                palette.resize_task_token = None;
                if !palette.resize.token_is_current(token) {
                    perf::mark(Mark::StaleDrop, 0, 0);
                    return;
                }
                let now = cx.background_executor().now();
                let decision = palette.resize.deadline_reached(token, now);
                palette.drive_resize(decision, window, cx);
                cx.notify();
            });
        });
        self.resize_task = Some(task);
        self.resize_task_token = Some(token);
    }

    fn update_geometry_holding(&mut self) {
        let holding = self.resize.is_holding();
        if self.geometry.holding == holding {
            return;
        }
        let mut next = (*self.geometry).clone();
        next.holding = holding;
        self.geometry = Rc::new(next);
    }
}

fn approx_label_lines(label: &str) -> usize {
    let chars = label.chars().count();
    chars.div_ceil(20).clamp(1, 2)
}
