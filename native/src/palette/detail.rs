//! Background detail-pane loading (file metadata, text preview, image
//! thumbnail). Runs on the GPUI background executor; the UI thread only
//! receives already-decoded values and `RenderImage`s.

use std::sync::Arc;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use commandeer_core::palette::{ItemPayload, PaletteItem};
use commandeer_services::read_text_preview;
use gpui::RenderImage;

use crate::views::{DetailContent, DetailFileInfo, is_image_path, is_markdown_path, is_text_path};

fn item_path(item: &PaletteItem) -> Option<String> {
    match &item.data {
        ItemPayload::Text(path) => Some(path.clone()),
        _ => item.id.as_str().strip_prefix("file:").map(str::to_owned),
    }
}

pub fn base_content(item: &PaletteItem) -> DetailContent {
    let mut content = DetailContent::from_item(item);
    if let Some(path) = item_path(item)
        && is_image_path(&path)
    {
        // The pane renders as soon as it knows this is an image; the image
        // arrives from the worker.
        content.file_info.get_or_insert_with(Default::default);
    }
    content
}

pub fn load_detail(item: PaletteItem) -> DetailContent {
    let mut content = DetailContent::from_item(&item);
    let Some(path) = item_path(&item) else {
        return content;
    };
    let image = is_image_path(&path);
    let text = is_text_path(&path);
    let is_file = item
        .source
        .is_some_and(|source| source == commandeer_core::palette::CommandSource::File);
    if (is_file || image || text)
        && let Ok(info) = commandeer_files::file_info(&path)
    {
        if let Some(thumbnail) = info.thumbnail.as_deref() {
            content.image = decode_image(thumbnail);
        }
        content.file_info = Some(DetailFileInfo {
            is_dir: info.is_dir,
            size: info.size,
            modified: info.modified.as_deref().map(format_modified),
            path: Some(path.clone()),
        });
    }
    if text {
        match read_text_preview(&path) {
            Ok(preview) => {
                content.preview_is_markdown = is_markdown_path(&path);
                content.preview_text = Some(preview);
            }
            Err(_) => {
                content.preview_error = true;
            }
        }
    }
    content
}

fn format_modified(value: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(value)
        .map(|parsed| {
            parsed
                .with_timezone(&chrono::Local)
                .format("%m/%d/%Y, %I:%M:%S %p")
                .to_string()
        })
        .unwrap_or_else(|_| value.to_string())
}

fn decode_image(data_url: &str) -> Option<Arc<RenderImage>> {
    let payload = data_url.strip_prefix("data:image/png;base64,")?;
    let bytes = STANDARD.decode(payload).ok()?;
    let mut pixels = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
        .ok()?
        .into_rgba8();
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new([image::Frame::new(pixels)])))
}
