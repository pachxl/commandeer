//! Reference `ResultsGrid.tsx` Default grid.

use std::sync::Arc;

use commandeer_core::perf::{self, Mark};
use commandeer_engine::ViewModelRow;
use gpui::{
    AnyElement, CursorStyle, FontWeight, MouseButton, Role, ScrollHandle, div, img, prelude::*,
};

use crate::theme::font_family_mono;
use crate::views::layout::scaled_px as px;
use crate::{
    theme::{FONT_FAMILY, PaletteTheme},
    views::{
        icons::{has_icon, icon},
        layout::{
            GRID_CELL_MIN_HEIGHT, GRID_CELL_PADDING_Y, GRID_CELL_RADIUS, GRID_COLUMNS, GRID_GAP,
            GRID_ICON_SIZE, GRID_PADDING_X, GRID_PADDING_Y,
        },
        result_row::{RowDisplays, RowSelectCallback},
        results_list::IconMap,
    },
};

#[allow(clippy::too_many_arguments, dead_code)]
pub fn results_grid(
    theme: &PaletteTheme,
    rows: &Arc<Vec<ViewModelRow>>,
    displays: &RowDisplays,
    selected_index: usize,
    columns: Option<u32>,
    icons: &IconMap,
    on_select: RowSelectCallback,
    on_hover: RowSelectCallback,
    scroll_handle: &ScrollHandle,
    scroll_to_selection: bool,
) -> AnyElement {
    results_grid_with_release(
        theme,
        rows,
        displays,
        selected_index,
        columns,
        icons,
        on_select.clone(),
        on_select,
        on_hover,
        scroll_handle,
        scroll_to_selection,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn results_grid_with_release(
    theme: &PaletteTheme,
    rows: &Arc<Vec<ViewModelRow>>,
    displays: &RowDisplays,
    selected_index: usize,
    columns: Option<u32>,
    icons: &IconMap,
    on_select: RowSelectCallback,
    on_release: RowSelectCallback,
    on_hover: RowSelectCallback,
    scroll_handle: &ScrollHandle,
    scroll_to_selection: bool,
) -> AnyElement {
    let columns = columns.unwrap_or(GRID_COLUMNS).max(1);
    if rows.is_empty() {
        return div()
            .id("palette-results-grid")
            .role(Role::ListBox)
            .aria_label("Results")
            .into_any_element();
    }
    let selected_index = selected_index.min(rows.len() - 1);
    if scroll_to_selection {
        perf::mark(Mark::Scroll, selected_index as i64, 0);
        scroll_handle.scroll_to_item(selected_index);
    }
    let row_count = rows.len().div_ceil(columns as usize) as f32;
    let min_height = GRID_PADDING_Y * 2.0 + row_count * GRID_CELL_MIN_HEIGHT;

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

    for (index, row) in rows.iter().enumerate() {
        let item = &row.item;
        let display = &displays[index];
        let selected = index == selected_index;
        let is_data_url = item.icon.starts_with("data:");
        let is_named = has_icon(&item.icon);
        let has_icon_value = !item.icon.is_empty()
            || item
                .icon_path
                .as_deref()
                .is_some_and(|path| !path.is_empty())
            || icons.contains_key(item.id.as_str());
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
                icon_well = icon_well.child(display.icon_text.clone());
            }
        }

        let label = div()
            .w_full()
            .min_w(px(0.))
            .line_clamp(2)
            .overflow_hidden()
            .text_center()
            .text_size(px(11.))
            .line_height(px(14.))
            .font_weight(FontWeight::NORMAL)
            .font_family(display.grid_font.clone())
            .text_color(fg)
            .child(display.highlight.styled(selected, fg, theme.accent));

        let mut cell = div()
            .id(display.grid_id.clone())
            .debug_selector(move || format!("result-grid-cell-{index}"))
            .role(Role::ListBoxOption)
            .aria_label(display.aria_label.clone())
            .aria_position_in_set(index + 1)
            .aria_size_of_set(rows.len())
            .aria_selected(selected)
            .when(!display.aria_description.is_empty(), |cell| {
                cell.aria_description(display.aria_description.clone())
            })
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
        if let Some(sublabel) = &display.sublabel {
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
        let release_callback = on_release.clone();
        let hover_callback = on_hover.clone();
        cell = cell
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                select_callback(index, window, cx)
            })
            .on_mouse_up(MouseButton::Left, move |_, window, cx| {
                release_callback(index, window, cx)
            })
            .on_mouse_move(move |_, window, cx| hover_callback(index, window, cx));
        grid = grid.child(cell);
    }
    grid.into_any_element()
}
