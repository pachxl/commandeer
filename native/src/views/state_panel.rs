//! Reference `PaletteStatePanel.tsx` (loading / empty / error).

use std::time::Duration;

use gpui::{AnyElement, FontWeight, Role, div, prelude::*, px};

use crate::{
    theme::{FONT_FAMILY, PaletteTheme},
    views::{icons::icon, icons::spinning_icon, layout::STATE_PANEL_HEIGHT},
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
) -> AnyElement {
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
            .child(title.to_owned()),
    );
    if let Some(message) = message {
        text_column = text_column.child(
            div()
                .font_family(FONT_FAMILY)
                .text_size(px(11.))
                .line_height(px(11. * 1.4))
                .text_color(theme.muted)
                .child(message.to_owned()),
        );
    }
    div()
        .id("palette-state-panel")
        .role(if kind == StateKind::Error {
            Role::Alert
        } else {
            Role::Status
        })
        .aria_label(title.to_owned())
        .flex()
        .items_center()
        .justify_center()
        .w_full()
        .min_h(px(STATE_PANEL_HEIGHT))
        .h(px(STATE_PANEL_HEIGHT))
        .gap(px(11.))
        .px(px(20.))
        .py(px(18.))
        .text_color(color)
        .border_b_1()
        .border_color(theme.divider)
        .child(div().flex().flex_shrink_0().child(icon_element))
        .child(text_column)
        .into_any_element()
}

/// Wrapper matching Palette.tsx's error `PaletteStatePanel`.
pub fn error_panel(theme: &PaletteTheme, error: &str) -> AnyElement {
    state_panel(theme, StateKind::Error, "Something went wrong", Some(error))
}

pub fn loading_panel(theme: &PaletteTheme, title: &str) -> AnyElement {
    state_panel(
        theme,
        StateKind::Loading,
        title,
        Some("This may take a moment on the first load."),
    )
}

pub fn empty_panel(theme: &PaletteTheme, title: &str, message: &str) -> AnyElement {
    state_panel(theme, StateKind::Empty, title, Some(message))
}
