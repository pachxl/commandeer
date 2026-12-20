//! Native palette visibility and positioning. This adapter owns the HWND operations.

use crate::palette::{
    open::NativeOpen,
    resize::{NativeResize, PhysicalBounds, PhysicalSize, ResizeOutcome, logical_to_physical},
};
use gpui::{Pixels, Point, Window, point, px};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::Mutex;
use windows::Win32::{
    Foundation::{COLORREF, HWND, POINT, RECT},
    Graphics::{
        Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute},
        Gdi::{
            GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO,
            MonitorFromPoint, MonitorFromWindow, ScreenToClient,
        },
    },
    System::Threading::{AttachThreadInput, GetCurrentThreadId},
    UI::{
        HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI},
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
            KEYEVENTF_KEYUP, SendInput, SetFocus, VIRTUAL_KEY, VK_CONTROL, VK_MENU, VK_SHIFT, VK_V,
        },
        WindowsAndMessaging::{
            GWL_EXSTYLE, GetClassNameW, GetCursorPos, GetDesktopWindow, GetForegroundWindow,
            GetShellWindow, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId, HWND_TOPMOST,
            IsWindow, IsWindowVisible, LWA_ALPHA, SW_HIDE, SWP_NOACTIVATE, SWP_NOZORDER,
            SWP_SHOWWINDOW, SetForegroundWindow, SetLayeredWindowAttributes, SetWindowLongW,
            SetWindowPos, ShowWindow, WS_EX_LAYERED,
        },
    },
};

pub const WIDTH: i32 = 669;

/// Smallest supported palette scale multiplier.
pub const MIN_PALETTE_SCALE: f64 = 0.5;
/// Largest supported palette scale multiplier.
pub const MAX_PALETTE_SCALE: f64 = 1.5;

/// Clamp a palette scale multiplier to 0.5x–1.5x. Non-finite values fall back
/// to the default 1.0x.
pub fn clamp_palette_scale(scale: f64) -> f64 {
    if scale.is_finite() {
        scale.clamp(MIN_PALETTE_SCALE, MAX_PALETTE_SCALE)
    } else {
        1.0
    }
}

/// Logical palette width at `scale`: `WIDTH * scale`, rounded to the nearest
/// logical pixel and clamped to 0.5x–1.5x.
pub fn width_for_scale(scale: f64) -> i32 {
    ((WIDTH as f64) * clamp_palette_scale(scale))
        .round()
        .max(1.0) as i32
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Foreground {
    window: isize,
    process_id: u32,
}

impl Foreground {
    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self {
            window: 0,
            process_id: 0,
        }
    }

    pub(crate) fn capture() -> Option<Self> {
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

/// Position and size the hidden palette using a palette-scale-aware width.
pub fn prepare_scaled(window: isize, height: i32, scale: f64) -> anyhow::Result<ResizeOutcome> {
    place_hidden(window, width_for_scale(scale), height)
}

fn rect_bounds(rect: RECT, monitor: isize) -> PhysicalBounds {
    PhysicalBounds {
        x: rect.left,
        y: rect.top,
        width: rect.right - rect.left,
        height: rect.bottom - rect.top,
        monitor,
    }
}

fn monitor_for_window(handle: HWND) -> isize {
    unsafe { MonitorFromWindow(handle, MONITOR_DEFAULTTONEAREST).0 as isize }
}

/// Position and size the hidden window on the cursor's monitor. Never shows it.
fn place_hidden(window: isize, logical_width: i32, height: i32) -> anyhow::Result<ResizeOutcome> {
    let handle = HWND(window as *mut _);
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
        let width = logical_to_physical(logical_width, dpi_x);
        let height = logical_to_physical(height, dpi_y);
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
        GetWindowRect(handle, &mut current)?;
        if current != target {
            SetWindowPos(
                handle,
                Some(HWND_TOPMOST),
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE,
            )?;
            // A monitor change can replace the bounds during WM_DPICHANGED.
            GetWindowRect(handle, &mut current)?;
            if current != target {
                SetWindowPos(
                    handle,
                    Some(HWND_TOPMOST),
                    x,
                    y,
                    width,
                    height,
                    SWP_NOACTIVATE,
                )?;
                GetWindowRect(handle, &mut current)?;
            }
            Ok(ResizeOutcome::Applied(rect_bounds(
                current,
                monitor_for_window(handle),
            )))
        } else {
            Ok(ResizeOutcome::Unchanged)
        }
    }
}

/// Reveal the already positioned hidden window in one visibility-only call so
/// WM_SHOWWINDOW paints the prepared frame synchronously.
fn reveal_hidden(window_id: isize) -> anyhow::Result<()> {
    let handle = HWND(window_id as *mut _);
    unsafe {
        if IsWindowVisible(handle).as_bool() {
            return Ok(());
        }
        let mut rect = RECT::default();
        GetWindowRect(handle, &mut rect)?;
        SetWindowPos(
            handle,
            Some(HWND_TOPMOST),
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        )?;
    }
    Ok(())
}

fn focus_window(window_id: isize) -> anyhow::Result<()> {
    let handle = HWND(window_id as *mut _);
    unsafe {
        if GetForegroundWindow() != handle {
            set_foreground(handle);
        }
        if GetForegroundWindow() == handle {
            let _ = SetFocus(Some(handle));
            Ok(())
        } else {
            anyhow::bail!("Windows did not give Commandeer foreground focus")
        }
    }
}

fn hide_window(window_id: isize) {
    if window_id == 0 {
        return;
    }
    unsafe {
        let _ = ShowWindow(HWND(window_id as *mut _), SW_HIDE);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ForegroundLocation {
    None,
    Desktop,
    Window { window: isize, process_id: u32 },
}

/// Rollback restores the captured previous window only while the user has not
/// moved focus to another application. The palette owning the foreground, the
/// previous window still owning it, and the desktop/no foreground all qualify.
fn rollback_should_restore(
    palette_window: isize,
    previous: Option<Foreground>,
    current: ForegroundLocation,
) -> bool {
    let Some(previous) = previous else {
        return false;
    };
    match current {
        ForegroundLocation::None | ForegroundLocation::Desktop => true,
        ForegroundLocation::Window { window, process_id } => {
            window == palette_window
                || (window == previous.window && process_id == previous.process_id)
        }
    }
}

/// Hide the palette first, then read the actual foreground before deciding
/// whether to restore the captured previous window. Reading before hiding let
/// a user app switch between the read and the restore be overwritten; after
/// the hide, Windows has already activated the next window (or the desktop).
/// A sub-millisecond race between this read and `SetForegroundWindow` is
/// inherent to Win32: there is no atomic "restore only if still foreground"
/// API.
fn rollback_focus<H, F, R>(
    palette_window: isize,
    previous: Option<Foreground>,
    hide: H,
    read_foreground: F,
    restore: R,
) where
    H: FnOnce(),
    F: FnOnce() -> ForegroundLocation,
    R: FnOnce(Foreground),
{
    hide();
    let current = read_foreground();
    if rollback_should_restore(palette_window, previous, current)
        && let Some(previous) = previous
    {
        restore(previous);
    }
}

fn is_desktop_window(window: HWND) -> bool {
    unsafe {
        if window.0.is_null() || window == GetDesktopWindow() || window == GetShellWindow() {
            return true;
        }
        let mut class_name = [0u16; 32];
        let len = GetClassNameW(window, &mut class_name).max(0) as usize;
        if len == 0 {
            return false;
        }
        let name = String::from_utf16_lossy(&class_name[..len.min(class_name.len())]);
        name.eq_ignore_ascii_case("Progman") || name.eq_ignore_ascii_case("WorkerW")
    }
}

fn current_foreground_location() -> ForegroundLocation {
    unsafe {
        let window = GetForegroundWindow();
        if window.0.is_null() {
            return ForegroundLocation::None;
        }
        if is_desktop_window(window) {
            return ForegroundLocation::Desktop;
        }
        let mut process_id = 0;
        GetWindowThreadProcessId(window, Some(&mut process_id));
        if process_id == 0 {
            return ForegroundLocation::None;
        }
        ForegroundLocation::Window {
            window: window.0 as isize,
            process_id,
        }
    }
}

pub(crate) struct ShellOpen;

impl NativeOpen for ShellOpen {
    fn capture_foreground(&self) -> Option<Foreground> {
        Foreground::capture()
    }

    fn prepare_show(&self, window_id: isize, height: i32, scale: f64) -> anyhow::Result<()> {
        place_hidden(window_id, width_for_scale(scale), height)?;
        Ok(())
    }

    fn cursor_window_position(&self, window_id: isize) -> Option<Point<Pixels>> {
        cursor_window_position(window_id)
    }

    fn reveal(&self, window_id: isize) -> anyhow::Result<()> {
        reveal_hidden(window_id)
    }

    fn focus(&self, window_id: isize) -> anyhow::Result<()> {
        focus_window(window_id)
    }

    fn rollback(&self, window_id: isize, previous: Option<Foreground>) {
        rollback_focus(
            window_id,
            previous,
            || hide_window(window_id),
            current_foreground_location,
            Foreground::restore,
        );
    }

    fn hide(&self, window_id: isize, restore_previous: Option<Foreground>) {
        hide_window(window_id);
        if let Some(previous) = restore_previous {
            previous.restore();
        }
    }

    fn is_visible(&self, window_id: isize) -> bool {
        window_id != 0 && is_visible(window_id)
    }

    fn is_foreground(&self, window_id: isize) -> bool {
        window_id != 0 && is_foreground(window_id)
    }
}

pub(crate) fn dpi_for_window(window: isize) -> u32 {
    let handle = HWND(window as *mut _);
    let dpi = unsafe { GetDpiForWindow(handle) };
    dpi.max(96) as u32
}

pub(crate) fn physical_bounds(window: &Window) -> Option<PhysicalBounds> {
    let handle = hwnd(window).ok()?;
    let mut rect = RECT::default();
    unsafe { GetWindowRect(handle, &mut rect).ok()? };
    Some(rect_bounds(rect, monitor_for_window(handle)))
}

/// GPUI's Windows mouse conversion: client pixels divided by the window's
/// DPI scale factor.
pub(crate) fn logical_window_point(x: f32, y: f32, dpi: u32) -> Point<Pixels> {
    let dpi = if dpi == 0 { 96 } else { dpi } as f32;
    let scale_factor = dpi / 96.0;
    point(px(x / scale_factor), px(y / scale_factor))
}

pub(crate) fn cursor_window_position(window_id: isize) -> Option<Point<Pixels>> {
    if window_id == 0 {
        return None;
    }
    let handle = HWND(window_id as *mut _);
    unsafe {
        let mut point = POINT::default();
        GetCursorPos(&mut point).ok()?;
        if !ScreenToClient(handle, &mut point).as_bool() {
            return None;
        }
        let dpi = GetDpiForWindow(handle);
        Some(logical_window_point(point.x as f32, point.y as f32, dpi))
    }
}

pub fn request_paint(window_id: isize) {
    if window_id == 0 {
        return;
    }
    let handle = HWND(window_id as *mut _);
    unsafe {
        let _ = InvalidateRect(Some(handle), None, false);
    }
}

pub(crate) struct ShellResizer {
    window: isize,
}

impl ShellResizer {
    pub(crate) fn new(window: isize) -> Self {
        Self { window }
    }
}

impl NativeResize for ShellResizer {
    fn resize(&mut self, target: PhysicalSize) -> ResizeOutcome {
        resize_window_physical(self.window, target)
    }
}

/// Resize the palette to a physical size while preserving the fixed top edge.
/// A width change recenters horizontally on the palette's monitor; a
/// height-only change keeps the origin. Sub-two-pixel height changes are
/// ignored so DPI rounding never writes.
fn resize_window_physical(window: isize, target: PhysicalSize) -> ResizeOutcome {
    let handle = HWND(window as *mut _);
    unsafe {
        let mut rect = RECT::default();
        if let Err(error) = GetWindowRect(handle, &mut rect) {
            eprintln!("Palette resize: {error:#}");
            return ResizeOutcome::Failed;
        }
        let monitor = monitor_for_window(handle);
        let current = rect_bounds(rect, monitor);
        let width_changed = current.width != target.width;
        let height_changed = (current.height - target.height).abs() >= 2;
        if !width_changed && !height_changed {
            return ResizeOutcome::Unchanged;
        }
        let mut left = current.x;
        if width_changed {
            let monitor = MonitorFromWindow(handle, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                let area = info.rcWork;
                left = area.left + (area.right - area.left - target.width) / 2;
            }
        }
        if let Err(error) = SetWindowPos(
            handle,
            None,
            left,
            current.y,
            target.width,
            target.height,
            SWP_NOACTIVATE | SWP_NOZORDER,
        ) {
            eprintln!("Palette resize: {error:#}");
            return ResizeOutcome::Failed;
        }
        let mut actual = rect;
        if GetWindowRect(handle, &mut actual).is_err() {
            return ResizeOutcome::Applied(PhysicalBounds {
                x: left,
                y: current.y,
                width: target.width,
                height: target.height,
                monitor: monitor_for_window(handle),
            });
        }
        ResizeOutcome::Applied(rect_bounds(actual, monitor_for_window(handle)))
    }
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

/// Set whole-window opacity (0.0 = fully opaque, 1.0 = fully transparent).
///
/// Matches `commands/window.rs` from the Tauri reference: ensure
/// `WS_EX_LAYERED` and apply the clamped constant alpha with
/// `SetLayeredWindowAttributes(LWA_ALPHA)`.
///
/// Verified against the pinned GPUI Windows backend (rev `531fd5df`): its
/// D3D11 renderer presents a premultiplied composition swap chain through a
/// DirectComposition visual on a `WS_EX_NOREDIRECTIONBITMAP` popup. Windows
/// still applies the layered window's constant alpha to that final composed
/// window (a D3D11 composition-swapchain probe measured exact alpha blending),
/// so the reference mechanism is visually equivalent and no fallback is
/// needed.
static TRANSPARENCY_CACHE: Mutex<Vec<(isize, u8)>> = Mutex::new(Vec::new());

fn transparency_needs_apply(layered: bool, cached: Option<u8>, alpha: u8) -> bool {
    !layered || cached != Some(alpha)
}

pub fn set_transparency(window: isize, transparency: f64) -> anyhow::Result<()> {
    let handle = HWND(window as *mut _);
    anyhow::ensure!(
        unsafe { IsWindow(Some(handle)).as_bool() },
        "Palette window is unavailable"
    );
    let transparency = if transparency.is_finite() {
        transparency.clamp(0.0, 1.0)
    } else {
        0.0
    };
    // Alpha 0-255, where 0 is transparent and 255 is opaque.
    let alpha = ((1.0 - transparency) * 255.0) as u8;
    unsafe {
        let style = GetWindowLongW(handle, GWL_EXSTYLE);
        let layered_bit = WS_EX_LAYERED.0 as i32;
        let layered = style & layered_bit != 0;
        let cached = {
            let cache = TRANSPARENCY_CACHE
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            cache
                .iter()
                .find_map(|&(id, alpha)| (id == window).then_some(alpha))
        };
        if !transparency_needs_apply(layered, cached, alpha) {
            return Ok(());
        }
        if !layered {
            let _ = SetWindowLongW(handle, GWL_EXSTYLE, style | layered_bit);
        }
        {
            let mut cache = TRANSPARENCY_CACHE
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            cache.retain(|&(id, _)| id != window);
        }
        SetLayeredWindowAttributes(handle, COLORREF(0), alpha, LWA_ALPHA)
            .map_err(|error| anyhow::anyhow!("Failed to set window transparency: {error}"))?;
        {
            let mut cache = TRANSPARENCY_CACHE
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            cache.push((window, alpha));
        }
    }
    Ok(())
}

/// Round the OS window corners like the reference Windows surface
/// (`DWMWA_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND`).
pub fn set_rounded_corners(window: isize) -> anyhow::Result<()> {
    let handle = HWND(window as *mut _);
    anyhow::ensure!(
        unsafe { IsWindow(Some(handle)).as_bool() },
        "Palette window is unavailable"
    );
    let corner = DWMWCP_ROUND;
    unsafe {
        DwmSetWindowAttribute(
            handle,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const _,
            std::mem::size_of_val(&corner) as u32,
        )?;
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

pub(crate) fn set_foreground(window: HWND) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_window_point_matches_gpui_dpi_conversion() {
        let p = logical_window_point(120.0, 60.0, 96);
        assert_eq!(p, point(px(120.0), px(60.0)));
        let p = logical_window_point(150.0, 75.0, 120);
        assert_eq!(p, point(px(120.0), px(60.0)));
        let p = logical_window_point(300.0, 150.0, 192);
        assert_eq!(p, point(px(150.0), px(75.0)));
        let p = logical_window_point(10.0, 20.0, 0);
        assert_eq!(p, point(px(10.0), px(20.0)));
    }

    #[test]
    fn transparency_cache_reapplies_on_style_or_value_change() {
        assert!(transparency_needs_apply(false, Some(12), 12));
        assert!(transparency_needs_apply(true, None, 12));
        assert!(transparency_needs_apply(true, Some(13), 12));
        assert!(!transparency_needs_apply(true, Some(12), 12));
    }

    #[test]
    fn rollback_restores_only_palette_previous_or_desktop() {
        let previous = Some(Foreground {
            window: 42,
            process_id: 7,
        });
        let palette = 99;
        let other = ForegroundLocation::Window {
            window: 77,
            process_id: 8,
        };

        assert!(rollback_should_restore(
            palette,
            previous,
            ForegroundLocation::Window {
                window: palette,
                process_id: 9,
            }
        ));
        assert!(rollback_should_restore(
            palette,
            previous,
            ForegroundLocation::Window {
                window: 42,
                process_id: 7,
            }
        ));
        // The previous HWND was recycled by another process.
        assert!(!rollback_should_restore(
            palette,
            previous,
            ForegroundLocation::Window {
                window: 42,
                process_id: 8,
            }
        ));
        assert!(rollback_should_restore(
            palette,
            previous,
            ForegroundLocation::None
        ));
        assert!(rollback_should_restore(
            palette,
            previous,
            ForegroundLocation::Desktop
        ));
        assert!(!rollback_should_restore(palette, previous, other));
        assert!(!rollback_should_restore(palette, None, other));
    }

    #[test]
    fn rollback_hides_before_reading_and_restores_previous() {
        let previous_window = Foreground {
            window: 42,
            process_id: 7,
        };
        let previous = Some(previous_window);
        let events = std::cell::RefCell::new(Vec::new());
        rollback_focus(
            99,
            previous,
            || events.borrow_mut().push("hide"),
            || {
                events.borrow_mut().push("read");
                ForegroundLocation::Desktop
            },
            |restored| {
                events.borrow_mut().push("restore");
                assert_eq!(restored, previous_window);
            },
        );
        assert_eq!(
            events.borrow().as_slice(),
            &["hide", "read", "restore"],
            "hide must precede the foreground read and restore"
        );
    }

    #[test]
    fn rollback_skips_restore_when_foreground_changes_after_hide() {
        let previous = Some(Foreground {
            window: 42,
            process_id: 7,
        });
        let events = std::cell::RefCell::new(Vec::new());
        rollback_focus(
            99,
            previous,
            || events.borrow_mut().push("hide"),
            || {
                events.borrow_mut().push("read");
                ForegroundLocation::Window {
                    window: 77,
                    process_id: 8,
                }
            },
            |_| events.borrow_mut().push("restore"),
        );
        assert_eq!(
            events.borrow().as_slice(),
            &["hide", "read"],
            "a foreground change after hiding must prevent the restore"
        );
    }

    #[test]
    fn palette_width_tracks_scale_and_clamps_to_reference_bounds() {
        assert_eq!(width_for_scale(1.0), WIDTH);
        assert_eq!(width_for_scale(0.5), 335);
        assert_eq!(width_for_scale(1.5), 1004);
        assert_eq!(width_for_scale(0.1), 335);
        assert_eq!(width_for_scale(99.0), 1004);
        assert_eq!(width_for_scale(f64::NAN), WIDTH);
        assert_eq!(width_for_scale(f64::INFINITY), WIDTH);
        assert_eq!(clamp_palette_scale(0.5), 0.5);
        assert_eq!(clamp_palette_scale(1.5), 1.5);
        assert_eq!(clamp_palette_scale(-3.0), 0.5);
        assert_eq!(clamp_palette_scale(f64::NEG_INFINITY), 1.0);
    }
}
