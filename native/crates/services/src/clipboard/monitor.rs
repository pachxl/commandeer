//! Windows clipboard-change monitor.
//!
//! Uses the same message-only window + `AddClipboardFormatListener` path as the
//! reference, with its 500 ms poll fallback if listener setup fails. The thread
//! and stop flag make shutdown deterministic.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::db::ClipboardDb;

fn record_current(clipboard: &mut arboard::Clipboard, last_text: &mut String, db: &ClipboardDb) {
    let text = match clipboard.get_text() {
        Ok(text) => text,
        Err(_) => return,
    };
    record_if_changed(&text, last_text, db);
}

pub(super) fn record_if_changed(text: &str, last_text: &mut String, db: &ClipboardDb) {
    if text.is_empty() || last_text == text {
        return;
    }
    *last_text = text.to_string();
    let _ = db.record(text);
}

pub struct ClipboardMonitor {
    thread_id: Option<u32>,
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl ClipboardMonitor {
    pub fn start(db: ClipboardDb) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<Option<u32>, String>>();
        let join = std::thread::Builder::new()
            .name("clipboard-monitor".to_string())
            .spawn(move || monitor_thread(db, stop_thread, ready_tx))
            .map_err(|error| format!("failed to start clipboard monitor thread: {error}"))?;

        match ready_rx.recv() {
            Ok(Ok(thread_id)) => Ok(Self {
                thread_id,
                stop,
                join: Some(join),
            }),
            Ok(Err(error)) => {
                let _ = join.join();
                Err(error)
            }
            Err(_) => {
                let _ = join.join();
                Err("clipboard monitor thread exited before it was ready".to_string())
            }
        }
    }

    fn stop_inner(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread_id) = self.thread_id.take() {
            #[cfg(target_os = "windows")]
            unsafe {
                use windows::Win32::Foundation::{LPARAM, WPARAM};
                use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
                let _ = PostThreadMessageW(thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }

    pub fn stop(mut self) {
        self.stop_inner();
    }
}

impl Drop for ClipboardMonitor {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

fn run_poll_loop(
    mut clipboard: arboard::Clipboard,
    mut last_text: String,
    db: ClipboardDb,
    stop: Arc<AtomicBool>,
) {
    loop {
        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if stop.load(Ordering::Relaxed) {
            return;
        }
        record_current(&mut clipboard, &mut last_text, &db);
    }
}

#[cfg(target_os = "windows")]
fn monitor_thread(
    db: ClipboardDb,
    stop: Arc<AtomicBool>,
    ready_tx: std::sync::mpsc::Sender<Result<Option<u32>, String>>,
) {
    use std::cell::RefCell;

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::DataExchange::{
        AddClipboardFormatListener, RemoveClipboardFormatListener,
    };
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        HWND_MESSAGE, MSG, RegisterClassW, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE,
        WM_CLIPBOARDUPDATE, WNDCLASSW,
    };
    use windows::core::{PCWSTR, w};

    struct MonitorState {
        clipboard: arboard::Clipboard,
        last_text: String,
        db: ClipboardDb,
    }

    // The wndproc runs on the thread that owns the window, which is the same
    // thread that pumps the message loop below — a thread-local is enough.
    thread_local! {
        static STATE: RefCell<Option<MonitorState>> = const { RefCell::new(None) };
    }

    unsafe extern "system" fn wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_CLIPBOARDUPDATE {
            STATE.with(|state| {
                if let Some(state) = state.borrow_mut().as_mut() {
                    record_current(&mut state.clipboard, &mut state.last_text, &state.db);
                }
            });
            return LRESULT(0);
        }
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    unsafe {
        let mut clipboard = match arboard::Clipboard::new() {
            Ok(clipboard) => clipboard,
            Err(error) => {
                let _ = ready_tx.send(Err(error.to_string()));
                return;
            }
        };
        let mut last_text = String::new();
        // Seed history with whatever is on the clipboard at startup.
        record_current(&mut clipboard, &mut last_text, &db);

        let class = w!("commandeer_clipboard_monitor");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            PCWSTR::null(),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        ) {
            Ok(hwnd) => hwnd,
            Err(_) => {
                let _ = ready_tx.send(Ok(None));
                run_poll_loop(clipboard, last_text, db, stop);
                return;
            }
        };
        if AddClipboardFormatListener(hwnd).is_err() {
            let _ = DestroyWindow(hwnd);
            let _ = ready_tx.send(Ok(None));
            run_poll_loop(clipboard, last_text, db, stop);
            return;
        }

        STATE.with(|state| {
            *state.borrow_mut() = Some(MonitorState {
                clipboard,
                last_text,
                db,
            });
        });
        let _ = ready_tx.send(Ok(Some(GetCurrentThreadId())));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        STATE.with(|state| {
            *state.borrow_mut() = None;
        });
        let _ = RemoveClipboardFormatListener(hwnd);
        let _ = DestroyWindow(hwnd);
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn monitor_thread(
    _db: ClipboardDb,
    _stop: Arc<AtomicBool>,
    ready_tx: std::sync::mpsc::Sender<Result<Option<u32>, String>>,
) {
    let _ = ready_tx.send(Err(
        "clipboard monitoring is only implemented for Windows in the native services crate"
            .to_string(),
    ));
}
