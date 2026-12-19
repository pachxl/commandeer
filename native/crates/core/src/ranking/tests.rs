use super::*;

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

fn approx(actual: f64, expected: f64) {
    let diff = (actual - expected).abs();
    assert!(
        diff <= 1e-12 * expected.abs().max(1.0),
        "expected {expected}, got {actual} (diff {diff})"
    );
}

fn assert_close(actual: Option<f64>, expected: Option<f64>) {
    match (actual, expected) {
        (None, None) => {}
        (Some(a), Some(e)) => approx(a, e),
        _ => panic!("expected {expected:?}, got {actual:?}"),
    }
}

#[test]
fn single_char_fast_path_and_weighted_fields_match_reference() {
    let items = vec![
        rec("1", "Alpha", None, None, None),
        rec("2", "Beta", None, None, None),
        rec("3", "Clock", None, None, None),
    ];
    let fields = [WeightedField {
        field: SearchField::Label,
        weight: 1.0,
    }];
    let filtered = fuzzy_filter_fields(&items, "a", &fields);
    assert_eq!(
        filtered.iter().map(|m| m.index).collect::<Vec<_>>(),
        vec![0, 1]
    );
    assert_eq!(
        fuzzy_filter_fields(&items, "A", &fields)
            .iter()
            .map(|m| m.index)
            .collect::<Vec<_>>(),
        vec![0, 1]
    );

    let title_match = rec("4", "Calculator", None, None, None);
    let alias_match = rec("5", "System information", None, Some("Calculator"), None);
    let weighted_fields = [
        WeightedField {
            field: SearchField::Label,
            weight: 1.0,
        },
        WeightedField {
            field: SearchField::SearchText,
            weight: 2.0,
        },
    ];
    let items = vec![title_match, alias_match];
    let scores = fuzzy_score_fields_batch(&items, "c", &weighted_fields);
    assert_eq!(scores, vec![Some(160.0), Some(320.0)]);
    assert_eq!(
        fuzzy_filter_fields(&items, "c", &weighted_fields)
            .iter()
            .map(|m| m.index)
            .collect::<Vec<_>>(),
        vec![1, 0]
    );
}

#[test]
fn single_char_ranking_prefers_prefixes_boundaries_and_camel_starts() {
    let titles = ["Music", "Discord", "Visual Studio Code", "Chrome"];
    let items: Vec<SearchRecord> = titles
        .iter()
        .enumerate()
        .map(|(i, title)| rec(&i.to_string(), title, None, None, None))
        .collect();
    let fields = [WeightedField {
        field: SearchField::Label,
        weight: 1.0,
    }];
    let expected = vec![3, 2, 1, 0];
    assert_eq!(
        fuzzy_filter_fields(&items, "c", &fields)
            .iter()
            .map(|m| m.index)
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(
        rank_step_items(&items, "C")
            .iter()
            .map(|m| m.index)
            .collect::<Vec<_>>(),
        expected
    );

    for sep in [" ", "-", "_", "/", "\\", ".", ""] {
        let item = rec("x", "Chrome", None, Some(&format!("Arc{sep}Code")), None);
        let weighted = [
            WeightedField {
                field: SearchField::Label,
                weight: 1.0,
            },
            WeightedField {
                field: SearchField::SearchText,
                weight: 2.0,
            },
        ];
        assert_eq!(
            fuzzy_score_fields_batch(&[item], "c", &weighted),
            vec![Some(260.0)],
            "separator {sep:?}"
        );
    }
}

#[test]
fn longer_queries_match_fzf_v2_scores_positions_and_ties() {
    let matched = fuzzy_match("code", "Visual Studio Code").unwrap();
    assert_eq!(matched.score, 104.0);
    assert_eq!(matched.positions, vec![14, 15, 16, 17]);

    let matched = fuzzy_match("vsc", "Visual Studio Code").unwrap();
    assert_eq!(matched.score, 64.0);
    assert_eq!(matched.positions, vec![0, 7, 14]);

    // The query is matched literally as one pattern (no extended term split).
    assert_eq!(
        fuzzy_match("visual studio", "Visual Studio Code")
            .unwrap()
            .score,
        320.0
    );
    assert_eq!(fuzzy_match(" vsc ", "Visual Studio Code"), None);
    assert_eq!(fuzzy_match("xyz", "Visual Studio Code"), None);
    assert_eq!(
        fuzzy_match("", "Visual Studio Code"),
        Some(FuzzyMatch {
            score: 0.0,
            positions: Vec::new()
        })
    );

    let items = vec![
        rec("vsc", "Visual Studio Code", None, None, None),
        rec("arc", "Arc Code", None, None, None),
        rec("vsc2", "Visual Studio Code", None, None, None),
    ];
    let fields = [WeightedField {
        field: SearchField::Label,
        weight: 1.0,
    }];
    // Equal scores preserve input order (including duplicate labels/ids).
    assert_eq!(
        fuzzy_filter_fields(&items, "code", &fields)
            .iter()
            .map(|m| m.index)
            .collect::<Vec<_>>(),
        vec![0, 1, 2]
    );
}

#[test]
fn fzf_normalization_diacritics_unicode_and_utf16_positions() {
    assert_eq!(
        fuzzy_match("cafe", "Café").unwrap().positions,
        vec![0, 1, 2, 3]
    );
    assert_eq!(fuzzy_match("café", "Café").unwrap().score, 104.0);
    // NFC normalization happens before matching for longer queries.
    let normalized = fuzzy_match("é", "e\u{301}").unwrap();
    assert_eq!(normalized.score, 32.0);
    assert_eq!(normalized.positions, vec![0]);
    let normalized_x = fuzzy_match("x", "e\u{301}x").unwrap();
    assert_eq!(normalized_x.score, 16.0);
    assert_eq!(normalized_x.positions, vec![1]);

    // Emoji are two UTF-16 code units in fzf's rune arrays.
    let emoji_test = fuzzy_match("test", "😀 Test").unwrap();
    assert_eq!(emoji_test.score, 104.0);
    assert_eq!(emoji_test.positions, vec![3, 4, 5, 6]);
    let emoji = fuzzy_match("😀", "😀 Test").unwrap();
    assert_eq!(emoji.score, 56.0);
    assert_eq!(emoji.positions, vec![0, 1]);

    let cjk = fuzzy_match("文件", "文件管理").unwrap();
    assert_eq!(cjk.score, 56.0);
    assert_eq!(cjk.positions, vec![0, 1]);

    // fzf lowercases the query whole-string (final sigma) but lowercases the
    // text per rune, so "ΟΣ" lowercases to "ος" in the query yet "ΟΣ" becomes
    // "οσ" in the text.
    let greek_lower = fuzzy_match("ΟΣ", "ος").unwrap();
    assert_eq!(greek_lower.score, 56.0);
    assert_eq!(greek_lower.positions, vec![0, 1]);
    assert_eq!(fuzzy_match("ΟΣ", "ΟΣ"), None);
    let greek_sigma = fuzzy_match("σ", "ΟΣ").unwrap();
    assert_eq!(greek_sigma.score, 16.0);
    assert_eq!(greek_sigma.positions, vec![1]);

    // fzf's normalizeRune folds ß to s.
    let sharp_s = fuzzy_match("ß", "Visual Studio Code").unwrap();
    assert_eq!(sharp_s.positions, vec![7]);
}

#[test]
fn fzf_v1_slab_fallback_matches_reference() {
    // input_runes * pattern_runes = 400 * 300 > 102400 selects fzf v1.
    let text = "a".repeat(400);
    let query = "a".repeat(300);
    let matched = fuzzy_match(&query, &text).unwrap();
    assert_eq!(matched.score, 7208.0);
    assert_eq!(matched.positions, (0..300).collect::<Vec<_>>());
}

#[test]
fn step_ranking_matches_reference_orders() {
    let items = vec![
        rec(
            "s1",
            "Alpha",
            Some("one"),
            Some("Alpha one"),
            Some(SearchSource::Script),
        ),
        rec(
            "s2",
            "Alpha Two",
            Some("two"),
            Some("Alpha Two two"),
            Some(SearchSource::Builtin),
        ),
        rec(
            "s3",
            "Beta",
            Some("three"),
            None,
            Some(SearchSource::Script),
        ),
        rec("s4", "Clock", Some("time"), None, None),
        rec("s5", "Café", Some("café text"), None, None),
        rec("s6", "Music", Some(""), None, None),
        rec("s7", "Visual Studio Code", Some("editor"), None, None),
        rec("s8", "Search Text Empty", Some("x"), Some(""), None),
        rec("s9", "😀 Test", Some("emoji"), None, None),
    ];
    let cases: &[(&str, &[usize])] = &[
        ("", &[0, 1, 2, 3, 4, 5, 6, 7, 8]),
        ("a", &[0, 1, 4, 2, 6]),
        ("A", &[0, 1, 4, 2, 6]),
        ("al", &[0, 1, 6]),
        ("alp", &[0, 1]),
        ("c", &[3, 4, 6, 5]),
        ("C", &[3, 4, 6, 5]),
        ("code", &[6]),
        ("café", &[4]),
        ("cafe", &[4]),
        ("😀", &[8]),
        ("xyz", &[]),
        ("  ", &[1, 4, 6, 8]),
        ("d", &[6]),
    ];
    for (query, expected) in cases {
        let actual: Vec<usize> = rank_step_items(&items, query)
            .iter()
            .map(|m| m.index)
            .collect();
        assert_eq!(actual, expected.to_vec(), "query {query:?}");
    }
}

#[test]
fn global_file_junk_patterns_and_substring_multipliers() {
    for (path, expected) in [
        ("C:/x/a.tmp", 0.5),
        ("C:/x/A.OBJ", 0.5),
        ("C:/x/x.pdb", 0.5),
        ("C:/x/x.o", 0.5),
        ("C:/x/x.swp", 0.5),
        ("C:/x/x.swo", 0.5),
        ("C:/x/x.swm", 0.5),
        ("C:/x/a.crdownload", 0.3),
        ("C:/x/a.CRDOWNLOAD", 0.3),
        ("C:/x/a~", 0.3),
        ("C:/x/#autosave#", 0.1),
        ("C:/x/.#lock", 0.1),
        ("~$doc.docx", 0.1),
        ("C:/x/~$doc.docx", 0.1),
        ("C:\\x\\~$doc.docx", 0.1),
        ("C:/x/a~$doc.docx", 1.0),
        ("C:/x/Thumbs.db", 0.1),
        ("Thumbs.db", 0.1),
        ("C:/x/THUMBS.DB", 0.1),
        ("C:/x/athumbs.db", 1.0),
        ("C:/x/desktop.ini", 0.1),
        ("C:\\x\\Desktop.INI", 0.1),
        ("C:/x/notdesktop.ini", 1.0),
        ("C:/x/#autosave#.tmp", 0.5),
        ("C:/x/a.tmpx", 1.0),
        ("C:/x/a.b.o", 0.5),
        ("C:/x/a", 1.0),
    ] {
        assert_eq!(file_relevance_multiplier(path), expected, "{path}");
    }

    for (query, filename, expected) in [
        ("xyz", "alpha", 1.0),
        ("alpha", "Alpha", 1.5),
        ("alpha", "my alpha", 1.5),
        ("alpha", "my/alpha", 1.5),
        ("alpha", "my\\alpha", 1.5),
        ("alpha", "my-alpha", 1.5),
        ("alpha", "my_alpha", 1.5),
        ("alpha", "my.alpha", 1.5),
        ("alpha", "my:alpha", 1.5),
        ("alpha", "my(alpha", 1.5),
        ("alpha", "my[alpha", 1.5),
        ("alpha", "myalpha", 1.05),
        ("ALPHA", "My Alpha", 1.5),
    ] {
        assert_eq!(
            substring_match_multiplier(query, filename),
            expected,
            "query {query} filename {filename}"
        );
    }
}

#[test]
fn global_file_ranking_matches_reference_orders_and_scores() {
    let items = vec![
        rec(
            "f1",
            "alpha.txt",
            Some("C:/Users/me/Documents/alpha.txt"),
            None,
            Some(SearchSource::File),
        ),
        rec(
            "f2",
            "alpha.txt",
            Some("C:/Users/me/Downloads/alpha.txt.tmp"),
            None,
            Some(SearchSource::File),
        ),
        rec(
            "f3",
            "alpha~",
            Some("C:/x/alpha~"),
            None,
            Some(SearchSource::File),
        ),
        rec(
            "f4",
            "beta.tmp",
            Some("C:/x/Beta.TMP"),
            None,
            Some(SearchSource::File),
        ),
        rec(
            "f5",
            "gamma",
            Some("C:/x/Thumbs.db"),
            None,
            Some(SearchSource::File),
        ),
        rec(
            "f6",
            "delta",
            Some("C:/x/desktop.ini"),
            None,
            Some(SearchSource::File),
        ),
        rec(
            "f7",
            "alpha.crdownload",
            Some("C:/x/alpha.crdownload"),
            None,
            Some(SearchSource::File),
        ),
        rec(
            "f8",
            "x#autosave#",
            Some("C:/x/#autosave#"),
            None,
            Some(SearchSource::File),
        ),
        rec(
            "f9",
            "lock",
            Some("C:/x/.#lock"),
            None,
            Some(SearchSource::File),
        ),
        rec(
            "f10",
            "~$doc",
            Some("C:/x/~$doc.docx"),
            None,
            Some(SearchSource::File),
        ),
        rec(
            "f11",
            "alpha",
            Some("C:/x/alpha"),
            None,
            Some(SearchSource::File),
        ),
        rec(
            "f12",
            "My Alpha File",
            Some("C:/x/My Alpha File"),
            None,
            Some(SearchSource::File),
        ),
        rec(
            "f13",
            "Alphabet",
            Some("C:/x/Alphabet"),
            None,
            Some(SearchSource::File),
        ),
        rec(
            "f14",
            "beta.tmp",
            Some("C:/x/beta.tmp"),
            None,
            Some(SearchSource::File),
        ),
        rec(
            "f15",
            "ALPHA",
            Some("C:/x/ALPHA"),
            None,
            Some(SearchSource::File),
        ),
        rec(
            "f16",
            "not alpha",
            Some("C:/x/not alpha"),
            None,
            Some(SearchSource::File),
        ),
        rec(
            "f17",
            "café",
            Some("C:/x/Café"),
            None,
            Some(SearchSource::File),
        ),
        rec(
            "f18",
            "xAlpha",
            Some("C:/x/xAlpha"),
            None,
            Some(SearchSource::File),
        ),
    ];
    let cases: &[(&str, &[usize])] = &[
        (
            "",
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17],
        ),
        (
            "   ",
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17],
        ),
        (
            "a",
            &[0, 10, 12, 14, 11, 15, 17, 1, 16, 2, 6, 3, 13, 4, 7, 5],
        ),
        ("al", &[0, 10, 11, 12, 14, 15, 17, 1, 2, 6]),
        ("alpha", &[0, 10, 11, 12, 14, 15, 17, 1, 2, 6]),
        ("alpha.txt", &[0, 1]),
        ("my", &[11]),
        ("café", &[16, 11]),
        ("cafe", &[16, 11]),
        ("😀", &[]),
    ];
    for (query, expected) in cases {
        let actual: Vec<usize> = rank_global_file_items(&items, query)
            .iter()
            .map(|m| m.index)
            .collect();
        assert_eq!(actual, expected.to_vec(), "query {query:?}");
    }
    let ranked = rank_global_file_items(&items, "a");
    let scores: Vec<(usize, f64)> = ranked.iter().map(|m| (m.index, m.score)).collect();
    let expected_scores = [
        (0, 240.0),
        (10, 240.0),
        (12, 240.0),
        (14, 240.0),
        (11, 195.0),
        (15, 195.0),
        (17, 136.5),
        (1, 120.0),
        (16, 93.45),
        (2, 72.0),
        (6, 72.0),
        (3, 45.675000000000004),
        (13, 45.675000000000004),
        (4, 9.345),
        (7, 9.240000000000002),
        (5, 9.03),
    ];
    assert_eq!(scores.len(), expected_scores.len());
    for ((actual_index, actual_score), (expected_index, expected_score)) in
        scores.into_iter().zip(expected_scores)
    {
        assert_eq!(actual_index, expected_index);
        approx(actual_score, expected_score);
    }
}

fn root_fixture() -> (Vec<SearchRecord>, Overrides, FrecencyStore, f64) {
    let items = vec![
        rec(
            "cmd:script-front",
            "Calculator",
            Some("script calc"),
            Some("Calculator script calc"),
            Some(SearchSource::Script),
        ),
        rec(
            "cmd:alias-exact",
            "Open Settings",
            Some("Settings"),
            Some("Open Settings Settings"),
            Some(SearchSource::Builtin),
        ),
        rec(
            "cmd:legacy-shape",
            "Chrome",
            Some("Browser"),
            Some("Chrome Browser"),
            Some(SearchSource::App),
        ),
        rec(
            "cmd:old",
            "Old Script",
            Some("Misc"),
            Some("Old Script Misc"),
            Some(SearchSource::Script),
        ),
        rec(
            "cmd:capped",
            "Capped",
            Some("Maximum boost"),
            Some("Capped Maximum boost"),
            Some(SearchSource::Script),
        ),
        rec(
            "cmd:generic",
            "Chrome",
            Some("Chrome thing"),
            Some("Chrome Chrome thing"),
            Some(SearchSource::Builtin),
        ),
        rec(
            "cmd:generic2",
            "Chromebook",
            Some("Laptop"),
            Some("Chromebook Laptop"),
            Some(SearchSource::Script),
        ),
        rec(
            "cmd:dup-a",
            "Duplicate",
            Some("same id"),
            Some("Duplicate same id"),
            Some(SearchSource::Builtin),
        ),
        rec(
            "cmd:dup-b",
            "Duplicate",
            Some("same id"),
            Some("Duplicate same id"),
            Some(SearchSource::Builtin),
        ),
        rec(
            "cmd:alias-prefix-long",
            "Long Alias",
            Some("tool"),
            Some("Long Alias tool"),
            Some(SearchSource::Builtin),
        ),
        rec(
            "cmd:alias-prefix-short",
            "Short Alias",
            Some("tool"),
            Some("Short Alias tool"),
            Some(SearchSource::Builtin),
        ),
        rec(
            "cmd:alias-prefix-equal-len",
            "Equal Alias",
            Some("tool"),
            Some("Equal Alias tool"),
            Some(SearchSource::Builtin),
        ),
        rec(
            "cmd:alias-prefix-equal-len2",
            "Equal Alias 2",
            Some("tool"),
            Some("Equal Alias 2 tool"),
            Some(SearchSource::Script),
        ),
        rec(
            "cmd:pin",
            "Pinned Thing",
            Some("pin"),
            Some("Pinned Thing pin"),
            Some(SearchSource::Builtin),
        ),
        rec(
            "cmd:cjk",
            "文件管理",
            Some("文件"),
            Some("文件管理 文件"),
            Some(SearchSource::Builtin),
        ),
        rec(
            "cmd:emoji",
            "😀 Test",
            Some("emoji"),
            Some("😀 Test emoji"),
            Some(SearchSource::Builtin),
        ),
    ];
    let mut overrides = Overrides::new();
    let mut set = |id: &str, ov: CommandOverride| {
        overrides.insert(id.to_string(), ov);
    };
    set(
        "cmd:alias-exact",
        CommandOverride {
            alias: Some("chrome".into()),
            pinned: true,
            ..CommandOverride::default()
        },
    );
    set(
        "cmd:alias-prefix-long",
        CommandOverride {
            alias: Some("chro-me-long".into()),
            ..CommandOverride::default()
        },
    );
    set(
        "cmd:alias-prefix-short",
        CommandOverride {
            alias: Some("chrom".into()),
            ..CommandOverride::default()
        },
    );
    set(
        "cmd:alias-prefix-equal-len",
        CommandOverride {
            alias: Some("chx".into()),
            ..CommandOverride::default()
        },
    );
    set(
        "cmd:alias-prefix-equal-len2",
        CommandOverride {
            alias: Some("chy".into()),
            ..CommandOverride::default()
        },
    );
    set(
        "cmd:pin",
        CommandOverride {
            pinned: true,
            ..CommandOverride::default()
        },
    );
    set(
        "cmd:dup-a",
        CommandOverride {
            alias: Some("dup alias".into()),
            ..CommandOverride::default()
        },
    );
    set(
        "cmd:dup-b",
        CommandOverride {
            pinned: true,
            ..CommandOverride::default()
        },
    );
    let store = FrecencyStore::from_entries(vec![
        (
            "cmd:script-front".into(),
            FrecencyEntry {
                visit_count: 12.0,
                last_visited_at: 1_699_999_000_000.0,
            },
        ),
        (
            "cmd:alias-exact".into(),
            FrecencyEntry {
                visit_count: 2.0,
                last_visited_at: 1_699_990_000_000.0,
            },
        ),
        (
            "cmd:legacy-shape".into(),
            FrecencyEntry {
                visit_count: 1.5,
                last_visited_at: 0.0,
            },
        ),
        (
            "cmd:old".into(),
            FrecencyEntry {
                visit_count: 50.0,
                last_visited_at: 1_600_000_000_000.0,
            },
        ),
        (
            "cmd:capped".into(),
            FrecencyEntry {
                visit_count: 5000.0,
                last_visited_at: 1_700_000_000_000.0,
            },
        ),
        (
            "cmd:generic".into(),
            FrecencyEntry {
                visit_count: 3.0,
                last_visited_at: 1_699_998_000_000.0,
            },
        ),
        (
            "cmd:generic2".into(),
            FrecencyEntry {
                visit_count: 0.5,
                last_visited_at: 1_699_999_999_999.0,
            },
        ),
        (
            "cmd:dup-a".into(),
            FrecencyEntry {
                visit_count: 4.0,
                last_visited_at: 1_699_900_000_000.0,
            },
        ),
        (
            "cmd:dup-b".into(),
            FrecencyEntry {
                visit_count: 4.0,
                last_visited_at: 1_699_900_000_000.0,
            },
        ),
    ]);
    (items, overrides, store, 1_700_000_000_000.0)
}

#[test]
fn root_ranking_matches_reference_bonuses_tiers_pins_and_frecency() {
    let (raw_items, overrides, store, now) = root_fixture();
    let prepared: Vec<SearchRecord> = raw_items
        .iter()
        .map(|item| apply_override(item, overrides.get(&item.id)))
        .collect();

    let cases: &[(&str, &[usize])] = &[
        ("c", &[11, 12, 10, 1, 9, 4, 0, 6, 3, 5, 2, 8, 7]),
        ("ch", &[11, 12, 10, 1, 9, 6, 5, 2]),
        ("chr", &[10, 1, 9, 6, 5, 2]),
        ("chrome", &[1, 6, 5, 2, 9]),
        ("open", &[1]),
        ("calc", &[0]),
        ("duplicate", &[8, 7]),
        ("文件", &[14]),
        ("😀", &[15]),
        (" ", &[11, 12, 10, 1, 7, 9, 3, 4, 0, 6, 13, 15, 8, 5, 14, 2]),
    ];
    for (query, expected) in cases {
        let actual: Vec<usize> = build_query_results(&prepared, query, &overrides, &store, now)
            .iter()
            .map(|m| m.index)
            .collect();
        assert_eq!(actual, expected.to_vec(), "query {query:?}");
    }

    let ranked = build_query_results(&prepared, "c", &overrides, &store, now);
    let mut scores = vec![None; prepared.len()];
    for m in ranked {
        scores[m.index] = Some(m.score);
    }
    let expected_scores: [Option<f64>; 16] = [
        Some(293.93842952125203),
        Some(146.373101863214),
        Some(280.6988097118758),
        Some(133.95879734614027),
        Some(305.0),
        Some(291.3041082490601),
        Some(290.2439508169891),
        Some(136.30390610024065),
        Some(146.30390610024065),
        Some(125.5),
        Some(125.5),
        Some(125.5),
        Some(125.5),
        None,
        None,
        None,
    ];
    for (index, expected) in expected_scores.into_iter().enumerate() {
        assert_close(scores[index], expected);
    }

    // Alias-prefix equal tier and length ties retain source order even though
    // one item is a script and scores differ.
    let equal_alias_rank = build_query_results(&prepared, "ch", &overrides, &store, now);
    assert_eq!(equal_alias_rank[0].index, 11);
    assert_eq!(equal_alias_rank[1].index, 12);

    // With no alias prefix, scripts outrank non-scripts before score.
    let no_alias: Vec<SearchRecord> = vec![
        rec("builtin", "Code", None, None, Some(SearchSource::Builtin)),
        rec("script", "Code", None, None, Some(SearchSource::Script)),
    ];
    let order: Vec<usize> = build_query_results(
        &no_alias,
        "code",
        &Overrides::new(),
        &FrecencyStore::new(),
        now,
    )
    .iter()
    .map(|m| m.index)
    .collect();
    assert_eq!(order, vec![1, 0]);
}

#[test]
fn alias_override_and_prefix_rank_match_reference() {
    let base = rec("a", "Alpha", Some("sub"), None, None);
    assert_eq!(
        apply_override(
            &base,
            Some(&CommandOverride {
                alias: Some("al".into()),
                ..CommandOverride::default()
            })
        )
        .search_text,
        Some("Alpha al".to_string())
    );
    let custom = rec("a", "Alpha", Some("sub"), Some("custom text"), None);
    assert_eq!(
        apply_override(
            &custom,
            Some(&CommandOverride {
                alias: Some("al".into()),
                ..CommandOverride::default()
            })
        )
        .search_text,
        Some("custom text al".to_string())
    );
    let empty_text = rec("a", "Alpha", Some("sub"), Some(""), None);
    assert_eq!(
        apply_override(
            &empty_text,
            Some(&CommandOverride {
                alias: Some("al".into()),
                ..CommandOverride::default()
            })
        )
        .search_text,
        Some(" al".to_string())
    );
    assert_eq!(
        apply_override(
            &base,
            Some(&CommandOverride {
                alias: Some(String::new()),
                ..CommandOverride::default()
            })
        ),
        base
    );
    assert_eq!(apply_override(&base, None), base);
    assert_eq!(
        apply_override(
            &base,
            Some(&CommandOverride {
                alias: Some("İX".into()),
                ..CommandOverride::default()
            })
        )
        .search_text,
        Some("Alpha İX".to_string())
    );

    let ov = |alias: &str| CommandOverride {
        alias: Some(alias.into()),
        ..CommandOverride::default()
    };
    assert_eq!(
        alias_prefix_rank("alpha ", Some(&ov("Alpha"))),
        Some(AliasRank { tier: 0, len: 5 })
    );
    assert_eq!(
        alias_prefix_rank(" alp ", Some(&ov("Alpha"))),
        Some(AliasRank { tier: 1, len: 5 })
    );
    assert_eq!(alias_prefix_rank("xyz", Some(&ov("Alpha"))), None);
    assert_eq!(alias_prefix_rank("a", None), None);
    // Lower-cased "İX" expands to "i\u{307}x" (3 UTF-16 units).
    assert_eq!(
        alias_prefix_rank("İ", Some(&ov("İX"))),
        Some(AliasRank { tier: 1, len: 3 })
    );
    assert_eq!(alias_prefix_rank("ix", Some(&ov("İX"))), None);
    assert_eq!(
        alias_prefix_rank("", Some(&ov("Zed"))),
        Some(AliasRank { tier: 1, len: 3 })
    );
}

#[test]
fn root_candidate_merge_keeps_root_first_and_applies_provider_overrides() {
    let raw = vec![
        rec(
            "same",
            "Root",
            None,
            Some("Root text"),
            Some(SearchSource::Script),
        ),
        rec("dup", "Root Dup", None, None, Some(SearchSource::Script)),
        rec("dup", "Root Dup 2", None, None, Some(SearchSource::Script)),
    ];
    let provider = vec![
        rec("same", "Provider", None, None, Some(SearchSource::App)),
        rec(
            "provider",
            "Provider Only",
            None,
            None,
            Some(SearchSource::App),
        ),
        rec(
            "provider",
            "Provider Dup",
            None,
            None,
            Some(SearchSource::App),
        ),
    ];
    let mut overrides = Overrides::new();
    overrides.insert(
        "provider".into(),
        CommandOverride {
            alias: Some("alias".into()),
            ..CommandOverride::default()
        },
    );
    overrides.insert(
        "same".into(),
        CommandOverride {
            alias: Some("same-alias".into()),
            ..CommandOverride::default()
        },
    );
    let merged = merge_root_search_records(&raw, &provider, &overrides);
    assert_eq!(
        merged.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        vec!["same", "dup", "provider"]
    );
    // Root item is not re-overridden; provider item gets its alias folded in.
    assert_eq!(merged[0].label, "Root");
    assert_eq!(merged[0].search_text.as_deref(), Some("Root text"));
    assert_eq!(
        merged[2].search_text.as_deref(),
        Some("Provider Only alias")
    );
}

#[test]
fn highlight_positions_and_segments_match_reference() {
    assert_eq!(
        get_highlight_positions(" cat ", "Cat coat CAT"),
        vec![0, 1, 2, 9, 10, 11]
    );
    assert_eq!(
        highlight_segments(
            "Cat coat CAT",
            &get_highlight_positions(" cat ", "Cat coat CAT")
        ),
        vec![
            HighlightSegment {
                text: "Cat".into(),
                matched: true
            },
            HighlightSegment {
                text: " coat ".into(),
                matched: false
            },
            HighlightSegment {
                text: "CAT".into(),
                matched: true
            },
        ]
    );
    assert_eq!(
        get_highlight_positions(" vsc ", "Visual Studio Code"),
        vec![0, 7, 14]
    );
    assert_eq!(
        get_highlight_positions("   ", "Visual Studio Code"),
        Vec::<usize>::new()
    );
    assert_eq!(
        get_highlight_positions("xyz", "Visual Studio Code"),
        Vec::<usize>::new()
    );
    assert_eq!(
        highlight_segments("Visual Studio Code", &[]),
        vec![HighlightSegment {
            text: "Visual Studio Code".into(),
            matched: false
        }]
    );
    // Overlapping literal matches are emitted per starting position.
    assert_eq!(
        get_highlight_positions("aa", "aaaa"),
        vec![0, 1, 1, 2, 2, 3]
    );
    assert_eq!(
        highlight_segments("aaaa", &get_highlight_positions("aa", "aaaa")),
        vec![HighlightSegment {
            text: "aaaa".into(),
            matched: true
        }]
    );

    // UTF-16 indexing for emoji and the difference between original-text
    // literal indexing and NFC-normalized fuzzy fallback positions.
    assert_eq!(get_highlight_positions("test", "😀 Test"), vec![3, 4, 5, 6]);
    assert_eq!(
        highlight_segments("😀 Test", &get_highlight_positions("test", "😀 Test")),
        vec![
            HighlightSegment {
                text: "😀 ".into(),
                matched: false
            },
            HighlightSegment {
                text: "Test".into(),
                matched: true
            },
        ]
    );
    assert_eq!(get_highlight_positions("😀", "😀 Test"), vec![0, 1]);
    assert_eq!(get_highlight_positions("x", "e\u{301}x"), vec![2]);
    assert_eq!(
        get_highlight_positions("é", "e\u{301}"),
        Vec::<usize>::new()
    );
    assert_eq!(fuzzy_match("é", "e\u{301}").unwrap().positions, vec![0]);
    // Single-code-unit non-literal queries do not fall back to fuzzy positions.
    assert_eq!(
        get_highlight_positions("q", "Visual Studio Code"),
        Vec::<usize>::new()
    );
    // Literal matching handles Greek lowercasing and expansion length.
    assert_eq!(get_highlight_positions("ΟΣ", "ΟΣ ος"), vec![0, 1, 3, 4]);
    assert_eq!(get_highlight_positions("İ", "i\u{307}x"), vec![0, 1]);
}
