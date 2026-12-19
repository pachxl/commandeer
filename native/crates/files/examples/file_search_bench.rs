//! Focused, reproducible benchmark for the `commandeer-files` search/index stage.
//!
//! It creates a synthetic file tree in the OS temp directory, then measures:
//! - full and incremental SQLite/FTS5 index scans
//! - trigram FTS query and short-query LIKE fallback (index and service stage)
//! - active-folder recursive walk and `ExplorerSession` snapshots
//!
//! No user files, Everything process, network, or interactive desktop state is
//! touched. `FileSearchService::without_everything` is used so searches stop at
//! the files crate boundary; core ranking and UI work are intentionally excluded.
//!
//! Run with:
//! `cargo run --release --locked --manifest-path native/crates/files/Cargo.toml \
//!   --example file_search_bench -- --files 3000 --active-files 500 --samples 25`
//!
//! Filesystem cache note: the benchmark never flushes the OS file cache. A
//! "first-pass" row is the first measured access immediately after generating
//! the fixtures (the files may already be cached from creation), so it is not a
//! controlled cold-cache miss. "warm" rows follow the configured warmups.

use commandeer_files::{
    ExplorerSession, FileIndex, FileSearchService, LocationResolver, SearchLocations,
    explorer::list_files_recursive,
};
use std::collections::HashSet;
use std::fs;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const LONG_QUERY: &str = "report";
const SHORT_QUERY: &str = "go";

#[derive(Debug, Clone)]
struct Config {
    search_files: usize,
    active_files: usize,
    samples: usize,
    warmups: usize,
    search_limit: usize,
    max_walk: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            search_files: 1_200,
            active_files: 300,
            samples: 20,
            warmups: 2,
            search_limit: 100,
            max_walk: 50_000,
        }
    }
}

fn print_help() {
    println!(
        "Usage: file_search_bench [options]\n\
         \n\
         Options:\n\
           --files <N>          Synthetic files across Desktop/Documents/Downloads (default 1200)\n\
           --active-files <N>   Synthetic files in the separate active folder (default 300)\n\
           --samples <N>        Warm timed samples per scenario (default 20)\n\
           --warmups <N>        Warmup runs before timed samples (default 2)\n\
           --search-limit <N>   Search result limit, production service uses 100 (default 100)\n\
           --max-walk <N>       Active-folder entry cap, native folder view uses 50000 (default 50000)\n\
           -h, --help           Show this help"
    );
}

fn parse_usize(flag: &str, raw: &str) -> Result<usize, String> {
    raw.parse::<usize>()
        .map_err(|_| format!("invalid value for {flag}: {raw:?}"))
}

fn parse_args() -> Result<Config, String> {
    let mut config = Config::default();
    let mut args = std::env::args().skip(1);
    while let Some(raw) = args.next() {
        if raw == "-h" || raw == "--help" {
            print_help();
            std::process::exit(0);
        }
        let (flag, inline) = match raw.split_once('=') {
            Some((flag, value)) => (flag.to_string(), Some(value.to_string())),
            None => (raw, None),
        };
        let value = match inline {
            Some(value) => value,
            None => args
                .next()
                .ok_or_else(|| format!("missing value for {flag}"))?,
        };
        match flag.as_str() {
            "--files" => config.search_files = parse_usize(&flag, &value)?,
            "--active-files" => config.active_files = parse_usize(&flag, &value)?,
            "--samples" => config.samples = parse_usize(&flag, &value)?,
            "--warmups" => config.warmups = parse_usize(&flag, &value)?,
            "--search-limit" => config.search_limit = parse_usize(&flag, &value)?,
            "--max-walk" => config.max_walk = parse_usize(&flag, &value)?,
            other => return Err(format!("unknown argument: {other} (try --help)")),
        }
    }

    if config.search_files == 0 {
        return Err("--files must be greater than 0".to_string());
    }
    if config.active_files == 0 {
        return Err("--active-files must be greater than 0".to_string());
    }
    if config.samples == 0 {
        return Err("--samples must be greater than 0".to_string());
    }
    if config.search_limit == 0 {
        return Err("--search-limit must be greater than 0".to_string());
    }
    if config.max_walk == 0 {
        return Err("--max-walk must be greater than 0".to_string());
    }
    Ok(config)
}

fn synthetic_name(i: usize) -> String {
    match i % 12 {
        0 => format!("report-annual-{i:05}.pdf"),
        1 => format!("project-notes-{i:05}.md"),
        2 => format!("go-module-{i:05}.go"),
        3 => format!("logo-asset-{i:05}.png"),
        4 => format!("budget-report-{i:05}.xlsx"),
        5 => format!("meeting-notes-{i:05}.txt"),
        6 => format!("config-{i:05}.json"),
        7 => format!("readme-{i:05}.md"),
        8 => format!("invoice-{i:05}.pdf"),
        9 => format!("script-{i:05}.ps1"),
        10 => format!("telemetry-{i:05}.log"),
        _ => format!("archive-{i:05}.zip"),
    }
}

fn write_fixtures(paths: impl Iterator<Item = PathBuf>, expected: usize) -> Result<(), String> {
    let mut created_dirs = HashSet::new();
    let mut written = 0usize;
    for path in paths {
        if let Some(parent) = path.parent()
            && created_dirs.insert(parent.to_path_buf())
        {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create fixture directory {}: {e}", parent.display()))?;
        }
        fs::write(&path, b"commandeer synthetic benchmark fixture\n")
            .map_err(|e| format!("create fixture file {}: {e}", path.display()))?;
        written += 1;
    }
    if written != expected {
        return Err(format!("expected {expected} fixtures, wrote {written}"));
    }
    Ok(())
}

fn search_layout(root: &Path, count: usize) -> impl Iterator<Item = PathBuf> + '_ {
    let root_names = ["Desktop", "Documents", "Downloads"];
    (0..count).map(move |i| {
        let root = root.join(root_names[i % root_names.len()]);
        let group = (i / 12) % 24;
        let project = (i / 36) % 12;
        let sub = i % 3;
        root.join(format!("group-{group:02}"))
            .join(format!("project-{project:02}"))
            .join(format!("sub-{sub}"))
            .join(synthetic_name(i))
    })
}

fn active_layout(root: &Path, count: usize) -> impl Iterator<Item = PathBuf> + '_ {
    (0..count).map(move |i| {
        let group = (i / 12) % 24;
        let project = (i / 36) % 12;
        let sub = i % 4;
        root.join(format!("group-{group:02}"))
            .join(format!("project-{project:02}"))
            .join(format!("sub-{sub}"))
            .join(synthetic_name(i + 100_000))
    })
}

#[derive(Debug)]
struct Stats {
    count: usize,
    p50: Duration,
    p95: Duration,
    p99: Duration,
    max: Duration,
}

fn nearest_rank_percentile(sorted: &[Duration], percentile: f64) -> Duration {
    let rank = ((percentile / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

fn summarize(mut samples: Vec<Duration>) -> Stats {
    samples.sort_unstable();
    let count = samples.len();
    assert!(count > 0, "at least one timing sample is required");
    Stats {
        count,
        p50: nearest_rank_percentile(&samples, 50.0),
        p95: nearest_rank_percentile(&samples, 95.0),
        p99: nearest_rank_percentile(&samples, 99.0),
        max: samples[count - 1],
    }
}

struct Row {
    scenario: &'static str,
    cache: &'static str,
    stats: Stats,
    observed: String,
}

impl Row {
    fn print(&self) {
        println!(
            "{:<36} {:<27} {:>4} {:>10.4} {:>10.4} {:>10.4} {:>10.4}  {}",
            self.scenario,
            self.cache,
            self.stats.count,
            ms(self.stats.p50),
            ms(self.stats.p95),
            ms(self.stats.p99),
            ms(self.stats.max),
            self.observed
        );
    }
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

/// Run warmup iterations, then collect `samples` timed iterations. The closure
/// times only the operation under test and returns its observed detail so setup
/// or teardown can stay outside the measurement.
fn measure_warm<T>(
    warmups: usize,
    samples: usize,
    mut op: impl FnMut() -> Result<(Duration, T), String>,
) -> Result<(Vec<Duration>, T), String> {
    let mut last = None;
    for _ in 0..warmups {
        let (duration, value) = op()?;
        black_box(duration);
        last = Some(value);
    }
    let mut durations = Vec::with_capacity(samples);
    for _ in 0..samples {
        let (duration, value) = op()?;
        durations.push(duration);
        last = Some(value);
    }
    let value = last.ok_or_else(|| "no samples collected".to_string())?;
    Ok((durations, value))
}

fn run(config: &Config) -> Result<(), String> {
    let fixture = tempfile::Builder::new()
        .prefix("commandeer-file-bench-")
        .tempdir()
        .map_err(|e| format!("create temporary fixture directory: {e}"))?;
    let root = fixture.path();
    let search_home = root.join("home");
    let active_root = root.join("active").join("Projects");
    fs::create_dir_all(&active_root).map_err(|e| format!("create active folder: {e}"))?;

    write_fixtures(
        search_layout(&search_home, config.search_files),
        config.search_files,
    )?;
    write_fixtures(
        active_layout(&active_root, config.active_files),
        config.active_files,
    )?;

    let locations = SearchLocations::under_home(&search_home);
    let roots = locations.default_roots();
    let active_folder = active_root.to_string_lossy().into_owned();

    println!("Commandeer files benchmark (search/index stage only; no Everything/network/desktop)");
    println!(
        "Config: files={} active_files={} samples={} warmups={} search_limit={} max_walk={}",
        config.search_files,
        config.active_files,
        config.samples,
        config.warmups,
        config.search_limit,
        config.max_walk
    );
    println!(
        "Filesystem cache note: OS cache was not flushed or controlled; first-pass rows are the first measured access after fixture generation and are NOT a cold-cache miss. Warm rows follow the configured warmups."
    );
    println!(
        "Snapshot rows use ExplorerSession with an injected resolver; no foreground Explorer/desktop is read."
    );
    println!();

    let mut rows = Vec::new();

    // First measured filesystem pass: active-folder walk, then fresh SQLite scan.
    let first_walk_start = Instant::now();
    let first_walk = list_files_recursive(&active_folder, config.max_walk)?;
    let first_walk_elapsed = first_walk_start.elapsed();
    black_box(&first_walk);
    rows.push(Row {
        scenario: "active_folder_walk",
        cache: "first-pass (uncontrolled)",
        stats: summarize(vec![first_walk_elapsed]),
        observed: format!("entries={}", first_walk.len()),
    });

    let first_db = root.join("profile").join("first-index.db");
    let first_index = FileIndex::open(&first_db)?;
    let first_scan_start = Instant::now();
    let first_inserted = first_index.scan(&roots)?;
    let first_scan_elapsed = first_scan_start.elapsed();
    black_box(first_inserted);
    if first_inserted != config.search_files {
        return Err(format!(
            "expected {} indexed search files, got {first_inserted}",
            config.search_files
        ));
    }
    rows.push(Row {
        scenario: "sqlite_scan_fresh",
        cache: "first-pass (uncontrolled)",
        stats: summarize(vec![first_scan_elapsed]),
        observed: format!("indexed={first_inserted}"),
    });

    // Warm filesystem samples.
    let (walk_durations, active_entries) = measure_warm(config.warmups, config.samples, || {
        let start = Instant::now();
        let entries = list_files_recursive(&active_folder, config.max_walk)?;
        let elapsed = start.elapsed();
        let len = entries.len();
        black_box(entries);
        Ok((elapsed, len))
    })?;
    rows.push(Row {
        scenario: "active_folder_walk",
        cache: "warm",
        stats: summarize(walk_durations),
        observed: format!("entries={active_entries}"),
    });

    let fresh_db_dir = root.join("profile").join("fresh-scan-samples");
    fs::create_dir_all(&fresh_db_dir).map_err(|e| format!("create sample db directory: {e}"))?;
    let mut fresh_db_id = 0usize;
    let (fresh_scan_durations, inserted) = measure_warm(config.warmups, config.samples, || {
        let db_path = fresh_db_dir.join(format!("scan-{fresh_db_id}.db"));
        fresh_db_id += 1;
        let index = FileIndex::open(&db_path)?;
        let start = Instant::now();
        let inserted = index.scan(&roots)?;
        let elapsed = start.elapsed();
        drop(index);
        let _ = fs::remove_file(&db_path);
        Ok((elapsed, inserted))
    })?;
    rows.push(Row {
        scenario: "sqlite_scan_fresh",
        cache: "warm",
        stats: summarize(fresh_scan_durations),
        observed: format!("indexed={inserted}"),
    });

    let (rescan_durations, rescanned) = measure_warm(config.warmups, config.samples, || {
        let start = Instant::now();
        let scanned = first_index.scan(&roots)?;
        let elapsed = start.elapsed();
        Ok((elapsed, scanned))
    })?;
    rows.push(Row {
        scenario: "sqlite_scan_incremental",
        cache: "warm",
        stats: summarize(rescan_durations),
        observed: format!("scanned={rescanned}"),
    });

    // Verify both synthetic query families hit before timing them.
    let long_probe = first_index.search(LONG_QUERY, config.search_limit)?;
    let short_probe = first_index.search(SHORT_QUERY, config.search_limit)?;
    if long_probe.is_empty() || short_probe.is_empty() {
        return Err(format!(
            "synthetic queries produced no results (files={} long={} short={})",
            config.search_files,
            long_probe.len(),
            short_probe.len()
        ));
    }

    let (fts_durations, fts_hits) = measure_warm(config.warmups, config.samples, || {
        let start = Instant::now();
        let hits = first_index.search(LONG_QUERY, config.search_limit)?;
        let elapsed = start.elapsed();
        let count = hits.len();
        black_box(hits);
        Ok((elapsed, count))
    })?;
    rows.push(Row {
        scenario: "index_fts_query",
        cache: "warm",
        stats: summarize(fts_durations),
        observed: format!("query={LONG_QUERY:?} hits={fts_hits}"),
    });

    let (short_durations, short_hits) = measure_warm(config.warmups, config.samples, || {
        let start = Instant::now();
        let hits = first_index.search(SHORT_QUERY, config.search_limit)?;
        let elapsed = start.elapsed();
        let count = hits.len();
        black_box(hits);
        Ok((elapsed, count))
    })?;
    rows.push(Row {
        scenario: "index_short_query_like",
        cache: "warm",
        stats: summarize(short_durations),
        observed: format!("query={SHORT_QUERY:?} hits={short_hits}"),
    });

    let service = FileSearchService::without_everything(first_index.clone(), locations.clone());
    let (service_fts_durations, service_fts_hits) =
        measure_warm(config.warmups, config.samples, || {
            let start = Instant::now();
            let hits = service.search_files(LONG_QUERY, &[])?;
            let elapsed = start.elapsed();
            let count = hits.len();
            black_box(hits);
            Ok((elapsed, count))
        })?;
    rows.push(Row {
        scenario: "service_fts_search",
        cache: "warm",
        stats: summarize(service_fts_durations),
        observed: format!("query={LONG_QUERY:?} hits={service_fts_hits}"),
    });

    let (service_short_durations, service_short_hits) =
        measure_warm(config.warmups, config.samples, || {
            let start = Instant::now();
            let hits = service.search_files(SHORT_QUERY, &[])?;
            let elapsed = start.elapsed();
            let count = hits.len();
            black_box(hits);
            Ok((elapsed, count))
        })?;
    rows.push(Row {
        scenario: "service_short_search",
        cache: "warm",
        stats: summarize(service_short_durations),
        observed: format!("query={SHORT_QUERY:?} hits={service_short_hits}"),
    });

    // Active-folder snapshot and listing search stage.
    let active_for_resolver = active_folder.clone();
    let resolver: LocationResolver = Arc::new(move |_hwnd| Some(active_for_resolver.clone()));
    let session = ExplorerSession::new();
    let (snapshot_capture_durations, ()) = measure_warm(config.warmups, config.samples, || {
        let start = Instant::now();
        let handle = session.capture_with(1, Arc::clone(&resolver));
        if let Some(handle) = handle {
            handle
                .join()
                .map_err(|_| "snapshot worker thread panicked".to_string())?;
        }
        let location = session.location();
        let elapsed = start.elapsed();
        if location.as_deref() != Some(active_folder.as_str()) {
            return Err("snapshot did not publish the injected active folder".to_string());
        }
        Ok((elapsed, ()))
    })?;
    rows.push(Row {
        scenario: "explorer_snapshot_capture",
        cache: "warm",
        stats: summarize(snapshot_capture_durations),
        observed: "injected resolver + worker join".to_string(),
    });

    let (snapshot_read_durations, ()) = measure_warm(config.warmups, config.samples, || {
        let start = Instant::now();
        let location = session.location();
        let elapsed = start.elapsed();
        if location.as_deref() != Some(active_folder.as_str()) {
            return Err("snapshot read returned an unexpected folder".to_string());
        }
        Ok((elapsed, ()))
    })?;
    rows.push(Row {
        scenario: "explorer_snapshot_read",
        cache: "warm",
        stats: summarize(snapshot_read_durations),
        observed: "location() lock + clone".to_string(),
    });

    let (snapshot_listing_durations, snapshot_entries) =
        measure_warm(config.warmups, config.samples, || {
            let start = Instant::now();
            let location = session
                .location()
                .ok_or_else(|| "snapshot has no active folder".to_string())?;
            let entries = list_files_recursive(&location, config.max_walk)?;
            let elapsed = start.elapsed();
            let count = entries.len();
            black_box(entries);
            Ok((elapsed, count))
        })?;
    rows.push(Row {
        scenario: "snapshot_folder_listing",
        cache: "warm",
        stats: summarize(snapshot_listing_durations),
        observed: format!("entries={snapshot_entries}"),
    });

    println!(
        "{:<36} {:<27} {:>4} {:>10} {:>10} {:>10} {:>10}  observed",
        "scenario", "filesystem_cache", "n", "p50_ms", "p95_ms", "p99_ms", "max_ms"
    );
    for row in &rows {
        row.print();
    }
    println!();
    println!(
        "Summary: generated {} search files + {} active files; fresh index count {}; first-pass rows have n=1 by construction; nearest-rank percentiles over reported n.",
        config.search_files, config.active_files, first_inserted
    );

    Ok(())
}

fn main() {
    let config = match parse_args() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("error: {error}");
            std::process::exit(2);
        }
    };
    if let Err(error) = run(&config) {
        eprintln!("benchmark failed: {error}");
        std::process::exit(1);
    }
}
