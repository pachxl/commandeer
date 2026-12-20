//! Shared open orchestration: prepare GPUI state first, reveal natively
//! outside any app update so WM_SHOWWINDOW paints the prepared frame, then
//! finish or roll back. Used by hotkey, intents and the legacy Shown path.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, ThreadId},
};

use gpui::{AsyncWindowContext, Pixels, Point, WeakEntity};

use crate::{palette::Palette, shell::Foreground};

pub(crate) trait NativeOpen: Send + Sync {
    fn capture_foreground(&self) -> Option<Foreground>;
    fn prepare_show(&self, window_id: isize, height: i32, scale: f64) -> anyhow::Result<()>;
    fn cursor_window_position(&self, window_id: isize) -> Option<Point<Pixels>>;
    fn reveal(&self, window_id: isize) -> anyhow::Result<()>;
    fn focus(&self, window_id: isize) -> anyhow::Result<()>;
    fn rollback(&self, window_id: isize, previous: Option<Foreground>);
    fn hide(&self, window_id: isize, restore_previous: Option<Foreground>);
    fn is_visible(&self, window_id: isize) -> bool;
    fn is_foreground(&self, window_id: isize) -> bool;
}

/// No-op native adapter for headless windows.
pub(crate) struct VirtualOpen {
    visible: AtomicBool,
    foreground: AtomicBool,
}

impl VirtualOpen {
    pub(crate) fn new() -> Self {
        Self {
            visible: AtomicBool::new(false),
            foreground: AtomicBool::new(false),
        }
    }
}

impl NativeOpen for VirtualOpen {
    fn capture_foreground(&self) -> Option<Foreground> {
        None
    }

    fn prepare_show(&self, _: isize, _: i32, _: f64) -> anyhow::Result<()> {
        Ok(())
    }

    fn cursor_window_position(&self, _: isize) -> Option<Point<Pixels>> {
        None
    }

    fn reveal(&self, _: isize) -> anyhow::Result<()> {
        self.visible.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn focus(&self, _: isize) -> anyhow::Result<()> {
        self.foreground.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn rollback(&self, _: isize, _: Option<Foreground>) {
        self.visible.store(false, Ordering::SeqCst);
        self.foreground.store(false, Ordering::SeqCst);
    }

    fn hide(&self, _: isize, _: Option<Foreground>) {
        self.visible.store(false, Ordering::SeqCst);
        self.foreground.store(false, Ordering::SeqCst);
    }

    fn is_visible(&self, _: isize) -> bool {
        self.visible.load(Ordering::SeqCst)
    }

    fn is_foreground(&self, _: isize) -> bool {
        self.foreground.load(Ordering::SeqCst)
    }
}

pub(crate) enum OpenRoute {
    Toggle,
    Open,
    NavigateCommand(String),
    CommandHotkey(String),
    Shown(Option<Foreground>),
}

pub(crate) struct PreparedOpen {
    pub(crate) token: u64,
    pub(crate) height: i32,
    pub(crate) scale: f64,
    pub(crate) window_id: isize,
    pub(crate) previous: Option<Foreground>,
}

pub(crate) struct OpeningState {
    pub(crate) token: u64,
    pub(crate) check_activation: bool,
}

pub(crate) enum PrepareOutcome {
    Prepared(PreparedOpen),
    Handled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenRunOutcome {
    Completed,
    Handled,
    Fallback,
}

pub(crate) fn run_open_action(
    cx: &mut AsyncWindowContext,
    palette: &WeakEntity<Palette>,
    native: &Arc<dyn NativeOpen>,
    route: OpenRoute,
) -> OpenRunOutcome {
    let prepared = match palette.update_in(cx, |palette, window, cx| {
        palette.prepare_open(route, window, cx)
    }) {
        Ok(PrepareOutcome::Prepared(prepared)) => prepared,
        Ok(PrepareOutcome::Handled) => return OpenRunOutcome::Handled,
        Err(_) => return OpenRunOutcome::Fallback,
    };

    let native_result = native
        .prepare_show(prepared.window_id, prepared.height, prepared.scale)
        .map(|()| {
            if let Some(position) = native.cursor_window_position(prepared.window_id) {
                let _ = palette.update_in(cx, |palette, _, _| {
                    palette.record_pointer_position(position);
                });
            }
        })
        .and_then(|()| native.reveal(prepared.window_id))
        .and_then(|()| native.focus(prepared.window_id));
    if let Err(error) = native_result {
        native.rollback(prepared.window_id, prepared.previous);
        let _ = palette.update_in(cx, |palette, window, cx| {
            palette.rollback_open(prepared.token, window, cx);
        });
        eprintln!("Could not show palette: {error:#}");
        return OpenRunOutcome::Completed;
    }

    match palette.update_in(cx, |palette, window, cx| {
        palette.finish_open(prepared.token, window, cx)
    }) {
        Ok(true) => OpenRunOutcome::Completed,
        Ok(false) | Err(_) => {
            native.rollback(prepared.window_id, prepared.previous);
            OpenRunOutcome::Completed
        }
    }
}

struct HotkeyInner {
    thread: ThreadId,
    cx: AsyncWindowContext,
    palette: WeakEntity<Palette>,
    native: Arc<dyn NativeOpen>,
}

// The hotkey bridge is only ever touched from the main thread after checking
// `thread`; the lock keeps concurrent/re-entrant callers on the fallback path.
struct MainThread<T>(T);

unsafe impl<T> Send for MainThread<T> {}

pub(crate) struct HotkeyBridge {
    inner: Mutex<Option<MainThread<HotkeyInner>>>,
}

impl HotkeyBridge {
    pub(crate) fn new(
        cx: AsyncWindowContext,
        palette: WeakEntity<Palette>,
        native: Arc<dyn NativeOpen>,
    ) -> Self {
        Self {
            inner: Mutex::new(Some(MainThread(HotkeyInner {
                thread: thread::current().id(),
                cx,
                palette,
                native,
            }))),
        }
    }

    pub(crate) fn try_route(&self, route: OpenRoute) -> bool {
        let Ok(mut guard) = self.inner.try_lock() else {
            return false;
        };
        let Some(MainThread(inner)) = guard.as_mut() else {
            return false;
        };
        if thread::current().id() != inner.thread {
            return false;
        }
        let HotkeyInner {
            cx,
            palette,
            native,
            ..
        } = inner;
        matches!(
            run_open_action(cx, palette, native, route),
            OpenRunOutcome::Completed | OpenRunOutcome::Handled
        )
    }
}
