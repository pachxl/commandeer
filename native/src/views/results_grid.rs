//! Reference `ResultsGrid.tsx` Default grid.

use commandeer_core::palette::PaletteItem;
use gpui::{
    AnyElement, CursorStyle, FontWeight, Role, ScrollHandle, SharedString, div, img, prelude::*,
};

use crate::theme::font_family_mono;
use crate::views::layout::scaled_px as px;
use crate::{
    theme::{FONT_FAMILY, PaletteTheme},
    views::{
        highlighted_label::highlighted_text,
        icons::{has_icon, icon},
        layout::{
            GRID_CELL_MIN_HEIGHT, GRID_CELL_PADDING_Y, GRID_CELL_RADIUS, GRID_COLUMNS, GRID_GAP,
            GRID_ICON_SIZE, GRID_PADDING_X, GRID_PADDING_Y,
        },
        result_row::RowSelectCallback,
        results_list::IconMap,
    },
};

pub fn results_grid(
    theme: &PaletteTheme,
    items: &[PaletteItem],
    selected_index: usize,
    query: Option<&str>,
    columns: Option<u32>,
    icons: &IconMap,
    on_select: RowSelectCallback,
    on_hover: RowSelectCallback,
    scroll_handle: &ScrollHandle,
) -> AnyElement {
    let columns = columns.unwrap_or(GRID_COLUMNS).max(1);
    if items.is_empty() {
        return div()
            .id("palette-results-grid")
            .role(Role::ListBox)
            .aria_label("Results")
            .into_any_element();
    }
    let selected_index = selected_index.min(items.len() - 1);
    scroll_handle.scroll_to_item(selected_index);
    let rows = items.len().div_ceil(columns as usize) as f32;
    let min_height = GRID_PADDING_Y * 2.0 + rows * GRID_CELL_MIN_HEIGHT;

    let mut grid = div()
        .id("palette-results-grid")
        .role(Role::ListBox)
        .aria_label("Results")
        .relative()
        .w_full()
        .min_h(px(min_height))
        .overflow_y_scroll()
        .track_scroll(scroll_handle)
        .px(px(GRID_PADDING_X))
        .py(px(GRID_PADDING_Y))
        .grid()
        .grid_cols(columns as u16)
        .gap(px(GRID_GAP));

    for (index, item) in items.iter().enumerate() {
        let selected = index == selected_index;
        let is_data_url = item.icon.starts_with("data:");
        let is_named = has_icon(&item.icon);
        let has_icon_value = !item.icon.is_empty() || icons.contains_key(item.id.as_str());
        let fg = if selected {
            theme.grid_cell_selected_fg
        } else {
            theme.foreground
        };
        let sub_fg = if selected {
            theme.row_selected_sublabel_fg
        } else {
            theme.muted
        };

        let mut icon_well = div()
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .size(px(GRID_ICON_SIZE))
            .font_family(FONT_FAMILY)
            .text_size(px(20.))
            .line_height(px(crate::views::layout::ui_normal_line(20.)))
            .text_color(fg);
        if let Some(image) = icons.get(item.id.as_str()) {
            icon_well = icon_well.child(
                img(image.clone())
                    .size_full()
                    .object_fit(gpui::ObjectFit::Contain),
            );
        } else if !item.icon.is_empty() && !is_data_url {
            if is_named {
                icon_well = icon_well.child(icon(&item.icon, 20., fg));
            } else {
                icon_well = icon_well.child(item.icon.clone());
            }
        }

        let label_font: SharedString = item
            .font_family
            .clone()
            .map(SharedString::from)
            .unwrap_or_else(|| SharedString::from(FONT_FAMILY));
        let label = div()
            .w_full()
            .min_w(px(0.))
            .line_clamp(2)
            .overflow_hidden()
            .text_center()
            .text_size(px(11.))
            .line_height(px(14.))
            .font_weight(FontWeight::NORMAL)
            .font_family(label_font)
            .text_color(fg)
            .child(highlighted_text(
                &item.label,
                query,
                selected,
                fg,
                theme.accent,
            ));

        let mut cell = div()
            .id(SharedString::from(format!(
                "result-grid-cell-{index}-{}",
                item.id.as_str()
            )))
            .debug_selector(move || format!("result-grid-cell-{index}"))
            .role(Role::ListBoxOption)
            .aria_label(SharedString::from(item.label.clone()))
            .aria_selected(selected)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .w_full()
            .min_w(px(0.))
            .gap(px(6.))
            .px(px(4.))
            .py(px(GRID_CELL_PADDING_Y))
            .rounded(px(GRID_CELL_RADIUS))
            .border_1()
            .border_color(if selected {
                theme.grid_cell_selected_border
            } else {
                theme.grid_cell_border
            })
            .bg(if selected {
                theme.grid_cell_selected_bg
            } else {
                theme.grid_cell_bg
            })
            .min_h(px(GRID_CELL_MIN_HEIGHT))
            .cursor(CursorStyle::PointingHand);

        if has_icon_value {
            cell = cell.child(icon_well);
        }
        cell = cell.child(label);
        if let Some(sublabel) = &item.sublabel {
            cell = cell.child(
                div()
                    .w_full()
                    .truncate()
                    .text_center()
                    .font_family(font_family_mono())
                    .text_size(px(9.))
                    .line_height(px(11.))
                    .text_color(sub_fg)
                    .child(sublabel.clone()),
            );
        }
        let select_callback = on_select.clone();
        let hover_callback = on_hover.clone();
        cell = cell
            .on_click(move |_, window, cx| select_callback(index, window, cx))
            .on_mouse_move(move |_, window, cx| {
                if !selected {
                    hover_callback(index, window, cx);
                }
            });
        grid = grid.child(cell);
    }
    grid.into_any_element()
}
