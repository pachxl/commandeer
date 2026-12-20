//! Reference `StepBreadcrumb.tsx` Default header strip.

use gpui::{AnyElement, div, prelude::*};

use crate::views::layout::scaled_px as px;
use crate::{
    theme::{FONT_FAMILY, PaletteTheme},
    views::layout::{BREADCRUMB_HEIGHT, ui_normal_line},
};

/// `steps` is the step label stack; the last entry is the active accent label.
pub fn breadcrumb(theme: &PaletteTheme, steps: &[String]) -> AnyElement {
    let mut row = div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .w_full()
        .h(px(BREADCRUMB_HEIGHT))
        .gap(px(4.))
        .px(px(14.))
        .pt(px(2.))
        .pb(px(4.))
        .bg(theme.surface_muted)
        .font_family(FONT_FAMILY)
        .text_size(px(11.))
        .line_height(px(ui_normal_line(11.)));
    let last = steps.len().saturating_sub(1);
    for (index, label) in steps.iter().enumerate() {
        let mut item = div().flex().items_center().gap(px(4.));
        if index > 0 {
            item = item.child(
                div()
                    .text_size(px(11.))
                    .line_height(px(ui_normal_line(11.)))
                    .text_color(theme.muted)
                    .child("›"),
            );
        }
        item = item.child(
            div()
                .text_size(px(11.))
                .line_height(px(ui_normal_line(11.)))
                .text_color(if index == last {
                    theme.accent
                } else {
                    theme.muted
                })
                .child(label.clone()),
        );
        row = row.child(item);
    }
    row.into_any_element()
}
