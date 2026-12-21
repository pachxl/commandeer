//! Pure palette view-model projection matching `src/components/Palette.tsx`.
//!
//! Prepared search records, ranked results and visible rows are cached by
//! explicit revisions so selection-only changes reuse the same row `Arc`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use commandeer_core::palette::{
    ActionItem, CacheKey, Command, CommandSource, FALLBACK_SEARCH_FOLDER_ID,
    FALLBACK_SHOW_ALL_FILES_ID, ItemId, ItemPayload, LivePreview, MAX_VISIBLE_ITEMS, PaletteItem,
    PaletteState, PendingConfirmation, SETTINGS_COMMAND_ID, SessionId, StepId, StepInstanceId,
    StepKind, VOLUME_MIXER_COMMAND_ID, build_root_fallback_items, command_to_item,
    query_has_file_intent, search_folder_item, show_all_files_item,
};
use commandeer_core::perf::{self, Mark};
use commandeer_core::ranking::{
    FrecencyStore, HighlightSegment, MatchClass, PreparedHighlightQuery, PreparedHighlightText,
    PreparedRootRecord, PreparedStepRecord, RankedMatch, RankingScratch, SearchRecord,
    SearchSource, build_query_results_prepared, build_query_results_prepared_subset,
    can_narrow_ranked_query, get_highlight_positions_prepared, highlight_segments, js_trim,
    rank_step_items_prepared, rank_step_items_prepared_subset,
};
use commandeer_providers::{FeatureFlags, ProviderCommand};
use commandeer_services::CommandOverride as StoreCommandOverride;

use crate::catalog::Catalog;
use crate::inline_files::inline_file_insert_position;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatePanel {
    pub title: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BreadcrumbEntry {
    pub id: String,
    pub label: String,
    pub current: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FooterViewModel {
    pub primary_action: Option<String>,
    pub selected_icon: Option<String>,
    pub settings_visible: bool,
    pub volume_mixer_visible: bool,
    pub game_mode_enabled: bool,
    pub navigation_title: Option<String>,
    pub navigation_icon: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SliderViewModel {
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub icon: Option<String>,
    pub value: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ActionPanelViewModel {
    pub title: Option<String>,
    pub items: Vec<ActionItem>,
    pub selected_index: usize,
    pub effective_index: usize,
    /// The row the panel was opened for. Pointer activation only accepts a
    /// painted panel whose target still matches the live panel.
    pub target_id: Option<ItemId>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ViewModelRow {
    pub item: PaletteItem,
    pub positions: Vec<usize>,
    pub segments: Vec<HighlightSegment>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ViewModel {
    /// Shared between view models while the ranked rows are unchanged, so
    /// `Arc::ptr_eq` means "same rows". Selection lives in `selected_index`.
    pub rows: Arc<Vec<ViewModelRow>>,
    /// Provider command snapshots this view was projected from. Key dispatch
    /// resolves dynamic commands against these snapshots so a painted row runs
    /// the command it showed, not one that arrived before the next paint.
    pub provider_commands: Arc<Vec<Arc<Command>>>,
    pub provider_results: Arc<Vec<Arc<ProviderCommand>>>,
    pub total_matches: usize,
    pub selected_index: usize,
    pub selection_needs_reconcile: bool,
    pub selected_item: Option<PaletteItem>,
    pub highlight_query: String,
    pub live_preview: Option<LivePreview>,
    pub placeholder: String,
    pub breadcrumb: Vec<BreadcrumbEntry>,
    pub footer: FooterViewModel,
    pub error: Option<StatePanel>,
    pub loading: Option<StatePanel>,
    pub empty: Option<StatePanel>,
    pub is_input_step: bool,
    pub is_slider_step: bool,
    pub is_form_step: bool,
    pub is_grid_step: bool,
    pub is_volume_mixer_step: bool,
    pub slider: Option<SliderViewModel>,
    pub confirm: Option<PendingConfirmation>,
    pub action_panel: Option<ActionPanelViewModel>,
    pub detail_visible: bool,
}

pub struct ViewModelInput<'a> {
    pub state: &'a PaletteState,
    pub catalog: &'a Catalog,
    pub overrides: &'a HashMap<String, StoreCommandOverride>,
    pub frecency: &'a FrecencyStore,
    pub now_ms: f64,
    pub last_command: Option<&'a str>,
    pub inline_outputs: &'a HashMap<String, String>,
    pub features: FeatureFlags,
    pub live_preview: Option<&'a LivePreview>,
    pub provider_results: Arc<Vec<Arc<ProviderCommand>>>,
    /// Folder captured from the foreground File Explorer window, when any.
    pub explorer_folder: Option<&'a str>,
}

/// Explicit content revisions supplied by the engine. Direct callers use
/// [`compute`], which derives safe snapshot revisions from its inputs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ViewModelRevisions {
    pub overrides_revision: u64,
    pub frecency_revision: u64,
}

#[derive(Default)]
pub struct ViewModelCache {
    catalog: Option<CatalogCache>,
    root_browse: Option<RootBrowseCache>,
    step_items: Option<StepItemsCache>,
    global_items: Option<GlobalItemsCache>,
    provider: ProviderCache,
    ranked: Option<RankedCache>,
    base_rows: Option<BaseRowsCache>,
    root_display: Option<RootDisplayCache>,
    rows: Option<RowsOverlayCache>,
    scratch: RankingScratch,
    next_revision: u64,
    overrides_snapshot: Option<HashMap<String, StoreCommandOverride>>,
    overrides_revision: u64,
    frecency_snapshot: Option<FrecencyStore>,
    frecency_revision: u64,
}

struct CatalogCache {
    catalog_revision: u64,
    override_revision: u64,
    flat_items: Vec<PaletteItem>,
    flat_ids: HashSet<String>,
    prepared: Vec<PreparedRootRecord>,
}

struct RootBrowseCache {
    catalog_revision: u64,
    override_revision: u64,
    last_command: Option<String>,
    revision: u64,
    items: Vec<PaletteItem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum StepTag {
    Folder,
    Step(StepId),
}

struct StepItemsCache {
    tag: StepTag,
    raw_snapshot: Vec<PaletteItem>,
    prepared: Vec<PreparedStepRecord>,
    revision: u64,
}

struct GlobalItemsCache {
    snapshot: Vec<PaletteItem>,
    revision: u64,
}

#[derive(Default)]
struct ProviderCache {
    snapshot: Arc<Vec<Arc<Command>>>,
    revision: u64,
    prepared: Vec<PreparedRootRecord>,
    items: Vec<PaletteItem>,
    built_with: Option<(u64, u64, u64)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RankModeKey {
    Root,
    Step {
        tag: StepTag,
        instance: Option<StepInstanceId>,
        item_revision: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RankKey {
    mode: RankModeKey,
    session: SessionId,
    query: String,
    catalog_revision: u64,
    override_revision: u64,
    provider_revision: u64,
    frecency_revision: u64,
}

enum RankModeProbe<'a> {
    Root,
    Step {
        tag: &'a StepTag,
        instance: Option<StepInstanceId>,
        item_revision: u64,
    },
}

struct RankProbe<'a> {
    mode: RankModeProbe<'a>,
    session: SessionId,
    query: &'a str,
    catalog_revision: u64,
    override_revision: u64,
    provider_revision: u64,
    frecency_revision: u64,
}

impl RankKey {
    fn matches(&self, probe: &RankProbe<'_>) -> bool {
        let mode_matches = match (&self.mode, &probe.mode) {
            (RankModeKey::Root, RankModeProbe::Root) => true,
            (
                RankModeKey::Step {
                    tag,
                    instance,
                    item_revision,
                },
                RankModeProbe::Step {
                    tag: probe_tag,
                    instance: probe_instance,
                    item_revision: probe_revision,
                },
            ) => tag == *probe_tag && instance == probe_instance && item_revision == probe_revision,
            _ => false,
        };
        mode_matches
            && self.session == probe.session
            && self.query == probe.query
            && self.catalog_revision == probe.catalog_revision
            && self.override_revision == probe.override_revision
            && self.provider_revision == probe.provider_revision
            && self.frecency_revision == probe.frecency_revision
    }
}

struct RankedCache {
    key: RankKey,
    revision: u64,
    matches: Vec<RankedMatch>,
    total_matches: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum BaseRowsKey {
    Empty,
    RankedStep(u64),
    Ranked {
        rank_revision: u64,
        inline_revision: u64,
        inline_pending: bool,
        explorer: Option<String>,
    },
    RootBrowse(u64),
    Find(u64),
    Web(String),
}

struct BaseRowsCache {
    key: BaseRowsKey,
    highlight_query: String,
    rows: Arc<Vec<ViewModelRow>>,
}

struct RootDisplayCache {
    session: SessionId,
    query: String,
    query_revision: u64,
    async_result_revision: u64,
    rows: Arc<Vec<ViewModelRow>>,
}

struct RowsOverlayCache {
    base: Arc<Vec<ViewModelRow>>,
    live: Vec<(usize, String)>,
    applied: Vec<Option<String>>,
    rows: Arc<Vec<ViewModelRow>>,
}

fn next_revision(cache: &mut ViewModelCache) -> u64 {
    cache.next_revision = cache.next_revision.wrapping_add(1);
    cache.next_revision
}

fn can_narrow_queries(previous: &str, next: &str) -> bool {
    if !next.starts_with(previous) || next.len() <= previous.len() {
        return false;
    }
    let suffix = &next[previous.len()..];
    if !suffix.is_ascii() || !previous.is_ascii() || !next.is_ascii() {
        return false;
    }
    if previous.encode_utf16().count() < 2 || next.encode_utf16().count() < 2 {
        return false;
    }
    js_trim(previous) == previous && js_trim(next) == next
}

fn apply_alias(
    mut item: PaletteItem,
    overrides: &HashMap<String, StoreCommandOverride>,
) -> PaletteItem {
    let Some(alias) = overrides
        .get(item.id.as_str())
        .and_then(|ov| ov.alias.as_deref())
        .filter(|alias| !alias.is_empty())
    else {
        return item;
    };
    let existing = item
        .search_text
        .clone()
        .unwrap_or_else(|| item.label.clone());
    item.search_text = Some(format!("{existing} {alias}"));
    item
}

fn search_source(source: Option<CommandSource>) -> Option<SearchSource> {
    source.map(|source| match source {
        CommandSource::Builtin => SearchSource::Builtin,
        CommandSource::Script => SearchSource::Script,
        CommandSource::App => SearchSource::App,
        CommandSource::Window => SearchSource::Window,
        CommandSource::File => SearchSource::File,
        CommandSource::Calculator => SearchSource::Calculator,
        CommandSource::System => SearchSource::System,
        CommandSource::Quicklink => SearchSource::Quicklink,
        CommandSource::Clipboard => SearchSource::Clipboard,
        CommandSource::Bookmark => SearchSource::Bookmark,
        CommandSource::Note => SearchSource::Note,
    })
}

fn record_from_item(item: &PaletteItem) -> SearchRecord {
    SearchRecord {
        id: item.id.as_str().to_owned(),
        label: item.label.clone(),
        sublabel: item.sublabel.clone(),
        search_text: item.search_text.clone(),
        source: search_source(item.source),
    }
}

fn can_toggle_show_at_root(command: &ProviderCommand) -> bool {
    !command.is_folder
        && (command
            .folder_name
            .as_deref()
            .is_some_and(|name| !name.is_empty())
            || command.search_only)
}

fn is_shown_at_root(
    command: &ProviderCommand,
    overrides: &HashMap<String, StoreCommandOverride>,
) -> bool {
    if command.is_folder {
        return false;
    }
    if can_toggle_show_at_root(command) {
        overrides
            .get(&command.id)
            .and_then(|ov| ov.show_at_root)
            .unwrap_or(false)
    } else {
        true
    }
}

fn build_catalog_data(
    catalog: &Catalog,
    overrides: &HashMap<String, StoreCommandOverride>,
) -> (Vec<PaletteItem>, HashSet<String>, Vec<PreparedRootRecord>) {
    let mut flat_items = Vec::new();
    let mut flat_ids = HashSet::new();
    let mut prepared = Vec::new();
    for command in catalog.provider_commands() {
        if command.is_folder || command.id == SETTINGS_COMMAND_ID {
            continue;
        }
        let item = apply_alias(command.to_flat_palette_item(), overrides);
        flat_ids.insert(item.id.as_str().to_owned());
        let ov = overrides.get(item.id.as_str());
        prepared.push(
            PreparedRootRecord::from_parts(
                item.id.as_str(),
                &item.label,
                item.sublabel.as_deref(),
                item.search_text.as_deref(),
                matches!(item.source, Some(CommandSource::Script)),
                ov.and_then(|ov| ov.alias.as_deref()),
                ov.is_some_and(|ov| ov.pinned.unwrap_or(false)),
            )
            .with_source(search_source(item.source)),
        );
        flat_items.push(item);
    }
    (flat_items, flat_ids, prepared)
}

fn ensure_catalog_cache(
    cache: &mut ViewModelCache,
    catalog: &Catalog,
    overrides: &HashMap<String, StoreCommandOverride>,
    override_revision: u64,
) {
    let fresh = cache.catalog.as_ref().is_some_and(|cached| {
        cached.catalog_revision == catalog.revision && cached.override_revision == override_revision
    });
    if !fresh {
        let (flat_items, flat_ids, prepared) = build_catalog_data(catalog, overrides);
        cache.catalog = Some(CatalogCache {
            catalog_revision: catalog.revision,
            override_revision,
            flat_items,
            flat_ids,
            prepared,
        });
    }
}

fn build_root_browse_items(
    catalog: &Catalog,
    overrides: &HashMap<String, StoreCommandOverride>,
    last_command: Option<&str>,
) -> Vec<PaletteItem> {
    let mut script_folders = Vec::new();
    let mut builtin_folders = Vec::new();
    let mut script_loose = Vec::new();
    let mut builtin_loose = Vec::new();
    for command in catalog.provider_commands() {
        if command.id == SETTINGS_COMMAND_ID {
            continue;
        }
        if command.is_folder {
            if command.source == Some(CommandSource::Script) {
                script_folders.push(command);
            } else {
                builtin_folders.push(command);
            }
        } else if is_shown_at_root(command, overrides) {
            if command.source == Some(CommandSource::Script) {
                script_loose.push(command);
            } else {
                builtin_loose.push(command);
            }
        }
    }
    if let Some(last) = last_command
        && let Some(index) = script_loose.iter().position(|command| command.id == last)
    {
        let last = script_loose.remove(index);
        script_loose.insert(0, last);
    }
    script_folders
        .into_iter()
        .chain(script_loose)
        .chain(builtin_folders)
        .chain(builtin_loose)
        .map(|command| apply_alias(command.to_palette_item(), overrides))
        .collect()
}

fn ensure_root_browse(
    cache: &mut ViewModelCache,
    catalog: &Catalog,
    overrides: &HashMap<String, StoreCommandOverride>,
    override_revision: u64,
    last_command: Option<&str>,
) -> u64 {
    let fresh = cache.root_browse.as_ref().is_some_and(|cached| {
        cached.catalog_revision == catalog.revision
            && cached.override_revision == override_revision
            && cached.last_command.as_deref() == last_command
    });
    if !fresh {
        let items = build_root_browse_items(catalog, overrides, last_command);
        let revision = next_revision(cache);
        cache.root_browse = Some(RootBrowseCache {
            catalog_revision: catalog.revision,
            override_revision,
            last_command: last_command.map(str::to_owned),
            revision,
            items,
        });
    }
    cache
        .root_browse
        .as_ref()
        .expect("root browse cache populated")
        .revision
}

fn ensure_step_items(cache: &mut ViewModelCache, tag: &StepTag, raw: &[PaletteItem]) -> u64 {
    let fresh = cache
        .step_items
        .as_ref()
        .is_some_and(|cached| &cached.tag == tag && cached.raw_snapshot.as_slice() == raw);
    if !fresh {
        let prepared: Vec<PreparedStepRecord> = raw
            .iter()
            .map(|item| {
                PreparedStepRecord::from_parts(
                    &item.label,
                    item.sublabel.as_deref(),
                    item.search_text.as_deref(),
                )
            })
            .collect();
        let revision = next_revision(cache);
        cache.step_items = Some(StepItemsCache {
            tag: tag.clone(),
            raw_snapshot: raw.to_vec(),
            prepared,
            revision,
        });
    }
    cache
        .step_items
        .as_ref()
        .expect("step items cache populated")
        .revision
}

fn ensure_global_items(cache: &mut ViewModelCache, raw: &[PaletteItem]) -> u64 {
    let fresh = cache
        .global_items
        .as_ref()
        .is_some_and(|cached| cached.snapshot.as_slice() == raw);
    if !fresh {
        let revision = next_revision(cache);
        cache.global_items = Some(GlobalItemsCache {
            snapshot: raw.to_vec(),
            revision,
        });
    }
    cache
        .global_items
        .as_ref()
        .expect("global items cache populated")
        .revision
}

fn sync_provider_snapshot(cache: &mut ViewModelCache, provider_commands: &Arc<Vec<Arc<Command>>>) {
    if Arc::ptr_eq(&cache.provider.snapshot, provider_commands) {
        return;
    }
    if cache.provider.snapshot.as_slice() == provider_commands.as_slice() {
        cache.provider.snapshot = Arc::clone(provider_commands);
        return;
    }
    cache.provider.snapshot = Arc::clone(provider_commands);
    let revision = next_revision(cache);
    cache.provider.revision = revision;
}

fn ensure_dynamic_provider(
    cache: &mut ViewModelCache,
    provider_commands: &[Arc<Command>],
    overrides: &HashMap<String, StoreCommandOverride>,
    catalog_revision: u64,
    override_revision: u64,
) {
    let provider_revision = cache.provider.revision;
    if cache.provider.built_with == Some((catalog_revision, override_revision, provider_revision)) {
        return;
    }
    let (prepared, items) = match cache.catalog.as_ref() {
        None => (Vec::new(), Vec::new()),
        Some(catalog_cache) => {
            let mut prepared = Vec::new();
            let mut items = Vec::new();
            let mut local_seen: HashSet<String> = HashSet::new();
            for command in provider_commands {
                let id = command.id.as_str();
                if catalog_cache.flat_ids.contains(id) || !local_seen.insert(id.to_owned()) {
                    continue;
                }
                let item = apply_alias(command_to_item(command), overrides);
                let ov = overrides.get(item.id.as_str());
                prepared.push(
                    PreparedRootRecord::from_parts(
                        item.id.as_str(),
                        &item.label,
                        item.sublabel.as_deref(),
                        item.search_text.as_deref(),
                        matches!(item.source, Some(CommandSource::Script)),
                        ov.and_then(|ov| ov.alias.as_deref()),
                        ov.is_some_and(|ov| ov.pinned.unwrap_or(false)),
                    )
                    .with_source(search_source(item.source)),
                );
                items.push(item);
            }
            (prepared, items)
        }
    };
    cache.provider.prepared = prepared;
    cache.provider.items = items;
    cache.provider.built_with = Some((catalog_revision, override_revision, provider_revision));
}

fn base_rows_fresh(
    cache: &ViewModelCache,
    key: &BaseRowsKey,
    highlight_query: &str,
) -> Option<Arc<Vec<ViewModelRow>>> {
    let cached = cache.base_rows.as_ref()?;
    if &cached.key == key && cached.highlight_query == highlight_query {
        Some(Arc::clone(&cached.rows))
    } else {
        None
    }
}

fn build_base_rows(
    items: Vec<PaletteItem>,
    highlight_query: &PreparedHighlightQuery,
    scratch: &mut RankingScratch,
) -> Arc<Vec<ViewModelRow>> {
    let mut rows = Vec::with_capacity(items.len().min(MAX_VISIBLE_ITEMS));
    for item in items.into_iter().take(MAX_VISIBLE_ITEMS) {
        let text = PreparedHighlightText::new(&item.label);
        let positions = get_highlight_positions_prepared(highlight_query, &text, scratch);
        let segments = highlight_segments(&item.label, &positions);
        rows.push(ViewModelRow {
            item,
            positions,
            segments,
        });
    }
    Arc::new(rows)
}

fn store_base_rows(
    cache: &mut ViewModelCache,
    key: BaseRowsKey,
    highlight_query: &str,
    items: Vec<PaletteItem>,
) -> Arc<Vec<ViewModelRow>> {
    if let Some(cached) = cache.base_rows.as_ref()
        && cached.highlight_query == highlight_query
        && cached.rows.len() == items.len()
        && cached
            .rows
            .iter()
            .zip(items.iter())
            .all(|(row, item)| &row.item == item)
    {
        let rows = Arc::clone(&cached.rows);
        cache.base_rows = Some(BaseRowsCache {
            key,
            highlight_query: highlight_query.to_owned(),
            rows: Arc::clone(&rows),
        });
        return rows;
    }
    let prepared_query = PreparedHighlightQuery::new(highlight_query);
    let rows = build_base_rows(items, &prepared_query, &mut cache.scratch);
    cache.base_rows = Some(BaseRowsCache {
        key,
        highlight_query: highlight_query.to_owned(),
        rows: Arc::clone(&rows),
    });
    rows
}

fn apply_inline_rows(
    cache: &mut ViewModelCache,
    base: Arc<Vec<ViewModelRow>>,
    inline_outputs: &HashMap<String, String>,
) -> Arc<Vec<ViewModelRow>> {
    if let Some(cached) = cache.rows.as_ref()
        && Arc::ptr_eq(&cached.base, &base)
    {
        let same = cached
            .live
            .iter()
            .zip(cached.applied.iter())
            .all(|((_, key), applied)| {
                applied.as_deref() == inline_outputs.get(key).map(String::as_str)
            });
        if same {
            return Arc::clone(&cached.rows);
        }
    }
    let live: Vec<(usize, String)> = match cache
        .rows
        .as_ref()
        .filter(|cached| Arc::ptr_eq(&cached.base, &base))
    {
        Some(cached) => cached.live.clone(),
        None => base
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                row.item
                    .live_output_key
                    .as_ref()
                    .map(|key| (index, key.clone()))
            })
            .collect(),
    };
    let applied: Vec<Option<String>> = live
        .iter()
        .map(|(_, key)| inline_outputs.get(key).cloned())
        .collect();
    let previous_rows = cache.rows.as_ref().map(|cached| Arc::clone(&cached.rows));
    let rows = if applied.iter().all(Option::is_none) {
        Arc::clone(&base)
    } else {
        let mut overlaid: Vec<ViewModelRow> = (*base).clone();
        for ((index, _), output) in live.iter().zip(&applied) {
            if let Some(output) = output {
                overlaid[*index].item.sublabel = Some(output.clone());
            }
        }
        Arc::new(overlaid)
    };
    let rebuilt = previous_rows
        .as_ref()
        .is_none_or(|previous| !Arc::ptr_eq(previous, &rows));
    if rebuilt {
        perf::mark(Mark::RowsBuilt, rows.len() as i64, 0);
    }
    cache.rows = Some(RowsOverlayCache {
        base: Arc::clone(&base),
        live,
        applied,
        rows: Arc::clone(&rows),
    });
    rows
}

fn detail_has_content(item: &PaletteItem) -> bool {
    if item.color.is_some()
        || item.font_family.is_some()
        || item.detail_markdown.is_some()
        || !item.metadata.is_empty()
    {
        return true;
    }
    let path = match &item.data {
        ItemPayload::Text(path) => path.as_str(),
        _ => return false,
    };
    let Some(extension) = path.rsplit('.').next() else {
        return false;
    };
    let extension = extension.to_ascii_lowercase();
    matches!(
        extension.as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "bmp"
            | "ico"
            | "txt"
            | "md"
            | "markdown"
            | "json"
            | "jsonc"
            | "js"
            | "jsx"
            | "ts"
            | "tsx"
            | "mjs"
            | "cjs"
            | "html"
            | "htm"
            | "css"
            | "scss"
            | "sass"
            | "less"
            | "xml"
            | "yaml"
            | "yml"
            | "toml"
            | "ini"
            | "cfg"
            | "conf"
            | "sh"
            | "bash"
            | "zsh"
            | "fish"
            | "ps1"
            | "py"
            | "rb"
            | "go"
            | "rs"
            | "c"
            | "cpp"
            | "h"
            | "hpp"
            | "cs"
            | "java"
            | "kt"
            | "swift"
            | "php"
            | "sql"
            | "log"
    )
}

/// Project state and engine data into the exact rows and labels the palette
/// renders. The cache avoids rebuilding the catalog conversion per keystroke.
fn same_non_query_key(previous: &RankKey, probe: &RankProbe<'_>) -> bool {
    let mode_matches = match (&previous.mode, &probe.mode) {
        (RankModeKey::Root, RankModeProbe::Root) => true,
        (
            RankModeKey::Step {
                tag,
                instance,
                item_revision,
            },
            RankModeProbe::Step {
                tag: probe_tag,
                instance: probe_instance,
                item_revision: probe_revision,
            },
        ) => tag == *probe_tag && instance == probe_instance && item_revision == probe_revision,
        _ => false,
    };
    mode_matches
        && previous.session == probe.session
        && previous.catalog_revision == probe.catalog_revision
        && previous.override_revision == probe.override_revision
        && previous.provider_revision == probe.provider_revision
        && previous.frecency_revision == probe.frecency_revision
}

/// Preserve the selected row's identity and position when late provider/file
/// results arrive. New rows are placed below the selected row; existing row
/// order is kept while their content refreshes from the fresh ranking.
fn stabilize_root_items(
    cache: &ViewModelCache,
    session: SessionId,
    state: &PaletteState,
    fresh_items: Vec<PaletteItem>,
) -> Vec<PaletteItem> {
    let Some(old_rows) = cache
        .root_display
        .as_ref()
        .filter(|display| {
            display.session == session
                && display.query == state.query
                && display.query_revision == state.query_revision
        })
        .map(|display| &display.rows)
    else {
        return fresh_items;
    };
    if old_rows.is_empty() {
        return fresh_items;
    }
    let selected_index = state.selected_index.min(old_rows.len() - 1);
    let selected_row = &old_rows[selected_index];
    let selected_is_fallback = selected_row.item.id.as_str().starts_with("fallback:");
    if !state.user_interacted {
        if selected_is_fallback {
            // Untouched fallback rows at row 0 may be replaced by real results.
            return fresh_items;
        }
        let async_changed = cache
            .root_display
            .as_ref()
            .is_some_and(|display| display.async_result_revision != state.async_result_revision);
        if !async_changed {
            // Explicit ranking changes (pin, alias, frecency) still apply
            // before any user interaction or late async result.
            return fresh_items;
        }
    }
    let selected_id = &selected_row.item.id;
    let old_ids: HashSet<&str> = old_rows.iter().map(|row| row.item.id.as_str()).collect();
    let mut fresh_by_id: HashMap<&str, &PaletteItem> = HashMap::new();
    for item in &fresh_items {
        fresh_by_id.entry(item.id.as_str()).or_insert(item);
    }
    let mut merged: Vec<PaletteItem> = Vec::new();
    let mut selected_pos: Option<usize> = None;
    for (old_index, row) in old_rows.iter().enumerate() {
        let old = &row.item;
        if &old.id == selected_id {
            selected_pos = Some(merged.len());
        }
        if let Some(updated) = fresh_by_id.get(old.id.as_str()) {
            merged.push((*updated).clone());
        } else if old.id.as_str().starts_with("fallback:")
            && (old_index <= selected_index || &old.id == selected_id)
        {
            // Keep fallback rows above/including the selection in place even
            // when a late result replaced the fallback set, so the selected
            // row keeps both identity and on-screen position. Non-fallback
            // rows that disappear are gone, not resurrected.
            merged.push(old.clone());
        }
    }
    let selected_pos = selected_pos.unwrap_or(0);
    let mut new_items: Vec<PaletteItem> = Vec::new();
    let mut seen_new: HashSet<&str> = HashSet::new();
    for item in &fresh_items {
        if old_ids.contains(item.id.as_str()) || !seen_new.insert(item.id.as_str()) {
            continue;
        }
        new_items.push(item.clone());
    }
    let desired = fresh_items
        .iter()
        .position(|item| !old_ids.contains(item.id.as_str()))
        .unwrap_or(merged.len());
    let is_inline_file = |item: &PaletteItem| {
        let id = item.id.as_str();
        id.starts_with("file:") || id == FALLBACK_SHOW_ALL_FILES_ID
    };
    if state.user_interacted || !new_items.iter().any(is_inline_file) {
        let insert_at = desired.max(selected_pos + 1).min(merged.len());
        merged.splice(insert_at..insert_at, new_items);
        return merged;
    }
    // Before interaction the fresh class-aware insertion position stands for
    // late files: an Exact/Prefix/Strong local still precedes the file because
    // the fresh position already accounts for it, while weaker local rows
    // yield. Other new rows (e.g. a contextual folder affordance) keep their
    // usual below-selection placement.
    let (inline_new, other_new): (Vec<PaletteItem>, Vec<PaletteItem>) =
        new_items.into_iter().partition(|item| is_inline_file(item));
    if !inline_new.is_empty() {
        let inline_desired = fresh_items
            .iter()
            .position(is_inline_file)
            .unwrap_or(desired);
        let insert_at = inline_desired.min(merged.len());
        merged.splice(insert_at..insert_at, inline_new);
    }
    if !other_new.is_empty() {
        let selected_pos = merged
            .iter()
            .position(|item| &item.id == selected_id)
            .unwrap_or(selected_pos);
        let other_desired = fresh_items
            .iter()
            .position(|item| !old_ids.contains(item.id.as_str()) && !is_inline_file(item))
            .unwrap_or(merged.len());
        let insert_at = other_desired.max(selected_pos + 1).min(merged.len());
        merged.splice(insert_at..insert_at, other_new);
    }
    merged
}

fn sorted_match_indices(ranked: &RankedCache) -> Vec<usize> {
    let mut indices: Vec<usize> = ranked.matches.iter().map(|matched| matched.index).collect();
    indices.sort_unstable();
    indices.dedup();
    indices
}

/// Project state and engine data into the exact rows and labels the palette
/// renders. Ranking and visible-row projection are cached separately so
/// selection-only changes do not rerank or rebuild rows.
pub fn compute(input: ViewModelInput<'_>, cache: &mut ViewModelCache) -> ViewModel {
    compute_impl(input, None, cache)
}

/// Engine entry point with explicit content revisions so unchanged snapshots
/// never pay for content comparison.
pub fn compute_with_revisions(
    input: ViewModelInput<'_>,
    revisions: ViewModelRevisions,
    cache: &mut ViewModelCache,
) -> ViewModel {
    compute_impl(input, Some(revisions), cache)
}

fn compute_impl(
    input: ViewModelInput<'_>,
    revisions: Option<ViewModelRevisions>,
    cache: &mut ViewModelCache,
) -> ViewModel {
    let state = input.state;
    let provider_commands_snapshot = Arc::clone(&state.provider_commands);
    let provider_results_snapshot = Arc::clone(&input.provider_results);
    let at = state.at_mode();
    let current_step = state.current_step();
    let is_input_step = current_step.is_some_and(|step| step.is_input_step());
    let is_slider_step = current_step.is_some_and(|step| step.is_slider_step());
    let is_form_step = current_step.is_some_and(|step| step.is_form_step());
    let is_grid_step = current_step.is_some_and(|step| step.is_grid_step());
    let is_volume_mixer_step = current_step.is_some_and(|step| step.is_volume_mixer_step());

    let (override_revision, frecency_revision) = match revisions {
        Some(revisions) => (revisions.overrides_revision, revisions.frecency_revision),
        None => {
            let overrides_fresh = cache
                .overrides_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot == input.overrides);
            if !overrides_fresh {
                cache.overrides_snapshot = Some(input.overrides.clone());
                let revision = next_revision(cache);
                cache.overrides_revision = revision;
            }
            let frecency_fresh = cache
                .frecency_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot == input.frecency);
            if !frecency_fresh {
                cache.frecency_snapshot = Some(input.frecency.clone());
                let revision = next_revision(cache);
                cache.frecency_revision = revision;
            }
            (cache.overrides_revision, cache.frecency_revision)
        }
    };
    let catalog_revision = input.catalog.revision;
    sync_provider_snapshot(cache, &state.provider_commands);
    let provider_revision = cache.provider.revision;
    let session = state.session_id;

    let highlight_query = if at.at_raw.is_none() {
        js_trim(&state.query).to_owned()
    } else if !at.folder_query.is_empty() {
        at.folder_query.clone()
    } else {
        at.find_query.clone()
    };

    let suppress_rows = current_step.is_some_and(|step| step.kind.suppresses_list_results());
    let mut total_matches = 0usize;
    let base_rows: Arc<Vec<ViewModelRow>> = if suppress_rows {
        // Input, slider, form and mixer steps render no list rows.
        let key = BaseRowsKey::Empty;
        if let Some(rows) = base_rows_fresh(cache, &key, &highlight_query) {
            rows
        } else {
            store_base_rows(cache, key, &highlight_query, Vec::new())
        }
    } else if at.web_mode {
        total_matches = usize::from(!at.web_query.is_empty());
        let key = BaseRowsKey::Web(at.web_query.clone());
        if let Some(rows) = base_rows_fresh(cache, &key, &highlight_query) {
            rows
        } else {
            let mut items = Vec::new();
            if !at.web_query.is_empty() {
                items.push(PaletteItem {
                    id: format!("web:{}", at.web_query).into(),
                    label: format!("Search the web for \"{}\"", at.web_query),
                    sublabel: Some("Opens your browser".into()),
                    icon: "search".into(),
                    data: ItemPayload::WebQuery(at.web_query.clone()),
                    action_label: Some("Search".into()),
                    ..PaletteItem::default()
                });
            }
            store_base_rows(cache, key, &highlight_query, items)
        }
    } else if at.calc_mode || at.time_mode {
        // Preview shown in the search bar, no list row.
        let key = BaseRowsKey::Empty;
        if let Some(rows) = base_rows_fresh(cache, &key, &highlight_query) {
            rows
        } else {
            store_base_rows(cache, key, &highlight_query, Vec::new())
        }
    } else if at.find_mode {
        let raw = state.cached_items(&CacheKey::Global);
        total_matches = raw.len();
        let revision = ensure_global_items(cache, raw);
        let key = BaseRowsKey::Find(revision);
        if let Some(rows) = base_rows_fresh(cache, &key, &highlight_query) {
            rows
        } else {
            let items = raw.iter().take(MAX_VISIBLE_ITEMS).cloned().collect();
            store_base_rows(cache, key, &highlight_query, items)
        }
    } else if current_step.is_some() || at.folder_mode {
        let tag = match current_step {
            Some(step) => StepTag::Step(step.id.clone()),
            None => StepTag::Folder,
        };
        let raw = match current_step {
            Some(step) => state.cached_items(&CacheKey::Step(step.id.clone())),
            None => state.cached_items(&CacheKey::Folder),
        };
        let filter_query: &str = match current_step {
            Some(_) => &state.query,
            None => &at.folder_query,
        };
        let step_instance = state.current_step_instance();
        let item_revision = ensure_step_items(cache, &tag, raw);
        let probe = RankProbe {
            mode: RankModeProbe::Step {
                tag: &tag,
                instance: step_instance,
                item_revision,
            },
            session,
            query: filter_query,
            catalog_revision,
            override_revision,
            provider_revision,
            frecency_revision,
        };
        let ranked_hit = cache
            .ranked
            .as_ref()
            .is_some_and(|ranked| ranked.key.matches(&probe));
        if !ranked_hit {
            let candidates = cache.ranked.as_ref().and_then(|previous| {
                (same_non_query_key(&previous.key, &probe)
                    && can_narrow_queries(&previous.key.query, filter_query))
                .then(|| sorted_match_indices(previous))
            });
            let matches = {
                let prepared = cache
                    .step_items
                    .as_ref()
                    .expect("step items cache populated")
                    .prepared
                    .as_slice();
                let scratch = &mut cache.scratch;
                let scanned = candidates.as_ref().map_or(prepared.len(), Vec::len);
                perf::mark(Mark::RankStart, scanned as i64, 0);
                let ranked = match &candidates {
                    Some(candidates) => {
                        rank_step_items_prepared_subset(prepared, candidates, filter_query, scratch)
                    }
                    None => rank_step_items_prepared(prepared, filter_query, scratch),
                };
                perf::mark(Mark::RankEnd, scanned as i64, ranked.len() as i64);
                ranked
            };
            let total = matches.len();
            let revision = next_revision(cache);
            cache.ranked = Some(RankedCache {
                key: RankKey {
                    mode: RankModeKey::Step {
                        tag,
                        instance: step_instance,
                        item_revision,
                    },
                    session,
                    query: filter_query.to_owned(),
                    catalog_revision,
                    override_revision,
                    provider_revision,
                    frecency_revision,
                },
                revision,
                matches,
                total_matches: total,
            });
        }
        let (rank_revision, total) = {
            let ranked = cache.ranked.as_ref().expect("ranked cache populated");
            (ranked.revision, ranked.total_matches)
        };
        total_matches = total;
        let key = BaseRowsKey::RankedStep(rank_revision);
        if let Some(rows) = base_rows_fresh(cache, &key, &highlight_query) {
            rows
        } else {
            let items = {
                let ranked = cache.ranked.as_ref().expect("ranked cache populated");
                ranked
                    .matches
                    .iter()
                    .take(MAX_VISIBLE_ITEMS)
                    .filter_map(|hit| raw.get(hit.index).cloned())
                    .collect()
            };
            store_base_rows(cache, key, &highlight_query, items)
        }
    } else if !state.query.is_empty() {
        ensure_catalog_cache(cache, input.catalog, input.overrides, override_revision);
        ensure_dynamic_provider(
            cache,
            state.provider_commands.as_slice(),
            input.overrides,
            catalog_revision,
            override_revision,
        );
        let probe = RankProbe {
            mode: RankModeProbe::Root,
            session,
            query: &state.query,
            catalog_revision,
            override_revision,
            provider_revision,
            frecency_revision,
        };
        let ranked_hit = cache
            .ranked
            .as_ref()
            .is_some_and(|ranked| ranked.key.matches(&probe));
        if !ranked_hit {
            let has_providers = !state.provider_commands.is_empty();
            let candidates = cache.ranked.as_ref().and_then(|previous| {
                (!has_providers
                    && same_non_query_key(&previous.key, &probe)
                    && can_narrow_ranked_query(&previous.key.query, &state.query))
                .then(|| sorted_match_indices(previous))
            });
            let matches = {
                let static_records = cache
                    .catalog
                    .as_ref()
                    .expect("catalog cache populated")
                    .prepared
                    .as_slice();
                let dynamic_records = cache.provider.prepared.as_slice();
                let total_records = static_records.len() + dynamic_records.len();
                let scratch = &mut cache.scratch;
                let scanned = candidates.as_ref().map_or(total_records, Vec::len);
                perf::mark(Mark::RankStart, scanned as i64, 0);
                let ranked = match &candidates {
                    Some(candidates) => build_query_results_prepared_subset(
                        static_records,
                        dynamic_records,
                        candidates,
                        &state.query,
                        input.frecency,
                        input.now_ms,
                        scratch,
                    ),
                    None => build_query_results_prepared(
                        static_records,
                        dynamic_records,
                        &state.query,
                        input.frecency,
                        input.now_ms,
                        scratch,
                    ),
                };
                perf::mark(Mark::RankEnd, scanned as i64, ranked.len() as i64);
                ranked
            };
            let total = matches.len();
            let revision = next_revision(cache);
            cache.ranked = Some(RankedCache {
                key: RankKey {
                    mode: RankModeKey::Root,
                    session,
                    query: state.query.clone(),
                    catalog_revision,
                    override_revision,
                    provider_revision,
                    frecency_revision,
                },
                revision,
                matches,
                total_matches: total,
            });
        }
        let rank_revision = cache
            .ranked
            .as_ref()
            .expect("ranked cache populated")
            .revision;
        let explorer_folder = input.explorer_folder.filter(|folder| !folder.is_empty());
        let key = BaseRowsKey::Ranked {
            rank_revision,
            inline_revision: state.inline_revision,
            inline_pending: state.inline_pending(),
            explorer: explorer_folder.map(str::to_owned),
        };
        let base_rows = if let Some(rows) = base_rows_fresh(cache, &key, &highlight_query) {
            rows
        } else {
            let fresh_items: Vec<PaletteItem> = {
                let ranked = cache.ranked.as_ref().expect("ranked cache populated");
                let static_items = &cache
                    .catalog
                    .as_ref()
                    .expect("catalog cache populated")
                    .flat_items;
                let static_len = static_items.len();
                let dynamic_items = &cache.provider.items;
                let local_matches: Vec<PaletteItem> = if ranked.matches.is_empty() {
                    Vec::new()
                } else {
                    ranked
                        .matches
                        .iter()
                        .take(MAX_VISIBLE_ITEMS)
                        .filter_map(|hit| {
                            if hit.index < static_len {
                                static_items.get(hit.index).cloned()
                            } else {
                                dynamic_items.get(hit.index - static_len).cloned()
                            }
                        })
                        .collect()
                };
                let local_count = local_matches.len();
                let files_first = state.inline_pending()
                    || query_has_file_intent(&state.query)
                    || state.user_interacted;
                let mut items = if local_count == 0 {
                    build_root_fallback_items(&state.query, files_first, explorer_folder.is_some())
                } else {
                    local_matches
                };
                let inline_results = state
                    .inline_files
                    .as_ref()
                    .filter(|results| results.query == state.query && !results.items.is_empty());
                if let Some(results) = inline_results {
                    let mut file_rows: Vec<PaletteItem> = results.items.clone();
                    if results.has_more {
                        file_rows.push(show_all_files_item(&state.query));
                    }
                    if local_count == 0 && !state.user_interacted {
                        // Untouched fallback rows at row 0 may be replaced by
                        // real file results before any interaction.
                        let mut replacement = file_rows;
                        if explorer_folder.is_some() {
                            replacement.push(search_folder_item(&state.query));
                        }
                        items = replacement;
                    } else {
                        let ranked = cache.ranked.as_ref().expect("ranked cache populated");
                        let local_classes: Vec<MatchClass> = ranked
                            .matches
                            .iter()
                            .take(local_count)
                            .map(|hit| hit.class)
                            .collect();
                        let best_file_class = results.best_class.unwrap_or(MatchClass::Strong);
                        let position = inline_file_insert_position(
                            &local_classes,
                            best_file_class,
                            query_has_file_intent(&state.query),
                            state.selected_index,
                            state.user_interacted,
                        )
                        .min(items.len());
                        items.splice(position..position, file_rows);
                        if explorer_folder.is_some()
                            && !items
                                .iter()
                                .any(|item| item.id.as_str() == FALLBACK_SEARCH_FOLDER_ID)
                        {
                            items.push(search_folder_item(&state.query));
                        }
                    }
                } else if local_count > 0
                    && explorer_folder.is_some()
                    && !items
                        .iter()
                        .any(|item| item.id.as_str() == FALLBACK_SEARCH_FOLDER_ID)
                {
                    items.push(search_folder_item(&state.query));
                }
                items
            };
            let items = stabilize_root_items(cache, session, state, fresh_items);
            store_base_rows(cache, key, &highlight_query, items)
        };
        total_matches = base_rows.len();
        cache.root_display = Some(RootDisplayCache {
            session,
            query: state.query.clone(),
            query_revision: state.query_revision,
            async_result_revision: state.async_result_revision,
            rows: Arc::clone(&base_rows),
        });
        base_rows
    } else {
        cache.root_display = None;
        let browse_revision = ensure_root_browse(
            cache,
            input.catalog,
            input.overrides,
            override_revision,
            input.last_command,
        );
        total_matches = cache
            .root_browse
            .as_ref()
            .expect("root browse cache populated")
            .items
            .len();
        let key = BaseRowsKey::RootBrowse(browse_revision);
        if let Some(rows) = base_rows_fresh(cache, &key, &highlight_query) {
            rows
        } else {
            let items = cache
                .root_browse
                .as_ref()
                .expect("root browse cache populated")
                .items
                .iter()
                .take(MAX_VISIBLE_ITEMS)
                .cloned()
                .collect();
            store_base_rows(cache, key, &highlight_query, items)
        }
    };

    let rows = apply_inline_rows(cache, base_rows, input.inline_outputs);
    let clamped_index =
        commandeer_core::palette::clamp_selection_index(state.selected_index as i64, rows.len());
    let selected_item = rows.get(clamped_index).map(|row| row.item.clone());
    let selection_needs_reconcile = state.selected_index != clamped_index;

    let placeholder = if is_input_step {
        current_step
            .map(|step| step.placeholder.clone())
            .unwrap_or_else(|| "Enter value...".to_string())
    } else {
        current_step
            .map(|step| step.placeholder.clone())
            .unwrap_or_else(|| "Search commands...".to_string())
    };

    let breadcrumb = if is_volume_mixer_step {
        Vec::new()
    } else {
        state
            .step_stack
            .iter()
            .enumerate()
            .map(|(index, step)| BreadcrumbEntry {
                id: step.id.as_str().to_owned(),
                label: step.label.clone(),
                current: index + 1 == state.step_stack.len(),
            })
            .collect()
    };

    let live_preview = input.live_preview.cloned();
    let primary_action = if live_preview.is_some() {
        Some("Copy".to_string())
    } else {
        selected_item.as_ref().map(|item| {
            item.action_label.clone().unwrap_or_else(|| {
                if item.is_folder {
                    "Open Folder".to_string()
                } else if item.id.as_str().starts_with("script:") {
                    "Run Script".to_string()
                } else {
                    "Select".to_string()
                }
            })
        })
    };
    let root_footer_ok = current_step.is_none() && at.at_raw.is_none();
    let settings_visible = root_footer_ok && input.catalog.find(SETTINGS_COMMAND_ID).is_some();
    let volume_mixer_visible =
        root_footer_ok && input.catalog.find(VOLUME_MIXER_COMMAND_ID).is_some();
    let footer = FooterViewModel {
        primary_action,
        selected_icon: selected_item
            .as_ref()
            .map(|item| item.icon.clone())
            .filter(|icon| !icon.is_empty()),
        settings_visible,
        volume_mixer_visible,
        game_mode_enabled: input.features.game_mode,
        navigation_title: current_step.is_some().then(|| {
            current_step
                .map(|step| step.label.clone())
                .unwrap_or_default()
        }),
        navigation_icon: current_step.and_then(|step| step.icon.clone()),
    };

    let error = state.error.as_ref().map(|message| StatePanel {
        title: "Something went wrong".to_string(),
        message: message.clone(),
    });
    let visible_count = rows.len();
    let show_loading_state = state.loading
        && visible_count == 0
        && !is_input_step
        && !is_slider_step
        && !is_form_step
        && !is_volume_mixer_step;
    let loading = show_loading_state.then(|| StatePanel {
        title: format!(
            "Loading {}…",
            current_step
                .map(|step| step.label.clone())
                .unwrap_or_else(|| if at.folder_mode || at.find_mode {
                    "files".to_string()
                } else {
                    "commands".to_string()
                })
        ),
        message: "This may take a moment on the first load.".to_string(),
    });
    let no_matches = total_matches == 0;
    let show_empty_state = !state.loading
        && state.error.is_none()
        && no_matches
        && !is_input_step
        && !is_slider_step
        && !is_form_step
        && !is_volume_mixer_step
        && !(at.find_mode && js_trim(&at.find_query).is_empty())
        && !(at.web_mode && at.web_query.is_empty())
        && !at.calc_mode
        && !at.time_mode
        && (!state.query.is_empty() || current_step.is_some());
    let empty = show_empty_state.then(|| {
        let title = if !state.query.is_empty() {
            if at.folder_mode || at.find_mode {
                format!(
                    "No files matching “{}”",
                    if at.folder_mode {
                        &at.folder_query
                    } else {
                        &at.find_query
                    }
                )
            } else {
                format!("No commands matching “{}”", state.query)
            }
        } else {
            "Nothing here yet".to_string()
        };
        let message = if !state.query.is_empty() {
            "Try fewer words, or search files instead.".to_string()
        } else {
            "Add an item or go back to choose another command.".to_string()
        };
        StatePanel { title, message }
    });

    let slider = match current_step.map(|step| &step.kind) {
        Some(StepKind::Slider(spec)) => Some(SliderViewModel {
            min: spec.min_or_default(),
            max: spec.max_or_default(),
            step: spec.step_or_default(),
            icon: spec
                .icon
                .clone()
                .or_else(|| current_step.and_then(|step| step.icon.clone())),
            value: state.slider_value,
        }),
        _ => None,
    };

    let action_panel = state.action_panel.open.then(|| ActionPanelViewModel {
        title: state.action_panel.title().map(str::to_owned),
        items: state.current_action_menu().to_vec(),
        selected_index: state.action_panel.selected_index,
        effective_index: state.effective_action_index(),
        target_id: state
            .action_panel
            .target_item
            .as_ref()
            .map(|item| item.id.clone()),
    });

    ViewModel {
        rows,
        provider_commands: provider_commands_snapshot,
        provider_results: provider_results_snapshot,
        total_matches,
        selected_index: clamped_index,
        selection_needs_reconcile,
        selected_item: selected_item.clone(),
        highlight_query,
        live_preview,
        placeholder,
        breadcrumb,
        footer,
        error,
        loading,
        empty,
        is_input_step,
        is_slider_step,
        is_form_step,
        is_grid_step,
        is_volume_mixer_step,
        slider,
        confirm: state.confirmation.pending.clone(),
        action_panel,
        detail_visible: selected_item.as_ref().is_some_and(detail_has_content),
    }
}

/// Helper used by the engine and tests to build the core item caches.
pub fn root_cache_items(
    catalog: &Catalog,
    overrides: &HashMap<String, StoreCommandOverride>,
    last_command: Option<&str>,
) -> Vec<PaletteItem> {
    build_root_browse_items(catalog, overrides, last_command)
}

pub fn flat_cache_items(
    catalog: &Catalog,
    overrides: &HashMap<String, StoreCommandOverride>,
) -> Vec<PaletteItem> {
    build_catalog_data(catalog, overrides).0
}

/// Convenience wrapper matching the reference `computePreviewResult` for root
/// `@calc`/`@time` modes. Engine supplies the step-specific preview separately.
pub fn root_tools_preview(
    query: &str,
    rates: Option<&commandeer_tools::CurrencyRates>,
) -> Option<LivePreview> {
    commandeer_tools::preview_at_query(query, &commandeer_tools::ToolsContext::system(), rates).map(
        |preview| LivePreview {
            label: preview.label,
            sublabel: preview.sublabel,
            copy: preview.copy,
        },
    )
}

/// Helper for the engine's `@find`/`@search` raw list conversion.
pub fn file_item_record(item: &PaletteItem) -> SearchRecord {
    record_from_item(item)
}

#[cfg(test)]
mod tests {
    use super::*;
    use commandeer_core::palette::{
        CommandSource, InlineFileResults, ItemId, PaletteAction, PaletteState, RootScopeKind, Step,
        StepKind, initial_state,
    };
    use commandeer_core::ranking::{FrecencyStore, MatchClass};
    use commandeer_providers::{CommandAction, ProviderCommand};

    fn command(id: &str, label: &str, source: CommandSource) -> ProviderCommand {
        let mut command = ProviderCommand::new(id, label, "script");
        command.source = Some(source);
        command
    }

    fn state() -> PaletteState {
        initial_state()
    }

    fn input<'a>(
        state: &'a PaletteState,
        catalog: &'a Catalog,
        overrides: &'a HashMap<String, StoreCommandOverride>,
        frecency: &'a FrecencyStore,
        inline_outputs: &'a HashMap<String, String>,
    ) -> ViewModelInput<'a> {
        ViewModelInput {
            state,
            catalog,
            overrides,
            frecency,
            now_ms: 1_000_000.0,
            last_command: None,
            inline_outputs,
            features: FeatureFlags::default(),
            live_preview: None,
            provider_results: Arc::new(Vec::new()),
            explorer_folder: None,
        }
    }

    #[test]
    fn root_browse_vs_flat_order_hidden_virtual_folders_and_settings() {
        let mut folder = command("folder:Tools", "Tools", CommandSource::Script);
        folder.is_folder = true;
        let mut script_a = command("script:A", "Alpha", CommandSource::Script);
        script_a.description = Some("First script".into());
        let script_b = command("script:B", "Beta", CommandSource::Script);
        let mut app = command("app:C", "Calculator", CommandSource::App);
        app.folder_name = Some("Apps".into());
        let mut system = command("system:lock", "Lock", CommandSource::System);
        system.folder_name = Some("System".into());
        let mut search_only = command("monitor-input:m:1", "Switch HDMI", CommandSource::System);
        search_only.folder_name = Some("System".into());
        search_only.search_only = true;
        let settings = command(SETTINGS_COMMAND_ID, "Settings", CommandSource::Builtin);
        let catalog = Catalog::build(
            vec![
                script_a,
                folder,
                script_b,
                app,
                system,
                search_only,
                settings,
            ],
            1,
        );

        let overrides = HashMap::new();
        let frecency = FrecencyStore::new();
        let inline = HashMap::new();
        let state = state();
        let mut cache = ViewModelCache::default();
        let vm = compute(
            ViewModelInput {
                last_command: Some("script:B"),
                ..input(&state, &catalog, &overrides, &frecency, &inline)
            },
            &mut cache,
        );
        let ids: Vec<&str> = vm.rows.iter().map(|row| row.item.id.as_str()).collect();
        assert_eq!(ids, vec!["folder:Tools", "script:B", "script:A"]);
        assert!(vm.footer.settings_visible);
        assert!(!vm.footer.volume_mixer_visible);

        // Show-at-root overrides surface folder-tagged/searchOnly commands.
        let mut overrides = HashMap::new();
        overrides.insert(
            "app:C".into(),
            StoreCommandOverride {
                show_at_root: Some(true),
                ..Default::default()
            },
        );
        overrides.insert(
            "monitor-input:m:1".into(),
            StoreCommandOverride {
                show_at_root: Some(true),
                ..Default::default()
            },
        );
        let vm = compute(
            ViewModelInput {
                last_command: Some("script:B"),
                ..input(&state, &catalog, &overrides, &frecency, &inline)
            },
            &mut cache,
        );
        let ids: Vec<&str> = vm.rows.iter().map(|row| row.item.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "folder:Tools",
                "script:B",
                "script:A",
                "app:C",
                "monitor-input:m:1"
            ]
        );
        assert!(vm.rows[0].item.is_folder);
        assert_eq!(vm.rows[0].item.action_label, None);
        assert_eq!(vm.footer.primary_action.as_deref(), Some("Open Folder"));

        // Flat view contains every non-folder command except Settings.
        let flat = flat_cache_items(&catalog, &overrides);
        let flat_ids: Vec<&str> = flat.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(
            flat_ids,
            vec![
                "script:A",
                "script:B",
                "app:C",
                "system:lock",
                "monitor-input:m:1"
            ]
        );
        let app_item = flat
            .iter()
            .find(|item| item.id.as_str() == "app:C")
            .unwrap();
        assert_eq!(app_item.sublabel.as_deref(), Some("Apps"));
        assert_eq!(app_item.search_text.as_deref(), Some("Apps Calculator"));
        let scroll = flat
            .iter()
            .find(|item| item.id.as_str() == "script:A")
            .unwrap();
        assert_eq!(scroll.sublabel, None);
        assert_eq!(scroll.search_text, None);

        // Settings is excluded from both caches.
        assert!(
            !flat
                .iter()
                .any(|item| item.id.as_str() == SETTINGS_COMMAND_ID)
        );
        assert!(
            !vm.rows
                .iter()
                .any(|row| row.item.id.as_str() == SETTINGS_COMMAND_ID)
        );
    }

    #[test]
    fn root_query_ranks_alias_pin_frecency_merges_provider_rows_and_fallback() {
        let mut alpha = command("script:alpha", "Deploy App", CommandSource::Script);
        alpha.action = Some(CommandAction::RunScript {
            path: "C:/scripts/alpha.ps1".into(),
        });
        let beta = command("script:beta", "Beta Tool", CommandSource::Script);
        let mut duplicate = command("dup:command", "Duplicate Root", CommandSource::Script);
        duplicate.keywords = vec!["dup".into()];
        let catalog = Catalog::build(vec![alpha, beta, duplicate], 1);
        let mut overrides = HashMap::new();
        overrides.insert(
            "script:alpha".into(),
            StoreCommandOverride {
                alias: Some("dep".into()),
                pinned: Some(true),
                ..Default::default()
            },
        );
        let mut frecency = FrecencyStore::new();
        frecency.record_use("script:beta", 999_000.0);
        let inline = HashMap::new();

        let mut state = state();
        state.apply(PaletteAction::SetQuery {
            query: "dep".into(),
        });
        let mut cache = ViewModelCache::default();
        let vm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(vm.rows[0].item.id.as_str(), "script:alpha");
        assert_eq!(
            vm.rows[0].item.search_text.as_deref(),
            Some("Deploy App dep")
        );
        assert_eq!(vm.rows[0].positions, vec![0, 1, 2]);

        // Provider rows merge and rank; duplicate ids keep the root item.
        state.apply(PaletteAction::SetQuery {
            query: "dup".into(),
        });
        let mut provider_dup = ProviderCommand::new("dup:command", "Duplicate Provider", "search");
        provider_dup.keywords = vec!["dup".into()];
        let mut provider_kill = ProviderCommand::new("process:kill:demo", "Kill demo", "trash");
        provider_kill.keywords = vec!["dup".into()];
        provider_kill.action = Some(CommandAction::RunApp { path: "x".into() });
        state.provider_commands = Arc::new(vec![
            Arc::new(provider_dup.to_core_command()),
            Arc::new(provider_kill.to_core_command()),
        ]);
        let vm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        let ids: Vec<&str> = vm.rows.iter().map(|row| row.item.id.as_str()).collect();
        assert_eq!(ids, vec!["dup:command", "process:kill:demo"]);
        assert_eq!(vm.rows[0].item.label, "Duplicate Root");

        // No match -> three actionable fallback rows with curly quotes.
        state.provider_commands = Arc::new(Vec::new());
        state.apply(PaletteAction::SetQuery {
            query: "zzzz".into(),
        });
        let vm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        let ids: Vec<&str> = vm.rows.iter().map(|row| row.item.id.as_str()).collect();
        // Inline file lookup is pending for this eligible root query, so the
        // safe file affordance leads and web search never sits at row 0.
        assert_eq!(
            ids,
            vec!["fallback:files", "fallback:web", "fallback:github"]
        );
        assert_eq!(vm.rows[0].item.label, "Search files for “zzzz”");
        assert_eq!(vm.rows[0].item.action_label.as_deref(), Some("Search"));
        assert_eq!(vm.rows[1].item.label, "Search the web for “zzzz”");
        assert!(vm.rows[1].item.sublabel.is_none());
    }

    #[test]
    fn at_modes_web_find_folder_and_step_filtering_with_highlights() {
        let catalog = Catalog::build(Vec::new(), 1);
        let overrides = HashMap::new();
        let frecency = FrecencyStore::new();
        let inline = HashMap::new();
        let mut state = state();
        let mut cache = ViewModelCache::default();

        // Partial or unknown '@' text is ordinary literal search: no
        // suggestion rows, normal fallback handling.
        state.apply(PaletteAction::SetQuery { query: "@".into() });
        let vm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(vm.rows[0].item.id.as_str(), "fallback:web");
        assert!(
            vm.rows
                .iter()
                .all(|row| !row.item.id.as_str().starts_with("at:"))
        );
        assert_eq!(vm.highlight_query, "@");
        // "@" has fewer than three useful characters, so no inline file
        // lookup is pending and settled browser fallback may lead.

        // @web row / empty
        state.apply(PaletteAction::SetQuery {
            query: "@web raymond".into(),
        });
        let vm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(vm.rows.len(), 1);
        assert_eq!(vm.rows[0].item.id.as_str(), "web:raymond");
        assert_eq!(vm.rows[0].item.label, "Search the web for \"raymond\"");
        assert_eq!(vm.footer.primary_action.as_deref(), Some("Search"));
        assert!(!vm.footer.settings_visible);

        // @find returns cached pre-ranked results untouched
        state.apply(PaletteAction::SetQuery {
            query: "@find report".into(),
        });
        let file_a = PaletteItem::new("file:C:/report.txt", "report.txt", "file");
        let file_b = PaletteItem::new("file:C:/other.txt", "other.txt", "file");
        state.apply(PaletteAction::SetItems {
            target: CacheKey::Global,
            items: vec![file_a.clone(), file_b.clone()],
            preserve_selection: false,
        });
        let vm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(
            vm.rows
                .iter()
                .map(|row| row.item.id.as_str())
                .collect::<Vec<_>>(),
            vec!["file:C:/report.txt", "file:C:/other.txt"]
        );
        assert_eq!(vm.highlight_query, "report");

        // @search filters the folder cache client-side using folderQuery.
        state.apply(PaletteAction::SetQuery {
            query: "@search rep".into(),
        });
        let mut folder_item = PaletteItem::new("file:C:/rep.md", "Report.md", "file");
        folder_item.search_text = Some("docs/Report.md".into());
        let other = PaletteItem::new("file:C:/other.md", "Other.md", "file");
        state.apply(PaletteAction::SetItems {
            target: CacheKey::Folder,
            items: vec![folder_item.clone(), other],
            preserve_selection: false,
        });
        let vm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(vm.rows.len(), 1);
        assert_eq!(vm.rows[0].item.id.as_str(), "file:C:/rep.md");
        assert_eq!(vm.highlight_query, "rep");
        assert_eq!(vm.rows[0].positions, vec![0, 1, 2]);

        // Step filtering uses searchText ?? label + sublabel and preserves order when empty.
        let mut step = Step::new(
            "folder-step:Tools",
            "Tools",
            "Search Tools...",
            StepKind::List,
        );
        step.capabilities.has_load = true;
        state.apply(PaletteAction::Reset);
        state.apply(PaletteAction::PushStep { step });
        let tool_a = PaletteItem::new("script:C:/a.ps1", "Visual Studio Code", "script");
        let mut tool_b = PaletteItem::new("script:C:/b.ps1", "Notes", "script");
        tool_b.search_text = Some("notes custom-keyword".into());
        tool_b.sublabel = Some("Editor".into());
        state.apply(PaletteAction::SetItems {
            target: CacheKey::Step("folder-step:Tools".into()),
            items: vec![tool_a.clone(), tool_b.clone()],
            preserve_selection: false,
        });
        state.apply(PaletteAction::SetQuery {
            query: "vsc".into(),
        });
        let vm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(vm.rows.len(), 1);
        assert_eq!(vm.rows[0].item.id.as_str(), "script:C:/a.ps1");
        assert_eq!(vm.rows[0].positions, vec![0, 7, 14]);
        assert!(
            vm.rows[0]
                .segments
                .iter()
                .any(|segment| segment.matched && segment.text == "V")
        );
        assert_eq!(vm.breadcrumb.len(), 1);
        assert!(vm.breadcrumb[0].current);
        assert_eq!(vm.placeholder, "Search Tools...");

        // Step filtering also folds searchText into the matched text.
        state.apply(PaletteAction::SetQuery {
            query: "custom".into(),
        });
        let vm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(vm.rows.len(), 1);
        assert_eq!(vm.rows[0].item.id.as_str(), "script:C:/b.ps1");

        state.apply(PaletteAction::SetQuery {
            query: String::new(),
        });
        let vm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(
            vm.rows
                .iter()
                .map(|row| row.item.id.as_str())
                .collect::<Vec<_>>(),
            vec!["script:C:/a.ps1", "script:C:/b.ps1"]
        );
    }

    #[test]
    fn inline_output_overlays_sublabel_without_reranking() {
        let mut live = command("script:live", "Clock", CommandSource::Script);
        live.live_output_key = Some("C:/scripts/clock.ps1".into());
        live.description = Some("old".into());
        let catalog = Catalog::build(vec![live], 1);
        let overrides = HashMap::new();
        let frecency = FrecencyStore::new();
        let mut inline = HashMap::new();
        inline.insert("C:/scripts/clock.ps1".to_string(), "12:34".to_string());
        let mut state = state();
        state.apply(PaletteAction::SetQuery {
            query: "clock".into(),
        });
        let mut cache = ViewModelCache::default();
        let vm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(vm.rows.len(), 1);
        assert_eq!(vm.rows[0].item.sublabel.as_deref(), Some("12:34"));
        assert_eq!(
            vm.selected_item.as_ref().unwrap().sublabel.as_deref(),
            Some("12:34")
        );

        // Live output is not folded into ranking text.
        state.apply(PaletteAction::SetQuery {
            query: "12:34".into(),
        });
        let vm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(vm.rows[0].item.id.as_str(), "fallback:files");
    }

    #[test]
    fn loading_empty_error_footer_placeholder_and_selection_parity() {
        let mut settings = command(SETTINGS_COMMAND_ID, "Settings", CommandSource::Builtin);
        settings.root_step = Some(commandeer_providers::RootStepFactory::Settings);
        let mut mixer = command(
            VOLUME_MIXER_COMMAND_ID,
            "Volume Mixer",
            CommandSource::System,
        );
        mixer.folder_name = Some("System".into());
        mixer.root_step = Some(commandeer_providers::RootStepFactory::VolumeMixer);
        let catalog = Catalog::build(vec![settings, mixer], 1);
        let overrides = HashMap::new();
        let frecency = FrecencyStore::new();
        let inline = HashMap::new();
        let mut state = state();
        let mut cache = ViewModelCache::default();
        let vm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(vm.placeholder, "Search commands...");
        assert!(vm.footer.settings_visible);
        assert!(vm.footer.volume_mixer_visible);
        assert_eq!(vm.footer.navigation_title, None);

        // Selection clamps to visible rows and reports reconcile needed.
        let mut step = Step::new(
            "settings:root",
            "Settings",
            "Search settings…",
            StepKind::List,
        );
        step.capabilities.has_load = true;
        state.apply(PaletteAction::PushStep { step });
        state.apply(PaletteAction::SetItems {
            target: CacheKey::Step("settings:root".into()),
            items: vec![
                PaletteItem::new("a", "A", "settings"),
                PaletteItem::new("b", "B", "settings"),
            ],
            preserve_selection: true,
        });
        state.apply(PaletteAction::SetSelection { index: 9 });
        let vm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(vm.rows.len(), 2);
        assert_eq!(vm.selected_index, 1);
        assert!(vm.selection_needs_reconcile);
        assert_eq!(vm.selected_item.as_ref().unwrap().id.as_str(), "b");
        assert_eq!(vm.footer.primary_action.as_deref(), Some("Select"));
        assert_eq!(vm.placeholder, "Search settings…");
        assert_eq!(vm.breadcrumb[0].label, "Settings");
        assert_eq!(vm.footer.navigation_title.as_deref(), Some("Settings"));

        // Loading panel text for a loading list step.
        state.apply(PaletteAction::SetItems {
            target: CacheKey::Step("settings:root".into()),
            items: Vec::new(),
            preserve_selection: false,
        });
        state.apply(PaletteAction::SetLoading { loading: true });
        let vm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(vm.loading.as_ref().unwrap().title, "Loading Settings…");
        assert_eq!(
            vm.loading.as_ref().unwrap().message,
            "This may take a moment on the first load."
        );

        // Empty step search text.
        state.apply(PaletteAction::SetLoading { loading: false });
        state.apply(PaletteAction::SetQuery {
            query: "nope".into(),
        });
        let vm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        let empty = vm.empty.as_ref().unwrap();
        assert_eq!(empty.title, "No commands matching “nope”");
        assert_eq!(empty.message, "Try fewer words, or search files instead.");

        // Error panel wins while error present.
        state.apply(PaletteAction::SetError {
            error: Some("boom".into()),
        });
        let vm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        let error = vm.error.as_ref().unwrap();
        assert_eq!(error.title, "Something went wrong");
        assert_eq!(error.message, "boom");
        assert!(vm.empty.is_none());

        // Root @find empty panel uses the file wording.
        state.apply(PaletteAction::Reset);
        state.apply(PaletteAction::SetQuery {
            query: "@find zzz".into(),
        });
        state.apply(PaletteAction::SetLoading { loading: false });
        let vm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(vm.rows.len(), 0);
        assert_eq!(vm.selected_index, 0);
        assert_eq!(vm.empty.as_ref().unwrap().title, "No files matching “zzz”");
    }

    #[test]
    fn detail_preview_and_primary_action_labels() {
        let mut note = command("note:n1", "My Note", CommandSource::Note);
        note.detail_markdown = Some("# Heading".into());
        note.action_label = Some("Copy to clipboard".into());
        let catalog = Catalog::build(vec![note], 1);
        let overrides = HashMap::new();
        let frecency = FrecencyStore::new();
        let inline = HashMap::new();
        let mut state = state();
        let preview = LivePreview {
            label: "42".into(),
            sublabel: None,
            copy: "42".into(),
        };
        let mut cache = ViewModelCache::default();
        let vm = compute(
            ViewModelInput {
                live_preview: Some(&preview),
                ..input(&state, &catalog, &overrides, &frecency, &inline)
            },
            &mut cache,
        );
        assert_eq!(vm.footer.primary_action.as_deref(), Some("Copy"));
        assert!(vm.selected_item.is_some());

        state.apply(PaletteAction::SetQuery {
            query: "note".into(),
        });
        state.provider_commands = Arc::new(Vec::new());
        // Root query selects a provider row from the catalog flat list.
        let vm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(vm.rows[0].item.id.as_str(), "note:n1");
        assert!(vm.detail_visible);
        assert_eq!(
            vm.footer.primary_action.as_deref(),
            Some("Copy to clipboard")
        );
        assert_eq!(vm.footer.selected_icon.as_deref(), Some("script"));
    }

    #[test]
    fn folder_mode_empty_uses_folder_query_and_loading_title_uses_files() {
        let catalog = Catalog::build(Vec::new(), 1);
        let overrides = HashMap::new();
        let frecency = FrecencyStore::new();
        let inline = HashMap::new();
        let mut state = state();
        state.apply(PaletteAction::SetQuery {
            query: "@search missing".into(),
        });
        state.apply(PaletteAction::SetLoading { loading: true });
        let mut cache = ViewModelCache::default();
        let vm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(vm.loading.as_ref().unwrap().title, "Loading files…");
        assert!(vm.empty.is_none());
        state.apply(PaletteAction::SetLoading { loading: false });
        let vm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(
            vm.empty.as_ref().unwrap().title,
            "No files matching “missing”"
        );
    }

    /// Ignored benchmark: run in release with
    /// `cargo test -p commandeer-engine --release -- --ignored --nocapture bench_view_model_5000_commands_p95`.
    #[test]
    #[ignore]
    fn bench_view_model_5000_commands_p95() {
        let mut commands = Vec::with_capacity(5_000);
        for index in 0..5_000 {
            let mut command = ProviderCommand::new(
                format!("script:{index}"),
                format!("Script Command {index}"),
                "script",
            );
            command.description = Some(format!("Synthetic command number {index}"));
            command.source = Some(CommandSource::Script);
            command.keywords = vec!["synthetic".into(), "benchmark".into()];
            command.action = Some(CommandAction::RunScript {
                path: format!("C:/scripts/{index}.ps1"),
            });
            commands.push(command);
        }
        let catalog = Catalog::build(commands, 1);
        let overrides = HashMap::new();
        let frecency = FrecencyStore::new();
        let inline = HashMap::new();
        let mut state = state();
        state.apply(PaletteAction::SetQuery {
            query: "script 42".into(),
        });
        let mut cache = ViewModelCache::default();
        // Warm the catalog cache (cold conversion excluded from keystroke p95).
        let warm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert!(!warm.rows.is_empty());
        let queries = [
            "s",
            "sc",
            "scr",
            "scri",
            "script",
            "script 4",
            "script 42",
            "cmd 499",
            "synthetic",
            "benchmark 123",
            "command 2500",
            "script command",
        ];
        let mut samples = Vec::with_capacity(240);
        for _ in 0..20 {
            for query in queries {
                state.apply(PaletteAction::SetQuery {
                    query: query.into(),
                });
                let start = std::time::Instant::now();
                let vm = compute(
                    input(&state, &catalog, &overrides, &frecency, &inline),
                    &mut cache,
                );
                let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                std::hint::black_box(vm.rows.len());
                samples.push(elapsed);
            }
        }
        samples.sort_by(|a, b| a.total_cmp(b));
        let p95_index = ((samples.len() as f64 * 0.95).ceil() as usize).saturating_sub(1);
        let p95 = samples[p95_index.min(samples.len() - 1)];
        let median = samples[samples.len() / 2];
        eprintln!(
            "view_model 5000 commands: n={} median={:.3}ms p95={:.3}ms max={:.3}ms",
            samples.len(),
            median,
            p95,
            samples[samples.len() - 1]
        );
    }

    fn report_percentiles(label: &str, samples: &mut [f64]) {
        samples.sort_by(|a, b| a.total_cmp(b));
        let percentile = |p: f64| {
            let index = ((samples.len() as f64 * p).ceil() as usize)
                .saturating_sub(1)
                .min(samples.len() - 1);
            samples[index]
        };
        eprintln!(
            "{label}: n={} p50={:.3}ms p95={:.3}ms p99={:.3}ms max={:.3}ms",
            samples.len(),
            percentile(0.50),
            percentile(0.95),
            percentile(0.99),
            samples[samples.len() - 1]
        );
    }

    fn ranking_prepared(count: usize) -> Vec<PreparedRootRecord> {
        (0..count)
            .map(|index| {
                PreparedRootRecord::from_parts(
                    &format!("script:{index}"),
                    &format!("Script Command {index}"),
                    None,
                    Some(&format!(
                        "Script Command {index} Synthetic command number {index} synthetic benchmark"
                    )),
                    true,
                    None,
                    false,
                )
            })
            .collect()
    }

    fn bench_ranking_size(count: usize) {
        let prepared = ranking_prepared(count);
        let frecency = FrecencyStore::new();
        let queries = [
            "s",
            "sc",
            "scr",
            "scri",
            "script",
            "script 4",
            "script 42",
            "cmd 499",
            "synthetic",
            "benchmark 123",
            "command 2500",
            "script command",
        ];
        let mut scratch = RankingScratch::default();
        let mut samples = Vec::with_capacity(120);
        for _ in 0..10 {
            for query in queries {
                let start = std::time::Instant::now();
                let ranked = build_query_results_prepared(
                    &prepared,
                    &[],
                    query,
                    &frecency,
                    1_700_000_000_000.0,
                    &mut scratch,
                );
                let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                std::hint::black_box(ranked.len());
                samples.push(elapsed);
            }
        }
        report_percentiles(&format!("ranking {count} commands"), &mut samples);
    }

    #[test]
    #[ignore]
    fn bench_ranking_500_commands() {
        bench_ranking_size(500);
    }

    #[test]
    #[ignore]
    fn bench_ranking_5000_commands() {
        bench_ranking_size(5_000);
    }

    #[test]
    #[ignore]
    fn bench_ranking_20000_commands() {
        bench_ranking_size(20_000);
    }

    #[test]
    #[ignore]
    fn bench_selection_only_view_model() {
        let mut commands = Vec::with_capacity(5_000);
        for index in 0..5_000 {
            let mut command = ProviderCommand::new(
                format!("script:{index}"),
                format!("Script Command {index}"),
                "script",
            );
            command.description = Some(format!("Synthetic command number {index}"));
            command.source = Some(CommandSource::Script);
            command.keywords = vec!["synthetic".into(), "benchmark".into()];
            commands.push(command);
        }
        let catalog = Catalog::build(commands, 1);
        let overrides = HashMap::new();
        let frecency = FrecencyStore::new();
        let inline = HashMap::new();
        let mut state = state();
        state.apply(PaletteAction::SetQuery {
            query: "script 42".into(),
        });
        let mut cache = ViewModelCache::default();
        let warm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert!(warm.rows.len() >= 2);
        let mut samples = Vec::with_capacity(1_000);
        for index in 0..1_000 {
            let selection = (index % warm.rows.len()) as i64;
            state.apply(PaletteAction::SetSelection { index: selection });
            let start = std::time::Instant::now();
            let vm = compute(
                input(&state, &catalog, &overrides, &frecency, &inline),
                &mut cache,
            );
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            std::hint::black_box(vm.selected_index);
            samples.push(elapsed);
        }
        report_percentiles("selection_only_view_model 5000 commands", &mut samples);
    }

    #[test]
    fn selection_only_reuses_rows_without_ranking_or_row_builds() {
        let mut commands = Vec::new();
        for index in 0..300 {
            let mut command = ProviderCommand::new(
                format!("script:{index}"),
                format!("Script Command {index}"),
                "script",
            );
            command.source = Some(CommandSource::Script);
            command.keywords = vec!["synthetic".into()];
            commands.push(command);
        }
        let catalog = Catalog::build(commands, 1);
        let overrides = HashMap::new();
        let frecency = FrecencyStore::new();
        let inline = HashMap::new();
        let mut state = state();
        state.apply(PaletteAction::SetQuery {
            query: "script".into(),
        });
        let mut cache = ViewModelCache::default();
        let first = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert!(first.rows.len() >= 2);
        let rank_before = perf::count(Mark::RankStart);
        let rank_end_before = perf::count(Mark::RankEnd);
        let rows_built_before = perf::count(Mark::RowsBuilt);
        for index in 0..1_000 {
            let selection = (index % first.rows.len()) as i64;
            state.apply(PaletteAction::SetSelection { index: selection });
            let vm = compute(
                input(&state, &catalog, &overrides, &frecency, &inline),
                &mut cache,
            );
            assert!(Arc::ptr_eq(&vm.rows, &first.rows));
            assert_eq!(vm.selected_index, selection as usize);
            assert_eq!(
                vm.selected_item.as_ref().map(|item| &item.id),
                Some(&first.rows[selection as usize].item.id)
            );
        }
        assert_eq!(perf::count(Mark::RankStart), rank_before);
        assert_eq!(perf::count(Mark::RankEnd), rank_end_before);
        assert_eq!(perf::count(Mark::RowsBuilt), rows_built_before);
    }

    #[test]
    fn pin_and_alias_changes_invalidate_ranked_cache() {
        let mut alpha = ProviderCommand::new("script:a", "Demo Alpha", "script");
        alpha.source = Some(CommandSource::Script);
        let mut beta = ProviderCommand::new("script:b", "Demo Beta", "script");
        beta.source = Some(CommandSource::Script);
        let catalog = Catalog::build(vec![alpha, beta], 1);
        let mut overrides = HashMap::new();
        let frecency = FrecencyStore::new();
        let inline = HashMap::new();
        let mut state = state();
        state.apply(PaletteAction::SetQuery {
            query: "demo".into(),
        });
        let mut cache = ViewModelCache::default();
        let first = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        let ids: Vec<&str> = first.rows.iter().map(|row| row.item.id.as_str()).collect();
        assert_eq!(ids, vec!["script:a", "script:b"]);

        let rank_before = perf::count(Mark::RankStart);
        overrides.insert(
            "script:b".into(),
            StoreCommandOverride {
                pinned: Some(true),
                ..Default::default()
            },
        );
        let pinned = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(perf::count(Mark::RankStart), rank_before + 1);
        assert_eq!(pinned.rows[0].item.id.as_str(), "script:b");

        let rank_before = perf::count(Mark::RankStart);
        overrides.insert(
            "script:a".into(),
            StoreCommandOverride {
                alias: Some("zzz".into()),
                ..Default::default()
            },
        );
        state.apply(PaletteAction::SetQuery {
            query: "zzz".into(),
        });
        let aliased = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(perf::count(Mark::RankStart), rank_before + 1);
        let ids: Vec<&str> = aliased
            .rows
            .iter()
            .map(|row| row.item.id.as_str())
            .collect();
        assert_eq!(ids, vec!["script:a"]);
    }

    #[test]
    fn frecency_last_use_invalidates_ranked_cache() {
        let mut alpha = ProviderCommand::new("script:a", "Demo Alpha", "script");
        alpha.source = Some(CommandSource::Script);
        let mut beta = ProviderCommand::new("script:b", "Demo Beta", "script");
        beta.source = Some(CommandSource::Script);
        let catalog = Catalog::build(vec![alpha, beta], 1);
        let overrides = HashMap::new();
        let mut frecency = FrecencyStore::new();
        let inline = HashMap::new();
        let mut state = state();
        state.apply(PaletteAction::SetQuery {
            query: "demo".into(),
        });
        let mut cache = ViewModelCache::default();
        let first = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(first.rows[0].item.id.as_str(), "script:a");

        frecency.record_use("script:b", 1_000_000.0);
        let rank_before = perf::count(Mark::RankStart);
        let used = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(perf::count(Mark::RankStart), rank_before + 1);
        assert_eq!(used.rows[0].item.id.as_str(), "script:b");
    }

    #[test]
    fn live_inline_output_updates_visible_row_without_reranking() {
        let mut live = ProviderCommand::new("script:live", "Clock Live", "script");
        live.source = Some(CommandSource::Script);
        live.description = Some("old".into());
        live.live_output_key = Some("C:/scripts/clock.ps1".into());
        let mut other = ProviderCommand::new("script:other", "Clock Other", "script");
        other.source = Some(CommandSource::Script);
        let catalog = Catalog::build(vec![live, other], 1);
        let overrides = HashMap::new();
        let frecency = FrecencyStore::new();
        let mut inline = HashMap::new();
        let mut state = state();
        state.apply(PaletteAction::SetQuery {
            query: "clock".into(),
        });
        let mut cache = ViewModelCache::default();
        let first = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(first.rows.len(), 2);
        let live_index = first
            .rows
            .iter()
            .position(|row| row.item.id.as_str() == "script:live")
            .unwrap();
        let other_index = 1 - live_index;

        inline.insert("C:/scripts/clock.ps1".into(), "12:34".into());
        let rank_before = perf::count(Mark::RankStart);
        let rows_built_before = perf::count(Mark::RowsBuilt);
        let updated = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(perf::count(Mark::RankStart), rank_before);
        assert_eq!(perf::count(Mark::RowsBuilt), rows_built_before + 1);
        assert!(!Arc::ptr_eq(&first.rows, &updated.rows));
        assert_eq!(
            updated.rows[live_index].item.sublabel.as_deref(),
            Some("12:34")
        );
        assert_eq!(updated.rows[other_index].item, first.rows[other_index].item);

        let stable = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert!(Arc::ptr_eq(&updated.rows, &stable.rows));
        assert_eq!(perf::count(Mark::RowsBuilt), rows_built_before + 1);

        inline.insert("C:/scripts/hidden.ps1".into(), "hidden".into());
        let hidden = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert!(Arc::ptr_eq(&updated.rows, &hidden.rows));
        assert_eq!(perf::count(Mark::RowsBuilt), rows_built_before + 1);

        inline.remove("C:/scripts/clock.ps1");
        let removed = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(perf::count(Mark::RankStart), rank_before);
        assert_eq!(perf::count(Mark::RowsBuilt), rows_built_before + 2);
        assert!(!Arc::ptr_eq(&updated.rows, &removed.rows));
        assert_eq!(removed.rows[live_index].item.sublabel, None);
    }

    #[test]
    fn provider_collisions_merge_first_and_invalidate_on_change() {
        let mut static_dup = ProviderCommand::new("dup:command", "Static Duplicate", "script");
        static_dup.source = Some(CommandSource::Script);
        let mut static_other = ProviderCommand::new("static:other", "Other Command", "script");
        static_other.source = Some(CommandSource::Script);
        let catalog = Catalog::build(vec![static_dup, static_other], 1);
        let mut overrides = HashMap::new();
        let frecency = FrecencyStore::new();
        let inline = HashMap::new();
        let mut state = state();
        state.apply(PaletteAction::SetQuery {
            query: "dup".into(),
        });
        let mut provider_dup = ProviderCommand::new("dup:command", "Provider Duplicate", "search");
        provider_dup.keywords = vec!["dup".into()];
        let mut provider_one = ProviderCommand::new("provider:one", "Provider Alpha", "search");
        provider_one.keywords = vec!["dup".into()];
        let mut provider_one_dup =
            ProviderCommand::new("provider:one", "Provider Second", "search");
        provider_one_dup.keywords = vec!["dup".into()];
        state.provider_commands = Arc::new(vec![
            Arc::new(provider_dup.to_core_command()),
            Arc::new(provider_one.to_core_command()),
            Arc::new(provider_one_dup.to_core_command()),
        ]);
        let mut cache = ViewModelCache::default();
        let merged = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        let ids: Vec<&str> = merged.rows.iter().map(|row| row.item.id.as_str()).collect();
        assert_eq!(ids, vec!["dup:command", "provider:one"]);
        assert_eq!(merged.rows[0].item.label, "Static Duplicate");
        assert_eq!(merged.rows[1].item.label, "Provider Alpha");

        let rank_before = perf::count(Mark::RankStart);
        state.provider_commands = Arc::new(vec![Arc::new(provider_one_dup.to_core_command())]);
        let changed = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(perf::count(Mark::RankStart), rank_before + 1);
        assert_eq!(changed.rows[1].item.label, "Provider Second");

        overrides.insert(
            "provider:one".into(),
            StoreCommandOverride {
                alias: Some("zed".into()),
                ..Default::default()
            },
        );
        state.apply(PaletteAction::SetQuery {
            query: "zed".into(),
        });
        let aliased = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(aliased.rows.len(), 1);
        assert_eq!(aliased.rows[0].item.id.as_str(), "provider:one");
    }

    #[test]
    fn step_items_changed_in_place_with_equal_length_and_ends_invalidate_cache() {
        let step = Step::new("step:tools", "Tools", "Search...", StepKind::List);
        let target = CacheKey::Step("step:tools".into());
        let mut state = state();
        state.apply(PaletteAction::PushStep { step });
        state.apply(PaletteAction::SetItems {
            target: target.clone(),
            items: vec![
                PaletteItem::new("a", "Alpha", "script"),
                PaletteItem::new("b", "Beta", "script"),
                PaletteItem::new("c", "Gamma", "script"),
            ],
            preserve_selection: false,
        });
        state.apply(PaletteAction::SetQuery {
            query: "beta".into(),
        });
        let catalog = Catalog::build(Vec::new(), 1);
        let overrides = HashMap::new();
        let frecency = FrecencyStore::new();
        let inline = HashMap::new();
        let mut cache = ViewModelCache::default();
        let first = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(first.rows.len(), 1);
        assert_eq!(first.rows[0].item.label, "Beta");
        let (ptr, len, first_id, last_id) = {
            let raw = state.cached_items(&target);
            (
                raw.as_ptr(),
                raw.len(),
                raw[0].id.clone(),
                raw[raw.len() - 1].id.clone(),
            )
        };
        state.item_cache.get_mut(&target).unwrap()[1].label = "Beta Renamed".into();
        {
            let raw = state.cached_items(&target);
            assert_eq!(raw.as_ptr(), ptr);
            assert_eq!(raw.len(), len);
            assert_eq!(raw[0].id, first_id);
            assert_eq!(raw[raw.len() - 1].id, last_id);
        }
        let rank_before = perf::count(Mark::RankStart);
        let renamed = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(perf::count(Mark::RankStart), rank_before + 1);
        assert!(!Arc::ptr_eq(&first.rows, &renamed.rows));
        assert_eq!(renamed.rows.len(), 1);
        assert_eq!(renamed.rows[0].item.id.as_str(), "b");
        assert_eq!(renamed.rows[0].item.label, "Beta Renamed");
    }

    #[test]
    fn catalog_revision_removal_and_query_trace_match_fresh_full_ranking() {
        let mut alpha = ProviderCommand::new("script:a", "Old Script Alpha", "script");
        alpha.source = Some(CommandSource::Script);
        let mut beta = ProviderCommand::new("script:b", "Old Script Beta", "script");
        beta.source = Some(CommandSource::Script);
        let catalog = Catalog::build(vec![alpha.clone(), beta.clone()], 1);
        let overrides = HashMap::new();
        let frecency = FrecencyStore::new();
        let inline = HashMap::new();
        let mut state = state();
        state.apply(PaletteAction::SetQuery {
            query: "old".into(),
        });
        let mut cache = ViewModelCache::default();
        let first = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(first.rows.len(), 2);
        let rank_before = perf::count(Mark::RankStart);
        let without_beta = Catalog::build(vec![alpha], 2);
        let removed = compute(
            input(&state, &without_beta, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(perf::count(Mark::RankStart), rank_before + 1);
        assert_eq!(removed.rows.len(), 1);
        assert_eq!(removed.rows[0].item.id.as_str(), "script:a");

        let mut commands = Vec::new();
        for index in 0..60 {
            let mut command = ProviderCommand::new(
                format!("script:trace:{index}"),
                format!("Script Command {index}"),
                "script",
            );
            command.description = Some(format!("Synthetic command number {index}"));
            command.source = Some(CommandSource::Script);
            command.keywords = vec!["synthetic".into(), "benchmark".into()];
            commands.push(command);
        }
        let trace_catalog = Catalog::build(commands, 1);
        let trace_queries = [
            "sc",
            "scr",
            "script",
            "script ",
            "script 4",
            "script 42",
            "script 4",
            "script",
            "scri",
            "script command",
            "s",
            "synthetic",
            "script 42",
        ];
        let mut trace_cache = ViewModelCache::default();
        for query in trace_queries {
            state.apply(PaletteAction::SetQuery {
                query: query.into(),
            });
            let cached = compute(
                input(&state, &trace_catalog, &overrides, &frecency, &inline),
                &mut trace_cache,
            );
            let mut fresh_cache = ViewModelCache::default();
            let fresh = compute(
                input(&state, &trace_catalog, &overrides, &frecency, &inline),
                &mut fresh_cache,
            );
            assert_eq!(cached.rows.as_ref(), fresh.rows.as_ref(), "query {query:?}");
            assert_eq!(cached.total_matches, fresh.total_matches);
            assert_eq!(cached.selected_index, fresh.selected_index);
            assert_eq!(cached.footer, fresh.footer);
        }
    }

    fn complete_inline(state: &mut PaletteState, result: InlineFileResults) {
        let active = state
            .requests
            .inline_files
            .as_ref()
            .expect("inline request active");
        let request = active.id;
        let session = state.session_id;
        let query_revision = state.query_revision;
        state.apply(PaletteAction::CompleteInlineFiles {
            request,
            session,
            query_revision,
            result: Ok(result),
        });
    }

    fn inline_file(path: &str) -> PaletteItem {
        let name = path.rsplit('/').next().unwrap_or(path);
        PaletteItem {
            id: format!("file:{path}").into(),
            label: name.to_owned(),
            icon: "file".into(),
            icon_path: Some(path.to_owned()),
            action_label: Some("Open".into()),
            source: Some(CommandSource::File),
            data: ItemPayload::Text(path.to_owned()),
            ..PaletteItem::default()
        }
    }

    #[test]
    fn inline_files_replace_untouched_fallback_and_merge_below_local_results() {
        let catalog = Catalog::build(Vec::new(), 1);
        let overrides = HashMap::new();
        let frecency = FrecencyStore::new();
        let inline = HashMap::new();
        let mut palette_state = state();
        let mut cache = ViewModelCache::default();
        palette_state.apply(PaletteAction::SetQuery {
            query: "invoice".into(),
        });
        let pending = compute(
            input(&palette_state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(pending.rows[0].item.id.as_str(), "fallback:files");
        complete_inline(
            &mut palette_state,
            InlineFileResults {
                query: "invoice".into(),
                items: vec![inline_file("C:/docs/April Invoice.pdf")],
                has_more: true,
                best_class: None,
            },
        );
        let settled = compute(
            input(&palette_state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        let ids: Vec<&str> = settled
            .rows
            .iter()
            .map(|row| row.item.id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec!["file:C:/docs/April Invoice.pdf", "fallback:show-all-files"]
        );
        assert!(
            settled
                .rows
                .iter()
                .all(|row| row.item.id.as_str() != "fallback:web")
        );

        // Local matches stay ahead of inline files; arriving files do not rerank.
        let mut report_a = command("script:report-a", "Report Alpha", CommandSource::Script);
        report_a.description = Some("synthetic".into());
        let report_b = command("script:report-b", "Report Beta", CommandSource::Script);
        let catalog = Catalog::build(vec![report_a, report_b], 1);
        let mut palette_state = state();
        let mut cache = ViewModelCache::default();
        palette_state.apply(PaletteAction::SetQuery {
            query: "report".into(),
        });
        let initial = compute(
            input(&palette_state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(initial.rows.len(), 2);
        palette_state.apply(PaletteAction::SetSelection { index: 1 });
        let rank_before = perf::count(Mark::RankStart);
        complete_inline(
            &mut palette_state,
            InlineFileResults {
                query: "report".into(),
                items: vec![inline_file("C:/docs/report.pdf")],
                has_more: true,
                best_class: None,
            },
        );
        let merged = compute(
            input(&palette_state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(perf::count(Mark::RankStart), rank_before);
        let ids: Vec<&str> = merged.rows.iter().map(|row| row.item.id.as_str()).collect();
        assert_eq!(ids[0], "script:report-a");
        assert_eq!(ids[1], "script:report-b");
        assert_eq!(ids[2], "file:C:/docs/report.pdf");
        assert_eq!(ids[3], "fallback:show-all-files");
        assert_eq!(merged.selected_index, 1);
        assert_eq!(
            merged.selected_item.as_ref().map(|item| item.id.as_str()),
            Some("script:report-b")
        );

        // Explorer folder context adds the dedicated folder scope row.
        let vm = compute(
            ViewModelInput {
                explorer_folder: Some("C:/Explorer"),
                ..input(&palette_state, &catalog, &overrides, &frecency, &inline)
            },
            &mut cache,
        );
        assert!(
            vm.rows
                .iter()
                .any(|row| row.item.id.as_str() == "fallback:search-folder")
        );
    }

    #[test]
    fn view_model_uses_worker_best_class_instead_of_reclassifying_files() {
        let catalog = Catalog::build(
            vec![command(
                "script:report-gen",
                "Report Generator",
                CommandSource::Script,
            )],
            1,
        );
        let overrides = HashMap::new();
        let frecency = FrecencyStore::new();
        let inline = HashMap::new();
        let mut palette_state = state();
        let mut cache = ViewModelCache::default();
        palette_state.apply(PaletteAction::SetQuery {
            query: "rprt".into(),
        });
        let pending = compute(
            input(&palette_state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(pending.rows[0].item.id.as_str(), "script:report-gen");
        complete_inline(
            &mut palette_state,
            InlineFileResults {
                query: "rprt".into(),
                items: vec![inline_file("C:/Docs/zzz")],
                has_more: false,
                best_class: Some(MatchClass::Fuzzy),
            },
        );
        let arrived = compute(
            input(&palette_state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        let ids: Vec<&str> = arrived
            .rows
            .iter()
            .map(|row| row.item.id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec!["script:report-gen", "file:C:/Docs/zzz"],
            "view model must use the worker's winning class, not reclassify"
        );
    }

    #[test]
    fn untouched_weak_local_yields_to_arriving_exact_file_but_strong_local_stays_first() {
        let overrides = HashMap::new();
        let frecency = FrecencyStore::new();
        let inline = HashMap::new();

        // Untouched weak (fuzzy) local row at 0: the arriving exact file may
        // move above it through the class-aware insertion position.
        let catalog = Catalog::build(
            vec![command(
                "script:report-gen",
                "Report Generator",
                CommandSource::Script,
            )],
            1,
        );
        let mut palette_state = state();
        let mut cache = ViewModelCache::default();
        palette_state.apply(PaletteAction::SetQuery {
            query: "rprt".into(),
        });
        let pending = compute(
            input(&palette_state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(pending.rows[0].item.id.as_str(), "script:report-gen");
        complete_inline(
            &mut palette_state,
            InlineFileResults {
                query: "rprt".into(),
                items: vec![inline_file("C:/Docs/rprt")],
                has_more: false,
                best_class: Some(MatchClass::Exact),
            },
        );
        let arrived = compute(
            input(&palette_state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        let ids: Vec<&str> = arrived
            .rows
            .iter()
            .map(|row| row.item.id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec!["file:C:/Docs/rprt", "script:report-gen"],
            "exact late file must be allowed above an untouched fuzzy local"
        );

        // A strong local row is never displaced, even before interaction.
        let catalog = Catalog::build(
            vec![command(
                "script:report-gen",
                "Report Generator",
                CommandSource::Script,
            )],
            1,
        );
        let mut palette_state = state();
        let mut cache = ViewModelCache::default();
        palette_state.apply(PaletteAction::SetQuery {
            query: "report".into(),
        });
        let pending = compute(
            input(&palette_state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(pending.rows[0].item.id.as_str(), "script:report-gen");
        complete_inline(
            &mut palette_state,
            InlineFileResults {
                query: "report".into(),
                items: vec![inline_file("C:/Docs/report")],
                has_more: false,
                best_class: Some(MatchClass::Exact),
            },
        );
        let arrived = compute(
            input(&palette_state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        let ids: Vec<&str> = arrived
            .rows
            .iter()
            .map(|row| row.item.id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec!["script:report-gen", "file:C:/Docs/report"],
            "late file must not displace a strong local"
        );

        // After interaction the late exact file always goes below the
        // selected row, even when that row is only fuzzy.
        let catalog = Catalog::build(
            vec![command(
                "script:report-gen",
                "Report Generator",
                CommandSource::Script,
            )],
            1,
        );
        let mut palette_state = state();
        let mut cache = ViewModelCache::default();
        palette_state.apply(PaletteAction::SetQuery {
            query: "rprt".into(),
        });
        let _ = compute(
            input(&palette_state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        palette_state.apply(PaletteAction::SetSelection { index: 0 });
        complete_inline(
            &mut palette_state,
            InlineFileResults {
                query: "rprt".into(),
                items: vec![inline_file("C:/Docs/rprt")],
                has_more: false,
                best_class: Some(MatchClass::Exact),
            },
        );
        let arrived = compute(
            input(&palette_state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        let ids: Vec<&str> = arrived
            .rows
            .iter()
            .map(|row| row.item.id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec!["script:report-gen", "file:C:/Docs/rprt"],
            "after interaction the file goes below the selected row"
        );
    }

    #[test]
    fn query_revision_invalidates_stale_inline_rows_but_scope_restore_keeps_them() {
        let catalog = Catalog::build(Vec::new(), 1);
        let overrides = HashMap::new();
        let frecency = FrecencyStore::new();
        let inline = HashMap::new();
        let mut palette_state = state();
        let mut cache = ViewModelCache::default();
        palette_state.apply(PaletteAction::SetQuery {
            query: "alpha".into(),
        });
        let pending = compute(
            input(&palette_state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(pending.rows[0].item.id.as_str(), "fallback:files");
        complete_inline(
            &mut palette_state,
            InlineFileResults {
                query: "alpha".into(),
                items: vec![inline_file("C:/docs/alpha.pdf")],
                has_more: false,
                best_class: None,
            },
        );
        let found = compute(
            input(&palette_state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(found.rows[0].item.id.as_str(), "file:C:/docs/alpha.pdf");

        // Entering a scope and escaping restores the same query revision and
        // keeps the already displayed inline rows actionable.
        palette_state.apply(PaletteAction::EnterRootScope {
            kind: RootScopeKind::Files,
            query: "alpha".into(),
            return_selected_id: Some(ItemId::from("file:C:/docs/alpha.pdf")),
        });
        let scoped = compute(
            input(&palette_state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert!(
            scoped
                .rows
                .iter()
                .all(|row| !row.item.id.as_str().starts_with("file:"))
        );
        palette_state.apply(PaletteAction::ExitRootScope);
        let restored = compute(
            input(&palette_state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert!(
            restored
                .rows
                .iter()
                .any(|row| row.item.id.as_str() == "file:C:/docs/alpha.pdf"),
            "scope escape must keep displayed inline rows"
        );

        // Search A, receive file, clear to browsing, paste A again. The new
        // query revision must not resurrect the previous A rows while pending.
        palette_state.apply(PaletteAction::SetQuery {
            query: "alpha".into(),
        });
        complete_inline(
            &mut palette_state,
            InlineFileResults {
                query: "alpha".into(),
                items: vec![inline_file("C:/docs/alpha.pdf")],
                has_more: false,
                best_class: None,
            },
        );
        let _ = compute(
            input(&palette_state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        palette_state.apply(PaletteAction::SetQuery {
            query: String::new(),
        });
        let _ = compute(
            input(&palette_state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        palette_state.apply(PaletteAction::SetQuery {
            query: "alpha".into(),
        });
        // Provider search completes for the new revision (even with no rows).
        palette_state.async_result_revision = palette_state.async_result_revision.wrapping_add(1);
        let repasted = compute(
            input(&palette_state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        let ids: Vec<&str> = repasted
            .rows
            .iter()
            .map(|row| row.item.id.as_str())
            .collect();
        assert_eq!(ids[0], "fallback:files", "stale rows resurrected: {ids:?}");
        assert!(
            !ids.iter().any(|id| id.starts_with("file:")),
            "stale file actionable while new lookup is pending: {ids:?}"
        );
        complete_inline(
            &mut palette_state,
            InlineFileResults {
                query: "alpha".into(),
                items: Vec::new(),
                has_more: false,
                best_class: None,
            },
        );
        let settled = compute(
            input(&palette_state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        let ids: Vec<&str> = settled
            .rows
            .iter()
            .map(|row| row.item.id.as_str())
            .collect();
        assert_eq!(ids[0], "fallback:web", "settled rows: {ids:?}");
        assert!(
            !ids.iter().any(|id| id.starts_with("file:")),
            "stale file retained after empty completion: {ids:?}"
        );
    }

    #[test]
    fn late_results_preserve_selected_identity_and_position() {
        let catalog = Catalog::build(Vec::new(), 1);
        let overrides = HashMap::new();
        let frecency = FrecencyStore::new();
        let inline = HashMap::new();
        let mut palette_state = state();
        let mut cache = ViewModelCache::default();
        palette_state.apply(PaletteAction::SetQuery {
            query: "rhino".into(),
        });
        palette_state.provider_commands = Arc::new(vec![Arc::new(
            ProviderCommand::new("bookmark:one", "Rhino One", "bookmark").to_core_command(),
        )]);
        let first = compute(
            input(&palette_state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(first.rows[0].item.id.as_str(), "bookmark:one");
        palette_state.apply(PaletteAction::SetSelection { index: 0 });
        // Late provider result would rank above the selected row.
        palette_state.provider_commands = Arc::new(vec![
            Arc::new(
                ProviderCommand::new("bookmark:two", "Rhino Two", "bookmark").to_core_command(),
            ),
            Arc::new(
                ProviderCommand::new("bookmark:one", "Rhino One", "bookmark").to_core_command(),
            ),
        ]);
        palette_state.async_result_revision = palette_state.async_result_revision.wrapping_add(1);
        let late = compute(
            input(&palette_state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(late.rows[0].item.id.as_str(), "bookmark:one");
        assert_eq!(late.rows[1].item.id.as_str(), "bookmark:two");
        assert_eq!(late.selected_index, 0);
        assert_eq!(
            late.selected_item.as_ref().map(|item| item.id.as_str()),
            Some("bookmark:one")
        );

        // While the inline lookup is pending, an untouched fallback order
        // settles to web first; after navigation the old row stays put.
        let mut untouched = state();
        let mut untouched_cache = ViewModelCache::default();
        untouched.apply(PaletteAction::SetQuery {
            query: "weather tomorrow".into(),
        });
        let pending = compute(
            input(&untouched, &catalog, &overrides, &frecency, &inline),
            &mut untouched_cache,
        );
        assert_eq!(pending.rows[0].item.id.as_str(), "fallback:files");
        complete_inline(
            &mut untouched,
            InlineFileResults {
                query: "weather tomorrow".into(),
                items: Vec::new(),
                has_more: false,
                best_class: None,
            },
        );
        let settled = compute(
            input(&untouched, &catalog, &overrides, &frecency, &inline),
            &mut untouched_cache,
        );
        assert_eq!(settled.rows[0].item.id.as_str(), "fallback:web");

        let mut navigated = state();
        let mut navigated_cache = ViewModelCache::default();
        navigated.apply(PaletteAction::SetQuery {
            query: "weather tomorrow".into(),
        });
        let pending = compute(
            input(&navigated, &catalog, &overrides, &frecency, &inline),
            &mut navigated_cache,
        );
        assert_eq!(pending.rows[0].item.id.as_str(), "fallback:files");
        navigated.apply(PaletteAction::SetSelection { index: 1 });
        complete_inline(
            &mut navigated,
            InlineFileResults {
                query: "weather tomorrow".into(),
                items: Vec::new(),
                has_more: false,
                best_class: None,
            },
        );
        let settled = compute(
            input(&navigated, &catalog, &overrides, &frecency, &inline),
            &mut navigated_cache,
        );
        assert_eq!(settled.rows[0].item.id.as_str(), "fallback:files");
        assert_eq!(settled.rows[1].item.id.as_str(), "fallback:web");
        assert_eq!(settled.selected_index, 1);
        assert_eq!(
            settled.selected_item.as_ref().map(|item| item.id.as_str()),
            Some("fallback:web")
        );

        // A real provider result arriving after navigating onto a fallback row
        // stays below it and cannot shift the selected row upward.
        let mut fallback_selected = state();
        let mut fallback_cache = ViewModelCache::default();
        fallback_selected.apply(PaletteAction::SetQuery {
            query: "rhino".into(),
        });
        let pending = compute(
            input(&fallback_selected, &catalog, &overrides, &frecency, &inline),
            &mut fallback_cache,
        );
        assert_eq!(pending.rows[0].item.id.as_str(), "fallback:files");
        assert_eq!(pending.rows[1].item.id.as_str(), "fallback:web");
        fallback_selected.apply(PaletteAction::SetSelection { index: 1 });
        fallback_selected.provider_commands = Arc::new(vec![Arc::new(
            ProviderCommand::new("bookmark:rhino", "Rhino Docs", "bookmark").to_core_command(),
        )]);
        fallback_selected.async_result_revision =
            fallback_selected.async_result_revision.wrapping_add(1);
        let late = compute(
            input(&fallback_selected, &catalog, &overrides, &frecency, &inline),
            &mut fallback_cache,
        );
        assert_eq!(late.rows[0].item.id.as_str(), "fallback:files");
        assert_eq!(late.rows[1].item.id.as_str(), "fallback:web");
        assert_eq!(late.rows[2].item.id.as_str(), "bookmark:rhino");
        assert_eq!(late.selected_index, 1);
        assert_eq!(
            late.selected_item.as_ref().map(|item| item.id.as_str()),
            Some("fallback:web")
        );
    }
}
