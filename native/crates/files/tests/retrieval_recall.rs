//! Regression tests for indexed file-search candidate recall.
//!
//! Each test builds a deterministic in-memory [`FileIndex`] from synthetic
//! paths (forward-slash Windows-style; no real user folders are touched) and
//! asserts that [`FileIndex::search`] still surfaces the expected candidate at
//! the production limit of 100 (`FileSearchService` calls
//! `index.search(query, 100)`).
//!
//! Tests that fail against the current implementation document known recall
//! bugs; they are marked `#[ignore = "known recall bug: ..."]` so the suite
//! stays green and can be run with `cargo test -- --include-ignored`.

use commandeer_files::FileIndex;

/// Production callers search with `limit = 100`.
const LIMIT: usize = 100;

/// Build an in-memory index containing exactly `paths`.
fn build_index<I, S>(paths: I) -> FileIndex
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let index = FileIndex::open_in_memory().expect("open in-memory index");
    for path in paths {
        index.upsert_path(path.as_ref(), 0, 0).expect("upsert path");
    }
    index
}

/// Run `search(query, LIMIT)` and return the result paths in rank order.
fn search_paths(index: &FileIndex, query: &str) -> Vec<String> {
    index
        .search(query, LIMIT)
        .expect("search")
        .into_iter()
        .map(|file| file.path)
        .collect()
}

/// Assert `expected` is among `results`, showing the actual results on failure.
fn assert_recalled(results: &[String], expected: &str, query: &str) {
    assert!(
        results.iter().any(|path| path == expected),
        "search({query:?}, {LIMIT}) should recall {expected:?}, got {} result(s): {:?}",
        results.len(),
        &results[..results.len().min(10)]
    );
}

/// A single `Budget Q4.xlsx` must survive 600+ better-ranked `budget`
/// distractors for every casing and word order of the `Q4 budget` query.
///
/// The long term (`budget`) goes through FTS5 with `LIMIT limit * 5` while the
/// short term (`q4`) is filtered in Rust afterwards, so if more than 500
/// distractors outrank the target it is cut before the filter runs.
#[test]
#[ignore = "known recall bug: bm25 ranks Budget Q4.xlsx last of 665 budget paths and the LIMIT 500 fetch cuts it before the Rust-side q4 filter, so all four queries return 0 results"]
fn q4_budget_recalls_single_target_among_600_plus_distractors() {
    let mut paths: Vec<String> = Vec::new();
    // Dated workbooks: "budget" appears in both directory and file name, so
    // bm25 ranks them above a single-occurrence path.
    for year in 2000..=2021 {
        for month in 1..=12 {
            paths.push(format!(
                "C:/Users/demo/Budget/budget-{year}-{month:02}.xlsx"
            ));
        }
    }
    // Short paths with a double "budget"; bm25 favors short documents.
    for i in 0..300 {
        paths.push(format!("C:/Budget/budget-{i:03}.xlsx"));
    }
    // Single-occurrence drafts of similar length to the target.
    for i in 1..=100 {
        paths.push(format!("C:/Users/demo/Budget Draft {i}.xlsx"));
    }
    const TARGET: &str = "C:/Users/demo/Finance/Budget Q4.xlsx";
    paths.push(TARGET.to_string());

    let index = build_index(&paths);
    for query in ["Q4 budget", "budget q4", "BUDGET Q4", "q4 BUDGET"] {
        let results = search_paths(&index, query);
        assert_recalled(&results, TARGET, query);
    }
}

/// An exact-basename query must recall the Desktop original even when 300
/// archived copies sit under a directory whose name also matches `report`
/// (which boosts their bm25 term frequency). The test also prints whether the
/// original ranks first.
#[test]
fn exact_basename_report_pdf_recalls_desktop_original() {
    let mut paths: Vec<String> = Vec::new();
    for year in 2000..=2024 {
        for month in 1..=12 {
            paths.push(format!(
                "C:/Users/demo/Reports/{year}-{month:02}/report.pdf"
            ));
        }
    }
    const TARGET: &str = "C:/Users/demo/Desktop/report.pdf";
    paths.push(TARGET.to_string());

    let index = build_index(&paths);
    let results = search_paths(&index, "report.pdf");
    println!(
        "search(\"report.pdf\", {LIMIT}): {} result(s), target position {:?}, first {:?}",
        results.len(),
        results.iter().position(|path| path == TARGET),
        results.first()
    );
    assert_recalled(&results, TARGET, "report.pdf");
}

/// Word order in the query must not matter: `invoice april` finds
/// `April Invoice.pdf` among 200 competing `invoice-####.pdf` files.
///
/// The distractors live under `Invoices/April/` so their paths contain both
/// query terms and genuinely compete for the AND query; placed directly in
/// `Invoices/` they would match only `invoice` and be filtered out.
#[test]
fn reordered_words_invoice_april_recalls_april_invoice() {
    let mut paths: Vec<String> = Vec::new();
    for i in 1..=200 {
        paths.push(format!(
            "C:/Users/demo/Documents/Invoices/April/invoice-{i:04}.pdf"
        ));
    }
    const TARGET: &str = "C:/Users/demo/Documents/Invoices/April Invoice.pdf";
    paths.push(TARGET.to_string());

    let index = build_index(&paths);
    let results = search_paths(&index, "invoice april");
    assert_recalled(&results, TARGET, "invoice april");
}

/// Numeric identifiers must match exactly: `invoice 0472` recalls the 0472
/// file and must not return the 0473 file.
#[test]
fn numeric_identifier_invoice_0472_excludes_0473() {
    const TARGET: &str = "C:/Users/demo/Documents/Invoices/invoice 0472.pdf";
    const OTHER: &str = "C:/Users/demo/Documents/Invoices/invoice 0473.pdf";
    let index = build_index([TARGET, OTHER]);

    let results = search_paths(&index, "invoice 0472");
    assert_recalled(&results, TARGET, "invoice 0472");
    assert!(
        !results.iter().any(|path| path == OTHER),
        "search(\"invoice 0472\", {LIMIT}) must not return {OTHER:?}, got {results:?}"
    );
}

/// A short-only query (every term under the 3-char trigram minimum) falls back
/// to a LIKE scan and must still recall the target among 2,000 indexed paths.
#[test]
fn short_only_query_q4_recalls_budget_q4_among_2000_paths() {
    const FOLDERS: [&str; 7] = [
        "Documents",
        "Downloads",
        "Pictures",
        "Desktop",
        "Music",
        "Videos",
        "Projects",
    ];
    const EXTS: [&str; 7] = ["txt", "pdf", "docx", "xlsx", "png", "jpg", "md"];
    let mut paths: Vec<String> = Vec::new();
    for i in 0..1999 {
        let folder = FOLDERS[i % FOLDERS.len()];
        let ext = EXTS[(i / FOLDERS.len()) % EXTS.len()];
        paths.push(format!("C:/Users/demo/{folder}/file-{i:04}.{ext}"));
    }
    const TARGET: &str = "C:/Users/demo/Finance/Budget Q4.xlsx";
    paths.push(TARGET.to_string());
    assert_eq!(paths.len(), 2000);

    let index = build_index(&paths);
    let results = search_paths(&index, "q4");
    assert_recalled(&results, TARGET, "q4");
}

/// Unicode and case must not defeat recall: both `résumé` and `RÉSUMÉ` find
/// `Résumé Ünïcode.docx`.
#[test]
fn unicode_case_resume_queries_recall_unicode_document() {
    const TARGET: &str = "C:/Users/demo/Documents/Résumé Ünïcode.docx";
    let index = build_index([TARGET]);

    for query in ["résumé", "RÉSUMÉ"] {
        let results = search_paths(&index, query);
        assert_recalled(&results, TARGET, query);
    }
}
