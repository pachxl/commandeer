//! Reference `ActionPanel.tsx` Default floating menu.

use commandeer_core::palette::ActionItem;
use gpui::{AnyElement, CursorStyle, Role, ScrollHandle, SharedString, div, prelude::*};

use crate::theme::font_family_mono;
use crate::views::layout::scaled_px as px;
use crate::{
    theme::{FONT_FAMILY, PaletteTheme},
    views::{
        footer::ActionCallback,
        icons::{has_icon, icon},
        kbd::kbd_styled,
        layout::{
            ACTION_PANEL_PADDING_X, ACTION_PANEL_PADDING_Y, ACTION_PANEL_WIDTH, ACTION_ROW_HEIGHT,
            ACTION_ROW_PADDING_X, ACTION_ROW_RADIUS, mono_normal_line, ui_normal_line,
        },
        result_row::RowSelectCallback,
    },
};

pub fn action_panel(
    theme: &PaletteTheme,
    items: &[ActionItem],
    selected_index: usize,
    title: Option<&str>,
    on_back: Option<ActionCallback>,
    on_select: RowSelectCallback,
    on_hover: RowSelectCallback,
    scroll_handle: &ScrollHandle,
) -> AnyElement {
    let selected_index = selected_index.min(items.len().saturating_sub(1));
    if !items.is_empty() {
        scroll_handle.scroll_to_item(selected_index + 1);
    }
    let clickable_header = title.is_some() && on_back.is_some();
    let mut header = div()
        .id("action-panel-header")
        .debug_selector(|| "action-panel-header".into())
        .flex()
        .items_center()
        .flex_shrink_0()
        .gap(px(4.))
        .px(px(8.))
        .pt(px(2.))
        .pb(px(8.))
        .relative()
        .font_family(font_family_mono())
        .text_size(px(10.))
        .line_height(px(mono_normal_line(10.)))
        .text_color(theme.muted)
        .child(match title {
            Some(title) => format!("‹ {title}").to_uppercase(),
            None => "ACTIONS".to_owned(),
        });
    if clickable_header {
        let back = on_back.unwrap();
        header = header
            .role(Role::Button)
            .aria_label("Back")
            .cursor(CursorStyle::PointingHand)
            .on_click(move |_, window, cx| back(window, cx));
    } else {
        header = header.cursor(CursorStyle::Arrow);
    }

    let mut panel = div()
        .id("palette-action-panel")
        .debug_selector(|| "palette-action-panel".into())
        .occlude()
        .role(Role::Menu)
        .aria_label(SharedString::from(title.unwrap_or("Actions")))
        .absolute()
        .top(px(0.))
        .right(px(0.))
        .bottom(px(0.))
        .w(px(ACTION_PANEL_WIDTH))
        .flex()
        .flex_col()
        .px(px(ACTION_PANEL_PADDING_X))
        .py(px(ACTION_PANEL_PADDING_Y))
        .bg(theme.opaque_elevated())
        .border_l_1()
        .border_color(theme.divider)
        .overflow_y_scroll()
        .track_scroll(scroll_handle)
        .child(header);

    for (index, item) in items.iter().enumerate() {
        let selected = index == selected_index;
        let label = SharedString::from(item.label.as_str());
        let fg = if selected {
            theme.action_row_selected_fg
        } else {
            theme.foreground
        };
        let muted_fg = if selected {
            theme.action_row_selected_fg
        } else {
            theme.muted
        };
        let mut row = div()
            .id(SharedString::from(format!(
                "action-row-{index}-{}",
                item.id
            )))
            .debug_selector(move || format!("action-row-{index}"))
            .role(Role::MenuItem)
            .aria_label(label.clone())
            .aria_position_in_set(index + 1)
            .aria_size_of_set(items.len())
            .aria_selected(selected)
            .when_some(item.shortcut.as_deref(), |row, shortcut| {
                row.aria_keyshortcuts(SharedString::from(shortcut))
            })
            .when(!item.submenu.is_empty(), |row| {
                row.aria_description(SharedString::new_static("Submenu"))
            })
            .flex()
            .items_center()
            .flex_shrink_0()
            .w_full()
            .h(px(ACTION_ROW_HEIGHT))
            .gap(px(8.))
            .px(px(ACTION_ROW_PADDING_X))
            .py(px(5.))
            .rounded(px(ACTION_ROW_RADIUS))
            .relative()
            .cursor(CursorStyle::PointingHand)
            .bg(if selected {
                theme.action_row_selected_bg
            } else {
                gpui::rgba(0x00000000)
            });
        if let Some(icon_name) = item.icon.as_deref()
            && has_icon(icon_name)
        {
            row = row.child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .size(px(14.))
                    .text_color(muted_fg)
                    .child(icon(icon_name, 20., muted_fg)),
            );
        }
        row = row.child(
            div()
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .font_family(FONT_FAMILY)
                .text_size(px(12.))
                .line_height(px(ui_normal_line(12.)))
                .text_color(fg)
                .child(label),
        );
        if let Some(shortcut) = &item.shortcut {
            row = row.child(kbd_styled(
                theme,
                shortcut.clone(),
                if selected {
                    theme.action_kbd_selected_bg
                } else {
                    theme.action_kbd_bg
                },
                muted_fg,
            ));
        }
        if !item.submenu.is_empty() {
            row = row.child(
                div()
                    .flex_shrink_0()
                    .font_family(FONT_FAMILY)
                    .text_size(px(12.))
                    .line_height(px(14.))
                    .text_color(muted_fg)
                    .child("›"),
            );
        }
        let select_callback = on_select.clone();
        let hover_callback = on_hover.clone();
        row = row
            .on_click(move |_, window, cx| select_callback(index, window, cx))
            .on_mouse_move(move |_, window, cx| {
                if !selected {
                    hover_callback(index, window, cx);
                }
            });
        panel = panel.child(row);
    }
    panel.into_any_element()
}
