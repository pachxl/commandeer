use commandeer_core::ranking::{
    self, CommandOverride, FrecencyEntry, FrecencyStore, MatchClass, Overrides, PreparedRootRecord,
    PreparedStepRecord, RankedMatch, RankingScratch, SearchRecord, SearchSource,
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

#[test]
fn prepared_and_reference_match_for_new_match_classes() {
    let records = vec![
        rec(
            "app-discord",
            "Discord",
            None,
            None,
            Some(SearchSource::App),
        ),
        rec(
            "script-discord",
            "Discord Cleaner",
            Some("Tools"),
            Some("Discord Cleaner script"),
            Some(SearchSource::Script),
        ),
        rec(
            "alias-exact",
            "Zulu",
            None,
            Some("Zulu discord"),
            Some(SearchSource::Builtin),
        ),
        rec("ca-label", "ca", None, None, Some(SearchSource::Builtin)),
        rec(
            "alias-prefix",
            "Zulu",
            None,
            Some("Zulu catalog"),
            Some(SearchSource::Builtin),
        ),
        rec(
            "april",
            "April Invoice",
            None,
            None,
            Some(SearchSource::Note),
        ),
        rec(
            "notes",
            "Notes Invoice April",
            None,
            None,
            Some(SearchSource::Note),
        ),
        rec(
            "vsc",
            "Visual Studio Code",
            None,
            None,
            Some(SearchSource::App),
        ),
        rec(
            "long-acronym",
            "Very Scattered Calculator",
            None,
            None,
            Some(SearchSource::App),
        ),
        rec("gh", "GitHub Desktop", None, None, Some(SearchSource::App)),
        rec("spotify", "Spotify", None, None, Some(SearchSource::App)),
        rec("spotfire", "Spotfire", None, None, Some(SearchSource::App)),
        rec("cpp", "C++", None, None, Some(SearchSource::App)),
        rec("env", ".env", None, None, Some(SearchSource::Note)),
        rec(
            "env-parent",
            "Project .env",
            None,
            None,
            Some(SearchSource::Note),
        ),
        rec("version", "v1.2", None, None, Some(SearchSource::Note)),
        rec(
            "answer",
            "150",
            Some("Copy result"),
            Some("150 Copy result 125 * 1.2"),
            Some(SearchSource::Calculator),
        ),
        rec(
            "keyword-only",
            "Command Center",
            None,
            Some("Command Center keyword alpha"),
            Some(SearchSource::Builtin),
        ),
    ];
    let mut overrides = Overrides::new();
    overrides.insert(
        "alias-exact".into(),
        CommandOverride {
            alias: Some("discord".into()),
            ..CommandOverride::default()
        },
    );
    overrides.insert(
        "alias-prefix".into(),
        CommandOverride {
            alias: Some("catalog".into()),
            ..CommandOverride::default()
        },
    );
    overrides.insert(
        "spotify".into(),
        CommandOverride {
            pinned: true,
            ..CommandOverride::default()
        },
    );
    let frecency = FrecencyStore::from_entries(vec![
        (
            "long-acronym".into(),
            FrecencyEntry {
                visit_count: 50.0,
                last_visited_at: 1_700_000_000_000.0,
            },
        ),
        (
            "april".into(),
            FrecencyEntry {
                visit_count: 2.0,
                last_visited_at: 1_699_990_000_000.0,
            },
        ),
    ]);
    let now = 1_700_000_000_000.0;
    let prepared: Vec<PreparedRootRecord> = records
        .iter()
        .map(|record| {
            let ov = overrides.get(&record.id);
            PreparedRootRecord::new(
                record,
                ov.and_then(|ov| ov.alias.as_deref()),
                ov.is_some_and(|ov| ov.pinned),
            )
        })
        .collect();
    let queries = [
        "discord",
        "ca",
        "invoice april",
        "vsc",
        "vs code",
        "gh",
        "spotfiy",
        "spotfie",
        "C++",
        ".env",
        "v1.2",
        "125 * 1.2",
        "alpha",
        "d",
        "  ",
    ];
    let mut scratch = RankingScratch::default();
    for query in queries {
        let expected = ranking::build_query_results(&records, query, &overrides, &frecency, now);
        let actual = ranking::build_query_results_prepared(
            &prepared,
            &[],
            query,
            &frecency,
            now,
            &mut scratch,
        );
        assert_eq!(
            actual.len(),
            expected.len(),
            "query {query:?}: {actual:?} vs {expected:?}"
        );
        for (actual, expected) in actual.iter().zip(expected.iter()) {
            assert_eq!(actual.index, expected.index, "query {query:?}");
            assert_eq!(actual.class, expected.class, "query {query:?}");
            assert_eq!(
                actual.score.to_bits(),
                expected.score.to_bits(),
                "query {query:?} score {} vs {}",
                actual.score,
                expected.score
            );
        }
    }

    // A second pass with a split static/dynamic catalog must keep the same
    // combined indexes and results.
    let split = records.len() / 2;
    for query in ["invoice april", "spotfiy", "125 * 1.2", "vs code"] {
        let expected = ranking::build_query_results(&records, query, &overrides, &frecency, now);
        let actual = ranking::build_query_results_prepared(
            &prepared[..split],
            &prepared[split..],
            query,
            &frecency,
            now,
            &mut scratch,
        );
        assert_eq!(actual, expected, "split query {query:?}");
    }

    // Source-aware prepared construction recognizes calculator answers even
    // without relying on the legacy id fallback.
    let source_aware = PreparedRootRecord::from_parts_with_source(
        "custom-answer-id",
        "150",
        Some("Copy result"),
        Some("150 Copy result 125 * 1.2"),
        Some(SearchSource::Calculator),
        false,
        None,
        false,
    );
    let ranked = ranking::build_query_results_prepared(
        &[source_aware],
        &[],
        "125 * 1.2",
        &FrecencyStore::new(),
        now,
        &mut scratch,
    );
    assert_eq!(ranked.len(), 1);
    assert_eq!(ranked[0].class, MatchClass::Exact);
}

#[test]
fn prepared_root_and_step_parity_with_random_new_behaviors() {
    let labels = [
        "April Invoice",
        "Invoice April",
        "Visual Studio Code",
        "GitHub Desktop",
        "Spotify",
        "C++",
        ".env",
        "v1.2",
        "Discord",
        "Discord Cleaner",
        "Project Notes",
        "Notes Project",
        "Spotfire",
        "125 * 1.2",
        "150",
    ];
    let queries = [
        "invoice april",
        "april inv",
        "vsc",
        "vs code",
        "gh",
        "spotfiy",
        "spotfie",
        "c++",
        ".env",
        "v1.2",
        "discord",
        "project notes",
        "125 * 1.2",
        "d",
    ];
    let mut rng = Rng(0x1234_5678_9ABC_DEF0);
    let mut records = Vec::new();
    for index in 0..120 {
        let label = labels[rng.range(labels.len())];
        let sublabel = if rng.range(3) == 0 {
            Some("Tools and utilities")
        } else {
            None
        };
        let search_text = if rng.range(2) == 0 {
            Some(format!("{label} keyword alpha beta"))
        } else {
            None
        };
        let source = match rng.range(7) {
            0 => Some(SearchSource::Script),
            1 => Some(SearchSource::App),
            2 => Some(SearchSource::Note),
            3 => Some(SearchSource::Calculator),
            _ => None,
        };
        records.push(rec(
            &format!("r{index}"),
            label,
            sublabel,
            search_text.as_deref(),
            source,
        ));
    }
    let mut overrides = Overrides::new();
    for record in &records {
        if rng.range(5) == 0 {
            let alias = match rng.range(3) {
                0 => "discord",
                1 => "catalog",
                _ => "april",
            };
            overrides.insert(
                record.id.clone(),
                CommandOverride {
                    alias: Some(alias.to_string()),
                    pinned: rng.range(4) == 0,
                    ..CommandOverride::default()
                },
            );
        }
    }
    let frecency = FrecencyStore::from_entries(
        records
            .iter()
            .enumerate()
            .filter(|(index, _)| index % 7 == 0)
            .map(|(_, record)| {
                (
                    record.id.clone(),
                    FrecencyEntry {
                        visit_count: 1.0 + rng.range(20) as f64,
                        last_visited_at: 1_700_000_000_000.0 - rng.range(60) as f64 * 86_400_000.0,
                    },
                )
            }),
    );
    let prepared_root: Vec<PreparedRootRecord> = records
        .iter()
        .map(|record| {
            let ov = overrides.get(&record.id);
            PreparedRootRecord::new(
                record,
                ov.and_then(|ov| ov.alias.as_deref()),
                ov.is_some_and(|ov| ov.pinned),
            )
        })
        .collect();
    let prepared_step: Vec<PreparedStepRecord> =
        records.iter().map(PreparedStepRecord::new).collect();
    let now = 1_700_000_000_000.0;
    let mut scratch = RankingScratch::default();
    for query in queries {
        let expected_root =
            ranking::build_query_results(&records, query, &overrides, &frecency, now);
        let actual_root = ranking::build_query_results_prepared(
            &prepared_root,
            &[],
            query,
            &frecency,
            now,
            &mut scratch,
        );
        assert_eq!(actual_root, expected_root, "root query {query:?}");
        let expected_step = ranking::rank_step_items(&records, query);
        let actual_step = ranking::rank_step_items_prepared(&prepared_step, query, &mut scratch);
        assert_eq!(actual_step, expected_step, "step query {query:?}");
    }
}

#[test]
fn classify_file_covers_exact_prefix_strong_secondary_typo_and_none() {
    assert_eq!(
        ranking::classify_file("report.pdf", "report.pdf", "C:/Users/me/report.pdf")
            .map(|(c, _)| c),
        Some(MatchClass::Exact)
    );
    assert_eq!(
        ranking::classify_file("report", "report.pdf", "C:/Users/me/report.pdf").map(|(c, _)| c),
        Some(MatchClass::Prefix)
    );
    assert_eq!(
        ranking::classify_file(
            "invoice april",
            "April Invoice.pdf",
            "C:/Notes/April Invoice.pdf"
        )
        .map(|(c, _)| c),
        Some(MatchClass::Strong)
    );
    assert_eq!(
        ranking::classify_file(
            "vsc",
            "Visual Studio Code.lnk",
            "C:/Apps/Visual Studio Code.lnk"
        )
        .map(|(c, _)| c),
        Some(MatchClass::Strong)
    );
    assert_eq!(
        ranking::classify_file(
            "documents",
            "report.pdf",
            "C:/Users/me/Documents/report.pdf"
        )
        .map(|(c, _)| c),
        Some(MatchClass::Secondary)
    );
    assert_eq!(
        ranking::classify_file("spotfiy", "Spotify.lnk", "C:/Apps/Spotify.lnk").map(|(c, _)| c),
        Some(MatchClass::Typo)
    );
    assert_eq!(
        ranking::classify_file("zzzz", "report.pdf", "C:/Users/me/report.pdf"),
        None
    );
    assert_eq!(
        ranking::classify_file("12346", "12345.txt", "C:/Users/me/12345.txt"),
        None
    );
    let (class, score) = ranking::classify_file(
        "invoice april",
        "April Invoice.pdf",
        "C:/Notes/April Invoice.pdf",
    )
    .unwrap();
    assert_eq!(class, MatchClass::Strong);
    assert!(score > 0.0);
}

#[test]
fn file_extension_and_identifier_ranking_prefers_exact_word() {
    let items = vec![
        rec(
            "taxes",
            "Taxes 2025.xlsx",
            Some("C:/Users/demo/Desktop/Taxes 2025.xlsx"),
            None,
            Some(SearchSource::File),
        ),
        rec(
            "budget",
            "Budget Q4.xlsx",
            Some("C:/Users/demo/Documents/Finance/Budget Q4.xlsx"),
            None,
            Some(SearchSource::File),
        ),
        rec(
            "img",
            "IMG_04722.jpg",
            Some("C:/Users/demo/Pictures/IMG_04722.jpg"),
            None,
            Some(SearchSource::File),
        ),
        rec(
            "invoice",
            "invoice 0472.pdf",
            Some("C:/Users/demo/Documents/Invoices/invoice 0472.pdf"),
            None,
            Some(SearchSource::File),
        ),
    ];
    let ranked = ranking::rank_global_file_items(&items, ".xlsx");
    assert_eq!(ranked[0].index, 1, "ranked={ranked:?}");
    let ranked = ranking::rank_global_file_items(&items, "0472");
    assert_eq!(ranked[0].index, 3, "ranked={ranked:?}");
}

#[test]
fn charset_prefilter_never_rejects_valid_token_initials_typo_or_unicode_matches() {
    let records = vec![
        rec("steam", "Steam", None, None, Some(SearchSource::App)),
        rec(
            "power-toys",
            "PowerToys",
            None,
            None,
            Some(SearchSource::App),
        ),
        rec("cpp", "C++", None, None, Some(SearchSource::App)),
        rec("env", "Project .env", None, None, Some(SearchSource::Note)),
        rec(
            "version",
            "Project v1.2",
            None,
            None,
            Some(SearchSource::Note),
        ),
        rec(
            "vsc",
            "Visual Studio Code",
            None,
            None,
            Some(SearchSource::App),
        ),
        rec("gh", "GitHub Desktop", None, None, Some(SearchSource::App)),
        rec(
            "april",
            "April Invoice",
            None,
            None,
            Some(SearchSource::Note),
        ),
        rec("cafe", "Café", None, None, Some(SearchSource::App)),
        rec(
            "keyword",
            "Command Center",
            None,
            Some("Command Center keyword alpha"),
            Some(SearchSource::Builtin),
        ),
        rec("emoji", "😀 Test", None, None, Some(SearchSource::Builtin)),
    ];
    let prepared: Vec<PreparedRootRecord> = records
        .iter()
        .map(PreparedRootRecord::from_record)
        .collect();
    let frecency = FrecencyStore::new();
    let now = 1_700_000_000_000.0;
    let mut scratch = RankingScratch::default();
    let cases: &[(&str, &str, MatchClass)] = &[
        // Substitution typo: the query letter 'n' is absent from "Steam".
        ("stean", "steam", MatchClass::Typo),
        ("spotfiy", "steam", MatchClass::Typo),
        // Apps named by consecutive words count as prefix matches.
        ("power-toys", "power-toys", MatchClass::Prefix),
        ("power toys", "power-toys", MatchClass::Prefix),
        ("power_toys", "power-toys", MatchClass::Prefix),
        ("C++", "cpp", MatchClass::Exact),
        (".env", "env", MatchClass::Strong),
        ("v1.2", "version", MatchClass::Strong),
        ("vsc", "vsc", MatchClass::Prefix),
        ("gh", "gh", MatchClass::Prefix),
        ("invoice april", "april", MatchClass::Strong),
        ("café", "cafe", MatchClass::Exact),
        ("cafe", "cafe", MatchClass::Prefix),
        ("alpha", "keyword", MatchClass::Secondary),
        ("😀", "emoji", MatchClass::Prefix),
    ];
    for &(query, expected_id, expected_class) in cases {
        if query == "spotfiy" {
            // "Spotify" is not in this fixture; just ensure no false positive.
            let actual = ranking::build_query_results_prepared(
                &prepared,
                &[],
                query,
                &frecency,
                now,
                &mut scratch,
            );
            assert!(actual.is_empty(), "query {query:?}: {actual:?}");
            continue;
        }
        let actual = ranking::build_query_results_prepared(
            &prepared,
            &[],
            query,
            &frecency,
            now,
            &mut scratch,
        );
        let found = actual
            .iter()
            .find(|matched| records[matched.index].id == expected_id)
            .unwrap_or_else(|| panic!("query {query:?} missing {expected_id}: {actual:?}"));
        assert_eq!(found.class, expected_class, "query {query:?}");
    }
}

#[test]
fn apps_match_by_later_word_or_initials_like_a_prefix() {
    let app = Some(SearchSource::App);
    let script = Some(SearchSource::Script);
    let records = [
        rec("excel", "Microsoft Excel", None, None, app),
        rec("excel-script", "Excel Merge Sheets", None, None, script),
        rec("vscode", "Visual Studio Code", None, None, app),
        rec("vs-script", "VS Code Sync", None, None, script),
        rec("vlc", "VLC media player", None, None, app),
        rec("play", "Play Music", None, None, script),
        rec("word-script", "Export Microsoft Data", None, None, script),
    ];
    let prepared: Vec<PreparedRootRecord> = records
        .iter()
        .map(PreparedRootRecord::from_record)
        .collect();
    let rank = |query: &str| {
        ranking::build_query_results_prepared(
            &prepared,
            &[],
            query,
            &FrecencyStore::new(),
            0.0,
            &mut RankingScratch::default(),
        )
    };
    let first = |query: &str| records[rank(query)[0].index].id.clone();
    assert_eq!(first("excel"), "excel");
    assert_eq!(first("vs"), "vscode");
    assert_eq!(first("vs code"), "vscode");
    // A word deep inside an app name does not beat a real label prefix.
    assert_eq!(first("pl"), "play");
    let class_of = |query: &str, id: &str| {
        rank(query)
            .iter()
            .find(|matched| records[matched.index].id == id)
            .map(|matched| matched.class)
    };
    // Only apps are promoted, and only for consecutive words.
    assert_eq!(
        class_of("microsoft", "word-script"),
        Some(MatchClass::Strong)
    );
    assert_eq!(class_of("code visual", "vscode"), Some(MatchClass::Strong));
}

#[test]
fn mixed_label_and_secondary_field_tokens_match_under_union_mask() {
    let mut overrides = Overrides::new();
    overrides.insert(
        "alpha-zulu".into(),
        CommandOverride {
            alias: Some("zulu".into()),
            ..CommandOverride::default()
        },
    );
    let records = [
        rec("alpha-zephyr", "Alpha", Some("Zephyr"), None, None),
        rec("alpha-zulu", "Alpha", None, None, None),
        rec("alpha-none", "Alpha", None, None, None),
    ];
    let prepared: Vec<PreparedRootRecord> = records
        .iter()
        .map(|record| {
            let ov = overrides.get(&record.id);
            PreparedRootRecord::new(
                record,
                ov.and_then(|ov| ov.alias.as_deref()),
                ov.is_some_and(|ov| ov.pinned),
            )
        })
        .collect();
    let frecency = FrecencyStore::new();
    let mut scratch = RankingScratch::default();
    let rank = |query: &str, scratch: &mut RankingScratch| {
        ranking::build_query_results_prepared(&prepared, &[], query, &frecency, 0.0, scratch)
    };

    let ranked = rank("alpha zephyr", &mut scratch);
    let found = ranked
        .iter()
        .find(|matched| matched.index == 0)
        .unwrap_or_else(|| panic!("missing label+sublabel match: {ranked:?}"));
    assert_eq!(found.class, MatchClass::Secondary);
    assert!(found.score > 0.0);
    assert!(
        ranked
            .iter()
            .all(|matched| matched.index != 1 && matched.index != 2)
    );

    let ranked = rank("alpha zulu", &mut scratch);
    let found = ranked
        .iter()
        .find(|matched| matched.index == 1)
        .unwrap_or_else(|| panic!("missing label+alias match: {ranked:?}"));
    assert_eq!(found.class, MatchClass::Secondary);
    assert!(found.score > 0.0);
    assert!(
        ranked
            .iter()
            .all(|matched| matched.index != 0 && matched.index != 2)
    );
}

#[test]
fn typo_pass_allows_one_edit_for_the_whole_query() {
    let records = [rec(
        "spotify-music",
        "Spotify Music",
        None,
        None,
        Some(SearchSource::App),
    )];
    let prepared: Vec<PreparedRootRecord> = records
        .iter()
        .map(PreparedRootRecord::from_record)
        .collect();
    let frecency = FrecencyStore::new();
    let mut scratch = RankingScratch::default();
    let rank = |query: &str, scratch: &mut RankingScratch| {
        ranking::build_query_results_prepared(&prepared, &[], query, &frecency, 0.0, scratch)
    };
    assert!(
        rank("spotfiy musci", &mut scratch).is_empty(),
        "two edited tokens must exceed the whole-query one-edit budget"
    );
    for query in ["spotfiy music", "spotify musci"] {
        let ranked = rank(query, &mut scratch);
        assert_eq!(ranked.len(), 1, "query {query:?}: {ranked:?}");
        assert_eq!(ranked[0].class, MatchClass::Typo, "query {query:?}");
    }
}

#[test]
fn long_note_matches_words_and_prefixes_but_not_midword_substrings() {
    let filler = "lorem ipsum dolor sit amet ".repeat(80);
    let long_text = format!("{filler}quasar distinct word at the end");
    assert!(long_text.chars().count() > 1_024);
    let records = [
        rec(
            "long-note",
            "Meeting Notes",
            None,
            Some(long_text.as_str()),
            Some(SearchSource::Note),
        ),
        rec(
            "short-note",
            "Short Notes",
            None,
            Some("quasar details"),
            Some(SearchSource::Note),
        ),
    ];
    let prepared: Vec<PreparedRootRecord> = records
        .iter()
        .map(PreparedRootRecord::from_record)
        .collect();
    let frecency = FrecencyStore::new();
    let now = 1_700_000_000_000.0;
    let mut scratch = RankingScratch::default();
    let rank = |query: &str, scratch: &mut RankingScratch| {
        ranking::build_query_results_prepared(&prepared, &[], query, &frecency, now, scratch)
    };

    for query in ["quasar", "quas"] {
        let ranked = rank(query, &mut scratch);
        let long = ranked
            .iter()
            .find(|matched| matched.index == 0)
            .unwrap_or_else(|| panic!("query {query:?} missing long note: {ranked:?}"));
        assert_eq!(long.class, MatchClass::Secondary, "query {query:?}");
        assert!(long.score > 0.0, "query {query:?}");
        let short = ranked
            .iter()
            .find(|matched| matched.index == 1)
            .unwrap_or_else(|| panic!("query {query:?} missing short note: {ranked:?}"));
        assert_eq!(short.class, MatchClass::Secondary, "query {query:?}");
        assert!(
            short.score > long.score,
            "query {query:?}: short score {} must beat long score {}",
            short.score,
            long.score
        );
    }

    for query in ["uasa", "asar", "qua", "quartz"] {
        let ranked = rank(query, &mut scratch);
        assert!(
            ranked.iter().all(|matched| matched.index != 0),
            "query {query:?} must not match long note: {ranked:?}"
        );
    }
    // A note that repeats a word is about it; repetition must not hide it.
    assert!(
        rank("lorem", &mut scratch)
            .iter()
            .any(|matched| matched.index == 0)
    );
}

#[test]
fn file_classifier_matches_classify_file_across_queries_and_candidates() {
    let candidates = &[
        ("report.pdf", "C:/Users/me/report.pdf"),
        ("report.pdf", ""),
        ("invoice april.pdf", "C:/Notes/April Invoice.pdf"),
        ("Visual Studio Code.lnk", "C:/Apps/Visual Studio Code.lnk"),
        ("Spotify.lnk", "C:/Apps/Spotify.lnk"),
    ];
    for query in [
        "",
        "   ",
        "a",
        "report.pdf",
        "report",
        "invoice april",
        "vsc",
        "documents",
        "spotfiy",
        "zzzz",
        "12346",
        "quasar",
    ] {
        let mut classifier = ranking::FileClassifier::new(query);
        for (index, &(name, path)) in candidates.iter().enumerate() {
            let actual = classifier.classify(name, path);
            let expected = ranking::classify_file(query, name, path);
            match (actual, expected) {
                (None, None) => {}
                (Some((actual_class, actual_score)), Some((expected_class, expected_score))) => {
                    assert_eq!(
                        actual_class, expected_class,
                        "query {query:?} candidate {index}"
                    );
                    assert_eq!(
                        actual_score.to_bits(),
                        expected_score.to_bits(),
                        "query {query:?} candidate {index}"
                    );
                }
                _ => panic!("query {query:?} candidate {index}: {actual:?} vs {expected:?}"),
            }
        }
        // Repeating the batch with the reused classifier stays deterministic.
        for &(name, path) in candidates {
            assert_eq!(
                classifier
                    .classify(name, path)
                    .map(|(c, s)| (c, s.to_bits())),
                classifier
                    .classify(name, path)
                    .map(|(c, s)| (c, s.to_bits())),
                "query {query:?}"
            );
        }
    }
}

#[test]
fn can_narrow_ranked_query_rejects_separator_and_composite_additions() {
    let records = [
        rec("xabc", "X A Bcd", None, None, Some(SearchSource::Note)),
        rec("alpha", "Alpha", None, None, Some(SearchSource::Note)),
        rec("foo", "Foo-VS Code", None, None, Some(SearchSource::App)),
    ];
    let prepared: Vec<PreparedRootRecord> = records
        .iter()
        .map(PreparedRootRecord::from_record)
        .collect();
    let frecency = FrecencyStore::new();
    let mut scratch = RankingScratch::default();
    let rank = |query: &str, scratch: &mut RankingScratch| {
        ranking::build_query_results_prepared(&prepared, &[], query, &frecency, 0.0, scratch)
    };

    assert!(rank("x-abc", &mut scratch).is_empty());
    let next = rank("x-abcd", &mut scratch);
    let composite = next
        .iter()
        .find(|matched| matched.index == 0)
        .unwrap_or_else(|| panic!("missing composite match: {next:?}"));
    assert_eq!(composite.class, MatchClass::Strong);
    assert!(!ranking::can_narrow_ranked_query("x-abc", "x-abcd"));

    assert!(rank("//", &mut scratch).is_empty());
    let next = rank("//a", &mut scratch);
    let slash = next
        .iter()
        .find(|matched| matched.index == 1)
        .unwrap_or_else(|| panic!("missing slash match: {next:?}"));
    assert_eq!(slash.class, MatchClass::Strong);
    assert!(!ranking::can_narrow_ranked_query("//", "//a"));

    assert!(
        rank("foo vsc", &mut scratch)
            .iter()
            .all(|matched| matched.index != 2)
    );
    let next = rank("foo vscode", &mut scratch);
    let spaced = next
        .iter()
        .find(|matched| matched.index == 2)
        .unwrap_or_else(|| panic!("missing spaced composite match: {next:?}"));
    assert_eq!(spaced.class, MatchClass::Strong);
    assert!(!ranking::can_narrow_ranked_query("foo vsc", "foo vscode"));

    assert!(ranking::can_narrow_ranked_query("sc", "scr"));
    assert!(!ranking::can_narrow_ranked_query("pro", "proj"));
    assert!(!ranking::can_narrow_ranked_query("pr0", "pr0j"));
}

#[test]
fn can_narrow_ranked_query_rejects_tool_expression_transition() {
    let mut long_text = "pad ".repeat(300);
    long_text.push_str("ab1 result");
    assert!(long_text.chars().count() > 1_024);
    let records = [rec(
        "calc",
        "150",
        Some("Copy result"),
        Some(long_text.as_str()),
        Some(SearchSource::Calculator),
    )];
    let prepared: Vec<PreparedRootRecord> = records
        .iter()
        .map(PreparedRootRecord::from_record)
        .collect();
    let frecency = FrecencyStore::new();
    let mut scratch = RankingScratch::default();
    let rank = |query: &str, scratch: &mut RankingScratch| {
        ranking::build_query_results_prepared(&prepared, &[], query, &frecency, 0.0, scratch)
    };
    assert!(rank("ab", &mut scratch).is_empty());
    let next = rank("ab1", &mut scratch);
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].class, MatchClass::Exact);
    assert!(
        !ranking::can_narrow_ranked_query("ab", "ab1"),
        "entering tool-expression territory must not reuse the empty previous subset"
    );
}

#[test]
fn dotted_capital_i_folding_is_symmetric() {
    let records = [
        rec("ascii", "Istanbul", None, None, Some(SearchSource::App)),
        rec("unicode", "İstanbul", None, None, Some(SearchSource::App)),
    ];
    let prepared: Vec<PreparedRootRecord> = records
        .iter()
        .map(PreparedRootRecord::from_record)
        .collect();
    let frecency = FrecencyStore::new();
    let mut scratch = RankingScratch::default();
    let rank = |query: &str, scratch: &mut RankingScratch| {
        ranking::build_query_results_prepared(&prepared, &[], query, &frecency, 0.0, scratch)
    };
    let class_of = |query: &str, scratch: &mut RankingScratch, index: usize| {
        rank(query, scratch)
            .into_iter()
            .find(|matched| matched.index == index)
            .map(|matched| matched.class)
    };
    assert_eq!(
        class_of("istanbul", &mut scratch, 1),
        Some(MatchClass::Prefix)
    );
    assert_eq!(
        class_of("İstanbul", &mut scratch, 0),
        Some(MatchClass::Prefix),
        "İstanbul query must fold against ASCII Istanbul"
    );
    assert_eq!(
        class_of("İstanbul", &mut scratch, 1),
        Some(MatchClass::Exact)
    );
}

#[test]
fn bookmark_url_scheme_noise_ignored_for_matching() {
    let records = [
        rec(
            "bookmark",
            "Example",
            Some("Chrome · https://www.example.com/docs"),
            Some(
                "Example Chrome · https://www.example.com/docs Example https://www.example.com/docs Chrome",
            ),
            Some(SearchSource::Bookmark),
        ),
        rec(
            "https-label",
            "HTTPS Everywhere",
            None,
            None,
            Some(SearchSource::App),
        ),
    ];
    let prepared: Vec<PreparedRootRecord> = records
        .iter()
        .map(PreparedRootRecord::from_record)
        .collect();
    let frecency = FrecencyStore::new();
    let mut scratch = RankingScratch::default();
    let rank = |query: &str, scratch: &mut RankingScratch| {
        ranking::build_query_results_prepared(&prepared, &[], query, &frecency, 0.0, scratch)
    };
    let matches = |query: &str, scratch: &mut RankingScratch, index: usize| {
        rank(query, scratch)
            .iter()
            .any(|matched| matched.index == index)
    };
    for query in ["ht", "https", "www"] {
        assert!(
            !matches(query, &mut scratch, 0),
            "query {query:?} must not match the bookmark through its URL: {:?}",
            rank(query, &mut scratch)
        );
    }
    for query in [
        "example.com",
        "docs",
        "https://www.example.com/docs",
        "https://example.com/docs",
        "HTTP://WWW.EXAMPLE.COM/DOCS",
    ] {
        assert!(
            matches(query, &mut scratch, 0),
            "query {query:?} should find the bookmark: {:?}",
            rank(query, &mut scratch)
        );
    }
    assert!(
        matches("https", &mut scratch, 1),
        "a label containing https must still match"
    );
}

#[test]
fn narrowing_typing_pasted_url_matches_full_at_every_step() {
    let records = [
        rec(
            "bookmark",
            "Example",
            Some("Chrome · https://www.example.com/docs"),
            Some("Example Chrome · https://www.example.com/docs Chrome"),
            Some(SearchSource::Bookmark),
        ),
        rec(
            "https-label",
            "HTTPS Everywhere",
            None,
            None,
            Some(SearchSource::App),
        ),
    ];
    let prepared: Vec<PreparedRootRecord> = records
        .iter()
        .map(PreparedRootRecord::from_record)
        .collect();
    let frecency = FrecencyStore::new();
    let mut scratch = RankingScratch::default();
    let steps = [
        "h",
        "ht",
        "htt",
        "http",
        "https",
        "https:",
        "https:/",
        "https://",
        "https://e",
        "https://ex",
        "https://exa",
        "https://exam",
        "https://examp",
        "https://exampl",
        "https://example",
        "https://example.",
        "https://example.c",
        "https://example.co",
        "https://example.com",
    ];
    let mut previous = "";
    let mut previous_results: Vec<RankedMatch> = Vec::new();
    for &query in &steps {
        let full = ranking::build_query_results_prepared(
            &prepared,
            &[],
            query,
            &frecency,
            0.0,
            &mut scratch,
        );
        if !previous.is_empty() && ranking::can_narrow_ranked_query(previous, query) {
            let mut candidates: Vec<usize> = previous_results
                .iter()
                .map(|matched| matched.index)
                .collect();
            candidates.sort_unstable();
            let subset = ranking::build_query_results_prepared_subset(
                &prepared,
                &[],
                &candidates,
                query,
                &frecency,
                0.0,
                &mut scratch,
            );
            assert_eq!(
                subset, full,
                "narrowed subset diverged for {previous:?} -> {query:?}"
            );
        }
        previous = query;
        previous_results = full;
    }
    let full = ranking::build_query_results_prepared(
        &prepared,
        &[],
        "https://example.com",
        &frecency,
        0.0,
        &mut scratch,
    );
    assert!(
        full.iter().any(|matched| matched.index == 0),
        "pasted URL should find the bookmark: {full:?}"
    );
}

#[test]
fn can_narrow_ranked_query_property_matches_prepared_subset() {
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
        rec("alpha", "Alpha", None, None, Some(SearchSource::App)),
        rec("foo", "Foo-VS Code", None, None, Some(SearchSource::App)),
    ];
    for index in 0..30 {
        records.push(rec(
            &format!("n{index}"),
            &format!("Note {index} alpha beta"),
            Some("project notes"),
            None,
            Some(SearchSource::Note),
        ));
    }
    let frecency = FrecencyStore::new();
    let now = 1_700_000_000_000.0;
    let prepared: Vec<PreparedRootRecord> = records
        .iter()
        .map(PreparedRootRecord::from_record)
        .collect();
    let sequences: &[&[&str]] = &[
        &["", "s", "sc", "scr", "scri", "scrip", "script"],
        &["sc", "scr", "scra", "scrap"],
        &["sp", "spo", "spot", "spotf", "spotfi", "spotfiy"],
        &["in", "inv", "invo", "invoi", "invoic", "invoice"],
        &["no", "not", "note", "note ", "note 1", "note 12"],
        &["a", "ap", "apr", "apri", "april"],
        &["c", "ca", "cal", "calc", "calcul"],
        &["12", "123", "1234", "12345"],
        &["di", "dis", "disc", "disco", "discord"],
        &["sp", "spo", "spou", "spous"],
        &["x-ab", "x-abc", "x-abcd"],
        &["/", "//", "//a"],
        &["foo", "foo v", "foo vsc", "foo vscode"],
    ];
    let mut scratch = RankingScratch::default();
    let mut true_pairs = 0usize;
    for sequence in sequences {
        let mut previous = "";
        let mut previous_results: Vec<RankedMatch> = Vec::new();
        for &query in *sequence {
            let full = ranking::build_query_results_prepared(
                &prepared,
                &[],
                query,
                &frecency,
                now,
                &mut scratch,
            );
            if !previous.is_empty() && ranking::can_narrow_ranked_query(previous, query) {
                true_pairs += 1;
                let mut candidates: Vec<usize> = previous_results
                    .iter()
                    .map(|matched| matched.index)
                    .collect();
                candidates.sort_unstable();
                let subset = ranking::build_query_results_prepared_subset(
                    &prepared,
                    &[],
                    &candidates,
                    query,
                    &frecency,
                    now,
                    &mut scratch,
                );
                assert_eq!(subset, full, "subset mismatch {previous:?} -> {query:?}");
            }
            previous_results = full;
            previous = query;
        }
    }
    assert!(true_pairs > 0, "expected narrowable prefix pairs");
    assert!(!ranking::can_narrow_ranked_query("invoice", "invoice "));
    assert!(!ranking::can_narrow_ranked_query("april", "april i"));
    assert!(!ranking::can_narrow_ranked_query("vsc", "vsco"));
    assert!(!ranking::can_narrow_ranked_query("scri", "script"));
    assert!(ranking::can_narrow_ranked_query("sc", "scr"));
}

#[test]
fn can_narrow_ranked_query_random_punctuation_camelcase_aliases_apps() {
    let mut rng = Rng(0x5EED_1234_ABCD_0987);
    let label_parts = [
        "Alpha",
        "Beta",
        "PowerToys",
        "CamelCase",
        "VS",
        "Code",
        "X",
        "A",
        "Bcd",
        "Foo-VS",
        "GitHub",
        "Café",
        "v1.2",
        "C++",
        "Project_Plan",
        "Spotify",
        "Music",
    ];
    let field_parts = ["alpha", "beta", "zephyr", "project", "notes", "vsc", "code"];
    let joiners = [" ", "-", "_", ".", "/", "\\", ""];
    let aliases = [
        "alpha",
        "zephyr",
        "vsc",
        "catalog",
        "dc",
        "power-toys",
        "x-a",
    ];
    let sources = [
        Some(SearchSource::App),
        Some(SearchSource::Script),
        Some(SearchSource::Builtin),
        Some(SearchSource::Note),
        Some(SearchSource::File),
        Some(SearchSource::Calculator),
        None,
    ];
    let mut records = Vec::new();
    let mut overrides = Overrides::new();
    for index in 0..120 {
        let mut label = String::new();
        let part_count = 1 + rng.range(3);
        for part in 0..part_count {
            if part > 0 {
                label.push_str(joiners[rng.range(joiners.len())]);
            }
            label.push_str(label_parts[rng.range(label_parts.len())]);
        }
        let sublabel = if rng.range(2) == 0 {
            Some(format!(
                "{}{}{}",
                field_parts[rng.range(field_parts.len())],
                joiners[rng.range(joiners.len())],
                field_parts[rng.range(field_parts.len())]
            ))
        } else {
            None
        };
        let search_text = if rng.range(2) == 0 {
            let filler = if rng.range(25) == 0 {
                "filler ".repeat(190)
            } else {
                String::new()
            };
            Some(format!(
                "{filler}{}{}{}",
                field_parts[rng.range(field_parts.len())],
                joiners[rng.range(joiners.len())],
                field_parts[rng.range(field_parts.len())]
            ))
        } else {
            None
        };
        let source = sources[rng.range(sources.len())];
        let id = format!("r{index}");
        if rng.range(4) == 0 {
            overrides.insert(
                id.clone(),
                CommandOverride {
                    alias: Some(aliases[rng.range(aliases.len())].to_string()),
                    pinned: rng.range(5) == 0,
                    ..CommandOverride::default()
                },
            );
        }
        records.push(rec(
            &id,
            &label,
            sublabel.as_deref(),
            search_text.as_deref(),
            source,
        ));
    }
    let prepared: Vec<PreparedRootRecord> = records
        .iter()
        .map(|record| {
            let ov = overrides.get(&record.id);
            PreparedRootRecord::new(
                record,
                ov.and_then(|ov| ov.alias.as_deref()),
                ov.is_some_and(|ov| ov.pinned),
            )
        })
        .collect();
    let frecency = FrecencyStore::new();
    let now = 1_700_000_000_000.0;
    let seeds = [
        "alpha",
        "alpha beta",
        "power-toys",
        "power_toys",
        "powertoys",
        "vsc",
        "vs code",
        "x-a",
        "x-ab",
        "foo-vs",
        "foo vsc",
        "spotfiy",
        "music",
        "cafe",
        "café",
        "project_plan",
        "//",
        "/",
        "x",
        "ab",
        "abc",
        "abcd",
        "12",
        "123",
    ];
    let append = [
        "a", "b", "c", "d", "e", "f", "o", "s", "t", "y", "A", "S", "0", "1", "-", "_", "/", "\\",
        ".", " ",
    ];
    let mut scratch = RankingScratch::default();
    let mut checked = 0usize;
    for step in 0..320 {
        let mut previous = seeds[rng.range(seeds.len())].to_string();
        for _ in 0..rng.range(4) {
            previous.push_str(append[rng.range(append.len())]);
        }
        let mut next = previous.clone();
        let added = 1 + rng.range(3);
        for _ in 0..added {
            next.push_str(append[rng.range(append.len())]);
        }
        let previous_full = ranking::build_query_results_prepared(
            &prepared,
            &[],
            &previous,
            &frecency,
            now,
            &mut scratch,
        );
        let next_full = ranking::build_query_results_prepared(
            &prepared,
            &[],
            &next,
            &frecency,
            now,
            &mut scratch,
        );
        if ranking::can_narrow_ranked_query(&previous, &next) {
            checked += 1;
            let mut candidates: Vec<usize> =
                previous_full.iter().map(|matched| matched.index).collect();
            candidates.sort_unstable();
            let subset = ranking::build_query_results_prepared_subset(
                &prepared,
                &[],
                &candidates,
                &next,
                &frecency,
                now,
                &mut scratch,
            );
            assert_eq!(
                subset, next_full,
                "step {step}: subset mismatch {previous:?} -> {next:?}"
            );
        }
    }
    assert!(checked > 0, "expected narrowable random prefix pairs");
    assert!(!ranking::can_narrow_ranked_query("x-abc", "x-abcd"));
    assert!(!ranking::can_narrow_ranked_query("//", "//a"));
    assert!(!ranking::can_narrow_ranked_query("foo vsc", "foo vscode"));
    assert!(!ranking::can_narrow_ranked_query("pro", "proj"));
    assert!(ranking::can_narrow_ranked_query("sc", "scr"));
}
