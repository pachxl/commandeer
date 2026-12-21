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
