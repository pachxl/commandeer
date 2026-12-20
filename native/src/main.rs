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
    log_panics(paths.data_dir.join("crash.log"));
    if let Some(path) = std::env::var_os("COMMANDEER_PERF_TRACE") {
        commandeer_core::perf::enable(std::path::Path::new(&path));
    }
    let platform = gpui_platform_windows::WindowsPlatform::new(false)?;
    gpui::Application::with_platform(Rc::new(platform))
        // A resident app: only the tray or the Quit command ends it.
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| palette::start(paths, identity, instance, initial_intent, cx));
    Ok(())
}

/// Release builds have no console, so keep the last crash in a file.
#[cfg(target_os = "windows")]
fn log_panics(path: std::path::PathBuf) {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info.location().map(ToString::to_string).unwrap_or_default();
        let message = info.payload_as_str().unwrap_or("unknown panic");
        // A second panic while unwinding must not replace the real cause.
        static LOGGED: std::sync::Once = std::sync::Once::new();
        LOGGED.call_once(|| {
            let _ = std::fs::write(&path, format!("{location}: {message}\n"));
        });
        default(info);
    }));
}
