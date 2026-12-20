//! Reference `Footer.tsx` Default footer.

use std::rc::Rc;

use gpui::{AnyElement, CursorStyle, Role, SharedString, div, prelude::*};

use crate::theme::font_family_mono;
use crate::views::layout::scaled_px as px;
use crate::{
    theme::{FONT_FAMILY, PaletteTheme},
    views::{
        icons::{has_icon, icon},
        kbd::kbd,
        layout::{FOOTER_HEIGHT, mono_normal_line, ui_normal_line},
    },
};

pub type ActionCallback = Rc<dyn Fn(&mut gpui::Window, &mut gpui::App)>;

#[derive(Clone, Debug, Default)]
pub struct FooterNavigation {
    pub title: SharedString,
    pub icon: Option<SharedString>,
}

#[derive(Clone, Default)]
pub struct FooterProps {
    /// `selectedItem?.icon` from the reference footer.
    pub selected_icon: Option<SharedString>,
    pub primary_action: Option<SharedString>,
    /// Optional "Actions Ctrl+K" hint used by the Tauri palette; the reference
    /// React Footer itself does not render this button.
    pub actions_hint: bool,
    pub settings_visible: bool,
    pub on_open_settings: Option<ActionCallback>,
    pub mixer_visible: bool,
    pub on_open_mixer: Option<ActionCallback>,
    pub game_mode_enabled: bool,
    pub on_toggle_game_mode: Option<ActionCallback>,
    pub navigation: Option<FooterNavigation>,
}

/// Default `--footer-nav-display: none`; the navigation group is kept in the
/// API for step hosts but not painted in Default style.
pub const FOOTER_SHOWS_NAVIGATION: bool = false;

fn footer_button(
    theme: &PaletteTheme,
    id: &'static str,
    title: &'static str,
    icon_name: &'static str,
    label: &'static str,
    kbd_label: Option<&'static str>,
    color: gpui::Rgba,
    hover_color: gpui::Rgba,
    on_click: ActionCallback,
) -> AnyElement {
    let mut button = div()
        .id(id)
        .role(Role::Button)
        .aria_label(title)
        .flex()
        .items_center()
        .flex_shrink_0()
        .gap(px(4.))
        .px(px(8.))
        .py(px(2.))
        .rounded(px(4.))
        .cursor(CursorStyle::PointingHand)
        .debug_selector(move || format!("debug-{id}"))
        .font_family(font_family_mono())
        .text_size(px(11.))
        .line_height(px(mono_normal_line(11.)))
        .text_color(color)
        .hover(move |style| style.bg(theme.footer_hover_bg).text_color(hover_color))
        .on_click(move |_, window, cx| on_click(window, cx))
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .size(px(14.))
                .child(icon(icon_name, 14., color)),
        )
        .child(label.to_owned());
    if let Some(kbd_label) = kbd_label {
        button = button.child(kbd(theme, kbd_label));
    }
    button.into_any_element()
}

pub fn footer(theme: &PaletteTheme, props: &FooterProps) -> AnyElement {
    let mut left = div().flex().items_center().gap(px(6.)).min_w(px(0.));

    if let Some(icon_name) = props
        .selected_icon
        .as_deref()
        .filter(|name| !name.is_empty())
    {
        let mut icon_element = div()
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .size(px(14.))
            .font_family(FONT_FAMILY)
            .text_size(px(11.))
            .line_height(px(ui_normal_line(11.)))
            .text_color(theme.muted);
        if !icon_name.starts_with("data:") {
            if has_icon(icon_name) {
                icon_element = icon_element.child(icon(icon_name, 14., theme.muted));
            } else {
                icon_element = icon_element.child(icon_name.to_owned());
            }
        }
        left = left.child(icon_element);
    }

    if let Some(primary_action) = &props.primary_action {
        left = left.child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .min_w(px(0.))
                .child(
                    div()
                        .min_w(px(0.))
                        .truncate()
                        .font_family(font_family_mono())
                        .text_size(px(11.))
                        .line_height(px(mono_normal_line(11.)))
                        .text_color(theme.footer_primary_fg)
                        .child(primary_action.clone()),
                )
                .child(kbd(theme, "↵")),
        );
    }

    let navigation_slot = if FOOTER_SHOWS_NAVIGATION {
        props.navigation.as_ref().map(|navigation| {
            let mut slot = div().flex().items_center().gap(px(6.)).min_w(px(0.)).child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .size(px(20.))
                    .child(match navigation.icon.as_deref() {
                        Some(icon_name) if has_icon(icon_name) => icon(icon_name, 18., theme.muted),
                        _ => icon("search", 18., theme.muted),
                    }),
            );
            if !navigation.title.is_empty() {
                slot = slot.child(
                    div()
                        .min_w(px(0.))
                        .truncate()
                        .font_family(font_family_mono())
                        .text_size(px(11.))
                        .line_height(px(mono_normal_line(11.)))
                        .text_color(theme.muted)
                        .child(navigation.title.clone()),
                );
            }
            slot
        })
    } else {
        None
    };
    if let Some(slot) = navigation_slot {
        left = left.child(slot);
    }

    let mut right = div().flex().items_center().flex_shrink_0().gap(px(8.));

    if props.actions_hint {
        right = right.child(
            div()
                .font_family(font_family_mono())
                .text_size(px(11.))
                .line_height(px(mono_normal_line(11.)))
                .text_color(theme.muted)
                .child("Actions  Ctrl+K"),
        );
    }

    if let Some(on_toggle) = props.on_toggle_game_mode.clone() {
        let color = if props.game_mode_enabled {
            theme.accent
        } else {
            theme.muted
        };
        let hover = if props.game_mode_enabled {
            theme.accent
        } else {
            theme.foreground
        };
        right = right.child(footer_button(
            theme,
            "footer-game-mode",
            if props.game_mode_enabled {
                "Disable game mode"
            } else {
                "Enable game mode"
            },
            "gamepad",
            if props.game_mode_enabled {
                "Game On"
            } else {
                "Game"
            },
            None,
            color,
            hover,
            on_toggle,
        ));
    }

    if props.mixer_visible
        && let Some(on_open) = props.on_open_mixer.clone()
    {
        right = right.child(footer_button(
            theme,
            "footer-volume-mixer",
            "Volume Mixer (Ctrl+M)",
            "volume",
            "Mixer",
            Some("M"),
            theme.muted,
            theme.foreground,
            on_open,
        ));
    }

    if props.settings_visible
        && let Some(on_open) = props.on_open_settings.clone()
    {
        right = right.child(footer_button(
            theme,
            "footer-settings",
            "Settings (Ctrl+,)",
            "settings",
            "Settings",
            Some(","),
            theme.muted,
            theme.foreground,
            on_open,
        ));
    }

    div()
        .id("palette-footer")
        .debug_selector(|| "palette-footer".into())
        .role(Role::Group)
        .aria_label("Footer")
        .flex()
        .items_center()
        .justify_between()
        .flex_shrink_0()
        .w_full()
        .h(px(FOOTER_HEIGHT))
        .px(px(10.))
        .py(px(4.))
        .border_t_1()
        .border_color(theme.divider)
        .bg(theme.footer_bg)
        .font_family(font_family_mono())
        .text_size(px(11.))
        .line_height(px(mono_normal_line(11.)))
        .text_color(theme.muted)
        .child(left)
        .child(right)
        .into_any_element()
}
