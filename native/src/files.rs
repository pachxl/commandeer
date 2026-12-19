//! Isolated file provider services for the GPUI migration build.

use std::sync::atomic::{AtomicBool, Ordering};

use commandeer_core::{
    palette::{CommandSource, ItemPayload, PaletteItem},
    ranking::{SearchRecord, SearchSource, rank_global_file_items},
};
use commandeer_files::{
    ExplorerSession, FileIndex, FileResult, FileSearchService, IndexEvent, IndexManager,
    SearchLocations, explorer::list_files_recursive,
};
use commandeer_services::{AppPaths, ConfigService};

pub struct Files {
    search: FileSearchService,
    roots: Vec<String>,
    watcher: IndexManager,
    ready: AtomicBool,
}

impl Files {
    pub fn start(paths: AppPaths) -> Result<Self, String> {
        let locations = SearchLocations::under_home(paths.home_dir.clone());
        let config = ConfigService::new(paths.clone()).load_config();
        let roots = config.search_paths.unwrap_or_default();
        let index = FileIndex::open_at(paths.data_dir)?;
        let watcher = IndexManager::start_default(index.clone(), locations.collect_roots(&roots))?;
        Ok(Self {
            search: FileSearchService::without_everything(index, locations),
            roots,
            watcher,
            ready: AtomicBool::new(false),
        })
    }

    pub fn global(&self, query: &str) -> Result<Vec<PaletteItem>, String> {
        self.search
            .search_files(query, &self.roots)
            .map(|results| ranked(results, query))
    }

    pub fn indexed(&self, query: &str) -> Option<Vec<PaletteItem>> {
        while let Ok(event) = self.watcher.try_recv_event() {
            if let IndexEvent::Ready {
                scan_error: None, ..
            } = event
            {
                self.ready.store(true, Ordering::Relaxed);
            }
        }
        if !self.ready.load(Ordering::Relaxed) {
            return None;
        }
        let results = self.search.indexed_results(query).ok()?;
        (!results.is_empty()).then(|| ranked(results, query))
    }
}

fn ranked(results: Vec<FileResult>, query: &str) -> Vec<PaletteItem> {
    let items: Vec<_> = results
        .into_iter()
        .map(|file| {
            item(
                file.name,
                file.path.clone(),
                file.path,
                file.icon.unwrap_or_else(|| "file".into()),
            )
        })
        .collect();
    let records: Vec<_> = items.iter().map(record).collect();
    rank_global_file_items(&records, query)
        .into_iter()
        .map(|hit| items[hit.index].clone())
        .collect()
}

pub fn folder(snapshot: &ExplorerSession) -> Result<Vec<PaletteItem>, String> {
    let location = snapshot
        .location()
        .ok_or_else(|| "No File Explorer folder is focused".to_owned())?;
    Ok(list_files_recursive(&location, 50_000)?
        .into_iter()
        .map(|entry| {
            let mut row = item(
                entry.name,
                entry.path,
                entry.rel.clone(),
                if entry.is_dir {
                    "folder".into()
                } else {
                    "file".into()
                },
            );
            row.search_text = Some(entry.rel);
            row
        })
        .collect())
}

fn item(label: String, path: String, sublabel: String, icon: String) -> PaletteItem {
    let mut item = PaletteItem::new(format!("file:{path}"), label, icon);
    item.sublabel = Some(sublabel);
    item.icon_path = Some(path.clone());
    item.action_label = Some("Open".into());
    item.data = ItemPayload::Text(path);
    item.source = Some(CommandSource::File);
    item
}

pub fn record(item: &PaletteItem) -> SearchRecord {
    SearchRecord {
        id: item.id.as_str().to_owned(),
        label: item.label.clone(),
        sublabel: item.sublabel.clone(),
        search_text: item.search_text.clone(),
        source: Some(SearchSource::File),
    }
}
