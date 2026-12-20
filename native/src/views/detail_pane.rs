//! Reference `DetailPane.tsx` presentation for an already-loaded
//! [`DetailContent`] (this module performs no I/O).

use std::sync::Arc;

use commandeer_core::palette::{PaletteItem, PaletteMetadata};
use gpui::{AnyElement, FontWeight, RenderImage, div, img, prelude::*, relative, rgba};

use crate::theme::font_family_mono;
use crate::views::layout::scaled_px as px;
use crate::{
    theme::{FONT_FAMILY, PaletteTheme, parse_color},
    views::{
        layout::{
            DETAIL_PADDING_X, DETAIL_PADDING_Y, DETAIL_RADIUS, DETAIL_WIDTH_FRACTION,
            mono_normal_line, ui_normal_line,
        },
        markdown::{estimate_markdown_height, markdown_body},
    },
};

#[derive(Clone, Debug, Default)]
pub struct DetailFileInfo {
    pub is_dir: bool,
    pub size: u64,
    /// Pre-formatted locale date string (the view performs no clock/locale I/O).
    pub modified: Option<String>,
    pub path: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct DetailContent {
    pub title: String,
    pub image: Option<Arc<RenderImage>>,
    pub color: Option<String>,
    pub font_family: Option<String>,
    pub detail_markdown: Option<String>,
    pub preview_text: Option<String>,
    pub preview_is_markdown: bool,
    pub preview_error: bool,
    pub metadata: Vec<PaletteMetadata>,
    pub file_info: Option<DetailFileInfo>,
}

impl DetailContent {
    /// Copy the fields the reference DetailPane reads directly from an item.
    /// Image thumbnails, text previews, and file info stay caller-supplied.
    pub fn from_item(item: &PaletteItem) -> Self {
        Self {
            title: item.label.clone(),
            color: item.color.clone(),
            font_family: item.font_family.clone(),
            detail_markdown: item.detail_markdown.clone(),
            metadata: item.metadata.clone(),
            ..Self::default()
        }
    }

    pub fn has_content(&self) -> bool {
        self.image.is_some()
            || self.color.is_some()
            || self.font_family.is_some()
            || self.detail_markdown.is_some()
            || self.preview_text.is_some()
            || self.preview_error
            || !self.metadata.is_empty()
    }
}

pub fn is_image_path(path: &str) -> bool {
    let Some(ext) = path.rsplit('.').next().filter(|_| path.contains('.')) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico"
    )
}

const TEXT_EXTENSIONS: &[&str] = &[
    "txt", "md", "markdown", "json", "jsonc", "js", "jsx", "ts", "tsx", "mjs", "cjs", "html",
    "htm", "css", "scss", "sass", "less", "xml", "yaml", "yml", "toml", "ini", "cfg", "conf", "sh",
    "bash", "zsh", "fish", "ps1", "py", "rb", "go", "rs", "c", "cpp", "h", "hpp", "cs", "java",
    "kt", "swift", "php", "sql", "log",
];

pub fn is_text_path(path: &str) -> bool {
    let Some(ext) = path.rsplit('.').next().filter(|_| path.contains('.')) else {
        return false;
    };
    let ext = ext.to_ascii_lowercase();
    TEXT_EXTENSIONS.contains(&ext.as_str())
}

pub fn is_markdown_path(path: &str) -> bool {
    let Some(ext) = path.rsplit('.').next().filter(|_| path.contains('.')) else {
        return false;
    };
    matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown")
}

pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    let value = bytes as f64;
    if value >= KIB * KIB * KIB {
        format!("{:.2} GB", value / (KIB * KIB * KIB))
    } else if value >= KIB * KIB {
        format!("{:.2} MB", value / (KIB * KIB))
    } else if value >= KIB {
        format!("{:.1} KB", value / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn section_label(theme: &PaletteTheme, text: &str) -> AnyElement {
    div()
        .font_family(font_family_mono())
        .text_size(px(10.))
        .line_height(px(mono_normal_line(10.)))
        .text_color(theme.muted)
        .child(text.to_uppercase())
        .into_any_element()
}

fn markdown_block(theme: &PaletteTheme, label: &str, source: &str) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .w_full()
        .gap(px(6.))
        .child(section_label(theme, label))
        .child(markdown_body(source, theme))
        .into_any_element()
}

fn metadata_row(theme: &PaletteTheme, label: &str, value: &str) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .w_full()
        .gap(px(1.))
        .child(section_label(theme, label))
        .child(
            div()
                .w_full()
                .overflow_hidden()
                .font_family(font_family_mono())
                .text_size(px(12.))
                .line_height(px(mono_normal_line(12.)))
                .text_color(theme.foreground)
                .child(breakable_value(value)),
        )
        .into_any_element()
}

/// CSS `word-break: break-all` is not exposed by GPUI's text layout; adding
/// zero-width break opportunities after separators keeps long paths wrapping
/// inside the pane without changing how they read.
fn breakable_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 8);
    for ch in value.chars() {
        out.push(ch);
        if matches!(ch, '/' | '\\' | '_' | '-' | '.') {
            out.push('\u{200b}');
        }
    }
    out
}

fn image_display_size(image: &RenderImage, max_width: f32) -> (f32, f32) {
    let size = image.size(0);
    let width = size.width.0.max(0) as f32;
    let height = size.height.0.max(0) as f32;
    if width <= 0. || height <= 0. {
        return (0., 0.);
    }
    let scale = (max_width / width).min(140.0 / height).min(1.0);
    (width * scale, height * scale)
}

pub fn detail_pane(theme: &PaletteTheme, content: &DetailContent) -> AnyElement {
    if !content.has_content() {
        return div().into_any_element();
    }
    let inner_width =
        crate::views::layout::BASE_WIDTH * DETAIL_WIDTH_FRACTION - DETAIL_PADDING_X * 2.0 - 1.0;
    let mut pane = div()
        .id("palette-detail-pane")
        .debug_selector(|| "palette-detail-pane".into())
        .flex()
        .flex_col()
        .flex_shrink_0()
        .w(relative(DETAIL_WIDTH_FRACTION))
        .border_l_1()
        .border_color(theme.divider)
        .bg(theme.detail_bg)
        .px(px(DETAIL_PADDING_X))
        .py(px(DETAIL_PADDING_Y))
        .gap(px(10.))
        .overflow_y_scroll()
        .font_family(font_family_mono());

    if let Some(image) = &content.image {
        let (width, height) = image_display_size(image, inner_width);
        if width > 0. && height > 0. {
            pane = pane.child(
                img(image.clone())
                    .w(px(width))
                    .h(px(height))
                    .object_fit(gpui::ObjectFit::Contain)
                    .rounded(px(DETAIL_RADIUS))
                    .self_center(),
            );
        }
    }

    if let Some(color) = &content.color {
        let swatch_color = parse_color(color).unwrap_or(rgba(0x00000000));
        pane = pane.child(
            div()
                .flex()
                .flex_col()
                .w_full()
                .gap(px(6.))
                .child(section_label(theme, "Color"))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_shrink_0()
                                .size(px(40.))
                                .rounded(px(DETAIL_RADIUS))
                                .bg(swatch_color)
                                .border_1()
                                .border_color(theme.divider),
                        )
                        .child(
                            div()
                                .font_family(font_family_mono())
                                .text_size(px(12.))
                                .line_height(px(ui_normal_line(12.)))
                                .text_color(theme.foreground)
                                .child(color.clone()),
                        ),
                ),
        );
    }

    if let Some(font_family) = &content.font_family {
        pane = pane.child(
            div()
                .flex()
                .flex_col()
                .w_full()
                .gap(px(6.))
                .child(section_label(theme, "Font"))
                .child(
                    div()
                        .font_family(font_family.clone())
                        .text_size(px(24.))
                        .line_height(px(24. * 1.3))
                        .text_color(theme.foreground)
                        .child("Aa Bb Cc 123"),
                )
                .child(
                    div()
                        .font_family(font_family_mono())
                        .text_size(px(11.))
                        .line_height(px(mono_normal_line(11.)))
                        .text_color(theme.muted)
                        .child(font_family.clone()),
                ),
        );
    }

    if let Some(markdown) = &content.detail_markdown {
        pane = pane.child(markdown_block(theme, "Details", markdown));
    }

    if let Some(preview) = &content.preview_text {
        if content.preview_is_markdown {
            pane = pane.child(
                div()
                    .id("detail-preview-markdown-scroll")
                    .w_full()
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .child(markdown_block(theme, "Preview", preview)),
            );
        } else {
            pane = pane.child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .gap(px(6.))
                    .child(section_label(theme, "Preview"))
                    .child(
                        div()
                            .id("detail-preview-text-scroll")
                            .w_full()
                            .max_h(px(200.))
                            .overflow_y_scroll()
                            .p(px(8.))
                            .rounded(px(DETAIL_RADIUS))
                            .bg(rgba(0xffffff0a))
                            .border_1()
                            .border_color(theme.divider)
                            .font_family(font_family_mono())
                            .text_size(px(11.))
                            .line_height(px(mono_normal_line(11.)))
                            .text_color(theme.foreground)
                            .child(preview.clone()),
                    ),
            );
        }
    }

    if content.preview_error {
        pane = pane.child(
            div()
                .font_family(font_family_mono())
                .text_size(px(11.))
                .line_height(px(mono_normal_line(11.)))
                .text_color(theme.muted)
                .italic()
                .child("Preview unavailable"),
        );
    }

    pane = pane.child(
        div()
            .w_full()
            .truncate()
            .font_family(FONT_FAMILY)
            .text_size(px(13.))
            .line_height(px(ui_normal_line(13.)))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.foreground)
            .child(content.title.clone()),
    );

    for metadata in &content.metadata {
        pane = pane.child(metadata_row(theme, &metadata.label, &metadata.value));
    }

    if let Some(info) = &content.file_info {
        if !info.is_dir {
            pane = pane.child(metadata_row(theme, "Size", &format_bytes(info.size)));
        }
        if let Some(modified) = &info.modified {
            pane = pane.child(metadata_row(theme, "Modified", modified));
        }
        if let Some(path) = &info.path {
            pane = pane.child(metadata_row(theme, "Path", path));
        }
    }

    pane.into_any_element()
}

fn estimate_text_lines(text: &str, avg_char: f32, width: f32) -> usize {
    let mut lines = 0usize;
    for paragraph in text.split('\n') {
        let chars = paragraph.chars().count() as f32;
        lines += ((chars * avg_char) / width.max(40.0)).ceil().max(1.0) as usize;
    }
    lines.max(1)
}

/// Deterministic height estimate for window sizing when DetailPane is shown;
/// callers that know the measured height can pass it directly to the layout
/// model instead.
pub fn detail_pane_height(content: &DetailContent, total_width: f32) -> f32 {
    if !content.has_content() {
        return 0.0;
    }
    let inner_width = total_width * DETAIL_WIDTH_FRACTION - DETAIL_PADDING_X * 2.0 - 1.0;
    let mut sections: Vec<f32> = Vec::new();
    if let Some(image) = &content.image {
        let (_, height) = image_display_size(image, inner_width);
        if height > 0. {
            sections.push(height);
        }
    }
    if content.color.is_some() {
        sections.push(mono_normal_line(10.) + 6.0 + 40.0);
    }
    if content.font_family.is_some() {
        sections.push(mono_normal_line(10.) + 6.0 + 24.0 * 1.3 + 6.0 + mono_normal_line(11.));
    }
    if let Some(markdown) = &content.detail_markdown {
        sections
            .push(mono_normal_line(10.) + 6.0 + estimate_markdown_height(markdown, inner_width));
    }
    if let Some(preview) = &content.preview_text {
        if content.preview_is_markdown {
            let body = estimate_markdown_height(preview, inner_width).min(240.0);
            sections.push(mono_normal_line(10.) + 6.0 + body);
        } else {
            let lines = estimate_text_lines(preview, 6.1, inner_width) as f32;
            let pre_height = (16.0 + 2.0 + lines * mono_normal_line(11.)).min(200.0);
            sections.push(mono_normal_line(10.) + 6.0 + pre_height);
        }
    }
    if content.preview_error {
        sections.push(mono_normal_line(11.));
    }
    sections.push(ui_normal_line(13.));
    for metadata in &content.metadata {
        let lines = estimate_text_lines(&metadata.value, 6.1, inner_width) as f32;
        sections.push(mono_normal_line(10.) + 1.0 + lines * mono_normal_line(12.));
    }
    if let Some(info) = &content.file_info {
        if !info.is_dir {
            sections.push(mono_normal_line(10.) + 1.0 + mono_normal_line(12.));
        }
        if let Some(modified) = &info.modified {
            let lines = estimate_text_lines(modified, 6.1, inner_width) as f32;
            sections.push(mono_normal_line(10.) + 1.0 + lines * mono_normal_line(12.));
        }
        if let Some(path) = &info.path {
            let lines = estimate_text_lines(path, 6.1, inner_width) as f32;
            sections.push(mono_normal_line(10.) + 1.0 + lines * mono_normal_line(12.));
        }
    }
    let gaps = 10.0 * (sections.len().saturating_sub(1)) as f32;
    DETAIL_PADDING_Y * 2.0 + sections.iter().sum::<f32>() + gaps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bytes_like_reference_format_bytes() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(1024 * 1024), "1.00 MB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.00 GB");
    }

    #[test]
    fn path_predicates_match_reference_sets() {
        assert!(is_image_path("C:\\Pictures\\a.PNG"));
        assert!(is_image_path("photo.jpeg"));
        assert!(!is_image_path("readme.md"));
        assert!(is_text_path("src/main.rs"));
        assert!(is_text_path("notes.markdown"));
        assert!(!is_text_path("binary.exe"));
        assert!(is_markdown_path("README.MD"));
        assert!(is_markdown_path("doc.markdown"));
        assert!(!is_markdown_path("main.rs"));
        assert!(!is_image_path("noext"));
    }

    #[test]
    fn detail_content_from_item_and_has_content() {
        let mut item = PaletteItem::new("note:1", "Hello", "note");
        item.detail_markdown = Some("**hi**".into());
        item.metadata.push(PaletteMetadata {
            label: "Kind".into(),
            value: "Note".into(),
        });
        let content = DetailContent::from_item(&item);
        assert!(content.has_content());
        assert_eq!(content.title, "Hello");
        assert_eq!(content.detail_markdown.as_deref(), Some("**hi**"));
        assert!(detail_pane_height(&content, 669.0) > 40.0);
        assert_eq!(detail_pane_height(&DetailContent::default(), 669.0), 0.0);
    }
}
