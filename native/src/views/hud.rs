//! Reference `HudOverlay.tsx` Default HUD pill.

use gpui::{AnyElement, BoxShadow, Role, SharedString, div, prelude::*, rgba};

use crate::views::layout::scaled_px as px;
use crate::{
    theme::{FONT_FAMILY, PaletteTheme},
    views::{
        a11y::polite_live_region,
        icons::{has_icon, icon},
        layout::ui_normal_line,
    },
};

pub fn hud(
    theme: &PaletteTheme,
    message: &str,
    icon_name: Option<&str>,
    a11y_active: bool,
) -> AnyElement {
    let text = SharedString::from(message);
    let mut pill = div()
        .id("palette-hud-message")
        .role(Role::Status)
        .aria_label(text.clone())
        .flex()
        .items_center()
        .gap(px(10.))
        .px(px(22.))
        .py(px(14.))
        .rounded(px(12.))
        .bg(theme.opaque_elevated())
        .border_1()
        .border_color(theme.divider)
        .shadow(vec![
            BoxShadow::new(px(0.), px(8.), rgba(0x00000059).into()).blur_radius(px(30.)),
        ])
        .font_family(FONT_FAMILY)
        .text_size(px(15.))
        .line_height(px(ui_normal_line(15.)))
        .text_color(theme.foreground);
    if let Some(icon_name) = icon_name.filter(|name| has_icon(name)) {
        pill = pill.child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .size(px(20.))
                .text_color(theme.success)
                .child(icon(icon_name, 18., theme.success)),
        );
    }
    pill = pill.child(text);
    div()
        .id("palette-hud")
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .right(px(0.))
        .bottom(px(0.))
        .flex()
        .items_center()
        .justify_center()
        .bg(theme.overlay_backdrop())
        .child(polite_live_region(pill, a11y_active))
        .into_any_element()
}
