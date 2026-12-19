//! Shared helpers for the golden-fixture differential tests.
//!
//! Every helper here is only glue between the synthetic JSON fixtures and the
//! public `commandeer_core` API. No production behavior is reimplemented.

#![allow(dead_code)]

use std::fs;
use std::path::PathBuf;

use commandeer_core::palette::{
    self, Command, CommandSource, PaletteAction, PaletteItem, PaletteState, Step, StepKind,
    StepResult,
};
use commandeer_core::ranking::{
    self, CommandOverride, FrecencyRawEntry, FrecencyStore, SearchRecord, SearchSource,
};
use serde_json::{Map, Value, json};

pub const REFERENCE_COMMIT: &str = "91a4244d12e8d848e37d8a95c43da8074b35bc8a";
pub const REFERENCE_BRANCH: &str = "codex/gpui-migration";

pub fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("fixtures")
        .join(name)
}

pub fn load_fixture(name: &str) -> Value {
    let path = fixture_path(name);
    let raw = fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    serde_json::from_str(&raw)
        .unwrap_or_else(|err| panic!("failed to parse {}: {err}", path.display()))
}

pub fn str_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("expected string field {key:?} in {value}"))
}

pub fn opt_str_field(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

pub fn array_field<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_else(|| panic!("expected array field {key:?} in {value}"))
}

pub fn object_field<'a>(value: &'a Value, key: &str) -> &'a Map<String, Value> {
    value
        .get(key)
        .and_then(Value::as_object)
        .unwrap_or_else(|| panic!("expected object field {key:?} in {value}"))
}

pub fn opts<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.get(key).filter(|v| !v.is_null())
}

pub fn approx_eq(actual: f64, expected: f64) -> bool {
    let tolerance = 1e-9 * expected.abs().max(1.0);
    (actual - expected).abs() <= tolerance
}

pub fn assert_approx(actual: f64, expected: f64, context: &str) {
    assert!(
        approx_eq(actual, expected),
        "{context}: expected {expected:?}, got {actual:?} (diff {})",
        (actual - expected).abs()
    );
}

pub fn ranking_source(value: &Value) -> Option<SearchSource> {
    value
        .get("source")
        .and_then(Value::as_str)
        .map(|source| match source {
            "builtin" => SearchSource::Builtin,
            "script" => SearchSource::Script,
            "app" => SearchSource::App,
            "window" => SearchSource::Window,
            "file" => SearchSource::File,
            "calculator" => SearchSource::Calculator,
            "system" => SearchSource::System,
            "quicklink" => SearchSource::Quicklink,
            "clipboard" => SearchSource::Clipboard,
            "bookmark" => SearchSource::Bookmark,
            "note" => SearchSource::Note,
            other => panic!("unknown ranking source {other:?}"),
        })
}

pub fn palette_source(value: &Value) -> Option<CommandSource> {
    value
        .get("source")
        .and_then(Value::as_str)
        .map(|source| match source {
            "builtin" => CommandSource::Builtin,
            "script" => CommandSource::Script,
            "app" => CommandSource::App,
            "window" => CommandSource::Window,
            "file" => CommandSource::File,
            "calculator" => CommandSource::Calculator,
            "system" => CommandSource::System,
            "quicklink" => CommandSource::Quicklink,
            "clipboard" => CommandSource::Clipboard,
            "bookmark" => CommandSource::Bookmark,
            "note" => CommandSource::Note,
            other => panic!("unknown palette source {other:?}"),
        })
}

pub fn search_record(value: &Value) -> SearchRecord {
    SearchRecord {
        id: str_field(value, "id").to_owned(),
        label: str_field(value, "label").to_owned(),
        sublabel: opt_str_field(value, "sublabel"),
        search_text: opt_str_field(value, "searchText"),
        source: ranking_source(value),
    }
}

pub fn palette_item(value: &Value) -> PaletteItem {
    let mut item = PaletteItem::new(
        str_field(value, "id"),
        str_field(value, "label"),
        opt_str_field(value, "icon").unwrap_or_else(|| "script".to_owned()),
    );
    item.sublabel = opt_str_field(value, "sublabel");
    item.search_text = opt_str_field(value, "searchText");
    item.source = palette_source(value);
    item.action_label = opt_str_field(value, "actionLabel");
    item.is_folder = value
        .get("isFolder")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    item
}

pub fn palette_command(value: &Value) -> Command {
    let mut command = Command::new(
        str_field(value, "id"),
        str_field(value, "label"),
        opt_str_field(value, "icon").unwrap_or_else(|| "app".to_owned()),
    );
    command.description = opt_str_field(value, "description");
    command.source = palette_source(value);
    command.aliases = value
        .get("aliases")
        .and_then(Value::as_array)
        .map(|aliases| {
            aliases
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    command
}

pub fn ranking_overrides(value: &Value) -> ranking::Overrides {
    let map = value.as_object().expect("overrides object");
    let mut out = ranking::Overrides::new();
    for (id, raw) in map {
        let alias = raw.get("alias").and_then(Value::as_str).map(str::to_owned);
        let pinned = raw.get("pinned").and_then(Value::as_bool).unwrap_or(false);
        let hotkey = raw.get("hotkey").and_then(Value::as_str).map(str::to_owned);
        let show_at_root = raw.get("showAtRoot").and_then(Value::as_bool);
        out.insert(
            id.clone(),
            CommandOverride {
                alias,
                pinned,
                hotkey,
                show_at_root,
            },
        );
    }
    out
}

pub fn palette_override_from_value(value: &Value) -> Option<palette::CommandOverride> {
    let raw = value.as_object()?;
    Some(palette::CommandOverride {
        alias: raw.get("alias").and_then(Value::as_str).map(str::to_owned),
        pinned: raw.get("pinned").and_then(Value::as_bool),
        hotkey: raw.get("hotkey").and_then(Value::as_str).map(str::to_owned),
        show_at_root: raw.get("showAtRoot").and_then(Value::as_bool),
    })
}

pub fn ranking_record_from_item(item: &PaletteItem) -> SearchRecord {
    SearchRecord {
        id: item.id.as_str().to_owned(),
        label: item.label.clone(),
        sublabel: item.sublabel.clone(),
        search_text: item.search_text.clone(),
        source: item.source.map(|source| match source {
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
        }),
    }
}

pub fn step_from_json(value: &Value, kind: StepKind) -> Step {
    let id = str_field(value, "id");
    let label = value.get("label").and_then(Value::as_str).unwrap_or(id);
    let placeholder = value
        .get("placeholder")
        .and_then(Value::as_str)
        .unwrap_or("Search...");
    Step::new(id, label, placeholder, kind)
}

pub fn step_result_from_json(value: &Value) -> StepResult {
    let kind = str_field(value, "type");
    match kind {
        "done" => StepResult::Done,
        "push" => StepResult::Push(step_from_json(
            value.get("step").expect("push step"),
            StepKind::List,
        )),
        "replace" => StepResult::Replace(step_from_json(
            value.get("step").expect("replace step"),
            StepKind::List,
        )),
        "pop" => StepResult::Pop,
        "stay" => StepResult::Stay,
        other => panic!("unknown StepResult type {other:?}"),
    }
}

pub fn frecency_store_from_fixture(frecency: &Value) -> FrecencyStore {
    let seed = object_field(frecency, "seed");
    let raw = seed.iter().map(|(id, entry)| {
        let number = |key: &str| entry.get(key).and_then(Value::as_f64);
        (
            id.clone(),
            FrecencyRawEntry {
                visit_count: number("visitCount"),
                last_visited_at: number("lastVisitedAt"),
                weight: number("weight"),
                last: number("last"),
            },
        )
    });
    FrecencyStore::migrate(raw)
}

pub fn cache_key_for_step_id(step_id: &str) -> palette::CacheKey {
    match step_id {
        "__root__" => palette::CacheKey::Root,
        "__folder__" => palette::CacheKey::Folder,
        "__global__" => palette::CacheKey::Global,
        other => palette::CacheKey::Step(other.into()),
    }
}

pub fn palette_action_from_json(value: &Value) -> PaletteAction {
    let kind = str_field(value, "type");
    match kind {
        "SET_QUERY" => PaletteAction::SetQuery {
            query: str_field(value, "query").to_owned(),
        },
        "SET_ITEMS" => PaletteAction::SetItems {
            target: cache_key_for_step_id(str_field(value, "stepId")),
            items: array_field(value, "items")
                .iter()
                .map(palette_item)
                .collect(),
            preserve_selection: value
                .get("preserveSelection")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        },
        "SET_SELECTION" => PaletteAction::SetSelection {
            index: value.get("index").and_then(Value::as_i64).expect("index"),
        },
        "SET_LOADING" => PaletteAction::SetLoading {
            loading: value
                .get("loading")
                .and_then(Value::as_bool)
                .expect("loading"),
        },
        "SET_ERROR" => PaletteAction::SetError {
            error: value
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_owned),
        },
        "PUSH_STEP" => PaletteAction::PushStep {
            step: step_from_json(value.get("step").expect("step"), StepKind::List),
        },
        "POP_STEP" => PaletteAction::PopStep,
        "REPLACE_STEP" => PaletteAction::ReplaceStep {
            step: step_from_json(value.get("step").expect("step"), StepKind::List),
            preserve_selection: value
                .get("preserveSelection")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        },
        "RESET" => PaletteAction::Reset,
        other => panic!("unknown palette action {other:?}"),
    }
}

pub fn normalize_state(state: &PaletteState) -> Value {
    let mut cache = Map::new();
    for (key, items) in &state.item_cache {
        let key_name = match key {
            palette::CacheKey::Root => "__root__".to_owned(),
            palette::CacheKey::RootFlat => "__root_flat__".to_owned(),
            palette::CacheKey::Folder => "__folder__".to_owned(),
            palette::CacheKey::Global => "__global__".to_owned(),
            palette::CacheKey::Step(step_id) => step_id.as_str().to_owned(),
        };
        let ids: Vec<&str> = items.iter().map(|item| item.id.as_str()).collect();
        cache.insert(key_name, json!(ids));
    }
    json!({
        "query": state.query,
        "stepStack": state
            .step_stack
            .iter()
            .map(|step| json!({
                "id": step.id.as_str(),
                "label": step.label,
                "placeholder": step.placeholder,
            }))
            .collect::<Vec<_>>(),
        "selectionStack": state
            .selection_stack
            .iter()
            .map(|entry| json!({
                "query": entry.query,
                "selectedIndex": entry.selected_index,
            }))
            .collect::<Vec<_>>(),
        "itemCache": Value::Object(cache),
        "selectedIndex": state.selected_index,
        "loading": state.loading,
        "error": state.error,
    })
}

pub fn state_for_root() -> PaletteState {
    palette::initial_state()
}
