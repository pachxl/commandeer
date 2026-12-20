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

use commandeer_core::palette::{Command, FIND_DEBOUNCE_MS, PaletteAction, RequestId, RequestLane};
use commandeer_files::Bookmark;
use commandeer_providers::{
    ProcessGroup, ProviderCommand, ProviderSearchSnapshot, load_process_groups_from,
    search_providers_from_snapshot,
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

/// One long-lived worker with at most one replaceable pending job. A newer
/// enqueue cancels and replaces the pending job; the running job observes its
/// shared cancellation flag and drops its result. Shutdown never joins a
/// worker that is still inside a stalled job.
pub(crate) struct ReplaceableLane<J: Send + 'static> {
    state: Arc<LaneState<J>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

struct LaneState<J: Send + 'static> {
    inner: Mutex<LaneInner<J>>,
    cv: Condvar,
}

struct LaneInner<J: Send + 'static> {
    pending: Option<PendingJob<J>>,
    running: Option<Arc<AtomicBool>>,
    shutdown: bool,
    worker_id: Option<ThreadId>,
}

struct PendingJob<J> {
    job: J,
    cancel: Arc<AtomicBool>,
}

pub(crate) struct LaneControl<J: Send + 'static> {
    state: Arc<LaneState<J>>,
    cancel: Arc<AtomicBool>,
}

impl<J: Send + 'static> LaneControl<J> {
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

impl<J: Send + 'static> ReplaceableLane<J> {
    pub(crate) fn new() -> Self {
        Self {
            state: Arc::new(LaneState {
                inner: Mutex::new(LaneInner {
                    pending: None,
                    running: None,
                    shutdown: false,
                    worker_id: None,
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
        let mut inner = lock(&self.state.inner);
        if inner.shutdown {
            cancel.store(true, Ordering::SeqCst);
            return false;
        }
        if let Some(old) = inner.pending.replace(PendingJob {
            job,
            cancel: Arc::clone(&cancel),
        }) {
            old.cancel.store(true, Ordering::SeqCst);
        }
        self.state.cv.notify_all();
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
        let mut inner = lock(&self.state.inner);
        if let Some(pending) = inner.pending.take() {
            pending.cancel.store(true, Ordering::SeqCst);
        }
        if let Some(running) = inner.running.as_ref() {
            running.store(true, Ordering::SeqCst);
        }
        self.state.cv.notify_all();
    }

    /// Stop the lane without hanging on a stalled job. An idle worker is
    /// joined; a busy worker is detached and exits as soon as its job returns.
    pub(crate) fn stop(&self) {
        let handle = {
            let mut inner = lock(&self.state.inner);
            inner.shutdown = true;
            if let Some(pending) = inner.pending.take() {
                pending.cancel.store(true, Ordering::SeqCst);
            }
            if let Some(running) = inner.running.as_ref() {
                running.store(true, Ordering::SeqCst);
            }
            let busy = inner.running.is_some();
            let worker_id = inner.worker_id;
            self.state.cv.notify_all();
            drop(inner);
            let handle = lock(&self.worker).take();
            if busy
                || worker_id == Some(thread::current().id())
                || handle
                    .as_ref()
                    .is_some_and(|handle| handle.thread().id() == thread::current().id())
            {
                drop(handle);
                None
            } else {
                handle
            }
        };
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

fn lane_worker<J: Send + 'static, F>(weak: Weak<EngineShared>, state: Arc<LaneState<J>>, handle: F)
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

struct SnapshotState<T> {
    data: Option<Arc<T>>,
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

impl<T: PartialEq> SnapshotCell<T> {
    fn new() -> Self {
        Self {
            state: Mutex::new(SnapshotState {
                data: None,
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
        let outcome = match result {
            Ok(next) => {
                let changed = state
                    .data
                    .as_ref()
                    .is_none_or(|previous| previous.as_ref() != &next);
                state.fetched_at_ms = Some(now_ms);
                if changed {
                    state.data = Some(Arc::new(next));
                    SnapshotFinish::Changed
                } else {
                    SnapshotFinish::Unchanged
                }
            }
            Err(_) => SnapshotFinish::Failed,
        };
        self.cv.notify_all();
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
}

pub(crate) struct ProviderSnapshots {
    bookmarks: SnapshotCell<Vec<Bookmark>>,
    processes: SnapshotCell<Vec<ProcessGroup>>,
    visible: AtomicBool,
    revision: AtomicU64,
}

impl ProviderSnapshots {
    pub(crate) fn new() -> Self {
        Self {
            bookmarks: SnapshotCell::new(),
            processes: SnapshotCell::new(),
            visible: AtomicBool::new(false),
            revision: AtomicU64::new(0),
        }
    }

    pub(crate) fn set_visible(&self, visible: bool) {
        self.visible.store(visible, Ordering::SeqCst);
    }

    pub(crate) fn is_visible(&self) -> bool {
        self.visible.load(Ordering::SeqCst)
    }

    pub(crate) fn bookmarks(&self) -> Option<Arc<Vec<Bookmark>>> {
        self.bookmarks.snapshot()
    }

    pub(crate) fn process_groups(&self) -> Option<Arc<Vec<ProcessGroup>>> {
        self.processes.snapshot()
    }

    #[cfg(test)]
    pub(crate) fn revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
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
        result: Result<Vec<Bookmark>, String>,
        now_ms: u64,
    ) -> SnapshotFinish {
        let outcome = self.bookmarks.finish(generation, result, now_ms);
        if outcome == SnapshotFinish::Changed {
            self.revision.fetch_add(1, Ordering::SeqCst);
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
            self.revision.fetch_add(1, Ordering::SeqCst);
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

pub(crate) struct SnapshotJob {
    generation: u64,
}

pub(crate) struct SearchLanes {
    pub(crate) global_find: ReplaceableLane<GlobalFindJob>,
    pub(crate) bookmark_refresh: ReplaceableLane<SnapshotJob>,
    pub(crate) process_refresh: ReplaceableLane<SnapshotJob>,
}

impl SearchLanes {
    pub(crate) fn new() -> Self {
        Self {
            global_find: ReplaceableLane::new(),
            bookmark_refresh: ReplaceableLane::new(),
            process_refresh: ReplaceableLane::new(),
        }
    }

    pub(crate) fn start(&self, shared: &Arc<EngineShared>) {
        self.global_find
            .start(shared, "commandeer-global-find", run_global_find_job);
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
            let _ = shared
                .snapshots
                .finish_bookmark_refresh(job.generation, result, now);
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
            let _ = shared
                .snapshots
                .finish_process_refresh(job.generation, result, now);
        }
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

// ── Provider result publication ─────────────────────────────────────────────

#[derive(Debug)]
pub(crate) enum ProviderAdopt {
    Stale,
    Unchanged,
    Publish(Result<Vec<Command>, String>),
}

pub(crate) struct ProviderSearchState {
    generation: u64,
    results: Arc<Vec<ProviderCommand>>,
    last_core: Option<Vec<Command>>,
    last_error: Option<String>,
}

impl ProviderSearchState {
    pub(crate) fn new() -> Self {
        Self {
            generation: 0,
            results: Arc::new(Vec::new()),
            last_core: None,
            last_error: None,
        }
    }

    pub(crate) fn begin(&mut self) -> u64 {
        self.generation += 1;
        self.generation
    }

    pub(crate) fn results(&self) -> Arc<Vec<ProviderCommand>> {
        Arc::clone(&self.results)
    }

    pub(crate) fn clear_results(&mut self) {
        self.results = Arc::new(Vec::new());
        self.last_core = None;
        self.last_error = None;
    }

    /// Adopt a result only when its generation is still current. Identical
    /// successful results and repeated identical errors emit no event.
    pub(crate) fn adopt(
        &mut self,
        generation: u64,
        result: Result<Vec<ProviderCommand>, String>,
    ) -> ProviderAdopt {
        if generation != self.generation {
            return ProviderAdopt::Stale;
        }
        match result {
            Ok(commands) => {
                let core_commands: Vec<Command> = commands
                    .iter()
                    .map(ProviderCommand::to_core_command)
                    .collect();
                self.results = Arc::new(commands);
                self.last_error = None;
                if self.last_core.as_ref() == Some(&core_commands) {
                    ProviderAdopt::Unchanged
                } else {
                    self.last_core = Some(core_commands.clone());
                    ProviderAdopt::Publish(Ok(core_commands))
                }
            }
            Err(error) => {
                if self.last_error.as_deref() == Some(error.as_str()) {
                    ProviderAdopt::Unchanged
                } else {
                    self.last_error = Some(error.clone());
                    ProviderAdopt::Publish(Err(error))
                }
            }
        }
    }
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
    /// Schedule background snapshot refreshes when visible (or for the one-time
    /// startup warm). Never blocks; stale rows are served until the refresh
    /// lands and are picked up by a later query.
    pub(crate) fn refresh_snapshots_if_needed(&self, force: bool) {
        if !force && !self.snapshots.is_visible() {
            return;
        }
        let now = self.services.clock.now_ms();
        if let Some((generation, cancel)) = self.snapshots.begin_bookmark_refresh(now, force)
            && !self
                .search_lanes
                .bookmark_refresh
                .enqueue(SnapshotJob { generation }, cancel)
        {
            self.snapshots
                .cancel_generation(SnapshotSource::Bookmarks, generation);
        }
        if let Some((generation, cancel)) = self.snapshots.begin_process_refresh(now, force)
            && !self
                .search_lanes
                .process_refresh
                .enqueue(SnapshotJob { generation }, cancel)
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

    /// Synchronous provider search over the in-memory snapshots and rates. It
    /// never touches disk or process enumeration and emits one atomic result.
    pub(crate) fn search_providers_now(&self, request: RequestId, query: &str) {
        let cancel = self.request_flag(request, RequestLane::ProviderSearch);
        let generation = lock(&self.provider_search).begin();
        let groups = self.snapshots.process_groups();
        let bookmarks = self.snapshots.bookmarks();
        let rates = self
            .rates
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let context = calculator_context(self.services.clock.now_ms());
        let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
            search_providers_from_snapshot(
                query,
                &ProviderSearchSnapshot {
                    process_groups: groups.as_deref().map(Vec::as_slice),
                    bookmarks: bookmarks.as_deref().map(Vec::as_slice),
                },
                rates.as_ref(),
                &context,
            )
        }));
        let result = match result {
            Ok(commands) => Ok(commands),
            Err(payload) => Err(format!(
                "Provider panicked: {}",
                panic_text(payload.as_ref())
            )),
        };
        if cancel.load(Ordering::SeqCst) {
            self.finish_request(request, RequestLane::ProviderSearch);
        } else {
            let outcome = lock(&self.provider_search).adopt(generation, result);
            self.finish_request(request, RequestLane::ProviderSearch);
            match outcome {
                ProviderAdopt::Stale | ProviderAdopt::Unchanged => {}
                ProviderAdopt::Publish(result) => {
                    let _ =
                        self.emit_action(PaletteAction::CompleteProviderSearch { request, result });
                }
            }
        }
        if self.snapshots.is_visible() {
            self.refresh_snapshots_if_needed(false);
        }
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;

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
}
