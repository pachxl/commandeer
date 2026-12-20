//! Shared open orchestration: prepare GPUI state first, reveal natively
//! outside any app update so WM_SHOWWINDOW paints the prepared frame, then
//! finish or roll back. Used by the hotkey bridge and queued intents.

use std::{
    cell::RefCell,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum OpenRoute {
    Toggle,
    Open,
    NavigateCommand(String),
    CommandHotkey(String),
}

pub(crate) struct PreparedOpen {
    pub(crate) token: u64,
    pub(crate) height: i32,
    pub(crate) scale: f64,
    pub(crate) window_id: isize,
    pub(crate) previous: Option<Foreground>,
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

/// GPUI state stays on the main thread. The callback only ever holds
/// [`HotkeyBridge`], a small `Send + Sync` token that looks up this
/// thread-local context, so dropping or sharing the bridge from a hotkey
/// callback thread never touches the non-atomic `AsyncWindowContext` there.
struct HotkeyContext {
    token: u64,
    cx: AsyncWindowContext,
    palette: WeakEntity<Palette>,
    native: Arc<dyn NativeOpen>,
}

thread_local! {
    static HOTKEY_CONTEXT: RefCell<Option<HotkeyContext>> = const { RefCell::new(None) };
}

static NEXT_HOTKEY_TOKEN: AtomicU64 = AtomicU64::new(1);

pub(crate) struct HotkeyBridge {
    token: u64,
    thread: ThreadId,
}

impl HotkeyBridge {
    /// Install the GPUI context in the current (main) thread's storage and
    /// return the Send token shared with the hotkey callback.
    pub(crate) fn new(
        cx: AsyncWindowContext,
        palette: WeakEntity<Palette>,
        native: Arc<dyn NativeOpen>,
    ) -> Self {
        let token = NEXT_HOTKEY_TOKEN.fetch_add(1, Ordering::Relaxed);
        let thread = thread::current().id();
        HOTKEY_CONTEXT.with(|slot| {
            *slot.borrow_mut() = Some(HotkeyContext {
                token,
                cx,
                palette,
                native,
            });
        });
        Self { token, thread }
    }

    /// Run the open synchronously only when called on the installing main
    /// thread. Other threads return false so the hotkey handler queues an
    /// intent instead. `try_borrow_mut` keeps re-entrant calls on the fallback
    /// path.
    pub(crate) fn try_route(&self, route: OpenRoute) -> bool {
        if thread::current().id() != self.thread {
            return false;
        }
        HOTKEY_CONTEXT.with(|slot| {
            let Ok(mut slot) = slot.try_borrow_mut() else {
                return false;
            };
            let Some(context) = slot.as_mut() else {
                return false;
            };
            if context.token != self.token {
                return false;
            }
            matches!(
                run_open_action(&mut context.cx, &context.palette, &context.native, route),
                OpenRunOutcome::Completed | OpenRunOutcome::Handled
            )
        })
    }

    /// Remove this token's GPUI context during palette shutdown.
    pub(crate) fn shutdown(&self) {
        if thread::current().id() != self.thread {
            return;
        }
        HOTKEY_CONTEXT.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot
                .as_ref()
                .is_some_and(|context| context.token == self.token)
            {
                *slot = None;
            }
        });
    }
}
