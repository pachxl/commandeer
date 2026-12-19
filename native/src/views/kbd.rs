//! Reference keyboard hint (`kbd`) styling shared by footer and action panel.

use gpui::{AnyElement, Rgba, div, prelude::*, px};

use crate::theme::{FONT_FAMILY_MONO, PaletteTheme};

pub fn kbd(theme: &PaletteTheme, label: impl Into<String>) -> AnyElement {
    kbd_styled(theme, label.into(), theme.kbd_bg, theme.kbd_fg)
}

pub fn kbd_styled(
    theme: &PaletteTheme,
    label: String,
    background: Rgba,
    color: Rgba,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .font_family(FONT_FAMILY_MONO)
        .text_size(px(10.))
        .line_height(px(10. * 1.1708984))
        .px(px(5.))
        .py(px(1.))
        .rounded(px(3.))
        .bg(background)
        .border_1()
        .border_color(theme.kbd_border)
        .text_color(color)
        .child(label)
        .into_any_element()
}
