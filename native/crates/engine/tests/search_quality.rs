//! Independent search-quality corpus and evaluation harness.
//!
//! This integration test owns only fixtures and measurement code. It does not
//! alter production ranking, retrieval or orchestration behavior. The quality
//! report drives the production `commandeer_engine::Engine` over synthetic
//! `HostServices` (catalog, overrides, frecency, calculator/currency/time,
//! bookmarks, processes, notes, quicklinks and indexed files), and separately
//! probes the low-level file retrieval path (`FileIndex` +
//! `rank_global_file_items`).

#[path = "search_quality/eval.rs"]
mod eval;
#[path = "search_quality/fixtures.rs"]
mod fixtures;
#[path = "search_quality/world.rs"]
mod world;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use commandeer_core::ranking::FrecencyStore;
use commandeer_providers::{
    APPS_PROVIDER, BOOKMARKS_PROVIDER, FeatureFlags, ProviderBucket, app_commands,
    bookmark_commands, build_root_catalog,
};

use eval::{
    Summary, evaluate_case_set, latency_queries, measure_latency, print_report,
    probe_file_retrieval,
};
use fixtures::{Corpus, Fixtures, load_fixtures};
use world::{EngineSession, World, build_file_index};

fn validate_case_set(name: &str, cases: &[fixtures::Case]) {
    assert!(!cases.is_empty(), "{name} must contain cases");
    let mut seen = HashSet::new();
    for case in cases {
        assert!(!case.query.is_empty(), "{name}: empty query");
        assert!(
            !case.intent.is_empty(),
            "{name}: {} missing intent",
            case.query
        );
        assert!(
            seen.insert(case.query.clone()),
            "{name}: duplicate query {:?}",
            case.query
        );
        if let Some(expect) = &case.expect_first {
            assert!(
                !expect.is_empty(),
                "{name}: empty expect_first for {:?}",
                case.query
            );
        }
    }
}

#[test]
fn fixtures_load_and_validate() {
    let fixtures: Fixtures = load_fixtures();
    let corpus = &fixtures.corpus;

    assert!(
        corpus.apps.len() >= 150,
        "expected ~150 apps, got {}",
        corpus.apps.len()
    );
    assert!(
        corpus.scripts.len() >= 30,
        "expected ~30 scripts, got {}",
        corpus.scripts.len()
    );
    assert!(
        corpus.notes.len() >= 8,
        "expected notes, got {}",
        corpus.notes.len()
    );
    let bookmark_total = corpus.bookmarks.len() + corpus.bookmark_filler.count;
    assert!(
        bookmark_total >= 300 && bookmark_total <= 320,
        "expected ~300 bookmarks, got {bookmark_total}"
    );
    assert!(corpus.processes.len() >= 10, "expected synthetic processes");
    assert!(
        corpus.files.total_paths == 20_000,
        "expected 20k synthetic files"
    );
    assert!(
        corpus.files.budget_distractor_count > 500,
        "expected >500 budget distractors"
    );
    assert!(
        corpus
            .notes
            .iter()
            .any(|note| note.content.len() > 1_000 && note.content.contains("project"))
    );

    validate_case_set("tuning", &fixtures.tuning.cases);
    validate_case_set("holdout", &fixtures.holdout.cases);
    assert!(
        fixtures.tuning.cases.len() >= 100,
        "expected ~120 tuning cases"
    );
    assert!(
        fixtures.holdout.cases.len() >= 35,
        "expected ~40 holdout cases"
    );

    let tuning_queries: HashSet<&str> = fixtures
        .tuning
        .cases
        .iter()
        .map(|case| case.query.as_str())
        .collect();
    for case in &fixtures.holdout.cases {
        assert!(
            !tuning_queries.contains(case.query.as_str()),
            "holdout query overlaps tuning: {:?}",
            case.query
        );
    }

    let paths = corpus.file_paths();
    assert_eq!(paths.len(), 20_000);
    let unique: HashSet<&String> = paths.iter().collect();
    assert_eq!(unique.len(), 20_000, "synthetic file paths must be unique");
    for required in [
        "C:/Users/demo/Documents/Invoices/April Invoice.pdf",
        "C:/Users/demo/Documents/Finance/Budget Q4.xlsx",
        "C:/Users/demo/Documents/Reports/report.pdf",
        "C:/Users/demo/Downloads/report.pdf",
        "C:/Users/demo/Documents/Invoices/invoice 0472.pdf",
        "C:/Users/demo/Documents/Invoices/invoice 0473.pdf",
    ] {
        assert!(
            unique.contains(&required.to_string()),
            "missing special file {required}"
        );
    }
    let budget_distractors = paths
        .iter()
        .filter(|path| {
            let lower = path.to_lowercase();
            lower.contains("budget") && !lower.contains("q4")
        })
        .count();
    assert!(
        budget_distractors >= 500,
        "expected >500 budget distractors, got {budget_distractors}"
    );
}

#[test]
fn fixture_targets_resolve_in_production_catalog() {
    let fixtures = load_fixtures();
    let corpus = &fixtures.corpus;
    let commands = corpus.reference_catalog(0);
    assert!(
        commands.len() > 500,
        "unexpectedly small synthetic catalog: {}",
        commands.len()
    );

    let overrides = corpus.overrides(&commands);
    assert_eq!(overrides.len(), 8, "expected 7 aliases + 1 pin");
    assert!(
        overrides
            .values()
            .any(|ov| ov.alias.as_deref() == Some("dc"))
    );
    assert!(overrides.values().any(|ov| ov.pinned == Some(true)));

    let frecency_entries = corpus.frecency_entries(&commands);
    assert_eq!(frecency_entries.len(), corpus.frecency.len());
    let frecency = FrecencyStore::from_entries(frecency_entries);
    assert!(
        frecency.bonus(
            &Corpus::resolve_target(&commands, &None, &Some("Discord".into())),
            corpus.clock_ms as f64
        ) > 0.0
    );

    // Key production built-ins exist in the assembled catalog.
    for id in [
        "builtin:screenshot",
        "builtin:calculator",
        "builtin:timezones",
        "builtin:kill-process",
        "clipboard:history",
        "system:restart",
        "system:shutdown",
        "system:empty-trash",
        "volume:mixer",
    ] {
        assert!(
            commands.iter().any(|command| command.id == id),
            "missing production builtin {id}"
        );
    }
    assert!(
        commands
            .iter()
            .any(|command| command.id == "builtin:settings")
    );
    assert!(commands.iter().any(|command| command.id == "note:n2"));
    assert!(
        commands
            .iter()
            .any(|command| command.id == "quicklink:ql-docs")
    );

    // `build_root_catalog` is the same production assembler used by the engine.
    let apps = app_commands(&corpus.app_infos(0), &[]);
    let bookmarks = bookmark_commands(&corpus.bookmark_records());
    let external = vec![
        ProviderBucket::new(APPS_PROVIDER, apps),
        ProviderBucket::new(BOOKMARKS_PROVIDER, bookmarks),
    ];
    let rebuilt = build_root_catalog(
        &corpus.script_infos(),
        &corpus.quicklinks(),
        &corpus.notes(),
        &FeatureFlags::default(),
        &external,
    )
    .unwrap();
    assert_eq!(rebuilt.len(), commands.len());
}

fn graph_corpus_metrics(
    corpus: &Corpus,
) -> (
    HashMap<String, commandeer_services::CommandOverride>,
    FrecencyStore,
) {
    let commands = corpus.reference_catalog(0);
    let overrides = corpus.overrides(&commands);
    let frecency = FrecencyStore::from_entries(corpus.frecency_entries(&commands));
    (overrides, frecency)
}

#[test]
#[ignore = "prints the full search-quality baseline report; run with --ignored --nocapture"]
fn search_quality_report() {
    let fixtures = load_fixtures();
    let corpus = &fixtures.corpus;
    let (overrides, frecency) = graph_corpus_metrics(corpus);
    let paths = Arc::new(corpus.file_paths());
    let index = build_file_index(&paths);

    let world = World::new(
        corpus,
        0,
        overrides.clone(),
        frecency.clone(),
        Arc::clone(&paths),
        &index,
    );
    let mut session = EngineSession::new(world.services());
    println!(
        "baseline catalog: {} commands (apps={}, scripts={}, notes={}, bookmarks={})",
        session.catalog_commands,
        corpus.apps.len(),
        corpus.scripts.len(),
        corpus.notes.len(),
        corpus.bookmarks.len() + corpus.bookmark_filler.count
    );

    let tuning_evals = evaluate_case_set(&mut session, &fixtures.tuning);
    let holdout_evals = evaluate_case_set(&mut session, &fixtures.holdout);
    let tuning_summary = Summary::from_evaluations(&tuning_evals);
    let holdout_summary = Summary::from_evaluations(&holdout_evals);
    drop(session);
    drop(world);

    let file_tuning = probe_file_retrieval(&fixtures.tuning, &index);
    let file_holdout = probe_file_retrieval(&fixtures.holdout, &index);

    let queries = latency_queries(&fixtures.tuning, &fixtures.holdout);
    let latency_5k = measure_latency(
        corpus, &overrides, &frecency, &paths, &index, 5_000, &queries,
    );
    let latency_20k = measure_latency(
        corpus, &overrides, &frecency, &paths, &index, 20_000, &queries,
    );

    print_report(
        corpus,
        &tuning_evals,
        &holdout_evals,
        &tuning_summary,
        &holdout_summary,
        &file_tuning,
        &file_holdout,
        &latency_5k,
        &latency_20k,
    );
}
