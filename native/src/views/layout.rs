//! Layout constants and the pure height model matching the Default reference
//! CSS (`usePaletteWindowSize` measures the same stack and takes its ceil).

use std::sync::atomic::{AtomicU32, Ordering};

use commandeer_core::palette::{FormField, FormFieldType};
use gpui::{Pixels, px as raw_px};

/// Base unscaled palette width (`DEFAULT_PALETTE_WIDTH`).
pub const BASE_WIDTH: f32 = 669.0;
/// Reference `--label-font-size`.
pub const LABEL_FONT_SIZE: f32 = 13.0;
/// Reference `--sublabel-font-size`.
pub const SUBLABEL_FONT_SIZE: f32 = 11.0;
/// Reference `--accessory-font-size`.
pub const ACCESSORY_FONT_SIZE: f32 = 10.0;
/// Reference `--accessory-radius`.
pub const ACCESSORY_RADIUS: f32 = 3.0;
/// Reference `--search-icon-size`.
pub const SEARCH_ICON_SIZE: f32 = 16.0;
/// Reference `--grid-icon-size`.
pub const GRID_ICON_SIZE: f32 = 28.0;
/// Reference `--detail-width` (`40%`).
pub const DETAIL_WIDTH_FRACTION: f32 = 0.4;

/// `--row-padding: 4px 10px` plus content-box `height: var(--icon-size)` (18px).
pub const RESULT_ROW_HEIGHT: f32 = 26.0;
/// `--row-gap`.
pub const ROW_GAP: f32 = 8.0;
/// `--row-padding` X.
pub const ROW_PADDING_X: f32 = 10.0;
/// `--row-radius`.
pub const ROW_RADIUS: f32 = 5.0;
/// `--results-list-padding: 4px 6px`.
pub const RESULTS_LIST_PADDING_Y: f32 = 4.0;
/// `--results-list-padding` X.
pub const RESULTS_LIST_PADDING_X: f32 = 6.0;
/// ResultsList `MAX_HEIGHT`.
pub const RESULTS_LIST_MAX_HEIGHT: f32 = 360.0;

/// Search shell height without a preview sublabel (20 + 16 + 1).
pub const SEARCH_HEIGHT: f32 = 37.0;
/// Search shell height with a preview sublabel (34 + 16 + 1).
pub const SEARCH_HEIGHT_WITH_PREVIEW_SUBLABEL: f32 = 51.0;
/// Slider shell height (14px normal line-height 18.621 + 16 + 1).
pub const SLIDER_HEIGHT: f32 = 35.621;
/// PaletteStatePanel `min-height`.
pub const STATE_PANEL_HEIGHT: f32 = 86.0;
/// Breadcrumb height (11px normal line-height 14.631 + 2 + 4).
pub const BREADCRUMB_HEIGHT: f32 = 20.631;
/// Footer `--footer-height`.
pub const FOOTER_HEIGHT: f32 = 26.0;

/// `--grid-padding: 8px 6px`.
pub const GRID_PADDING_Y: f32 = 8.0;
/// `--grid-padding` X.
pub const GRID_PADDING_X: f32 = 6.0;
/// `--grid-gap`.
pub const GRID_GAP: f32 = 6.0;
/// Grid cell `min-height`.
pub const GRID_CELL_MIN_HEIGHT: f32 = 72.0;
/// `--grid-cell-radius`.
pub const GRID_CELL_RADIUS: f32 = 6.0;
/// `--grid-cell-padding: 8px 4px`.
pub const GRID_CELL_PADDING_Y: f32 = 8.0;
/// Default grid columns.
pub const GRID_COLUMNS: u32 = 4;

/// `--action-panel-width`.
pub const ACTION_PANEL_WIDTH: f32 = 240.0;
/// `--action-panel-padding: 8px 6px`.
pub const ACTION_PANEL_PADDING_Y: f32 = 8.0;
/// `--action-panel-padding` X.
pub const ACTION_PANEL_PADDING_X: f32 = 6.0;
/// `--action-row-padding` X.
pub const ACTION_ROW_PADDING_X: f32 = 8.0;
/// `--action-row-radius`.
pub const ACTION_ROW_RADIUS: f32 = 5.0;
/// Action panel row height (12px UI line-height 15.961 + 10).
pub const ACTION_ROW_HEIGHT: f32 = 25.961;

/// `--detail-padding: 10px 12px`.
pub const DETAIL_PADDING_Y: f32 = 10.0;
/// `--detail-padding` X.
pub const DETAIL_PADDING_X: f32 = 12.0;
/// `--detail-radius`.
pub const DETAIL_RADIUS: f32 = 4.0;

/// `--form-padding: 8px 12px`.
pub const FORM_PADDING_Y: f32 = 8.0;
/// `--form-padding` X.
pub const FORM_PADDING_X: f32 = 12.0;
/// `--form-field-radius`.
pub const FORM_FIELD_RADIUS: f32 = 6.0;
/// Form stack gap.
pub const FORM_GAP: f32 = 12.0;
/// Gap inside a field wrapper.
pub const FORM_FIELD_GAP: f32 = 4.0;
/// Text input control height (14px line 18.621 + 12 padding + 2 border).
pub const FORM_TEXT_INPUT_HEIGHT: f32 = 32.621;
/// Select/dropdown control height (same metrics as the text input).
pub const FORM_DROPDOWN_HEIGHT: f32 = 32.621;
/// Textarea height (`rows=6`, 13px * 1.45 = 18.85, plus padding/border).
pub const FORM_TEXTAREA_HEIGHT: f32 = 131.1;
/// Checkbox row height (`padding: 4px 0`, 13px line 17.291).
pub const FORM_CHECKBOX_ROW_HEIGHT: f32 = 25.291;
/// Submit button height (13px mono line 15.224 + 16 padding + 2 border).
pub const FORM_SUBMIT_HEIGHT: f32 = 33.224;
/// Submit button `margin-top: 4px`.
pub const FORM_SUBMIT_MARGIN_TOP: f32 = 4.0;

/// Normal line-height ratio for the Default UI font (Segoe UI metrics).
pub const UI_NORMAL_LINE_RATIO: f32 = 1.330_078_1;
/// Normal line-height ratio for Consolas, the final monospace fallback.
pub const CONSOLAS_MONO_LINE_RATIO: f32 = 1.170_898_4;

static MONO_NORMAL_LINE_RATIO_BITS: AtomicU32 = AtomicU32::new(CONSOLAS_MONO_LINE_RATIO.to_bits());
static PALETTE_SCALE_BITS: AtomicU32 = AtomicU32::new(1.0_f32.to_bits());

/// Normal line-height ratio for the selected monospace family.
pub fn mono_normal_line_ratio() -> f32 {
    f32::from_bits(MONO_NORMAL_LINE_RATIO_BITS.load(Ordering::Relaxed))
}

pub fn set_mono_line_ratio(ratio: f32) {
    if ratio.is_finite() && ratio > 0.0 {
        MONO_NORMAL_LINE_RATIO_BITS.store(ratio.to_bits(), Ordering::Relaxed);
    }
}

/// Palette zoom factor (0.5x-1.5x), applied to every rendered measurement.
pub fn palette_scale() -> f32 {
    f32::from_bits(PALETTE_SCALE_BITS.load(Ordering::Relaxed))
}

pub fn set_palette_scale(scale: f32) {
    let clamped = if scale.is_finite() {
        scale.clamp(0.5, 1.5)
    } else {
        1.0
    };
    PALETTE_SCALE_BITS.store(clamped.to_bits(), Ordering::Relaxed);
}

/// Scale a logical pixel measurement by the current palette zoom.
pub fn scaled_px(value: f32) -> Pixels {
    raw_px(value * palette_scale())
}

pub const fn ui_normal_line(font_size: f32) -> f32 {
    font_size * UI_NORMAL_LINE_RATIO
}

pub fn mono_normal_line(font_size: f32) -> f32 {
    font_size * mono_normal_line_ratio()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum HeaderLayout {
    #[default]
    None,
    Search {
        preview_has_sublabel: bool,
    },
    Slider,
}

impl HeaderLayout {
    pub const fn height(self) -> f32 {
        match self {
            Self::None => 0.0,
            Self::Search {
                preview_has_sublabel: false,
            } => SEARCH_HEIGHT,
            Self::Search {
                preview_has_sublabel: true,
            } => SEARCH_HEIGHT_WITH_PREVIEW_SUBLABEL,
            Self::Slider => SLIDER_HEIGHT,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub enum ResultsLayout {
    #[default]
    None,
    List {
        item_count: usize,
        detail_height: f32,
    },
    Grid {
        columns: u32,
        cell_heights: Vec<f32>,
        detail_height: f32,
    },
}

impl ResultsLayout {
    pub fn height(&self) -> f32 {
        match self {
            Self::None => 0.0,
            Self::List {
                item_count,
                detail_height,
            } => results_list_height(*item_count).max(*detail_height),
            Self::Grid {
                columns,
                cell_heights,
                detail_height,
            } => results_grid_height(*columns, cell_heights).max(*detail_height),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct FormLayout {
    pub fields: Vec<FormField>,
    pub submit_label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct PaletteLayout {
    pub header: HeaderLayout,
    pub show_error: bool,
    pub show_breadcrumb: bool,
    pub show_loading_state: bool,
    pub show_empty_state: bool,
    pub results: ResultsLayout,
    pub form: Option<FormLayout>,
    pub show_mixer: bool,
    pub show_footer: bool,
}

/// Which bottom-edge dividers are painted by sections that own one. The
/// reference paints a 1px `--divider` line between sections; where a
/// bottom-border section (header, error/loading/empty state) sits directly
/// above a top-border section (first usage panel or footer), one of the two
/// borders must be omitted so the divider is one line, not two stacked pixels.
/// The top-border section always keeps its border because its height model,
/// unlike the fixed-height header/state panels, includes it in auto content.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SectionBorders {
    pub header_bottom: bool,
    pub error_bottom: bool,
    pub loading_bottom: bool,
    pub empty_bottom: bool,
}

impl PaletteLayout {
    pub fn section_borders(&self, show_usage_panels: bool) -> SectionBorders {
        #[derive(Clone, Copy)]
        enum Section {
            Header,
            Error,
            Breadcrumb,
            Loading,
            Empty,
            Results,
            Mixer,
            Form,
            UsagePanels,
            Footer,
        }

        let mut sections = Vec::with_capacity(10);
        if self.header != HeaderLayout::None {
            sections.push(Section::Header);
        }
        if self.show_error {
            sections.push(Section::Error);
        }
        if self.show_breadcrumb {
            sections.push(Section::Breadcrumb);
        }
        if self.show_loading_state {
            sections.push(Section::Loading);
        }
        if self.show_empty_state {
            sections.push(Section::Empty);
        }
        if !matches!(self.results, ResultsLayout::None) {
            sections.push(Section::Results);
        }
        if self.show_mixer {
            sections.push(Section::Mixer);
        }
        if self.form.is_some() {
            sections.push(Section::Form);
        }
        if show_usage_panels {
            sections.push(Section::UsagePanels);
        }
        if self.show_footer {
            sections.push(Section::Footer);
        }

        let mut borders = SectionBorders::default();
        for (index, section) in sections.iter().enumerate() {
            let paints_top_next = matches!(
                sections.get(index + 1),
                Some(Section::UsagePanels | Section::Footer)
            );
            if paints_top_next {
                continue;
            }
            match section {
                Section::Header => borders.header_bottom = true,
                Section::Error => borders.error_bottom = true,
                Section::Loading => borders.loading_bottom = true,
                Section::Empty => borders.empty_bottom = true,
                _ => {}
            }
        }
        borders
    }
}

/// Exact height of the reference search bar shell.
pub const fn search_height(preview_has_sublabel: bool) -> f32 {
    if preview_has_sublabel {
        SEARCH_HEIGHT_WITH_PREVIEW_SUBLABEL
    } else {
        SEARCH_HEIGHT
    }
}

/// Exact height of the results list viewport for `item_count` rows.
pub fn results_list_height(item_count: usize) -> f32 {
    if item_count == 0 {
        return 0.0;
    }
    (RESULTS_LIST_PADDING_Y * 2.0 + RESULT_ROW_HEIGHT * item_count as f32)
        .min(RESULTS_LIST_MAX_HEIGHT)
}

/// Reference grid cell height (`min-height: 72px`, border-box).
pub fn grid_cell_height(has_icon: bool, has_sublabel: bool, label_lines: usize) -> f32 {
    let icon = if has_icon { GRID_ICON_SIZE } else { 0.0 };
    let label = 14.0 * label_lines.clamp(1, 2) as f32;
    let mut gaps = 0.0;
    if has_icon {
        gaps += 6.0;
    }
    if has_sublabel {
        gaps += 6.0;
    }
    let content = icon + label + if has_sublabel { 11.0 } else { 0.0 } + gaps;
    (content + GRID_CELL_PADDING_Y * 2.0 + 2.0).max(GRID_CELL_MIN_HEIGHT)
}

/// Total height of a grid with per-item cell heights (rows take the tallest
/// cell, matching CSS grid auto rows).
pub fn results_grid_height(columns: u32, cell_heights: &[f32]) -> f32 {
    if cell_heights.is_empty() {
        return 0.0;
    }
    let columns = columns.max(1) as usize;
    let mut rows: Vec<f32> = Vec::new();
    for row in cell_heights.chunks(columns) {
        rows.push(row.iter().copied().fold(GRID_CELL_MIN_HEIGHT, f32::max));
    }
    let row_count = rows.len() as f32;
    let total_gap = GRID_GAP * (row_count - 1.0).max(0.0);
    GRID_PADDING_Y * 2.0 + rows.iter().sum::<f32>() + total_gap
}

/// Pure height model for one form field (assumes descriptions fit on one line
/// unless a line count is supplied).
pub fn form_field_height(field: &FormField, description_lines: usize) -> f32 {
    let label = mono_normal_line(11.0);
    let control = match field.field_type {
        FormFieldType::Text => FORM_TEXT_INPUT_HEIGHT,
        FormFieldType::Textarea => FORM_TEXTAREA_HEIGHT,
        FormFieldType::Dropdown => FORM_DROPDOWN_HEIGHT,
        FormFieldType::Checkbox => FORM_CHECKBOX_ROW_HEIGHT,
    };
    let mut height = label + control + FORM_FIELD_GAP;
    if field.description.is_some() {
        let desc = 11.0 * 1.4 * description_lines.max(1) as f32;
        height += FORM_FIELD_GAP + desc;
    }
    height
}

/// Total natural height of the FormView stack (padding, gaps, submit button).
pub fn form_view_height(fields: &[FormField]) -> f32 {
    let mut height = FORM_PADDING_Y * 2.0 + FORM_SUBMIT_HEIGHT + FORM_SUBMIT_MARGIN_TOP;
    for field in fields {
        height += form_field_height(field, 1);
    }
    height += FORM_GAP * fields.len() as f32;
    height
}

/// Total palette content height; the window height is this value rounded up,
/// matching `Math.ceil(el.getBoundingClientRect().height)`.
pub fn content_height(layout: &PaletteLayout) -> f32 {
    let mut height = layout.header.height();
    if layout.show_error {
        height += STATE_PANEL_HEIGHT;
    }
    if layout.show_breadcrumb {
        height += BREADCRUMB_HEIGHT;
    }
    if layout.show_loading_state {
        height += STATE_PANEL_HEIGHT;
    }
    if layout.show_empty_state {
        height += STATE_PANEL_HEIGHT;
    }
    height += layout.results.height();
    if let Some(form) = &layout.form {
        height += form_view_height(&form.fields);
    }
    if layout.show_footer {
        height += FOOTER_HEIGHT;
    }
    height
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn window_height(layout: &PaletteLayout) -> i32 {
    (content_height(layout) * palette_scale()).ceil() as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use commandeer_core::palette::{FormField, FormFieldOption, FormFieldType};

    fn field(id: &str, field_type: FormFieldType, description: Option<&str>) -> FormField {
        FormField {
            id: id.into(),
            label: id.into(),
            field_type,
            placeholder: None,
            description: description.map(str::to_owned),
            default_value: None,
            options: Vec::new(),
        }
    }

    #[test]
    fn search_bar_height_tracks_preview_sublabel() {
        assert_eq!(search_height(false), 37.0);
        assert_eq!(search_height(true), 51.0);
        assert_eq!(HeaderLayout::Slider.height(), SLIDER_HEIGHT);
        assert_eq!(HeaderLayout::None.height(), 0.0);
    }

    #[test]
    fn results_list_height_caps_at_360_and_includes_padding() {
        assert_eq!(results_list_height(0), 0.0);
        assert_eq!(results_list_height(1), 34.0);
        assert_eq!(results_list_height(13), 346.0);
        assert_eq!(results_list_height(14), 360.0);
        assert_eq!(results_list_height(50), 360.0);
    }

    #[test]
    fn grid_heights_match_reference_min_height_and_rows() {
        assert_eq!(grid_cell_height(true, false, 1), 72.0);
        assert!((grid_cell_height(true, true, 1) - 83.0).abs() < 0.01);
        assert!((grid_cell_height(true, true, 2) - 97.0).abs() < 0.01);
        assert_eq!(results_grid_height(4, &[]), 0.0);
        // One row of 4 cells: 16 padding + 72.
        assert_eq!(results_grid_height(4, &[72.0, 72.0, 72.0, 72.0]), 88.0);
        // Two rows: 16 padding + 72 + 6 gap + 97.
        assert_eq!(
            results_grid_height(
                4,
                &[72.0; 4]
                    .iter()
                    .chain([97.0; 2].iter())
                    .copied()
                    .collect::<Vec<_>>()
            ),
            191.0
        );
    }

    #[test]
    fn form_height_sums_fields_gaps_and_submit() {
        let fields = vec![
            field("name", FormFieldType::Text, None),
            field("notes", FormFieldType::Textarea, Some("Help text")),
            field("enabled", FormFieldType::Checkbox, None),
        ];
        let name = form_field_height(&fields[0], 1);
        assert!(
            (name - (mono_normal_line(11.0) + FORM_FIELD_GAP + FORM_TEXT_INPUT_HEIGHT)).abs()
                < 0.01
        );
        let notes = form_field_height(&fields[1], 1);
        assert!(
            (notes
                - (mono_normal_line(11.0)
                    + FORM_FIELD_GAP
                    + FORM_TEXTAREA_HEIGHT
                    + FORM_FIELD_GAP
                    + 11.0 * 1.4))
                .abs()
                < 0.01
        );
        let tall = form_field_height(&fields[1], 2);
        assert!(tall > notes);
        let expected = FORM_PADDING_Y * 2.0
            + form_field_height(&fields[0], 1)
            + form_field_height(&fields[1], 1)
            + form_field_height(&fields[2], 1)
            + FORM_GAP * 3.0
            + FORM_SUBMIT_MARGIN_TOP
            + FORM_SUBMIT_HEIGHT;
        assert!((form_view_height(&fields) - expected).abs() < 0.01);
    }

    #[test]
    fn content_height_stacks_sections_and_rounds_up() {
        let layout = PaletteLayout {
            header: HeaderLayout::Search {
                preview_has_sublabel: false,
            },
            show_error: true,
            show_breadcrumb: true,
            show_loading_state: false,
            show_empty_state: false,
            results: ResultsLayout::List {
                item_count: 3,
                detail_height: 0.0,
            },
            form: None,
            show_mixer: false,
            show_footer: true,
        };
        let expected = SEARCH_HEIGHT
            + STATE_PANEL_HEIGHT
            + BREADCRUMB_HEIGHT
            + (8.0 + 26.0 * 3.0)
            + FOOTER_HEIGHT;
        assert!((content_height(&layout) - expected).abs() < 0.01);
        assert_eq!(window_height(&layout), expected.ceil() as i32);

        let list_with_detail = PaletteLayout {
            header: HeaderLayout::Search {
                preview_has_sublabel: false,
            },
            results: ResultsLayout::List {
                item_count: 2,
                detail_height: 120.0,
            },
            form: None,
            show_footer: true,
            ..Default::default()
        };
        assert_eq!(
            content_height(&list_with_detail),
            SEARCH_HEIGHT + 120.0 + FOOTER_HEIGHT
        );

        let form_layout = PaletteLayout {
            header: HeaderLayout::None,
            form: Some(FormLayout {
                fields: vec![field("a", FormFieldType::Text, None)],
                submit_label: Some("Submit".into()),
            }),
            show_footer: true,
            ..Default::default()
        };
        assert_eq!(
            content_height(&form_layout),
            form_view_height(&form_layout.form.as_ref().unwrap().fields) + FOOTER_HEIGHT
        );
        let _ = FormFieldOption {
            label: String::new(),
            value: String::new(),
        };
    }

    fn list_layout(header: HeaderLayout) -> PaletteLayout {
        PaletteLayout {
            header,
            show_footer: true,
            ..Default::default()
        }
    }

    #[test]
    fn adjacent_sections_paint_exactly_one_divider() {
        let search = HeaderLayout::Search {
            preview_has_sublabel: false,
        };
        // Directly above usage panels or the footer, the following top border
        // is the single divider; the header omits its bottom border.
        let header_only = list_layout(search);
        assert_eq!(header_only.section_borders(true), SectionBorders::default());
        assert_eq!(
            header_only.section_borders(false),
            SectionBorders::default()
        );
        let slider_only = list_layout(HeaderLayout::Slider);
        assert_eq!(slider_only.section_borders(true), SectionBorders::default());

        // Results separate the header from the next top-bordered section, so
        // the header keeps its own bottom divider.
        let with_results = PaletteLayout {
            results: ResultsLayout::List {
                item_count: 1,
                detail_height: 0.0,
            },
            ..header_only.clone()
        };
        assert!(with_results.section_borders(true).header_bottom);
        assert!(with_results.section_borders(false).header_bottom);

        // Breadcrumb has no border in the Default style: the search bottom
        // divider and the panel/footer top divider remain distinct lines.
        let with_breadcrumb = PaletteLayout {
            show_breadcrumb: true,
            ..header_only.clone()
        };
        let borders = with_breadcrumb.section_borders(true);
        assert!(borders.header_bottom);

        // Error state directly above panels/footer suppresses its bottom
        // border; the panel/footer top border is the single line at the seam.
        let with_error = PaletteLayout {
            show_error: true,
            ..header_only.clone()
        };
        let borders = with_error.section_borders(true);
        assert!(borders.header_bottom);
        assert!(!borders.error_bottom);
        let borders = with_error.section_borders(false);
        assert!(borders.header_bottom);
        assert!(!borders.error_bottom);

        // With a breadcrumb between the error panel and the panels, the error's
        // bottom border is the line above the breadcrumb and the panel top
        // border is the line below it.
        let with_error_breadcrumb = PaletteLayout {
            show_error: true,
            show_breadcrumb: true,
            ..header_only.clone()
        };
        let borders = with_error_breadcrumb.section_borders(true);
        assert!(borders.header_bottom);
        assert!(borders.error_bottom);
        let borders = with_error_breadcrumb.section_borders(false);
        assert!(borders.header_bottom);
        assert!(borders.error_bottom);

        let with_loading_and_results = PaletteLayout {
            show_loading_state: true,
            results: ResultsLayout::List {
                item_count: 2,
                detail_height: 0.0,
            },
            ..header_only.clone()
        };
        let borders = with_loading_and_results.section_borders(true);
        assert!(borders.header_bottom);
        assert!(borders.loading_bottom);

        let with_empty = PaletteLayout {
            show_empty_state: true,
            ..header_only.clone()
        };
        assert!(with_empty.section_borders(true).header_bottom);
        assert!(!with_empty.section_borders(true).empty_bottom);
        assert!(with_empty.section_borders(false).header_bottom);
        assert!(!with_empty.section_borders(false).empty_bottom);
    }
}
