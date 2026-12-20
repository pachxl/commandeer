//! Reference `PaletteStatePanel.tsx` (loading / empty / error).

use std::time::Duration;

use gpui::{AnyElement, FontWeight, Role, SharedString, div, prelude::*};

use crate::views::layout::scaled_px as px;
use crate::{
    theme::{FONT_FAMILY, PaletteTheme},
    views::{
        a11y::polite_live_region, icons::icon, icons::spinning_icon, layout::STATE_PANEL_HEIGHT,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateKind {
    Loading,
    Empty,
    Error,
}

pub fn state_panel(
    theme: &PaletteTheme,
    kind: StateKind,
    title: &str,
    message: Option<&str>,
    a11y_active: bool,
    bottom_border: bool,
) -> AnyElement {
    let title = SharedString::from(title);
    let message = message.map(SharedString::from);
    let icon_name = match kind {
        StateKind::Loading => "refresh",
        StateKind::Error => "x",
        StateKind::Empty => "search",
    };
    let color = if kind == StateKind::Error {
        theme.danger
    } else {
        theme.muted
    };
    let icon_element = match kind {
        StateKind::Loading => spinning_icon(icon_name, 18., color, Duration::from_millis(800)),
        _ => icon(icon_name, 18., color),
    };
    let mut text_column = div().flex().flex_col().gap(px(3.)).min_w(px(0.)).child(
        div()
            .font_family(FONT_FAMILY)
            .text_size(px(13.))
            .line_height(px(crate::views::layout::ui_normal_line(13.)))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(if kind == StateKind::Error {
                color
            } else {
                theme.foreground
            })
            .child(title.clone()),
    );
    if let Some(message) = &message {
        text_column = text_column.child(
            div()
                .font_family(FONT_FAMILY)
                .text_size(px(11.))
                .line_height(px(11. * 1.4))
                .text_color(theme.muted)
                .child(message.clone()),
        );
    }
    let panel = div()
        .id("palette-state-panel")
        .debug_selector(|| "palette-state-panel".into())
        .role(if kind == StateKind::Error {
            Role::Alert
        } else {
            Role::Status
        })
        .aria_label(title)
        .when_some(message, |panel, message| {
            panel.aria_description(message.clone())
        })
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .w_full()
        .min_h(px(STATE_PANEL_HEIGHT))
        .h(px(STATE_PANEL_HEIGHT))
        .gap(px(11.))
        .px(px(20.))
        .py(px(18.))
        .text_color(color);
    let panel = if bottom_border {
        // Fixed border-box height keeps this divider inside STATE_PANEL_HEIGHT.
        panel.border_b_1().border_color(theme.divider)
    } else {
        panel
    };
    let panel = panel
        .child(div().flex().flex_shrink_0().child(icon_element))
        .child(text_column);
    polite_live_region(panel, a11y_active).into_any_element()
}
