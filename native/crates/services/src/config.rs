//! Tauri-free configuration service.
//!
//! Ported from `src-tauri/src/commands/config.rs` with two deliberate data
//! continuity safeguards required by the migration plan:
//! - unknown keys in `config.json` are retained across reads and writes;
//! - the legacy `ui_style` field is kept verbatim on disk for rollback.

use std::fs;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use crate::migration::{
    MigrationReport, cleanup_legacy_seeded_scripts_in, migrate_legacy_identifier,
};
use crate::paths::{AppPaths, forward_slash_path};
use crate::persistence::atomic_write;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub scripts_dir: String,
    /// Used by the testing-branch build (file search); round-tripped here so
    /// switching between builds doesn't drop it from config.json.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_paths: Option<Vec<String>>,
    /// Theme name ('Tokyo Night', 'Light', …); legacy values 'dark'/'light' still resolve
    #[serde(default)]
    pub theme: Option<String>,
    /// Window transparency: 0.0 (fully opaque) to 1.0 (fully transparent)
    #[serde(default)]
    pub transparency: Option<f64>,
    /// Global hotkey that toggles the palette (e.g. "Ctrl+Space")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global_hotkey: Option<String>,
    /// Alternate global hotkey used in game mode (e.g. "Alt+Space")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global_hotkey_game: Option<String>,
    /// Global hotkey that starts the region screenshot (default "Insert" on
    /// Windows; the reference stored configured bindings here).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screenshot_hotkey: Option<String>,
    /// Alt-drag window management. None/false = off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_drag: Option<bool>,
    /// Replace Windows Alt+Tab with a monitor-local switcher. None/false = off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_monitor_alt_tab: Option<bool>,
    /// Palette scale factor. None = 1.0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub palette_scale: Option<f64>,
    /// UI style preset ("Default" or "Onix" in the reference). Retained even
    /// when retired so a rollback build still sees the original value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_style: Option<String>,
    /// Background auto-update from GitHub Releases. None/true = on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_update: Option<bool>,
    /// Unrecognized fields from newer or alternate builds, preserved verbatim
    /// when this build rewrites `config.json`.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Where to look for scripts when the user hasn't configured a directory.
///
/// Prefer a `scripts` folder found by walking up from the executable's
/// directory (handles both dev builds and the packaged `bin/` layout), then
/// fall back to `<cwd>/scripts`, then `<home>/commandeer/scripts`, created on
/// demand so there's always a place to drop scripts. Stored with forward
/// slashes for consistency with the reference.
pub fn default_scripts_dir(paths: &AppPaths) -> String {
    let exe = std::env::current_exe().ok();
    let cwd = std::env::current_dir().ok();
    default_scripts_dir_for(paths, exe.as_deref(), cwd.as_deref())
}

/// Deterministic variant of [`default_scripts_dir`] for tests and fixtures.
pub fn default_scripts_dir_for(paths: &AppPaths, exe: Option<&Path>, cwd: Option<&Path>) -> String {
    if let Some(exe) = exe {
        let mut dir = exe.parent();
        while let Some(candidate_dir) = dir {
            let candidate = candidate_dir.join("scripts");
            if candidate.is_dir() {
                return forward_slash_path(&candidate);
            }
            dir = candidate_dir.parent();
        }
    }
    if let Some(cwd) = cwd {
        let candidate = cwd.join("scripts");
        if candidate.is_dir() {
            return forward_slash_path(&candidate);
        }
    }

    if paths.home_dir.as_os_str().is_empty() {
        return String::new();
    }
    let dir = paths.home_dir.join("commandeer").join("scripts");
    let _ = fs::create_dir_all(&dir);
    forward_slash_path(&dir)
}

pub struct ConfigService {
    paths: AppPaths,
    write_lock: Mutex<()>,
}

impl ConfigService {
    pub fn new(paths: AppPaths) -> Self {
        Self {
            paths,
            write_lock: Mutex::new(()),
        }
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    fn lock(&self) -> MutexGuard<'_, ()> {
        self.write_lock
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn ensure_data_dir(&self) -> Result<(), String> {
        fs::create_dir_all(&self.paths.data_dir).map_err(|error| error.to_string())
    }

    fn read_config_locked(&self) -> Result<AppConfig, String> {
        self.ensure_data_dir()?;
        let path = self.paths.config_path();
        let mut config = if path.exists() {
            let raw = fs::read_to_string(&path).map_err(|error| error.to_string())?;
            serde_json::from_str(&raw).map_err(|error| error.to_string())?
        } else {
            AppConfig::default()
        };
        if config.scripts_dir.is_empty() {
            config.scripts_dir = default_scripts_dir(&self.paths);
        }
        Ok(config)
    }

    /// Strict read used by the settings surface: missing files produce defaults
    /// with a resolved scripts directory, invalid files return an error.
    pub fn read_config(&self) -> Result<AppConfig, String> {
        let _guard = self.lock();
        self.read_config_locked()
    }

    /// Lenient read for startup paths: missing, unreadable, or invalid config
    /// falls back to defaults without overwriting the file.
    pub fn load_config(&self) -> AppConfig {
        let _guard = self.lock();
        let _ = self.ensure_data_dir();
        let mut config = fs::read_to_string(self.paths.config_path())
            .ok()
            .and_then(|raw| serde_json::from_str::<AppConfig>(&raw).ok())
            .unwrap_or_default();
        if config.scripts_dir.is_empty() {
            config.scripts_dir = default_scripts_dir(&self.paths);
        }
        config
    }

    fn write_config_locked(&self, config: &AppConfig) -> Result<(), String> {
        let mut config = config.clone();
        // Carry over unrecognized keys from a valid config already on disk so a
        // writer holding a freshly built AppConfig cannot drop newer fields.
        if let Ok(existing_raw) = fs::read_to_string(self.paths.config_path())
            && let Ok(existing) = serde_json::from_str::<AppConfig>(&existing_raw)
        {
            for (key, value) in existing.extra {
                config.extra.entry(key).or_insert(value);
            }
            // The retired style selector is intentionally left untouched on
            // disk so a rollback build still sees the old value.
            if config.ui_style.is_none() && existing.ui_style.is_some() {
                config.ui_style = existing.ui_style;
            }
        }
        let json = serde_json::to_string_pretty(&config).map_err(|error| error.to_string())?;
        atomic_write(&self.paths.config_path(), json)
    }

    /// Serialize and atomically replace `config.json`. Unknown fields already
    /// present in a valid on-disk file are retained when absent from `config`.
    pub fn write_config(&self, config: &AppConfig) -> Result<(), String> {
        let _guard = self.lock();
        self.ensure_data_dir()?;
        self.write_config_locked(config)
    }

    /// Atomic read-modify-write under the service's write lock, preventing
    /// concurrent writers from losing each other's updates.
    pub fn update_config(&self, update: impl FnOnce(&mut AppConfig)) -> Result<AppConfig, String> {
        let _guard = self.lock();
        let mut config = self.read_config_locked()?;
        update(&mut config);
        self.write_config_locked(&config)?;
        Ok(config)
    }

    pub fn default_scripts_dir(&self) -> String {
        default_scripts_dir(&self.paths)
    }

    /// Copy-only, non-overwriting migration from `dev.commandeer.app`.
    pub fn migrate_legacy_identifier(&self) -> Result<MigrationReport, String> {
        migrate_legacy_identifier(&self.paths)
    }

    /// Remove only exact pristine retired starter scripts.
    pub fn cleanup_legacy_seeded_scripts(&self) {
        let config = self.load_config();
        if !config.scripts_dir.is_empty() {
            cleanup_legacy_seeded_scripts_in(Path::new(&config.scripts_dir));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn profile() -> (tempfile::TempDir, AppPaths) {
        let root = tempfile::tempdir().unwrap();
        let paths = AppPaths::isolated(root.path());
        fs::create_dir_all(&paths.data_dir).unwrap();
        (root, paths)
    }

    #[test]
    fn per_monitor_alt_tab_defaults_to_none_when_missing() {
        let config: AppConfig = serde_json::from_str(r#"{"scripts_dir": "x"}"#).unwrap();
        assert_eq!(config.per_monitor_alt_tab, None);
    }

    #[test]
    fn per_monitor_alt_tab_round_trips_true_and_false() {
        for value in [false, true] {
            let json = format!(r#"{{"scripts_dir": "x", "per_monitor_alt_tab": {value}}}"#);
            let config: AppConfig = serde_json::from_str(&json).unwrap();
            assert_eq!(config.per_monitor_alt_tab, Some(value));
            let serialized = serde_json::to_string(&config).unwrap();
            let reparsed: AppConfig = serde_json::from_str(&serialized).unwrap();
            assert_eq!(reparsed.per_monitor_alt_tab, Some(value));
        }
    }

    #[test]
    fn per_monitor_alt_tab_none_is_omitted_from_the_file() {
        let config = AppConfig::default();
        let json = serde_json::to_string(&config).unwrap();
        assert!(!json.contains("per_monitor_alt_tab"));
    }

    #[test]
    fn missing_config_reads_defaults_with_resolved_scripts_dir() {
        let (_root, paths) = profile();
        let service = ConfigService::new(paths.clone());
        let config = service.read_config().unwrap();
        assert!(!config.scripts_dir.is_empty());
        assert!(config.theme.is_none());
    }

    #[test]
    fn lenient_load_does_not_overwrite_corrupt_config() {
        let (_root, paths) = profile();
        let corrupt = br#"{"scripts_dir": "x", "transparency": "oops""#;
        fs::write(paths.config_path(), corrupt).unwrap();
        let service = ConfigService::new(paths.clone());

        let lenient = service.load_config();
        assert!(!lenient.scripts_dir.is_empty());
        assert_eq!(fs::read(paths.config_path()).unwrap(), corrupt);
        assert!(service.read_config().is_err());
        assert_eq!(fs::read(paths.config_path()).unwrap(), corrupt);
    }

    #[test]
    fn round_trip_retains_unknown_fields_and_legacy_ui_style() {
        let (_root, paths) = profile();
        let original = r#"{
  "scripts_dir": "C:/fixture/scripts",
  "theme": "Tokyo Night",
  "transparency": 0.25,
  "ui_style": "Onix",
  "future_toggle": true,
  "future_object": {"nested": [1, 2, {"value": "keep"}]},
  "future_null": null,
  "search_paths": ["C:/fixture/files"]
}"#;
        fs::write(paths.config_path(), original).unwrap();
        let service = ConfigService::new(paths.clone());

        let mut config = service.read_config().unwrap();
        assert_eq!(config.scripts_dir, "C:/fixture/scripts");
        assert_eq!(config.ui_style.as_deref(), Some("Onix"));
        assert_eq!(config.extra["future_toggle"], serde_json::json!(true));
        assert_eq!(config.extra["future_null"], serde_json::Value::Null);

        config.theme = Some("Light".to_string());
        config
            .extra
            .insert("future_added".to_string(), serde_json::json!(7));
        service.write_config(&config).unwrap();

        let raw: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(paths.config_path()).unwrap()).unwrap();
        assert_eq!(raw["theme"], "Light");
        assert_eq!(raw["ui_style"], "Onix");
        assert_eq!(raw["future_toggle"], true);
        assert_eq!(raw["future_object"]["nested"][2]["value"], "keep");
        assert!(raw.as_object().unwrap().contains_key("future_null"));
        assert_eq!(raw["future_added"], 7);
        assert_eq!(raw["search_paths"][0], "C:/fixture/files");

        let reloaded = service.read_config().unwrap();
        assert_eq!(reloaded.ui_style.as_deref(), Some("Onix"));
        assert_eq!(reloaded.extra["future_added"], serde_json::json!(7));
    }

    #[test]
    fn fresh_write_does_not_drop_unknown_fields_already_on_disk() {
        let (_root, paths) = profile();
        fs::write(
            paths.config_path(),
            r#"{"scripts_dir":"x","future_field":{"kept":true},"ui_style":"Unexpected"}"#,
        )
        .unwrap();
        let service = ConfigService::new(paths.clone());
        let fresh = AppConfig {
            scripts_dir: "C:/new".to_string(),
            theme: Some("Tokyo Night".to_string()),
            ..AppConfig::default()
        };
        service.write_config(&fresh).unwrap();
        let raw: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(paths.config_path()).unwrap()).unwrap();
        assert_eq!(raw["scripts_dir"], "C:/new");
        assert_eq!(raw["ui_style"], "Unexpected");
        assert_eq!(raw["future_field"]["kept"], true);
    }

    #[test]
    fn update_config_serializes_concurrent_read_modify_write() {
        let (_root, paths) = profile();
        let service = std::sync::Arc::new(ConfigService::new(paths.clone()));
        service
            .write_config(&AppConfig {
                scripts_dir: "C:/fixture/scripts".to_string(),
                ..AppConfig::default()
            })
            .unwrap();

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
        let mut threads = Vec::new();
        for _ in 0..4 {
            let service = std::sync::Arc::clone(&service);
            let barrier = std::sync::Arc::clone(&barrier);
            threads.push(std::thread::spawn(move || {
                barrier.wait();
                for _ in 0..25 {
                    service
                        .update_config(|config| {
                            let current = config
                                .extra
                                .get("synthetic_counter")
                                .and_then(|value| value.as_u64())
                                .unwrap_or(0);
                            config
                                .extra
                                .insert("synthetic_counter".to_string(), (current + 1).into());
                        })
                        .unwrap();
                }
            }));
        }
        for thread in threads {
            thread.join().unwrap();
        }

        let final_config = service.read_config().unwrap();
        assert_eq!(final_config.extra["synthetic_counter"], 100);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn read_only_config_write_fails_without_overwriting_original() {
        let (_root, paths) = profile();
        let service = ConfigService::new(paths.clone());
        service
            .write_config(&AppConfig {
                scripts_dir: "C:/fixture/scripts".to_string(),
                ..AppConfig::default()
            })
            .unwrap();
        let original = fs::read(paths.config_path()).unwrap();
        let original_permissions = fs::metadata(paths.config_path()).unwrap().permissions();
        let mut readonly = original_permissions.clone();
        readonly.set_readonly(true);
        fs::set_permissions(paths.config_path(), readonly).unwrap();

        let result = service.write_config(&AppConfig {
            scripts_dir: "C:/other".to_string(),
            ..AppConfig::default()
        });
        assert!(result.is_err());
        assert_eq!(fs::read(paths.config_path()).unwrap(), original);

        fs::set_permissions(paths.config_path(), original_permissions).unwrap();
    }

    #[test]
    fn default_scripts_dir_prefers_exe_ancestor_then_cwd_then_home() {
        let root = tempfile::tempdir().unwrap();
        let paths = AppPaths::isolated(root.path());
        let exe_root = root.path().join("package").join("bin");
        fs::create_dir_all(&exe_root).unwrap();
        let exe = exe_root.join("commandeer.exe");
        let exe_scripts = root.path().join("package").join("scripts");
        fs::create_dir_all(&exe_scripts).unwrap();

        let from_exe = default_scripts_dir_for(&paths, Some(&exe), Some(root.path()));
        assert_eq!(from_exe, exe_scripts.to_string_lossy().replace('\\', "/"));

        let cwd = root.path().join("work");
        let cwd_scripts = cwd.join("scripts");
        fs::create_dir_all(&cwd_scripts).unwrap();
        let from_cwd = default_scripts_dir_for(&paths, None, Some(&cwd));
        assert_eq!(from_cwd, cwd_scripts.to_string_lossy().replace('\\', "/"));

        let fallback =
            default_scripts_dir_for(&paths, None, Some(root.path().join("empty").as_path()));
        let expected = paths
            .home_dir
            .join("commandeer")
            .join("scripts")
            .to_string_lossy()
            .replace('\\', "/");
        assert_eq!(fallback, expected);
        assert!(paths.home_dir.join("commandeer").join("scripts").is_dir());
    }

    #[test]
    fn cleanup_legacy_seeded_scripts_uses_configured_directory() {
        const CURRENT_TIME_PS1: &str = "# @raycast.schemaVersion 1\n# @raycast.title Current Time\n# @raycast.description Show the current local date and time\n# @raycast.icon clock\n# @raycast.mode inline\n# @vicinae.refreshTime 1m\n# @vicinae.keywords [\"date\", \"time\", \"clock\"]\n\nGet-Date -Format 'ddd dd MMM · HH:mm'\n";
        let root = tempfile::tempdir().unwrap();
        let paths = AppPaths::isolated(root.path());
        let scripts_dir = root.path().join("scripts");
        fs::create_dir_all(&scripts_dir).unwrap();
        fs::write(scripts_dir.join(".commandeer-seeded"), "seeded\n").unwrap();
        fs::write(scripts_dir.join("current-time.ps1"), CURRENT_TIME_PS1).unwrap();
        fs::write(scripts_dir.join("mine.ps1"), "mine\n").unwrap();
        let service = ConfigService::new(paths.clone());
        service
            .write_config(&AppConfig {
                scripts_dir: scripts_dir.to_string_lossy().replace('\\', "/"),
                ..AppConfig::default()
            })
            .unwrap();

        service.cleanup_legacy_seeded_scripts();

        assert!(!scripts_dir.join(".commandeer-seeded").exists());
        assert!(!scripts_dir.join("current-time.ps1").exists());
        assert!(scripts_dir.join("mine.ps1").exists());
    }
}
