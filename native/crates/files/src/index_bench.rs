//! Release-mode `#[ignore]` benchmarks for indexed filename retrieval.
//!
//! Run with:
//! `cargo test --release --manifest-path native/Cargo.toml --locked -p commandeer-files -- --ignored --nocapture bench_`

use super::*;
use std::hint::black_box;
use std::sync::Mutex as BenchMutex;
use std::time::{Duration, Instant};

/// Keep the ignored benchmarks from running their heavy 100k fixtures in
/// parallel when invoked together with `--ignored`.
static BENCH_LOCK: BenchMutex<()> = BenchMutex::new(());

pub(super) const QUERY_MIX: &[(&str, &str)] = &[
    ("report.pdf", "C:/Users/alice/Desktop/report.pdf"),
    ("budget", "C:/Users/alice/Documents/budget.xlsx"),
    (
        "q4 budget",
        "C:/Users/alice/Documents/Finance/Q4 Budget.xlsx",
    ),
    (
        "invoice april",
        "C:/Users/alice/Documents/Invoices/April Invoice.pdf",
    ),
    ("inv", "C:/Users/alice/Documents/Invoices/Invoice 0472.pdf"),
    ("re", "C:/Users/alice/Desktop/report.pdf"),
    ("a", "C:/Users/alice/Desktop/archive-2024.zip"),
    ("xlsx", "C:/Users/alice/Documents/budget.xlsx"),
    ("pdf", "C:/Users/alice/Desktop/report.pdf"),
];

const SPECIAL_PATHS: &[&str] = &[
    "C:/Users/alice/Desktop/report.pdf",
    "C:/Users/alice/Documents/budget.xlsx",
    "C:/Users/alice/Documents/Finance/Q4 Budget.xlsx",
    "C:/Users/alice/Documents/Invoices/April Invoice.pdf",
    "C:/Users/alice/Documents/Invoices/Invoice 0472.pdf",
    "C:/Users/alice/Documents/Invoices/Invoice 0473.pdf",
    "C:/Users/alice/Desktop/archive-2024.zip",
    "C:/Users/alice/Backups/report.pdf",
    "D:/Archive/2024/report.pdf",
];

pub(super) fn synthetic_paths(count: usize) -> Vec<String> {
    let mut paths = Vec::with_capacity(count);
    for &path in SPECIAL_PATHS {
        if paths.len() < count {
            paths.push(path.to_string());
        }
    }

    // A noisy Budget/ directory with 1,000 files whose basenames do not
    // mention "budget": directory-path matches must not swamp filename hits.
    let kinds = ["ledger", "statement", "receipt"];
    let exts = ["csv", "pdf", "xlsx"];
    for i in 0..1_000 {
        if paths.len() >= count {
            break;
        }
        paths.push(format!(
            "C:/Users/alice/Documents/Budget/{}-{i:04}.{}",
            kinds[i % kinds.len()],
            exts[(i / 3) % exts.len()]
        ));
    }

    let roots = [
        "C:/Users/alice/Documents",
        "C:/Users/alice/Downloads",
        "C:/Users/alice/Desktop",
        "D:/Projects",
        "D:/Archive",
    ];
    let mut i = 0usize;
    while paths.len() < count {
        if i.is_multiple_of(7) {
            paths.push(format!(
                "C:/Users/alice/AppData/Local/Temp/cache/shard-{:02}/cache-{i:06}.tmp",
                i % 32
            ));
            i += 1;
            continue;
        }
        let root = roots[i % roots.len()];
        let dir = format!(
            "{root}/project-{:02}/client-{:02}/area-{:02}/year-{}/sub-{}",
            i % 37,
            (i / 5) % 19,
            (i / 11) % 13,
            2020 + (i % 5),
            (i / 23) % 4
        );
        let n = i % 4_000;
        let name = match i % 16 {
            0 => format!("report-{n:05}.pdf"),
            1 => format!("annual-report-{n:05}.pdf"),
            2 => format!("invoice-{n:05}.pdf"),
            3 => format!("archive-{n:05}.zip"),
            4 => format!("readme-{n:05}.md"),
            5 => format!("budget-report-{n:05}.xlsx"),
            6 => format!("notes-{n:05}.txt"),
            7 => format!("config-{n:05}.json"),
            8 => format!("photo-{n:05}.png"),
            9 => format!("script-{n:05}.ps1"),
            10 => format!("April Invoice {n:04}.pdf"),
            11 => format!("Invoice {n:04}.pdf"),
            12 => format!("summary-{n:05}.xlsx"),
            13 => format!("data-{n:05}.csv"),
            14 => format!("meeting-notes-{n:05}.txt"),
            _ if n.is_multiple_of(5) => "report.pdf".to_string(),
            _ => format!("project-plan-{n:05}.md"),
        };
        paths.push(format!("{dir}/{name}"));
        i += 1;
    }
    paths
}

pub(super) fn seed_index(index: &FileIndex, paths: &[String]) {
    for chunk in paths.chunks(512) {
        let batch: Vec<(String, i64, i64)> = chunk
            .iter()
            .enumerate()
            .map(|(i, p)| (p.clone(), 1_700_000_000 + i as i64, (i % 4096) as i64))
            .collect();
        flush_batch(index, &batch).unwrap();
    }
}

fn percentile(sorted: &[Duration], pct: f64) -> Duration {
    let rank = ((pct / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

fn summarize(mut samples: Vec<Duration>) -> (Duration, Duration) {
    samples.sort_unstable();
    (percentile(&samples, 50.0), percentile(&samples, 95.0))
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn rank_of(items: &[IndexedFile], intended: &str) -> Option<usize> {
    items.iter().position(|item| item.path == intended)
}

/// Snapshot of the pre-retrieval algorithm (FTS5 bm25 over the full path with
/// post-limit short-term filtering, or a full LIKE scan for all-short queries)
/// used as a reproducible before/after baseline on the same synthetic index.
fn legacy_search(index: &FileIndex, query: &str, limit: usize) -> Result<Vec<IndexedFile>, String> {
    let terms: Vec<String> = query.split_whitespace().map(|t| t.to_lowercase()).collect();
    if terms.is_empty() {
        return Ok(vec![]);
    }
    let (long, short): (Vec<String>, Vec<String>) =
        terms.into_iter().partition(|t| t.chars().count() >= 3);
    index.with_read_conn(|conn| {
        if long.is_empty() {
            let clause = short
                .iter()
                .map(|_| "instr(path_lower, ?) > 0")
                .collect::<Vec<_>>()
                .join(" AND ");
            let sql = format!(
                "SELECT path, modified, size FROM indexed_file
                 WHERE {clause}
                 ORDER BY path_len ASC, path ASC
                 LIMIT ?"
            );
            let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
            let mut args: Vec<Value> = short.iter().map(|t| Value::Text(t.clone())).collect();
            args.push(Value::Integer(limit as i64));
            let rows = stmt
                .query_map(params_from_iter(args.iter()), |row| {
                    Ok(IndexedFile {
                        path: row.get(0)?,
                        modified: row.get(1)?,
                        size: row.get(2)?,
                    })
                })
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            return Ok(rows);
        }

        let match_expr = long
            .iter()
            .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" AND ");
        let fetch = if short.is_empty() { limit } else { limit * 5 };
        let mut stmt = conn
            .prepare(
                "SELECT i.path, i.modified, i.size
                 FROM indexed_file i
                 JOIN path_idx p ON i.rowid = p.rowid
                 WHERE p.path MATCH ?
                 ORDER BY p.rank
                 LIMIT ?",
            )
            .map_err(|e| e.to_string())?;
        let candidates: Vec<IndexedFile> = stmt
            .query_map(params![&match_expr, fetch as i64], |row| {
                Ok(IndexedFile {
                    path: row.get(0)?,
                    modified: row.get(1)?,
                    size: row.get(2)?,
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        Ok(candidates
            .into_iter()
            .filter(|file| {
                let lower = file.path.to_lowercase();
                short.iter().all(|term| lower.contains(term.as_str()))
            })
            .take(limit)
            .collect())
    })
}

fn measure<F>(warmups: usize, samples: usize, mut op: F) -> (Duration, Duration, Vec<IndexedFile>)
where
    F: FnMut() -> Vec<IndexedFile>,
{
    for _ in 0..warmups {
        let _ = op();
    }
    let mut timings = Vec::with_capacity(samples);
    let mut last = Vec::new();
    for _ in 0..samples {
        let start = Instant::now();
        let items = op();
        timings.push(start.elapsed());
        last = items;
    }
    let (p50, p95) = summarize(timings);
    (p50, p95, last)
}

#[test]
#[ignore = "release benchmark; run with --ignored --nocapture"]
fn bench_filename_search() {
    let _bench_guard = BENCH_LOCK.lock().unwrap();
    let samples = 21usize;
    let warmups = 3usize;
    let cancel = Arc::new(AtomicBool::new(false));
    for count in [10_000usize, 100_000usize] {
        let paths = synthetic_paths(count);
        assert_eq!(paths.len(), count);
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("index.db");
        let index = FileIndex::open(&db).unwrap();
        let seed_start = Instant::now();
        seed_index(&index, &paths);
        println!(
            "=== count={count} limit=100 seed={:.1}ms ===",
            ms(seed_start.elapsed())
        );
        println!(
            "{:<14} {:>9} {:>9} {:>5} {:>9} {:>9} {:>5} {:>5}",
            "query", "old_p50", "old_p95", "old_r", "new_p50", "new_p95", "new_r", "trunc"
        );
        for &(query, intended) in QUERY_MIX {
            let (old_p50, old_p95, old_last) = measure(warmups, samples, || {
                legacy_search(&index, query, 100).unwrap()
            });
            let (new_p50, new_p95, batch) = measure(warmups, samples, || {
                index.indexed_candidates(query, 100, &cancel).unwrap().items
            });
            // Warm one final batch just for the truncation flag.
            let final_batch = index.indexed_candidates(query, 100, &cancel).unwrap();
            println!(
                "{query:<14} {:>9.3} {:>9.3} {:>5} {:>9.3} {:>9.3} {:>5} {:>5}",
                ms(old_p50),
                ms(old_p95),
                rank_of(&old_last, intended).map_or("-".to_string(), |r| r.to_string()),
                ms(new_p50),
                ms(new_p95),
                rank_of(&batch, intended).map_or("-".to_string(), |r| r.to_string()),
                final_batch.truncated
            );
            debug_assert_eq!(batch.len(), final_batch.items.len());
        }
        println!();
    }
}

#[test]
#[ignore = "release benchmark; run with --ignored --nocapture"]
fn bench_concurrent_batch_insert() {
    let _bench_guard = BENCH_LOCK.lock().unwrap();
    let count = 100_000usize;
    let paths = synthetic_paths(count);
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("index.db");
    let index = FileIndex::open(&db).unwrap();
    seed_index(&index, &paths);
    let cancel = Arc::new(AtomicBool::new(false));

    let mut idle = std::collections::HashMap::new();
    for &(query, _) in QUERY_MIX {
        let (p50, p95, _) = measure(3, 11, || {
            index.indexed_candidates(query, 100, &cancel).unwrap().items
        });
        idle.insert(query, (p50, p95));
    }

    let writer_index = index.clone();
    let writer_paths: Vec<(String, i64, i64)> = (0..5_000)
        .map(|i| {
            (
                format!(
                    "C:/Users/alice/Downloads/incoming/shard-{:02}/batch-{i:05}.{}",
                    i % 16,
                    ["txt", "pdf", "xlsx", "md"][i % 4]
                ),
                1_700_000_000 + i as i64,
                i as i64,
            )
        })
        .collect();
    let writer_done = Arc::new(AtomicBool::new(false));
    let writer_done_thread = Arc::clone(&writer_done);
    let writer_start = Instant::now();
    let writer = std::thread::spawn(move || {
        for chunk in writer_paths.chunks(256) {
            flush_batch(&writer_index, chunk).unwrap();
            std::thread::sleep(Duration::from_millis(40));
        }
        writer_done_thread.store(true, Ordering::Relaxed);
    });

    let mut during: std::collections::HashMap<&str, Vec<Duration>> =
        std::collections::HashMap::new();
    for &(query, _) in QUERY_MIX {
        during.insert(query, Vec::new());
    }
    while !writer_done.load(Ordering::Relaxed) {
        for &(query, _) in QUERY_MIX {
            let start = Instant::now();
            let batch = index.indexed_candidates(query, 100, &cancel).unwrap();
            during.get_mut(query).unwrap().push(start.elapsed());
            black_box(batch);
        }
    }
    writer.join().unwrap();
    println!(
        "concurrent batch insert of 5000 paths completed in {:.1}ms",
        ms(writer_start.elapsed())
    );
    println!(
        "{:<14} {:>9} {:>9} {:>6} {:>9} {:>9}",
        "query", "idle_p50", "idle_p95", "writes", "w_p50", "w_p95"
    );
    for &(query, _) in QUERY_MIX {
        let (idle_p50, idle_p95) = idle[query];
        let samples = during.remove(query).unwrap();
        if samples.is_empty() {
            continue;
        }
        let n = samples.len();
        let (p50, p95) = summarize(samples);
        println!(
            "{query:<14} {:>9.3} {:>9.3} {:>6} {:>9.3} {:>9.3}",
            ms(idle_p50),
            ms(idle_p95),
            n,
            ms(p50),
            ms(p95)
        );
    }
}
