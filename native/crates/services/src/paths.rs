//! Explicit application paths.
//!
//! Windows defaults match the Tauri reference paths for the `dev.commandeer`
//! identifier: `%APPDATA%\dev.commandeer` for data and
//! `%LOCALAPPDATA%\dev.commandeer` for caches. Fixtures should build an explicit
//! profile via [`AppPaths::isolated`] or [`AppPaths::new`] instead of touching
//! the production directories.

use std::path::{Path, PathBuf};

/// Current Tauri bundle identifier retained for on-disk compatibility.
pub const APP_IDENTIFIER: &str = "dev.commandeer";

/// Paths bound by the composition root or an isolated fixture profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    /// `<RoamingAppData>/dev.commandeer` (Tauri `app_data_dir`).
    pub data_dir: PathBuf,
    /// `<LocalAppData>/dev.commandeer` (Tauri `app_cache_dir`).
    pub cache_dir: PathBuf,
    /// User profile directory used as the fallback for the scripts directory.
    pub home_dir: PathBuf,
}

impl AppPaths {
    pub fn new(
        data_dir: impl Into<PathBuf>,
        cache_dir: impl Into<PathBuf>,
        home_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            data_dir: data_dir.into(),
            cache_dir: cache_dir.into(),
            home_dir: home_dir.into(),
        }
    }

    /// Windows known-folder defaults compatible with `dev.commandeer`.
    ///
    /// Uses `SHGetKnownFolderPath` (including redirected known folders) and
    /// falls back to the standard environment variables if that fails. No
    /// directories are created or read.
    pub fn windows_defaults() -> Result<Self, String> {
        let roaming = roaming_app_data_dir()
            .ok_or_else(|| "Could not resolve the Windows roaming AppData directory".to_string())?;
        let local = local_app_data_dir()
            .ok_or_else(|| "Could not resolve the Windows local AppData directory".to_string())?;
        let profile = user_profile_dir()
            .ok_or_else(|| "Could not resolve the Windows user profile directory".to_string())?;
        Ok(Self {
            data_dir: roaming.join(APP_IDENTIFIER),
            cache_dir: local.join(APP_IDENTIFIER),
            home_dir: profile,
        })
    }

    /// Explicit isolated profile layout mirroring the Windows known folders:
    ///
    /// - `<root>/roaming/dev.commandeer` (data)
    /// - `<root>/local/dev.commandeer` (cache)
    /// - `<root>/home` (home)
    ///
    /// Legacy migration sources are the sibling `dev.commandeer.app`
    /// directories under `<root>/roaming` and `<root>/local`.
    pub fn isolated(profile_root: impl AsRef<Path>) -> Self {
        let root = profile_root.as_ref();
        Self {
            data_dir: root.join("roaming").join(APP_IDENTIFIER),
            cache_dir: root.join("local").join(APP_IDENTIFIER),
            home_dir: root.join("home"),
        }
    }

    pub fn config_path(&self) -> PathBuf {
        self.data_dir.join("config.json")
    }

    pub fn quicklinks_path(&self) -> PathBuf {
        self.data_dir.join("quicklinks.json")
    }

    pub fn notes_path(&self) -> PathBuf {
        self.data_dir.join("notes.json")
    }

    pub fn overrides_path(&self) -> PathBuf {
        self.data_dir.join("overrides.json")
    }

    pub fn themes_dir(&self) -> PathBuf {
        self.data_dir.join("themes")
    }

    pub fn clipboard_db_path(&self) -> PathBuf {
        self.data_dir.join("clipboard.db")
    }

    pub fn clipboard_json_path(&self) -> PathBuf {
        self.data_dir.join("clipboard.json")
    }

    pub fn rates_path(&self) -> PathBuf {
        self.data_dir.join("rates.json")
    }

    pub fn migration_marker_path(&self) -> PathBuf {
        self.data_dir.join(super::migration::MIGRATION_MARKER)
    }

    /// Legacy `dev.commandeer.app` sibling of `data_dir`, if it has a parent.
    pub fn legacy_data_dir(&self) -> Option<PathBuf> {
        self.data_dir
            .parent()
            .map(|parent| parent.join(super::migration::LEGACY_IDENTIFIER))
    }

    /// Legacy `dev.commandeer.app` sibling of `cache_dir`, if it has a parent.
    pub fn legacy_cache_dir(&self) -> Option<PathBuf> {
        self.cache_dir
            .parent()
            .map(|parent| parent.join(super::migration::LEGACY_IDENTIFIER))
    }

    /// Forward-slash path string matching the Tauri `data_dir` command.
    pub fn data_dir_string(&self) -> String {
        forward_slash_path(&self.data_dir)
    }
}

/// Convert a path to the forward-slash string form stored by the reference
/// implementation (for example `ScriptInfo.path` and `AppConfig.scripts_dir`).
pub fn forward_slash_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[cfg(target_os = "windows")]
fn known_folder(id: &windows::core::GUID) -> Option<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{KNOWN_FOLDER_FLAG, SHGetKnownFolderPath};

    unsafe {
        let path = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let converted = path.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(path.0 as *const core::ffi::c_void));
        converted
    }
}

#[cfg(target_os = "windows")]
fn roaming_app_data_dir() -> Option<PathBuf> {
    use windows::Win32::UI::Shell::FOLDERID_RoamingAppData;
    known_folder(&FOLDERID_RoamingAppData).or_else(|| env_dir("APPDATA"))
}

#[cfg(target_os = "windows")]
fn local_app_data_dir() -> Option<PathBuf> {
    use windows::Win32::UI::Shell::FOLDERID_LocalAppData;
    known_folder(&FOLDERID_LocalAppData).or_else(|| env_dir("LOCALAPPDATA"))
}

#[cfg(target_os = "windows")]
fn user_profile_dir() -> Option<PathBuf> {
    use windows::Win32::UI::Shell::FOLDERID_Profile;
    known_folder(&FOLDERID_Profile).or_else(|| env_dir("USERPROFILE"))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn roaming_app_data_dir() -> Option<PathBuf> {
    env_dir("APPDATA")
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn local_app_data_dir() -> Option<PathBuf> {
    env_dir("LOCALAPPDATA")
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn user_profile_dir() -> Option<PathBuf> {
    env_dir("USERPROFILE").or_else(|| env_dir("HOME"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolated_profile_uses_expected_layout() {
        let paths = AppPaths::isolated(Path::new("fixture"));
        assert_eq!(
            paths.data_dir,
            Path::new("fixture").join("roaming").join("dev.commandeer")
        );
        assert_eq!(
            paths.cache_dir,
            Path::new("fixture").join("local").join("dev.commandeer")
        );
        assert_eq!(paths.home_dir, Path::new("fixture").join("home"));
        assert_eq!(
            paths.legacy_data_dir().unwrap(),
            Path::new("fixture")
                .join("roaming")
                .join("dev.commandeer.app")
        );
        assert_eq!(
            paths.legacy_cache_dir().unwrap(),
            Path::new("fixture")
                .join("local")
                .join("dev.commandeer.app")
        );
        assert!(paths.config_path().ends_with("config.json"));
        assert!(paths.quicklinks_path().ends_with("quicklinks.json"));
        assert!(paths.notes_path().ends_with("notes.json"));
        assert!(paths.overrides_path().ends_with("overrides.json"));
        assert!(paths.themes_dir().ends_with("themes"));
        assert!(
            paths
                .migration_marker_path()
                .ends_with(".identifier-migrated-v1")
        );
    }

    #[test]
    fn forward_slash_path_replaces_windows_separators() {
        let path = Path::new(r"C:\Users\fixture\scripts");
        assert_eq!(forward_slash_path(path), "C:/Users/fixture/scripts");
    }
}
