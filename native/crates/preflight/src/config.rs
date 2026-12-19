//! Strict path and option validation for the installer-only preflight helper.
//!
//! Only the app-owned `dev.commandeer` (and legacy app-owned
//! `dev.commandeer.app`) directories and their legacy WebView2 `EBWebView`
//! user data folder are accepted. Unrelated browser profiles are never
//! resolved or opened.

use std::path::{Component, Path, PathBuf};

pub use commandeer_preferences::{
    NATIVE_STATE_FILE, RAW_EXPORT_FILE, WINDOWS_TAURI_ORIGIN as TAURI_ORIGIN,
};

use crate::error::PreflightError;

/// Current app identifier used for Roaming/Local app data.
pub const APP_IDENTIFIER: &str = "dev.commandeer";
/// Legacy app-owned identifier kept for copy-only migration compatibility.
pub const LEGACY_APP_IDENTIFIER: &str = "dev.commandeer.app";
/// Legacy Tauri/WebView2 user data folder name under the app's local data dir.
pub const UDF_DIR_NAME: &str = "EBWebView";

/// Validated preflight configuration. All paths are explicit or derived only
/// from the validated app-owned `--data-dir` / `--local-data-dir` roots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightConfig {
    pub install_dir: Option<PathBuf>,
    pub legacy_version: Option<String>,
    pub data_dir: PathBuf,
    pub local_data_dir: PathBuf,
    /// The actual legacy WebView2 profile folder (`...\EBWebView`).
    pub udf_dir: PathBuf,
    pub state_path: PathBuf,
    pub export_path: PathBuf,
    pub report_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct CliArgs {
    pub preflight: bool,
    pub help: bool,
    pub version: bool,
    pub install_dir: Option<String>,
    pub legacy_version: Option<String>,
    pub data_dir: Option<String>,
    pub local_data_dir: Option<String>,
    pub local_dir: Option<String>,
    pub udf: Option<String>,
    pub state: Option<String>,
    pub export: Option<String>,
    pub report: Option<String>,
    pub now_ms: Option<u64>,
}

pub fn parse_cli<I, S>(args: I) -> Result<CliArgs, PreflightError>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut parsed = CliArgs::default();
    let tokens: Vec<String> = args.into_iter().map(Into::into).collect();
    let mut index = 0usize;
    while index < tokens.len() {
        let token = &tokens[index];
        let (flag, inline_value) = match token.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => {
                (flag.to_string(), Some(value.to_string()))
            }
            _ => (token.clone(), None),
        };
        let mut take_value = |option: &str| -> Result<String, PreflightError> {
            if let Some(value) = inline_value.clone() {
                if value.is_empty() {
                    return Err(PreflightError::Usage(format!(
                        "option {option} requires a non-empty value"
                    )));
                }
                return Ok(value);
            }
            index += 1;
            let Some(value) = tokens.get(index) else {
                return Err(PreflightError::Usage(format!(
                    "option {option} requires a value"
                )));
            };
            if value.is_empty() {
                return Err(PreflightError::Usage(format!(
                    "option {option} requires a non-empty value"
                )));
            }
            Ok(value.clone())
        };
        let set_once = |slot: &mut Option<String>,
                        value: String,
                        option: &str|
         -> Result<(), PreflightError> {
            if slot.is_some() {
                return Err(PreflightError::Usage(format!(
                    "option {option} was supplied more than once"
                )));
            }
            *slot = Some(value);
            Ok(())
        };
        match flag.as_str() {
            "--preflight" => {
                if inline_value.is_some() {
                    return Err(PreflightError::Usage(
                        "--preflight does not take a value".to_string(),
                    ));
                }
                if parsed.preflight {
                    return Err(PreflightError::Usage(
                        "--preflight was supplied more than once".to_string(),
                    ));
                }
                parsed.preflight = true;
            }
            "--help" | "-h" => parsed.help = true,
            "--version" => parsed.version = true,
            "--install-dir" => {
                let value = take_value("--install-dir")?;
                set_once(&mut parsed.install_dir, value, "--install-dir")?;
            }
            "--legacy-version" => {
                let value = take_value("--legacy-version")?;
                set_once(&mut parsed.legacy_version, value, "--legacy-version")?;
            }
            "--data-dir" => {
                let value = take_value("--data-dir")?;
                set_once(&mut parsed.data_dir, value, "--data-dir")?;
            }
            "--local-data-dir" => {
                let value = take_value("--local-data-dir")?;
                set_once(&mut parsed.local_data_dir, value, "--local-data-dir")?;
            }
            "--local-dir" => {
                let value = take_value("--local-dir")?;
                set_once(&mut parsed.local_dir, value, "--local-dir")?;
            }
            "--udf" => {
                let value = take_value("--udf")?;
                set_once(&mut parsed.udf, value, "--udf")?;
            }
            "--state" => {
                let value = take_value("--state")?;
                set_once(&mut parsed.state, value, "--state")?;
            }
            "--export" => {
                let value = take_value("--export")?;
                set_once(&mut parsed.export, value, "--export")?;
            }
            "--report" => {
                let value = take_value("--report")?;
                set_once(&mut parsed.report, value, "--report")?;
            }
            "--now-ms" => {
                let value = take_value("--now-ms")?;
                if parsed.now_ms.is_some() {
                    return Err(PreflightError::Usage(
                        "--now-ms was supplied more than once".to_string(),
                    ));
                }
                let parsed_value = value.parse::<u64>().map_err(|_| {
                    PreflightError::Usage("--now-ms must be a non-negative integer".to_string())
                })?;
                parsed.now_ms = Some(parsed_value);
            }
            other => {
                return Err(PreflightError::Usage(format!(
                    "unrecognized argument {other:?}"
                )));
            }
        }
        index += 1;
    }
    Ok(parsed)
}

impl CliArgs {
    pub fn resolve(&self) -> Result<PreflightConfig, PreflightError> {
        if self.local_data_dir.is_some() && self.local_dir.is_some() {
            return Err(PreflightError::Usage(
                "use either --local-data-dir or --local-dir, not both".to_string(),
            ));
        }
        let data_raw = self
            .data_dir
            .as_deref()
            .ok_or_else(|| PreflightError::Usage("missing required --data-dir".to_string()))?;
        let local_raw = self
            .local_data_dir
            .as_deref()
            .or(self.local_dir.as_deref())
            .ok_or_else(|| {
                PreflightError::Usage(
                    "missing required --local-data-dir (or --local-dir)".to_string(),
                )
            })?;

        let data_dir = validate_app_root("--data-dir", data_raw)?;
        let local_data_dir = validate_app_root("--local-data-dir", local_raw)?;

        let udf_dir = match self.udf.as_deref() {
            None => local_data_dir.join(UDF_DIR_NAME),
            Some(raw) => resolve_udf_override(raw, &local_data_dir)?,
        };

        let state_path = match self.state.as_deref() {
            None => data_dir.join(NATIVE_STATE_FILE),
            Some(raw) => validate_file_override("--state", raw)?,
        };
        let export_path = match self.export.as_deref() {
            None => data_dir.join(RAW_EXPORT_FILE),
            Some(raw) => validate_file_override("--export", raw)?,
        };
        if path_eq(&state_path, &export_path) {
            return Err(PreflightError::PathConflict {
                detail: "native state and raw export paths must be different files".to_string(),
            });
        }
        ensure_not_in_profile("--state", &state_path, &udf_dir)?;
        ensure_not_in_profile("--export", &export_path, &udf_dir)?;

        let install_dir = match self.install_dir.as_deref() {
            Some(raw) => Some(validate_optional_path("--install-dir", raw)?),
            None => None,
        };
        let legacy_version = match self.legacy_version.as_deref() {
            Some(raw) => {
                if raw.len() > 128 || raw.chars().any(|ch| ch.is_control()) {
                    return Err(PreflightError::Usage(
                        "--legacy-version is too long or contains control characters".to_string(),
                    ));
                }
                Some(raw.to_string())
            }
            None => None,
        };
        let report_path = match self.report.as_deref() {
            Some(raw) => {
                let path = validate_file_override("--report", raw)?;
                ensure_not_in_profile("--report", &path, &udf_dir)?;
                if path_eq(&path, &state_path) || path_eq(&path, &export_path) {
                    return Err(PreflightError::PathConflict {
                        detail: "--report must not overwrite the state or export path".to_string(),
                    });
                }
                Some(path)
            }
            None => None,
        };

        Ok(PreflightConfig {
            install_dir,
            legacy_version,
            data_dir,
            local_data_dir,
            udf_dir,
            state_path,
            export_path,
            report_path,
        })
    }
}

fn validate_optional_path(option: &str, raw: &str) -> Result<PathBuf, PreflightError> {
    let path = lexical_absolute_path(option, raw)?;
    Ok(path)
}

fn validate_file_override(option: &str, raw: &str) -> Result<PathBuf, PreflightError> {
    let path = lexical_absolute_path(option, raw)?;
    if path.file_name().is_none() {
        return Err(PreflightError::Usage(format!("{option} must name a file")));
    }
    Ok(path)
}

fn lexical_absolute_path(option: &str, raw: &str) -> Result<PathBuf, PreflightError> {
    if raw.is_empty() {
        return Err(PreflightError::Usage(format!("{option} must not be empty")));
    }
    let path = Path::new(raw);
    if !path.is_absolute() {
        return Err(PreflightError::Usage(format!(
            "{option} must be an absolute path"
        )));
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                normalized.push(component.as_os_str());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(PreflightError::Usage(format!(
                    "{option} must not contain parent-directory components"
                )));
            }
        }
    }
    if normalized.file_name().is_none() {
        return Err(PreflightError::Usage(format!(
            "{option} must name a file or directory below a root"
        )));
    }
    Ok(normalized)
}

pub fn is_app_owned_root_name(name: &str) -> bool {
    name.eq_ignore_ascii_case(APP_IDENTIFIER) || name.eq_ignore_ascii_case(LEGACY_APP_IDENTIFIER)
}

fn validate_app_root(option: &'static str, raw: &str) -> Result<PathBuf, PreflightError> {
    let path = lexical_absolute_path(option, raw)?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if !is_app_owned_root_name(name) {
        return Err(PreflightError::PathNotAppOwned {
            field: option,
            reason: format!(
                "final directory must be {APP_IDENTIFIER:?} (or legacy {LEGACY_APP_IDENTIFIER:?})"
            ),
        });
    }
    Ok(path)
}

fn resolve_udf_override(raw: &str, local_data_dir: &Path) -> Result<PathBuf, PreflightError> {
    let path = lexical_absolute_path("--udf", raw)?;
    // Accept the Tauri WebView2 data root itself only when it is exactly the
    // validated app-local data directory; the actual Chromium profile lives in
    // its EBWebView child.
    if path_eq(&path, local_data_dir) {
        return Ok(path.join(UDF_DIR_NAME));
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if !name.eq_ignore_ascii_case(UDF_DIR_NAME) {
        return Err(PreflightError::PathNotAppOwned {
            field: "--udf",
            reason: format!("legacy UDF must be the app-owned {UDF_DIR_NAME:?} directory"),
        });
    }
    let Some(parent) = path.parent() else {
        return Err(PreflightError::PathNotAppOwned {
            field: "--udf",
            reason: "legacy UDF has no parent app directory".to_string(),
        });
    };
    let parent_name = parent
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if !is_app_owned_root_name(parent_name) {
        return Err(PreflightError::PathNotAppOwned {
            field: "--udf",
            reason: format!(
                "legacy UDF must live directly under {APP_IDENTIFIER:?} (or legacy {LEGACY_APP_IDENTIFIER:?})"
            ),
        });
    }
    let same_parent = path_eq(parent, local_data_dir);
    let sibling_app_dir = match (parent.parent(), local_data_dir.parent()) {
        (Some(a), Some(b)) => path_eq(a, b),
        _ => false,
    };
    if !same_parent && !sibling_app_dir {
        return Err(PreflightError::PathNotAppOwned {
            field: "--udf",
            reason: "legacy UDF must belong to the validated --local-data-dir app profile"
                .to_string(),
        });
    }
    Ok(path)
}

fn ensure_not_in_profile(
    option: &'static str,
    candidate: &Path,
    udf_dir: &Path,
) -> Result<(), PreflightError> {
    if path_is_within(candidate, udf_dir) {
        return Err(PreflightError::PathConflict {
            detail: format!(
                "{option} must not be inside the read-only legacy WebView2 profile {}",
                udf_dir.display()
            ),
        });
    }
    Ok(())
}

pub fn path_eq(left: &Path, right: &Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        left.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&right.as_os_str().to_string_lossy())
    }
    #[cfg(not(target_os = "windows"))]
    {
        left == right
    }
}

pub fn path_is_within(candidate: &Path, root: &Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        let candidate = candidate
            .as_os_str()
            .to_string_lossy()
            .replace('/', "\\")
            .to_lowercase();
        let root = root
            .as_os_str()
            .to_string_lossy()
            .replace('/', "\\")
            .to_lowercase();
        let root = root.trim_end_matches('\\');
        if candidate == root {
            return true;
        }
        candidate.starts_with(&format!("{root}\\"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        candidate == root || candidate.starts_with(root)
    }
}

pub fn usage_text() -> &'static str {
    "commandeer-preflight --data-dir DIR --local-data-dir DIR [--udf DIR] [--report FILE]\n\
     \n\
     Installer-only, read-only migration preflight for legacy Commandeer WebView2\n\
     preferences. The old Tauri application must be closed.\n\
     \n\
     Accepted app-owned roots end in dev.commandeer (or legacy dev.commandeer.app).\n\
     The legacy WebView2 profile is <local-data-dir>\\EBWebView; an explicit --udf\n\
     override must be that path or the legacy app-owned sibling EBWebView path.\n\
     \n\
     Options:\n\
       --preflight             Accepted compatibility flag (no-op; preflight is the only mode)\n\
       --install-dir DIR       Installer contract metadata; never inspected for mutation\n\
       --legacy-version VER    Installer contract metadata\n\
       --data-dir DIR          App-owned roaming data dir (native state/export default here)\n\
       --local-data-dir DIR    App-owned local data dir (alias: --local-dir)\n\
       --local-dir DIR         Alias for --local-data-dir\n\
       --udf DIR               Explicit app-owned legacy EBWebView folder override\n\
       --state FILE            Override native preference state path\n\
       --export FILE           Override raw Tauri export path\n\
       --report FILE           Write a JSON preflight report\n\
       --now-ms MS             Deterministic timestamp override for synthetic tests\n\
       -h, --help              Show this help\n\
       --version               Show version\n"
}
