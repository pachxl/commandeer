//! Reference `ResultsList.tsx`: virtualized with GPUI `uniform_list`.

use std::{collections::HashMap, rc::Rc, sync::Arc};

use commandeer_core::perf::{self, Mark};
use commandeer_engine::ViewModelRow;
use gpui::{
    AnyElement, RenderImage, Role, ScrollStrategy, UniformListScrollHandle, div, prelude::*,
    uniform_list,
};

use crate::views::layout::scaled_px as px;
use crate::{
    theme::PaletteTheme,
    views::{
        layout::{RESULTS_LIST_PADDING_X, RESULTS_LIST_PADDING_Y, results_list_height},
        result_row::{RowDisplays, RowSelectCallback, result_row},
    },
};

pub type IconMap = Rc<HashMap<String, Arc<RenderImage>>>;

#[allow(clippy::too_many_arguments, dead_code)]
pub fn results_list(
    rows: Arc<Vec<ViewModelRow>>,
    displays: RowDisplays,
    selected_index: usize,
    theme: PaletteTheme,
    icons: IconMap,
    on_select: RowSelectCallback,
    on_hover: RowSelectCallback,
    scroll_handle: &UniformListScrollHandle,
    scroll_to_selection: bool,
) -> AnyElement {
    results_list_with_release(
        rows,
        displays,
        selected_index,
        theme,
        icons,
        on_select.clone(),
        on_select,
        on_hover,
        scroll_handle,
        scroll_to_selection,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn results_list_with_release(
    rows: Arc<Vec<ViewModelRow>>,
    displays: RowDisplays,
    selected_index: usize,
    theme: PaletteTheme,
    icons: IconMap,
    on_select: RowSelectCallback,
    on_release: RowSelectCallback,
    on_hover: RowSelectCallback,
    scroll_handle: &UniformListScrollHandle,
    scroll_to_selection: bool,
) -> AnyElement {
    let item_count = rows.len();
    if item_count == 0 {
        return div().into_any_element();
    }
    let height = results_list_height(item_count);
    let selected_index = selected_index.min(item_count - 1);
    if scroll_to_selection {
        perf::mark(Mark::Scroll, selected_index as i64, 0);
        scroll_handle.scroll_to_item(selected_index, ScrollStrategy::Nearest);
    }
    let scroll_handle = scroll_handle.clone();
    let list = uniform_list(
        "palette-results-list",
        item_count,
        move |range, _window, _cx| {
            range
                .map(|index| {
                    let row = &rows[index];
                    let display = &displays[index];
                    let icon_image = icons.get(row.item.id.as_str()).cloned();
                    result_row(
                        row,
                        display,
                        index,
                        item_count,
                        index == selected_index,
                        icon_image,
                        &theme,
                        on_select.clone(),
                        on_release.clone(),
                        on_hover.clone(),
                    )
                })
                .collect::<Vec<_>>()
        },
    )
    .track_scroll(&scroll_handle)
    .size_full();
    div()
        .id("palette-results-list-shell")
        .role(Role::ListBox)
        .aria_label("Results")
        .w_full()
        .h(px(height))
        .px(px(RESULTS_LIST_PADDING_X))
        .py(px(RESULTS_LIST_PADDING_Y))
        .child(list)
        .into_any_element()
}
