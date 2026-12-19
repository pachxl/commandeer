//! Windows dark/light mode toggle.
//!
//! Sets the `AppsUseLightTheme` / `SystemUsesLightTheme` registry values and
//! broadcasts `WM_SETTINGCHANGE` so listening apps refresh. This modifies
//! system settings and runs the `reg` subprocess; it is intentionally not
//! exercised by tests. Call from a worker thread (blocking subprocess call).

/// Switch the Windows app/system theme. `true` selects dark mode.
pub fn set_dark_mode(enabled: bool) -> Result<(), String> {
    windows_set_dark_mode(enabled)
}

fn windows_set_dark_mode(enabled: bool) -> Result<(), String> {
    use windows::core::w;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
    };

    let key = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
    let value = if enabled { "0" } else { "1" };

    for name in ["AppsUseLightTheme", "SystemUsesLightTheme"] {
        let out = std::process::Command::new("reg")
            .args([
                "add",
                &format!("HKCU\\{key}"),
                "/v",
                name,
                "/t",
                "REG_DWORD",
                "/d",
                value,
                "/f",
            ])
            .output()
            .map_err(|e| format!("reg failed to run: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "reg add {name} failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
    }

    // Notify running apps that the immersive color set changed.
    unsafe {
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(w!("ImmersiveColorSet").0 as isize),
            SMTO_ABORTIFHUNG,
            100,
            None,
        );
    }
    Ok(())
}
