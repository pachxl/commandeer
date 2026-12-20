//! Pure palette view-model projection matching `src/components/Palette.tsx`.
//!
//! All expensive catalog conversions are cached by input revision so
//! keystrokes only rank the cached search records and clone the visible rows.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use commandeer_core::palette::{
    AT_PREFIXES, ActionItem, CacheKey, CommandSource, ItemPayload, LivePreview, MAX_VISIBLE_ITEMS,
    PaletteItem, PaletteState, PendingConfirmation, SETTINGS_COMMAND_ID, StepKind,
    VOLUME_MIXER_COMMAND_ID, build_fallback_items, command_to_item,
};
use commandeer_core::perf::{self, Mark};
use commandeer_core::ranking::{
    CommandOverride as RankingOverride, FrecencyStore, HighlightSegment, Overrides, SearchRecord,
    SearchSource, build_query_results, get_highlight_positions, highlight_segments, js_trim,
    rank_step_items,
};
use commandeer_providers::{FeatureFlags, ProviderCommand};
use commandeer_services::CommandOverride as StoreCommandOverride;

use crate::catalog::Catalog;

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
}

#[derive(Default)]
pub struct ViewModelCache {
    catalog: Option<CatalogCache>,
    root_browse: Option<RootBrowseCache>,
    items: Option<ItemsCache>,
}

struct CatalogCache {
    catalog_revision: u64,
    overrides_fingerprint: u64,
    flat_items: Vec<PaletteItem>,
    flat_ids: HashSet<String>,
    flat_records: Vec<SearchRecord>,
    ranking_overrides: Overrides,
}

struct RootBrowseCache {
    catalog_revision: u64,
    overrides_fingerprint: u64,
    last_command: Option<String>,
    items: Vec<PaletteItem>,
}

struct ItemsCache {
    tag: String,
    ptr: usize,
    len: usize,
    first_id: Option<String>,
    last_id: Option<String>,
    records: Vec<SearchRecord>,
}

fn overrides_fingerprint(overrides: &HashMap<String, StoreCommandOverride>) -> u64 {
    let mut entries: Vec<_> = overrides.iter().collect();
    entries.sort_by_key(|(id, _)| *id);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for (id, ov) in entries {
        id.hash(&mut hasher);
        ov.alias.hash(&mut hasher);
        ov.pinned.hash(&mut hasher);
        ov.hotkey.hash(&mut hasher);
        ov.show_at_root.hash(&mut hasher);
    }
    hasher.finish()
}

fn ranking_overrides(overrides: &HashMap<String, StoreCommandOverride>) -> Overrides {
    overrides
        .iter()
        .map(|(id, ov)| {
            (
                id.clone(),
                RankingOverride {
                    alias: ov.alias.clone().filter(|alias| !alias.is_empty()),
                    pinned: ov.pinned.unwrap_or(false),
                    hotkey: ov.hotkey.clone(),
                    show_at_root: ov.show_at_root,
                },
            )
        })
        .collect()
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

fn ensure_catalog_cache<'a>(
    cache: &'a mut ViewModelCache,
    catalog: &Catalog,
    overrides: &HashMap<String, StoreCommandOverride>,
) -> &'a CatalogCache {
    let fingerprint = overrides_fingerprint(overrides);
    let fresh = cache.catalog.as_ref().is_some_and(|static_cache| {
        static_cache.catalog_revision == catalog.revision
            && static_cache.overrides_fingerprint == fingerprint
    });
    if !fresh {
        let mut flat_items = Vec::new();
        let mut flat_ids = HashSet::new();
        let mut flat_records = Vec::new();
        for command in catalog.provider_commands() {
            if command.is_folder || command.id == SETTINGS_COMMAND_ID {
                continue;
            }
            let item = apply_alias(command.to_flat_palette_item(), overrides);
            flat_ids.insert(item.id.as_str().to_owned());
            flat_records.push(record_from_item(&item));
            flat_items.push(item);
        }
        cache.catalog = Some(CatalogCache {
            catalog_revision: catalog.revision,
            overrides_fingerprint: fingerprint,
            flat_items,
            flat_ids,
            flat_records,
            ranking_overrides: ranking_overrides(overrides),
        });
    }
    cache.catalog.as_ref().expect("catalog cache populated")
}

fn root_browse_items<'a>(
    cache: &'a mut ViewModelCache,
    catalog: &Catalog,
    overrides: &HashMap<String, StoreCommandOverride>,
    last_command: Option<&str>,
) -> &'a [PaletteItem] {
    let fingerprint = overrides_fingerprint(overrides);
    let fresh = cache.root_browse.as_ref().is_some_and(|cached| {
        cached.catalog_revision == catalog.revision
            && cached.overrides_fingerprint == fingerprint
            && cached.last_command.as_deref() == last_command
    });
    if !fresh {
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
        let items = script_folders
            .into_iter()
            .chain(script_loose)
            .chain(builtin_folders)
            .chain(builtin_loose)
            .map(|command| apply_alias(command.to_palette_item(), overrides))
            .collect();
        cache.root_browse = Some(RootBrowseCache {
            catalog_revision: catalog.revision,
            overrides_fingerprint: fingerprint,
            last_command: last_command.map(str::to_owned),
            items,
        });
    }
    &cache
        .root_browse
        .as_ref()
        .expect("root browse cache populated")
        .items
}

fn step_records<'a>(
    cache: &'a mut ViewModelCache,
    tag: &str,
    raw: &[PaletteItem],
) -> &'a [SearchRecord] {
    let ptr = raw.as_ptr() as usize;
    let len = raw.len();
    let first_id = raw.first().map(|item| item.id.as_str().to_owned());
    let last_id = raw.last().map(|item| item.id.as_str().to_owned());
    let fresh = cache.items.as_ref().is_some_and(|cached| {
        cached.tag == tag
            && cached.ptr == ptr
            && cached.len == len
            && cached.first_id == first_id
            && cached.last_id == last_id
    });
    if !fresh {
        let records = raw.iter().map(record_from_item).collect();
        cache.items = Some(ItemsCache {
            tag: tag.to_owned(),
            ptr,
            len,
            first_id,
            last_id,
            records,
        });
    }
    &cache.items.as_ref().expect("items cache populated").records
}

fn overlay_inline(mut item: PaletteItem, inline_outputs: &HashMap<String, String>) -> PaletteItem {
    if let Some(key) = item.live_output_key.as_deref()
        && let Some(output) = inline_outputs.get(key)
    {
        item.sublabel = Some(output.clone());
    }
    item
}

fn build_rows(
    items: Vec<PaletteItem>,
    total_matches: usize,
    highlight_query: &str,
    inline_outputs: &HashMap<String, String>,
    selected_index: usize,
) -> (Arc<Vec<ViewModelRow>>, usize, Option<PaletteItem>) {
    let visible: Vec<PaletteItem> = items
        .into_iter()
        .take(MAX_VISIBLE_ITEMS)
        .map(|item| overlay_inline(item, inline_outputs))
        .collect();
    let clamped =
        commandeer_core::palette::clamp_selection_index(selected_index as i64, visible.len());
    let mut rows = Vec::with_capacity(visible.len());
    let mut selected_item = None;
    for (index, item) in visible.into_iter().enumerate() {
        let positions = get_highlight_positions(highlight_query, &item.label);
        let segments = highlight_segments(&item.label, &positions);
        if index == clamped {
            selected_item = Some(item.clone());
        }
        rows.push(ViewModelRow {
            item,
            positions,
            segments,
        });
    }
    perf::mark(Mark::RowsBuilt, rows.len() as i64, 0);
    (Arc::new(rows), total_matches, selected_item)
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
pub fn compute(input: ViewModelInput<'_>, cache: &mut ViewModelCache) -> ViewModel {
    let state = input.state;
    let at = state.at_mode();
    let current_step = state.current_step();
    let is_input_step = current_step.is_some_and(|step| step.is_input_step());
    let is_slider_step = current_step.is_some_and(|step| step.is_slider_step());
    let is_form_step = current_step.is_some_and(|step| step.is_form_step());
    let is_grid_step = current_step.is_some_and(|step| step.is_grid_step());
    let is_volume_mixer_step = current_step.is_some_and(|step| step.is_volume_mixer_step());

    let catalog_cache = ensure_catalog_cache(cache, input.catalog, input.overrides);
    let ranking_overrides = catalog_cache.ranking_overrides.clone();
    let highlight_query = if at.at_raw.is_none() {
        js_trim(&state.query).to_owned()
    } else if !at.folder_query.is_empty() {
        at.folder_query.clone()
    } else {
        at.find_query.clone()
    };

    let suppress_rows = current_step.is_some_and(|step| step.kind.suppresses_list_results());
    let mut rows_items: Vec<PaletteItem> = Vec::new();
    let mut total_matches = 0usize;

    if suppress_rows {
        // Input, slider, form and mixer steps render no list rows.
    } else if at.at_suggest_mode {
        let prefix = at.at_token.as_deref().unwrap_or("@");
        rows_items = AT_PREFIXES
            .iter()
            .filter(|prefix_item| prefix_item.token.starts_with(prefix))
            .map(|prefix_item| PaletteItem {
                id: format!("at:{}", prefix_item.token).into(),
                label: prefix_item.token.to_owned(),
                sublabel: Some(prefix_item.description.to_owned()),
                icon: prefix_item.icon.to_owned(),
                data: ItemPayload::AtPrefix(prefix_item.token.to_owned()),
                action_label: Some("Use".into()),
                ..PaletteItem::default()
            })
            .collect();
        total_matches = rows_items.len();
    } else if at.web_mode {
        if !at.web_query.is_empty() {
            rows_items.push(PaletteItem {
                id: format!("web:{}", at.web_query).into(),
                label: format!("Search the web for \"{}\"", at.web_query),
                sublabel: Some("Opens your browser".into()),
                icon: "search".into(),
                data: ItemPayload::WebQuery(at.web_query.clone()),
                action_label: Some("Search".into()),
                ..PaletteItem::default()
            });
        }
        total_matches = rows_items.len();
    } else if at.calc_mode || at.time_mode {
        // Preview shown in the search bar, no list row.
    } else if at.find_mode {
        let raw = state.cached_items(&CacheKey::Global);
        total_matches = raw.len();
        rows_items.extend(raw.iter().take(MAX_VISIBLE_ITEMS).cloned());
        // `rows_items` is already capped; build_rows will also cap harmlessly.
        if raw.len() > MAX_VISIBLE_ITEMS {
            // Preserve total_matches semantics while only cloning the slice.
            total_matches = raw.len();
        }
    } else if current_step.is_some() || at.folder_mode {
        let (tag, raw, filter_query): (String, &[PaletteItem], String) =
            if let Some(step) = current_step {
                (
                    format!("step:{}", step.id),
                    state.cached_items(&CacheKey::Step(step.id.clone())),
                    state.query.clone(),
                )
            } else {
                (
                    "folder".to_string(),
                    state.cached_items(&CacheKey::Folder),
                    at.folder_query.clone(),
                )
            };
        let records = step_records(cache, &tag, raw);
        perf::mark(Mark::RankStart, records.len() as i64, 0);
        let ranked = rank_step_items(records, &filter_query);
        perf::mark(Mark::RankEnd, raw.len() as i64, ranked.len() as i64);
        total_matches = ranked.len();
        rows_items.reserve(ranked.len().min(MAX_VISIBLE_ITEMS));
        for hit in ranked.into_iter().take(MAX_VISIBLE_ITEMS) {
            if let Some(item) = raw.get(hit.index) {
                rows_items.push(item.clone());
            }
        }
    } else if !state.query.is_empty() {
        let base_len = catalog_cache.flat_records.len();
        let provider_commands = &state.provider_commands;
        let mut provider_items: Vec<PaletteItem> = Vec::new();
        let mut merged_records: Option<Vec<SearchRecord>> = None;
        if !provider_commands.is_empty() {
            let mut records = catalog_cache.flat_records.clone();
            let mut local_seen: HashSet<String> = HashSet::new();
            for command in provider_commands {
                let id = command.id.as_str();
                if catalog_cache.flat_ids.contains(id) || !local_seen.insert(id.to_owned()) {
                    continue;
                }
                let item = apply_alias(command_to_item(command), input.overrides);
                records.push(record_from_item(&item));
                provider_items.push(item);
            }
            merged_records = Some(records);
        }
        let records: &[SearchRecord] = match &merged_records {
            Some(records) => records,
            None => &catalog_cache.flat_records,
        };
        perf::mark(Mark::RankStart, records.len() as i64, 0);
        let ranked = build_query_results(
            records,
            &state.query,
            &ranking_overrides,
            input.frecency,
            input.now_ms,
        );
        perf::mark(Mark::RankEnd, records.len() as i64, ranked.len() as i64);
        if ranked.is_empty() {
            let fallback = build_fallback_items(&state.query);
            total_matches = fallback.len();
            rows_items.extend(fallback.into_iter().take(MAX_VISIBLE_ITEMS));
        } else {
            total_matches = ranked.len();
            for hit in ranked.into_iter().take(MAX_VISIBLE_ITEMS) {
                if hit.index < base_len {
                    if let Some(item) = catalog_cache.flat_items.get(hit.index) {
                        rows_items.push(item.clone());
                    }
                } else if let Some(item) = provider_items.get(hit.index - base_len) {
                    rows_items.push(item.clone());
                }
            }
        }
    } else {
        let root_items =
            root_browse_items(cache, input.catalog, input.overrides, input.last_command);
        total_matches = root_items.len();
        rows_items.extend(root_items.iter().take(MAX_VISIBLE_ITEMS).cloned());
    }

    let clamped_index = commandeer_core::palette::clamp_selection_index(
        state.selected_index as i64,
        rows_items.len().min(MAX_VISIBLE_ITEMS),
    );
    let (rows, total_matches, selected_item) = build_rows(
        rows_items,
        total_matches,
        &highlight_query,
        input.inline_outputs,
        state.selected_index,
    );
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
            "Try fewer words, or use @find for files.".to_string()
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
    });

    ViewModel {
        rows,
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
    let mut scratch = ViewModelCache::default();
    root_browse_items(&mut scratch, catalog, overrides, last_command).to_vec()
}

pub fn flat_cache_items(
    catalog: &Catalog,
    overrides: &HashMap<String, StoreCommandOverride>,
) -> Vec<PaletteItem> {
    let mut scratch = ViewModelCache::default();
    let static_cache = ensure_catalog_cache(&mut scratch, catalog, overrides);
    static_cache.flat_items.clone()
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
        CommandSource, PaletteAction, PaletteState, Step, StepKind, initial_state,
    };
    use commandeer_core::ranking::FrecencyStore;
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
        state.provider_commands = vec![
            provider_dup.to_core_command(),
            provider_kill.to_core_command(),
        ];
        let vm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        let ids: Vec<&str> = vm.rows.iter().map(|row| row.item.id.as_str()).collect();
        assert_eq!(ids, vec!["dup:command", "process:kill:demo"]);
        assert_eq!(vm.rows[0].item.label, "Duplicate Root");

        // No match -> three actionable fallback rows with curly quotes.
        state.provider_commands.clear();
        state.apply(PaletteAction::SetQuery {
            query: "zzzz".into(),
        });
        let vm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        let ids: Vec<&str> = vm.rows.iter().map(|row| row.item.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["fallback:web", "fallback:files", "fallback:github"]
        );
        assert_eq!(vm.rows[0].item.label, "Search the web for “zzzz”");
        assert!(vm.rows[0].item.sublabel.is_none());
        assert_eq!(vm.rows[1].item.action_label.as_deref(), Some("Search"));
    }

    #[test]
    fn at_modes_web_find_folder_and_step_filtering_with_highlights() {
        let catalog = Catalog::build(Vec::new(), 1);
        let overrides = HashMap::new();
        let frecency = FrecencyStore::new();
        let inline = HashMap::new();
        let mut state = state();
        let mut cache = ViewModelCache::default();

        // @ suggestions
        state.apply(PaletteAction::SetQuery { query: "@".into() });
        let vm = compute(
            input(&state, &catalog, &overrides, &frecency, &inline),
            &mut cache,
        );
        assert_eq!(vm.rows.len(), AT_PREFIXES.len());
        assert_eq!(vm.rows[0].item.id.as_str(), "at:@find");
        assert_eq!(vm.rows[0].item.action_label.as_deref(), Some("Use"));
        assert_eq!(vm.highlight_query, "");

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
        assert_eq!(vm.rows[0].item.id.as_str(), "fallback:web");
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
        assert_eq!(empty.message, "Try fewer words, or use @find for files.");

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
        state.provider_commands = Vec::new();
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
}
