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
            &[10, 14, 0, 12, 1, 2, 6, 17, 15, 11, 16, 3, 13, 4, 7, 5],
        ),
        ("al", &[10, 14, 0, 12, 1, 2, 6, 17, 15, 11]),
        ("alpha", &[10, 14, 0, 12, 1, 2, 6, 15, 17, 11]),
        ("alpha.txt", &[0, 1]),
        ("my", &[11]),
        ("café", &[16]),
        ("cafe", &[16]),
        ("😀", &[]),
    ];
    for (query, expected) in cases {
        let actual: Vec<usize> = rank_global_file_items(&items, query)
            .iter()
            .map(|m| m.index)
            .collect();
        assert_eq!(actual, expected.to_vec(), "query {query:?}");
    }
    let ranked = rank_global_file_items(&items, "alpha");
    let classes: Vec<MatchClass> = ranked.iter().map(|m| m.class).collect();
    assert_eq!(
        classes,
        vec![
            MatchClass::Exact,
            MatchClass::Exact,
            MatchClass::Prefix,
            MatchClass::Prefix,
            MatchClass::Prefix,
            MatchClass::Prefix,
            MatchClass::Prefix,
            MatchClass::Strong,
            MatchClass::Strong,
            MatchClass::Strong,
        ]
    );
    // Junk paths still receive a lower score than clean identical names.
    let clean = rank_global_file_items(&items, "alpha.txt")
        .into_iter()
        .map(|m| (m.index, m.score))
        .collect::<Vec<_>>();
    assert_eq!(clean.len(), 2);
    assert_eq!(clean[0].0, 0);
    assert_eq!(clean[1].0, 1);
    assert!(clean[0].1 > clean[1].1 * 1.9);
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
        // Deliberate alias prefixes (1, 12, 11, 10, 9) lead the Prefix class.
        ("c", &[1, 12, 11, 10, 9, 4, 5, 0, 6, 2, 8, 7, 3]),
        ("ch", &[1, 12, 11, 10, 9, 5, 6, 2]),
        ("chr", &[1, 10, 9, 5, 6, 2]),
        ("chrome", &[1, 5, 2, 6]),
        ("open", &[1]),
        ("calc", &[0]),
        ("duplicate", &[8, 7]),
        ("文件", &[14]),
        ("😀", &[15]),
        (" ", &[4, 8, 1, 0, 5, 7, 6, 13, 3, 2, 12, 9, 10, 11, 14, 15]),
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
        Some(168.38842952125202),
        Some(165.03976852988066),
        Some(158.19880971187578),
        Some(92.90879734614028),
        Some(182.5),
        Some(168.80410824906014),
        Some(164.69395081698912),
        Some(95.60390610024064),
        Some(105.60390610024064),
        Some(144.08333333333334),
        Some(144.2),
        Some(144.33333333333334),
        Some(144.33333333333334),
        None,
        None,
        None,
    ];
    for (index, expected) in expected_scores.into_iter().enumerate() {
        assert_close(scores[index], expected);
    }

    // Shorter alias prefixes retain a tiny specificity preference in their
    // score (11 = chrom, 10 = chro-me-long, 9 = chx).
    let alias_order: Vec<usize> = build_query_results(&prepared, "c", &overrides, &store, now)
        .iter()
        .map(|m| m.index)
        .collect();
    let pos = |id: usize| alias_order.iter().position(|&index| index == id).unwrap();
    assert!(pos(11) < pos(10));
    assert!(pos(10) < pos(9));

    // Scripts still win ties within the same MatchClass.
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
fn exact_app_beats_weak_script_and_alias_exact_still_wins() {
    let items = vec![
        rec(
            "script",
            "Discord Cleaner",
            Some("tool"),
            Some("Discord Cleaner script"),
            Some(SearchSource::Script),
        ),
        rec("app", "Discord", None, None, Some(SearchSource::App)),
        rec(
            "noise",
            "Dxxixxsxxcxxoxxrxxd",
            None,
            None,
            Some(SearchSource::Script),
        ),
    ];
    let overrides = Overrides::new();
    let store = FrecencyStore::new();
    let ranked = build_query_results(&items, "discord", &overrides, &store, 0.0);
    assert_eq!(ranked[0].index, 1);
    assert_eq!(ranked[0].class, MatchClass::Exact);
    assert_eq!(ranked[1].index, 0);
    assert_eq!(ranked[1].class, MatchClass::Prefix);

    let items_with_alias = vec![
        rec("app", "Discord", None, None, Some(SearchSource::App)),
        rec(
            "alias",
            "Zulu",
            None,
            Some("Zulu discord"),
            Some(SearchSource::Builtin),
        ),
    ];
    let mut overrides = Overrides::new();
    overrides.insert(
        "alias".into(),
        CommandOverride {
            alias: Some("discord".into()),
            ..CommandOverride::default()
        },
    );
    let ranked = build_query_results(&items_with_alias, "discord", &overrides, &store, 0.0);
    assert_eq!(ranked[0].index, 1);
    assert_eq!(ranked[0].class, MatchClass::Exact);
    assert_eq!(ranked[1].index, 0);
    assert_eq!(ranked[1].class, MatchClass::Exact);
}

#[test]
fn alias_prefix_no_longer_beats_exact_label() {
    let items = vec![
        rec(
            "alias-prefix",
            "Zulu",
            None,
            Some("Zulu catalog"),
            Some(SearchSource::Builtin),
        ),
        rec("exact-label", "ca", None, None, Some(SearchSource::Builtin)),
    ];
    let mut overrides = Overrides::new();
    overrides.insert(
        "alias-prefix".into(),
        CommandOverride {
            alias: Some("catalog".into()),
            ..CommandOverride::default()
        },
    );
    let ranked = build_query_results(&items, "ca", &overrides, &FrecencyStore::new(), 0.0);
    assert_eq!(ranked[0].index, 1);
    assert_eq!(ranked[0].class, MatchClass::Exact);
    assert_eq!(ranked[1].index, 0);
    assert_eq!(ranked[1].class, MatchClass::Prefix);
}

#[test]
fn multiword_tokens_match_reordered_label_and_reward_order_and_adjacency() {
    let items = vec![
        rec("noise", "April monthly report invoice", None, None, None),
        rec("reordered", "April Invoice", None, None, None),
        rec("ordered", "Notes Invoice April", None, None, None),
    ];
    let ranked = build_query_results(
        &items,
        "invoice april",
        &Overrides::new(),
        &FrecencyStore::new(),
        0.0,
    );
    let ids: Vec<&str> = ranked.iter().map(|m| items[m.index].id.as_str()).collect();
    assert_eq!(ids[0], "ordered");
    let reordered_pos = ids.iter().position(|id| *id == "reordered").unwrap();
    let noise_pos = ids.iter().position(|id| *id == "noise").unwrap();
    assert!(reordered_pos < noise_pos, "ids={ids:?}");
    assert!(
        ranked.iter().all(|m| m.class == MatchClass::Strong),
        "ranked={ranked:?}"
    );

    let only = vec![rec("april", "April Invoice", None, None, None)];
    let ranked = build_query_results(
        &only,
        "invoice april",
        &Overrides::new(),
        &FrecencyStore::new(),
        0.0,
    );
    assert_eq!(ranked.len(), 1);
    assert_eq!(ranked[0].class, MatchClass::Strong);
}

#[test]
fn initials_and_acronyms_classify_strong_and_prefer_compact_labels() {
    let items = vec![
        rec("long", "Very Scattered Calculator", None, None, None),
        rec("vsc", "Visual Studio Code", None, None, None),
        rec(
            "scattered",
            "Vxxxxxxxx Sxxxxxxxx Cxxxxxxxx",
            None,
            None,
            None,
        ),
        rec("gh", "GitHub Desktop", None, None, None),
    ];
    let overrides = Overrides::new();
    let store = FrecencyStore::new();
    let ranked = build_query_results(&items, "vsc", &overrides, &store, 0.0);
    assert_eq!(ranked[0].index, 1);
    assert_eq!(ranked[0].class, MatchClass::Strong);
    let ranked = build_query_results(&items, "vs code", &overrides, &store, 0.0);
    assert_eq!(ranked[0].index, 1);
    assert_eq!(ranked[0].class, MatchClass::Strong);
    let ranked = build_query_results(&items, "gh", &overrides, &store, 0.0);
    assert_eq!(ranked[0].index, 3);
    assert_eq!(ranked[0].class, MatchClass::Strong);
}

#[test]
fn typo_pass_recovers_one_edit_and_is_suppressed_by_decent_match() {
    let items = vec![
        rec("spotify", "Spotify", None, None, Some(SearchSource::App)),
        rec("unrelated", "Calculator", None, None, None),
    ];
    let overrides = Overrides::new();
    let store = FrecencyStore::new();
    let ranked = build_query_results(&items, "spotfiy", &overrides, &store, 0.0);
    assert_eq!(ranked.len(), 1);
    assert_eq!(ranked[0].index, 0);
    assert_eq!(ranked[0].class, MatchClass::Typo);

    let items = vec![
        rec("spotify", "Spotify", None, None, Some(SearchSource::App)),
        rec("spotfire", "Spotfire", None, None, Some(SearchSource::App)),
    ];
    let ranked = build_query_results(&items, "spotfie", &overrides, &store, 0.0);
    assert_eq!(ranked.len(), 1);
    assert_eq!(ranked[0].index, 1);
    assert!(ranked[0].class <= MatchClass::Fuzzy);
    assert!(!ranked.iter().any(|m| m.class == MatchClass::Typo));

    // Numbers/paths/identifiers never run the typo pass.
    let items = vec![rec("num", "12345", None, None, None)];
    assert!(build_query_results(&items, "12346", &overrides, &store, 0.0).is_empty());
    let items = vec![rec("path", "report.pdf", None, None, None)];
    assert!(build_query_results(&items, "report.pdg", &overrides, &store, 0.0).is_empty());
}

#[test]
fn literal_punctuation_digits_and_extensions_are_preserved() {
    let items = vec![
        rec("cpp", "C++", None, None, None),
        rec("c", "C", None, None, None),
        rec("env", ".env", None, None, None),
        rec("env2", "Env", None, None, None),
        rec("projenv", "Project .env", None, None, None),
        rec("version", "v1.2", None, None, None),
        rec("projversion", "Project v1.2", None, None, None),
    ];
    let overrides = Overrides::new();
    let store = FrecencyStore::new();
    let ranked = build_query_results(&items, "C++", &overrides, &store, 0.0);
    assert_eq!(ranked.iter().map(|m| m.index).collect::<Vec<_>>(), vec![0]);
    assert_eq!(ranked[0].class, MatchClass::Exact);
    let ranked = build_query_results(&items, ".env", &overrides, &store, 0.0);
    assert_eq!(ranked[0].index, 2);
    assert_eq!(ranked[0].class, MatchClass::Exact);
    assert!(ranked.iter().any(|m| m.index == 4));
    assert!(!ranked.iter().any(|m| m.index == 3));
    let ranked = build_query_results(&items, "v1.2", &overrides, &store, 0.0);
    assert_eq!(ranked[0].index, 5);
    assert_eq!(ranked[0].class, MatchClass::Exact);
    assert!(ranked.iter().any(|m| m.index == 6));
}

#[test]
fn frequent_or_pinned_weak_result_cannot_bury_exact_match() {
    let items = vec![
        rec(
            "weak",
            "Dxxixxsxxcxxoxxrxxd",
            None,
            None,
            Some(SearchSource::App),
        ),
        rec("exact", "Discord", None, None, Some(SearchSource::App)),
    ];
    let store = FrecencyStore::from_entries(vec![(
        "weak".into(),
        FrecencyEntry {
            visit_count: 10_000.0,
            last_visited_at: 1_700_000_000_000.0,
        },
    )]);
    let mut overrides = Overrides::new();
    overrides.insert(
        "weak".into(),
        CommandOverride {
            pinned: true,
            ..CommandOverride::default()
        },
    );
    let ranked = build_query_results(&items, "discord", &overrides, &store, 1_700_000_000_000.0);
    assert_eq!(ranked[0].index, 1);
    assert_eq!(ranked[0].class, MatchClass::Exact);
    assert_eq!(ranked[1].class, MatchClass::Fuzzy);
}

#[test]
fn calculator_answer_is_exact_and_first() {
    let items = vec![
        rec(
            "app",
            "125 * 1.2 Calculator",
            None,
            Some("125 * 1.2 Calculator"),
            Some(SearchSource::App),
        ),
        rec(
            "answer",
            "150",
            Some("Copy result"),
            Some("150 Copy result 125 * 1.2"),
            Some(SearchSource::Calculator),
        ),
    ];
    let ranked = build_query_results(
        &items,
        "125 * 1.2",
        &Overrides::new(),
        &FrecencyStore::new(),
        0.0,
    );
    assert_eq!(ranked[0].index, 1);
    assert_eq!(ranked[0].class, MatchClass::Exact);
    // The static tool command keyword match must not be mistaken for an answer.
    let commands = vec![rec(
        "builtin:calculator",
        "Calculator",
        Some("Tools"),
        Some("Tools Calculator Evaluate expressions calc calculator math convert currency"),
        Some(SearchSource::Calculator),
    )];
    assert!(
        build_query_results(
            &commands,
            "calc",
            &Overrides::new(),
            &FrecencyStore::new(),
            0.0
        )[0]
        .class
            == MatchClass::Prefix
    );
}

#[test]
fn can_narrow_ranked_query_property_subset_matches_full() {
    assert!(can_narrow_ranked_query("sc", "scr"));
    assert!(!can_narrow_ranked_query("script", "script 4"));
    assert!(!can_narrow_ranked_query("invo", "invoice"));
    assert!(!can_narrow_ranked_query("spotfiy", "spotfiyx"));

    let mut records = vec![
        rec(
            "sc",
            "Script Command 42",
            None,
            Some("Script Command 42 synthetic benchmark"),
            Some(SearchSource::Script),
        ),
        rec(
            "multi",
            "April Invoice",
            None,
            None,
            Some(SearchSource::Note),
        ),
        rec("app", "Discord", None, None, Some(SearchSource::App)),
        rec("typo", "Spotify", None, None, Some(SearchSource::App)),
        rec(
            "calc",
            "Calculator",
            None,
            Some("Calculator calc math"),
            Some(SearchSource::Calculator),
        ),
        rec("xabc", "X A Bcd", None, None, Some(SearchSource::Note)),
        rec("alpha", "Alpha", None, None, Some(SearchSource::Note)),
        rec("foo", "Foo-VS Code", None, None, Some(SearchSource::App)),
    ];
    for index in 0..20 {
        records.push(rec(
            &format!("n{index}"),
            &format!("Note {index} alpha beta"),
            Some("project notes"),
            None,
            Some(SearchSource::Note),
        ));
    }
    let overrides = Overrides::new();
    let store = FrecencyStore::new();
    let sequences: &[&[&str]] = &[
        &["", "s", "sc", "scr", "scri"],
        &["sc", "scr", "scra", "scrap", "scraps"],
        &["sp", "spo", "spot", "spotf", "spotfi"],
        &["in", "inv", "invo", "invoi", "invoic"],
        &["no", "not", "note", "note ", "note 1"],
        &["a", "ap", "apr", "apri", "april"],
        &["c", "ca", "cal", "calc", "calcul"],
        &["123", "1234", "12345"],
        &["x-ab", "x-abc", "x-abcd"],
        &["/", "//", "//a"],
        &["foo", "foo v", "foo vsc", "foo vscode"],
    ];
    let mut checked = 0usize;
    let mut true_pairs = 0usize;
    for sequence in sequences {
        let mut previous = "";
        let mut previous_results: Vec<RankedMatch> = Vec::new();
        for &query in *sequence {
            let full = build_query_results(&records, query, &overrides, &store, 0.0);
            assert_eq!(
                full,
                build_query_results(&records, query, &overrides, &store, 0.0)
            );
            if !previous.is_empty() && can_narrow_ranked_query(previous, query) {
                true_pairs += 1;
                let mut candidates: Vec<usize> = previous_results
                    .iter()
                    .map(|matched| matched.index)
                    .collect();
                candidates.sort_unstable();
                let prepared: Vec<PreparedRootRecord> = records
                    .iter()
                    .map(PreparedRootRecord::from_record)
                    .collect();
                let mut scratch = RankingScratch::default();
                let subset = build_query_results_prepared_subset(
                    &prepared,
                    &[],
                    &candidates,
                    query,
                    &store,
                    0.0,
                    &mut scratch,
                );
                assert_eq!(
                    subset, full,
                    "subset mismatch for {previous:?} -> {query:?}"
                );
                checked += 1;
            }
            previous_results = full;
            previous = query;
        }
    }
    assert!(
        true_pairs > 0,
        "expected at least one narrowable prefix pair"
    );
    assert_eq!(checked, true_pairs);
    assert!(!can_narrow_ranked_query("x-abc", "x-abcd"));
    assert!(!can_narrow_ranked_query("//", "//a"));
    assert!(!can_narrow_ranked_query("foo vsc", "foo vscode"));
    assert!(!can_narrow_ranked_query("pr0", "pr0j"));
    assert!(can_narrow_ranked_query("sc", "scr"));
}

#[test]
fn prepared_fzf_scores_and_positions_match_reference() {
    let texts = [
        String::new(),
        "Visual Studio Code".to_owned(),
        "Script Command 42".to_owned(),
        "Café e\u{301} 😀 文件管理".to_owned(),
        "a".repeat(400),
        "ab".repeat(200),
    ];
    let long_a = "a".repeat(300);
    let long_ab = "ab".repeat(80);
    let queries = [
        "",
        "a",
        "c",
        "code",
        "vsc",
        "script 42",
        "cmd 499",
        "cafe",
        "café",
        "e\u{301}",
        "😀",
        "文件",
        "xyz",
        "ab",
        "ba",
        long_a.as_str(),
        long_ab.as_str(),
    ];
    let mut scratch = super::fzf::FzfScratch::default();
    for text in &texts {
        let prepared = fzf::PreparedFzfText::new(text);
        for query in &queries {
            let pattern = fzf::build_match_pattern(query);
            let pattern_ascii = pattern.iter().all(|&rune| rune < 128);
            let expected = fzf::match_text_with_pattern(text, &pattern);
            let actual_score =
                fzf::score_prepared_text(&prepared, &pattern, pattern_ascii, &mut scratch);
            match expected {
                None => assert_eq!(actual_score, None, "score {query:?} in {text:?}"),
                Some(expected) => {
                    let actual_score = actual_score
                        .unwrap_or_else(|| panic!("missing score {query:?} in {text:?}"));
                    assert_eq!(
                        actual_score.to_bits(),
                        expected.score.to_bits(),
                        "score {query:?} in {text:?}"
                    );
                }
            }
            let expected_positions =
                fzf::match_text_with_pattern(text, &pattern).map(|matched| matched.positions);
            let actual_positions =
                fzf::positions_prepared_text(&prepared, &pattern, pattern_ascii, &mut scratch);
            assert_eq!(
                actual_positions, expected_positions,
                "positions {query:?} in {text:?}"
            );
        }
    }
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
