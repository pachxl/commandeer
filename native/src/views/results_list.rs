//! Reference `ResultsList.tsx`: virtualized with GPUI `uniform_list`.

use std::{collections::HashMap, rc::Rc, sync::Arc};

use commandeer_core::palette::PaletteItem;
use commandeer_core::perf::{self, Mark};
use gpui::{
    AnyElement, RenderImage, Role, ScrollStrategy, UniformListScrollHandle, div, prelude::*,
    uniform_list,
};

use crate::views::layout::scaled_px as px;
use crate::{
    theme::PaletteTheme,
    views::{
        layout::{RESULTS_LIST_PADDING_X, RESULTS_LIST_PADDING_Y, results_list_height},
        result_row::{RowSelectCallback, result_row},
    },
};

pub type IconMap = Rc<HashMap<String, Arc<RenderImage>>>;

pub fn results_list(
    items: Vec<PaletteItem>,
    selected_index: usize,
    query: Option<String>,
    theme: PaletteTheme,
    icons: IconMap,
    on_select: RowSelectCallback,
    on_hover: RowSelectCallback,
    scroll_handle: &UniformListScrollHandle,
) -> AnyElement {
    let item_count = items.len();
    if item_count == 0 {
        return div().into_any_element();
    }
    let height = results_list_height(item_count);
    let selected_index = selected_index.min(item_count - 1);
    perf::mark(Mark::Scroll, selected_index as i64, 0);
    scroll_handle.scroll_to_item(selected_index, ScrollStrategy::Nearest);
    let items = Rc::new(items);
    let query = Rc::new(query);
    let scroll_handle = scroll_handle.clone();
    let list = uniform_list(
        "palette-results-list",
        item_count,
        move |range, _window, _cx| {
            range
                .map(|index| {
                    let item = &items[index];
                    let icon_image = icons.get(item.id.as_str()).cloned();
                    result_row(
                        item,
                        index,
                        index == selected_index,
                        query.as_deref(),
                        icon_image,
                        &theme,
                        on_select.clone(),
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
