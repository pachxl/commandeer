//! Reference `ResultRow.tsx` (Default style).

use std::{rc::Rc, sync::Arc};

use commandeer_core::palette::PaletteItem;
use gpui::{
    AnyElement, BoxShadow, CursorStyle, FontWeight, RenderImage, Rgba, Role, SharedString, div,
    img, prelude::*, rgba,
};

use crate::theme::font_family_mono;
use crate::views::layout::scaled_px as px;
use crate::{
    theme::{FONT_FAMILY, PaletteTheme, parse_color},
    views::{
        highlighted_label::highlighted_label,
        icons::{has_icon, icon},
        layout::{
            ACCESSORY_FONT_SIZE, ACCESSORY_RADIUS, LABEL_FONT_SIZE, RESULT_ROW_HEIGHT, ROW_GAP,
            ROW_PADDING_X, ROW_RADIUS, SUBLABEL_FONT_SIZE, mono_normal_line,
        },
    },
};

pub type RowSelectCallback = Rc<dyn Fn(usize, &mut gpui::Window, &mut gpui::App)>;

fn css_color(value: Option<&String>) -> Option<Rgba> {
    value.and_then(|value| parse_color(value))
}

/// Render one Default result row. `icon_image` is an optional pre-resolved
/// shell/app icon for this item (views perform no I/O).
pub fn result_row(
    item: &PaletteItem,
    index: usize,
    selected: bool,
    query: Option<&str>,
    icon_image: Option<Arc<RenderImage>>,
    theme: &PaletteTheme,
    on_select: RowSelectCallback,
    on_hover: RowSelectCallback,
) -> AnyElement {
    let background = if selected {
        theme.row_selected_bg
    } else {
        rgba(0x00000000)
    };
    let fg = if selected {
        theme.row_selected_fg
    } else {
        theme.foreground
    };
    let sub_fg = if selected {
        theme.row_selected_sublabel_fg
    } else {
        theme.muted
    };
    let icon_color = css_color(item.icon_color.as_ref())
        .or_else(|| css_color(item.color.as_ref()))
        .unwrap_or(if selected {
            theme.row_selected_fg
        } else {
            sub_fg
        });

    let display_icon = item.icon.as_str();
    let icon_well = if !display_icon.is_empty() || icon_image.is_some() {
        let mut well = div()
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .size(px(18.))
            .font_family(FONT_FAMILY)
            .text_size(px(14.))
            .line_height(px(crate::views::layout::ui_normal_line(14.)))
            .text_color(icon_color);
        if let Some(image) = icon_image {
            well = well.child(img(image).size_full().object_fit(gpui::ObjectFit::Contain));
        } else if display_icon.starts_with("data:") {
            // Pre-resolved data URLs are supplied via `icon_image`.
        } else if has_icon(display_icon) {
            well = well.child(icon(display_icon, 16., icon_color));
        } else {
            well = well.child(display_icon.to_owned());
        }
        Some(well)
    } else {
        None
    };

    let mut content = div()
        .flex()
        .items_baseline()
        .flex_1()
        .min_w(px(0.))
        .gap(px(6.))
        .overflow_hidden()
        .child(highlighted_label(
            &item.label,
            query,
            selected,
            fg,
            theme.accent,
            LABEL_FONT_SIZE,
            LABEL_FONT_SIZE * 1.3,
            FONT_FAMILY,
        ));
    if let Some(sublabel) = &item.sublabel {
        content = content.child(
            div()
                .ml_auto()
                .min_w(px(0.))
                .flex_shrink_0()
                .truncate()
                .font_family(font_family_mono())
                .text_size(px(SUBLABEL_FONT_SIZE))
                .line_height(px(mono_normal_line(SUBLABEL_FONT_SIZE)))
                .text_color(sub_fg)
                .child(sublabel.clone()),
        );
    }

    let debug_row = format!("result-row-{index}");
    let mut row = div()
        .id(SharedString::from(format!(
            "result-row-{index}-{}",
            item.id.as_str()
        )))
        .debug_selector(move || debug_row)
        .role(Role::ListBoxOption)
        .aria_label(SharedString::from(item.label.clone()))
        .aria_selected(selected)
        .flex()
        .items_center()
        .w_full()
        .h(px(RESULT_ROW_HEIGHT))
        .gap(px(ROW_GAP))
        .px(px(ROW_PADDING_X))
        .py(px((RESULT_ROW_HEIGHT - 18.) / 2.))
        .rounded(px(ROW_RADIUS))
        .cursor(CursorStyle::PointingHand)
        .bg(background)
        .when(!selected, |row| {
            row.hover(|style| style.bg(theme.row_hover_bg))
        })
        .text_color(fg);

    if let Some(icon_well) = icon_well {
        row = row.child(icon_well);
    }
    if item.running {
        let mut dot = div()
            .flex_shrink_0()
            .size(px(6.))
            .rounded_full()
            .bg(if selected {
                theme.row_selected_fg
            } else {
                theme.row_active_indicator_bg
            });
        if !selected {
            dot = dot.shadow(vec![
                BoxShadow::new(px(0.), px(0.), rgba(0x30d158e6).into()).blur_radius(px(4.)),
            ]);
        }
        row = row.child(dot);
    }
    row = row.child(content);

    if !item.accessories.is_empty() {
        let mut accessories = div().flex().items_center().flex_shrink_0().gap(px(6.));
        for accessory in &item.accessories {
            let color = css_color(accessory.color.as_ref()).unwrap_or(sub_fg);
            let mut badge = div()
                .flex()
                .items_center()
                .flex_shrink_0()
                .gap(px(4.))
                .px(px(5.))
                .py(px(1.))
                .rounded(px(ACCESSORY_RADIUS))
                .bg(theme.accessory_bg)
                .font_family(font_family_mono())
                .text_size(px(ACCESSORY_FONT_SIZE))
                .line_height(px(mono_normal_line(ACCESSORY_FONT_SIZE)))
                .text_color(color)
                .whitespace_nowrap();
            if let Some(icon_name) = accessory.icon.as_deref()
                && has_icon(icon_name)
            {
                badge = badge.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(10.))
                        .child(icon(icon_name, 10., color)),
                );
            }
            if let Some(text) = &accessory.text {
                badge = badge.child(text.clone());
            }
            accessories = accessories.child(badge);
        }
        row = row.child(accessories);
    }

    if item.is_folder {
        row = row.child(
            div()
                .flex_shrink_0()
                .font_family(FONT_FAMILY)
                .text_size(px(LABEL_FONT_SIZE))
                .line_height(px(LABEL_FONT_SIZE * 1.3))
                .font_weight(FontWeight::NORMAL)
                .text_color(sub_fg)
                .child("›"),
        );
    }

    let select_callback = on_select.clone();
    let hover_callback = on_hover;
    row = row
        .on_click(move |_, window, cx| {
            select_callback(index, window, cx);
        })
        .on_mouse_move(move |_, window, cx| {
            if !selected {
                hover_callback(index, window, cx);
            }
        });
    row.into_any_element()
}
