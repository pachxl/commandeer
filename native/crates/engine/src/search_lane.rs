//! Long-lived replaceable search lanes and warmed provider snapshots.
//!
//! The palette never blocks the UI thread on disk, process enumeration or
//! provider sleeps. Bookmarks and processes are served from bounded-age
//! in-memory snapshots refreshed on long-lived workers only while visible,
//! provider results are computed synchronously from those snapshots, and
//! `@find` runs indexed queries immediately on a newest-wins worker lane with
//! an interruptible coalescing delay before the expensive Everything/walk
//! fallback.

use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak};
use std::thread::{self, JoinHandle, ThreadId};
use std::time::{Duration, Instant};

use commandeer_core::palette::{
    Command, FIND_DEBOUNCE_MS, InlineFileResults, ItemId, PaletteAction, RequestId, RequestLane,
    SessionId,
};
use commandeer_providers::{
    PreparedBookmarks, PreparedProviderSearchSnapshot, ProcessGroup, ProviderCommand,
    ProviderSearchRow, load_process_groups_from, parse_kill_query,
    search_provider_rows_from_prepared_snapshot,
};
use commandeer_tools::ToolsContext;

use crate::engine::EngineShared;
use crate::panic_text;

/// Snapshot staleness bounds. Refreshes are scheduled only while the palette is
/// visible (or once as the startup warm), so these bounds limit how old rows
/// can be when a palette session opens without ever enumerating while hidden.
pub(crate) const BOOKMARK_SNAPSHOT_MAX_AGE_MS: u64 = 60_000;
pub(crate) const PROCESS_SNAPSHOT_MAX_AGE_MS: u64 = 2_000;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

/// A replaceable lane job retires its request bookkeeping when it is replaced,
/// skipped after cancellation or dropped during shutdown.
pub(crate) trait ReplaceableJob: Send + 'static {
    fn retire(self, shared: &EngineShared);
}

/// One long-lived worker with at most one replaceable pending job. A newer
/// enqueue cancels and replaces the pending job; the running job observes its
/// shared cancellation flag and drops its result. Shutdown never joins a
/// worker that is still inside a stalled job.
pub(crate) struct ReplaceableLane<J: ReplaceableJob> {
    state: Arc<LaneState<J>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

struct LaneState<J: ReplaceableJob> {
    inner: Mutex<LaneInner<J>>,
    cv: Condvar,
}

struct LaneInner<J: ReplaceableJob> {
    pending: Option<PendingJob<J>>,
    running: Option<Arc<AtomicBool>>,
    shutdown: bool,
    worker_id: Option<ThreadId>,
    owner: Option<Weak<EngineShared>>,
}

struct PendingJob<J> {
    job: J,
    cancel: Arc<AtomicBool>,
}

pub(crate) struct LaneControl<J: ReplaceableJob> {
    state: Arc<LaneState<J>>,
    cancel: Arc<AtomicBool>,
}

impl<J: ReplaceableJob> LaneControl<J> {
    pub(crate) fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel)
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    pub(crate) fn is_shutdown(&self) -> bool {
        lock(&self.state.inner).shutdown
    }

    /// Wait up to `delay`, waking promptly when the job is cancelled, replaced
    /// or the lane shuts down. Returns true only when the full delay elapsed.
    pub(crate) fn wait_cancellable(&self, delay: Duration) -> bool {
        let deadline = Instant::now() + delay;
        let mut inner = lock(&self.state.inner);
        loop {
            if inner.shutdown || self.cancel.load(Ordering::SeqCst) {
                return false;
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return true;
            };
            let (guard, _) = self
                .state
                .cv
                .wait_timeout(inner, remaining)
                .unwrap_or_else(|error| error.into_inner());
            inner = guard;
        }
    }
}

impl<J: ReplaceableJob> ReplaceableLane<J> {
    pub(crate) fn new() -> Self {
        Self {
            state: Arc::new(LaneState {
                inner: Mutex::new(LaneInner {
                    pending: None,
                    running: None,
                    shutdown: false,
                    worker_id: None,
                    owner: None,
                }),
                cv: Condvar::new(),
            }),
            worker: Mutex::new(None),
        }
    }

    pub(crate) fn start<F>(&self, shared: &Arc<EngineShared>, name: &str, handle: F)
    where
        F: Fn(Weak<EngineShared>, J, &LaneControl<J>) + Send + 'static,
    {
        let state = Arc::clone(&self.state);
        let weak = Arc::downgrade(shared);
        {
            let mut inner = lock(&state.inner);
            inner.owner = Some(weak.clone());
        }
        let spawned = thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                let worker_id = thread::current().id();
                lock(&state.inner).worker_id = Some(worker_id);
                lane_worker(weak, Arc::clone(&state), handle);
            })
            .ok();
        *lock(&self.worker) = spawned;
    }

    /// Queue a job, replacing any pending job (and cancelling it). The running
    /// job is not interrupted directly; callers cancel its shared flag first.
    pub(crate) fn enqueue(&self, job: J, cancel: Arc<AtomicBool>) -> bool {
        let (displaced, owner) = {
            let mut inner = lock(&self.state.inner);
            if inner.shutdown {
                cancel.store(true, Ordering::SeqCst);
                let owner = inner.owner.clone();
                drop(inner);
                if let Some(shared) = owner.as_ref().and_then(Weak::upgrade) {
                    job.retire(&shared);
                }
                return false;
            }
            let old = inner.pending.replace(PendingJob {
                job,
                cancel: Arc::clone(&cancel),
            });
            if let Some(old) = old.as_ref() {
                old.cancel.store(true, Ordering::SeqCst);
            }
            let owner = inner.owner.clone();
            self.state.cv.notify_all();
            (old, owner)
        };
        if let Some(old) = displaced
            && let Some(shared) = owner.as_ref().and_then(Weak::upgrade)
        {
            old.job.retire(&shared);
        }
        true
    }

    /// Wake a job waiting in its coalescing delay after its cancel flag was
    /// set externally (for example a bare `CancelRequest` on dismiss).
    pub(crate) fn wake(&self) {
        let _inner = lock(&self.state.inner);
        self.state.cv.notify_all();
    }

    /// Cancel the pending job and the running job (used when the palette hides
    /// or snapshots are invalidated).
    pub(crate) fn cancel_all(&self) {
        let (pending, owner) = {
            let mut inner = lock(&self.state.inner);
            let pending = inner.pending.take();
            if let Some(pending) = pending.as_ref() {
                pending.cancel.store(true, Ordering::SeqCst);
            }
            if let Some(running) = inner.running.as_ref() {
                running.store(true, Ordering::SeqCst);
            }
            self.state.cv.notify_all();
            (pending, inner.owner.clone())
        };
        if let Some(pending) = pending
            && let Some(shared) = owner.as_ref().and_then(Weak::upgrade)
        {
            pending.job.retire(&shared);
        }
    }

    /// Stop the lane without hanging on a stalled job. An idle worker is
    /// joined; a busy worker is detached and exits as soon as its job returns.
    pub(crate) fn stop(&self) {
        let (pending, owner, handle) = {
            let mut inner = lock(&self.state.inner);
            inner.shutdown = true;
            let pending = inner.pending.take();
            if let Some(pending) = pending.as_ref() {
                pending.cancel.store(true, Ordering::SeqCst);
            }
            if let Some(running) = inner.running.as_ref() {
                running.store(true, Ordering::SeqCst);
            }
            let busy = inner.running.is_some();
            let worker_id = inner.worker_id;
            let owner = inner.owner.clone();
            self.state.cv.notify_all();
            drop(inner);
            let handle = lock(&self.worker).take();
            let handle = if busy
                || worker_id == Some(thread::current().id())
                || handle
                    .as_ref()
                    .is_some_and(|handle| handle.thread().id() == thread::current().id())
            {
                drop(handle);
                None
            } else {
                handle
            };
            (pending, owner, handle)
        };
        if let Some(pending) = pending
            && let Some(shared) = owner.as_ref().and_then(Weak::upgrade)
        {
            pending.job.retire(&shared);
        }
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }

    #[cfg(test)]
    pub(crate) fn wait_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut inner = lock(&self.state.inner);
        while inner.pending.is_some() || inner.running.is_some() {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return inner.pending.is_none() && inner.running.is_none();
            };
            let (guard, _) = self
                .state
                .cv
                .wait_timeout(inner, remaining)
                .unwrap_or_else(|error| error.into_inner());
            inner = guard;
        }
        true
    }
}

fn lane_worker<J: ReplaceableJob, F>(weak: Weak<EngineShared>, state: Arc<LaneState<J>>, handle: F)
where
    F: Fn(Weak<EngineShared>, J, &LaneControl<J>),
{
    loop {
        let (job, cancel) = {
            let mut inner = lock(&state.inner);
            loop {
                if let Some(pending) = inner.pending.take() {
                    if pending.cancel.load(Ordering::SeqCst) || inner.shutdown {
                        pending.cancel.store(true, Ordering::SeqCst);
                        drop(inner);
                        if let Some(shared) = weak.upgrade() {
                            pending.job.retire(&shared);
                        }
                        inner = lock(&state.inner);
                        continue;
                    }
                    inner.running = Some(Arc::clone(&pending.cancel));
                    break (pending.job, pending.cancel);
                }
                if inner.shutdown {
                    return;
                }
                inner = state
                    .cv
                    .wait(inner)
                    .unwrap_or_else(|error| error.into_inner());
            }
        };
        let Some(shared) = weak.upgrade() else {
            lock(&state.inner).running = None;
            state.cv.notify_all();
            return;
        };
        let control = LaneControl {
            state: Arc::clone(&state),
            cancel,
        };
        let _ = std::panic::catch_unwind(AssertUnwindSafe(|| handle(weak.clone(), job, &control)));
        drop(shared);
        let mut inner = lock(&state.inner);
        inner.running = None;
        state.cv.notify_all();
        if inner.shutdown {
            return;
        }
    }
}

// ── Snapshot cells ──────────────────────────────────────────────────────────

const SNAPSHOT_HASH_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const SNAPSHOT_HASH_PRIME: u64 = 0x0000_0100_0000_01b3;

fn snapshot_hash_bytes(hash: &mut u64, bytes: &[u8]) {
    for &byte in bytes {
        *hash ^= u64::from(byte);
        *hash = hash.wrapping_mul(SNAPSHOT_HASH_PRIME);
    }
}

fn snapshot_hash_usize(hash: &mut u64, value: usize) {
    snapshot_hash_bytes(hash, &(value as u64).to_le_bytes());
}

fn snapshot_hash_str(hash: &mut u64, value: &str) {
    snapshot_hash_usize(hash, value.len());
    snapshot_hash_bytes(hash, value.as_bytes());
}

/// Cheap content identity computed before taking the snapshot publication
/// lock. Publication compares fingerprints and swaps the published `Arc` under
/// the lock; fingerprinting and dropping old/new data happen outside it.
trait SnapshotContent {
    fn snapshot_fingerprint(&self) -> u64;
}

impl SnapshotContent for PreparedBookmarks {
    fn snapshot_fingerprint(&self) -> u64 {
        self.content_fingerprint()
    }
}

impl SnapshotContent for Vec<ProcessGroup> {
    fn snapshot_fingerprint(&self) -> u64 {
        let mut hash = SNAPSHOT_HASH_OFFSET;
        snapshot_hash_usize(&mut hash, self.len());
        for group in self {
            snapshot_hash_str(&mut hash, &group.name);
            snapshot_hash_usize(&mut hash, group.pids.len());
            for pid in &group.pids {
                snapshot_hash_bytes(&mut hash, &pid.to_le_bytes());
            }
            snapshot_hash_bytes(&mut hash, &group.memory.to_le_bytes());
            match &group.exe_path {
                Some(path) => {
                    snapshot_hash_bytes(&mut hash, &[1]);
                    snapshot_hash_str(&mut hash, path);
                }
                None => snapshot_hash_bytes(&mut hash, &[0]),
            }
        }
        hash
    }
}

#[cfg(test)]
impl SnapshotContent for Vec<u32> {
    fn snapshot_fingerprint(&self) -> u64 {
        let mut hash = SNAPSHOT_HASH_OFFSET;
        snapshot_hash_usize(&mut hash, self.len());
        for value in self {
            snapshot_hash_bytes(&mut hash, &value.to_le_bytes());
        }
        hash
    }
}

struct SnapshotState<T> {
    data: Option<Arc<T>>,
    fingerprint: Option<u64>,
    fetched_at_ms: Option<u64>,
    generation: u64,
    in_flight: bool,
    cancel: Option<Arc<AtomicBool>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SnapshotFinish {
    /// A newer generation replaced or cancelled this refresh.
    Stale,
    /// The refresh failed; the previous snapshot (if any) is kept.
    Failed,
    /// The same data was refreshed; the age bound advanced with no event.
    Unchanged,
    /// New data was stored.
    Changed,
}

struct SnapshotCell<T> {
    state: Mutex<SnapshotState<T>>,
    cv: Condvar,
}

impl<T: SnapshotContent> SnapshotCell<T> {
    fn new() -> Self {
        Self {
            state: Mutex::new(SnapshotState {
                data: None,
                fingerprint: None,
                fetched_at_ms: None,
                generation: 0,
                in_flight: false,
                cancel: None,
            }),
            cv: Condvar::new(),
        }
    }

    fn snapshot(&self) -> Option<Arc<T>> {
        lock(&self.state).data.clone()
    }

    fn begin_refresh(
        &self,
        now_ms: u64,
        max_age_ms: u64,
        force: bool,
    ) -> Option<(u64, Arc<AtomicBool>)> {
        let mut state = lock(&self.state);
        if state.in_flight {
            return None;
        }
        if !force && !stale(&state, now_ms, max_age_ms) {
            return None;
        }
        state.generation += 1;
        state.in_flight = true;
        let cancel = Arc::new(AtomicBool::new(false));
        state.cancel = Some(Arc::clone(&cancel));
        Some((state.generation, cancel))
    }

    fn cancel_refresh(&self) {
        let mut state = lock(&self.state);
        state.generation += 1;
        state.in_flight = false;
        if let Some(cancel) = state.cancel.take() {
            cancel.store(true, Ordering::SeqCst);
        }
        self.cv.notify_all();
    }

    fn cancel_generation(&self, generation: u64) {
        let mut state = lock(&self.state);
        if state.generation == generation {
            if let Some(cancel) = state.cancel.take() {
                cancel.store(true, Ordering::SeqCst);
            }
            state.in_flight = false;
        }
        self.cv.notify_all();
    }

    fn finish(&self, generation: u64, result: Result<T, String>, now_ms: u64) -> SnapshotFinish {
        match result {
            Ok(next) => self.finish_snapshot(generation, next, now_ms),
            Err(_) => self.finish_failure(generation),
        }
    }

    fn finish_failure(&self, generation: u64) -> SnapshotFinish {
        let mut state = lock(&self.state);
        if generation != state.generation {
            return SnapshotFinish::Stale;
        }
        let cancelled = state
            .cancel
            .take()
            .is_some_and(|cancel| cancel.load(Ordering::SeqCst));
        if cancelled {
            state.in_flight = false;
            self.cv.notify_all();
            return SnapshotFinish::Stale;
        }
        state.in_flight = false;
        self.cv.notify_all();
        SnapshotFinish::Failed
    }

    fn finish_snapshot(&self, generation: u64, next: T, now_ms: u64) -> SnapshotFinish {
        // Compute the content fingerprint off the lock so a UI-thread
        // `snapshot()` never waits for a refresh to inspect its records.
        let fingerprint = next.snapshot_fingerprint();
        let mut next = Some(next);
        let (outcome, retired) = {
            let mut state = lock(&self.state);
            if generation != state.generation {
                return SnapshotFinish::Stale;
            }
            let cancelled = state
                .cancel
                .take()
                .is_some_and(|cancel| cancel.load(Ordering::SeqCst));
            if cancelled {
                state.in_flight = false;
                self.cv.notify_all();
                return SnapshotFinish::Stale;
            }
            state.in_flight = false;
            state.fetched_at_ms = Some(now_ms);
            let (outcome, retired) = if state.fingerprint == Some(fingerprint) {
                (SnapshotFinish::Unchanged, None)
            } else {
                state.fingerprint = Some(fingerprint);
                let retired = state
                    .data
                    .replace(Arc::new(next.take().expect("prepared snapshot")));
                (SnapshotFinish::Changed, retired)
            };
            self.cv.notify_all();
            (outcome, retired)
        };
        // Drop both the replaced snapshot and an unchanged duplicate after
        // releasing the lock so readers are never blocked by destructors.
        drop(retired);
        drop(next);
        outcome
    }

    #[cfg(test)]
    fn wait_for_data(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = lock(&self.state);
        while state.data.is_none() {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return state.data.is_some();
            };
            let (guard, _) = self
                .cv
                .wait_timeout(state, remaining)
                .unwrap_or_else(|error| error.into_inner());
            state = guard;
        }
        true
    }

    #[cfg(test)]
    fn wait_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = lock(&self.state);
        while state.in_flight {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return !state.in_flight;
            };
            let (guard, _) = self
                .cv
                .wait_timeout(state, remaining)
                .unwrap_or_else(|error| error.into_inner());
            state = guard;
        }
        true
    }
}

fn stale<T>(state: &SnapshotState<T>, now_ms: u64, max_age_ms: u64) -> bool {
    match state.fetched_at_ms {
        None => true,
        Some(fetched) => now_ms.saturating_sub(fetched) >= max_age_ms,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SnapshotSource {
    Bookmarks,
    Processes,
    Rates,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct ProviderSnapshotRevisions {
    bookmarks: u64,
    processes: u64,
    rates: u64,
}

impl ProviderSnapshotRevisions {
    fn source_newer_than(&self, consumed: Self, source: SnapshotSource) -> bool {
        match source {
            SnapshotSource::Bookmarks => self.bookmarks > consumed.bookmarks,
            SnapshotSource::Processes => self.processes > consumed.processes,
            SnapshotSource::Rates => self.rates > consumed.rates,
        }
    }

    fn affects_query(&self, consumed: Self, query: &str) -> bool {
        self.bookmarks > consumed.bookmarks
            || self.rates > consumed.rates
            || (self.processes > consumed.processes && parse_kill_query(query).is_some())
    }

    fn merge_newer(self, other: Self) -> Self {
        Self {
            bookmarks: self.bookmarks.max(other.bookmarks),
            processes: self.processes.max(other.processes),
            rates: self.rates.max(other.rates),
        }
    }
}

pub(crate) struct ProviderSnapshots {
    bookmarks: SnapshotCell<PreparedBookmarks>,
    processes: SnapshotCell<Vec<ProcessGroup>>,
    visible: AtomicBool,
    bookmarks_revision: AtomicU64,
    processes_revision: AtomicU64,
    rates_revision: AtomicU64,
}

impl ProviderSnapshots {
    pub(crate) fn new() -> Self {
        Self {
            bookmarks: SnapshotCell::new(),
            processes: SnapshotCell::new(),
            visible: AtomicBool::new(false),
            bookmarks_revision: AtomicU64::new(0),
            processes_revision: AtomicU64::new(0),
            rates_revision: AtomicU64::new(0),
        }
    }

    pub(crate) fn set_visible(&self, visible: bool) {
        self.visible.store(visible, Ordering::SeqCst);
    }

    pub(crate) fn is_visible(&self) -> bool {
        self.visible.load(Ordering::SeqCst)
    }

    pub(crate) fn bookmarks(&self) -> Option<Arc<PreparedBookmarks>> {
        self.bookmarks.snapshot()
    }

    pub(crate) fn process_groups(&self) -> Option<Arc<Vec<ProcessGroup>>> {
        self.processes.snapshot()
    }

    pub(crate) fn revisions(&self) -> ProviderSnapshotRevisions {
        ProviderSnapshotRevisions {
            bookmarks: self.bookmarks_revision.load(Ordering::SeqCst),
            processes: self.processes_revision.load(Ordering::SeqCst),
            rates: self.rates_revision.load(Ordering::SeqCst),
        }
    }

    pub(crate) fn note_rates_changed(&self) {
        self.rates_revision.fetch_add(1, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn revision(&self) -> u64 {
        let revisions = self.revisions();
        revisions.bookmarks + revisions.processes + revisions.rates
    }

    fn begin_bookmark_refresh(&self, now_ms: u64, force: bool) -> Option<(u64, Arc<AtomicBool>)> {
        self.bookmarks
            .begin_refresh(now_ms, BOOKMARK_SNAPSHOT_MAX_AGE_MS, force)
    }

    fn begin_process_refresh(&self, now_ms: u64, force: bool) -> Option<(u64, Arc<AtomicBool>)> {
        self.processes
            .begin_refresh(now_ms, PROCESS_SNAPSHOT_MAX_AGE_MS, force)
    }

    fn finish_bookmark_refresh(
        &self,
        generation: u64,
        result: Result<PreparedBookmarks, String>,
        now_ms: u64,
    ) -> SnapshotFinish {
        let outcome = self.bookmarks.finish(generation, result, now_ms);
        if outcome == SnapshotFinish::Changed {
            self.bookmarks_revision.fetch_add(1, Ordering::SeqCst);
        }
        outcome
    }

    fn finish_process_refresh(
        &self,
        generation: u64,
        result: Result<Vec<ProcessGroup>, String>,
        now_ms: u64,
    ) -> SnapshotFinish {
        let outcome = self.processes.finish(generation, result, now_ms);
        if outcome == SnapshotFinish::Changed {
            self.processes_revision.fetch_add(1, Ordering::SeqCst);
        }
        outcome
    }

    fn cancel_refreshes(&self) {
        self.bookmarks.cancel_refresh();
        self.processes.cancel_refresh();
    }

    fn cancel_generation(&self, source: SnapshotSource, generation: u64) {
        match source {
            SnapshotSource::Bookmarks => self.bookmarks.cancel_generation(generation),
            SnapshotSource::Processes => self.processes.cancel_generation(generation),
            SnapshotSource::Rates => {}
        }
    }

    #[cfg(test)]
    pub(crate) fn wait_bookmarks_ready(&self, timeout: Duration) -> bool {
        self.bookmarks.wait_for_data(timeout)
    }

    #[cfg(test)]
    pub(crate) fn wait_processes_ready(&self, timeout: Duration) -> bool {
        self.processes.wait_for_data(timeout)
    }

    #[cfg(test)]
    pub(crate) fn wait_processes_idle(&self, timeout: Duration) -> bool {
        self.processes.wait_idle(timeout)
    }
}

// ── Search lanes ────────────────────────────────────────────────────────────

pub(crate) struct GlobalFindJob {
    pub(crate) request: RequestId,
    pub(crate) query: String,
}

impl ReplaceableJob for GlobalFindJob {
    fn retire(self, shared: &EngineShared) {
        shared.finish_request(self.request, RequestLane::GlobalFind);
    }
}

pub(crate) struct InlineFileJob {
    pub(crate) request: RequestId,
    pub(crate) session: SessionId,
    pub(crate) query: String,
    pub(crate) query_revision: u64,
}

impl ReplaceableJob for InlineFileJob {
    fn retire(self, shared: &EngineShared) {
        shared.finish_request(self.request, RequestLane::InlineFiles);
    }
}

pub(crate) struct SnapshotJob {
    source: SnapshotSource,
    generation: u64,
}

impl ReplaceableJob for SnapshotJob {
    fn retire(self, shared: &EngineShared) {
        shared
            .snapshots
            .cancel_generation(self.source, self.generation);
    }
}

pub(crate) struct SearchLanes {
    pub(crate) global_find: ReplaceableLane<GlobalFindJob>,
    pub(crate) inline_files: ReplaceableLane<InlineFileJob>,
    pub(crate) bookmark_refresh: ReplaceableLane<SnapshotJob>,
    pub(crate) process_refresh: ReplaceableLane<SnapshotJob>,
}

impl SearchLanes {
    pub(crate) fn new() -> Self {
        Self {
            global_find: ReplaceableLane::new(),
            inline_files: ReplaceableLane::new(),
            bookmark_refresh: ReplaceableLane::new(),
            process_refresh: ReplaceableLane::new(),
        }
    }

    pub(crate) fn start(&self, shared: &Arc<EngineShared>) {
        self.global_find
            .start(shared, "commandeer-global-find", run_global_find_job);
        self.inline_files
            .start(shared, "commandeer-inline-files", run_inline_file_job);
        self.bookmark_refresh.start(
            shared,
            "commandeer-bookmark-snapshot",
            |weak, job, control| run_snapshot_job(weak, SnapshotSource::Bookmarks, job, control),
        );
        self.process_refresh.start(
            shared,
            "commandeer-process-snapshot",
            |weak, job, control| run_snapshot_job(weak, SnapshotSource::Processes, job, control),
        );
    }

    pub(crate) fn stop(&self) {
        self.global_find.stop();
        self.inline_files.stop();
        self.bookmark_refresh.stop();
        self.process_refresh.stop();
    }
}

fn run_snapshot_job(
    weak: Weak<EngineShared>,
    source: SnapshotSource,
    job: SnapshotJob,
    control: &LaneControl<SnapshotJob>,
) {
    if control.is_cancelled() || control.is_shutdown() {
        if let Some(shared) = weak.upgrade() {
            shared.snapshots.cancel_generation(source, job.generation);
        }
        return;
    }
    let Some(shared) = weak.upgrade() else {
        return;
    };
    match source {
        SnapshotSource::Bookmarks => {
            let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
                shared.services.bookmarks.list_bookmarks()
            }));
            let result = match result {
                Ok(result) => result.map(|bookmarks| PreparedBookmarks::new(&bookmarks)),
                Err(payload) => Err(format!(
                    "Provider snapshot panicked: {}",
                    panic_text(payload.as_ref())
                )),
            };
            if control.is_cancelled() || control.is_shutdown() {
                shared.snapshots.cancel_generation(source, job.generation);
                return;
            }
            let now = shared.services.clock.now_ms();
            if shared
                .snapshots
                .finish_bookmark_refresh(job.generation, result, now)
                == SnapshotFinish::Changed
            {
                shared.maybe_emit_provider_refresh(SnapshotSource::Bookmarks);
            }
        }
        SnapshotSource::Processes => {
            let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
                shared
                    .services
                    .processes
                    .list_processes()
                    .map(|processes| load_process_groups_from(&processes))
            }));
            let result = match result {
                Ok(result) => result,
                Err(payload) => Err(format!(
                    "Provider snapshot panicked: {}",
                    panic_text(payload.as_ref())
                )),
            };
            if control.is_cancelled() || control.is_shutdown() {
                shared.snapshots.cancel_generation(source, job.generation);
                return;
            }
            let now = shared.services.clock.now_ms();
            if shared
                .snapshots
                .finish_process_refresh(job.generation, result, now)
                == SnapshotFinish::Changed
            {
                shared.maybe_emit_provider_refresh(SnapshotSource::Processes);
            }
        }
        SnapshotSource::Rates => {}
    }
}

fn run_global_find_job(
    weak: Weak<EngineShared>,
    job: GlobalFindJob,
    control: &LaneControl<GlobalFindJob>,
) {
    let Some(shared) = weak.upgrade() else {
        return;
    };
    let request = job.request;
    let cancel = control.cancel_flag();
    let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
        if control.is_cancelled() || control.is_shutdown() {
            return None;
        }
        let indexed = shared.services.files.indexed(&job.query);
        let result = match indexed {
            Some(result) => result,
            None => {
                if !control.wait_cancellable(Duration::from_millis(FIND_DEBOUNCE_MS)) {
                    return None;
                }
                if control.is_cancelled() || control.is_shutdown() {
                    return None;
                }
                shared
                    .services
                    .files
                    .global_cancellable(&job.query, cancel.as_ref())
            }
        };
        Some(result)
    }));
    let result = match result {
        Ok(Some(result)) => Some(result),
        Ok(None) => None,
        Err(payload) => Some(Err(format!(
            "Provider panicked: {}",
            panic_text(payload.as_ref())
        ))),
    };
    if let Some(result) = result
        && !cancel.load(Ordering::SeqCst)
        && !control.is_shutdown()
    {
        let _ = shared.emit_action(PaletteAction::CompleteGlobalFind { request, result });
    }
    shared.finish_request(request, RequestLane::GlobalFind);
}

fn run_inline_file_job(
    weak: Weak<EngineShared>,
    job: InlineFileJob,
    control: &LaneControl<InlineFileJob>,
) {
    let Some(shared) = weak.upgrade() else {
        return;
    };
    let request = job.request;
    let session = job.session;
    let query_revision = job.query_revision;
    let cancel = control.cancel_flag();
    let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
        if control.is_cancelled() || control.is_shutdown() {
            return None;
        }
        // Adapter: index-only candidate lookup. Never Everything/walkdir.
        let batch = match crate::inline_files::inline_file_candidates(
            shared.services.files.as_ref(),
            &job.query,
            crate::inline_files::INLINE_CANDIDATE_LIMIT,
            &cancel,
        ) {
            Some(Ok(batch)) => batch,
            Some(Err(error)) => return Some(Err(error)),
            None => {
                return Some(Ok(InlineFileResults {
                    query: job.query.clone(),
                    items: Vec::new(),
                    has_more: false,
                    best_class: None,
                }));
            }
        };
        if cancel.load(Ordering::SeqCst) || control.is_shutdown() {
            return None;
        }
        let explorer = shared.services.files.explorer_folder();
        Some(Ok(crate::inline_files::rerank_inline_files(
            &batch,
            &job.query,
            explorer.as_deref(),
        )))
    }));
    let result = match result {
        Ok(result) => result,
        Err(payload) => Some(Err(format!(
            "Provider panicked: {}",
            panic_text(payload.as_ref())
        ))),
    };
    if let Some(result) = result
        && !cancel.load(Ordering::SeqCst)
        && !control.is_shutdown()
    {
        let _ = shared.emit_action(PaletteAction::CompleteInlineFiles {
            request,
            session,
            query_revision,
            result,
        });
    }
    shared.finish_request(request, RequestLane::InlineFiles);
}

// ── Provider result publication ─────────────────────────────────────────────

/// Latest observed provider context, used by snapshot refresh workers to
/// decide whether a changed snapshot would actually change visible rows.
/// `consumed_revisions` records which bookmark/process/rates revisions the
/// visible provider rows were computed from.
pub(crate) struct SearchContext {
    pub(crate) query: Option<String>,
    pub(crate) provider_commands: Arc<Vec<Arc<Command>>>,
    pub(crate) selected_item_id: Option<ItemId>,
    consumed_revisions: ProviderSnapshotRevisions,
    refresh_pending: bool,
}

impl Default for SearchContext {
    fn default() -> Self {
        Self {
            query: None,
            provider_commands: Arc::new(Vec::new()),
            selected_item_id: None,
            consumed_revisions: ProviderSnapshotRevisions::default(),
            refresh_pending: false,
        }
    }
}

pub(crate) struct ProviderSearchComputation {
    pub(crate) result: Result<Vec<Arc<Command>>, String>,
    pub(crate) revisions: ProviderSnapshotRevisions,
}

/// Equal provider results keep their existing `Arc` so view models built from
/// the same content compare equal and skip repaints.
fn same_provider_results(left: &[Arc<ProviderCommand>], right: &[Arc<ProviderCommand>]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(left, right)| Arc::ptr_eq(left, right) || left.as_ref() == right.as_ref())
}

/// Cached local zone/locale for the calculator context; only the current time
/// comes from the engine clock, so typing never re-queries the OS zone/locale.
fn calculator_context(now_ms: u64) -> ToolsContext {
    static ZONE_LOCALE: OnceLock<(String, String)> = OnceLock::new();
    let (local_zone, locale) = ZONE_LOCALE.get_or_init(|| {
        let context = ToolsContext::system();
        (context.local_zone, context.locale)
    });
    ToolsContext::new(now_ms as i64, local_zone.clone()).with_locale(locale.clone())
}

impl EngineShared {
    /// Schedule both snapshot refreshes when stale (or forced for the one-time
    /// startup warm). Never blocks.
    pub(crate) fn refresh_snapshots_if_needed(&self, force: bool) {
        if !force && !self.snapshots.is_visible() {
            return;
        }
        self.refresh_bookmarks_if_needed(force);
        self.refresh_process_if_needed(force);
    }

    /// Opening the palette refreshes process rows in the background; bookmarks
    /// keep their 60 s bound.
    pub(crate) fn refresh_snapshots_on_show(&self) {
        self.refresh_bookmarks_if_needed(false);
        self.refresh_process_if_needed(true);
    }

    /// Typing may refresh bookmarks on their bound, but process enumeration is
    /// only considered for `kill <name>` queries.
    pub(crate) fn refresh_after_provider_query(&self, query: &str) {
        if !self.snapshots.is_visible() {
            return;
        }
        self.refresh_bookmarks_if_needed(false);
        if parse_kill_query(query).is_some() {
            self.refresh_process_if_needed(false);
        }
    }

    fn refresh_bookmarks_if_needed(&self, force: bool) {
        let now = self.services.clock.now_ms();
        if let Some((generation, cancel)) = self.snapshots.begin_bookmark_refresh(now, force)
            && !self.search_lanes.bookmark_refresh.enqueue(
                SnapshotJob {
                    source: SnapshotSource::Bookmarks,
                    generation,
                },
                cancel,
            )
        {
            self.snapshots
                .cancel_generation(SnapshotSource::Bookmarks, generation);
        }
    }

    fn refresh_process_if_needed(&self, force: bool) {
        let now = self.services.clock.now_ms();
        if let Some((generation, cancel)) = self.snapshots.begin_process_refresh(now, force)
            && !self.search_lanes.process_refresh.enqueue(
                SnapshotJob {
                    source: SnapshotSource::Processes,
                    generation,
                },
                cancel,
            )
        {
            self.snapshots
                .cancel_generation(SnapshotSource::Processes, generation);
        }
    }

    pub(crate) fn cancel_snapshot_refreshes(&self) {
        self.snapshots.cancel_refreshes();
        self.search_lanes.bookmark_refresh.cancel_all();
        self.search_lanes.process_refresh.cancel_all();
    }

    /// Pure in-memory provider search over the warmed snapshots and rates. No
    /// disk or process enumeration happens here; panics stay isolated. Reads
    /// the combined snapshot revision before the data it describes.
    pub(crate) fn search_provider_commands(
        &self,
        query: &str,
    ) -> (
        Result<Vec<ProviderSearchRow>, String>,
        ProviderSnapshotRevisions,
    ) {
        let revisions = self.snapshots.revisions();
        let groups = self.snapshots.process_groups();
        let bookmarks = self.snapshots.bookmarks();
        let rates = self
            .rates
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let context = calculator_context(self.services.clock.now_ms());
        let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
            search_provider_rows_from_prepared_snapshot(
                query,
                &PreparedProviderSearchSnapshot {
                    process_groups: groups.as_deref().map(Vec::as_slice),
                    bookmarks: bookmarks.as_deref(),
                },
                rates.as_ref(),
                &context,
            )
        }));
        let result = match result {
            Ok(rows) => Ok(rows),
            Err(payload) => Err(format!(
                "Provider panicked: {}",
                panic_text(payload.as_ref())
            )),
        };
        (result, revisions)
    }

    fn search_provider_candidates(
        &self,
        query: &str,
    ) -> Option<(Vec<Arc<Command>>, ProviderSnapshotRevisions)> {
        let (result, revisions) = self.search_provider_commands(query);
        result.ok().map(|rows| {
            let commands = rows.into_iter().map(|row| row.into_parts().1).collect();
            (commands, revisions)
        })
    }

    /// Compute one atomic provider result and remember the full commands for
    /// activation lookups by id.
    pub(crate) fn compute_provider_search(&self, query: &str) -> ProviderSearchComputation {
        let (result, revisions) = self.search_provider_commands(query);
        let result = result.map(|rows| {
            let mut provider_commands = Vec::with_capacity(rows.len());
            let mut core_commands = Vec::with_capacity(rows.len());
            for row in rows {
                let (provider, core) = row.into_parts();
                provider_commands.push(provider);
                core_commands.push(core);
            }
            let mut current = self
                .provider_results
                .write()
                .unwrap_or_else(|error| error.into_inner());
            if !same_provider_results(current.as_slice(), &provider_commands) {
                *current = Arc::new(provider_commands);
            }
            core_commands
        });
        ProviderSearchComputation { result, revisions }
    }

    pub(crate) fn clear_provider_results(&self) {
        let mut current = self
            .provider_results
            .write()
            .unwrap_or_else(|error| error.into_inner());
        if !current.is_empty() {
            *current = Arc::new(Vec::new());
        }
    }

    pub(crate) fn provider_results(&self) -> Arc<Vec<Arc<ProviderCommand>>> {
        Arc::clone(
            &self
                .provider_results
                .read()
                .unwrap_or_else(|error| error.into_inner()),
        )
    }

    pub(crate) fn update_search_context(
        &self,
        query: Option<String>,
        provider_commands: Arc<Vec<Arc<Command>>>,
        selected_item_id: Option<ItemId>,
        consumed_revisions: Option<ProviderSnapshotRevisions>,
    ) {
        let mut context = lock(&self.search_context);
        if context.query != query {
            context.refresh_pending = false;
            context.query = query;
            if context.query.is_none() {
                context.consumed_revisions = self.snapshots.revisions();
            }
        }
        if let Some(revisions) = consumed_revisions {
            context.consumed_revisions = revisions;
        }
        if !Arc::ptr_eq(&context.provider_commands, &provider_commands) {
            context.provider_commands = provider_commands;
        }
        context.selected_item_id = selected_item_id;
    }

    pub(crate) fn selected_item_id(&self) -> Option<ItemId> {
        lock(&self.search_context).selected_item_id.clone()
    }

    pub(crate) fn clear_refresh_pending(&self) {
        {
            let mut context = lock(&self.search_context);
            context.refresh_pending = false;
        }
        self.recheck_provider_refresh();
    }

    /// Re-check the snapshot revisions after publishing the search context so
    /// a completion that landed before or during publication cannot be lost.
    pub(crate) fn recheck_provider_refresh(&self) {
        self.emit_provider_refresh_if_changed(None);
    }

    /// When a changed snapshot lands, emit one light refresh action only if the
    /// currently visible root query would actually render different rows.
    pub(crate) fn maybe_emit_provider_refresh(&self, source: SnapshotSource) {
        self.emit_provider_refresh_if_changed(Some(source));
    }

    fn emit_provider_refresh_if_changed(&self, source: Option<SnapshotSource>) {
        let (query, current_commands) = {
            let context = lock(&self.search_context);
            if context.refresh_pending {
                return;
            }
            let Some(query) = context.query.clone() else {
                return;
            };
            let current_revisions = self.snapshots.revisions();
            let changed = match source {
                Some(source) => {
                    current_revisions.source_newer_than(context.consumed_revisions, source)
                }
                None => current_revisions.affects_query(context.consumed_revisions, &query),
            };
            if !changed {
                return;
            }
            if matches!(source, Some(SnapshotSource::Processes))
                && parse_kill_query(&query).is_none()
            {
                return;
            }
            (query, Arc::clone(&context.provider_commands))
        };
        let Some((candidate, candidate_revisions)) = self.search_provider_candidates(&query) else {
            return;
        };
        if candidate.as_slice() == current_commands.as_slice() {
            let mut context = lock(&self.search_context);
            if !context.refresh_pending
                && context.query.as_deref() == Some(query.as_str())
                && context.provider_commands.as_slice() == current_commands.as_slice()
            {
                context.consumed_revisions =
                    context.consumed_revisions.merge_newer(candidate_revisions);
            }
            return;
        }
        {
            let mut context = lock(&self.search_context);
            if context.refresh_pending
                || context.query.as_deref() != Some(query.as_str())
                || context.provider_commands.as_slice() != current_commands.as_slice()
            {
                return;
            }
            context.refresh_pending = true;
        }
        if !self.emit_action(PaletteAction::RefreshProviderSearch) {
            let mut context = lock(&self.search_context);
            context.refresh_pending = false;
        }
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    struct TestGate {
        state: Mutex<TestGateState>,
        cv: Condvar,
    }

    #[derive(Default)]
    struct TestGateState {
        entered: bool,
        released: bool,
    }

    impl TestGate {
        fn new() -> Self {
            Self {
                state: Mutex::new(TestGateState::default()),
                cv: Condvar::new(),
            }
        }

        fn wait_here(&self) {
            let mut state = lock(&self.state);
            state.entered = true;
            self.cv.notify_all();
            while !state.released {
                state = self
                    .cv
                    .wait(state)
                    .unwrap_or_else(|error| error.into_inner());
            }
        }

        fn wait_entered(&self, timeout: Duration) -> bool {
            let deadline = Instant::now() + timeout;
            let mut state = lock(&self.state);
            while !state.entered {
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    return state.entered;
                };
                let (guard, _) = self
                    .cv
                    .wait_timeout(state, remaining)
                    .unwrap_or_else(|error| error.into_inner());
                state = guard;
            }
            true
        }

        fn release(&self) {
            lock(&self.state).released = true;
            self.cv.notify_all();
        }
    }

    struct GatedSnapshot {
        value: u32,
        fingerprint_gate: Option<Arc<TestGate>>,
        drop_gate: Option<Arc<TestGate>>,
    }

    impl GatedSnapshot {
        fn plain(value: u32) -> Self {
            Self {
                value,
                fingerprint_gate: None,
                drop_gate: None,
            }
        }
    }

    impl SnapshotContent for GatedSnapshot {
        fn snapshot_fingerprint(&self) -> u64 {
            if let Some(gate) = &self.fingerprint_gate {
                gate.wait_here();
            }
            u64::from(self.value)
        }
    }

    impl Drop for GatedSnapshot {
        fn drop(&mut self) {
            if let Some(gate) = &self.drop_gate {
                gate.wait_here();
            }
        }
    }

    #[test]
    fn snapshot_generation_drops_reversed_completions_and_late_errors() {
        let cell: SnapshotCell<Vec<u32>> = SnapshotCell::new();
        let (g1, cancel1) = cell.begin_refresh(0, 100, true).unwrap();
        assert!(!cancel1.load(Ordering::SeqCst));
        // A cancelled generation that is replaced by a newer request.
        cell.cancel_refresh();
        assert!(cancel1.load(Ordering::SeqCst));
        let (g2, _cancel2) = cell.begin_refresh(10, 100, true).unwrap();
        assert_ne!(g1, g2);
        assert_eq!(cell.finish(g2, Ok(vec![2, 3]), 20), SnapshotFinish::Changed);
        // Older success/error arriving after the newer one is stale.
        assert_eq!(cell.finish(g1, Ok(vec![1]), 30), SnapshotFinish::Stale);
        assert_eq!(
            cell.finish(g1, Err("late error".into()), 30),
            SnapshotFinish::Stale
        );
        assert_eq!(cell.snapshot().unwrap().as_slice(), &[2, 3]);

        // Failed current refresh keeps the last good snapshot and its age.
        let (g3, _) = cell.begin_refresh(200, 100, true).unwrap();
        assert_eq!(
            cell.finish(g3, Err("offline".into()), 210),
            SnapshotFinish::Failed
        );
        assert_eq!(cell.snapshot().unwrap().as_slice(), &[2, 3]);

        // Unchanged refresh advances the age without reporting a change.
        let (g4, _) = cell.begin_refresh(300, 100, true).unwrap();
        assert_eq!(
            cell.finish(g4, Ok(vec![2, 3]), 310),
            SnapshotFinish::Unchanged
        );
        assert_eq!(cell.snapshot().unwrap().as_slice(), &[2, 3]);

        // Fresh data is not refreshed until the age bound elapses.
        assert!(cell.begin_refresh(311, 100, false).is_none());
        assert!(cell.begin_refresh(410, 100, false).is_some());
    }

    fn test_bookmark(name: &str, url: &str) -> commandeer_files::Bookmark {
        commandeer_files::Bookmark {
            name: name.to_string(),
            url: url.to_string(),
            browser: "Chrome".to_string(),
        }
    }

    #[test]
    fn provider_snapshot_revision_bumps_only_on_changed_content() {
        let snapshots = ProviderSnapshots::new();
        let first = PreparedBookmarks::new(&[test_bookmark("Alpha", "https://alpha.test/")]);
        let (generation, _) = snapshots.begin_bookmark_refresh(0, true).unwrap();
        assert_eq!(
            snapshots.finish_bookmark_refresh(generation, Ok(first), 0),
            SnapshotFinish::Changed
        );
        assert_eq!(snapshots.revisions().bookmarks, 1);
        let published = snapshots.bookmarks().unwrap();

        // A freshly prepared but equal collection is Unchanged and does not
        // advance the revision or replace the published Arc.
        let same = PreparedBookmarks::new(&[test_bookmark("Alpha", "https://alpha.test/")]);
        let (generation, _) = snapshots.begin_bookmark_refresh(100, true).unwrap();
        assert_eq!(
            snapshots.finish_bookmark_refresh(generation, Ok(same), 100),
            SnapshotFinish::Unchanged
        );
        assert_eq!(snapshots.revisions().bookmarks, 1);
        assert!(Arc::ptr_eq(&published, &snapshots.bookmarks().unwrap()));
        drop(published);

        let changed = PreparedBookmarks::new(&[test_bookmark("Beta", "https://beta.test/")]);
        let (generation, _) = snapshots.begin_bookmark_refresh(200, true).unwrap();
        assert_eq!(
            snapshots.finish_bookmark_refresh(generation, Ok(changed), 200),
            SnapshotFinish::Changed
        );
        assert_eq!(snapshots.revisions().bookmarks, 2);
        assert_eq!(snapshots.bookmarks().unwrap().len(), 1);

        let groups = vec![ProcessGroup {
            name: "demo".to_string(),
            pids: vec![7],
            memory: 1,
            exe_path: None,
        }];
        let (generation, _) = snapshots.begin_process_refresh(300, true).unwrap();
        assert_eq!(
            snapshots.finish_process_refresh(generation, Ok(groups.clone()), 300),
            SnapshotFinish::Changed
        );
        assert_eq!(snapshots.revisions().processes, 1);
        let (generation, _) = snapshots.begin_process_refresh(400, true).unwrap();
        assert_eq!(
            snapshots.finish_process_refresh(generation, Ok(groups), 400),
            SnapshotFinish::Unchanged
        );
        assert_eq!(snapshots.revisions().processes, 1);
        let changed_groups = vec![ProcessGroup {
            name: "demo".to_string(),
            pids: vec![7, 8],
            memory: 1,
            exe_path: None,
        }];
        let (generation, _) = snapshots.begin_process_refresh(500, true).unwrap();
        assert_eq!(
            snapshots.finish_process_refresh(generation, Ok(changed_groups), 500),
            SnapshotFinish::Changed
        );
        assert_eq!(snapshots.revisions().processes, 2);
    }

    #[test]
    fn snapshot_read_is_not_blocked_while_fingerprint_is_computed() {
        let cell = Arc::new(SnapshotCell::<GatedSnapshot>::new());
        let (generation, _) = cell.begin_refresh(0, 100, true).unwrap();
        assert_eq!(
            cell.finish(generation, Ok(GatedSnapshot::plain(1)), 0),
            SnapshotFinish::Changed
        );

        let gate = Arc::new(TestGate::new());
        let (generation, _) = cell.begin_refresh(10, 100, true).unwrap();
        let worker_cell = Arc::clone(&cell);
        let worker_gate = Arc::clone(&gate);
        let worker = thread::spawn(move || {
            worker_cell.finish(
                generation,
                Ok(GatedSnapshot {
                    value: 2,
                    fingerprint_gate: Some(worker_gate),
                    drop_gate: None,
                }),
                10,
            )
        });
        assert!(
            gate.wait_entered(Duration::from_secs(2)),
            "worker should be computing the fingerprint off the lock"
        );

        let (tx, rx) = std::sync::mpsc::channel();
        let reader_cell = Arc::clone(&cell);
        thread::spawn(move || {
            let value = reader_cell.snapshot().map(|snapshot| snapshot.value);
            let _ = tx.send(value);
        });
        let read = rx.recv_timeout(Duration::from_secs(2));
        gate.release();
        assert_eq!(read, Ok(Some(1)));
        assert_eq!(worker.join().unwrap(), SnapshotFinish::Changed);
        assert_eq!(cell.snapshot().unwrap().value, 2);
    }

    #[test]
    fn snapshot_read_is_not_blocked_while_replaced_snapshot_drops() {
        let cell = Arc::new(SnapshotCell::<GatedSnapshot>::new());
        let drop_gate = Arc::new(TestGate::new());
        let (generation, _) = cell.begin_refresh(0, 100, true).unwrap();
        assert_eq!(
            cell.finish(
                generation,
                Ok(GatedSnapshot {
                    value: 1,
                    fingerprint_gate: None,
                    drop_gate: Some(Arc::clone(&drop_gate)),
                }),
                0,
            ),
            SnapshotFinish::Changed
        );

        let (generation, _) = cell.begin_refresh(10, 100, true).unwrap();
        let worker_cell = Arc::clone(&cell);
        let worker =
            thread::spawn(move || worker_cell.finish(generation, Ok(GatedSnapshot::plain(2)), 10));
        assert!(
            drop_gate.wait_entered(Duration::from_secs(2)),
            "replaced snapshot should be dropping off the lock"
        );

        let (tx, rx) = std::sync::mpsc::channel();
        let reader_cell = Arc::clone(&cell);
        thread::spawn(move || {
            let value = reader_cell.snapshot().map(|snapshot| snapshot.value);
            let _ = tx.send(value);
        });
        let read = rx.recv_timeout(Duration::from_secs(2));
        drop_gate.release();
        assert_eq!(read, Ok(Some(2)));
        assert_eq!(worker.join().unwrap(), SnapshotFinish::Changed);
        assert_eq!(cell.snapshot().unwrap().value, 2);
    }

    #[test]
    #[ignore]
    fn bench_bookmark_snapshot_publish_vs_ui_search_latency() {
        use std::hint::black_box;
        use std::sync::mpsc;

        const BOOKMARK_COUNT: usize = 20_000;
        const SAMPLES: usize = 2_000;

        let bookmarks: Arc<Vec<commandeer_files::Bookmark>> = Arc::new(
            (0..BOOKMARK_COUNT)
                .map(|index| commandeer_files::Bookmark {
                    name: format!("Example bookmark {index:05}"),
                    url: format!("https://site-{:03}.example.test/path/{index}", index % 500),
                    browser: "Chrome".to_string(),
                })
                .collect(),
        );
        let snapshots = Arc::new(ProviderSnapshots::new());
        let prepared = PreparedBookmarks::new(&bookmarks);
        let (generation, _) = snapshots.begin_bookmark_refresh(0, true).unwrap();
        assert_eq!(
            snapshots.finish_bookmark_refresh(generation, Ok(prepared.clone()), 0),
            SnapshotFinish::Changed
        );
        assert_eq!(snapshots.revisions().bookmarks, 1);

        let stop = Arc::new(AtomicBool::new(false));
        let worker_snapshots = Arc::clone(&snapshots);
        let worker_stop = Arc::clone(&stop);
        let (prepared_tx, prepared_rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            let mut publishes = 0usize;
            let mut first = true;
            while !worker_stop.load(Ordering::SeqCst) {
                let next = prepared.clone();
                if first {
                    first = false;
                    let _ = prepared_tx.send(());
                }
                if let Some((generation, _)) = worker_snapshots.begin_bookmark_refresh(0, true) {
                    assert_eq!(
                        worker_snapshots.finish_bookmark_refresh(generation, Ok(next), 0),
                        SnapshotFinish::Unchanged
                    );
                    publishes += 1;
                }
                thread::yield_now();
            }
            publishes
        });
        prepared_rx
            .recv_timeout(Duration::from_secs(30))
            .expect("bookmark publish worker should prepare a snapshot");

        let mut samples = Vec::with_capacity(SAMPLES);
        for _ in 0..SAMPLES {
            let start = Instant::now();
            let snapshot = snapshots.bookmarks().expect("warmed bookmark snapshot");
            let rows = snapshot.search("ex");
            let elapsed = start.elapsed();
            assert_eq!(rows.len(), BOOKMARK_COUNT);
            black_box(&rows);
            samples.push(elapsed.as_secs_f64() * 1000.0);
        }
        stop.store(true, Ordering::SeqCst);
        let publishes = worker.join().unwrap();
        assert!(publishes > 0, "worker should publish unchanged snapshots");
        assert_eq!(
            snapshots.revisions().bookmarks,
            1,
            "unchanged publishes must not bump the revision"
        );

        samples.sort_by(|a, b| a.total_cmp(b));
        let percentile = |p: f64| {
            let rank = ((p / 100.0) * samples.len() as f64).ceil() as usize;
            samples[rank.clamp(1, samples.len()) - 1]
        };
        println!(
            "UI snapshot()+search under 20,000-bookmark unchanged refresh: n={SAMPLES} publishes={publishes} p50={:.4} ms p95={:.4} ms p99={:.4} ms max={:.4} ms",
            percentile(50.0),
            percentile(95.0),
            percentile(99.0),
            samples[samples.len() - 1]
        );
    }
}
