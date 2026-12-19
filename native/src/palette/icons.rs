//! Visible-row shell icon loading on a background worker. The palette never
//! reads icons or touches the filesystem on the UI thread.

use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use commandeer_core::palette::PaletteItem;
use commandeer_engine::ViewModelRow;
use commandeer_files::IconService;
use gpui::{BackgroundExecutor, RenderImage, Task};

type Icon = Arc<RenderImage>;
pub type IconBatch = (Task<()>, async_channel::Receiver<(String, Option<Icon>)>);

#[derive(Clone)]
enum Source {
    Path(String),
    DataUrl(String),
}

pub struct IconLoader {
    enabled: bool,
    resolver: Arc<IconService>,
    cache: HashMap<String, Option<Icon>>,
    pending: HashSet<String>,
}

impl IconLoader {
    pub fn new(enabled: bool) -> Self {
        let resolver = Arc::new(IconService::windows(
            std::env::current_exe().ok(),
            Some(include_bytes!("../../../src-tauri/icons/128x128.png")),
        ));
        Self {
            enabled,
            resolver,
            cache: HashMap::new(),
            pending: HashSet::new(),
        }
    }

    pub fn pause(&mut self) {
        self.pending.clear();
    }

    pub fn icon_map(&self, rows: &[ViewModelRow]) -> Rc<HashMap<String, Icon>> {
        let mut map = HashMap::new();
        for row in rows {
            if let Some((key, _)) = icon_source(&row.item)
                && let Some(Some(icon)) = self.cache.get(&key)
            {
                map.insert(row.item.id.as_str().to_owned(), Arc::clone(icon));
            }
        }
        Rc::new(map)
    }

    pub fn insert(&mut self, key: &str, icon: Option<Icon>) {
        self.pending.remove(key);
        if self.cache.len() >= 512 && !self.cache.contains_key(key) {
            self.cache.retain(|_, value| value.is_none());
        }
        self.cache.insert(key.to_owned(), icon);
    }

    pub fn request(
        &mut self,
        rows: &[ViewModelRow],
        executor: &BackgroundExecutor,
    ) -> Option<IconBatch> {
        if !self.enabled {
            return None;
        }
        let mut jobs: Vec<(String, Source)> = Vec::new();
        self.pending.clear();
        for row in rows {
            let Some((key, source)) = icon_source(&row.item) else {
                continue;
            };
            if self.cache.contains_key(&key) {
                continue;
            }
            if jobs.iter().any(|(queued, _)| queued == &key) {
                continue;
            }
            jobs.push((key, source));
        }
        if jobs.is_empty() {
            return None;
        }
        for (key, _) in &jobs {
            self.pending.insert(key.clone());
        }
        let (tx, rx) = async_channel::bounded(jobs.len().max(1));
        let resolver = Arc::clone(&self.resolver);
        let task = executor.spawn(async move {
            for (key, source) in jobs {
                if tx.is_closed() {
                    return;
                }
                let icon = match source {
                    Source::Path(path) => resolver.path_icon(&path).and_then(|url| decode(&url)),
                    Source::DataUrl(url) => decode(&url),
                };
                if tx.send((key, icon)).await.is_err() {
                    return;
                }
            }
        });
        Some((task, rx))
    }
}

fn icon_source(item: &PaletteItem) -> Option<(String, Source)> {
    if item.icon.starts_with("data:image/png;base64,") {
        return Some((
            format!("item-data:{}", item.id.as_str()),
            Source::DataUrl(item.icon.clone()),
        ));
    }
    let path = item.icon_path.as_deref()?;
    if path.is_empty() {
        return None;
    }
    let extension = path
        .rsplit(['/', '\\'])
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .map(|(_, ext)| ext.to_lowercase())
        .unwrap_or_default();
    let key = if extension == "app" {
        path.to_lowercase()
    } else if item.icon == "folder" {
        ":folder:".to_owned()
    } else if path.to_lowercase().starts_with("shell:")
        || matches!(extension.as_str(), "exe" | "lnk" | "desktop" | "")
    {
        path.to_lowercase()
    } else {
        extension
    };
    Some((key, Source::Path(path.to_owned())))
}

fn decode(data_url: &str) -> Option<Icon> {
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
