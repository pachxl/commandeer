//! Resolve visible-row icons without holding up result publication.

use std::{collections::HashMap, sync::Arc};

use base64::{Engine, engine::general_purpose::STANDARD};
use commandeer_core::ranking::SearchRecord;
use commandeer_files::IconService;
use gpui::{BackgroundExecutor, RenderImage, Task};

pub type Icon = Arc<RenderImage>;
type ResolvedIcon = (String, Option<Icon>);

pub struct Icons {
    resolver: Arc<IconService>,
    cache: HashMap<String, Option<Icon>>,
    pending: Vec<String>,
}

impl Icons {
    pub fn new() -> Self {
        Self {
            resolver: Arc::new(IconService::windows(
                std::env::current_exe().ok(),
                Some(include_bytes!("../../src-tauri/icons/128x128.png")),
            )),
            cache: HashMap::new(),
            pending: Vec::new(),
        }
    }

    pub fn icon(&self, id: &str) -> Option<Icon> {
        self.cache.get(id).cloned().flatten()
    }

    pub fn pause(&mut self) {
        self.pending.clear();
    }

    pub fn insert(&mut self, id: String, image: Option<Icon>) {
        if self.cache.len() >= 256 && !self.cache.contains_key(&id) {
            self.cache.retain(|key, _| self.pending.contains(key));
        }
        self.cache.insert(id, image);
    }

    pub fn request(
        &mut self,
        visible: &[SearchRecord],
        executor: &BackgroundExecutor,
    ) -> Option<(Task<()>, async_channel::Receiver<ResolvedIcon>)> {
        let rows: Vec<_> = visible
            .iter()
            .filter(|row| {
                !self.cache.contains_key(&row.id)
                    && (row.id.starts_with("app:") || row.id.starts_with("file:"))
            })
            .map(|row| row.id.clone())
            .collect();
        if rows == self.pending {
            return None;
        }
        self.pending.clone_from(&rows);
        let (tx, rx) = async_channel::bounded(rows.len().max(1));
        let resolver = self.resolver.clone();
        let task = executor.spawn(async move {
            for id in rows {
                if tx.is_closed() {
                    return;
                }
                let icon = id
                    .split_once(':')
                    .and_then(|(_, path)| decode_icon(&resolver, path));
                if tx.send((id, icon)).await.is_err() {
                    return;
                }
            }
        });
        Some((task, rx))
    }
}

fn decode_icon(resolver: &IconService, path: &str) -> Option<Icon> {
    let data_url = resolver.path_icon(path)?;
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
