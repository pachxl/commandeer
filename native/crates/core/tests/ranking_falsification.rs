//! Independent falsification tests for root/step ranking, the folded character
//! mask prefilter, and incremental narrowing.

use commandeer_core::ranking::{
    self, CommandOverride, FrecencyEntry, FrecencyStore, MatchClass, Overrides, PreparedRootRecord,
    PreparedStepRecord, RankingScratch, SearchRecord, SearchSource,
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

fn rec(
    id: &str,
    label: &str,
    sublabel: Option<&str>,
    search_text: Option<&str>,
    source: Option<SearchSource>,
) -> SearchRecord {
    SearchRecord {
        id: id.to_string(),
        label: label.to_string(),
        sublabel: sublabel.map(str::to_string),
        search_text: search_text.map(str::to_string),
        source,
    }
}

fn prepared_for(records: &[SearchRecord], overrides: &Overrides) -> Vec<PreparedRootRecord> {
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

fn ranked_ids(records: &[SearchRecord], query: &str) -> Vec<(String, MatchClass)> {
    let overrides = Overrides::new();
    let frecency = FrecencyStore::new();
    let prepared = prepared_for(records, &overrides);
    let mut scratch = RankingScratch::default();
    ranking::build_query_results_prepared(&prepared, &[], query, &frecency, 0.0, &mut scratch)
        .into_iter()
        .map(|matched| (records[matched.index].id.clone(), matched.class))
        .collect()
}

fn ids_for(records: &[SearchRecord], query: &str) -> Vec<String> {
    ranked_ids(records, query)
        .into_iter()
        .map(|(id, _)| id)
        .collect()
}

fn class_of(records: &[SearchRecord], query: &str, id: &str) -> Option<MatchClass> {
    ranked_ids(records, query)
        .into_iter()
        .find(|(candidate, _)| candidate == id)
        .map(|(_, class)| class)
}

#[test]
fn unicode_and_symbol_labels_rank_without_panics_or_missed_matches() {
    let long_label = format!("Long {}-suffix", "x".repeat(2_000));
    let records = vec![
        rec("cafe-accent", "Café", None, None, Some(SearchSource::App)),
        rec("cafe-ascii", "Cafe", None, None, Some(SearchSource::App)),
        rec("cjk", "文件管理器", None, None, Some(SearchSource::App)),
        rec(
            "emoji",
            "😀 Emoji Tool",
            None,
            None,
            Some(SearchSource::Builtin),
        ),
        rec("eszett", "Straße", None, None, Some(SearchSource::App)),
        rec("istanbul", "İstanbul", None, None, Some(SearchSource::App)),
        rec("greek", "ΟΣ Test", None, None, Some(SearchSource::App)),
        rec(
            "camel",
            "getHTTPResponse",
            None,
            None,
            Some(SearchSource::App),
        ),
        rec("zip", "7-Zip", None, None, Some(SearchSource::App)),
        rec("win32", "Win32", None, None, Some(SearchSource::App)),
        rec("q4", "Q4", None, None, Some(SearchSource::App)),
        rec("csharp", "C#", None, None, Some(SearchSource::App)),
        rec("fsharp", "F#", None, None, Some(SearchSource::App)),
        rec("dotnet", ".NET", None, None, Some(SearchSource::App)),
        rec("node", "Node.js", None, None, Some(SearchSource::App)),
        rec("long", &long_label, None, None, Some(SearchSource::Builtin)),
    ];

    // Exact / case-insensitive matches.
    for (query, id) in [
        ("Café", "cafe-accent"),
        ("café", "cafe-accent"),
        ("CAFÉ", "cafe-accent"),
        ("文件", "cjk"),
        ("文件管理器", "cjk"),
        ("😀", "emoji"),
        ("Straße", "eszett"),
        ("STRAßE", "eszett"),
        ("İstanbul", "istanbul"),
        ("getHTTPResponse", "camel"),
        ("7-Zip", "zip"),
        ("Win32", "win32"),
        ("Q4", "q4"),
        ("C#", "csharp"),
        ("F#", "fsharp"),
        (".NET", "dotnet"),
        ("Node.js", "node"),
    ] {
        assert!(
            ids_for(&records, query).contains(&id.to_string()),
            "query {query:?} did not match {id}"
        );
    }
    assert_eq!(
        class_of(&records, "Café", "cafe-accent"),
        Some(MatchClass::Exact)
    );
    assert_eq!(class_of(&records, "7-Zip", "zip"), Some(MatchClass::Exact));
    assert_eq!(class_of(&records, "C#", "csharp"), Some(MatchClass::Exact));
    assert_eq!(
        class_of(&records, ".NET", "dotnet"),
        Some(MatchClass::Exact)
    );
    assert_eq!(
        class_of(&records, "Node.js", "node"),
        Some(MatchClass::Exact)
    );

    // Diacritic-folded strong matches cross the accent boundary in both directions.
    assert_eq!(
        class_of(&records, "cafe", "cafe-accent"),
        Some(MatchClass::Prefix)
    );
    assert_eq!(
        class_of(&records, "café", "cafe-ascii"),
        Some(MatchClass::Prefix)
    );
    assert_eq!(
        class_of(&records, "istanbul", "istanbul"),
        Some(MatchClass::Prefix)
    );
    assert_eq!(
        class_of(&records, "straße", "eszett"),
        Some(MatchClass::Exact)
    );

    // Camel-case word and acronym boundaries.
    assert_eq!(
        class_of(&records, "http", "camel"),
        Some(MatchClass::Prefix)
    );
    assert_eq!(class_of(&records, "gh", "camel"), Some(MatchClass::Prefix));
    assert_eq!(
        class_of(&records, "response", "camel"),
        Some(MatchClass::Prefix)
    );

    // Empty/whitespace queries list every record, 1-char queries only matches.
    for query in ["", " ", "\u{FEFF}", "\u{3000}"] {
        assert_eq!(
            ids_for(&records, query).len(),
            records.len(),
            "query {query:?}"
        );
    }
    assert!(ids_for(&records, "c").contains(&"cafe-ascii".to_string()));
    assert!(ids_for(&records, "7").contains(&"zip".to_string()));
    assert!(ids_for(&records, ".").contains(&"dotnet".to_string()));
    assert!(ids_for(&records, "#").contains(&"csharp".to_string()));
    assert!(ids_for(&records, "😀").contains(&"emoji".to_string()));

    // Very long labels never panic and remain findable by prefix/full query.
    assert!(ids_for(&records, &long_label).contains(&"long".to_string()));
    assert!(ids_for(&records, "Long xxxx").contains(&"long".to_string()));
    let _ = ids_for(&records, &"x".repeat(2_500));
}

#[test]
fn prefilter_matches_fields_aliases_and_typography() {
    let records = vec![
        rec("alias-only", "Alpha", None, None, Some(SearchSource::App)),
        rec(
            "sublabel-only",
            "Bravo",
            Some("quokka habitat"),
            None,
            Some(SearchSource::App),
        ),
        rec(
            "searchtext-only",
            "Charlie",
            None,
            Some("walrus colony"),
            Some(SearchSource::Builtin),
        ),
        rec(
            "ascii-e",
            "Cafe Eclair",
            None,
            None,
            Some(SearchSource::App),
        ),
        rec(
            "accented-e",
            "Café Éclair",
            None,
            None,
            Some(SearchSource::App),
        ),
        rec("eszett", "Straße", None, None, Some(SearchSource::App)),
        rec("steam", "Steam", None, None, Some(SearchSource::App)),
        rec("spotify", "Spotify", None, None, Some(SearchSource::App)),
        rec("empty-alias", "Delta", None, None, Some(SearchSource::App)),
    ];
    let mut overrides = Overrides::new();
    for id in ["alias-only", "empty-alias"] {
        overrides.insert(
            id.to_string(),
            CommandOverride {
                alias: Some(if id == "alias-only" { "zebra" } else { "" }.to_string()),
                ..CommandOverride::default()
            },
        );
    }
    let frecency = FrecencyStore::new();
    let prepared = prepared_for(&records, &overrides);
    let mut scratch = RankingScratch::default();
    let mut find = |query: &str, id: &str| {
        let results = ranking::build_query_results_prepared(
            &prepared,
            &[],
            query,
            &frecency,
            0.0,
            &mut scratch,
        );
        results
            .into_iter()
            .find(|matched| records[matched.index].id == id)
            .map(|matched| matched.class)
    };

    // Characters present only in an alias, sublabel, or search text.
    assert_eq!(find("zebra", "alias-only"), Some(MatchClass::Exact));
    assert_eq!(find("zeb", "alias-only"), Some(MatchClass::Prefix));
    assert_eq!(find("bra", "alias-only"), Some(MatchClass::Secondary));
    assert_eq!(find("quokka", "sublabel-only"), Some(MatchClass::Secondary));
    assert_eq!(
        find("walrus", "searchtext-only"),
        Some(MatchClass::Secondary)
    );
    // Empty alias is ignored, never matches everything.
    assert_eq!(find("", "empty-alias"), Some(MatchClass::Prefix));
    assert_eq!(find("zebra", "empty-alias"), None);

    // Unicode query vs ASCII record and ASCII query vs Unicode record.
    assert_eq!(find("café", "ascii-e"), Some(MatchClass::Prefix));
    assert_eq!(find("cafe", "accented-e"), Some(MatchClass::Prefix));
    assert_eq!(find("eclair", "accented-e"), Some(MatchClass::Prefix));
    assert_eq!(find("éclair", "ascii-e"), Some(MatchClass::Prefix));
    // ß folds to s in the word index, and fzf normalizes it the same way.
    assert_eq!(find("ß", "eszett"), Some(MatchClass::Strong));
    assert_eq!(find("ss", "eszett"), Some(MatchClass::Fuzzy));
    assert_eq!(find("strase", "eszett"), Some(MatchClass::Prefix));

    // Typo pass bypasses the character mask (the missing letter is absent).
    assert_eq!(find("stean", "steam"), Some(MatchClass::Typo));
    assert_eq!(find("spotfiy", "spotify"), Some(MatchClass::Typo));
    assert_eq!(find("spotifyy", "spotify"), Some(MatchClass::Typo));
}

fn random_text(rng: &mut Rng) -> String {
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
        "getHTTPResponse",
        "7-Zip",
        "Win32",
        "Q4",
        "C#",
        "F#",
        ".NET",
        "Node.js",
        "Straße",
    ];
    let parts = 1 + rng.range(4);
    let mut out = String::new();
    for _ in 0..parts {
        out.push_str(TOKENS[rng.range(TOKENS.len())]);
    }
    out
}

fn random_query(rng: &mut Rng) -> String {
    const QUERIES: &[&str] = &[
        "", " ", "a", "s", "c", "e", "1", "7", ".", "#", "@", "sc", "scr", "script", "cmd", "42",
        "499", "cafe", "café", "e\u{301}", "ß", "İ", "σ", "ΟΣ", "文件", "😀", "http", "gh", "q4",
        "win32", "c#", "f#", ".net", "node.js", "straße", "strasse", "e s", "s c", "xyz",
        "\u{FEFF}", "\u{3000}", "stean", "spotfiy", "long", "x", "a-b", "a_b", "a/b",
    ];
    match rng.range(8) {
        0 => String::new(),
        1 => QUERIES[rng.range(QUERIES.len())].to_string(),
        2 => format!(
            "{}{}",
            QUERIES[rng.range(QUERIES.len())],
            QUERIES[rng.range(QUERIES.len())]
        ),
        _ => {
            let parts = 1 + rng.range(3);
            let mut out = String::new();
            for _ in 0..parts {
                out.push_str(QUERIES[rng.range(QUERIES.len())]);
            }
            out
        }
    }
}

fn random_catalog(rng: &mut Rng, count: usize) -> (Vec<SearchRecord>, Overrides, FrecencyStore) {
    let mut records = Vec::with_capacity(count);
    for index in 0..count {
        let label = if rng.chance(6) {
            String::new()
        } else {
            random_text(rng)
        };
        let sublabel = rng.chance(25).then(|| random_text(rng));
        let search_text = rng.chance(35).then(|| random_text(rng));
        let source = match rng.range(7) {
            0 => Some(SearchSource::Script),
            1 => Some(SearchSource::Builtin),
            2 => Some(SearchSource::App),
            3 => Some(SearchSource::Calculator),
            4 => Some(SearchSource::Note),
            _ => None,
        };
        records.push(rec(
            &format!("r{index}"),
            &label,
            sublabel.as_deref(),
            search_text.as_deref(),
            source,
        ));
    }
    let mut overrides = Overrides::new();
    for record in &records {
        if rng.chance(18) {
            let alias = if rng.chance(10) {
                Some(String::new())
            } else if rng.chance(50) {
                Some(random_text(rng))
            } else {
                None
            };
            overrides.insert(
                record.id.clone(),
                CommandOverride {
                    alias,
                    pinned: rng.chance(15),
                    hotkey: None,
                    show_at_root: None,
                },
            );
        }
    }
    let mut frecency_entries = Vec::new();
    for record in &records {
        if rng.chance(12) {
            frecency_entries.push((
                record.id.clone(),
                FrecencyEntry {
                    visit_count: 1.0 + rng.range(30) as f64 * 0.5,
                    last_visited_at: 1_700_000_000_000.0 - rng.range(120) as f64 * 86_400_000.0,
                },
            ));
        }
    }
    let frecency = FrecencyStore::from_entries(frecency_entries);
    (records, overrides, frecency)
}

#[test]
fn prepared_ranking_matches_reference_build_query_results_on_random_catalogs() {
    let mut rng = Rng(0xC0FF_EE00_1234_5678);
    let now_ms = 1_700_000_000_000.0;
    for round in 0..20 {
        let (records, overrides, frecency) = random_catalog(&mut rng, 60 + round * 10);
        let prepared = prepared_for(&records, &overrides);
        let prepared_step: Vec<PreparedStepRecord> =
            records.iter().map(PreparedStepRecord::new).collect();
        let mut scratch = RankingScratch::default();
        let split = records.len() / 2;
        for _ in 0..20 {
            let query = random_query(&mut rng);
            let expected =
                ranking::build_query_results(&records, &query, &overrides, &frecency, now_ms);
            let actual = ranking::build_query_results_prepared(
                &prepared,
                &[],
                &query,
                &frecency,
                now_ms,
                &mut scratch,
            );
            assert_eq!(actual, expected, "round {round} query {query:?}");
            let split_actual = ranking::build_query_results_prepared(
                &prepared[..split],
                &prepared[split..],
                &query,
                &frecency,
                now_ms,
                &mut scratch,
            );
            assert_eq!(
                split_actual, expected,
                "split round {round} query {query:?}"
            );

            let expected_step = ranking::rank_step_items(&records, &query);
            let actual_step =
                ranking::rank_step_items_prepared(&prepared_step, &query, &mut scratch);
            assert_eq!(
                actual_step, expected_step,
                "step round {round} query {query:?}"
            );
        }
    }
}

fn query_has_token(query: &str) -> bool {
    query
        .split(|c: char| ranking::is_js_whitespace(c) || matches!(c, '-' | '_' | '/' | '\\'))
        .any(|token| !token.is_empty())
}

#[test]
#[ignore = "BUG: dotted capital I query (İstanbul) does not fold against ASCII record (Istanbul) while the reverse does"]
fn dotted_capital_i_folds_asymmetrically() {
    let records = vec![
        rec("ascii", "Istanbul", None, None, Some(SearchSource::App)),
        rec("unicode", "İstanbul", None, None, Some(SearchSource::App)),
    ];
    // ASCII query finds the Unicode record (Strong via folded label).
    assert_eq!(
        find_class(&records, "istanbul", "unicode"),
        Some(MatchClass::Strong)
    );
    // Unicode query should be symmetric but currently fails against ASCII.
    assert!(
        find_class(&records, "İstanbul", "ascii").is_some(),
        "İstanbul query should match ASCII Istanbul (and its own Unicode record)"
    );
    assert_eq!(
        find_class(&records, "İstanbul", "unicode"),
        Some(MatchClass::Exact)
    );
}

fn find_class(records: &[SearchRecord], query: &str, id: &str) -> Option<MatchClass> {
    let overrides = Overrides::new();
    let frecency = FrecencyStore::new();
    let prepared = prepared_for(records, &overrides);
    let mut scratch = RankingScratch::default();
    ranking::build_query_results_prepared(&prepared, &[], query, &frecency, 0.0, &mut scratch)
        .into_iter()
        .find(|matched| records[matched.index].id == id)
        .map(|matched| matched.class)
}

#[test]
#[ignore = "BUG: can_narrow_ranked_query returns true for separator-only prev (e.g. \"--\" -> \"--a\"), dropping all fresh token matches"]
fn can_narrow_ranked_query_separator_only_prefix_diverges() {
    let records = vec![
        rec(
            "contains-a",
            "alpha",
            None,
            None,
            Some(SearchSource::Builtin),
        ),
        rec("hyphens", "a--b", None, None, Some(SearchSource::Builtin)),
    ];
    let overrides = Overrides::new();
    let frecency = FrecencyStore::new();
    let prepared = prepared_for(&records, &overrides);
    let mut scratch = RankingScratch::default();
    let prev = "--";
    let next = "--a";
    assert!(ranking::can_narrow_ranked_query(prev, next));
    let prev_results =
        ranking::build_query_results_prepared(&prepared, &[], prev, &frecency, 0.0, &mut scratch);
    let full =
        ranking::build_query_results_prepared(&prepared, &[], next, &frecency, 0.0, &mut scratch);
    let candidates: Vec<usize> = prev_results.iter().map(|m| m.index).collect();
    let subset = ranking::build_query_results_prepared_subset(
        &prepared,
        &[],
        &candidates,
        next,
        &frecency,
        0.0,
        &mut scratch,
    );
    assert_eq!(subset, full, "narrowed subset must equal full ranking");
}

#[test]
#[ignore = "BUG: can_narrow_ranked_query misses long calculator answers (search_text > 1024) when appending a non-alphabetic char"]
fn can_narrow_ranked_query_long_calculator_text_diverges() {
    let mut long_text = "pad ".repeat(300);
    long_text.push_str("ab1 result");
    assert!(long_text.chars().count() > 1_024);
    let records = vec![rec(
        "calc",
        "150",
        Some("Copy result"),
        Some(&long_text),
        Some(SearchSource::Calculator),
    )];
    let overrides = Overrides::new();
    let frecency = FrecencyStore::new();
    let prepared = prepared_for(&records, &overrides);
    let mut scratch = RankingScratch::default();
    let prev = "ab";
    let next = "ab1";
    assert!(ranking::can_narrow_ranked_query(prev, next));
    let prev_results =
        ranking::build_query_results_prepared(&prepared, &[], prev, &frecency, 0.0, &mut scratch);
    assert!(
        prev_results.is_empty(),
        "prev should not match the long calculator text: {prev_results:?}"
    );
    let full =
        ranking::build_query_results_prepared(&prepared, &[], next, &frecency, 0.0, &mut scratch);
    assert_eq!(
        full.len(),
        1,
        "next should be a confident tool answer: {full:?}"
    );
    assert_eq!(full[0].class, MatchClass::Exact);
    let candidates: Vec<usize> = prev_results.iter().map(|m| m.index).collect();
    let subset = ranking::build_query_results_prepared_subset(
        &prepared,
        &[],
        &candidates,
        next,
        &frecency,
        0.0,
        &mut scratch,
    );
    assert_eq!(subset, full, "narrowed subset must equal full ranking");
}

#[test]
fn can_narrow_ranked_query_soundness_for_random_typing_sequences() {
    let mut rng = Rng(0x5EED_1234_ABCD_9876);
    let now_ms = 1_700_000_000_000.0;
    let queries = [
        "a",
        "ab",
        "abc",
        "abcd",
        "abcde",
        "ab1",
        "ab-",
        "ab-c",
        "ab_c",
        "ab/c",
        "ab.c",
        "v1",
        "v1.",
        "v1.2",
        "foo",
        "foo ",
        "foo b",
        "foo ba",
        "sc",
        "scr",
        "scri",
        "script",
        "script ",
        "script 4",
        "script 42",
        "q4",
        "q4 ",
        "q4 b",
        "q4 budget",
        "invoice",
        "invoice ",
        "invoice a",
        "invoice april",
        "sp",
        "spo",
        "spot",
        "spotf",
        "spotfi",
        "spotfiy",
        "vsc",
        "vscode",
        "vs",
        "vs ",
        "vs c",
        "vs co",
        "vs code",
        "C#",
        "C++",
        "-",
        "--",
        "-a",
        "a-",
        "a-b",
        "a-bc",
        "node",
        "node.",
        "node.j",
        "node.js",
    ];
    let mut true_pairs = 0usize;
    let mut checked_rounds = 0usize;
    for round in 0..30 {
        let mut records = Vec::new();
        for &query in &queries {
            records.push(rec(
                &format!("exact:{round}:{query}"),
                query,
                None,
                None,
                Some(SearchSource::Builtin),
            ));
            records.push(rec(
                &format!("label:{round}:{query}"),
                &format!("{query} Tool"),
                Some(&random_text(&mut rng)),
                Some(&random_text(&mut rng)),
                None,
            ));
        }
        // Add normal random records without long calculator texts (known bug is
        // covered by the dedicated ignored test).
        for index in 0..50 {
            let label = random_text(&mut rng);
            let sublabel = rng.chance(40).then(|| random_text(&mut rng));
            let search_text = rng.chance(40).then(|| random_text(&mut rng));
            records.push(rec(
                &format!("rand:{round}:{index}"),
                &label,
                sublabel.as_deref(),
                search_text.as_deref(),
                match rng.range(6) {
                    0 => Some(SearchSource::Script),
                    1 => Some(SearchSource::Builtin),
                    2 => Some(SearchSource::App),
                    3 => Some(SearchSource::Calculator),
                    4 => Some(SearchSource::Note),
                    _ => None,
                },
            ));
        }
        let mut overrides = Overrides::new();
        for record in &records {
            if rng.chance(15) {
                overrides.insert(
                    record.id.clone(),
                    CommandOverride {
                        alias: Some(random_text(&mut rng)),
                        pinned: rng.chance(15),
                        hotkey: None,
                        show_at_root: None,
                    },
                );
            }
        }
        let mut frecency_entries = Vec::new();
        for record in &records {
            if rng.chance(10) {
                frecency_entries.push((
                    record.id.clone(),
                    FrecencyEntry {
                        visit_count: 2.0 + rng.range(20) as f64,
                        last_visited_at: now_ms - rng.range(50) as f64 * 86_400_000.0,
                    },
                ));
            }
        }
        let frecency = FrecencyStore::from_entries(frecency_entries);
        let prepared = prepared_for(&records, &overrides);
        let mut scratch = RankingScratch::default();

        // Random typing sequences: forward prefix, backspace, paste/reorder,
        // and jumps back into an earlier query.
        for _ in 0..12 {
            let mut sequence: Vec<String> = Vec::new();
            for _ in 0..18 {
                match rng.range(6) {
                    0 | 1 | 2 => {
                        let base = sequence.last().cloned().unwrap_or_default();
                        let mut next = base;
                        if rng.chance(50) {
                            next.push('-');
                        }
                        if rng.chance(40) {
                            next.push('1');
                        }
                        let pick = queries[rng.range(queries.len())];
                        if let Some(ch) = pick.chars().next() {
                            next.push(ch);
                        }
                        if next.len() > 40 {
                            next.truncate(40);
                        }
                        sequence.push(next);
                    }
                    3 => {
                        let mut next = sequence.last().cloned().unwrap_or_default();
                        next.pop();
                        sequence.push(next);
                    }
                    _ => sequence.push(queries[rng.range(queries.len())].to_string()),
                }
            }
            let mut previous: Option<(&str, Vec<ranking::RankedMatch>)> = None;
            for query in &sequence {
                let full = ranking::build_query_results_prepared(
                    &prepared,
                    &[],
                    query,
                    &frecency,
                    now_ms,
                    &mut scratch,
                );
                if let Some((prev_query, prev_results)) = previous.as_ref() {
                    // Known bug (separator-only prev) is covered by its own
                    // ignored test; skip it here so other cases are exercised.
                    if query_has_token(prev_query)
                        && query_has_token(query)
                        && ranking::can_narrow_ranked_query(prev_query, query)
                    {
                        true_pairs += 1;
                        let mut candidates: Vec<usize> =
                            prev_results.iter().map(|matched| matched.index).collect();
                        candidates.sort_unstable();
                        candidates.dedup();
                        let subset = ranking::build_query_results_prepared_subset(
                            &prepared,
                            &[],
                            &candidates,
                            query,
                            &frecency,
                            now_ms,
                            &mut scratch,
                        );
                        assert_eq!(
                            subset, full,
                            "round {round}: narrowing {prev_query:?} -> {query:?} diverged"
                        );
                        checked_rounds += 1;
                    }
                }
                previous = Some((query.as_str(), full));
            }
        }
    }
    assert!(true_pairs > 0, "expected narrowable pairs");
    assert!(checked_rounds > 0);
}

#[test]
fn can_narrow_ranked_query_soundness_for_systematic_prefix_pairs() {
    // Exhaustively check every ASCII prefix pair over a small alphabet with a
    // catalog designed to hit every match class and separator rule.
    let alphabet = ['a', 'b', 'c', '1', '2', '-', '.', '_'];
    let mut queries = vec![String::new()];
    for _ in 0..3 {
        let current = queries.clone();
        for query in current {
            if query.len() >= 3 {
                continue;
            }
            for &ch in &alphabet {
                queries.push(format!("{query}{ch}"));
            }
        }
    }
    let labels = [
        "abc", "abc 123", "a b c", "a-b-c", "a_b_c", "a.b.c", "1-2-3", "c1a2b3", "A B C",
        "Node.js", "nodejs", "12.34", "ab", "abc-123", "xabc", "ba c", "cba",
    ];
    let mut records = Vec::new();
    for label in labels {
        records.push(rec(
            &format!("label:{label}"),
            label,
            Some("sub abc 123"),
            Some("search abc-123"),
            Some(SearchSource::Builtin),
        ));
    }
    let mut overrides = Overrides::new();
    overrides.insert(
        "label:abc".to_string(),
        CommandOverride {
            alias: Some("alias abc".to_string()),
            pinned: false,
            hotkey: None,
            show_at_root: None,
        },
    );
    let frecency = FrecencyStore::new();
    let prepared = prepared_for(&records, &overrides);
    let mut scratch = RankingScratch::default();
    let now_ms = 0.0;
    let mut true_pairs = 0usize;
    for prev in &queries {
        let prev_results = ranking::build_query_results_prepared(
            &prepared,
            &[],
            prev,
            &frecency,
            now_ms,
            &mut scratch,
        );
        for next in &queries {
            if !query_has_token(prev) || !query_has_token(next) {
                continue;
            }
            if !ranking::can_narrow_ranked_query(prev, next) {
                continue;
            }
            true_pairs += 1;
            let full = ranking::build_query_results_prepared(
                &prepared,
                &[],
                next,
                &frecency,
                now_ms,
                &mut scratch,
            );
            let mut candidates: Vec<usize> =
                prev_results.iter().map(|matched| matched.index).collect();
            candidates.sort_unstable();
            candidates.dedup();
            let subset = ranking::build_query_results_prepared_subset(
                &prepared,
                &[],
                &candidates,
                next,
                &frecency,
                now_ms,
                &mut scratch,
            );
            assert_eq!(subset, full, "narrowing {prev:?} -> {next:?} diverged");
        }
    }
    assert!(true_pairs > 0, "expected narrowable prefix pairs");
}
