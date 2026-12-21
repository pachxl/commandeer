//! Self-hosted file index: SQLite + FTS5 (trigram tokenizer) with live
//! filesystem watcher. Replaces the hard dependency on voidtools Everything.
//!
//! Ported from `src-tauri/src/commands/file_index.rs` with the Tauri handle
//! replaced by explicit database paths, roots and a stoppable [`IndexManager`].
//!
//! Architecture:
//!   - `indexed_file` stores file metadata plus Rust-lowercased basename/path,
//!     stem, extension, word-start text, and lengths keyed by rowid.
//!   - `indexed_word` is a word-prefix lookup table for basename prefix/word
//!     start routes (including 1–2 char terms the trigram index cannot serve).
//!   - `name_idx` and `path_idx` are contentless FTS5 trigram tables for
//!     basename and path substring matching.
//!   - Queries run on a small pool of read-only WAL connections, tiered from
//!     exact basename through prefix/word starts, all-terms basename, and then
//!     path-only matches; the writer connection is only used for scans/deltas.
//!   - A background thread seeds the index from explicit roots and then
//!     applies watcher deltas with a small IO pacer so first-run scans are
//!     polite.
//!   - [`search::FileSearchService`](crate::search::FileSearchService) tries
//!     this index first, then Everything, then a plain walkdir fallback.

use notify::Watcher;
use rusqlite::types::Value;
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, params, params_from_iter};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering as CmpOrdering;
use std::collections::{BinaryHeap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::locations::SearchLocations;

const BATCH_SIZE: usize = 256;
const IO_PACE_MS: u64 = 2;
/// Bump when the on-disk cache schema changes. The index is a regenerable
/// cache, so a mismatch drops and recreates it instead of migrating rows.
const SCHEMA_VERSION: i64 = 4;
/// Independent read-only connections so inline queries never contend with the
/// scanner/watcher writer lock.
const READER_POOL_SIZE: usize = 2;
/// Per-connection page cache (negative = KiB), keeping the hot table/index
/// pages resident for warm inline queries.
const CACHE_SIZE_KIB: i64 = 32 * 1024;
const CANDIDATE_SELECT: &str =
    "SELECT i.rowid, i.path, i.modified, i.size, i.name_len, i.path_len ";
const SCHEMA_DDL: &str = "
    CREATE TABLE IF NOT EXISTS indexed_file (
        rowid INTEGER PRIMARY KEY,
        path TEXT UNIQUE NOT NULL,
        modified INTEGER NOT NULL,
        size INTEGER NOT NULL,
        path_lower TEXT NOT NULL,
        name TEXT NOT NULL,
        name_lower TEXT NOT NULL,
        stem_lower TEXT NOT NULL,
        ext_lower TEXT NOT NULL,
        words_lower TEXT NOT NULL,
        name_len INTEGER NOT NULL,
        path_len INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_name_cover
        ON indexed_file(name_lower, name_len, path_len, path, modified, size);
    CREATE INDEX IF NOT EXISTS idx_stem_lower ON indexed_file(stem_lower);
    CREATE INDEX IF NOT EXISTS idx_ext_order
        ON indexed_file(ext_lower, name_len, path_len, path, modified, size);
    CREATE TABLE IF NOT EXISTS indexed_word (
        word TEXT NOT NULL,
        rowid INTEGER NOT NULL,
        at_start INTEGER NOT NULL,
        PRIMARY KEY (word, rowid)
    ) WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS idx_word_rowid ON indexed_word(rowid);
    CREATE VIRTUAL TABLE IF NOT EXISTS path_idx USING fts5(
        path, content='', contentless_delete=1, tokenize='trigram'
    );
    CREATE VIRTUAL TABLE IF NOT EXISTS name_idx USING fts5(
        name, content='', contentless_delete=1, tokenize='trigram'
    );
";
/// Maximum directory depth below a configured root that is scanned/indexed.
pub const SCAN_DEPTH: usize = 8;
/// Default debounce window for watcher events.
pub const WATCH_DEBOUNCE_MS: u64 = 200;

/// Dependency, VCS, and generated-output directories that are pruned before
/// descent. Hidden entries are handled separately so this list only needs the
/// visible names that commonly dominate a recursive walk.
const SKIP_DIRS: &[&str] = &[
    "node_modules",
    "bower_components",
    "vendor",
    "Pods",
    "__pycache__",
    "venv",
    "target",
    "build",
    "dist",
    "out",
    "$RECYCLE.BIN",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexedFile {
    pub path: String,
    pub modified: i64,
    pub size: i64,
}

/// Result of [`FileIndex::indexed_candidates`]: the index-only filename
/// matches (best first) and whether more matches existed than `limit`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedBatch {
    pub items: Vec<IndexedFile>,
    pub truncated: bool,
}

impl IndexedBatch {
    fn empty() -> Self {
        Self {
            items: Vec::new(),
            truncated: false,
        }
    }
}

/// Create (or migrate) the index schema on `conn`. Split out from opening a
/// database so the DELETE-dependent code paths can be exercised against an
/// in-memory DB.
fn init_schema(conn: &Connection) -> Result<(), String> {
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|e| e.to_string())?;
    if version != SCHEMA_VERSION {
        // The index is a regenerable cache. A schema change drops all tables
        // and clears the rows atomically; the next scan repopulates in
        // batches. A concurrent reader sees either the old snapshot (whose
        // missing columns degrade to an empty result) or the new empty tables,
        // and never blocks on this transaction.
        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
        tx.execute_batch(
            "DROP TABLE IF EXISTS path_idx;
             DROP TABLE IF EXISTS name_idx;
             DROP TABLE IF EXISTS indexed_word;
             DROP INDEX IF EXISTS idx_word_rowid;
             DROP TABLE IF EXISTS indexed_file;
             DROP INDEX IF EXISTS idx_path;
             DROP INDEX IF EXISTS idx_name_lower;
             DROP INDEX IF EXISTS idx_name_cover;
             DROP INDEX IF EXISTS idx_stem_lower;
             DROP INDEX IF EXISTS idx_ext_order;",
        )
        .map_err(|e| e.to_string())?;
        tx.execute_batch(SCHEMA_DDL).map_err(|e| e.to_string())?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    } else {
        conn.execute_batch(SCHEMA_DDL).map_err(|e| e.to_string())
    }
}

fn configure_connection(conn: &Connection) -> Result<(), String> {
    conn.busy_timeout(Duration::from_millis(5_000))
        .map_err(|e| e.to_string())?;
    // WAL keeps the separate read-only query connections non-blocking while
    // the scanner/watcher write batches.
    let _: String = conn
        .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
        .map_err(|e| e.to_string())?;
    conn.execute_batch(&format!(
        "PRAGMA synchronous = NORMAL;
         PRAGMA wal_autocheckpoint = 4096;
         PRAGMA cache_size = -{CACHE_SIZE_KIB};
         PRAGMA mmap_size = 268435456;
         PRAGMA temp_store = MEMORY;"
    ))
    .map_err(|e| e.to_string())
}

fn database_file_path(conn: &Connection) -> Option<PathBuf> {
    let mut stmt = conn.prepare("PRAGMA database_list").ok()?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(1)?, row.get::<_, String>(2)?))
        })
        .ok()?;
    for row in rows.flatten() {
        if row.0 == "main" && !row.1.is_empty() {
            return Some(PathBuf::from(row.1));
        }
    }
    None
}

struct ReaderPool {
    conns: Vec<Mutex<Connection>>,
    next: AtomicUsize,
}

impl ReaderPool {
    fn open(path: &Path, count: usize) -> Result<Self, String> {
        let mut conns = Vec::with_capacity(count);
        for _ in 0..count {
            let conn = Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .map_err(|e| e.to_string())?;
            conn.execute_batch(&format!(
                "PRAGMA query_only = ON;
                 PRAGMA cache_size = -{CACHE_SIZE_KIB};
                 PRAGMA mmap_size = 268435456;
                 PRAGMA temp_store = MEMORY;"
            ))
            .map_err(|e| e.to_string())?;
            conns.push(Mutex::new(conn));
        }
        Ok(Self {
            conns,
            next: AtomicUsize::new(0),
        })
    }

    fn lock_next(&self) -> MutexGuard<'_, Connection> {
        // Prefer the first idle connection so single-threaded inline queries
        // reuse one warm page cache; a concurrent query takes the next one.
        for conn in &self.conns {
            if let Ok(guard) = conn.try_lock() {
                return guard;
            }
        }
        let index = self.next.fetch_add(1, Ordering::Relaxed) % self.conns.len();
        self.conns[index].lock().unwrap()
    }
}

#[derive(Clone)]
pub struct FileIndex {
    conn: Arc<Mutex<Connection>>,
    readers: Option<Arc<ReaderPool>>,
}

impl FileIndex {
    /// Open (or create) the index database at an explicit path, creating its
    /// parent directory if needed.
    pub fn open(db_path: impl AsRef<Path>) -> Result<Self, String> {
        let path = db_path.as_ref();
        let is_memory = path == Path::new(":memory:");
        if !is_memory
            && let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let conn = Connection::open(path).map_err(|e| e.to_string())?;
        configure_connection(&conn)?;
        init_schema(&conn)?;
        let readers = if is_memory {
            None
        } else {
            Some(Arc::new(ReaderPool::open(path, READER_POOL_SIZE)?))
        };
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            readers,
        })
    }

    /// Open `<data_dir>/file_index.db`, matching the reference storage layout.
    pub fn open_at(data_dir: impl AsRef<Path>) -> Result<Self, String> {
        let dir = data_dir.as_ref();
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        Self::open(dir.join("file_index.db"))
    }

    /// Build an in-memory index with the production schema.
    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
        init_schema(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            readers: None,
        })
    }

    /// Wrap an existing SQLite connection and ensure the schema exists.
    pub fn from_connection(conn: Connection) -> Result<Self, String> {
        configure_connection(&conn)?;
        init_schema(&conn)?;
        let readers = database_file_path(&conn)
            .filter(|path| path.exists())
            .and_then(|path| ReaderPool::open(&path, READER_POOL_SIZE).ok())
            .map(Arc::new);
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            readers,
        })
    }

    fn with_read_conn<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, String>,
    ) -> Result<T, String> {
        match &self.readers {
            Some(readers) => {
                let conn = readers.lock_next();
                f(&conn)
            }
            None => {
                let conn = self.conn.lock().unwrap();
                f(&conn)
            }
        }
    }

    /// Index-only candidate retrieval for inline (as-you-type) and explicit
    /// file search. Never touches the filesystem, Everything, or walkdir.
    /// Ordered best-first by filename relevance: exact basename, basename
    /// prefix / word starts, all terms in basename, then path-only matches.
    /// Ties break by shorter basename, shorter path, then path. `truncated` is
    /// true when more matches existed than `limit`.
    pub fn indexed_candidates(
        &self,
        query: &str,
        limit: usize,
        cancel: &Arc<AtomicBool>,
    ) -> Result<IndexedBatch, String> {
        let terms = query_terms(query);
        if terms.is_empty() || cancel.load(Ordering::Relaxed) {
            return Ok(IndexedBatch::empty());
        }
        self.with_read_conn(|conn| run_indexed_candidates(conn, &terms, limit, cancel))
    }

    /// Search the index for paths matching `query`. Returns up to `limit`
    /// candidates ordered by filename relevance (see
    /// [`Self::indexed_candidates`]). Keeps the legacy explicit-search
    /// behavior of falling back to a literal path substring scan when the
    /// inline retrieval returns nothing for a 1–2 character term.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<IndexedFile>, String> {
        let cancel = Arc::new(AtomicBool::new(false));
        let batch = self.indexed_candidates(query, limit, &cancel)?;
        if !batch.items.is_empty() {
            return Ok(batch.items);
        }
        let terms = query_terms(query);
        if terms.is_empty() || !terms.iter().any(|term| term.chars().count() < 3) {
            return Ok(vec![]);
        }
        // The fallback is best-effort legacy recall; a transient schema rebuild
        // or busy snapshot degrades to an empty result like the inline path.
        Ok(self
            .with_read_conn(|conn| like_only_search(conn, &terms, limit))
            .unwrap_or_default())
    }

    /// Run a full incremental scan over explicit `roots`: insert new files,
    /// update changed ones, and remove stale entries.
    pub fn scan(&self, roots: &[PathBuf]) -> Result<usize, String> {
        scan_index(self, roots)
    }

    /// Remove a path from the index.
    pub fn remove_path(&self, path: &str) -> Result<(), String> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let rowid: Option<i64> = tx
            .query_row(
                "SELECT rowid FROM indexed_file WHERE path = ?",
                [path],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if let Some(rowid) = rowid {
            tx.execute("DELETE FROM path_idx WHERE rowid = ?", [rowid])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM name_idx WHERE rowid = ?", [rowid])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM indexed_word WHERE rowid = ?", [rowid])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM indexed_file WHERE rowid = ?", [rowid])
                .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())
    }

    /// Add or update a single path in the index.
    pub fn upsert_path(&self, path: &str, modified: i64, size: i64) -> Result<(), String> {
        flush_batch(self, &[(path.to_string(), modified, size)])
    }

    /// Remove an exact path and every indexed descendant in one transaction.
    /// This does not inspect the filesystem: remove and rename events arrive
    /// after the old directory has disappeared, so `Path::is_dir` cannot tell
    /// whether the event represented a file or a directory.
    pub fn remove_prefix(&self, prefix: &str) -> Result<(), String> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let mut stmt = tx
            .prepare(
                "SELECT rowid FROM indexed_file
                 WHERE path = ?1 OR path LIKE ?2 ESCAPE '\\'",
            )
            .map_err(|e| e.to_string())?;
        let descendant_pattern = descendant_like_pattern(prefix);
        let rowids: Vec<i64> = stmt
            .query_map(params![prefix, descendant_pattern], |row| row.get(0))
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        drop(stmt);

        for rowid in rowids {
            tx.execute("DELETE FROM path_idx WHERE rowid = ?", [rowid])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM name_idx WHERE rowid = ?", [rowid])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM indexed_word WHERE rowid = ?", [rowid])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM indexed_file WHERE rowid = ?", [rowid])
                .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())
    }
}

fn descendant_like_pattern(prefix: &str) -> String {
    let normalized = prefix.trim_end_matches('/');
    if normalized.is_empty() {
        "/%".to_string()
    } else {
        format!("{}/%", escape_like(normalized))
    }
}

/// Literal substring search over indexed_file, used only as the legacy
/// explicit-search fallback for very short terms that inline retrieval serves
/// from the basename-prefix index. Uses stored Rust-lowercased paths so
/// Unicode casing is consistent with the indexed columns.
fn like_only_search(
    conn: &Connection,
    terms: &[String],
    limit: usize,
) -> Result<Vec<IndexedFile>, String> {
    if terms.is_empty() {
        return Ok(vec![]);
    }
    let clause = terms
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
    let mut args: Vec<Value> = terms.iter().map(|term| Value::Text(term.clone())).collect();
    args.push(Value::Integer(limit as i64));
    let rows: Vec<IndexedFile> = stmt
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
    Ok(rows)
}

fn query_terms(query: &str) -> Vec<String> {
    // Indexed paths store canonical `/` separators; normalize Windows `\`
    // in the query so pasted backslash paths match the same rows.
    let normalized = query.replace('\\', "/");
    normalized
        .split_whitespace()
        .map(|term| term.to_lowercase())
        .filter(|term| !term.is_empty())
        .collect()
}

#[derive(Debug, Clone)]
struct PreparedPath {
    path_lower: String,
    name: String,
    name_lower: String,
    stem_lower: String,
    ext_lower: String,
    words_lower: String,
    words: Vec<(String, bool)>,
    name_len: i64,
    path_len: i64,
}

impl PreparedPath {
    fn new(path: &str) -> Self {
        let path_lower = path.to_lowercase();
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_string();
        let name_lower = name.to_lowercase();
        let (stem_lower, ext_lower) = split_stem_ext(&name_lower);
        let words = extract_word_entries(&name_lower);
        let joined = words
            .iter()
            .map(|(word, _)| word.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let words_lower = format!(" {joined} ");
        let name_len = name_lower.chars().count() as i64;
        let path_len = path_lower.chars().count() as i64;
        Self {
            path_lower,
            name,
            name_lower,
            stem_lower,
            ext_lower,
            words_lower,
            words,
            name_len,
            path_len,
        }
    }
}

fn split_stem_ext(name_lower: &str) -> (String, String) {
    if let Some(dot) = name_lower.rfind('.')
        && dot > 0
        && dot + 1 < name_lower.len()
    {
        return (
            name_lower[..dot].to_string(),
            name_lower[dot + 1..].to_string(),
        );
    }
    (name_lower.to_string(), String::new())
}

fn push_word_entry(entries: &mut Vec<(String, bool)>, current: &mut String, at_start: bool) {
    if current.is_empty() {
        return;
    }
    if let Some(existing) = entries.iter_mut().find(|(word, _)| word == current) {
        existing.1 |= at_start;
    } else {
        entries.push((current.clone(), at_start));
    }
    current.clear();
}

/// Distinct lowercase alphanumeric word tokens of a basename, each paired with
/// whether one occurrence starts at byte 0 (i.e. is the basename's prefix).
fn extract_word_entries(name_lower: &str) -> Vec<(String, bool)> {
    let mut entries: Vec<(String, bool)> = Vec::new();
    let mut current = String::new();
    let mut token_start: Option<usize> = None;
    for (byte_index, ch) in name_lower.char_indices() {
        if ch.is_alphanumeric() {
            if token_start.is_none() {
                token_start = Some(byte_index);
            }
            current.push(ch);
        } else if let Some(start) = token_start.take() {
            push_word_entry(&mut entries, &mut current, start == 0);
        }
    }
    if let Some(start) = token_start {
        push_word_entry(&mut entries, &mut current, start == 0);
    }
    entries
}

#[derive(Debug)]
enum SearchStop {
    Cancelled,
    Unavailable,
    Db(String),
}

fn classify_sqlite_error(err: rusqlite::Error, cancel: &Arc<AtomicBool>) -> SearchStop {
    if cancel.load(Ordering::Relaxed) {
        return SearchStop::Cancelled;
    }
    if let rusqlite::Error::SqliteFailure(ref code, _) = err {
        match code.code {
            ErrorCode::OperationInterrupted => return SearchStop::Cancelled,
            ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked | ErrorCode::SchemaChanged => {
                return SearchStop::Unavailable;
            }
            _ => {}
        }
    }
    let message = err.to_string();
    if message.contains("no such table")
        || message.contains("no such column")
        || message.contains("no such module")
        || message.contains("database is locked")
        || message.contains("database table is locked")
        || message.contains("schema has changed")
    {
        SearchStop::Unavailable
    } else {
        SearchStop::Db(message)
    }
}

struct ProgressGuard<'a> {
    conn: &'a Connection,
}

impl Drop for ProgressGuard<'_> {
    fn drop(&mut self) {
        self.conn.progress_handler(0, None::<fn() -> bool>);
    }
}

/// Test-only hooks for deterministically exercising the progress-handler
/// interrupt path without sleeps. Thread-local so parallel tests stay
/// isolated: the progress handler runs synchronously on the querying thread.
#[cfg(test)]
mod test_hooks {
    use std::cell::Cell;

    thread_local! {
        /// When true, the progress handler sets the cancel flag on its first
        /// invocation, so a running query is interrupted mid-scan.
        static CANCEL_ON_FIRST_PROGRESS: Cell<bool> = const { Cell::new(false) };
    }

    pub(crate) fn set_cancel_on_first_progress(value: bool) {
        CANCEL_ON_FIRST_PROGRESS.with(|c| c.set(value));
    }

    pub(crate) fn should_cancel_on_first_progress() -> bool {
        CANCEL_ON_FIRST_PROGRESS.with(|c| c.get())
    }

    pub(crate) fn reset() {
        set_cancel_on_first_progress(false);
    }
}

fn install_cancel_handler<'a>(conn: &'a Connection, cancel: &Arc<AtomicBool>) -> ProgressGuard<'a> {
    let flag = Arc::clone(cancel);
    #[cfg(test)]
    let handler = move || {
        if test_hooks::should_cancel_on_first_progress() {
            flag.store(true, Ordering::Relaxed);
        }
        flag.load(Ordering::Relaxed)
    };
    #[cfg(not(test))]
    let handler = move || flag.load(Ordering::Relaxed);
    conn.progress_handler(1_000, Some(handler));
    ProgressGuard { conn }
}

#[derive(Clone)]
struct RankedFile {
    rowid: i64,
    file: IndexedFile,
    name_len: usize,
    path_len: usize,
}

impl RankedFile {
    fn key_cmp(&self, other: &Self) -> CmpOrdering {
        (
            self.name_len,
            self.path_len,
            self.file.path.as_str(),
            self.rowid,
        )
            .cmp(&(
                other.name_len,
                other.path_len,
                other.file.path.as_str(),
                other.rowid,
            ))
    }
}

impl PartialEq for RankedFile {
    fn eq(&self, other: &Self) -> bool {
        self.key_cmp(other) == CmpOrdering::Equal
    }
}

impl Eq for RankedFile {}

impl PartialOrd for RankedFile {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

impl Ord for RankedFile {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        self.key_cmp(other)
    }
}

struct TierCollector {
    remaining: usize,
    total: usize,
    seen: HashSet<i64>,
    heap: BinaryHeap<RankedFile>,
}

impl TierCollector {
    fn new(remaining: usize) -> Self {
        Self {
            remaining,
            total: 0,
            seen: HashSet::new(),
            heap: BinaryHeap::new(),
        }
    }

    fn offer(&mut self, rowid: i64, file: IndexedFile, name_len: i64, path_len: i64) {
        if !self.seen.insert(rowid) {
            return;
        }
        self.total += 1;
        if self.remaining == 0 {
            return;
        }
        let candidate = RankedFile {
            rowid,
            file,
            name_len: name_len.max(0) as usize,
            path_len: path_len.max(0) as usize,
        };
        if self.heap.len() < self.remaining {
            self.heap.push(candidate);
        } else if let Some(worst) = self.heap.peek()
            && candidate < *worst
        {
            self.heap.pop();
            self.heap.push(candidate);
        }
    }

    fn finish(self) -> (Vec<RankedFile>, bool) {
        let overflow = self.total > self.remaining;
        let mut items = self.heap.into_vec();
        items.sort_by(|a, b| a.key_cmp(b));
        (items, overflow)
    }
}

struct QuerySpec {
    sql: String,
    args: Vec<Value>,
}

impl QuerySpec {
    /// Append the tier ranking order and a row cap directly to the spec SQL
    /// so SQLite can stop early instead of streaming every matching row to
    /// Rust. This bounds the Rust-side `seen` set and path allocations to
    /// O(limit) per spec. Word-join specs can emit the same rowid once per
    /// matching word; `GROUP BY i.rowid` collapses those before the LIMIT.
    fn bounded(&self, limit: usize) -> QuerySpec {
        let needs_dedup = self.sql.contains("indexed_word");
        let sql = if needs_dedup {
            format!(
                "{} GROUP BY i.rowid ORDER BY i.name_len ASC, i.path_len ASC, i.path ASC, i.rowid ASC LIMIT ?",
                self.sql
            )
        } else {
            format!(
                "{} ORDER BY i.name_len ASC, i.path_len ASC, i.path ASC, i.rowid ASC LIMIT ?",
                self.sql
            )
        };
        let mut args = self.args.clone();
        args.push(Value::Integer(limit as i64));
        QuerySpec { sql, args }
    }
}

fn scan_candidates(
    conn: &Connection,
    sql: &str,
    args: &[Value],
    cancel: &Arc<AtomicBool>,
    mut visit: impl FnMut(i64, IndexedFile, i64, i64) -> bool,
) -> Result<(), SearchStop> {
    if cancel.load(Ordering::Relaxed) {
        return Err(SearchStop::Cancelled);
    }
    let mut stmt = conn
        .prepare(sql)
        .map_err(|e| classify_sqlite_error(e, cancel))?;
    let mut rows = stmt
        .query(params_from_iter(args.iter()))
        .map_err(|e| classify_sqlite_error(e, cancel))?;
    while let Some(row) = rows.next().map_err(|e| classify_sqlite_error(e, cancel))? {
        if cancel.load(Ordering::Relaxed) {
            return Err(SearchStop::Cancelled);
        }
        let rowid: i64 = row.get(0).map_err(|e| classify_sqlite_error(e, cancel))?;
        let path: String = row.get(1).map_err(|e| classify_sqlite_error(e, cancel))?;
        let modified: i64 = row.get(2).map_err(|e| classify_sqlite_error(e, cancel))?;
        let size: i64 = row.get(3).map_err(|e| classify_sqlite_error(e, cancel))?;
        let name_len: i64 = row.get(4).map_err(|e| classify_sqlite_error(e, cancel))?;
        let path_len: i64 = row.get(5).map_err(|e| classify_sqlite_error(e, cancel))?;
        if visit(
            rowid,
            IndexedFile {
                path,
                modified,
                size,
            },
            name_len,
            path_len,
        ) {
            break;
        }
    }
    Ok(())
}

fn query_has_match(
    conn: &Connection,
    sql: &str,
    args: &[Value],
    cancel: &Arc<AtomicBool>,
    excluded: &HashSet<i64>,
) -> Result<bool, SearchStop> {
    let mut found = false;
    scan_candidates(conn, sql, args, cancel, |rowid, _, _, _| {
        if excluded.contains(&rowid) {
            return false;
        }
        found = true;
        true
    })?;
    Ok(found)
}

fn prefix_upper_bound(prefix: &str) -> Option<String> {
    let mut chars: Vec<char> = prefix.chars().collect();
    while let Some(last) = chars.pop() {
        let mut code = last as u32 + 1;
        while code <= 0x10_FFFF {
            if let Some(next) = char::from_u32(code) {
                chars.push(next);
                return Some(chars.into_iter().collect());
            }
            code += 1;
        }
    }
    None
}

fn prefix_range_clause(column: &str, prefix: &str, args: &mut Vec<Value>) -> String {
    args.push(Value::Text(prefix.to_string()));
    let mut clause = format!("{column} >= ?");
    if let Some(upper) = prefix_upper_bound(prefix) {
        args.push(Value::Text(upper));
        clause.push_str(&format!(" AND {column} < ?"));
    }
    clause
}

fn fts_phrase(term: &str) -> String {
    format!("\"{}\"", term.replace('"', "\"\""))
}

fn extension_term(term: &str) -> Option<&str> {
    let ext = term.strip_prefix('.')?;
    if !ext.is_empty() && ext.chars().all(|c| c.is_alphanumeric()) {
        Some(ext)
    } else {
        None
    }
}

fn word_start_condition(term: &str, args: &mut Vec<Value>) -> String {
    if let Some(ext) = extension_term(term) {
        args.push(Value::Text(ext.to_string()));
        "i.ext_lower = ?".to_string()
    } else {
        args.push(Value::Text(format!(" {term}")));
        "instr(i.words_lower, ?) > 0".to_string()
    }
}

fn longest_term<'a>(terms: &'a [String], skip_extensions: bool) -> Option<&'a str> {
    let mut best: Option<&'a str> = None;
    for term in terms {
        if skip_extensions && extension_term(term).is_some() {
            continue;
        }
        if term.chars().count() < 3 {
            continue;
        }
        best = match best {
            None => Some(term.as_str()),
            Some(current) => {
                let term_len = term.chars().count();
                let current_len = current.chars().count();
                if term_len > current_len || (term_len == current_len && term.as_str() < current) {
                    Some(term.as_str())
                } else {
                    Some(current)
                }
            }
        };
    }
    best
}

fn query_specs_exact(terms: &[String]) -> Vec<QuerySpec> {
    let normalized = terms.join(" ");
    vec![QuerySpec {
        sql: format!(
            "{CANDIDATE_SELECT}FROM indexed_file i
             WHERE i.name_lower = ? OR i.stem_lower = ?"
        ),
        args: vec![Value::Text(normalized.clone()), Value::Text(normalized)],
    }]
}

const ROUTE_COUNT_CAP: i64 = 20_000;

fn count_word_prefix(
    conn: &Connection,
    term: &str,
    cancel: &Arc<AtomicBool>,
) -> Result<i64, SearchStop> {
    if cancel.load(Ordering::Relaxed) {
        return Err(SearchStop::Cancelled);
    }
    let mut args = Vec::new();
    let range = prefix_range_clause("word", term, &mut args);
    args.push(Value::Integer(ROUTE_COUNT_CAP));
    let sql = format!("SELECT COUNT(*) FROM (SELECT 1 FROM indexed_word WHERE {range} LIMIT ?)");
    conn.query_row(&sql, params_from_iter(args.iter()), |row| row.get(0))
        .map_err(|e| classify_sqlite_error(e, cancel))
}

fn count_extension(
    conn: &Connection,
    ext: &str,
    cancel: &Arc<AtomicBool>,
) -> Result<i64, SearchStop> {
    if cancel.load(Ordering::Relaxed) {
        return Err(SearchStop::Cancelled);
    }
    conn.query_row(
        "SELECT COUNT(*) FROM (SELECT 1 FROM indexed_file WHERE ext_lower = ? LIMIT ?)",
        params![ext, ROUTE_COUNT_CAP],
        |row| row.get(0),
    )
    .map_err(|e| classify_sqlite_error(e, cancel))
}

enum WordStartRoute {
    Word(String),
    Ext(String),
}

fn choose_word_start_route(
    conn: &Connection,
    terms: &[String],
    cancel: &Arc<AtomicBool>,
) -> Result<WordStartRoute, SearchStop> {
    let mut best: Option<(i64, WordStartRoute)> = None;
    for term in terms {
        let (count, route) = match extension_term(term) {
            Some(ext) => (
                count_extension(conn, ext, cancel)?,
                WordStartRoute::Ext(ext.to_string()),
            ),
            None => (
                count_word_prefix(conn, term, cancel)?,
                WordStartRoute::Word(term.clone()),
            ),
        };
        let is_better = match &best {
            None => true,
            Some((best_count, best_route)) => {
                let best_term = match best_route {
                    WordStartRoute::Word(term) | WordStartRoute::Ext(term) => term,
                };
                count < *best_count
                    || (count == *best_count
                        && (term.chars().count() > best_term.chars().count()
                            || (term.chars().count() == best_term.chars().count()
                                && term.as_str() < best_term.as_str())))
            }
        };
        if is_better {
            best = Some((count, route));
        }
    }
    Ok(best.expect("query has at least one term").1)
}

fn choose_short_word_route(
    conn: &Connection,
    terms: &[String],
    cancel: &Arc<AtomicBool>,
) -> Result<Option<String>, SearchStop> {
    let mut best: Option<(i64, String)> = None;
    for term in terms {
        if term.chars().count() >= 3 || extension_term(term).is_some() {
            continue;
        }
        let count = count_word_prefix(conn, term, cancel)?;
        let is_better = match &best {
            None => true,
            Some((best_count, best_term)) => {
                count < *best_count
                    || (count == *best_count
                        && (term.chars().count() > best_term.chars().count()
                            || (term.chars().count() == best_term.chars().count()
                                && term.as_str() < best_term.as_str())))
            }
        };
        if is_better {
            best = Some((count, term.clone()));
        }
    }
    Ok(best.map(|(_, term)| term))
}

fn query_specs_prefix_word_starts(
    conn: &Connection,
    terms: &[String],
    cancel: &Arc<AtomicBool>,
) -> Result<Vec<QuerySpec>, SearchStop> {
    let mut specs = Vec::new();
    if terms.len() == 1 {
        let term = &terms[0];
        {
            let mut args = Vec::new();
            let range = prefix_range_clause("i.name_lower", term, &mut args);
            specs.push(QuerySpec {
                sql: format!("{CANDIDATE_SELECT}FROM indexed_file i WHERE {range}"),
                args,
            });
        }
        if let Some(ext) = extension_term(term) {
            let mut args = Vec::new();
            let mut clauses = vec!["i.ext_lower = ?".to_string()];
            args.push(Value::Text(ext.to_string()));
            let range = prefix_range_clause("i.name_lower", term, &mut args);
            clauses.push(format!("NOT ({range})"));
            specs.push(QuerySpec {
                sql: format!(
                    "{CANDIDATE_SELECT}FROM indexed_file i WHERE {}",
                    clauses.join(" AND ")
                ),
                args,
            });
        } else {
            let mut args = Vec::new();
            let mut clauses = Vec::new();
            let range = prefix_range_clause("w.word", term, &mut args);
            clauses.push(range);
            // Rows whose first token is the basename prefix were already
            // collected by the name range scan above; skip them here so the
            // prefix and word-start routes stay disjoint.
            clauses.push("w.at_start = 0".to_string());
            specs.push(QuerySpec {
                sql: format!(
                    "{CANDIDATE_SELECT}FROM indexed_word w
                     JOIN indexed_file i ON i.rowid = w.rowid
                     WHERE {}",
                    clauses.join(" AND ")
                ),
                args,
            });
        }
        return Ok(specs);
    }

    let route = choose_word_start_route(conn, terms, cancel)?;
    let mut clauses = Vec::new();
    let mut args = Vec::new();
    let from;
    let skip_term: Option<&str> = match &route {
        WordStartRoute::Word(route_term) => {
            from = "indexed_word w JOIN indexed_file i ON i.rowid = w.rowid";
            let range = prefix_range_clause("w.word", route_term, &mut args);
            clauses.push(range);
            Some(route_term.as_str())
        }
        WordStartRoute::Ext(ext) => {
            from = "indexed_file i";
            clauses.push("i.ext_lower = ?".to_string());
            args.push(Value::Text(ext.clone()));
            None
        }
    };
    for term in terms {
        if let Some(skip) = skip_term
            && term == skip
        {
            continue;
        }
        clauses.push(word_start_condition(term, &mut args));
    }
    specs.push(QuerySpec {
        sql: format!(
            "{CANDIDATE_SELECT}FROM {from} WHERE {}",
            clauses.join(" AND ")
        ),
        args,
    });
    Ok(specs)
}

fn query_specs_basename(
    conn: &Connection,
    terms: &[String],
    cancel: &Arc<AtomicBool>,
) -> Result<Vec<QuerySpec>, SearchStop> {
    if terms.len() == 1 && terms[0].chars().count() < 3 {
        return Ok(Vec::new());
    }
    let short_route = choose_short_word_route(conn, terms, cancel)?;
    let mut clauses = Vec::new();
    let mut args = Vec::new();
    let from;
    if let Some(term) = short_route {
        from = "indexed_word w JOIN indexed_file i ON i.rowid = w.rowid";
        let range = prefix_range_clause("w.word", &term, &mut args);
        clauses.push(range);
    } else if let Some(term) = longest_term(terms, false) {
        from = "name_idx n JOIN indexed_file i ON i.rowid = n.rowid";
        clauses.push("n.name MATCH ?".to_string());
        args.push(Value::Text(fts_phrase(term)));
    } else {
        from = "indexed_file i";
    }
    for term in terms {
        clauses.push("instr(i.name_lower, ?) > 0".to_string());
        args.push(Value::Text(term.clone()));
    }
    Ok(vec![QuerySpec {
        sql: format!(
            "{CANDIDATE_SELECT}FROM {from} WHERE {}",
            clauses.join(" AND ")
        ),
        args,
    }])
}

fn query_specs_path(terms: &[String]) -> Vec<QuerySpec> {
    if terms.len() == 1 && terms[0].chars().count() < 3 {
        return Vec::new();
    }
    let mut clauses = Vec::new();
    let mut args = Vec::new();
    let from;
    if let Some(term) = longest_term(terms, false) {
        from = "path_idx p JOIN indexed_file i ON i.rowid = p.rowid";
        clauses.push("p.path MATCH ?".to_string());
        args.push(Value::Text(fts_phrase(term)));
    } else {
        from = "indexed_file i";
    }
    for term in terms {
        clauses.push("instr(i.path_lower, ?) > 0".to_string());
        args.push(Value::Text(term.clone()));
    }
    vec![QuerySpec {
        sql: format!(
            "{CANDIDATE_SELECT}FROM {from} WHERE {}",
            clauses.join(" AND ")
        ),
        args,
    }]
}

fn execute_indexed_search(
    conn: &Connection,
    terms: &[String],
    limit: usize,
    cancel: &Arc<AtomicBool>,
) -> Result<IndexedBatch, SearchStop> {
    let mut items: Vec<IndexedFile> = Vec::new();
    let mut selected: HashSet<i64> = HashSet::new();
    let mut truncated = false;

    for tier_index in 0..4 {
        if cancel.load(Ordering::Relaxed) {
            return Err(SearchStop::Cancelled);
        }
        let specs = match tier_index {
            0 => query_specs_exact(terms),
            1 => query_specs_prefix_word_starts(conn, terms, cancel)?,
            2 => query_specs_basename(conn, terms, cancel)?,
            _ => query_specs_path(terms),
        };
        if items.len() >= limit {
            let mut found = false;
            for spec in &specs {
                if query_has_match(conn, &spec.sql, &spec.args, cancel, &selected)? {
                    found = true;
                    break;
                }
            }
            if found {
                truncated = true;
                break;
            }
            continue;
        }

        let remaining = limit - items.len();
        let mut collector = TierCollector::new(remaining);
        for spec in &specs {
            // Rows selected by earlier tiers can match again and are skipped
            // below, so the cap must leave room for all of them plus one more
            // row to detect overflow: `items.len() + remaining + 1`.
            let bounded = spec.bounded(limit.saturating_add(1));
            scan_candidates(
                conn,
                &bounded.sql,
                &bounded.args,
                cancel,
                |rowid, file, name_len, path_len| {
                    if selected.contains(&rowid) {
                        return false;
                    }
                    collector.offer(rowid, file, name_len, path_len);
                    false
                },
            )?;
        }
        let (ranked, overflow) = collector.finish();
        for item in ranked {
            selected.insert(item.rowid);
            items.push(item.file);
        }
        if overflow {
            truncated = true;
            break;
        }
    }

    Ok(IndexedBatch { items, truncated })
}

fn run_indexed_candidates(
    conn: &Connection,
    terms: &[String],
    limit: usize,
    cancel: &Arc<AtomicBool>,
) -> Result<IndexedBatch, String> {
    let guard = install_cancel_handler(conn, cancel);
    let result = {
        // One deferred read transaction across all tiers so a watcher commit
        // cannot land between tier queries and produce a torn snapshot.
        // `Transaction` rolls back on drop (RAII), so the transaction always
        // ends — on success, error, or cancellation.
        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
        execute_indexed_search(&tx, terms, limit, cancel)
    };
    drop(guard);
    match result {
        Ok(batch) => Ok(batch),
        Err(SearchStop::Cancelled) | Err(SearchStop::Unavailable) => Ok(IndexedBatch::empty()),
        Err(SearchStop::Db(message)) => Err(message),
    }
}

/// Escape the LIKE metacharacters `%`, `_`, and the escape char itself so a term
/// is matched literally. Pairs with `ESCAPE '\'` in the query.
fn escape_like(term: &str) -> String {
    term.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn is_significant_event(event: &notify::Event) -> bool {
    use notify::EventKind::*;
    use notify::event::ModifyKind;
    match event.kind {
        Create(_) | Remove(_) => true,
        Modify(ModifyKind::Data(_)) => true,
        Modify(ModifyKind::Metadata(_)) => false,
        Modify(ModifyKind::Name(_)) => true,
        Modify(ModifyKind::Other) => true,
        Modify(ModifyKind::Any) => true,
        Any | Access(_) | Other => true,
    }
}

fn should_skip_name(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy();
    name.starts_with('.') || SKIP_DIRS.iter().any(|skip| name.eq_ignore_ascii_case(skip))
}

/// Whether a path is inside a configured root, within the scan-depth cap, and
/// contains no ignored component below that root. An explicitly configured
/// hidden root remains valid; only its descendants are evaluated.
fn should_index_in_roots(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| {
        let Ok(relative) = path.strip_prefix(root) else {
            return false;
        };
        relative.components().count() <= SCAN_DEPTH
            && relative
                .components()
                .all(|component| !should_skip_name(component.as_os_str()))
    })
}

/// Read `search_paths` from an explicit config file, falling back to the
/// injected default roots when absent, invalid, or empty.
pub fn read_search_roots(config_path: &Path, locations: &SearchLocations) -> Vec<PathBuf> {
    if !config_path.exists() {
        return locations.default_roots();
    }
    let raw = fs::read_to_string(config_path).unwrap_or_default();
    let config: serde_json::Value = serde_json::from_str(&raw).unwrap_or_default();
    if let Some(arr) = config.get("search_paths").and_then(|v| v.as_array()) {
        let paths: Vec<String> = arr
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect();
        if !paths.is_empty() {
            return locations.collect_roots(&paths);
        }
    }
    locations.default_roots()
}

/// Run a full incremental scan: insert new files, update changed ones, and
/// remove entries whose paths no longer exist.
pub fn scan_index(index: &FileIndex, roots: &[PathBuf]) -> Result<usize, String> {
    let start = Instant::now();
    let mut batch: Vec<(String, i64, i64)> = Vec::with_capacity(BATCH_SIZE);
    let mut inserted = 0usize;

    // Gather current indexed paths so we can detect deletions.
    let existing: HashSet<String> = {
        let conn = index.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT path FROM indexed_file")
            .map_err(|e| e.to_string())?;
        let rows: Vec<String> = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        rows.into_iter().collect()
    };
    let mut seen: HashSet<String> = HashSet::with_capacity(existing.len());

    for root in roots {
        if !root.exists() {
            continue;
        }
        let walker = walkdir::WalkDir::new(root)
            .max_depth(SCAN_DEPTH)
            .follow_links(false)
            .into_iter()
            .filter_entry(|entry| entry.depth() == 0 || !should_skip_name(entry.file_name()))
            .filter_map(|e| e.ok());

        for entry in walker {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            if !should_index_in_roots(path, roots) {
                continue;
            }
            let path_str = path.to_string_lossy().replace('\\', "/");
            seen.insert(path_str.clone());

            let meta = match entry.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let size = meta.len() as i64;

            batch.push((path_str, modified, size));
            if batch.len() >= BATCH_SIZE {
                flush_batch(index, &batch)?;
                inserted += batch.len();
                batch.clear();
                thread::sleep(Duration::from_millis(IO_PACE_MS));
            }
        }
    }

    if !batch.is_empty() {
        flush_batch(index, &batch)?;
        inserted += batch.len();
    }

    // Remove stale paths.
    let stale: Vec<String> = existing.difference(&seen).cloned().collect();
    let removed = stale.len();
    for path in stale {
        index.remove_path(&path)?;
    }

    eprintln!(
        "File index scan complete: {} inserted/updated, {} removed in {:?}",
        inserted,
        removed,
        start.elapsed()
    );
    Ok(inserted)
}

fn flush_batch(index: &FileIndex, batch: &[(String, i64, i64)]) -> Result<(), String> {
    let mut conn = index.conn.lock().unwrap();
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    {
        let mut select_existing = tx
            .prepare("SELECT rowid, modified, size FROM indexed_file WHERE path = ?")
            .map_err(|e| e.to_string())?;
        let mut delete_path = tx
            .prepare("DELETE FROM path_idx WHERE rowid = ?")
            .map_err(|e| e.to_string())?;
        let mut delete_name = tx
            .prepare("DELETE FROM name_idx WHERE rowid = ?")
            .map_err(|e| e.to_string())?;
        let mut delete_words = tx
            .prepare("DELETE FROM indexed_word WHERE rowid = ?")
            .map_err(|e| e.to_string())?;
        let mut delete_file = tx
            .prepare("DELETE FROM indexed_file WHERE rowid = ?")
            .map_err(|e| e.to_string())?;
        let mut insert_file = tx
            .prepare(
                "INSERT INTO indexed_file(
                    path, modified, size, path_lower, name, name_lower, stem_lower,
                    ext_lower, words_lower, name_len, path_len
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .map_err(|e| e.to_string())?;
        let mut insert_path = tx
            .prepare("INSERT INTO path_idx(rowid, path) VALUES (?, ?)")
            .map_err(|e| e.to_string())?;
        let mut insert_name = tx
            .prepare("INSERT INTO name_idx(rowid, name) VALUES (?, ?)")
            .map_err(|e| e.to_string())?;
        let mut insert_word = tx
            .prepare("INSERT INTO indexed_word(word, rowid, at_start) VALUES (?, ?, ?)")
            .map_err(|e| e.to_string())?;

        for (path, modified, size) in batch {
            let existing: Option<(i64, i64, i64)> = select_existing
                .query_row([path], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                .optional()
                .map_err(|e| e.to_string())?;
            match existing {
                // Unchanged since last scan: skip. Avoids needless delete+insert
                // churn, which would also accumulate FTS5 tombstones over time.
                Some((_, m, s)) if m == *modified && s == *size => continue,
                Some((rowid, _, _)) => {
                    delete_path.execute([rowid]).map_err(|e| e.to_string())?;
                    delete_name.execute([rowid]).map_err(|e| e.to_string())?;
                    delete_words.execute([rowid]).map_err(|e| e.to_string())?;
                    delete_file.execute([rowid]).map_err(|e| e.to_string())?;
                }
                None => {}
            }
            let prepared = PreparedPath::new(path);
            insert_file
                .execute(params![
                    path,
                    modified,
                    size,
                    prepared.path_lower,
                    prepared.name,
                    prepared.name_lower,
                    prepared.stem_lower,
                    prepared.ext_lower,
                    prepared.words_lower,
                    prepared.name_len,
                    prepared.path_len
                ])
                .map_err(|e| e.to_string())?;
            let rowid = tx.last_insert_rowid();
            insert_path
                .execute(params![rowid, prepared.path_lower])
                .map_err(|e| e.to_string())?;
            insert_name
                .execute(params![rowid, prepared.name_lower])
                .map_err(|e| e.to_string())?;
            for (word, at_start) in &prepared.words {
                insert_word
                    .execute(params![word, rowid, *at_start as i64])
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    tx.commit().map_err(|e| e.to_string())
}

fn normalized_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn file_metadata(path: &Path) -> Option<(i64, i64)> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    Some((modified, meta.len() as i64))
}

fn remaining_scan_depth(path: &Path, roots: &[PathBuf]) -> Option<usize> {
    roots
        .iter()
        .filter_map(|root| path.strip_prefix(root).ok())
        .map(|relative| relative.components().count())
        .min()
        .and_then(|depth| SCAN_DEPTH.checked_sub(depth))
}

fn indexed_paths_under(index: &FileIndex, prefix: &str) -> Result<HashSet<String>, String> {
    let conn = index.conn.lock().unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT path FROM indexed_file
             WHERE path = ?1 OR path LIKE ?2 ESCAPE '\\'",
        )
        .map_err(|e| e.to_string())?;
    let descendant_pattern = descendant_like_pattern(prefix);
    let paths = stmt
        .query_map(params![prefix, descendant_pattern], |row| row.get(0))
        .map_err(|e| e.to_string())?
        .collect::<Result<HashSet<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(paths)
}

/// Reconcile an existing directory and all indexable descendants. Native
/// watchers are allowed to report only the directory for a bulk create or
/// rename, so handling just `event.paths` would miss the files below it.
fn reconcile_subtree(index: &FileIndex, directory: &Path, roots: &[PathBuf]) -> Result<(), String> {
    let directory_str = normalized_path(directory);
    let existing = indexed_paths_under(index, &directory_str)?;
    let mut seen = HashSet::with_capacity(existing.len());
    let Some(max_depth) = remaining_scan_depth(directory, roots) else {
        return index.remove_prefix(&directory_str);
    };

    let walker = walkdir::WalkDir::new(directory)
        .max_depth(max_depth)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| entry.depth() == 0 || !should_skip_name(entry.file_name()))
        .filter_map(|entry| entry.ok());
    let mut batch = Vec::with_capacity(BATCH_SIZE);
    for entry in walker {
        let path = entry.path();
        if !path.is_file() || !should_index_in_roots(path, roots) {
            continue;
        }
        let Some((modified, size)) = file_metadata(path) else {
            continue;
        };
        let path = normalized_path(path);
        seen.insert(path.clone());
        batch.push((path, modified, size));
        if batch.len() >= BATCH_SIZE {
            flush_batch(index, &batch)?;
            batch.clear();
        }
    }
    if !batch.is_empty() {
        flush_batch(index, &batch)?;
    }

    for stale in existing.difference(&seen) {
        index.remove_path(stale)?;
    }
    Ok(())
}

fn reconcile_path(index: &FileIndex, path: &Path, roots: &[PathBuf]) -> Result<(), String> {
    let path_str = normalized_path(path);
    if !should_index_in_roots(path, roots) {
        return index.remove_prefix(&path_str);
    }
    if path.is_file() {
        if let Some((modified, size)) = file_metadata(path) {
            return index.upsert_path(&path_str, modified, size);
        }
    } else if path.is_dir() {
        return reconcile_subtree(index, path, roots);
    }

    // Missing paths can be either files or directories. Remove the prefix so
    // both cases are correct without relying on post-removal metadata.
    index.remove_prefix(&path_str)
}

#[cfg(test)]
fn collect_debounced_events(
    rx: &mpsc::Receiver<notify::Event>,
    first: notify::Event,
    quiet_period: Duration,
) -> Vec<notify::Event> {
    let mut events = vec![first];
    while let Ok(event) = rx.recv_timeout(quiet_period) {
        events.push(event);
    }
    events
}

/// Debounce variant that periodically checks a stop flag so [`IndexManager`]
/// can shut down promptly even while waiting for a quiet period.
fn collect_debounced_events_until(
    rx: &mpsc::Receiver<notify::Event>,
    first: notify::Event,
    quiet_period: Duration,
    stop: &AtomicBool,
) -> Option<Vec<notify::Event>> {
    let mut events = vec![first];
    let mut deadline = Instant::now() + quiet_period;
    loop {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        let now = Instant::now();
        if now >= deadline {
            return Some(events);
        }
        let wait = (deadline - now).min(Duration::from_millis(50));
        match rx.recv_timeout(wait) {
            Ok(event) => {
                events.push(event);
                deadline = Instant::now() + quiet_period;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Some(events),
        }
    }
}

/// Lifecycle notification emitted by [`IndexManager`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndexEvent {
    /// The initial scan finished (even if it returned an error, matching the
    /// reference which still announced readiness).
    Ready {
        inserted: usize,
        scan_error: Option<String>,
    },
    /// The platform watcher was created and watch requests were issued.
    WatcherStarted,
    /// The platform watcher could not be created; the manager thread exits.
    WatcherFailed(String),
}

/// Stoppable index manager: scans once, announces readiness, then watches the
/// explicit roots and applies deltas until stopped or dropped.
pub struct IndexManager {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    events: Mutex<Receiver<IndexEvent>>,
}

impl IndexManager {
    /// Spawn the index manager for explicit `roots` with a custom debounce.
    pub fn start(
        index: FileIndex,
        roots: Vec<PathBuf>,
        debounce: Duration,
    ) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let (event_tx, event_rx) = mpsc::channel();
        let thread_stop = Arc::clone(&stop);
        let join = thread::Builder::new()
            .name("commandeer-file-index".to_string())
            .spawn(move || run_manager(index, roots, debounce, thread_stop, event_tx))
            .map_err(|error| format!("failed to start file index manager: {error}"))?;
        Ok(Self {
            stop,
            join: Some(join),
            events: Mutex::new(event_rx),
        })
    }

    /// Spawn with the reference 200 ms watcher debounce.
    pub fn start_default(index: FileIndex, roots: Vec<PathBuf>) -> Result<Self, String> {
        Self::start(index, roots, Duration::from_millis(WATCH_DEBOUNCE_MS))
    }

    /// Resolve roots from an injected config file and start the manager.
    pub fn start_from_config(
        index: FileIndex,
        config_path: &Path,
        locations: &SearchLocations,
    ) -> Result<Self, String> {
        let roots = read_search_roots(config_path, locations);
        Self::start_default(index, roots)
    }

    /// Non-blocking poll for the next lifecycle event.
    pub fn try_recv_event(&self) -> Result<IndexEvent, TryRecvError> {
        self.events.lock().unwrap().try_recv()
    }

    /// Wait up to `timeout` for the next lifecycle event.
    pub fn recv_event_timeout(&self, timeout: Duration) -> Result<IndexEvent, String> {
        match self.events.lock().unwrap().recv_timeout(timeout) {
            Ok(event) => Ok(event),
            Err(RecvTimeoutError::Timeout) => Err("timed out waiting for index event".to_string()),
            Err(RecvTimeoutError::Disconnected) => {
                Err("file index manager stopped before sending an event".to_string())
            }
        }
    }

    fn stop_inner(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }

    /// Stop the watcher thread and wait for it to exit.
    pub fn stop(mut self) {
        self.stop_inner();
    }
}

impl Drop for IndexManager {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

fn run_manager(
    index: FileIndex,
    roots: Vec<PathBuf>,
    debounce: Duration,
    stop: Arc<AtomicBool>,
    events: mpsc::Sender<IndexEvent>,
) {
    let scan = scan_index(&index, &roots);
    let (inserted, scan_error) = match scan {
        Ok(inserted) => (inserted, None),
        Err(error) => (0, Some(error)),
    };
    let _ = events.send(IndexEvent::Ready {
        inserted,
        scan_error,
    });

    if stop.load(Ordering::Relaxed) {
        return;
    }

    // Set up filesystem watcher.
    let (tx, rx) = mpsc::channel();
    let mut watcher = match notify::recommended_watcher(move |res| {
        if let Ok(event) = res
            && is_significant_event(&event)
        {
            let _ = tx.send(event);
        }
    }) {
        Ok(watcher) => watcher,
        Err(error) => {
            eprintln!("File watcher failed to start: {error}");
            let _ = events.send(IndexEvent::WatcherFailed(error.to_string()));
            return;
        }
    };

    for root in &roots {
        if root.exists() {
            let _ = watcher.watch(root, notify::RecursiveMode::Recursive);
        }
    }
    let _ = events.send(IndexEvent::WatcherStarted);

    // Debounce and apply watcher deltas.
    while !stop.load(Ordering::Relaxed) {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(event) => {
                let Some(pending) = collect_debounced_events_until(&rx, event, debounce, &stop)
                else {
                    break;
                };
                for event in pending {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    if let Err(error) = apply_event(&index, &roots, &event) {
                        eprintln!("File watcher event failed: {error}");
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(watcher);
}

/// Apply one notify event to the index using the reference reconciliation
/// rules (recursive directory create/rename/remove handling).
pub fn apply_event(
    index: &FileIndex,
    roots: &[PathBuf],
    event: &notify::Event,
) -> Result<(), String> {
    if event.need_rescan() {
        scan_index(index, roots)?;
        return Ok(());
    }

    match &event.kind {
        notify::EventKind::Create(_) => {
            for path in &event.paths {
                reconcile_path(index, path, roots)?;
            }
        }
        notify::EventKind::Remove(_) => {
            for path in &event.paths {
                index.remove_prefix(&normalized_path(path))?;
            }
        }
        notify::EventKind::Modify(notify::event::ModifyKind::Name(_)) => {
            // A paired rename has the old path first and new path last. Remove
            // the entire old subtree, then reconcile the new path recursively.
            if event.paths.len() >= 2 {
                index.remove_prefix(&normalized_path(&event.paths[0]))?;
                reconcile_path(index, &event.paths[event.paths.len() - 1], roots)?;
            } else {
                // Some backends emit rename-from and rename-to separately. A
                // missing path is removed; an existing path is reconciled.
                for path in &event.paths {
                    reconcile_path(index, path, roots)?;
                }
            }
        }
        notify::EventKind::Modify(_)
        | notify::EventKind::Any
        | notify::EventKind::Access(_)
        | notify::EventKind::Other => {
            for path in &event.paths {
                reconcile_path(index, path, roots)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "index_bench.rs"]
mod benchmarks;

#[cfg(test)]
mod tests {
    use super::*;
    use notify::EventKind;
    use notify::event::{CreateKind, ModifyKind, RemoveKind, RenameMode};
    use rusqlite::Connection;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    static NEXT_TEMP_DIR: AtomicUsize = AtomicUsize::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let id = NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "commandeer-file-index-test-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Build a FileIndex backed by an in-memory DB with the real schema, so the
    /// DELETE-dependent methods run exactly as they do in production.
    fn mem_index() -> FileIndex {
        let conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        FileIndex {
            conn: Arc::new(Mutex::new(conn)),
            readers: None,
        }
    }

    fn paths(items: &[IndexedFile]) -> Vec<String> {
        items.iter().map(|i| i.path.clone()).collect()
    }

    fn all_paths(index: &FileIndex) -> Vec<String> {
        let conn = index.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT path FROM indexed_file ORDER BY path")
            .unwrap();
        stmt.query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    }

    fn write_test_file(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"test").unwrap();
    }

    /// Guards the file-index schema: the FTS5 table MUST support DELETE by
    /// rowid, or every incremental update, rename, removal, and re-scan after
    /// the first population silently fails. A plain contentless (`content=''`)
    /// table rejects DELETE; `contentless_delete=1` is what makes it work.
    #[test]
    fn fts5_schema_supports_delete() {
        let conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        conn.execute("INSERT INTO path_idx(path) VALUES ('hello/world.txt')", [])
            .unwrap();
        let rowid = conn.last_insert_rowid();
        conn.execute("DELETE FROM path_idx WHERE rowid = ?", [rowid])
            .expect("FTS5 index must support DELETE by rowid");
    }

    /// The end-to-end lifecycle: insert, re-scan (the path that used to fail),
    /// update, remove, and prune-missing all work against the live schema.
    #[test]
    fn full_lifecycle_of_index_mutations() {
        let index = mem_index();
        let batch = vec![
            ("home/user/report.txt".to_string(), 100, 10),
            ("home/user/photo.png".to_string(), 200, 20),
        ];

        // First population (all INSERTs).
        flush_batch(&index, &batch).unwrap();
        assert_eq!(
            paths(&index.search("report", 10).unwrap()),
            vec!["home/user/report.txt"]
        );

        // Re-scan with identical data: this is the exact path that errored on a
        // contentless table. Must succeed and not duplicate rows.
        flush_batch(&index, &batch).unwrap();
        assert_eq!(index.search("photo", 10).unwrap().len(), 1);

        // Update an existing file (changed mtime/size) — hits the delete+insert
        // branch that a contentless table rejected.
        let updated = vec![("home/user/report.txt".to_string(), 999, 55)];
        flush_batch(&index, &updated).unwrap();
        let found = index.search("report", 10).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].modified, 999);
        assert_eq!(found[0].size, 55);

        // Watcher-style single upsert, update, then removal.
        index.upsert_path("home/user/notes.md", 300, 30).unwrap();
        index.upsert_path("home/user/notes.md", 400, 40).unwrap();
        let notes = index.search("notes", 10).unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].modified, 400);
        assert_eq!(notes[0].size, 40);
        index.remove_path("home/user/notes.md").unwrap();
        assert!(index.search("notes", 10).unwrap().is_empty());

        // Removing a directory event must clear every descendant without
        // relying on that now-missing directory's metadata.
        index.remove_prefix("home/user").unwrap();
        assert!(index.search("report", 10).unwrap().is_empty());
    }

    #[test]
    fn scan_prunes_hidden_and_build_heavy_subtrees() {
        let root = TestDir::new();
        write_test_file(&root.path().join("visible/report.txt"));
        write_test_file(&root.path().join(".hidden/secret.txt"));
        write_test_file(&root.path().join("node_modules/package/index.js"));
        write_test_file(&root.path().join("target/debug/binary"));
        write_test_file(&root.path().join("build/generated.txt"));

        let index = mem_index();
        scan_index(&index, &[root.path().to_path_buf()]).unwrap();

        assert_eq!(
            all_paths(&index),
            vec![normalized_path(&root.path().join("visible/report.txt"))]
        );
    }

    #[test]
    fn watcher_reconciles_directory_create_rename_and_remove() {
        let root = TestDir::new();
        let old_dir = root.path().join("old-folder");
        let old_file = old_dir.join("nested/report.txt");
        write_test_file(&old_file);
        let roots = vec![root.path().to_path_buf()];
        let index = mem_index();

        let create =
            notify::Event::new(EventKind::Create(CreateKind::Folder)).add_path(old_dir.clone());
        apply_event(&index, &roots, &create).unwrap();
        assert_eq!(all_paths(&index), vec![normalized_path(&old_file)]);

        let new_dir = root.path().join("new-folder");
        fs::rename(&old_dir, &new_dir).unwrap();
        let new_file = new_dir.join("nested/report.txt");
        let rename = notify::Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
            .add_path(old_dir)
            .add_path(new_dir.clone());
        apply_event(&index, &roots, &rename).unwrap();
        assert_eq!(all_paths(&index), vec![normalized_path(&new_file)]);

        fs::remove_dir_all(&new_dir).unwrap();
        let remove = notify::Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(new_dir);
        apply_event(&index, &roots, &remove).unwrap();
        assert!(all_paths(&index).is_empty());
    }

    #[test]
    fn watcher_uses_the_same_exclusions_as_the_scanner() {
        let root = TestDir::new();
        let ignored = root.path().join("node_modules/package/index.js");
        write_test_file(&ignored);
        let roots = vec![root.path().to_path_buf()];
        let index = mem_index();

        let create = notify::Event::new(EventKind::Create(CreateKind::File)).add_path(ignored);
        apply_event(&index, &roots, &create).unwrap();

        assert!(all_paths(&index).is_empty());
    }

    #[test]
    fn prefix_removal_stays_on_directory_boundaries_and_escapes_like_syntax() {
        let index = mem_index();
        flush_batch(
            &index,
            &[
                ("home/user/project/file.txt".to_string(), 1, 1),
                ("home/user/project-copy/keep.txt".to_string(), 1, 1),
                ("home/user/100%/remove.txt".to_string(), 1, 1),
                ("home/user/100-percent/keep.txt".to_string(), 1, 1),
            ],
        )
        .unwrap();

        index.remove_prefix("home/user/project").unwrap();
        index.remove_prefix("home/user/100%").unwrap();

        assert_eq!(
            all_paths(&index),
            vec![
                "home/user/100-percent/keep.txt".to_string(),
                "home/user/project-copy/keep.txt".to_string(),
            ]
        );
    }

    #[test]
    fn debounce_preserves_every_queued_event() {
        let (tx, rx) = std::sync::mpsc::channel();
        let first = notify::Event::new(EventKind::Create(CreateKind::File))
            .add_path(PathBuf::from("first.txt"));
        for name in ["second.txt", "third.txt"] {
            tx.send(
                notify::Event::new(EventKind::Create(CreateKind::File))
                    .add_path(PathBuf::from(name)),
            )
            .unwrap();
        }

        let events = collect_debounced_events(&rx, first, Duration::from_millis(1));

        assert_eq!(events.len(), 3);
        assert_eq!(events[0].paths[0], PathBuf::from("first.txt"));
        assert_eq!(events[1].paths[0], PathBuf::from("second.txt"));
        assert_eq!(events[2].paths[0], PathBuf::from("third.txt"));
    }

    /// Whitespace-separated terms are ANDed independently, so a query whose
    /// words live in different path segments still matches — the old
    /// whole-query-as-one-phrase behavior could not do this.
    #[test]
    fn multi_word_terms_are_anded() {
        let index = mem_index();
        flush_batch(
            &index,
            &[
                ("home/user/downloads/report.pdf".to_string(), 1, 1),
                ("home/user/desktop/notes.txt".to_string(), 2, 2),
            ],
        )
        .unwrap();

        // "downloads" and "pdf" are in different segments; both must match.
        assert_eq!(
            paths(&index.search("downloads pdf", 10).unwrap()),
            vec!["home/user/downloads/report.pdf"]
        );
        // Order-independent.
        assert_eq!(
            paths(&index.search("pdf downloads", 10).unwrap()),
            vec!["home/user/downloads/report.pdf"]
        );
        // A term present in neither → no match.
        assert!(index.search("downloads doc", 10).unwrap().is_empty());
    }

    /// Queries under the trigram minimum (3 chars) used to return nothing; the
    /// LIKE fallback now serves them.
    #[test]
    fn short_query_falls_back_to_like() {
        let index = mem_index();
        flush_batch(
            &index,
            &[
                ("home/user/go.txt".to_string(), 1, 1),
                ("home/user/rust.rs".to_string(), 2, 2),
            ],
        )
        .unwrap();

        assert_eq!(
            paths(&index.search("go", 10).unwrap()),
            vec!["home/user/go.txt"]
        );
        // Still case-insensitive.
        assert_eq!(
            paths(&index.search("GO", 10).unwrap()),
            vec!["home/user/go.txt"]
        );
    }

    /// A long trigram term combined with a short LIKE term: the short term
    /// filters the trigram candidates rather than being dropped.
    #[test]
    fn mixed_long_and_short_terms() {
        let index = mem_index();
        flush_batch(
            &index,
            &[
                ("home/user/downloads/readme.md".to_string(), 1, 1),
                ("home/user/downloads/photo.png".to_string(), 2, 2),
            ],
        )
        .unwrap();

        assert_eq!(
            paths(&index.search("downloads md", 10).unwrap()),
            vec!["home/user/downloads/readme.md"]
        );
    }

    #[test]
    fn escape_like_escapes_metacharacters() {
        assert_eq!(escape_like("a%b_c"), "a\\%b\\_c");
        assert_eq!(escape_like("back\\slash"), "back\\\\slash");
        assert_eq!(escape_like("plain"), "plain");
    }

    /// LIKE-metacharacter terms are matched literally, not as wildcards.
    #[test]
    fn short_query_like_metachars_are_literal() {
        let index = mem_index();
        flush_batch(
            &index,
            &[
                ("home/user/a_b.txt".to_string(), 1, 1),
                ("home/user/axb.txt".to_string(), 2, 2),
            ],
        )
        .unwrap();

        // "_" must match a literal underscore, not "any char".
        assert_eq!(
            paths(&index.search("_b", 10).unwrap()),
            vec!["home/user/a_b.txt"]
        );
    }

    /// A DB created by the buggy build (contentless, no delete support) must be
    /// silently rebuilt on open, and be fully mutable afterward.
    #[test]
    fn migrates_legacy_contentless_table() {
        let conn = Connection::open_in_memory().unwrap();
        // Simulate the old schema.
        conn.execute(
            "CREATE TABLE indexed_file (rowid INTEGER PRIMARY KEY, path TEXT UNIQUE NOT NULL, modified INTEGER NOT NULL, size INTEGER NOT NULL)",
            [],
        )
        .unwrap();
        conn.execute(
            "CREATE VIRTUAL TABLE path_idx USING fts5(path, content='', tokenize='trigram')",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO path_idx(path) VALUES ('stale/file.txt')", [])
            .unwrap();
        conn.execute(
            "INSERT INTO indexed_file(rowid, path, modified, size) VALUES (?, 'stale/file.txt', 1, 1)",
            [conn.last_insert_rowid()],
        )
        .unwrap();

        // Migrate.
        init_schema(&conn).unwrap();

        // indexed_file was cleared so it rebuilds in lockstep on the next scan.
        let remaining: i64 = conn
            .query_row("SELECT COUNT(*) FROM indexed_file", [], |r| r.get(0))
            .unwrap();
        assert_eq!(remaining, 0);

        // The rebuilt FTS5 table now supports DELETE.
        let index = FileIndex {
            conn: Arc::new(Mutex::new(conn)),
            readers: None,
        };
        flush_batch(&index, &[("new/file.txt".to_string(), 5, 5)]).unwrap();
        flush_batch(&index, &[("new/file.txt".to_string(), 6, 6)]).unwrap();
        index.remove_path("new/file.txt").unwrap();
        assert!(index.search("file", 10).unwrap().is_empty());
    }

    #[test]
    fn configured_roots_and_tilde_expansion_use_injected_locations() {
        let locations = SearchLocations::new(
            "fixture-home",
            "fixture-home/Desktop",
            "fixture-extra/Documents",
            "fixture-home/Downloads",
        );
        assert_eq!(
            locations.default_roots(),
            vec![
                PathBuf::from("fixture-home/Desktop"),
                PathBuf::from("fixture-extra/Documents"),
                PathBuf::from("fixture-home/Downloads"),
            ]
        );
        assert_eq!(
            locations.collect_roots(&["~/Projects".to_string(), "D:/Photos".to_string(),]),
            vec![
                PathBuf::from("fixture-home").join("Projects"),
                PathBuf::from("D:/Photos"),
            ]
        );
        assert_eq!(locations.collect_roots(&[]), locations.default_roots());
    }

    #[test]
    fn config_roots_fall_back_to_injected_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.json");
        let locations = SearchLocations::under_home(dir.path().join("home"));

        // Missing config -> defaults.
        assert_eq!(
            read_search_roots(&config_path, &locations),
            locations.default_roots()
        );

        // Configured roots are expanded with the injected home.
        fs::write(&config_path, r#"{"search_paths":["~/Photos","D:/Work"]}"#).unwrap();
        assert_eq!(
            read_search_roots(&config_path, &locations),
            vec![locations.home.join("Photos"), PathBuf::from("D:/Work"),]
        );

        // Empty/ignored entries and invalid JSON -> defaults.
        fs::write(&config_path, r#"{"search_paths":[]}"#).unwrap();
        assert_eq!(
            read_search_roots(&config_path, &locations),
            locations.default_roots()
        );
        fs::write(&config_path, "not json").unwrap();
        assert_eq!(
            read_search_roots(&config_path, &locations),
            locations.default_roots()
        );
    }

    #[test]
    fn open_at_creates_database_in_explicit_data_dir() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("profile/data");
        let index = FileIndex::open_at(&data_dir).unwrap();
        index.upsert_path("fixture/report.txt", 1, 2).unwrap();
        drop(index);

        assert!(data_dir.join("file_index.db").is_file());
        let reopened = FileIndex::open_at(&data_dir).unwrap();
        assert_eq!(
            paths(&reopened.search("report", 10).unwrap()),
            vec!["fixture/report.txt"]
        );
    }

    #[test]
    fn index_manager_scans_and_stops() {
        let root = TestDir::new();
        write_test_file(&root.path().join("fixture/alpha.txt"));
        let index = mem_index();
        let manager = IndexManager::start(
            index.clone(),
            vec![root.path().to_path_buf()],
            Duration::from_millis(20),
        )
        .unwrap();

        match manager.recv_event_timeout(Duration::from_secs(5)).unwrap() {
            IndexEvent::Ready {
                inserted,
                scan_error,
            } => {
                assert_eq!(scan_error, None);
                assert_eq!(inserted, 1);
            }
            other => panic!("expected ready event, got {other:?}"),
        }
        assert_eq!(
            paths(&index.search("alpha", 10).unwrap()),
            vec![normalized_path(&root.path().join("fixture/alpha.txt"))]
        );

        let started = Instant::now();
        manager.stop();
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn recall_short_term_with_many_long_term_decoys() {
        let index = mem_index();
        let mut batch: Vec<(String, i64, i64)> = (0..600)
            .map(|i| (format!("C:/Users/x/Budget/budget-doc-{i:04}.txt"), 1, 1))
            .collect();
        batch.push(("C:/Users/x/Desktop/Q4 Budget.xlsx".to_string(), 1, 1));
        flush_batch(&index, &batch).unwrap();

        let results = index.search("q4 budget", 5).unwrap();
        assert!(
            paths(&results).contains(&"C:/Users/x/Desktop/Q4 Budget.xlsx".to_string()),
            "intended Q4 budget file missing from {results:?}"
        );
    }

    #[test]
    fn exact_basename_beats_directory_matches() {
        let index = mem_index();
        let mut batch: Vec<(String, i64, i64)> = (0..300)
            .map(|i| (format!("C:/Users/x/report/report-archive-{i:04}.txt"), 1, 1))
            .collect();
        batch.push(("C:/Users/x/Desktop/report.pdf".to_string(), 1, 1));
        flush_batch(&index, &batch).unwrap();

        let results = index.search("report", 1).unwrap();
        assert_eq!(paths(&results), vec!["C:/Users/x/Desktop/report.pdf"]);
    }

    #[test]
    fn index_manager_applies_live_watcher_events_and_stops() {
        let root = TestDir::new();
        let index = mem_index();
        let manager = IndexManager::start(
            index.clone(),
            vec![root.path().to_path_buf()],
            Duration::from_millis(20),
        )
        .unwrap();

        match manager.recv_event_timeout(Duration::from_secs(5)).unwrap() {
            IndexEvent::Ready { scan_error, .. } => assert_eq!(scan_error, None),
            other => panic!("expected ready event, got {other:?}"),
        }
        match manager.recv_event_timeout(Duration::from_secs(5)).unwrap() {
            IndexEvent::WatcherStarted => {}
            other => panic!("expected watcher-started event, got {other:?}"),
        }

        let live = root.path().join("fixture/live.txt");
        write_test_file(&live);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if !index.search("live", 10).unwrap().is_empty() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "watcher did not index live file before timeout"
            );
            std::thread::sleep(Duration::from_millis(25));
        }

        let started = Instant::now();
        manager.stop();
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    fn candidates(index: &FileIndex, query: &str, limit: usize) -> IndexedBatch {
        index
            .indexed_candidates(query, limit, &Arc::new(AtomicBool::new(false)))
            .unwrap()
    }

    #[test]
    fn indexed_candidates_orders_tiers_and_tie_breaks_deterministically() {
        let index = mem_index();
        flush_batch(
            &index,
            &[
                ("C:/z/report".to_string(), 1, 1),
                ("C:/z/report.txt".to_string(), 1, 1),
                ("C:/a/report.pdf".to_string(), 1, 1),
                ("C:/x/report-2024.pdf".to_string(), 1, 1),
                ("C:/x/annual report.pdf".to_string(), 1, 1),
                ("C:/x/prereport.pdf".to_string(), 1, 1),
                ("C:/report/notes.txt".to_string(), 1, 1),
            ],
        )
        .unwrap();

        let batch = candidates(&index, "report", 10);
        assert_eq!(
            paths(&batch.items),
            vec![
                "C:/z/report",
                "C:/a/report.pdf",
                "C:/z/report.txt",
                "C:/x/report-2024.pdf",
                "C:/x/annual report.pdf",
                "C:/x/prereport.pdf",
                "C:/report/notes.txt",
            ]
        );
        assert!(!batch.truncated);

        let truncated = candidates(&index, "report", 3);
        assert_eq!(
            paths(&truncated.items),
            vec!["C:/z/report", "C:/a/report.pdf", "C:/z/report.txt"]
        );
        assert!(truncated.truncated);
    }

    #[test]
    fn indexed_candidates_truncated_flag_accounts_for_later_tiers() {
        let index = mem_index();
        flush_batch(
            &index,
            &[
                ("C:/x/alpha-1.txt".to_string(), 1, 1),
                ("C:/x/alpha-2.txt".to_string(), 1, 1),
                ("C:/alpha/other.txt".to_string(), 1, 1),
            ],
        )
        .unwrap();

        let exact_budget = candidates(&index, "alpha", 2);
        assert_eq!(
            paths(&exact_budget.items),
            vec!["C:/x/alpha-1.txt", "C:/x/alpha-2.txt"]
        );
        assert!(
            exact_budget.truncated,
            "a path-only match beyond the limit must set truncated"
        );

        let all = candidates(&index, "alpha", 3);
        assert_eq!(all.items.len(), 3);
        assert!(!all.truncated);
    }

    #[test]
    fn indexed_candidates_handles_reordered_extension_and_numeric_intent() {
        let index = mem_index();
        flush_batch(
            &index,
            &[
                ("C:/x/Q4 Budget.xlsx".to_string(), 1, 1),
                ("C:/x/budget.csv".to_string(), 1, 1),
                ("C:/x/April Invoice.pdf".to_string(), 1, 1),
                ("C:/x/Downloads/invoice-2024.pdf".to_string(), 1, 1),
                ("C:/x/Invoice 0472.pdf".to_string(), 1, 1),
                ("C:/x/Invoice 0473.pdf".to_string(), 1, 1),
                ("C:/x/report.pdf".to_string(), 1, 1),
                ("C:/x/pdf-notes.txt".to_string(), 1, 1),
            ],
        )
        .unwrap();

        let reordered = candidates(&index, "invoice april", 10);
        assert_eq!(reordered.items[0].path, "C:/x/April Invoice.pdf");

        let extension = candidates(&index, "budget xlsx", 10);
        assert_eq!(extension.items[0].path, "C:/x/Q4 Budget.xlsx");

        let dot_extension = candidates(&index, ".pdf", 10);
        assert_eq!(
            paths(&dot_extension.items),
            vec![
                "C:/x/report.pdf",
                "C:/x/Invoice 0472.pdf",
                "C:/x/Invoice 0473.pdf",
                "C:/x/Downloads/invoice-2024.pdf",
                "C:/x/April Invoice.pdf",
            ]
        );

        let numeric = candidates(&index, "invoice 0472", 10);
        assert_eq!(numeric.items[0].path, "C:/x/Invoice 0472.pdf");
        assert!(
            !numeric
                .items
                .iter()
                .any(|item| item.path == "C:/x/Invoice 0473.pdf")
        );
    }

    #[test]
    fn indexed_candidates_recalls_short_terms_and_q4_heavy_target() {
        let index = mem_index();
        let mut batch: Vec<(String, i64, i64)> = (0..150)
            .map(|i| (format!("C:/q4/budget/cache-{i:04}.tmp"), 1, 1))
            .chain((0..150).map(|i| (format!("C:/q4/{i:04}.txt"), 1, 1)))
            .collect();
        const TARGET: &str = "C:/Users/demo/Finance/Budget Q4.xlsx";
        batch.push((TARGET.to_string(), 1, 1));
        batch.push((
            "C:/Users/demo/Budget/budget-report-0001.xlsx".to_string(),
            1,
            1,
        ));
        flush_batch(&index, &batch).unwrap();

        for query in ["q4", "budget q4", "q4 budget", "BUDGET Q4"] {
            let found = candidates(&index, query, 100);
            assert_eq!(
                found.items.first().map(|item| item.path.as_str()),
                Some(TARGET),
                "query {query:?} should rank the intended file first, got {:?}",
                found.items.iter().map(|i| &i.path).collect::<Vec<_>>()
            );
            let search = index.search(query, 100).unwrap();
            assert!(
                search.iter().any(|item| item.path == TARGET),
                "search({query:?}) missed {TARGET}"
            );
        }
    }

    #[test]
    fn indexed_candidates_short_query_uses_prefix_and_word_start_routes() {
        let index = mem_index();
        flush_batch(
            &index,
            &[
                ("C:/x/report.pdf".to_string(), 1, 1),
                ("C:/x/readme.md".to_string(), 1, 1),
                ("C:/x/budget q4.xlsx".to_string(), 1, 1),
                ("C:/x/other-report.pdf".to_string(), 1, 1),
                ("C:/x/xq4y.txt".to_string(), 1, 1),
            ],
        )
        .unwrap();

        let re = candidates(&index, "re", 10);
        assert!(paths(&re.items).contains(&"C:/x/report.pdf".to_string()));
        assert!(paths(&re.items).contains(&"C:/x/readme.md".to_string()));
        assert!(paths(&re.items).contains(&"C:/x/other-report.pdf".to_string()));

        let q4 = candidates(&index, "q4", 10);
        assert_eq!(paths(&q4.items), vec!["C:/x/budget q4.xlsx"]);
    }

    #[test]
    fn indexed_candidates_matches_unicode_case_and_literal_metachars() {
        let index = mem_index();
        flush_batch(
            &index,
            &[
                ("C:/Docs/Résumé Ünïcode.docx".to_string(), 1, 1),
                ("C:/Docs/ÄRGER.TXT".to_string(), 1, 1),
                ("C:/Docs/report_v2.txt".to_string(), 1, 1),
                ("C:/Docs/reportXv2.txt".to_string(), 1, 1),
                ("C:/Docs/a%b.txt".to_string(), 1, 1),
                ("C:/Docs/axb.txt".to_string(), 1, 1),
            ],
        )
        .unwrap();

        for query in ["résumé", "RÉSUMÉ"] {
            let found = candidates(&index, query, 10);
            assert_eq!(found.items[0].path, "C:/Docs/Résumé Ünïcode.docx");
        }
        for query in ["ärger", "ÄRGER"] {
            let found = candidates(&index, query, 10);
            assert_eq!(found.items[0].path, "C:/Docs/ÄRGER.TXT");
        }
        let underscore = candidates(&index, "report_v2", 10);
        assert_eq!(paths(&underscore.items), vec!["C:/Docs/report_v2.txt"]);
        let percent = candidates(&index, "a%b", 10);
        assert_eq!(paths(&percent.items), vec!["C:/Docs/a%b.txt"]);
    }

    /// Windows users paste backslash paths; the index stores canonical `/`
    /// separators, so the query must normalize `\` to `/` before terms are
    /// generated. All separator styles must find the same indexed row.
    #[test]
    fn indexed_candidates_normalizes_backslash_separators() {
        let index = mem_index();
        flush_batch(
            &index,
            &[
                ("C:/Docs/report.pdf".to_string(), 1, 1),
                ("C:/Docs/notes.txt".to_string(), 1, 1),
            ],
        )
        .unwrap();

        for query in [
            "C:/Docs/report.pdf",
            "C:\\Docs\\report.pdf",
            "Docs\\report",
            "C:\\Docs/report.pdf",
            "Docs/report",
        ] {
            let found = candidates(&index, query, 10);
            assert!(
                paths(&found.items).contains(&"C:/Docs/report.pdf".to_string()),
                "query {query:?} must find C:/Docs/report.pdf, got {:?}",
                paths(&found.items)
            );
        }
    }

    #[test]
    fn indexed_candidates_honors_cancellation_and_progress_interrupt() {
        let index = mem_index();
        flush_batch(&index, &[("C:/x/report.pdf".to_string(), 1, 1)]).unwrap();
        let cancelled = Arc::new(AtomicBool::new(true));
        let start = Instant::now();
        let batch = index.indexed_candidates("report", 10, &cancelled).unwrap();
        assert!(batch.items.is_empty());
        assert!(!batch.truncated);
        assert!(start.elapsed() < Duration::from_secs(1));

        let conn = Connection::open_in_memory().unwrap();
        let flag = Arc::new(AtomicBool::new(false));
        let thread_flag = Arc::clone(&flag);
        let start = Instant::now();
        let join = std::thread::spawn(move || {
            let guard = install_cancel_handler(&conn, &thread_flag);
            let result = conn.query_row(
                "WITH RECURSIVE cnt(x) AS (
                     SELECT 1 UNION ALL SELECT x + 1 FROM cnt WHERE x < 100000000
                 ) SELECT SUM(x) FROM cnt",
                [],
                |row| row.get::<_, i64>(0),
            );
            drop(guard);
            result
        });
        std::thread::sleep(Duration::from_millis(20));
        flag.store(true, Ordering::Relaxed);
        let result = join.join().unwrap();
        assert!(result.is_err(), "progress handler must interrupt the query");
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn indexed_candidates_clears_progress_handler_after_cancelled_query() {
        // In-memory indexes share a single connection across calls, so a
        // stale progress handler from a cancelled query would interrupt the
        // next query on that same connection if the guard failed to clear it.
        //
        // The cancel flag starts false so the query really runs; the test hook
        // flips it from inside the progress handler mid-scan, which is what
        // actually interrupts SQLite. No sleeps: the hook fires synchronously
        // on the first progress callback.
        let index = mem_index();
        // Enough rows that the scan crosses the 1000-VM-instruction progress
        // interval, so the handler really fires during the query.
        let batch: Vec<(String, i64, i64)> = (0..2_000)
            .map(|i| (format!("C:/x/report-{i:04}.pdf"), 1, 1))
            .collect();
        flush_batch(&index, &batch).unwrap();

        let cancel = Arc::new(AtomicBool::new(false));
        test_hooks::set_cancel_on_first_progress(true);

        let batch = index.indexed_candidates("report", 5_000, &cancel).unwrap();
        assert!(batch.items.is_empty(), "cancelled query must return empty");
        assert!(
            cancel.load(Ordering::Relaxed),
            "test hook must have set the cancel flag from inside the progress handler"
        );

        test_hooks::reset();

        // Reuse the SAME connection for a normal query. A stale progress
        // handler would still hold the old (now true) cancel flag and
        // interrupt this query too.
        let fresh = Arc::new(AtomicBool::new(false));
        let batch = index.indexed_candidates("report", 10, &fresh).unwrap();
        assert_eq!(
            batch.items.len(),
            10,
            "query after a cancelled one on the same connection must not be interrupted"
        );
        assert_eq!(batch.items[0].path, "C:/x/report-0000.pdf");
    }

    #[test]
    fn earlier_tier_matches_do_not_use_up_a_later_tiers_row_cap() {
        let index = mem_index();
        let mut batch: Vec<(String, i64, i64)> = (0..8)
            .map(|i| (format!("C:/x/report{i}.pdf"), 1, 1))
            .collect();
        // Longer names that only match the later substring tier.
        batch.extend((0..4).map(|i| (format!("C:/x/quarterlysalesreport{i}.pdf"), 1, 1)));
        flush_batch(&index, &batch).unwrap();

        let found = candidates(&index, "report", 10);
        assert_eq!(found.items.len(), 10, "{:?}", paths(&found.items));
        assert!(found.truncated);
    }

    /// All tiers run inside one deferred read transaction. A
    /// cancelled call must roll the transaction back (RAII on drop) so the
    /// connection is left in autocommit mode and fully usable.
    #[test]
    fn indexed_candidates_cancelled_call_leaves_connection_out_of_transaction() {
        let index = mem_index();
        let batch: Vec<(String, i64, i64)> = (0..2_000)
            .map(|i| (format!("C:/x/report-{i:04}.pdf"), 1, 1))
            .collect();
        flush_batch(&index, &batch).unwrap();

        let cancel = Arc::new(AtomicBool::new(false));
        test_hooks::set_cancel_on_first_progress(true);

        let batch = index.indexed_candidates("report", 5_000, &cancel).unwrap();
        assert!(batch.items.is_empty(), "cancelled query must return empty");
        assert!(
            cancel.load(Ordering::Relaxed),
            "test hook must have set the cancel flag from inside the progress handler"
        );
        test_hooks::reset();

        // The same connection still serves normal queries.
        let fresh = Arc::new(AtomicBool::new(false));
        let batch = index.indexed_candidates("report", 10, &fresh).unwrap();
        assert_eq!(batch.items.len(), 10);

        // The connection must be back in autocommit mode (no lingering
        // transaction) and usable for both reads and writes.
        {
            let conn = index.conn.lock().unwrap();
            assert!(
                conn.is_autocommit(),
                "cancelled call must not leave the connection inside a transaction"
            );
        }

        // And it still accepts writes (flush_batch uses the writer connection,
        // which for an in-memory index is the same connection).
        flush_batch(&index, &[("C:/x/new-file.txt".to_string(), 1, 1)]).unwrap();
        let found = candidates(&index, "new-file", 10);
        assert_eq!(paths(&found.items), vec!["C:/x/new-file.txt"]);
    }

    #[test]
    fn indexed_candidates_does_not_block_on_writer_transaction() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("file_index.db");
        let index = FileIndex::open(&db).unwrap();
        flush_batch(&index, &[("C:/x/report.pdf".to_string(), 1, 1)]).unwrap();

        let index_writer = index.clone();
        let (ready_tx, ready_rx) = mpsc::channel();
        let writer = std::thread::spawn(move || {
            let mut conn = index_writer.conn.lock().unwrap();
            let tx = conn.transaction().unwrap();
            tx.execute("UPDATE indexed_file SET modified = modified + 1", [])
                .unwrap();
            ready_tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(250));
            tx.rollback().unwrap();
        });
        ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        let start = Instant::now();
        let batch = candidates(&index, "report", 10);
        let elapsed = start.elapsed();
        writer.join().unwrap();

        assert_eq!(paths(&batch.items), vec!["C:/x/report.pdf"]);
        assert!(
            elapsed < Duration::from_millis(150),
            "query blocked on the writer transaction for {elapsed:?}"
        );
    }

    #[test]
    fn schema_migration_rebuilds_once_and_queries_degrade_gracefully() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("legacy.db");
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch(
                "CREATE TABLE indexed_file (
                    rowid INTEGER PRIMARY KEY,
                    path TEXT UNIQUE NOT NULL,
                    modified INTEGER NOT NULL,
                    size INTEGER NOT NULL
                 );
                 CREATE VIRTUAL TABLE path_idx USING fts5(
                    path, content='', tokenize='trigram'
                 );
                 INSERT INTO path_idx(path) VALUES ('stale/file.txt');
                 INSERT INTO indexed_file(rowid, path, modified, size)
                    VALUES (1, 'stale/file.txt', 1, 1);",
            )
            .unwrap();
        }

        let index = FileIndex::open(&db).unwrap();
        assert!(index.search("stale", 10).unwrap().is_empty());
        index.upsert_path("C:/new/report.pdf", 2, 3).unwrap();
        drop(index);

        let reopened = FileIndex::open(&db).unwrap();
        assert_eq!(
            candidates(&reopened, "report.pdf", 10).items,
            vec![IndexedFile {
                path: "C:/new/report.pdf".to_string(),
                modified: 2,
                size: 3,
            }]
        );

        {
            let conn = reopened.conn.lock().unwrap();
            conn.execute_batch(
                "DROP TABLE path_idx;
                 DROP TABLE name_idx;
                 DROP TABLE indexed_word;
                 DROP TABLE indexed_file;",
            )
            .unwrap();
        }
        let degraded = candidates(&reopened, "report.pdf", 10);
        assert!(degraded.items.is_empty());
        assert!(!degraded.truncated);
    }
}
