//! Reference `SearchInput.tsx` Default header.

use commandeer_core::palette::LivePreview;
use gpui::{AnyElement, Entity, FontWeight, div, prelude::*, relative};

use crate::views::layout::scaled_px as px;
use crate::{
    input::TextInput,
    theme::{FONT_FAMILY, PaletteTheme},
    views::{
        icons::{search_leading_icon, search_spinner},
        layout::SEARCH_ICON_SIZE,
    },
};

pub fn search_bar(
    theme: &PaletteTheme,
    input: Entity<TextInput>,
    loading: bool,
    preview: Option<&LivePreview>,
    bottom_border: bool,
) -> AnyElement {
    let has_sublabel = preview
        .and_then(|preview| preview.sublabel.as_ref())
        .is_some();
    let height = crate::views::layout::search_height(has_sublabel);
    let leading = if loading {
        search_spinner(SEARCH_ICON_SIZE, theme.muted)
    } else {
        search_leading_icon(SEARCH_ICON_SIZE, theme.muted)
    };
    let mut shell = div()
        .debug_selector(|| "palette-search-bar".into())
        .flex()
        .items_center()
        .flex_shrink_0()
        .w_full()
        .h(px(height))
        .gap(px(10.))
        .px(px(14.))
        .py(px(8.))
        .overflow_hidden();
    if bottom_border {
        // Fixed border-box height keeps this divider inside SEARCH_HEIGHT.
        shell = shell.border_b_1().border_color(theme.divider);
    }
    shell = shell.child(leading).child(
        div()
            .flex_1()
            .min_w(px(0.))
            .h(px(20.))
            .font_family(FONT_FAMILY)
            .text_size(px(15.))
            .line_height(px(20.))
            .font_weight(FontWeight::NORMAL)
            .text_color(theme.foreground)
            .child(input),
    );
    if let Some(preview) = preview {
        let mut column = div()
            .flex()
            .flex_col()
            .items_end()
            .flex_shrink_0()
            .max_w(relative(0.45))
            .min_w(px(0.))
            .child(
                div()
                    .max_w(relative(1.))
                    .truncate()
                    .font_family(FONT_FAMILY)
                    .text_size(px(15.))
                    .line_height(px(20.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .child(preview.label.clone()),
            );
        if let Some(sublabel) = &preview.sublabel {
            column = column.child(
                div()
                    .max_w(relative(1.))
                    .truncate()
                    .font_family(FONT_FAMILY)
                    .text_size(px(11.))
                    .line_height(px(14.))
                    .text_color(theme.muted)
                    .child(sublabel.clone()),
            );
        }
        shell = shell.child(column);
    }
    shell.into_any_element()
}
