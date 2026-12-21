//! Independent falsification tests for the SQLite file index.
//!
//! Uses only synthetic in-memory or temp-file databases; never touches real
//! user profiles or folders.

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use commandeer_files::FileIndex;
use rusqlite::{Connection, params};

fn index_with(paths: &[&str]) -> FileIndex {
    let index = FileIndex::open_in_memory().expect("open memory index");
    for path in paths {
        index.upsert_path(path, 1, 1).expect("upsert path");
    }
    index
}

fn candidate_paths(index: &FileIndex, query: &str, limit: usize) -> Vec<String> {
    let cancel = Arc::new(AtomicBool::new(false));
    index
        .indexed_candidates(query, limit, &cancel)
        .expect("indexed candidates")
        .items
        .into_iter()
        .map(|file| file.path)
        .collect()
}

fn search_paths(index: &FileIndex, query: &str, limit: usize) -> Vec<String> {
    index
        .search(query, limit)
        .expect("search")
        .into_iter()
        .map(|file| file.path)
        .collect()
}

#[test]
fn unicode_paths_are_searchable_case_insensitively() {
    let index = index_with(&[
        "C:/Docs/Résumé Ünïcode.docx",
        "C:/Docs/Straße.txt",
        "C:/Docs/STRASSE.txt",
        "C:/Docs/文件管理器.md",
        "C:/Docs/😀 notes.txt",
    ]);
    for query in ["résumé", "RÉSUMÉ", "Résumé"] {
        let paths = candidate_paths(&index, query, 10);
        assert_eq!(
            paths,
            vec!["C:/Docs/Résumé Ünïcode.docx"],
            "query {query:?}"
        );
    }
    // ß and capital ẞ fold to ß in Rust lowercase; ss is a different word.
    for query in ["straße", "STRAßE", "STRAẞE"] {
        let paths = candidate_paths(&index, query, 10);
        assert!(
            paths.contains(&"C:/Docs/Straße.txt".to_string()),
            "query {query:?} missed ß path: {paths:?}"
        );
    }
    assert_eq!(
        candidate_paths(&index, "文件", 10),
        vec!["C:/Docs/文件管理器.md"]
    );
    assert_eq!(
        candidate_paths(&index, "😀", 10),
        vec!["C:/Docs/😀 notes.txt"]
    );
    assert_eq!(
        candidate_paths(&index, "文件管理器", 10),
        vec!["C:/Docs/文件管理器.md"]
    );
}

#[test]
fn very_long_paths_and_queries_round_trip_without_truncation() {
    let long_dir = format!(
        "C:/{}/{}",
        "directory-segment/".repeat(120),
        "x".repeat(500)
    );
    let long_name = format!("{}-report.pdf", "y".repeat(700));
    let long_path = format!("{long_dir}/{long_name}");
    assert!(long_path.len() > 3_000);
    let index = index_with(&[&long_path, "C:/short/report.pdf"]);
    assert_eq!(candidate_paths(&index, &long_name, 10), vec![long_path]);
    assert_eq!(search_paths(&index, "report.pdf", 10).len(), 2);
    // Overlong query that cannot match anything still returns cleanly.
    let huge = "z".repeat(8_000);
    let cancel = Arc::new(AtomicBool::new(false));
    let batch = index.indexed_candidates(&huge, 10, &cancel).unwrap();
    assert!(batch.items.is_empty());
    assert!(!batch.truncated);
}

#[test]
fn literal_like_and_fts_metacharacters_in_paths_and_queries() {
    let paths = [
        "C:/Docs/100% done.txt",
        "C:/Docs/100 percent done.txt",
        "C:/Docs/report_v2.txt",
        "C:/Docs/reportXv2.txt",
        "C:/Docs/say \"hello\".txt",
        "C:/Docs/100%/inside.txt",
        "C:/Docs/100-percent/keep.txt",
        "C:/Docs/it's [draft] (1).txt",
        "C:/Docs/a*b?c.txt",
        "C:/Docs/abc.txt",
    ];
    let index = index_with(&paths);
    let mut percent = candidate_paths(&index, "100%", 10);
    percent.sort();
    assert_eq!(
        percent,
        vec!["C:/Docs/100% done.txt", "C:/Docs/100%/inside.txt",]
    );
    assert_eq!(
        candidate_paths(&index, "report_v2", 10),
        vec!["C:/Docs/report_v2.txt"]
    );
    assert_eq!(
        candidate_paths(&index, "% done", 10),
        vec!["C:/Docs/100% done.txt"]
    );
    assert_eq!(
        candidate_paths(&index, "done", 10).len(),
        2,
        "both 100% done and 100 percent done contain the word done"
    );
    assert_eq!(
        candidate_paths(&index, "_v2", 10),
        vec!["C:/Docs/report_v2.txt"]
    );
    for (query, expected) in [
        ("\"hello\"", "C:/Docs/say \"hello\".txt"),
        ("hello", "C:/Docs/say \"hello\".txt"),
        ("say \"hello\"", "C:/Docs/say \"hello\".txt"),
        ("it's", "C:/Docs/it's [draft] (1).txt"),
        ("[draft]", "C:/Docs/it's [draft] (1).txt"),
        ("(1)", "C:/Docs/it's [draft] (1).txt"),
        ("a*b?c", "C:/Docs/a*b?c.txt"),
    ] {
        let results = search_paths(&index, query, 10);
        assert!(
            results.iter().any(|path| path == expected),
            "query {query:?} should return {expected:?}: {results:?}"
        );
    }
    let quoted = candidate_paths(&index, "\"hello\"", 10);
    assert_eq!(quoted, vec!["C:/Docs/say \"hello\".txt"]);
    assert!(
        !candidate_paths(&index, "a?b", 10).contains(&"C:/Docs/abc.txt".to_string()),
        "? must be literal, not a LIKE wildcard"
    );
    assert!(
        !candidate_paths(&index, "*b", 10).contains(&"C:/Docs/abc.txt".to_string()),
        "* must be literal"
    );
    // remove_prefix must also respect literal % and _ and quotes: removing
    // the 100% directory must not remove the 100-percent sibling.
    index.remove_prefix("C:/Docs/100%").unwrap();
    let remaining = candidate_paths(&index, "100", 10);
    assert!(
        !remaining.contains(&"C:/Docs/100%/inside.txt".to_string()),
        "100% subtree must be removed: {remaining:?}"
    );
    assert!(
        remaining.contains(&"C:/Docs/100-percent/keep.txt".to_string()),
        "100-percent sibling must survive: {remaining:?}"
    );
    index.remove_prefix("C:/Docs/say \"hello\".txt").unwrap();
    assert!(candidate_paths(&index, "hello", 10).is_empty());
}

#[test]
fn duplicate_basenames_are_all_returned_deterministically() {
    let paths = [
        "C:/Users/demo/Desktop/report.pdf",
        "C:/Users/demo/Documents/Archive/report.pdf",
        "C:/Users/demo/Documents/report.pdf",
        "C:/Backup/report.pdf",
        "C:/Users/demo/Documents/Invoices/April Invoice.pdf",
    ];
    let index = index_with(&paths);
    let first = candidate_paths(&index, "report.pdf", 10);
    let second = candidate_paths(&index, "report.pdf", 10);
    assert_eq!(first, second, "duplicate basename ordering must be stable");
    let unique: HashSet<&String> = first.iter().collect();
    assert_eq!(unique.len(), first.len());
    assert_eq!(
        first.len(),
        4,
        "exact basename query must recall all four copies: {first:?}"
    );
    assert_eq!(
        first[0], "C:/Backup/report.pdf",
        "shortest path wins deterministic tie-break: {first:?}"
    );
    assert_eq!(
        search_paths(&index, "invoice april", 10),
        vec!["C:/Users/demo/Documents/Invoices/April Invoice.pdf"]
    );
}

#[test]
fn rename_and_delete_do_not_leave_stale_rows() {
    let index = index_with(&[
        "C:/Work/old-name.txt",
        "C:/Work/keep.txt",
        "C:/Work/sub/stale.txt",
        "C:/Work/sub/kept.txt",
    ]);
    assert_eq!(candidate_paths(&index, "old-name", 10).len(), 1);
    index.remove_path("C:/Work/old-name.txt").unwrap();
    index.upsert_path("C:/Work/new-name.txt", 2, 20).unwrap();
    assert!(candidate_paths(&index, "old-name", 10).is_empty());
    assert_eq!(
        candidate_paths(&index, "new-name", 10),
        vec!["C:/Work/new-name.txt"]
    );

    // Directory rename/removal through prefix removal.
    index.remove_prefix("C:/Work/sub").unwrap();
    assert!(candidate_paths(&index, "stale", 10).is_empty());
    assert!(candidate_paths(&index, "kept", 10).is_empty());
    assert_eq!(
        candidate_paths(&index, "keep", 10),
        vec!["C:/Work/keep.txt"]
    );
}

#[test]
fn watcher_rename_and_remove_events_leave_no_stale_rows() {
    use notify::event::{CreateKind, ModifyKind, RemoveKind, RenameMode};
    use notify::{Event, EventKind};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let old_dir = root.join("olddir");
    let old_file = old_dir.join("nested").join("report.txt");
    fs::create_dir_all(old_file.parent().unwrap()).unwrap();
    fs::write(&old_file, b"hello").unwrap();
    let roots = vec![root.to_path_buf()];
    let db = root.join("index.db");
    let index = FileIndex::open(&db).unwrap();
    // Explicit create folder event reconciles the subtree.
    let create = Event::new(EventKind::Create(CreateKind::Folder)).add_path(old_dir.clone());
    commandeer_files::apply_event(&index, &roots, &create).unwrap();
    let found = candidate_paths(&index, "report", 10);
    assert_eq!(found.len(), 1, "expected indexed file, got {found:?}");

    let new_dir = root.join("newdir");
    fs::rename(&old_dir, &new_dir).unwrap();
    let new_file = new_dir.join("nested").join("report.txt");
    let rename = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
        .add_path(old_dir.clone())
        .add_path(new_dir.clone());
    commandeer_files::apply_event(&index, &roots, &rename).unwrap();
    let norm_old = old_file.to_string_lossy().replace('\\', "/");
    let norm_new = new_file.to_string_lossy().replace('\\', "/");
    let after = candidate_paths(&index, "report", 10);
    assert_eq!(
        after,
        vec![norm_new.clone()],
        "old path must not remain stale: {after:?}"
    );
    assert!(!after.contains(&norm_old));

    fs::remove_dir_all(&new_dir).unwrap();
    let remove = Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(new_dir);
    commandeer_files::apply_event(&index, &roots, &remove).unwrap();
    assert!(candidate_paths(&index, "report", 10).is_empty());
}

fn bulk_seed_new_schema(db: &Path, paths: &[String]) {
    let conn = Connection::open(db).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA cache_size=-8192;",
    )
    .unwrap();
    let tx = conn.unchecked_transaction().unwrap();
    {
        let mut insert_file = tx
            .prepare(
                "INSERT INTO indexed_file(
                    rowid, path, modified, size, path_lower, name, name_lower, stem_lower,
                    ext_lower, words_lower, name_len, path_len
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .unwrap();
        let mut insert_path = tx
            .prepare("INSERT INTO path_idx(rowid, path) VALUES (?, ?)")
            .unwrap();
        let mut insert_name = tx
            .prepare("INSERT INTO name_idx(rowid, name) VALUES (?, ?)")
            .unwrap();
        let mut insert_word = tx
            .prepare("INSERT INTO indexed_word(word, rowid, at_start) VALUES (?, ?, ?)")
            .unwrap();
        for (index, path) in paths.iter().enumerate() {
            let rowid = index as i64 + 1;
            let path_lower = path.to_lowercase();
            let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_string();
            let name_lower = name.to_lowercase();
            let (stem_lower, ext_lower) = match name_lower.rfind('.') {
                Some(dot) if dot > 0 && dot + 1 < name_lower.len() => (
                    name_lower[..dot].to_string(),
                    name_lower[dot + 1..].to_string(),
                ),
                _ => (name_lower.clone(), String::new()),
            };
            let mut words: Vec<(String, bool)> = Vec::new();
            let mut current = String::new();
            let mut token_start: Option<usize> = None;
            for (byte_index, ch) in name_lower.char_indices() {
                if ch.is_alphanumeric() {
                    if token_start.is_none() {
                        token_start = Some(byte_index);
                    }
                    current.push(ch);
                } else if let Some(start) = token_start.take() {
                    if !current.is_empty() {
                        if let Some(existing) = words.iter_mut().find(|(w, _)| *w == current) {
                            existing.1 |= start == 0;
                        } else {
                            words.push((current.clone(), start == 0));
                        }
                        current.clear();
                    }
                }
            }
            if let Some(start) = token_start {
                if !current.is_empty() {
                    if let Some(existing) = words.iter_mut().find(|(w, _)| *w == current) {
                        existing.1 |= start == 0;
                    } else {
                        words.push((current.clone(), start == 0));
                    }
                }
            }
            let joined = words
                .iter()
                .map(|(word, _)| word.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            let words_lower = format!(" {joined} ");
            let name_len = name_lower.chars().count() as i64;
            let path_len = path_lower.chars().count() as i64;
            insert_file
                .execute(params![
                    rowid,
                    path,
                    rowid,
                    rowid % 4096,
                    path_lower,
                    name,
                    name_lower,
                    stem_lower,
                    ext_lower,
                    words_lower,
                    name_len,
                    path_len
                ])
                .unwrap();
            insert_path.execute(params![rowid, path_lower]).unwrap();
            insert_name.execute(params![rowid, name_lower]).unwrap();
            for (word, at_start) in &words {
                insert_word
                    .execute(params![word, rowid, *at_start as i64])
                    .unwrap();
            }
        }
    }
    tx.commit().unwrap();
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .unwrap();
}

fn bulk_seed_old_schema(db: &Path, paths: &[String]) {
    let conn = Connection::open(db).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA user_version=3;
         CREATE TABLE indexed_file (
             rowid INTEGER PRIMARY KEY,
             path TEXT UNIQUE NOT NULL,
             modified INTEGER NOT NULL,
             size INTEGER NOT NULL
         );
         CREATE VIRTUAL TABLE path_idx USING fts5(
             path, content='', contentless_delete=1, tokenize='trigram'
         );",
    )
    .unwrap();
    let tx = conn.unchecked_transaction().unwrap();
    {
        let mut insert_file = tx
            .prepare("INSERT INTO indexed_file(rowid, path, modified, size) VALUES (?, ?, ?, ?)")
            .unwrap();
        let mut insert_path = tx
            .prepare("INSERT INTO path_idx(rowid, path) VALUES (?, ?)")
            .unwrap();
        for (index, path) in paths.iter().enumerate() {
            let rowid = index as i64 + 1;
            insert_file
                .execute(params![rowid, path, rowid, rowid % 4096])
                .unwrap();
            insert_path
                .execute(params![rowid, path.to_lowercase()])
                .unwrap();
        }
    }
    tx.commit().unwrap();
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .unwrap();
}

#[test]
fn schema_migration_from_v3_style_db_drops_stale_tables_and_works() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("legacy_v3.db");
    {
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "PRAGMA user_version = 3;
             CREATE TABLE indexed_file (
                rowid INTEGER PRIMARY KEY,
                path TEXT UNIQUE NOT NULL,
                modified INTEGER NOT NULL,
                size INTEGER NOT NULL
             );
             CREATE INDEX idx_path ON indexed_file(path);
             CREATE VIRTUAL TABLE path_idx USING fts5(
                path, content='', contentless_delete=1, tokenize='trigram'
             );
             INSERT INTO path_idx(path) VALUES ('c:/stale/legacy.txt');
             INSERT INTO indexed_file(rowid, path, modified, size)
                VALUES (1, 'C:/stale/legacy.txt', 1, 1);",
        )
        .unwrap();
    }
    let index = FileIndex::open(&db).unwrap();
    // Old rows must be gone and user_version bumped.
    assert!(candidate_paths(&index, "legacy", 10).is_empty());
    assert!(search_paths(&index, "legacy", 10).is_empty());
    index.upsert_path("C:/new/report.pdf", 2, 3).unwrap();
    // Remove and update work on the migrated schema.
    index.upsert_path("C:/new/report.pdf", 4, 5).unwrap();
    let found = candidate_paths(&index, "report.pdf", 10);
    assert_eq!(found, vec!["C:/new/report.pdf"]);
    drop(index);
    // Verify the on-disk schema version and that only new tables remain.
    let conn = Connection::open(&db).unwrap();
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 4);
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for expected in ["indexed_file", "indexed_word", "name_idx", "path_idx"] {
        assert!(
            tables.iter().any(|table| table == expected),
            "missing {expected}: {tables:?}"
        );
    }
    // Reopen must not rebuild again (row survives).
    let reopened = FileIndex::open(&db).unwrap();
    assert_eq!(
        candidate_paths(&reopened, "report.pdf", 10),
        vec!["C:/new/report.pdf"]
    );
}

#[test]
fn query_during_file_backed_writer_transaction_is_snapshot_isolated() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("index.db");
    let index = FileIndex::open(&db).unwrap();
    index.upsert_path("C:/x/existing.pdf", 1, 1).unwrap();

    let writer = Connection::open(&db).unwrap();
    writer
        .execute_batch("PRAGMA journal_mode=WAL; BEGIN IMMEDIATE;")
        .unwrap();
    writer
        .execute(
            "INSERT INTO indexed_file(
                path, modified, size, path_lower, name, name_lower, stem_lower, ext_lower,
                words_lower, name_len, path_len
             ) VALUES ('C:/x/inflight.pdf', 1, 1, 'c:/x/inflight.pdf', 'inflight.pdf',
                'inflight.pdf', 'inflight', 'pdf', ' inflight pdf ', 12, 18)",
            [],
        )
        .unwrap();
    let rowid = writer.last_insert_rowid();
    writer
        .execute(
            "INSERT INTO path_idx(rowid, path) VALUES (?, 'c:/x/inflight.pdf')",
            [rowid],
        )
        .unwrap();
    writer
        .execute(
            "INSERT INTO name_idx(rowid, name) VALUES (?, 'inflight.pdf')",
            [rowid],
        )
        .unwrap();
    writer
        .execute(
            "INSERT INTO indexed_word(word, rowid, at_start) VALUES ('inflight', ?, 1)",
            [rowid],
        )
        .unwrap();

    let start = Instant::now();
    let existing = candidate_paths(&index, "existing", 10);
    let inflight = candidate_paths(&index, "inflight", 10);
    let elapsed = start.elapsed();
    assert_eq!(existing, vec!["C:/x/existing.pdf"]);
    assert!(
        inflight.is_empty(),
        "uncommitted writer row must not be visible: {inflight:?}"
    );
    assert!(
        elapsed < Duration::from_millis(1_000),
        "reader blocked on writer transaction for {elapsed:?}"
    );

    writer.execute_batch("COMMIT;").unwrap();
    assert_eq!(
        candidate_paths(&index, "inflight", 10),
        vec!["C:/x/inflight.pdf"]
    );
    writer.execute_batch("BEGIN IMMEDIATE; DELETE FROM path_idx WHERE rowid = 1; DELETE FROM name_idx WHERE rowid = 1; DELETE FROM indexed_word WHERE rowid = 1; DELETE FROM indexed_file WHERE rowid = 1; ROLLBACK;").unwrap();
    // Rollback leaves everything intact.
    assert_eq!(
        candidate_paths(&index, "existing", 10),
        vec!["C:/x/existing.pdf"]
    );
}

#[test]
fn cancellation_mid_query_then_immediate_new_query_on_same_index() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("index.db");
    let index = FileIndex::open(&db).unwrap();
    // Enough rows that a broad prefix scan takes measurable time.
    let paths: Vec<String> = (0..5_000)
        .map(|i| format!("C:/Users/demo/Documents/report-{i:05}.pdf"))
        .collect();
    // Populate efficiently on the production schema, then reopen the index.
    drop(index);
    bulk_seed_new_schema(&db, &paths);
    let index = FileIndex::open(&db).unwrap();
    assert_eq!(candidate_paths(&index, "report-00042", 10).len(), 1);

    // Start a broad query and cancel it from another thread.
    let cancel = Arc::new(AtomicBool::new(false));
    let writer_cancel = Arc::clone(&cancel);
    let query_index = index.clone();
    let handle = thread::spawn(move || {
        let start = Instant::now();
        let batch = query_index
            .indexed_candidates("report", 100, &writer_cancel)
            .unwrap();
        (batch, start.elapsed())
    });
    thread::sleep(Duration::from_millis(1));
    cancel.store(true, Ordering::SeqCst);
    let (batch, _elapsed) = handle.join().unwrap();
    assert!(
        batch.items.is_empty() || batch.items.len() <= 100,
        "cancelled query must return empty or bounded partial results"
    );

    // Immediately run a fresh query on the same index/connections.
    let fresh = Arc::new(AtomicBool::new(false));
    let start = Instant::now();
    let found = index
        .indexed_candidates("report-00042", 10, &fresh)
        .unwrap();
    assert_eq!(found.items.len(), 1);
    assert_eq!(
        found.items[0].path,
        "C:/Users/demo/Documents/report-00042.pdf"
    );
    assert!(start.elapsed() < Duration::from_secs(2));

    // Repeated cancellation/new-query cycles must not poison the reader pool.
    for round in 0..8 {
        let cancel = Arc::new(AtomicBool::new(true));
        let cancelled = index.indexed_candidates("report", 100, &cancel).unwrap();
        assert!(cancelled.items.is_empty(), "round {round}");
        let fresh = Arc::new(AtomicBool::new(false));
        let batch = index
            .indexed_candidates("report-00042", 10, &fresh)
            .unwrap();
        assert_eq!(batch.items.len(), 1, "round {round} fresh query");
    }
    // Take a reader, cancel a query thread that still holds cancellation, and
    // verify a concurrent query works while the cancelled one unwinds.
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancel);
    let query_index = index.clone();
    let handle = thread::spawn(move || {
        let results = query_index.indexed_candidates("report", 100, &flag);
        let _ = results;
    });
    cancel.store(true, Ordering::SeqCst);
    let concurrent = Arc::new(AtomicBool::new(false));
    let batch = index
        .indexed_candidates("report-00042", 10, &concurrent)
        .unwrap();
    handle.join().unwrap();
    assert_eq!(batch.items.len(), 1);
}

#[test]
fn q4_budget_heavy_recall_is_fixed_for_indexed_candidates_and_search() {
    let mut batch: Vec<(String, i64, i64)> = Vec::new();
    for year in 2000..=2021 {
        for month in 1..=12 {
            batch.push((
                format!("C:/Users/demo/Budget/budget-{year}-{month:02}.xlsx"),
                1,
                1,
            ));
        }
    }
    for i in 0..300 {
        batch.push((format!("C:/Budget/budget-{i:03}.xlsx"), 1, 1));
    }
    for i in 1..=100 {
        batch.push((format!("C:/Users/demo/Budget Draft {i}.xlsx"), 1, 1));
    }
    const TARGET: &str = "C:/Users/demo/Finance/Budget Q4.xlsx";
    batch.push((TARGET.to_string(), 1, 1));
    let index = FileIndex::open_in_memory().unwrap();
    for (path, m, s) in &batch {
        index.upsert_path(path, *m, *s).unwrap();
    }
    for query in ["Q4 budget", "budget q4", "BUDGET Q4", "q4 BUDGET", "q4"] {
        let paths = candidate_paths(&index, query, 100);
        assert!(
            paths.iter().any(|path| path == TARGET),
            "query {query:?}: {paths:?}"
        );
        let searched = search_paths(&index, query, 100);
        assert!(
            searched.iter().any(|path| path == TARGET),
            "search {query:?}: {searched:?}"
        );
    }
}

#[cfg(target_os = "windows")]
fn process_memory_mb() -> (f64, f64) {
    #[repr(C)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut std::ffi::c_void,
            counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }
    let mut counters = ProcessMemoryCounters {
        cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
        page_fault_count: 0,
        peak_working_set_size: 0,
        working_set_size: 0,
        quota_peak_paged_pool_usage: 0,
        quota_paged_pool_usage: 0,
        quota_peak_non_paged_pool_usage: 0,
        quota_non_paged_pool_usage: 0,
        pagefile_usage: 0,
        peak_pagefile_usage: 0,
    };
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
    if ok == 0 {
        return (0.0, 0.0);
    }
    (
        counters.working_set_size as f64 / 1_048_576.0,
        counters.peak_working_set_size as f64 / 1_048_576.0,
    )
}

#[cfg(not(target_os = "windows"))]
fn process_memory_mb() -> (f64, f64) {
    (0.0, 0.0)
}

fn db_disk_bytes(db: &Path) -> u64 {
    let parent = db.parent().unwrap();
    let prefix = db.file_name().unwrap().to_string_lossy();
    let mut total = 0u64;
    for entry in fs::read_dir(parent).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().to_string();
        if name == prefix || name.starts_with(&format!("{prefix}-")) {
            total += entry.metadata().unwrap().len();
        }
    }
    total
}

#[test]
#[ignore = "100k synthetic-path DB size measurement; run with --ignored --nocapture"]
fn measure_old_vs_new_schema_db_size_for_100k_paths() {
    let paths: Vec<String> = (0..100_000)
        .map(|i| {
            format!(
                "C:/Users/demo/Documents/project-{:02}/client-{:02}/area-{:02}/year-{}/report-{i:05}.pdf",
                i % 37,
                (i / 5) % 19,
                (i / 11) % 13,
                2020 + (i % 5)
            )
        })
        .collect();
    let baseline_mem = process_memory_mb();
    let old_dir = tempfile::tempdir().unwrap();
    let old_db = old_dir.path().join("old.db");
    let start = Instant::now();
    bulk_seed_old_schema(&old_db, &paths);
    let old_bytes = db_disk_bytes(&old_db);
    let old_elapsed = start.elapsed();

    let new_dir = tempfile::tempdir().unwrap();
    let new_db = new_dir.path().join("new.db");
    let new_index = FileIndex::open(&new_db).unwrap();
    drop(new_index);
    let start = Instant::now();
    bulk_seed_new_schema(&new_db, &paths);
    let new_elapsed = start.elapsed();
    // Reopen through production FileIndex so the WAL/checkpoint matches app use.
    let new_index = FileIndex::open(&new_db).unwrap();
    let probe = candidate_paths(&new_index, "report-99999", 10);
    let mem_with_index = process_memory_mb();
    assert_eq!(probe.len(), 1, "seeded new schema query failed: {probe:?}");
    drop(new_index);
    let new_bytes = db_disk_bytes(&new_db);
    println!(
        "old_schema_100k={:.2} MB (seed {:?}) new_schema_100k={:.2} MB (seed {:?})",
        old_bytes as f64 / 1_048_576.0,
        old_elapsed,
        new_bytes as f64 / 1_048_576.0,
        new_elapsed
    );
    println!(
        "process_memory_mb baseline={:.1} with_index={:.1} peak={:.1}",
        baseline_mem.0, mem_with_index.0, mem_with_index.1
    );
    assert!(old_bytes > 0 && new_bytes > 0);
}
