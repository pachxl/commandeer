//! Native palette visibility and positioning. This adapter owns the HWND operations.

use gpui::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint},
    System::Threading::{AttachThreadInput, GetCurrentThreadId},
    UI::{
        HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI},
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
            KEYEVENTF_KEYUP, SendInput, SetFocus, VIRTUAL_KEY, VK_CONTROL, VK_MENU, VK_SHIFT, VK_V,
        },
        WindowsAndMessaging::{
            GetCursorPos, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId,
            HWND_TOPMOST, IsWindow, IsWindowVisible, SW_HIDE, SWP_NOACTIVATE, SWP_NOMOVE,
            SWP_NOZORDER, SWP_SHOWWINDOW, SetForegroundWindow, SetWindowPos, ShowWindow,
        },
    },
};

pub const WIDTH: i32 = 669;

#[derive(Clone, Copy)]
pub struct Foreground {
    window: isize,
    process_id: u32,
}

impl Foreground {
    fn capture() -> Option<Self> {
        let window = unsafe { GetForegroundWindow() };
        let mut process_id = 0;
        unsafe { GetWindowThreadProcessId(window, Some(&mut process_id)) };
        (process_id != 0).then_some(Self {
            window: window.0 as isize,
            process_id,
        })
    }

    pub fn restore(self) {
        if let Some(window) = self.validated_window() {
            set_foreground(window);
        }
    }

    fn validated_window(self) -> Option<HWND> {
        // HWNDs can be recycled while the palette is open.
        let window = HWND(self.window as *mut _);
        let mut process_id = 0;
        unsafe { GetWindowThreadProcessId(window, Some(&mut process_id)) };
        (process_id == self.process_id && unsafe { IsWindow(Some(window)).as_bool() })
            .then_some(window)
    }

    pub fn id(self) -> Option<isize> {
        self.validated_window().map(|window| window.0 as isize)
    }

    pub fn paste(self, text: String) -> anyhow::Result<()> {
        let window = self
            .validated_window()
            .ok_or_else(|| anyhow::anyhow!("The previous window closed"))?;
        let key_held = || {
            [VK_CONTROL, VK_SHIFT, VK_MENU]
                .into_iter()
                .any(|key| (unsafe { GetAsyncKeyState(i32::from(key.0)) }) < 0)
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(450);
        while key_held() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(8));
        }
        anyhow::ensure!(!key_held(), "Release the shortcut modifiers before pasting");
        anyhow::ensure!(
            unsafe { GetForegroundWindow() == window },
            "The previous window lost focus"
        );
        let mut clipboard = arboard::Clipboard::new()?;
        clipboard.set_text(text)?;
        anyhow::ensure!(
            unsafe { GetForegroundWindow() == window },
            "The previous window lost focus"
        );
        let inputs = [
            key(VK_CONTROL, false),
            key(VK_V, false),
            key(VK_V, true),
            key(VK_CONTROL, true),
        ];
        let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        anyhow::ensure!(
            sent == inputs.len() as u32,
            "Windows did not deliver the paste input"
        );
        Ok(())
    }
}

fn key(key: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                ..Default::default()
            },
        },
    }
}

pub fn show(window: isize, height: i32) -> anyhow::Result<Option<Foreground>> {
    let previous = Foreground::capture();
    place(window, height, true)?;
    let window = HWND(window as *mut _);
    unsafe {
        if GetForegroundWindow() != window {
            set_foreground(window);
        }
        if GetForegroundWindow() == window {
            let _ = SetFocus(Some(window));
        } else {
            let _ = ShowWindow(window, SW_HIDE);
            anyhow::bail!("Windows did not give Commandeer foreground focus");
        }
    }
    Ok(previous)
}

pub fn prepare(window: isize, height: i32) -> anyhow::Result<()> {
    place(window, height, false)
}

fn place(window: isize, height: i32, reveal: bool) -> anyhow::Result<()> {
    let window = HWND(window as *mut _);
    unsafe {
        let mut pointer = POINT::default();
        GetCursorPos(&mut pointer)?;
        let monitor = MonitorFromPoint(pointer, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        anyhow::ensure!(
            GetMonitorInfoW(monitor, &mut info).as_bool(),
            "Monitor is unavailable"
        );
        let (mut dpi_x, mut dpi_y) = (96, 96);
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y)?;
        let width = (WIDTH * dpi_x as i32 + 48) / 96;
        let height = (height * dpi_y as i32 + 48) / 96;
        let area = info.rcWork;
        let x = area.left + (area.right - area.left - width) / 2;
        let y = area.top + (area.bottom - area.top) / 5;
        let target = RECT {
            left: x,
            top: y,
            right: x + width,
            bottom: y + height,
        };
        let mut current = RECT::default();
        GetWindowRect(window, &mut current)?;
        if current != target {
            SetWindowPos(
                window,
                Some(HWND_TOPMOST),
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE,
            )?;
            // A monitor change can replace the bounds during WM_DPICHANGED.
            GetWindowRect(window, &mut current)?;
            if current != target {
                SetWindowPos(
                    window,
                    Some(HWND_TOPMOST),
                    x,
                    y,
                    width,
                    height,
                    SWP_NOACTIVATE,
                )?;
            }
        }
        if reveal {
            SetWindowPos(
                window,
                Some(HWND_TOPMOST),
                x,
                y,
                width,
                height,
                SWP_SHOWWINDOW,
            )?;
        }
    }
    Ok(())
}

pub fn hide(window: &Window) {
    if let Ok(handle) = hwnd(window) {
        let _ = unsafe { ShowWindow(handle, SW_HIDE) };
    }
}

pub fn is_visible(window: isize) -> bool {
    unsafe { IsWindowVisible(HWND(window as *mut _)).as_bool() }
}

pub fn is_foreground(window: isize) -> bool {
    unsafe { GetForegroundWindow() == HWND(window as *mut _) }
}

pub fn resize_height(window: &Window, logical_height: i32) -> anyhow::Result<()> {
    let handle = hwnd(window)?;
    unsafe {
        let mut rect = RECT::default();
        GetWindowRect(handle, &mut rect)?;
        let dpi = GetDpiForWindow(handle).max(96) as i32;
        let height = (logical_height * dpi + 48) / 96;
        if (rect.bottom - rect.top - height).abs() >= 2 {
            SetWindowPos(
                handle,
                None,
                0,
                0,
                rect.right - rect.left,
                height,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOZORDER,
            )?;
        }
    }
    Ok(())
}

pub fn window_id(window: &Window) -> anyhow::Result<isize> {
    Ok(hwnd(window)?.0 as isize)
}

fn hwnd(window: &Window) -> anyhow::Result<HWND> {
    let raw = HasWindowHandle::window_handle(window)
        .map_err(|error| anyhow::anyhow!("GPUI window handle is unavailable: {error}"))?;
    let RawWindowHandle::Win32(raw) = raw.as_raw() else {
        anyhow::bail!("GPUI did not return a Win32 window");
    };
    Ok(HWND(raw.hwnd.get() as *mut _))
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
