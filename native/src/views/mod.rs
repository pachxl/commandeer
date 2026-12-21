//! Pixel-faithful Default-style presentation views for the Windows GPUI
//! rewrite. State and effects stay with the host; these modules render data,
//! expose layout constants, and provide the stateful `FormView` entity.

// Re-exports serve the palette binary, the view gallery example and the view
// unit tests; each target uses a different subset.
#![allow(unused_imports)]
#![allow(clippy::too_many_arguments)]

pub mod a11y;
pub mod action_panel;
pub mod breadcrumb;
pub mod confirm_overlay;
pub mod detail_pane;
pub mod footer;
pub mod form_view;
pub mod highlighted_label;
pub mod hud;
pub mod icons;
pub mod kbd;
pub mod layout;
pub mod markdown;
pub mod result_row;
pub mod results_grid;
pub mod results_list;
pub mod search_bar;
pub mod slider_input;
pub mod state_panel;
pub mod toasts;

pub use a11y::ActiveDescendant;
pub use action_panel::action_panel;
pub use breadcrumb::breadcrumb;
pub use confirm_overlay::{ConfirmFocusHandles, ResolveCallback, confirm_overlay};
pub use detail_pane::{
    DetailContent, DetailFileInfo, detail_pane, detail_pane_height, format_bytes, is_image_path,
    is_markdown_path, is_text_path,
};
pub use footer::{ActionCallback, FooterNavigation, FooterProps, footer};
pub use form_view::{FormCancelled, FormSubmitted, FormView};
pub use hud::hud;
pub use icons::{Assets, icon, icon_names};
pub use layout::{
    ACCESSORY_FONT_SIZE, ACCESSORY_RADIUS, ACTION_PANEL_PADDING_X, ACTION_PANEL_PADDING_Y,
    ACTION_PANEL_WIDTH, ACTION_ROW_HEIGHT, ACTION_ROW_PADDING_X, ACTION_ROW_RADIUS, BASE_WIDTH,
    BREADCRUMB_HEIGHT, DETAIL_PADDING_X, DETAIL_PADDING_Y, DETAIL_RADIUS, DETAIL_WIDTH_FRACTION,
    FOOTER_HEIGHT, FORM_CHECKBOX_ROW_HEIGHT, FORM_DROPDOWN_HEIGHT, FORM_FIELD_GAP,
    FORM_FIELD_RADIUS, FORM_GAP, FORM_PADDING_X, FORM_PADDING_Y, FORM_SUBMIT_HEIGHT,
    FORM_SUBMIT_MARGIN_TOP, FORM_TEXT_INPUT_HEIGHT, FORM_TEXTAREA_HEIGHT, FormLayout,
    GRID_CELL_MIN_HEIGHT, GRID_CELL_PADDING_Y, GRID_CELL_RADIUS, GRID_COLUMNS, GRID_GAP,
    GRID_ICON_SIZE, GRID_PADDING_X, GRID_PADDING_Y, HeaderLayout, LABEL_FONT_SIZE, PaletteLayout,
    RESULT_ROW_HEIGHT, RESULTS_LIST_MAX_HEIGHT, RESULTS_LIST_PADDING_X, RESULTS_LIST_PADDING_Y,
    ROW_GAP, ROW_PADDING_X, ROW_RADIUS, ResultsLayout, SEARCH_HEIGHT,
    SEARCH_HEIGHT_WITH_PREVIEW_SUBLABEL, SEARCH_ICON_SIZE, SLIDER_HEIGHT, STATE_PANEL_HEIGHT,
    SUBLABEL_FONT_SIZE, SectionBorders, content_height, form_field_height, form_view_height,
    grid_cell_height, results_grid_height, results_list_height, search_height, window_height,
};
pub use markdown::{InlineSpan, MarkdownBlock, estimate_markdown_height, markdown_body};
pub use result_row::RowSelectCallback;
pub use results_grid::{results_grid, results_grid_with_release};
pub use results_list::{IconMap, results_list, results_list_with_release};
pub use search_bar::search_bar;
pub use slider_input::{SliderChangeCallback, slider_input};
pub use state_panel::{StateKind, state_panel};
pub use toasts::{ToastKind, ToastMessage, toasts};

/// Bind every key context owned by the views (`TextInput`,
/// `MultilineTextInput`, and `FormView`). Call alongside palette bindings.
pub fn bind_keys(cx: &mut gpui::App) {
    crate::input::bind_keys(cx);
    form_view::bind_keys(cx);
}
