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
use gpui::RenderImage;

use crate::views::results_list::IconMap;

pub(crate) type Icon = Arc<RenderImage>;

const MAX_CACHE_ENTRIES: usize = 512;
const MAX_IN_FLIGHT: usize = 16;

#[derive(Clone, PartialEq, Eq)]
enum Source {
    Path(String),
    DataUrl(String),
}

struct CacheEntry {
    icon: Option<Icon>,
    last_used: u64,
}

#[derive(Clone, PartialEq, Eq)]
struct RowIcon {
    id: String,
    key: String,
    source: Source,
}

struct RowsCache {
    rows: Arc<Vec<ViewModelRow>>,
    entries: Vec<Option<RowIcon>>,
}

pub(crate) struct IconJob {
    key: String,
    source: Source,
}

#[cfg(test)]
impl IconJob {
    pub(crate) fn key(&self) -> &str {
        &self.key
    }
}

pub(crate) type IconResult = (String, Option<Icon>);

pub struct IconLoader {
    enabled: bool,
    resolver: Arc<IconService>,
    cache: HashMap<String, CacheEntry>,
    pending: HashSet<String>,
    visible_keys: HashSet<String>,
    tick: u64,
    revision: u64,
    session: u64,
    rows: Option<RowsCache>,
    map_cache: Option<(u64, IconMap)>,
    jobs_tx: Option<async_channel::Sender<IconJob>>,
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
            visible_keys: HashSet::new(),
            tick: 0,
            revision: 0,
            session: 1,
            rows: None,
            map_cache: None,
            jobs_tx: None,
        }
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    pub(crate) fn session(&self) -> u64 {
        self.session
    }

    pub(crate) fn pause(&mut self) {
        self.session = self.session.wrapping_add(1);
        self.pending.clear();
        self.jobs_tx = None;
    }

    pub(crate) fn resolver(&self) -> Arc<IconService> {
        Arc::clone(&self.resolver)
    }

    pub(crate) fn attach_worker(&mut self, jobs_tx: async_channel::Sender<IconJob>) {
        self.jobs_tx = Some(jobs_tx);
    }

    pub(crate) fn has_worker(&self) -> bool {
        self.jobs_tx.is_some()
    }

    pub(crate) fn send_jobs(&mut self, jobs: Vec<IconJob>) {
        let Some(tx) = self.jobs_tx.clone() else {
            for job in &jobs {
                self.pending.remove(&job.key);
            }
            return;
        };
        for job in jobs {
            let key = job.key.clone();
            if tx.try_send(job).is_err() {
                self.pending.remove(&key);
            }
        }
    }

    /// Request missing icons for `rows`, visiting `order` first (visible rows
    /// around the selection/scroll offset). Duplicate keys and cached entries
    /// are skipped, and outstanding work is bounded.
    pub(crate) fn take_jobs(
        &mut self,
        rows: &Arc<Vec<ViewModelRow>>,
        order: &[usize],
    ) -> Vec<IconJob> {
        if !self.enabled {
            return Vec::new();
        }
        self.prepare_rows(rows);
        let Some(cached) = self.rows.as_ref() else {
            return Vec::new();
        };
        let mut seen = HashSet::new();
        let mut jobs = Vec::new();
        for &index in order {
            if self.pending.len() + jobs.len() >= MAX_IN_FLIGHT {
                break;
            }
            let Some(Some(entry)) = cached.entries.get(index) else {
                continue;
            };
            if self.cache.contains_key(entry.key.as_str())
                || self.pending.contains(entry.key.as_str())
                || !seen.insert(entry.key.as_str())
            {
                continue;
            }
            jobs.push(IconJob {
                key: entry.key.clone(),
                source: entry.source.clone(),
            });
        }
        for job in &jobs {
            self.pending.insert(job.key.clone());
        }
        jobs
    }

    pub(crate) fn icon_map(&mut self, rows: &Arc<Vec<ViewModelRow>>) -> IconMap {
        self.prepare_rows(rows);
        if let Some((revision, map)) = &self.map_cache
            && *revision == self.revision
        {
            return Rc::clone(map);
        }
        let mut map = HashMap::new();
        if let Some(cached) = self.rows.as_ref() {
            for entry in cached.entries.iter().flatten() {
                if let Some(icon) = self
                    .cache
                    .get(entry.key.as_str())
                    .and_then(|entry| entry.icon.as_ref())
                {
                    map.insert(entry.id.clone(), Arc::clone(icon));
                }
            }
        }
        let map = Rc::new(map);
        self.map_cache = Some((self.revision, Rc::clone(&map)));
        map
    }

    fn prepare_rows(&mut self, rows: &Arc<Vec<ViewModelRow>>) {
        if let Some(cached) = &self.rows
            && Arc::ptr_eq(&cached.rows, rows)
        {
            return;
        }
        let entries: Vec<Option<RowIcon>> = rows
            .iter()
            .map(|row| {
                icon_source(&row.item).map(|(key, source)| RowIcon {
                    id: row.item.id.as_str().to_owned(),
                    key,
                    source,
                })
            })
            .collect();
        let unchanged = self
            .rows
            .as_ref()
            .is_some_and(|cached| cached.entries == entries);
        if !unchanged {
            self.visible_keys = entries
                .iter()
                .filter_map(|entry| entry.as_ref().map(|entry| entry.key.clone()))
                .collect();
            self.tick = self.tick.wrapping_add(1);
            for key in &self.visible_keys {
                if let Some(entry) = self.cache.get_mut(key) {
                    entry.last_used = self.tick;
                }
            }
            self.map_cache = None;
        }
        self.rows = Some(RowsCache {
            rows: Arc::clone(rows),
            entries,
        });
    }

    #[cfg(test)]
    pub(crate) fn insert(&mut self, key: &str, icon: Option<Icon>) {
        self.pending.remove(key);
        self.tick = self.tick.wrapping_add(1);
        self.cache.insert(
            key.to_owned(),
            CacheEntry {
                icon,
                last_used: self.tick,
            },
        );
        self.revision = self.revision.wrapping_add(1);
        self.map_cache = None;
        self.evict();
    }

    /// Cache an icon result from a background batch. Results for keys outside
    /// the current rows are stored quietly so returning to those rows paints
    /// them without another request; only keys used by current rows invalidate
    /// the icon map. Returns whether the current rows use `key`.
    pub(crate) fn cache_result(&mut self, key: &str, icon: Option<Icon>) -> bool {
        self.pending.remove(key);
        self.tick = self.tick.wrapping_add(1);
        self.cache.insert(
            key.to_owned(),
            CacheEntry {
                icon,
                last_used: self.tick,
            },
        );
        let used = self.visible_keys.contains(key);
        if used {
            self.revision = self.revision.wrapping_add(1);
            self.map_cache = None;
        }
        self.evict();
        used
    }

    fn evict(&mut self) {
        if self.cache.len() <= MAX_CACHE_ENTRIES {
            return;
        }
        let mut evictable: Vec<(bool, u64, String)> = self
            .cache
            .iter()
            .filter(|(key, _)| !self.visible_keys.contains(key.as_str()))
            .map(|(key, entry)| (entry.icon.is_some(), entry.last_used, key.clone()))
            .collect();
        // Drop failed lookups first, then the least recently used icons, and
        // never evict keys needed by the current rows.
        evictable.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        let mut excess = self.cache.len() - MAX_CACHE_ENTRIES;
        for (_, _, key) in evictable {
            if excess == 0 {
                break;
            }
            self.cache.remove(&key);
            excess -= 1;
        }
    }

    #[cfg(test)]
    pub(crate) fn cache_contains_icon(&self, key: &str) -> bool {
        self.cache
            .get(key)
            .is_some_and(|entry| entry.icon.is_some())
    }

    #[cfg(test)]
    pub(crate) fn cache_len(&self) -> usize {
        self.cache.len()
    }
}

pub(crate) fn resolve_job(job: IconJob, resolver: &IconService) -> IconResult {
    let icon = match job.source {
        Source::Path(path) => resolver.path_icon(&path).and_then(|url| decode(&url)),
        Source::DataUrl(url) => decode(&url),
    };
    (job.key, icon)
}

#[cfg(test)]
pub(crate) fn test_icon() -> Icon {
    let pixels = image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 0, 0, 255]));
    Arc::new(RenderImage::new([image::Frame::new(pixels)]))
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
