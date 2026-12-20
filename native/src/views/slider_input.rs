//! Reference `SliderInput` from `SearchInput.tsx`.

use std::{cell::RefCell, rc::Rc};

use gpui::{
    AnyElement, Bounds, CursorStyle, MouseButton, Orientation, Pixels, Role, SharedString, div,
    prelude::*, relative,
};

use crate::views::layout::scaled_px as px;
use crate::{
    theme::{FONT_FAMILY, PaletteTheme},
    views::{icons::icon, layout::SLIDER_HEIGHT},
};

pub type SliderChangeCallback = Rc<dyn Fn(f64, &mut gpui::Window, &mut gpui::App)>;

pub fn format_slider_value(value: f64) -> String {
    if !value.is_finite() {
        return "0".into();
    }
    if (value - value.round()).abs() < 1e-9 {
        format!("{}", value.round() as i64)
    } else {
        let mut text = format!("{value:.6}");
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
        text
    }
}

pub fn snap_slider_value(value: f64, min: f64, max: f64, step: f64) -> f64 {
    if step <= 0. || !step.is_finite() {
        return value.clamp(min, max);
    }
    let steps = ((value - min) / step).round();
    (min + steps * step).clamp(min, max)
}

/// Default-styled slider header (no keyboard focus chrome: the palette root
/// owns the keyboard binding for slider steps).
pub fn slider_input(
    theme: &PaletteTheme,
    label: SharedString,
    value: f64,
    min: f64,
    max: f64,
    step: f64,
    icon_name: &str,
    on_change: SliderChangeCallback,
    bottom_border: bool,
) -> AnyElement {
    let percent = if max > min {
        ((value - min) / (max - min)).clamp(0., 1.) as f32
    } else {
        0.
    };
    let track_bounds: Rc<RefCell<Option<Bounds<Pixels>>>> = Rc::new(RefCell::new(None));
    let bounds_for_prepaint = track_bounds.clone();
    let bounds_for_down = track_bounds.clone();
    let bounds_for_move = track_bounds.clone();
    let change_for_down = on_change.clone();
    let change_for_move = on_change;

    let value_from_position = move |x: Pixels| -> f64 {
        let Some(bounds) = *bounds_for_down.borrow() else {
            return value;
        };
        let width = bounds.size.width.as_f32().max(1.);
        let fraction = ((x - bounds.left()).as_f32() / width).clamp(0., 1.) as f64;
        snap_slider_value(min + fraction * (max - min), min, max, step)
    };

    let track = div()
        .id("palette-slider-track")
        .debug_selector(|| "palette-slider-track".into())
        .role(Role::Slider)
        .aria_label(label)
        .aria_numeric_value(value)
        .aria_min_numeric_value(min)
        .aria_max_numeric_value(max)
        .aria_numeric_value_step(step)
        .aria_orientation(Orientation::Horizontal)
        .relative()
        .flex_1()
        .h(px(4.))
        .cursor(CursorStyle::PointingHand)
        .child(
            div()
                .absolute()
                .left(px(0.))
                .right(px(0.))
                .top(px(0.))
                .bottom(px(0.))
                .rounded(px(2.))
                .bg(theme.divider),
        )
        .child(
            div()
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .bottom(px(0.))
                .w(relative(percent))
                .rounded(px(2.))
                .bg(theme.accent),
        )
        .child(
            gpui::canvas(
                move |bounds, _, _| {
                    *bounds_for_prepaint.borrow_mut() = Some(bounds);
                },
                |_bounds, _, _, _| {},
            )
            .absolute()
            .left(px(0.))
            .top(px(0.))
            .size_full(),
        )
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            let next = value_from_position(event.position.x);
            if (next - value).abs() > f64::EPSILON {
                change_for_down(next, window, cx);
            }
        })
        .on_mouse_move(move |event, window, cx| {
            if event.pressed_button != Some(MouseButton::Left) {
                return;
            }
            let Some(bounds) = *bounds_for_move.borrow() else {
                return;
            };
            let width = bounds.size.width.as_f32().max(1.);
            let fraction =
                ((event.position.x - bounds.left()).as_f32() / width).clamp(0., 1.) as f64;
            let next = snap_slider_value(min + fraction * (max - min), min, max, step);
            if (next - value).abs() > f64::EPSILON {
                change_for_move(next, window, cx);
            }
        });

    let mut shell = div()
        .debug_selector(|| "palette-slider-bar".into())
        .flex()
        .items_center()
        .flex_shrink_0()
        .w_full()
        .h(px(SLIDER_HEIGHT))
        .gap(px(10.))
        .px(px(14.))
        .py(px(8.));
    if bottom_border {
        // Fixed border-box height keeps this divider inside SLIDER_HEIGHT.
        shell = shell.border_b_1().border_color(theme.divider);
    }
    shell
        .child(icon(
            icon_name,
            crate::views::layout::SEARCH_ICON_SIZE,
            theme.muted,
        ))
        .child(track)
        .child(
            div()
                .min_w(px(40.))
                .text_right()
                .font_family(FONT_FAMILY)
                .text_size(px(14.))
                .line_height(px(crate::views::layout::ui_normal_line(14.)))
                .text_color(theme.foreground)
                .child(format!("{}%", format_slider_value(value))),
        )
        .into_any_element()
}
