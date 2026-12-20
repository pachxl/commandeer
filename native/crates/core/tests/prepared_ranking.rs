use commandeer_core::ranking::{
    self, CommandOverride, FrecencyEntry, FrecencyStore, Overrides, PreparedHighlightQuery,
    PreparedHighlightText, PreparedRootRecord, PreparedStepRecord, RankingScratch, SearchRecord,
    SearchSource, get_highlight_positions_prepared,
};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn range(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

const TOKENS: &[&str] = &[
    "alpha",
    "Beta",
    "Gamma",
    "delta",
    "42",
    "07",
    "CamelCase",
    "camelCase",
    "x86",
    "_",
    "-",
    "/",
    "\\",
    ".",
    " ",
    "é",
    "Café",
    "e\u{301}",
    "Über",
    "ΟΣ",
    "σ",
    "İ",
    "ß",
    "文件",
    "管理",
    "😀",
    "測試",
    "\u{FEFF}",
    "\u{3000}",
    "Script Command",
    "Open Settings",
    "visual-studio",
];

const QUERY_TOKENS: &[&str] = &[
    "a", "s", "c", "e", "1", " ", "sc", "scr", "script", "command", "cmd", "42", "499", "cafe",
    "café", "é", "e\u{301}", "ß", "İ", "σ", "ΟΣ", "文件", "😀", "cc", "vs", "open", "se", "-",
    "e s", "s c", "xyz", "\u{FEFF}", "\u{3000}",
];

fn random_text(rng: &mut Rng, allow_empty: bool) -> String {
    if allow_empty && rng.chance(12) {
        return String::new();
    }
    let parts = 1 + rng.range(4);
    let mut out = String::new();
    for _ in 0..parts {
        out.push_str(TOKENS[rng.range(TOKENS.len())]);
    }
    out
}

fn random_query(rng: &mut Rng) -> String {
    match rng.range(10) {
        0 => String::new(),
        1 => QUERY_TOKENS[rng.range(QUERY_TOKENS.len())].to_string(),
        2 => format!(
            "{}{}",
            QUERY_TOKENS[rng.range(QUERY_TOKENS.len())],
            QUERY_TOKENS[rng.range(QUERY_TOKENS.len())]
        ),
        _ => {
            let parts = 1 + rng.range(3);
            let mut out = String::new();
            for _ in 0..parts {
                out.push_str(QUERY_TOKENS[rng.range(QUERY_TOKENS.len())]);
            }
            out
        }
    }
}

fn record(index: usize, rng: &mut Rng) -> SearchRecord {
    let label = if rng.chance(8) {
        String::new()
    } else {
        random_text(rng, false)
    };
    let sublabel = if rng.chance(30) {
        None
    } else {
        Some(random_text(rng, true))
    };
    let search_text = if rng.chance(40) {
        None
    } else {
        Some(random_text(rng, true))
    };
    let source = match rng.range(6) {
        0 => Some(SearchSource::Script),
        1 => Some(SearchSource::Builtin),
        2 => Some(SearchSource::App),
        3 => Some(SearchSource::File),
        4 => Some(SearchSource::Clipboard),
        _ => None,
    };
    SearchRecord {
        id: format!("record:{index}"),
        label,
        sublabel,
        search_text,
        source,
    }
}

fn assert_exact_matches(
    actual: &[ranking::RankedMatch],
    expected: &[ranking::RankedMatch],
    context: &str,
) {
    assert_eq!(
        actual.len(),
        expected.len(),
        "{context}: match count (actual={actual:?}, expected={expected:?})"
    );
    for (position, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        assert_eq!(
            actual.index, expected.index,
            "{context}: index at rank {position}"
        );
        assert_eq!(
            actual.score.to_bits(),
            expected.score.to_bits(),
            "{context}: score at rank {position} (actual={}, expected={})",
            actual.score,
            expected.score
        );
    }
}

fn build_overrides(records: &[SearchRecord], rng: &mut Rng) -> Overrides {
    let mut overrides = Overrides::new();
    for record in records {
        if rng.chance(20) {
            let alias = if rng.chance(15) {
                Some(String::new())
            } else if rng.chance(50) {
                Some(random_text(rng, false))
            } else {
                None
            };
            overrides.insert(
                record.id.clone(),
                CommandOverride {
                    alias,
                    pinned: rng.chance(20),
                    hotkey: None,
                    show_at_root: None,
                },
            );
        }
    }
    overrides
}

fn build_frecency(records: &[SearchRecord], rng: &mut Rng) -> FrecencyStore {
    let mut entries = Vec::new();
    for record in records {
        if rng.chance(15) {
            entries.push((
                record.id.clone(),
                FrecencyEntry {
                    visit_count: 1.0 + rng.range(50) as f64 * 0.5,
                    last_visited_at: 1_700_000_000_000.0 - rng.range(200) as f64 * 86_400_000.0,
                },
            ));
        }
    }
    FrecencyStore::from_entries(entries)
}

fn prepared_root_records(
    records: &[SearchRecord],
    overrides: &Overrides,
) -> Vec<PreparedRootRecord> {
    records
        .iter()
        .map(|record| {
            let ov = overrides.get(&record.id);
            PreparedRootRecord::new(
                record,
                ov.and_then(|ov| ov.alias.as_deref()),
                ov.is_some_and(|ov| ov.pinned),
            )
        })
        .collect()
}

#[test]
fn prepared_root_and_step_ranking_match_reference_oracle_exactly() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut records: Vec<SearchRecord> = (0..2_000).map(|index| record(index, &mut rng)).collect();
    // Explicit empty-field and slab-limit edge records.
    records.extend([
        SearchRecord {
            id: "edge:empty".into(),
            label: String::new(),
            sublabel: Some(String::new()),
            search_text: Some(String::new()),
            source: None,
        },
        SearchRecord {
            id: "edge:none".into(),
            label: "Empty Fields".into(),
            sublabel: None,
            search_text: None,
            source: Some(SearchSource::Script),
        },
        SearchRecord {
            id: "edge:long-ascii".into(),
            label: "a".repeat(400),
            sublabel: Some("b".repeat(410)),
            search_text: Some(format!("{}a", "a".repeat(399))),
            source: Some(SearchSource::Script),
        },
        SearchRecord {
            id: "edge:long-accent".into(),
            label: "é".repeat(360),
            sublabel: Some("e\u{301}".repeat(360)),
            search_text: Some("😀".repeat(180)),
            source: Some(SearchSource::Builtin),
        },
    ]);
    let overrides = build_overrides(&records, &mut rng);
    let frecency = build_frecency(&records, &mut rng);
    let prepared_root = prepared_root_records(&records, &overrides);
    let prepared_step: Vec<PreparedStepRecord> =
        records.iter().map(PreparedStepRecord::new).collect();
    let now_ms = 1_700_000_000_000.0;

    let mut queries: Vec<String> = vec![
        String::new(),
        " ".into(),
        "  ".into(),
        "\u{FEFF}".into(),
        "a".into(),
        "c".into(),
        "é".into(),
        "😀".into(),
        "文件".into(),
        "sc".into(),
        "cafe".into(),
        "café".into(),
        "e\u{301}".into(),
        "ΟΣ".into(),
        "İ".into(),
        "a".repeat(300),
        "é".repeat(280),
        "😀".repeat(150),
    ];
    for _ in 0..48 {
        queries.push(random_query(&mut rng));
    }

    let mut root_scratch = RankingScratch::default();
    let mut step_scratch = RankingScratch::default();
    for query in &queries {
        let expected_root =
            ranking::build_query_results(&records, query, &overrides, &frecency, now_ms);
        let actual_root = ranking::build_query_results_prepared(
            &prepared_root,
            &[],
            query,
            &frecency,
            now_ms,
            &mut root_scratch,
        );
        assert_exact_matches(&actual_root, &expected_root, &format!("root {query:?}"));

        let expected_step = ranking::rank_step_items(&records, query);
        let actual_step =
            ranking::rank_step_items_prepared(&prepared_step, query, &mut step_scratch);
        assert_exact_matches(&actual_step, &expected_step, &format!("step {query:?}"));
    }
}

#[test]
fn prepared_subset_ranking_matches_full_ranking_on_narrowing_and_traces() {
    let mut rng = Rng(0xD1B5_4A32_D192_ED03);
    let mut records: Vec<SearchRecord> = (0..400).map(|index| record(index, &mut rng)).collect();
    for index in 0..30 {
        records.push(SearchRecord {
            id: format!("trace:{index}"),
            label: format!("Script Command {index}"),
            sublabel: Some(format!("Synthetic script number {index}")),
            search_text: Some(format!("Script Command {index} synthetic benchmark")),
            source: Some(if index % 2 == 0 {
                SearchSource::Script
            } else {
                SearchSource::Builtin
            }),
        });
    }
    let overrides = build_overrides(&records, &mut rng);
    let frecency = build_frecency(&records, &mut rng);
    let prepared_root = prepared_root_records(&records, &overrides);
    let prepared_step: Vec<PreparedStepRecord> =
        records.iter().map(PreparedStepRecord::new).collect();
    let now_ms = 1_700_000_000_000.0;
    let mut root_scratch = RankingScratch::default();
    let mut step_scratch = RankingScratch::default();

    // Typed narrowing, erased characters and pasted jumps.
    let traces: &[&[&str]] = &[
        &[
            "sc",
            "scr",
            "scri",
            "script",
            "script ",
            "script 4",
            "script 42",
        ],
        &["script 42", "script 4", "script", "scri", "s"],
        &["s", "script 42", "script command", "cafe", "script 499"],
        &["Sy", "Syn", "Synthetic", "Synthetic ", "Synthetic 1"],
    ];
    for trace in traces {
        let mut previous_query = String::new();
        let mut candidates: Vec<usize> = Vec::new();
        for &query in *trace {
            let full_root = ranking::build_query_results_prepared(
                &prepared_root,
                &[],
                query,
                &frecency,
                now_ms,
                &mut root_scratch,
            );
            let full_step =
                ranking::rank_step_items_prepared(&prepared_step, query, &mut step_scratch);
            let oracle_root =
                ranking::build_query_results(&records, query, &overrides, &frecency, now_ms);
            assert_exact_matches(&full_root, &oracle_root, &format!("trace root {query:?}"));
            let oracle_step = ranking::rank_step_items(&records, query);
            assert_exact_matches(&full_step, &oracle_step, &format!("trace step {query:?}"));

            let narrowed_valid = !previous_query.is_empty()
                && query.len() > previous_query.len()
                && query.starts_with(&previous_query)
                && query[previous_query.len()..].is_ascii()
                && previous_query.is_ascii()
                && query.is_ascii()
                && previous_query.encode_utf16().count() >= 2
                && query.encode_utf16().count() >= 2
                && ranking::js_trim(&previous_query) == previous_query
                && ranking::js_trim(query) == query;
            if narrowed_valid {
                let mut sorted_candidates = candidates.clone();
                sorted_candidates.sort_unstable();
                let subset_root = ranking::build_query_results_prepared_subset(
                    &prepared_root,
                    &[],
                    &sorted_candidates,
                    query,
                    &frecency,
                    now_ms,
                    &mut root_scratch,
                );
                assert_exact_matches(
                    &subset_root,
                    &full_root,
                    &format!("subset root {previous_query:?}->{query:?}"),
                );
                let subset_step = ranking::rank_step_items_prepared_subset(
                    &prepared_step,
                    &sorted_candidates,
                    query,
                    &mut step_scratch,
                );
                assert_exact_matches(
                    &subset_step,
                    &full_step,
                    &format!("subset step {previous_query:?}->{query:?}"),
                );
            }
            candidates = full_root.iter().map(|matched| matched.index).collect();
            previous_query = query.to_string();
        }
    }
}

#[test]
fn prepared_highlight_positions_match_reference_oracle() {
    let mut rng = Rng(0xA076_1D64_78BD_642F);
    let texts = [
        "Visual Studio Code",
        "Caf?",
        "e\u{301}x",
        "?stanbul",
        "?? Test",
        "?? ??",
        "????",
        "",
        &"a".repeat(400),
        &"?".repeat(360),
    ];
    let mut queries = vec![
        String::new(),
        " ".into(),
        "\u{FEFF}".into(),
        "s".into(),
        "?".into(),
        "e\u{301}".into(),
        "?".into(),
        "??".into(),
        "??".into(),
        "??".into(),
        " a ".into(),
        "a".repeat(300),
        "?".repeat(280),
    ];
    for _ in 0..40 {
        queries.push(random_query(&mut rng));
    }
    let mut scratch = RankingScratch::default();
    for text in texts {
        let prepared = PreparedHighlightText::new(text);
        for query in &queries {
            let prepared_query = PreparedHighlightQuery::new(query);
            let actual = get_highlight_positions_prepared(&prepared_query, &prepared, &mut scratch);
            let expected = ranking::get_highlight_positions(query, text);
            assert_eq!(actual, expected, "highlight {query:?} in {text:?}");
        }
    }
    let slab_cases = [
        (
            "ab".repeat(200),
            format!("{}{}", "a".repeat(150), "b".repeat(150)),
        ),
        (
            "?x".repeat(200),
            format!("{}{}", "?".repeat(150), "x".repeat(150)),
        ),
    ];
    for (text, query) in slab_cases {
        let actual = get_highlight_positions_prepared(
            &PreparedHighlightQuery::new(&query),
            &PreparedHighlightText::new(&text),
            &mut scratch,
        );
        let expected = ranking::get_highlight_positions(&query, &text);
        assert_eq!(actual, expected, "slab highlight {query:?}");
    }
    for _ in 0..40 {
        let text = random_text(&mut rng, true);
        let query = random_query(&mut rng);
        let actual = get_highlight_positions_prepared(
            &PreparedHighlightQuery::new(&query),
            &PreparedHighlightText::new(&text),
            &mut scratch,
        );
        let expected = ranking::get_highlight_positions(&query, &text);
        assert_eq!(actual, expected, "random highlight {query:?} in {text:?}");
    }
}
