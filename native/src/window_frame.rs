//! Win32 window-frame fixes for GPUI popup windows.

use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        GWL_STYLE, GetWindowLongW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, SetWindowLongW, SetWindowPos, WS_CAPTION, WS_MAXIMIZEBOX, WS_MINIMIZEBOX,
        WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
    },
};

/// Frame bits that Windows applies to a top-level window created without
/// `WS_POPUP`. `WS_CAPTION` already includes `WS_BORDER | WS_DLGFRAME`.
const FRAME_BITS: u32 =
    WS_CAPTION.0 | WS_THICKFRAME.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0 | WS_SYSMENU.0;

/// Turn a GPUI PopUp window into a true borderless popup whose client area
/// matches its window rect. GPUI creates PopUp windows with style 0, so Windows
/// adds the overlapped caption/frame and leaves non-client borders on the left,
/// right and bottom; that clips the palette and scales the frozen frame of the
/// screenshot overlay.
///
/// Idempotent: preserves `WS_VISIBLE` and every unrelated style bit.
pub fn use_borderless_popup(hwnd: isize) -> anyhow::Result<()> {
    let window = HWND(hwnd as *mut _);
    unsafe {
        let style = GetWindowLongW(window, GWL_STYLE) as u32;
        let desired = (style & !FRAME_BITS) | WS_POPUP.0;
        if style != desired {
            SetWindowLongW(window, GWL_STYLE, desired as i32);
        }
        SetWindowPos(
            window,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::{
        Win32::{
            Foundation::RECT,
            UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, GetClientRect, GetWindowRect, WINDOW_EX_STYLE,
                WINDOW_STYLE, WS_CLIPCHILDREN,
            },
        },
        core::w,
    };

    struct OwnedWindow(HWND);

    impl Drop for OwnedWindow {
        fn drop(&mut self) {
            unsafe {
                let _ = DestroyWindow(self.0);
            }
        }
    }

    #[test]
    fn borderless_popup_makes_client_equal_window_and_is_idempotent() {
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!(""),
                WINDOW_STYLE(0),
                0,
                0,
                320,
                240,
                None,
                None,
                None,
                None,
            )
        }
        .expect("create hidden Win32 test window");
        let _window = OwnedWindow(hwnd);
        let id = hwnd.0 as isize;

        unsafe {
            // Preserve an unrelated style bit across the conversion.
            let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            SetWindowLongW(hwnd, GWL_STYLE, (style | WS_CLIPCHILDREN.0) as i32);
            use_borderless_popup(id).unwrap();

            let mut window_rect = RECT::default();
            let mut client_rect = RECT::default();
            GetWindowRect(hwnd, &mut window_rect).unwrap();
            GetClientRect(hwnd, &mut client_rect).unwrap();
            assert_eq!(
                window_rect.right - window_rect.left,
                client_rect.right - client_rect.left
            );
            assert_eq!(
                window_rect.bottom - window_rect.top,
                client_rect.bottom - client_rect.top
            );

            let first_style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            assert_ne!(first_style & WS_POPUP.0, 0);
            assert_eq!(first_style & WS_CAPTION.0, 0);
            assert_ne!(first_style & WS_CLIPCHILDREN.0, 0);

            use_borderless_popup(id).unwrap();
            let second_style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            assert_eq!(first_style, second_style);
        }
    }
}
