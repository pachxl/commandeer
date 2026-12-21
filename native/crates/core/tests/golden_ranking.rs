mod common;

use commandeer_core::palette::{
    self, AtModeState, FallbackKind, ItemPayload, PaletteItem, Step, StepKind,
};
use commandeer_core::ranking::{
    self, CommandOverride, FrecencyEntry, FrecencyStore, SearchField, SearchRecord, WeightedField,
};
use serde_json::{Value, json};

use common::{
    REFERENCE_BRANCH, REFERENCE_COMMIT, array_field, assert_approx, frecency_store_from_fixture,
    load_fixture, object_field, opts, ranking_overrides, search_record, str_field,
};

// Keep this helper local to avoid deriving any behavior from fixture files.
fn assert_highlight(query: &str, text: &str, expected: &Value, context: &str) {
    assert_eq!(
        expected.get("query").and_then(Value::as_str),
        Some(query),
        "{context}: expected highlight query"
    );
    assert_eq!(
        expected.get("text").and_then(Value::as_str),
        Some(text),
        "{context}: expected highlight text"
    );

    let positions = ranking::get_highlight_positions(query, text);
    assert_eq!(
        json!(positions),
        expected["positions"],
        "{context}: highlight positions"
    );
    let segments = ranking::highlight_segments(text, &positions);
    let actual_segments: Vec<Value> = segments
        .iter()
        .map(|segment| json!({ "text": segment.text, "matched": segment.matched }))
        .collect();
    assert_eq!(
        Value::Array(actual_segments),
        expected["segments"],
        "{context}: highlight segments"
    );
}

fn assert_fuzzy_match(query: &str, text: &str, expected: &Value, context: &str) {
    let actual = ranking::fuzzy_match(query, text);
    if expected.is_null() {
        assert!(
            actual.is_none(),
            "{context}: expected no match, got {actual:?}"
        );
        return;
    }
    let actual = actual.unwrap_or_else(|| panic!("{context}: expected a match"));
    let expected_score = expected["score"].as_f64().expect("expected score");
    assert_approx(
        actual.score,
        expected_score,
        &format!("{context}: fuzzy_match score"),
    );
    assert_eq!(
        json!(actual.positions),
        expected["positions"],
        "{context}: fuzzy_match positions"
    );
}

fn fuzzy_case_records_and_fields(case: &Value) -> (Vec<SearchRecord>, Vec<WeightedField>) {
    let field_names: Vec<&str> = array_field(case, "fieldNames")
        .iter()
        .map(|value| value.as_str().expect("field name"))
        .collect();
    let weights: Vec<f64> = array_field(case, "fieldWeights")
        .iter()
        .map(|value| value.as_f64().expect("field weight"))
        .collect();
    assert_eq!(field_names.len(), weights.len());

    let items = array_field(case, "items");
    let standard_fields = field_names
        .iter()
        .all(|name| matches!(*name, "label" | "sublabel" | "searchText"));

    if standard_fields {
        let records = items.iter().map(search_record).collect();
        let fields = field_names
            .iter()
            .zip(weights)
            .map(|(name, weight)| WeightedField {
                field: match *name {
                    "label" => SearchField::Label,
                    "sublabel" => SearchField::Sublabel,
                    "searchText" => SearchField::SearchText,
                    other => panic!("unexpected standard field {other:?}"),
                },
                weight,
            })
            .collect();
        return (records, fields);
    }

    // SearchRecord exposes three field slots. Map arbitrary fixture field names
    // (for example `title`/`alias`) onto those slots positionally, pulling the
    // values from each fixture item's matching key.
    let slots = [
        SearchField::Label,
        SearchField::Sublabel,
        SearchField::SearchText,
    ];
    assert!(
        field_names.len() <= slots.len(),
        "too many custom fields in fixture fuzzy case"
    );
    let records = items
        .iter()
        .map(|item| {
            let read = |index: usize| {
                field_names
                    .get(index)
                    .and_then(|name| item.get(*name))
                    .and_then(Value::as_str)
            };
            SearchRecord {
                id: item["id"].as_str().expect("item id").to_owned(),
                label: read(0).unwrap_or("").to_owned(),
                sublabel: read(1).map(str::to_owned),
                search_text: read(2).map(str::to_owned),
                source: None,
            }
        })
        .collect();
    let fields = slots
        .iter()
        .zip(weights)
        .take(field_names.len())
        .map(|(slot, weight)| WeightedField {
            field: *slot,
            weight,
        })
        .collect();
    (records, fields)
}

fn at_mode_json(mode: &AtModeState) -> Value {
    json!({
        "atRaw": mode.at_raw,
        "atToken": mode.at_token,
        "atRest": mode.at_rest,
        "atComplete": mode.at_complete,
        "atSuggestMode": false,
        "folderMode": mode.folder_mode,
        "folderQuery": mode.folder_query,
        "findMode": mode.find_mode,
        "findQuery": mode.find_query,
        "webMode": mode.web_mode,
        "webQuery": mode.web_query,
        "calcMode": mode.calc_mode,
        "calcQuery": mode.calc_query,
        "timeMode": mode.time_mode,
        "timeQuery": mode.time_query,
    })
}

fn item_data_kind(item: &PaletteItem) -> Option<&'static str> {
    match &item.data {
        ItemPayload::Fallback { kind, .. } => Some(match kind {
            FallbackKind::Web => "web",
            FallbackKind::Files => "files",
            FallbackKind::GitHub => "github",
        }),
        _ => None,
    }
}

fn override_from_json(raw: &Value) -> CommandOverride {
    CommandOverride {
        alias: raw.get("alias").and_then(Value::as_str).map(str::to_owned),
        pinned: raw.get("pinned").and_then(Value::as_bool).unwrap_or(false),
        hotkey: raw.get("hotkey").and_then(Value::as_str).map(str::to_owned),
        show_at_root: raw.get("showAtRoot").and_then(Value::as_bool),
    }
}

#[test]
fn fixture_metadata_and_at_prefixes_match_reference_and_core() {
    let ranking_fixture = load_fixture("ranking.golden.json");
    let navigation_fixture = load_fixture("navigation.golden.json");

    for fixture in [&ranking_fixture, &navigation_fixture] {
        let meta = object_field(fixture, "meta");
        assert_eq!(meta["referenceCommit"], REFERENCE_COMMIT);
        assert_eq!(meta["referenceBranch"], REFERENCE_BRANCH);
        assert_eq!(meta["syntheticDataOnly"], true);
        assert_eq!(meta["fixtureClockUtc"], "2026-12-19T12:00:00.000Z");
    }

    // Visible `@` prefix suggestions were deliberately retired; the fixture
    // keeps the historical reference list, while core only accepts exact
    // legacy tokens as silent compatibility shortcuts.
    let fixture_prefixes = array_field(&ranking_fixture["meta"], "atPrefixes");
    assert_eq!(fixture_prefixes.len(), 5);
}

#[test]
fn fuzzy_cases_match_scores_filter_order_and_label_matches() {
    let fixture = load_fixture("ranking.golden.json");
    for case in array_field(&fixture, "fuzzyCases") {
        let id = case["id"].as_str().expect("fuzzy case id");
        let query = case["query"].as_str().expect("fuzzy query");
        let (records, fields) = fuzzy_case_records_and_fields(case);

        let batch = ranking::fuzzy_score_fields_batch(&records, query, &fields);
        let actual_scores: Vec<Value> = batch
            .iter()
            .enumerate()
            .filter_map(|(index, score)| {
                score.map(|score| json!({ "id": records[index].id, "score": score }))
            })
            .collect();
        let expected_scores = array_field(&case["expected"], "scores");
        assert_eq!(
            actual_scores.len(),
            expected_scores.len(),
            "{id}: matched score count"
        );
        for (actual, expected) in actual_scores.iter().zip(expected_scores) {
            assert_eq!(actual["id"], expected["id"], "{id}: score input order");
            assert_approx(
                actual["score"].as_f64().unwrap(),
                expected["score"].as_f64().unwrap(),
                &format!("{id}: weighted score for {}", expected["id"]),
            );
        }

        let filtered: Vec<&str> = ranking::fuzzy_filter_fields(&records, query, &fields)
            .into_iter()
            .map(|matched| records[matched.index].id.as_str())
            .collect();
        assert_eq!(
            json!(filtered),
            case["expected"]["filteredOrder"],
            "{id}: filtered order"
        );

        for label_match in array_field(&case["expected"], "labelMatches") {
            let label_id = label_match["id"].as_str().expect("label match id");
            let label = label_match["label"].as_str().expect("label");
            assert_fuzzy_match(
                query,
                label,
                &label_match["match"],
                &format!("{id}/{label_id}"),
            );
        }
    }
}

#[test]
fn fuzzy_match_and_highlight_cases_match_reference() {
    let fixture = load_fixture("ranking.golden.json");

    for case in array_field(&fixture, "fuzzyMatchCases") {
        let id = case["id"].as_str().expect("match case id");
        assert_fuzzy_match(
            case["query"].as_str().expect("query"),
            case["text"].as_str().expect("text"),
            &case["expected"],
            id,
        );
    }

    for case in array_field(&fixture, "highlightCases") {
        let id = case["id"].as_str().expect("highlight case id");
        assert_highlight(
            case["query"].as_str().expect("query"),
            case["text"].as_str().expect("text"),
            &case["expected"],
            id,
        );
    }
}

#[test]
fn apply_override_and_alias_prefix_rank_cases_match_reference() {
    let fixture = load_fixture("ranking.golden.json");

    for case in array_field(&fixture, "applyOverrideCases") {
        let id = case["id"].as_str().expect("apply override id");
        let record = search_record(&case["item"]);
        let override_value = opts(case, "override").map(override_from_json);
        let actual = ranking::apply_override(&record, override_value.as_ref());
        let expected_search_text = case["expected"]["searchText"].as_str().map(str::to_owned);
        assert_eq!(actual.search_text, expected_search_text, "{id}: searchText");
        assert_eq!(actual.id, record.id, "{id}: id preserved");
        assert_eq!(actual.label, record.label, "{id}: label preserved");
        assert_eq!(actual.sublabel, record.sublabel, "{id}: sublabel preserved");
        assert_eq!(actual.source, record.source, "{id}: source preserved");
        let same_reference_expected = case["expected"]["sameReference"]
            .as_bool()
            .expect("sameReference");
        if same_reference_expected {
            // Rust returns an owned SearchRecord, so JS reference identity maps
            // to value equality/no observable change.
            assert_eq!(actual, record, "{id}: expected unchanged value");
        } else {
            assert_ne!(actual, record, "{id}: expected changed value");
        }
    }

    for case in array_field(&fixture, "aliasPrefixCases") {
        let id = case["id"].as_str().expect("alias case id");
        let override_value = opts(case, "override").map(override_from_json);
        let actual = ranking::alias_prefix_rank(
            case["query"].as_str().expect("query"),
            override_value.as_ref(),
        );
        let expected = &case["expected"];
        if expected.is_null() {
            assert!(actual.is_none(), "{id}: expected no alias rank");
        } else {
            let actual = actual.unwrap_or_else(|| panic!("{id}: expected alias rank"));
            assert_eq!(
                actual.tier as u64,
                expected["tier"].as_u64().expect("tier"),
                "{id}: tier"
            );
            assert_eq!(
                actual.len as u64,
                expected["len"].as_u64().expect("len"),
                "{id}: len"
            );
        }
    }
}

/// Deliberate GPUI ranking improvements over the historical Tauri fixtures.
/// The fixture JSON stays untouched as the reference record; each entry gives
/// the case id, the order the native build intentionally produces and why.
const INTENTIONAL_ORDER_DEVIATIONS: &[(&str, &[&str], &str)] = &[
    (
        "alias-prefix-hoisting-and-shorter-alias-ties",
        &[
            "alias-exact",
            "label-exact-ca",
            "alias-tie-a",
            "alias-tie-b",
            "alias-short-prefix",
            "alias-long-prefix",
            "script-match",
            "normal",
            "alias-includes",
        ],
        "An exact visible label beats alias prefixes; only an exact alias \
         binds above it. Alias prefixes still lead other prefix matches.",
    ),
    (
        "root-query-deduped-provider-only-alias-match",
        &["calculator-2", "calc-provider"],
        "Both are prefix matches for `calc`; `Calc Thing` matches a whole \
         word and wins the tie over the partial `Calculator` prefix.",
    ),
];

/// Fixture rows reordered to match an intentional deviation, so every
/// per-row expectation (labels, highlights, alias ranks) is still checked.
fn rows_in_order<'a>(id: &str, rows: &'a [Value]) -> Vec<&'a Value> {
    let Some((_, order, _)) = INTENTIONAL_ORDER_DEVIATIONS
        .iter()
        .find(|(case, _, _)| *case == id)
    else {
        return rows.iter().collect();
    };
    order
        .iter()
        .map(|row_id| {
            rows.iter()
                .find(|row| row["id"].as_str() == Some(*row_id))
                .unwrap_or_else(|| panic!("{id}: deviation names unknown row {row_id}"))
        })
        .collect()
}

fn expected_order(id: &str, fixture_order: &Value) -> Value {
    INTENTIONAL_ORDER_DEVIATIONS
        .iter()
        .find(|(case, _, _)| *case == id)
        .map_or_else(|| fixture_order.clone(), |(_, order, _)| json!(order))
}

#[test]
fn ranking_cases_match_reference_order_alias_rank_and_highlights() {
    let fixture = load_fixture("ranking.golden.json");
    let frecency = object_field(&fixture, "frecency");
    let now_ms = frecency["nowMs"].as_f64().expect("nowMs");
    let store = frecency_store_from_fixture(&fixture["frecency"]);

    for case in array_field(&fixture, "rankingCases") {
        let id = case["id"].as_str().expect("ranking case id");
        let query = case["query"].as_str().expect("ranking query");
        let items: Vec<SearchRecord> = array_field(case, "items")
            .iter()
            .map(search_record)
            .collect();
        let overrides = ranking_overrides(&case["overrides"]);

        let ranked = ranking::build_query_results(&items, query, &overrides, &store, now_ms);
        let actual_order: Vec<&str> = ranked
            .iter()
            .map(|matched| items[matched.index].id.as_str())
            .collect();
        assert_eq!(
            json!(actual_order),
            expected_order(id, &case["expected"]["order"]),
            "{id}: ranked order"
        );

        let expected_rows = rows_in_order(id, array_field(&case["expected"], "rows"));
        assert_eq!(ranked.len(), expected_rows.len(), "{id}: row count");
        for (matched, expected_row) in ranked.iter().zip(expected_rows) {
            let item = &items[matched.index];
            assert_eq!(item.id, str_field(expected_row, "id"), "{id}: row order id");
            assert_eq!(
                item.label,
                str_field(expected_row, "label"),
                "{id}: row label"
            );

            let actual_alias = ranking::alias_prefix_rank(query, overrides.get(&item.id));
            let actual_alias_value = match actual_alias {
                Some(rank) => json!({ "tier": rank.tier, "len": rank.len }),
                None => Value::Null,
            };
            assert_eq!(
                actual_alias_value, expected_row["aliasRank"],
                "{id}/{}: aliasRank",
                item.id
            );

            let highlight = &expected_row["highlight"];
            let highlight_query = highlight["query"].as_str().expect("highlight query");
            assert_highlight(
                highlight_query,
                &item.label,
                highlight,
                &format!("{id}/{}", item.id),
            );
        }
    }
}

#[test]
fn parse_at_query_mode_cases_match_reference() {
    let fixture = load_fixture("ranking.golden.json");
    for case in array_field(&fixture, "modeCases") {
        let id = case["id"].as_str().expect("mode case id");
        let query = case["query"].as_str().expect("mode query");
        let has_step = case["hasStep"].as_bool().expect("hasStep");
        let actual = palette::parse_at_query(query, has_step);
        let legacy_token = query
            .find(' ')
            .map(|space| query[..space].to_ascii_lowercase())
            .is_some_and(|token| {
                ["@find", "@search", "@web", "@calc", "@time"].contains(&token.as_str())
            });
        if !has_step && query.starts_with('@') && !legacy_token {
            // Deliberate change: partial or unknown `@` text is ordinary
            // literal search, never a prefix-suggestion mode.
            assert!(actual.at_raw.is_none(), "{id}: {query:?}");
            assert!(!actual.at_complete, "{id}: {query:?}");
            assert!(
                !actual.find_mode
                    && !actual.folder_mode
                    && !actual.web_mode
                    && !actual.calc_mode
                    && !actual.time_mode,
                "{id}: {query:?}"
            );
            continue;
        }
        assert_eq!(
            at_mode_json(&actual),
            case["expected"],
            "{id}: parse_at_query({query:?}, {has_step})"
        );
    }
}

fn matched_case_rows(
    case: &Value,
    store: &FrecencyStore,
    now_ms: f64,
) -> (Vec<PaletteItem>, String) {
    let query = case["query"].as_str().expect("matched query");
    let fixture_step = opts(case, "step");
    let at = palette::parse_at_query(query, fixture_step.is_some());

    let flags = &case["flags"];
    let mut current_step: Option<Step> =
        fixture_step.map(|step| common::step_from_json(step, StepKind::List));
    if current_step.is_none() {
        if flags["isInputStep"].as_bool().unwrap_or(false) {
            current_step = Some(Step::new("__fixture_input__", "Input", "", StepKind::Input));
        } else if flags["isSliderStep"].as_bool().unwrap_or(false) {
            current_step = Some(Step::new(
                "__fixture_slider__",
                "Slider",
                "",
                StepKind::Slider(Default::default()),
            ));
        } else if flags["isFormStep"].as_bool().unwrap_or(false) {
            current_step = Some(Step::new(
                "__fixture_form__",
                "Form",
                "",
                StepKind::Form {
                    fields: Vec::new(),
                    submit_label: None,
                    can_submit: false,
                },
            ));
        }
    }

    let raw_items: Vec<PaletteItem> = array_field(case, "rawItems")
        .iter()
        .map(common::palette_item)
        .collect();
    let provider_commands: Vec<palette::Command> = array_field(case, "providerCommands")
        .iter()
        .map(common::palette_command)
        .collect();
    let overrides = ranking_overrides(&case["overrides"]);

    let rows = match palette::resolve_matched_items(
        &at,
        current_step.as_ref(),
        &raw_items,
        query,
        &provider_commands,
    ) {
        palette::MatchedItems::Empty => Vec::new(),
        palette::MatchedItems::Items(items) => items,
        palette::MatchedItems::FilterStep {
            query: filter_query,
        } => {
            let records: Vec<SearchRecord> = raw_items
                .iter()
                .map(common::ranking_record_from_item)
                .collect();
            ranking::rank_step_items(&records, &filter_query)
                .into_iter()
                .map(|matched| raw_items[matched.index].clone())
                .collect()
        }
        palette::MatchedItems::RankRoot {
            query: rank_query,
            candidates,
        } => {
            let records: Vec<SearchRecord> = candidates
                .iter()
                .map(common::ranking_record_from_item)
                .collect();
            let ranked =
                ranking::build_query_results(&records, &rank_query, &overrides, store, now_ms);
            let ranked_items: Vec<PaletteItem> = ranked
                .into_iter()
                .map(|matched| candidates[matched.index].clone())
                .collect();
            palette::root_results_or_fallback(&rank_query, ranked_items)
        }
    };

    let highlight_query = if at.at_raw.is_none() {
        query.trim().to_owned()
    } else if !at.folder_query.is_empty() {
        at.folder_query.clone()
    } else {
        at.find_query.clone()
    };
    (rows, highlight_query)
}

#[test]
fn matched_item_cases_match_reference_rows_highlights_and_data_kinds() {
    let fixture = load_fixture("ranking.golden.json");
    let now_ms = fixture["frecency"]["nowMs"].as_f64().expect("nowMs");
    let store = frecency_store_from_fixture(&fixture["frecency"]);

    for case in array_field(&fixture, "matchedItemCases") {
        let id = case["id"].as_str().expect("matched case id");
        if id.starts_with("at-suggest-") {
            // Prefix suggestion rows were deliberately retired.
            continue;
        }
        let (rows, highlight_query) = matched_case_rows(case, &store, now_ms);

        let actual_order: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(
            json!(actual_order),
            expected_order(id, &case["expected"]["order"]),
            "{id}: matched order"
        );

        let expected_rows = rows_in_order(id, array_field(&case["expected"], "rows"));
        assert_eq!(rows.len(), expected_rows.len(), "{id}: row count");
        for (row, expected) in rows.iter().zip(expected_rows) {
            assert_eq!(row.id.as_str(), str_field(expected, "id"), "{id}: row id");
            assert_eq!(row.label, str_field(expected, "label"), "{id}: row label");
            assert_eq!(
                json!(row.sublabel),
                expected["sublabel"],
                "{id}: row sublabel"
            );
            assert_eq!(row.icon, str_field(expected, "icon"), "{id}: row icon");
            assert_eq!(
                json!(row.action_label),
                expected["actionLabel"],
                "{id}: row actionLabel"
            );
            assert_eq!(
                json!(item_data_kind(row)),
                expected["dataKind"],
                "{id}: row dataKind"
            );

            let highlight = &expected["highlight"];
            assert_eq!(
                str_field(highlight, "query"),
                highlight_query,
                "{id}: derived highlight query"
            );
            assert_highlight(
                highlight_query.as_str(),
                &row.label,
                highlight,
                &format!("{id}/{}", row.id),
            );
        }
    }
}

#[test]
fn frecency_bonuses_and_record_use_sequence_match_reference() {
    let fixture = load_fixture("ranking.golden.json");
    let frecency = &fixture["frecency"];
    let now_ms = frecency["nowMs"].as_f64().expect("nowMs");
    assert_eq!(frecency["nowUtc"], "2026-12-19T12:00:00.000Z");

    let store = frecency_store_from_fixture(frecency);
    for bonus in array_field(frecency, "bonuses") {
        let id = bonus["id"].as_str().expect("bonus id");
        let expected = bonus["bonus"].as_f64().expect("bonus");
        let actual = store.bonus(id, now_ms);
        assert_approx(actual, expected, &format!("frecency bonus for {id}"));
    }

    let sequence = &frecency["recordUseSequence"];
    let mut store = frecency_store_from_fixture(frecency);
    store.record_use("recorded-once", now_ms);
    store.record_use("recorded-once", now_ms);
    let expected_entry = &sequence["expectedStoredEntry"];
    let entry = store
        .get("recorded-once")
        .unwrap_or_else(|| panic!("recorded-once missing after record_use"));
    assert_eq!(
        entry,
        &FrecencyEntry {
            visit_count: expected_entry["visitCount"].as_f64().unwrap(),
            last_visited_at: expected_entry["lastVisitedAt"].as_f64().unwrap(),
        }
    );
    let mut keys: Vec<&str> = store.entries().iter().map(|(id, _)| id.as_str()).collect();
    keys.sort_unstable();
    assert_eq!(
        json!(keys),
        sequence["expectedStoredKeysSorted"],
        "migrated store keys after recordUse (debounce/persistence is host-owned)"
    );
    // The fixture's invalid entry and empty entry must remain discarded.
    assert!(store.get("invalid-entry").is_none());
    assert!(store.get("freq-none").is_none());
}
