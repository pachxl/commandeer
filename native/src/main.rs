#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(not(target_os = "windows"))]
compile_error!("The Commandeer GPUI migration currently targets Windows.");

#[cfg(target_os = "windows")]
mod autostart;
#[cfg(target_os = "windows")]
mod capture;
#[cfg(target_os = "windows")]
mod hotkeys;
#[cfg(target_os = "windows")]
mod input;
#[cfg(target_os = "windows")]
mod mixer;
#[cfg(target_os = "windows")]
mod palette;
#[cfg(target_os = "windows")]
mod profile;
#[cfg(target_os = "windows")]
mod residents;
#[cfg(target_os = "windows")]
mod shell;
#[cfg(target_os = "windows")]
mod theme;
#[cfg(target_os = "windows")]
mod tray;
#[cfg(target_os = "windows")]
mod usage_panels;
#[cfg(target_os = "windows")]
mod views;
#[cfg(target_os = "windows")]
mod window_frame;

#[cfg(target_os = "windows")]
fn main() -> anyhow::Result<()> {
    use std::rc::Rc;

    use commandeer_runtime::single_instance::{LaunchOutcome, acquire_for_launch};

    let paths = profile::paths()?;
    let identity = profile::identity(&paths)?;
    let args = std::env::args_os()
        .skip(1)
        .map(|argument| argument.to_string_lossy().into_owned());
    let LaunchOutcome::Primary {
        instance,
        initial_intent,
    } = acquire_for_launch(&identity, args)?
    else {
        return Ok(());
    };
    let platform = gpui_platform_windows::WindowsPlatform::new(false)?;
    gpui::Application::with_platform(Rc::new(platform))
        .run(move |cx| palette::start(paths, identity, instance, initial_intent, cx));
    Ok(())
}
