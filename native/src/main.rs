#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(not(target_os = "windows"))]
compile_error!("The Commandeer GPUI migration currently targets Windows.");

#[cfg(target_os = "windows")]
mod apps;
#[cfg(target_os = "windows")]
mod capture;
#[cfg(target_os = "windows")]
mod files;
#[cfg(target_os = "windows")]
mod icons;
#[cfg(target_os = "windows")]
mod input;
#[cfg(target_os = "windows")]
mod mixer;
#[cfg(target_os = "windows")]
mod palette;
#[cfg(target_os = "windows")]
mod profile;
#[cfg(target_os = "windows")]
mod shell;
#[cfg(target_os = "windows")]
mod theme;

#[cfg(target_os = "windows")]
fn main() -> anyhow::Result<()> {
    use std::rc::Rc;

    let platform = gpui_platform_windows::WindowsPlatform::new(false)?;
    gpui::Application::with_platform(Rc::new(platform)).run(palette::start);
    Ok(())
}
