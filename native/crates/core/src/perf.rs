//! Opt-in palette performance trace and per-thread work counters.
//!
//! Tracing is off unless [`enable`] is called (the app does so when
//! `COMMANDEER_PERF_TRACE` names an output file). Events carry only timings,
//! counts and generations: never query text, labels, paths or clipboard data.
//! The buffer is bounded and is written outside measured interactions.
//!
//! Counters are thread-local and always on (one `Cell` increment), so a test
//! can assert how much work its own thread did while other tests run.

use std::cell::Cell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// What happened. The meaning of `a` and `b` in [`mark`] is given per variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Mark {
    /// Global hotkey received.
    Hotkey,
    /// Show session began. `a`: 1 when text was already waiting.
    Show,
    /// Palette hidden.
    Hide,
    /// Query text reached the palette. `a`: UTF-16 length.
    QueryInput,
    /// Keyboard event reached the palette reducer.
    KeyInput,
    /// Full ranking pass. `a`: records scanned, `b`: matches.
    RankStart,
    RankEnd,
    /// Visible rows rebuilt. `a`: row count.
    RowsBuilt,
    /// View model adopted for painting. `a`: row count, `b`: selected index.
    Adopt,
    /// Layout snapshot computed. `a`: logical height.
    Layout,
    /// A window height was requested. `a`: logical height.
    ResizeRequest,
    /// A native size write was made. `a`: physical width, `b`: physical height.
    ResizeWrite,
    /// A request needed no native write.
    ResizeSkip,
    RenderStart,
    RenderEnd,
    /// Programmatic list/grid scroll. `a`: index.
    Scroll,
    /// Batch of resolved icons applied. `a`: icon count.
    IconBatch,
    /// Obsolete async result dropped.
    StaleDrop,
    /// Command activated from the palette.
    Activate,
    /// An immediate paint was requested after user input. `a`: always 0.
    PaintRequest,
    /// First frame callback after a render.
    Frame,
}

const MARKS: usize = Mark::Frame as usize + 1;
const CAPACITY: usize = 1 << 17;

#[derive(Clone, Copy)]
struct Event {
    nanos: u64,
    mark: Mark,
    a: i64,
    b: i64,
}

struct Trace {
    path: PathBuf,
    started: Instant,
    events: Mutex<Vec<Event>>,
    dropped: AtomicU64,
}

static ENABLED: AtomicBool = AtomicBool::new(false);
static TRACE: OnceLock<Trace> = OnceLock::new();

thread_local! {
    static COUNTS: [Cell<u64>; MARKS] = const { [const { Cell::new(0) }; MARKS] };
}

/// Start recording into a bounded buffer that [`flush`] appends to `path`.
pub fn enable(path: &Path) {
    let _ = TRACE.set(Trace {
        path: path.to_owned(),
        started: Instant::now(),
        events: Mutex::new(Vec::with_capacity(CAPACITY)),
        dropped: AtomicU64::new(0),
    });
    ENABLED.store(true, Ordering::Release);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Count `mark` on this thread and record it when tracing is on.
#[inline]
pub fn mark(mark: Mark, a: i64, b: i64) {
    COUNTS.with(|counts| {
        let count = &counts[mark as usize];
        count.set(count.get().wrapping_add(1));
    });
    if ENABLED.load(Ordering::Relaxed) {
        record(mark, a, b);
    }
}

#[cold]
fn record(mark: Mark, a: i64, b: i64) {
    let Some(trace) = TRACE.get() else { return };
    let nanos = trace.started.elapsed().as_nanos() as u64;
    let mut events = trace.events.lock().unwrap_or_else(|e| e.into_inner());
    if events.len() < CAPACITY {
        events.push(Event { nanos, mark, a, b });
    } else {
        trace.dropped.fetch_add(1, Ordering::Relaxed);
    }
}

/// How often `mark` was recorded on the calling thread.
pub fn count(mark: Mark) -> u64 {
    COUNTS.with(|counts| counts[mark as usize].get())
}

/// Append buffered events as `nanos,mark,a,b` lines. Call only when no
/// interaction is being measured, such as after the palette hides.
pub fn flush() {
    if !enabled() {
        return;
    }
    let Some(trace) = TRACE.get() else { return };
    let events: Vec<Event> = {
        let mut events = trace.events.lock().unwrap_or_else(|e| e.into_inner());
        let copy = events.clone();
        events.clear();
        copy
    };
    let dropped = trace.dropped.swap(0, Ordering::Relaxed);
    let mut text = String::with_capacity(events.len() * 32);
    for Event { nanos, mark, a, b } in events {
        use std::fmt::Write as _;
        let _ = writeln!(text, "{nanos},{mark:?},{a},{b}");
    }
    if dropped > 0 {
        use std::fmt::Write as _;
        let _ = writeln!(text, "0,Dropped,{dropped},0");
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&trace.path);
    if let Ok(mut file) = file {
        let _ = file.write_all(text.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_are_per_thread() {
        let before = count(Mark::Scroll);
        mark(Mark::Scroll, 1, 0);
        std::thread::spawn(|| mark(Mark::Scroll, 1, 0))
            .join()
            .unwrap();
        assert_eq!(count(Mark::Scroll), before + 1);
    }
}
