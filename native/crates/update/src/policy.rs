//! Installed-build policy and the background update schedule.
//!
//! Mirrors the live `src-tauri/src/commands/updater.rs` decisions:
//! - optimized binaries launched directly from Cargo's `target/debug` or
//!   `target/release` directories are never eligible;
//! - installed package locations are platform-specific (Windows Program Files
//!   or `%LOCALAPPDATA%\commandeer` for the active product);
//! - the first automatic check waits 30 seconds, repeats every six hours,
//!   re-reads `auto_update` (absent/`None` means enabled) on every cycle, and
//!   stops once an update has been handed off.

use std::time::Duration;

/// Delay before the first release update check.
pub const INITIAL_CHECK_DELAY: Duration = Duration::from_secs(30);
/// Delay between later update checks (and skipped/failed cycles).
pub const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformKind {
    Windows,
    Linux,
    Macos,
}

/// Port of the live `packaged_path` policy. Path comparisons normalize
/// backslashes to slashes and ASCII-lowercase the path, matching the reference.
pub fn packaged_path(platform: PlatformKind, executable: &str, appimage: bool) -> bool {
    let normalized = executable.replace('\\', "/").to_ascii_lowercase();
    if normalized.contains("/target/debug/") || normalized.contains("/target/release/") {
        return false;
    }

    match platform {
        PlatformKind::Macos => normalized.contains(".app/contents/macos/"),
        PlatformKind::Linux => {
            appimage
                || normalized.starts_with("/usr/bin/")
                || normalized.starts_with("/usr/local/bin/")
                || normalized.starts_with("/opt/")
        }
        PlatformKind::Windows => {
            normalized.contains("/program files/")
                || normalized.contains("/appdata/local/commandeer/")
        }
    }
}

/// `auto_update` is opt-out: absent or `None` means enabled.
pub fn auto_update_enabled(configured: Option<bool>) -> bool {
    configured.unwrap_or(true)
}

/// Result of one scheduled update cycle for schedule purposes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CycleOutcome {
    /// An update was installed/handed off; stop the loop and request restart.
    Installed,
    /// No newer release is available.
    UpToDate,
    /// A manifest/download/verify/stage/handoff/launch error occurred.
    Failed,
}

/// Next step for the host update loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopStep {
    Wait(Duration),
    Check,
    Stop,
}

/// Pure decision surface for the live updater loop.
///
/// Expected host loop:
/// 1. `wait` for the duration in `UpdateSchedule::start()` (30 seconds).
/// 2. On wake, call `after_wait(auto_update)` with the freshly read setting.
/// 3. If it returns `Check`, perform one check-and-install pass and call
///    `after_check(outcome)`.
/// 4. Wait for `Wait(duration)` and repeat; `Stop` means request restart and
///    leave the loop. Errors are logged by the host and mapped to
///    `CycleOutcome::Failed`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UpdateSchedule;

impl UpdateSchedule {
    /// Initial wait before the first check: 30 seconds.
    pub fn start() -> LoopStep {
        LoopStep::Wait(INITIAL_CHECK_DELAY)
    }

    /// Called after every wait. The setting is re-read each cycle so a
    /// Settings toggle applies without restarting the app.
    pub fn after_wait(auto_update: Option<bool>) -> LoopStep {
        if auto_update_enabled(auto_update) {
            LoopStep::Check
        } else {
            LoopStep::Wait(CHECK_INTERVAL)
        }
    }

    /// Called after a check pass. Only an installed/handed-off update stops the
    /// loop; up-to-date and failed checks retry after six hours.
    pub fn after_check(outcome: CycleOutcome) -> LoopStep {
        match outcome {
            CycleOutcome::Installed => LoopStep::Stop,
            CycleOutcome::UpToDate | CycleOutcome::Failed => LoopStep::Wait(CHECK_INTERVAL),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_build_outputs_never_update() {
        assert!(!packaged_path(
            PlatformKind::Macos,
            "/repo/src-tauri/target/release/commandeer",
            false
        ));
        assert!(!packaged_path(
            PlatformKind::Linux,
            "/repo/src-tauri/target/release/commandeer",
            false
        ));
        assert!(!packaged_path(
            PlatformKind::Windows,
            r"C:\repo\src-tauri\target\release\commandeer.exe",
            false
        ));
        assert!(!packaged_path(
            PlatformKind::Windows,
            r"C:\Program Files\repo\target\debug\commandeer.exe",
            false
        ));
    }

    #[test]
    fn packaged_locations_can_update() {
        assert!(packaged_path(
            PlatformKind::Macos,
            "/Applications/commandeer.app/Contents/MacOS/commandeer",
            false
        ));
        assert!(packaged_path(
            PlatformKind::Linux,
            "/tmp/.mount_commandeer/commandeer",
            true
        ));
        assert!(packaged_path(
            PlatformKind::Linux,
            "/usr/bin/commandeer",
            false
        ));
        assert!(packaged_path(
            PlatformKind::Linux,
            "/usr/local/bin/commandeer",
            false
        ));
        assert!(packaged_path(
            PlatformKind::Linux,
            "/opt/commandeer/commandeer",
            false
        ));
        assert!(packaged_path(
            PlatformKind::Windows,
            r"C:\Users\Alex\AppData\Local\commandeer\commandeer.exe",
            false
        ));
        assert!(packaged_path(
            PlatformKind::Windows,
            r"C:\Program Files\commandeer\commandeer.exe",
            false
        ));
        assert!(packaged_path(
            PlatformKind::Windows,
            "c:/program files/commandeer/commandeer.exe",
            false
        ));
    }

    #[test]
    fn other_windows_locations_are_not_eligible() {
        assert!(!packaged_path(
            PlatformKind::Windows,
            r"C:\Users\Alex\AppData\Local\Programs\commandeer\commandeer.exe",
            false
        ));
        assert!(!packaged_path(
            PlatformKind::Windows,
            r"C:\Users\Alex\Downloads\commandeer.exe",
            false
        ));
        assert!(!packaged_path(
            PlatformKind::Linux,
            "/home/alex/commandeer",
            false
        ));
        assert!(!packaged_path(
            PlatformKind::Macos,
            "/Applications/commandeer.app/Contents/Resources/commandeer",
            false
        ));
    }

    #[test]
    fn auto_update_defaults_on_and_respects_explicit_false() {
        assert!(auto_update_enabled(None));
        assert!(auto_update_enabled(Some(true)));
        assert!(!auto_update_enabled(Some(false)));
    }

    #[test]
    fn schedule_waits_thirty_seconds_then_six_hours() {
        assert_eq!(
            UpdateSchedule::start(),
            LoopStep::Wait(Duration::from_secs(30))
        );
        assert_eq!(UpdateSchedule::after_wait(None), LoopStep::Check);
        assert_eq!(UpdateSchedule::after_wait(Some(true)), LoopStep::Check);
        assert_eq!(
            UpdateSchedule::after_wait(Some(false)),
            LoopStep::Wait(Duration::from_secs(6 * 60 * 60))
        );
        assert_eq!(
            UpdateSchedule::after_check(CycleOutcome::UpToDate),
            LoopStep::Wait(Duration::from_secs(6 * 60 * 60))
        );
        assert_eq!(
            UpdateSchedule::after_check(CycleOutcome::Failed),
            LoopStep::Wait(Duration::from_secs(6 * 60 * 60))
        );
        assert_eq!(
            UpdateSchedule::after_check(CycleOutcome::Installed),
            LoopStep::Stop
        );
    }

    #[test]
    fn schedule_can_re_enable_after_an_opt_out_cycle() {
        let mut step = UpdateSchedule::start();
        assert_eq!(step, LoopStep::Wait(INITIAL_CHECK_DELAY));
        step = UpdateSchedule::after_wait(Some(false));
        assert_eq!(step, LoopStep::Wait(CHECK_INTERVAL));
        // Host re-reads config after the six-hour skipped wait.
        step = UpdateSchedule::after_wait(Some(true));
        assert_eq!(step, LoopStep::Check);
        step = UpdateSchedule::after_check(CycleOutcome::Failed);
        assert_eq!(step, LoopStep::Wait(CHECK_INTERVAL));
        step = UpdateSchedule::after_wait(None);
        assert_eq!(step, LoopStep::Check);
        step = UpdateSchedule::after_check(CycleOutcome::Installed);
        assert_eq!(step, LoopStep::Stop);
    }
}
