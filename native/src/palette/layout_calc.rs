//! Pure layout model + Windows resize policy for the palette window. Content
//! height comes from the view-model/layout model; the window grows immediately,
//! shrinks after a 100 ms settle debounce, and width/scale changes apply at once.

use std::time::Duration;

use commandeer_core::{
    palette::StepKind,
    perf::{self, Mark},
};
use gpui::{App, Context, Window};

use crate::{
    palette::Palette,
    shell,
    views::{
        detail_pane::detail_pane_height,
        layout::{
            self, BASE_WIDTH, FormLayout, GRID_COLUMNS, HeaderLayout, PaletteLayout, ResultsLayout,
            content_height, grid_cell_height, palette_scale,
        },
    },
};

pub(crate) const SHRINK_DEBOUNCE: Duration = Duration::from_millis(100);

pub(crate) fn set_scale(scale: f64) -> f64 {
    let clamped = shell::clamp_palette_scale(scale);
    layout::set_palette_scale(clamped as f32);
    clamped
}

impl Palette {
    pub(crate) fn compute_palette_layout(&self, _cx: &App) -> PaletteLayout {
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

    pub(crate) fn compute_window_height(&self, cx: &App) -> i32 {
        let layout = self.compute_palette_layout(cx);
        let usage_height = self.usage_panels.read(cx).height();
        let mixer_height = if self.vm.is_volume_mixer_step {
            self.mixer.read(cx).height()
        } else {
            0.0
        };
        let unscaled = content_height(&layout) + usage_height + mixer_height;
        let height = (unscaled * palette_scale()).ceil().max(1.0) as i32;
        perf::mark(Mark::Layout, i64::from(height), 0);
        height
    }

    /// Recompute the target height and apply the Windows resize policy.
    /// Returns `true` when the desired content height changed.
    pub(crate) fn sync_window_height(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let target = self.compute_window_height(cx);
        let desired_changed = target != self.desired_height;
        self.desired_height = target;
        self.runtime.set_height(target);
        self.runtime.set_scale(self.scale);
        let scale = self.scale;
        if !self.visible {
            self.layout_height = target;
            self.applied_scale = scale;
            return desired_changed;
        }
        if (scale - self.applied_scale).abs() > 1e-9 {
            self.resize_generation = self.resize_generation.wrapping_add(1);
            self.resize_task = None;
            self.layout_height = target;
            self.applied_scale = scale;
            self.apply_resize(window, cx, target, scale);
            return true;
        }
        if target == self.layout_height {
            if self.resize_task.is_some() {
                self.resize_generation = self.resize_generation.wrapping_add(1);
                self.resize_task = None;
            }
            return desired_changed;
        }
        if target > self.layout_height {
            self.resize_generation = self.resize_generation.wrapping_add(1);
            self.resize_task = None;
            self.layout_height = target;
            self.applied_scale = scale;
            self.apply_resize(window, cx, target, scale);
            return true;
        }
        // Shrink: wait for the layout to settle before moving the bottom edge.
        let generation = self.resize_generation.wrapping_add(1);
        self.resize_generation = generation;
        let timer = cx.background_executor().timer(SHRINK_DEBOUNCE);
        let task = cx.spawn_in(window, async move |this, cx| {
            timer.await;
            let _ = this.update_in(cx, |palette, window, cx| {
                if palette.resize_generation != generation {
                    return;
                }
                if !palette.visible || palette.desired_height != target {
                    return;
                }
                palette.layout_height = target;
                palette.applied_scale = scale;
                palette.runtime.set_height(target);
                palette.apply_resize(window, cx, target, scale);
            });
        });
        self.resize_task = Some(task);
        desired_changed
    }

    fn apply_resize(&self, window: &mut Window, cx: &mut App, target: i32, scale: f64) {
        perf::mark(Mark::ResizeRequest, i64::from(target), 0);
        if !self.os_shell {
            return;
        }
        if let Err(error) = shell::resize_height_scaled(window, target, scale) {
            eprintln!("Palette resize: {error:#}");
        }
        // The resize callback cannot reach GPUI during this update.
        window.defer(cx, |window, cx| window.bounds_changed(cx));
    }
}

fn approx_label_lines(label: &str) -> usize {
    let chars = label.chars().count();
    chars.div_ceil(20).clamp(1, 2)
}
