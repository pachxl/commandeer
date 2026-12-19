//! Win32 window operations for the capture overlay: DWM cloaking, virtual
//! desktop placement, focus activation, and Alt-key message handling.

use std::sync::{
    Mutex,
    atomic::{AtomicIsize, Ordering},
};

use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute},
    System::Threading::{AttachThreadInput, GetCurrentThreadId},
    UI::{
        Input::KeyboardAndMouse::{SetFocus, VK_LMENU, VK_MENU, VK_RMENU},
        WindowsAndMessaging::{
            CallWindowProcW, DefWindowProcW, GWLP_WNDPROC, GetForegroundWindow, GetWindowRect,
            GetWindowThreadProcessId, HWND_TOPMOST, SC_KEYMENU, SWP_NOACTIVATE, SWP_SHOWWINDOW,
            SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, WM_SYSCHAR, WM_SYSCOMMAND,
            WM_SYSKEYDOWN, WM_SYSKEYUP, WNDPROC,
        },
    },
};

use super::{DesktopFrame, geometry};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AltSignal {
    Down,
    Up,
}

static ALT_SENDER: Mutex<Option<async_channel::Sender<AltSignal>>> = Mutex::new(None);
static ORIGINAL_WNDPROC: AtomicIsize = AtomicIsize::new(0);
static SUBCLASSED_HWND: AtomicIsize = AtomicIsize::new(0);

pub fn set_alt_sender(sender: async_channel::Sender<AltSignal>) {
    if let Ok(mut guard) = ALT_SENDER.lock() {
        *guard = Some(sender);
    }
}

fn signal_alt(signal: AltSignal) {
    if let Ok(guard) = ALT_SENDER.lock()
        && let Some(sender) = guard.as_ref()
    {
        let _ = sender.try_send(signal);
    }
}

fn is_alt_key(wparam: WPARAM) -> bool {
    let vk = (wparam.0 & 0xFFFF) as u16;
    vk == VK_MENU.0 || vk == VK_LMENU.0 || vk == VK_RMENU.0
}

/// Window subclass for the overlay window. Windows delivers Alt as
/// `WM_SYSKEYDOWN`; GPUI ignores that message, and `DefWindowProcW` would try
/// to enter the system menu. Intercept the menu-key messages so holding Alt
/// for the colour picker can never open a system menu, and forward the Alt
/// transitions to the overlay on the UI thread through a channel.
unsafe extern "system" fn overlay_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_SYSKEYDOWN if is_alt_key(wparam) => {
            let repeat = lparam.0 & (1 << 30) != 0;
            if !repeat {
                signal_alt(AltSignal::Down);
            }
            return LRESULT(0);
        }
        WM_SYSKEYUP if is_alt_key(wparam) => {
            signal_alt(AltSignal::Up);
        }
        WM_SYSCOMMAND if (wparam.0 as u32 & 0xFFF0) == SC_KEYMENU => {
            return LRESULT(0);
        }
        WM_SYSCHAR => {
            return LRESULT(0);
        }
        _ => {}
    }

    let previous = ORIGINAL_WNDPROC.load(Ordering::SeqCst);
    if previous == 0 {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let previous: WNDPROC = unsafe { std::mem::transmute::<isize, WNDPROC>(previous) };
    unsafe { CallWindowProcW(previous, hwnd, msg, wparam, lparam) }
}

fn install_subclass(id: isize) {
    if SUBCLASSED_HWND.load(Ordering::SeqCst) == id {
        return;
    }
    let hwnd = HWND(id as *mut _);
    let proc: WNDPROC = Some(overlay_wndproc);
    let raw: isize = unsafe { std::mem::transmute::<WNDPROC, isize>(proc) };
    let previous = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, raw) };
    if previous != 0 {
        ORIGINAL_WNDPROC.store(previous, Ordering::SeqCst);
        SUBCLASSED_HWND.store(id, Ordering::SeqCst);
    }
}

pub fn cloak(id: isize, hidden: bool) -> anyhow::Result<()> {
    let state = u32::from(hidden);
    unsafe {
        DwmSetWindowAttribute(
            HWND(id as *mut _),
            DWMWA_CLOAK,
            (&raw const state).cast(),
            4,
        )?;
    }
    Ok(())
}

/// Position the overlay over the captured virtual-desktop bounds and map it
/// while DWM-cloaked, so the webview/GPUI first paint happens off-screen
/// before the reveal flips the cloak atomically.
pub fn show_cloaked(id: isize, frame: &DesktopFrame) -> anyhow::Result<()> {
    cloak(id, true)?;
    crate::window_frame::use_borderless_popup(id)?;
    install_subclass(id);
    let placement = geometry::placement(frame.origin, frame.width, frame.height);
    let window = HWND(id as *mut _);
    let target = RECT {
        left: placement.x,
        top: placement.y,
        right: placement.x + placement.width,
        bottom: placement.y + placement.height,
    };
    unsafe {
        SetWindowPos(
            window,
            Some(HWND_TOPMOST),
            placement.x,
            placement.y,
            placement.width,
            placement.height,
            SWP_SHOWWINDOW | SWP_NOACTIVATE,
        )?;
        // SetWindowPos can cross monitors, and GPUI's synchronous
        // WM_DPICHANGED handler then applies the system-suggested rect over
        // ours. Re-apply our captured virtual-desktop bounds if that happened.
        let mut current = RECT::default();
        GetWindowRect(window, &mut current)?;
        if current != target {
            SetWindowPos(
                window,
                Some(HWND_TOPMOST),
                placement.x,
                placement.y,
                placement.width,
                placement.height,
                SWP_SHOWWINDOW | SWP_NOACTIVATE,
            )?;
        }
    }
    Ok(())
}

fn set_foreground(window: HWND) {
    unsafe {
        if SetForegroundWindow(window).as_bool() {
            return;
        }
        let current_thread = GetCurrentThreadId();
        let foreground_thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        if foreground_thread != 0
            && foreground_thread != current_thread
            && AttachThreadInput(current_thread, foreground_thread, true).as_bool()
        {
            let _ = SetForegroundWindow(window);
            let _ = AttachThreadInput(current_thread, foreground_thread, false);
        }
    }
}

pub fn reveal(id: isize) {
    if let Err(error) = cloak(id, false) {
        eprintln!("screenshot reveal: {error:#}");
    }
    let window = HWND(id as *mut _);
    set_foreground(window);
    unsafe {
        let _ = SetFocus(Some(window));
    }
}
