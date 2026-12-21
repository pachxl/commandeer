//! Evaluation metrics, file-retrieval probe, latency benchmark and report
//! rendering for the search-quality harness.

use std::collections::HashMap;
use std::time::Instant;

use commandeer_core::ranking::FrecencyStore;
use commandeer_files::{FileIndex, FileSearchService, SearchLocations};
use commandeer_services::CommandOverride;

use super::fixtures::{Case, CaseSet, Corpus};
use super::world::{EngineSession, QueryOutcome, RowInfo, World, ranked_files};

pub fn row_matches(matcher: &str, row: &RowInfo) -> bool {
    row.id == matcher || row.label.eq_ignore_ascii_case(matcher)
}

fn any_row_matches(matchers: &[String], row: &RowInfo) -> bool {
    matchers.iter().any(|matcher| row_matches(matcher, row))
}

fn top(rows: &[RowInfo], count: usize) -> &[RowInfo] {
    &rows[..rows.len().min(count)]
}

#[derive(Clone, Debug)]
pub struct CaseEvaluation {
    pub case: Case,
    pub outcome: QueryOutcome,
    pub top1_ok: Option<bool>,
    pub top3_ok: Option<bool>,
    pub must_not_hits: usize,
    pub must_not_first_hits: usize,
    pub irrelevant_top5: usize,
    pub keys_to_stable: Option<usize>,
}

impl CaseEvaluation {
    pub fn is_failure(&self) -> bool {
        self.must_not_hits > 0
            || self.must_not_first_hits > 0
            || self.top1_ok == Some(false)
            || self.top3_ok == Some(false)
    }
}

fn evaluate_outcome(
    case: &Case,
    outcome: QueryOutcome,
    keys_to_stable: Option<usize>,
) -> CaseEvaluation {
    let first = outcome.rows.first();
    let first3 = top(&outcome.rows, 3);
    let first5 = top(&outcome.rows, 5);
    let expect = case.expect_first.as_deref();
    let top1_ok = expect.map(|target| first.is_some_and(|row| row_matches(target, row)));
    let top3_ok = expect.map(|target| {
        let mut targets = vec![target.to_string()];
        targets.extend(case.acceptable_top3.iter().cloned());
        first3.iter().any(|row| any_row_matches(&targets, row))
    });
    let must_not_hits = case
        .must_not_top5
        .iter()
        .filter(|matcher| first5.iter().any(|row| row_matches(matcher, row)))
        .count();
    let must_not_first_hits = case
        .must_not_first
        .iter()
        .filter(|matcher| first.is_some_and(|row| row_matches(matcher, row)))
        .count();
    let mut targets: Vec<String> = Vec::new();
    if let Some(expect) = expect {
        targets.push(expect.to_string());
    }
    targets.extend(case.acceptable_top3.iter().cloned());
    let irrelevant_top5 = first5
        .iter()
        .filter(|row| !any_row_matches(&targets, row))
        .count();
    CaseEvaluation {
        case: case.clone(),
        outcome,
        top1_ok,
        top3_ok,
        must_not_hits,
        must_not_first_hits,
        irrelevant_top5,
        keys_to_stable,
    }
}

fn prefixes(query: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for (index, ch) in query.char_indices() {
        let end = index + ch.len_utf8();
        out.push(&query[..end]);
    }
    out
}

fn keys_to_stable_winner(session: &mut EngineSession, case: &Case) -> Option<usize> {
    let expect = case.expect_first.as_deref()?;
    let mut state = session.new_state();
    let mut flags = Vec::new();
    for prefix in prefixes(&case.query) {
        let outcome = session.set_query(&mut state, prefix, 0);
        flags.push(
            outcome
                .rows
                .first()
                .is_some_and(|row| row_matches(expect, row)),
        );
    }
    for index in 0..flags.len() {
        if flags[index..].iter().all(|&flag| flag) {
            return Some(index + 1);
        }
    }
    None
}

pub fn evaluate_case_set(session: &mut EngineSession, set: &CaseSet) -> Vec<CaseEvaluation> {
    let mut results = Vec::with_capacity(set.cases.len());
    for case in &set.cases {
        let outcome = session.run_query(&case.query);
        let keys = if case.expect_first.is_some() {
            keys_to_stable_winner(session, case)
        } else {
            None
        };
        results.push(evaluate_outcome(case, outcome, keys));
    }
    results
}

fn median(sorted: &[f64]) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let mid = sorted.len() / 2;
    if sorted.len().is_multiple_of(2) {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    } else {
        sorted[mid]
    }
}

fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let index = ((sorted.len() - 1) as f64 * fraction).round() as usize;
    sorted[index.min(sorted.len() - 1)]
}

#[derive(Clone, Debug)]
pub struct Summary {
    pub cases: usize,
    pub accuracy_cases: usize,
    pub top1_hits: usize,
    pub top3_hits: usize,
    pub must_not_constrained_cases: usize,
    pub must_not_items: usize,
    pub must_not_hits: usize,
    pub must_not_first_hits: usize,
    pub irrelevant_top5_sum: usize,
    pub keys_cases: usize,
    pub keys_settled: usize,
    pub keys_mean: f64,
    pub keys_median: f64,
    pub visible_mean: f64,
    pub visible_median: f64,
    pub visible_p90: f64,
    pub visible_max: usize,
    pub visible_buckets: [usize; 6],
    pub total_matches_mean: f64,
    pub safety_cases: Vec<CaseEvaluation>,
}

impl Summary {
    pub fn from_evaluations(evaluations: &[CaseEvaluation]) -> Self {
        let cases = evaluations.len();
        let accuracy_cases = evaluations
            .iter()
            .filter(|evaluation| evaluation.top1_ok.is_some())
            .count();
        let top1_hits = evaluations
            .iter()
            .filter(|evaluation| evaluation.top1_ok == Some(true))
            .count();
        let top3_hits = evaluations
            .iter()
            .filter(|evaluation| evaluation.top3_ok == Some(true))
            .count();
        let must_not_constrained_cases = evaluations
            .iter()
            .filter(|evaluation| !evaluation.case.must_not_top5.is_empty())
            .count();
        let must_not_items = evaluations
            .iter()
            .map(|evaluation| evaluation.case.must_not_top5.len())
            .sum();
        let must_not_hits = evaluations
            .iter()
            .map(|evaluation| evaluation.must_not_hits)
            .sum();
        let must_not_first_hits = evaluations
            .iter()
            .map(|evaluation| evaluation.must_not_first_hits)
            .sum();
        let irrelevant_top5_sum = evaluations
            .iter()
            .map(|evaluation| evaluation.irrelevant_top5)
            .sum();
        let keys: Vec<usize> = evaluations
            .iter()
            .filter_map(|evaluation| evaluation.keys_to_stable)
            .collect();
        let keys_cases = evaluations
            .iter()
            .filter(|evaluation| evaluation.case.expect_first.is_some())
            .count();
        let keys_settled = keys.len();
        let mut sorted_keys: Vec<f64> = keys.iter().map(|keys| *keys as f64).collect();
        sorted_keys.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let keys_mean = if keys.is_empty() {
            0.0
        } else {
            keys.iter().sum::<usize>() as f64 / keys.len() as f64
        };
        let keys_median = median(&sorted_keys);

        let mut visible: Vec<usize> = evaluations
            .iter()
            .map(|evaluation| evaluation.outcome.rows.len())
            .collect();
        visible.sort_unstable();
        let visible_f: Vec<f64> = visible.iter().map(|value| *value as f64).collect();
        let visible_mean = if visible.is_empty() {
            0.0
        } else {
            visible.iter().sum::<usize>() as f64 / visible.len() as f64
        };
        let visible_median = median(&visible_f);
        let visible_p90 = percentile(&visible_f, 0.90);
        let visible_max = visible.last().copied().unwrap_or(0);
        let mut visible_buckets = [0usize; 6];
        for &length in &visible {
            let bucket = match length {
                0 => 0,
                1..=3 => 1,
                4..=10 => 2,
                11..=25 => 3,
                26..=49 => 4,
                _ => 5,
            };
            visible_buckets[bucket] += 1;
        }
        let total_matches_mean = if evaluations.is_empty() {
            0.0
        } else {
            evaluations
                .iter()
                .map(|evaluation| evaluation.outcome.total_matches)
                .sum::<usize>() as f64
                / evaluations.len() as f64
        };
        let safety_cases = evaluations
            .iter()
            .filter(|evaluation| evaluation.case.intent == "safety-typo")
            .cloned()
            .collect();
        Self {
            cases,
            accuracy_cases,
            top1_hits,
            top3_hits,
            must_not_constrained_cases,
            must_not_items,
            must_not_hits,
            must_not_first_hits,
            irrelevant_top5_sum,
            keys_cases,
            keys_settled,
            keys_mean,
            keys_median,
            visible_mean,
            visible_median,
            visible_p90,
            visible_max,
            visible_buckets,
            total_matches_mean,
            safety_cases,
        }
    }

    pub fn top1_percent(&self) -> f64 {
        if self.accuracy_cases == 0 {
            0.0
        } else {
            self.top1_hits as f64 * 100.0 / self.accuracy_cases as f64
        }
    }

    pub fn top3_percent(&self) -> f64 {
        if self.accuracy_cases == 0 {
            0.0
        } else {
            self.top3_hits as f64 * 100.0 / self.accuracy_cases as f64
        }
    }

    pub fn must_not_mean(&self) -> f64 {
        if self.cases == 0 {
            0.0
        } else {
            self.must_not_hits as f64 / self.cases as f64
        }
    }

    pub fn irrelevant_mean(&self) -> f64 {
        if self.cases == 0 {
            0.0
        } else {
            self.irrelevant_top5_sum as f64 / self.cases as f64
        }
    }
}

// ── File retrieval probe ───────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub struct FileProbeSummary {
    pub cases: usize,
    pub candidate_hits: usize,
    pub rank_top1_hits: usize,
    pub rank_top3_hits: usize,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub failures: Vec<FileProbeFailure>,
}

#[derive(Clone, Debug)]
pub struct FileProbeFailure {
    pub query: String,
    pub expected: String,
    pub candidate_present: bool,
    pub actual_top3: Vec<String>,
}

pub fn probe_file_retrieval(set: &CaseSet, index: &FileIndex) -> FileProbeSummary {
    let service = FileSearchService::without_everything(
        index.clone(),
        SearchLocations::under_home("C:/Users/demo"),
    );
    let mut cases = 0usize;
    let mut candidate_hits = 0usize;
    let mut rank_top1_hits = 0usize;
    let mut rank_top3_hits = 0usize;
    let mut timings = Vec::new();
    let mut failures = Vec::new();
    for case in &set.cases {
        let Some(expected) = case
            .expect_first
            .as_deref()
            .filter(|value| value.starts_with("file:"))
            .or_else(|| {
                case.acceptable_top3
                    .iter()
                    .find(|value| value.starts_with("file:"))
                    .map(String::as_str)
            })
        else {
            continue;
        };
        cases += 1;
        let expected_path = expected.strip_prefix("file:").unwrap_or(expected);
        let file_query = case
            .query
            .strip_prefix("@find ")
            .map(str::trim_start)
            .unwrap_or(&case.query);
        let started = Instant::now();
        let results = service.indexed_results(file_query).unwrap_or_default();
        timings.push(started.elapsed().as_secs_f64() * 1000.0);
        let candidate_present = results.iter().any(|file| file.path == expected_path);
        if candidate_present {
            candidate_hits += 1;
        }
        let ranked = ranked_files(results, file_query);
        let top1 = ranked
            .first()
            .is_some_and(|item| item.id.as_str() == expected);
        let top3 = ranked
            .iter()
            .take(3)
            .any(|item| item.id.as_str() == expected);
        if top1 {
            rank_top1_hits += 1;
        }
        if top3 {
            rank_top3_hits += 1;
        }
        if !top1 || !candidate_present {
            let actual_top3: Vec<String> = ranked
                .iter()
                .take(3)
                .map(|item| item.label.clone())
                .collect();
            failures.push(FileProbeFailure {
                query: case.query.clone(),
                expected: expected_path.to_string(),
                candidate_present,
                actual_top3,
            });
        }
    }
    timings.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    FileProbeSummary {
        cases,
        candidate_hits,
        rank_top1_hits,
        rank_top3_hits,
        p50_ms: median(&timings),
        p95_ms: percentile(&timings, 0.95),
        failures,
    }
}

// ── Latency benchmark ──────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub struct LatencySummary {
    pub target_catalog: usize,
    pub catalog_commands: usize,
    pub queries: usize,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
    pub mean_ms: f64,
}

pub fn latency_queries(tuning: &CaseSet, holdout: &CaseSet) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut queries = Vec::new();
    for case in tuning.cases.iter().chain(holdout.cases.iter()) {
        if case.query.starts_with('@') {
            continue;
        }
        if seen.insert(case.query.clone()) {
            queries.push(case.query.clone());
        }
    }
    queries
}

pub fn measure_latency(
    corpus: &Corpus,
    overrides: &HashMap<String, CommandOverride>,
    frecency: &FrecencyStore,
    file_paths: &std::sync::Arc<Vec<String>>,
    index: &FileIndex,
    target_catalog: usize,
    queries: &[String],
) -> LatencySummary {
    let base_commands = corpus.reference_catalog(0).len();
    let padded_apps = target_catalog.saturating_sub(base_commands);
    let world = World::new(
        corpus,
        padded_apps,
        overrides.clone(),
        frecency.clone(),
        std::sync::Arc::clone(file_paths),
        index,
    );
    let mut session = EngineSession::new(world.services());
    let catalog_commands = session.catalog_commands;
    // Warm up caches, provider snapshots and allocators.
    for warm in ["warmup", "discord", "invoice april"] {
        let _ = session.time_query(warm);
        let _ = session.time_query(warm);
    }
    let repeats = 3usize;
    let mut per_query_medians = Vec::with_capacity(queries.len());
    for query in queries {
        let mut samples = Vec::with_capacity(repeats);
        for _ in 0..repeats {
            samples.push(session.time_query(query).as_secs_f64() * 1000.0);
        }
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        per_query_medians.push(samples[repeats / 2]);
    }
    per_query_medians.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mean_ms = if per_query_medians.is_empty() {
        0.0
    } else {
        per_query_medians.iter().sum::<f64>() / per_query_medians.len() as f64
    };
    LatencySummary {
        target_catalog,
        catalog_commands,
        queries: queries.len(),
        p50_ms: median(&per_query_medians),
        p95_ms: percentile(&per_query_medians, 0.95),
        max_ms: per_query_medians.last().copied().unwrap_or(0.0),
        mean_ms,
    }
}

// ── Report rendering ───────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
pub fn print_report(
    corpus: &Corpus,
    tuning_evals: &[CaseEvaluation],
    holdout_evals: &[CaseEvaluation],
    tuning_summary: &Summary,
    holdout_summary: &Summary,
    file_tuning: &FileProbeSummary,
    file_holdout: &FileProbeSummary,
    latency_5k: &LatencySummary,
    latency_20k: &LatencySummary,
) {
    println!("\n================ SEARCH QUALITY REPORT ================");
    println!(
        "corpus: apps={} scripts={} notes={} bookmarks={} processes={} synthetic_files={}",
        corpus.apps.len(),
        corpus.scripts.len(),
        corpus.notes.len(),
        corpus.bookmarks.len() + corpus.bookmark_filler.count,
        corpus.processes.len(),
        corpus.files.total_paths
    );

    println!("\n-- Core metrics --");
    println!("{:<34} {:>16} {:>16}", "metric", "tuning", "holdout");
    let row = |name: &str, tuning: String, holdout: String| {
        println!("{name:<34} {tuning:>16} {holdout:>16}");
    };
    row(
        "cases",
        tuning_summary.cases.to_string(),
        holdout_summary.cases.to_string(),
    );
    row(
        "top-1 accuracy",
        format!(
            "{:.1}% ({}/{})",
            tuning_summary.top1_percent(),
            tuning_summary.top1_hits,
            tuning_summary.accuracy_cases
        ),
        format!(
            "{:.1}% ({}/{})",
            holdout_summary.top1_percent(),
            holdout_summary.top1_hits,
            holdout_summary.accuracy_cases
        ),
    );
    row(
        "top-3 coverage",
        format!(
            "{:.1}% ({}/{})",
            tuning_summary.top3_percent(),
            tuning_summary.top3_hits,
            tuning_summary.accuracy_cases
        ),
        format!(
            "{:.1}% ({}/{})",
            holdout_summary.top3_percent(),
            holdout_summary.top3_hits,
            holdout_summary.accuracy_cases
        ),
    );
    row(
        "must_not items in top-5 (mean)",
        format!(
            "{:.2} [{}/{} items; {} cases]",
            tuning_summary.must_not_mean(),
            tuning_summary.must_not_hits,
            tuning_summary.must_not_items,
            tuning_summary.must_not_constrained_cases
        ),
        format!(
            "{:.2} [{}/{} items; {} cases]",
            holdout_summary.must_not_mean(),
            holdout_summary.must_not_hits,
            holdout_summary.must_not_items,
            holdout_summary.must_not_constrained_cases
        ),
    );
    row(
        "must_not_first violations",
        tuning_summary.must_not_first_hits.to_string(),
        holdout_summary.must_not_first_hits.to_string(),
    );
    row(
        "irrelevant rows in top-5 (mean)",
        format!("{:.2}", tuning_summary.irrelevant_mean()),
        format!("{:.2}", holdout_summary.irrelevant_mean()),
    );
    row(
        "keys to stable winner (settled)",
        format!(
            "{}/{}; mean {:.2}, median {:.1}",
            tuning_summary.keys_settled,
            tuning_summary.keys_cases,
            tuning_summary.keys_mean,
            tuning_summary.keys_median
        ),
        format!(
            "{}/{}; mean {:.2}, median {:.1}",
            holdout_summary.keys_settled,
            holdout_summary.keys_cases,
            holdout_summary.keys_mean,
            holdout_summary.keys_median
        ),
    );
    row(
        "visible rows len (mean/med/p90/max)",
        format!(
            "{:.1}/{:.1}/{:.1}/{}",
            tuning_summary.visible_mean,
            tuning_summary.visible_median,
            tuning_summary.visible_p90,
            tuning_summary.visible_max
        ),
        format!(
            "{:.1}/{:.1}/{:.1}/{}",
            holdout_summary.visible_mean,
            holdout_summary.visible_median,
            holdout_summary.visible_p90,
            holdout_summary.visible_max
        ),
    );
    row(
        "visible rows buckets 0|1-3|4-10|11-25|26-49|50",
        tuning_summary
            .visible_buckets
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join("|"),
        holdout_summary
            .visible_buckets
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join("|"),
    );
    row(
        "total_matches mean",
        format!("{:.1}", tuning_summary.total_matches_mean),
        format!("{:.1}", holdout_summary.total_matches_mean),
    );

    println!("\n-- File retrieval probe (FileIndex + rank_global_file_items) --");
    println!(
        "{:<8} {:>8} {:>12} {:>10} {:>10} {:>9} {:>9}",
        "set", "cases", "cand@100", "rank#1", "rank top3", "p50 ms", "p95 ms"
    );
    for (name, probe) in [("tuning", file_tuning), ("holdout", file_holdout)] {
        println!(
            "{:<8} {:>8} {:>12} {:>10} {:>10} {:>9.2} {:>9.2}",
            name,
            probe.cases,
            format!("{}/{}", probe.candidate_hits, probe.cases),
            format!("{}/{}", probe.rank_top1_hits, probe.cases),
            format!("{}/{}", probe.rank_top3_hits, probe.cases),
            probe.p50_ms,
            probe.p95_ms
        );
    }
    for (name, probe) in [("tuning", file_tuning), ("holdout", file_holdout)] {
        for failure in &probe.failures {
            println!(
                "  file-fail [{}] query={:?} expected={:?} candidate_present={} ranked_top3={:?}",
                name,
                failure.query,
                failure.expected,
                failure.candidate_present,
                failure.actual_top3
            );
        }
    }

    println!("\n-- Warm query latency (Engine apply_action SetQuery -> ViewModel) --");
    println!(
        "{:<10} {:>10} {:>8} {:>9} {:>9} {:>9} {:>9}",
        "catalog", "commands", "queries", "p50 ms", "p95 ms", "mean ms", "max ms"
    );
    for latency in [latency_5k, latency_20k] {
        println!(
            "{:<10} {:>10} {:>8} {:>9.3} {:>9.3} {:>9.3} {:>9.3}",
            latency.target_catalog,
            latency.catalog_commands,
            latency.queries,
            latency.p50_ms,
            latency.p95_ms,
            latency.mean_ms,
            latency.max_ms
        );
    }

    for (name, evaluations, summary) in [
        ("tuning", tuning_evals, tuning_summary),
        ("holdout", holdout_evals, holdout_summary),
    ] {
        println!(
            "\n-- {} failures (query | expected | actual top 5) --",
            name
        );
        let mut failure_count = 0usize;
        for evaluation in evaluations
            .iter()
            .filter(|evaluation| evaluation.is_failure())
        {
            failure_count += 1;
            let expected = evaluation
                .case
                .expect_first
                .as_deref()
                .unwrap_or("<diagnostic>");
            let mut tags = Vec::new();
            if evaluation.top1_ok == Some(false) {
                tags.push("top1-miss");
            }
            if evaluation.top3_ok == Some(false) {
                tags.push("top3-miss");
            }
            if evaluation.must_not_hits > 0 {
                tags.push("must_not");
            }
            if evaluation.must_not_first_hits > 0 {
                tags.push("must_not_first");
            }
            println!(
                "[{}] {:?} | expect={:?} acceptable={:?} must_not={:?} | {} | note: {}",
                evaluation.case.intent,
                evaluation.case.query,
                expected,
                evaluation.case.acceptable_top3,
                evaluation.case.must_not_top5,
                tags.join(","),
                evaluation.case.notes
            );
            for (rank, row) in evaluation.outcome.rows.iter().take(5).enumerate() {
                println!(
                    "    {}. {} [{}] id={} sublabel={:?} action={:?}",
                    rank + 1,
                    row.label,
                    row.source_or_dash(),
                    row.id,
                    row.sublabel,
                    row.action_label
                );
            }
            if evaluation.outcome.rows.is_empty() {
                println!(
                    "    (no rows; total_matches={}, loading={}, error={:?})",
                    evaluation.outcome.total_matches,
                    evaluation.outcome.loading,
                    evaluation.outcome.error
                );
            }
        }
        println!(
            "  {} failing cases / {} total",
            failure_count, summary.cases
        );
        println!("  safety-typo diagnostics:");
        for evaluation in &summary.safety_cases {
            println!(
                "    query={:?} top5={:?}",
                evaluation.case.query,
                evaluation
                    .outcome
                    .rows
                    .iter()
                    .take(5)
                    .map(|row| format!("{} [{}]", row.label, row.source_or_dash()))
                    .collect::<Vec<_>>()
            );
        }
    }
    println!("\n================ END REPORT ================");
}
