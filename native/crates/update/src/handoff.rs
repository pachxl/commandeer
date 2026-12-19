//! Checked Windows NSIS installer handoff construction.
//!
//! Mirrors `tauri-plugin-updater` 2.10.1 Windows NSIS launch arguments:
//! `install_mode.nsis_args()` followed by `/UPDATE`, `/ARGS`, each running-app
//! argument escaped with Tauri's NSIS escaping, then configured extra installer
//! arguments verbatim. Passive mode (the live configuration) therefore passes
//! `/P`, `/R`, `/UPDATE`, `/ARGS`.
//!
//! The actual process launch is deliberately injected via [`InstallerLauncher`];
//! no installer process is created by this crate.

use std::fmt;
use std::path::PathBuf;

/// Maximum Windows command-line length (UTF-16 code units).
pub const MAX_WINDOWS_COMMAND_LINE: usize = 32_767;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NsisInstallMode {
    BasicUi,
    Quiet,
    /// Live `tauri.conf.json` setting (`"installMode": "passive"`).
    #[default]
    Passive,
}

impl NsisInstallMode {
    /// Exact `WindowsUpdateInstallMode::nsis_args` from tauri-plugin-updater.
    pub fn nsis_args(self) -> &'static [&'static str] {
        match self {
            Self::Passive => &["/P", "/R"],
            Self::Quiet => &["/S", "/R"],
            Self::BasicUi => &[],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallerHandoff {
    pub program: PathBuf,
    pub arguments: Vec<String>,
}

impl InstallerHandoff {
    /// Parameters string passed to `ShellExecuteW` (arguments joined by spaces).
    pub fn command_line(&self) -> String {
        self.arguments.join(" ")
    }
}

pub trait InstallerLauncher {
    /// Execute/inject the installer handoff. A production Windows adapter would
    /// call `ShellExecuteW` (or equivalent) and must treat a return value <= 32
    /// as an error rather than exiting the app. Tests inject a recorder.
    fn launch(&mut self, handoff: &InstallerHandoff) -> Result<(), String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandoffError {
    EmptyProgram,
    EmbeddedNul,
    EmptyInstallerArg,
    CommandLineTooLong,
}

impl fmt::Display for HandoffError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyProgram => write!(formatter, "installer path is empty"),
            Self::EmbeddedNul => {
                write!(formatter, "installer handoff argument contains a NUL byte")
            }
            Self::EmptyInstallerArg => write!(formatter, "extra installer argument is empty"),
            Self::CommandLineTooLong => write!(
                formatter,
                "installer command line exceeds the Windows limit of {MAX_WINDOWS_COMMAND_LINE} characters"
            ),
        }
    }
}

impl std::error::Error for HandoffError {}

/// Build the checked installer handoff for Windows NSIS.
///
/// `current_args` are the running application's arguments excluding `argv[0]`
/// (matching Tauri's `current_exe_args()[1..]`). `extra_installer_args` are
/// configuration-supplied raw installer arguments (Tauri's
/// `plugins.updater.windows.installerArgs`), passed verbatim like Tauri does.
pub fn build_nsis_handoff(
    installer: impl Into<PathBuf>,
    install_mode: NsisInstallMode,
    current_args: &[String],
    extra_installer_args: &[String],
) -> Result<InstallerHandoff, HandoffError> {
    let program = installer.into();
    if program.as_os_str().is_empty() {
        return Err(HandoffError::EmptyProgram);
    }
    if program.as_os_str().to_string_lossy().contains('\0') {
        return Err(HandoffError::EmbeddedNul);
    }

    let mut arguments = Vec::with_capacity(4 + current_args.len() + extra_installer_args.len());
    for flag in install_mode.nsis_args() {
        arguments.push((*flag).to_string());
    }
    arguments.push("/UPDATE".to_string());
    arguments.push("/ARGS".to_string());

    for argument in current_args {
        if argument.contains('\0') {
            return Err(HandoffError::EmbeddedNul);
        }
        arguments.push(escape_nsis_arg(argument));
    }
    for argument in extra_installer_args {
        if argument.is_empty() {
            return Err(HandoffError::EmptyInstallerArg);
        }
        if argument.contains('\0') {
            return Err(HandoffError::EmbeddedNul);
        }
        arguments.push(argument.clone());
    }

    let handoff = InstallerHandoff { program, arguments };
    if handoff.command_line().encode_utf16().count() > MAX_WINDOWS_COMMAND_LINE {
        return Err(HandoffError::CommandLineTooLong);
    }
    Ok(handoff)
}

/// Port of Tauri's `escape_nsis_current_exe_arg`: quote arguments containing
/// spaces, tabs or `/` (so NSIS cannot treat forwarded arguments as NSIS
/// options), escape embedded quotes with backslashes, and double trailing
/// backslashes before a closing quote.
pub fn escape_nsis_arg(argument: &str) -> String {
    let mut escaped: Vec<char> = Vec::new();
    let quote = argument
        .chars()
        .any(|character| character == ' ' || character == '\t' || character == '/')
        || argument.is_empty();
    let mut backslashes = 0usize;

    if quote {
        escaped.push('"');
    }
    for character in argument.chars() {
        if character == '\\' {
            backslashes += 1;
        } else {
            if character == '"' {
                // Add n+1 backslashes so there are 2n+1 before an internal `"`.
                escaped.extend((0..=backslashes).map(|_| '\\'));
            }
            backslashes = 0;
        }
        escaped.push(character);
    }
    if quote {
        // Add n backslashes so trailing backslashes are doubled before the
        // closing quote.
        escaped.extend((0..backslashes).map(|_| '\\'));
        escaped.push('"');
    }
    escaped.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const INSTALLER: &str =
        r"C:\Users\Alex\AppData\Local\Temp\commandeer-1.2.3-windows-x64-setup.exe";

    #[test]
    fn passive_handoff_matches_tauri_flags_and_escapes_forwarded_args() {
        let current_args = vec![
            "something".to_string(),
            "some space".to_string(),
            "/P".to_string(),
            "--arg=\"wrapped space\"".to_string(),
            r"C:\my dir\".to_string(),
            String::new(),
        ];
        let extra = vec!["/custom".to_string()];

        let handoff =
            build_nsis_handoff(INSTALLER, NsisInstallMode::Passive, &current_args, &extra).unwrap();

        assert_eq!(handoff.program, PathBuf::from(INSTALLER));
        assert_eq!(&handoff.arguments[..4], &["/P", "/R", "/UPDATE", "/ARGS"]);
        assert_eq!(
            &handoff.arguments[4..],
            &[
                "something",
                "\"some space\"",
                "\"/P\"",
                "\"--arg=\\\"wrapped space\\\"\"",
                r#""C:\my dir\\""#,
                "\"\"",
                "/custom",
            ]
        );
        assert_eq!(handoff.command_line(), handoff.arguments.join(" "));
    }

    #[test]
    fn quiet_and_basic_ui_follow_tauri_nsis_modes() {
        let quiet = build_nsis_handoff(INSTALLER, NsisInstallMode::Quiet, &[], &[]).unwrap();
        assert_eq!(
            quiet.arguments,
            vec![
                "/S".to_string(),
                "/R".to_string(),
                "/UPDATE".to_string(),
                "/ARGS".to_string()
            ]
        );

        let basic = build_nsis_handoff(INSTALLER, NsisInstallMode::BasicUi, &[], &[]).unwrap();
        assert_eq!(
            basic.arguments,
            vec!["/UPDATE".to_string(), "/ARGS".to_string()]
        );
        assert_eq!(NsisInstallMode::default(), NsisInstallMode::Passive);
    }

    #[test]
    fn escaping_matches_tauri_reference_cases() {
        let cases = [
            ("something", "something"),
            ("--flag", "--flag"),
            ("--empty=", "--empty="),
            ("--arg=value", "--arg=value"),
            ("some space", "\"some space\""),
            ("--arg value", "\"--arg value\""),
            ("--arg=unwrapped space", "\"--arg=unwrapped space\""),
            ("--arg=\"wrapped\"", "--arg=\\\"wrapped\\\""),
            ("--arg=\"wrapped space\"", "\"--arg=\\\"wrapped space\\\"\""),
            (
                "--arg=midword\"wrapped space\"",
                "\"--arg=midword\\\"wrapped space\\\"\"",
            ),
            ("", "\"\""),
            ("/UPDATE", "\"/UPDATE\""),
            ("a/b", "\"a/b\""),
            ("tab\there", "\"tab\there\""),
            (r#"a"b"#, r#"a\"b"#),
        ];
        for (original, expected) in cases {
            assert_eq!(escape_nsis_arg(original), expected, "case {original:?}");
        }
    }

    #[test]
    fn rejects_invalid_handoff_inputs() {
        assert_eq!(
            build_nsis_handoff("", NsisInstallMode::Passive, &[], &[]).unwrap_err(),
            HandoffError::EmptyProgram
        );
        assert_eq!(
            build_nsis_handoff(
                INSTALLER,
                NsisInstallMode::Passive,
                &["bad\0arg".to_string()],
                &[]
            )
            .unwrap_err(),
            HandoffError::EmbeddedNul
        );
        assert_eq!(
            build_nsis_handoff(
                INSTALLER,
                NsisInstallMode::Passive,
                &[],
                &["bad\0extra".to_string()]
            )
            .unwrap_err(),
            HandoffError::EmbeddedNul
        );
        assert_eq!(
            build_nsis_handoff(INSTALLER, NsisInstallMode::Passive, &[], &[String::new()])
                .unwrap_err(),
            HandoffError::EmptyInstallerArg
        );
        let long = "a".repeat(MAX_WINDOWS_COMMAND_LINE);
        assert_eq!(
            build_nsis_handoff(INSTALLER, NsisInstallMode::Passive, &[long], &[]).unwrap_err(),
            HandoffError::CommandLineTooLong
        );
    }
}
