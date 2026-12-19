//! Explicit profile selection and the production startup sequence.
//!
//! Selection order is:
//! 1. a non-empty `COMMANDEER_PROFILE_ROOT` (isolated disposable profile),
//! 2. the real Windows profile only for a release build compiled with the
//!    `production-profile` cargo feature, and
//! 3. the shared preview profile under `%TEMP%/commandeer-gpui-preview`.
//!
//! Debug builds and test harnesses treat the production feature as disabled so
//! they can never open the real profile by accident. Production startup mirrors
//! the reference Tauri startup order: legacy identifier migration, legacy
//! seeded-script cleanup, config/store load, then preference import through the
//! installer-preflight export and [`PreferenceBridge`].

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use commandeer_core::ranking::{CommandOverride, FrecencyEntry, FrecencyStore, Overrides};
use commandeer_preferences::{
    BadExportReason, BridgeError, ImportStatus, InterruptionRecovery, NATIVE_STATE_FILE,
    NativeStateError, NativeUiPreferences, PreferenceBridge, RAW_EXPORT_FILE, StaleExportReason,
    VisibilityPreferences, WINDOWS_TAURI_ORIGIN,
};
use commandeer_runtime::identity::{ProfileIdentity, namespace_key};
use commandeer_services::{AppConfig, AppPaths, ConfigService, StoreService};

use crate::theme::{self, PaletteTheme, ThemeChoices};

/// Directory name of the disposable preview profile under the temp directory.
pub const PREVIEW_PROFILE_DIR: &str = "commandeer-gpui-preview";

/// Compile-time version source. Packaging sets `COMMANDEER_RELEASE_VERSION` to
/// the resolved installer version; unset builds fall back to the crate version.
pub const APP_VERSION: &str = match option_env!("COMMANDEER_RELEASE_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

/// True only for an optimized, non-test executable compiled with the
/// `production-profile` cargo feature.
pub const PRODUCTION_PROFILE_ENABLED: bool =
    cfg!(feature = "production-profile") && !cfg!(debug_assertions) && !cfg!(test);

/// Which on-disk profile this process selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileMode {
    Isolated,
    Production,
    Preview,
}

/// Pure profile selection rule used by both path and identity selection.
pub fn mode_for(isolated_root: Option<&OsStr>, production_enabled: bool) -> ProfileMode {
    if isolated_root.is_some_and(|root| !root.is_empty()) {
        ProfileMode::Isolated
    } else if production_enabled {
        ProfileMode::Production
    } else {
        ProfileMode::Preview
    }
}

fn current_isolated_root() -> Option<PathBuf> {
    std::env::var_os("COMMANDEER_PROFILE_ROOT")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn current_mode() -> ProfileMode {
    mode_for(
        current_isolated_root().as_deref().map(Path::as_os_str),
        PRODUCTION_PROFILE_ENABLED,
    )
}

fn paths_for(
    isolated: Option<&Path>,
    production_enabled: bool,
    production_defaults: impl FnOnce() -> Result<AppPaths, String>,
) -> anyhow::Result<AppPaths> {
    match mode_for(isolated.map(Path::as_os_str), production_enabled) {
        ProfileMode::Isolated => Ok(AppPaths::isolated(
            isolated.expect("isolated mode always has an explicit root"),
        )),
        ProfileMode::Production => production_defaults().map_err(anyhow::Error::msg),
        ProfileMode::Preview => Ok(AppPaths::isolated(
            std::env::temp_dir().join(PREVIEW_PROFILE_DIR),
        )),
    }
}

/// Resolve the profile paths for this process.
pub fn paths() -> anyhow::Result<AppPaths> {
    let isolated = current_isolated_root();
    paths_for(
        isolated.as_deref(),
        PRODUCTION_PROFILE_ENABLED,
        AppPaths::windows_defaults,
    )
}

fn identity_for(paths: &AppPaths, mode: ProfileMode) -> anyhow::Result<ProfileIdentity> {
    match mode {
        ProfileMode::Production => Ok(ProfileIdentity::production()),
        ProfileMode::Preview => Ok(ProfileIdentity::preview()),
        ProfileMode::Isolated => {
            let absolute = std::path::absolute(&paths.data_dir)?;
            let spelling = absolute.to_string_lossy().to_lowercase();
            Ok(ProfileIdentity::isolated(namespace_key(&spelling))?)
        }
    }
}

/// Resolve the named-instance identity matching [`paths`].
pub fn identity(paths: &AppPaths) -> anyhow::Result<ProfileIdentity> {
    identity_for(paths, current_mode())
}

/// Safe classification/reporting of the startup preference import. It carries
/// categories and counts only, never preference contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreferenceStartupStatus {
    CleanInstall,
    Imported,
    NativeStateOnly,
    StaleExport(StaleExportReason),
    BadExport(BadExportReason),
    Failed(String),
}

impl PreferenceStartupStatus {
    /// Human-readable diagnostic safe to log (no preference values/payloads).
    pub fn describe(&self) -> String {
        match self {
            Self::CleanInstall => "clean install; default preferences are active".to_string(),
            Self::Imported => "legacy preference export imported".to_string(),
            Self::NativeStateOnly => "existing native preferences loaded".to_string(),
            Self::StaleExport(reason) => match reason {
                StaleExportReason::AlreadyImported => {
                    "export was already imported; native preferences preserved".to_string()
                }
                StaleExportReason::NativeStateNewer => {
                    "export is older than native preferences; native preferences preserved"
                        .to_string()
                }
                StaleExportReason::EqualTimestamp => {
                    "export timestamp matches native preferences; native preferences preserved"
                        .to_string()
                }
            },
            Self::BadExport(reason) => format!(
                "legacy export rejected ({}); existing preferences or defaults are active and the import will be retried on a later start",
                describe_bad_export(reason)
            ),
            Self::Failed(reason) => format!(
                "native preferences could not be loaded ({reason}); defaults are active and the import will be retried on a later start"
            ),
        }
    }
}

fn describe_bad_export(reason: &BadExportReason) -> String {
    match reason {
        BadExportReason::TooLarge {
            max_bytes,
            actual_bytes,
        } => format!("too large: {actual_bytes} bytes, limit {max_bytes}"),
        BadExportReason::Unreadable(_) => "unreadable".to_string(),
        BadExportReason::MalformedJson(_) => "not valid JSON".to_string(),
        BadExportReason::WrongFormat => "unrecognised format marker".to_string(),
        BadExportReason::UnsupportedVersion { found } => {
            format!("unsupported schema version {found}")
        }
        BadExportReason::ForeignOrigin { .. } => "origin does not match".to_string(),
        BadExportReason::InvalidField(field) => format!("invalid field {field}"),
        BadExportReason::InvalidEntries => "entries are not an object".to_string(),
    }
}

fn describe_bridge_error(error: &BridgeError) -> String {
    match error {
        BridgeError::NativeState(state) => match state {
            NativeStateError::Unreadable(_) => "native state is unreadable".to_string(),
            NativeStateError::TooLarge { .. } => "native state is too large".to_string(),
            NativeStateError::MalformedJson(_) => "native state is not valid JSON".to_string(),
            NativeStateError::WrongFormat => "native state format is not recognised".to_string(),
            NativeStateError::UnsupportedVersion { found } => {
                format!("native state version {found} is unsupported")
            }
            NativeStateError::Invalid(_) => "native state is invalid".to_string(),
        },
        BridgeError::Io { operation, .. } => {
            format!("I/O error while trying to {operation}")
        }
        BridgeError::StateTooLarge { .. } => "native state is too large".to_string(),
        BridgeError::VerificationFailed { .. } => "native state verification failed".to_string(),
        BridgeError::InterruptionUnrecoverable(_) => {
            "interrupted preference transaction cannot be recovered".to_string()
        }
        BridgeError::InvalidConfiguration(_) => "invalid preference configuration".to_string(),
    }
}

struct LoadedPreferences {
    preferences: NativeUiPreferences,
    status: PreferenceStartupStatus,
    recovery: Option<InterruptionRecovery>,
}

/// Import/load native preferences without ever failing startup. Corrupt native
/// state and exports are preserved untouched and reported by category only.
fn load_preferences(bridge: &PreferenceBridge) -> LoadedPreferences {
    match bridge.import_now() {
        Ok(outcome) => {
            let status = match outcome.status {
                ImportStatus::CleanInstall => PreferenceStartupStatus::CleanInstall,
                ImportStatus::Imported { .. } => PreferenceStartupStatus::Imported,
                ImportStatus::NativeStateOnly { .. } => PreferenceStartupStatus::NativeStateOnly,
                ImportStatus::StaleExport { reason, .. } => {
                    PreferenceStartupStatus::StaleExport(reason)
                }
                ImportStatus::BadExport(reason) => PreferenceStartupStatus::BadExport(reason),
            };
            if outcome.interruption.is_some() {
                eprintln!(
                    "Commandeer {APP_VERSION}: recovered an interrupted preference transaction"
                );
            }
            if matches!(
                status,
                PreferenceStartupStatus::BadExport(_) | PreferenceStartupStatus::Failed(_)
            ) {
                eprintln!("Commandeer {APP_VERSION}: {}", status.describe());
            }
            LoadedPreferences {
                preferences: outcome.preferences,
                status,
                recovery: outcome.interruption,
            }
        }
        Err(error) => {
            let status = PreferenceStartupStatus::Failed(describe_bridge_error(&error));
            eprintln!("Commandeer {APP_VERSION}: {}", status.describe());
            LoadedPreferences {
                preferences: NativeUiPreferences::default(),
                status,
                recovery: None,
            }
        }
    }
}

pub struct Profile {
    #[cfg_attr(not(test), allow(dead_code))]
    pub mode: ProfileMode,
    pub config: AppConfig,
    pub command_overrides: HashMap<String, commandeer_services::CommandOverride>,
    pub theme: PaletteTheme,
    #[cfg_attr(not(test), allow(dead_code))]
    pub theme_name: String,
    pub themes: ThemeChoices,
    #[cfg_attr(not(test), allow(dead_code))]
    pub frecency: FrecencyStore,
    pub game_mode: bool,
    #[cfg_attr(not(test), allow(dead_code))]
    pub visibility: VisibilityPreferences,
    #[cfg_attr(not(test), allow(dead_code))]
    pub last_command: Option<String>,
    pub suppressed: Vec<String>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub overrides: Overrides,
    #[cfg_attr(not(test), allow(dead_code))]
    pub preference_status: PreferenceStartupStatus,
    #[cfg_attr(not(test), allow(dead_code))]
    pub preference_recovery: Option<InterruptionRecovery>,
}

impl Profile {
    pub fn load(paths: AppPaths) -> anyhow::Result<Self> {
        Self::load_with_mode(paths, current_mode())
    }

    /// Load with an explicit mode/path pair (used by startup tests with
    /// synthetic temporary profiles).
    pub fn load_with_mode(paths: AppPaths, mode: ProfileMode) -> anyhow::Result<Self> {
        // 1. Legacy identifier migration + retired starter-script cleanup run
        // exactly once here, before config, databases or keys are opened.
        if let Err(error) = crate::residents::migrate(&paths) {
            eprintln!(
                "Commandeer {APP_VERSION}: legacy profile migration could not complete: {error}"
            );
        }

        // 2. Config and store load. Missing/invalid files fall back to usable
        // defaults without overwriting existing user files.
        let config_service = ConfigService::new(paths.clone());
        let config = config_service.load_config();
        let store = StoreService::new(paths.clone());
        let themes = theme::choices(store.read_themes().unwrap_or_default());
        let theme = theme::resolve(config.theme.as_deref(), &themes);
        let theme_name = theme::current_name(config.theme.as_deref()).to_owned();
        let command_overrides = store.read_overrides().unwrap_or_default();
        let overrides = command_overrides
            .iter()
            .map(|(id, row)| {
                (
                    id.clone(),
                    CommandOverride {
                        alias: row.alias.clone(),
                        pinned: row.pinned.unwrap_or(false),
                        hotkey: row.hotkey.clone(),
                        show_at_root: row.show_at_root,
                    },
                )
            })
            .collect();

        // 3. Preference import through the preflight export and bridge. A
        // failed import/load leaves source files untouched, uses defaults or
        // the preserved native state, and retries on the next start. The
        // engine's PreferenceBackend is the only post-startup writer.
        let bridge = PreferenceBridge::new(
            paths.data_dir.join(NATIVE_STATE_FILE),
            paths.data_dir.join(RAW_EXPORT_FILE),
            WINDOWS_TAURI_ORIGIN,
        );
        let LoadedPreferences {
            preferences,
            status,
            recovery,
        } = load_preferences(&bridge);
        let NativeUiPreferences {
            game_mode,
            visibility,
            frecency,
            last_command,
            suppressed_confirmations,
        } = preferences;
        let frecency =
            FrecencyStore::from_entries(frecency.into_entries().into_iter().map(|(id, entry)| {
                (
                    id,
                    FrecencyEntry {
                        visit_count: entry.visit_count,
                        last_visited_at: entry.last_visited_at,
                    },
                )
            }));
        Ok(Self {
            mode,
            config,
            command_overrides,
            theme,
            theme_name,
            themes,
            frecency,
            game_mode,
            visibility,
            last_command,
            suppressed: suppressed_confirmations,
            overrides,

            preference_status: status,
            preference_recovery: recovery,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;

    use commandeer_preferences::RawTauriExport;

    use super::*;

    const CURRENT_TIME_PS1: &str = "# @raycast.schemaVersion 1\n# @raycast.title Current Time\n# @raycast.description Show the current local date and time\n# @raycast.icon clock\n# @raycast.mode inline\n# @vicinae.refreshTime 1m\n# @vicinae.keywords [\"date\", \"time\", \"clock\"]\n\nGet-Date -Format 'ddd dd MMM · HH:mm'\n";

    fn write_export(paths: &AppPaths, exported_at_ms: u64, last: &str, game_mode: &str) {
        fs::create_dir_all(&paths.data_dir).unwrap();
        let entries = BTreeMap::from([
            ("commandeer:last".to_string(), last.to_string()),
            ("commandeer:gamemode".to_string(), game_mode.to_string()),
            (
                "commandeer:claude-usage-visible".to_string(),
                "true".to_string(),
            ),
            (
                "commandeer:confirm-suppressed".to_string(),
                "[\"delete-note\"]".to_string(),
            ),
            (
                "commandeer:frecency".to_string(),
                "{\"builtin:calculator\":{\"visitCount\":2,\"lastVisitedAt\":1000}}".to_string(),
            ),
        ]);
        let bytes = RawTauriExport::new(WINDOWS_TAURI_ORIGIN, exported_at_ms, entries)
            .to_json_bytes()
            .unwrap();
        fs::write(paths.data_dir.join(RAW_EXPORT_FILE), bytes).unwrap();
    }

    #[test]
    fn explicit_profile_selection_order_and_safe_test_defaults() {
        assert_eq!(
            mode_for(Some(OsStr::new("C:/fixture")), true),
            ProfileMode::Isolated
        );
        assert_eq!(
            mode_for(Some(OsStr::new("C:/fixture")), false),
            ProfileMode::Isolated
        );
        assert_eq!(mode_for(None, true), ProfileMode::Production);
        assert_eq!(mode_for(None, false), ProfileMode::Preview);
        assert_eq!(
            mode_for(Some(OsStr::new("")), true),
            ProfileMode::Production
        );
        assert!(
            !std::hint::black_box(PRODUCTION_PROFILE_ENABLED),
            "debug/test builds must never select the production profile"
        );
    }

    #[test]
    fn paths_selection_never_resolves_production_defaults_for_preview_or_isolated() {
        let synthetic_production = AppPaths::new(
            "C:/synthetic/roaming/dev.commandeer",
            "C:/synthetic/local/dev.commandeer",
            "C:/synthetic/home",
        );
        let preview = paths_for(None, false, || {
            panic!("production defaults must not be resolved")
        })
        .unwrap();
        assert!(
            preview.data_dir.ends_with(
                Path::new(PREVIEW_PROFILE_DIR)
                    .join("roaming")
                    .join("dev.commandeer")
            )
        );

        let isolated = paths_for(Some(Path::new("C:/synthetic/isolated")), true, || {
            panic!("production defaults must not be resolved")
        })
        .unwrap();
        assert_eq!(
            isolated,
            AppPaths::isolated(Path::new("C:/synthetic/isolated"))
        );

        let production = paths_for(None, true, || Ok(synthetic_production.clone())).unwrap();
        assert_eq!(production, synthetic_production);
    }

    #[test]
    fn identity_selection_matches_profile_mode() {
        let paths = AppPaths::isolated("C:/synthetic/identity");
        let production = identity_for(&paths, ProfileMode::Production).unwrap();
        assert!(production.is_production());
        assert!(
            identity_for(&paths, ProfileMode::Preview)
                .unwrap()
                .is_preview()
        );
        let isolated = identity_for(&paths, ProfileMode::Isolated).unwrap();
        assert!(isolated.object_namespace().starts_with("isolated-"));
    }

    #[test]
    fn startup_runs_migration_cleanup_store_load_then_preference_import() {
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths::isolated(temp.path());
        let legacy_data = paths.legacy_data_dir().unwrap();
        fs::create_dir_all(&legacy_data).unwrap();
        fs::create_dir_all(legacy_data.join("themes")).unwrap();

        let scripts_dir = temp.path().join("scripts");
        fs::create_dir_all(&scripts_dir).unwrap();
        fs::write(scripts_dir.join(".commandeer-seeded"), "seeded\n").unwrap();
        fs::write(scripts_dir.join("current-time.ps1"), CURRENT_TIME_PS1).unwrap();
        let scripts_dir = scripts_dir.to_string_lossy().replace('\\', "/");
        fs::write(
            legacy_data.join("config.json"),
            format!(
                r#"{{"scripts_dir":"{scripts_dir}","theme":"Light","ui_style":"Onix","future_key":42}}"#
            ),
        )
        .unwrap();
        fs::write(
            legacy_data.join("themes").join("fixture.json"),
            r##"{"name":"Fixture Custom","variables":{"--accent":"#123456"}}"##,
        )
        .unwrap();
        fs::write(
            legacy_data.join("overrides.json"),
            r#"{"builtin:settings":{"alias":"prefs","show_at_root":true}}"#,
        )
        .unwrap();
        write_export(&paths, 1000, "builtin:calculator", "true");

        let profile = Profile::load_with_mode(paths.clone(), ProfileMode::Production).unwrap();
        assert_eq!(profile.mode, ProfileMode::Production);
        assert_eq!(profile.preference_status, PreferenceStartupStatus::Imported);
        assert!(profile.game_mode);
        assert!(profile.visibility.claude_usage);
        assert!(profile.visibility.web_search);
        assert!(profile.visibility.system_stats);
        assert_eq!(profile.last_command.as_deref(), Some("builtin:calculator"));
        assert_eq!(profile.suppressed, vec!["delete-note".to_string()]);
        assert_eq!(profile.frecency.entries().len(), 1);
        assert_eq!(profile.theme_name, "Light");
        assert!(
            profile
                .themes
                .iter()
                .any(|(name, _)| name == "Fixture Custom")
        );
        let override_row = profile.overrides.get("builtin:settings").unwrap();
        assert_eq!(override_row.alias.as_deref(), Some("prefs"));
        assert!(override_row.show_at_root.unwrap_or(false));

        // Migration ran before config cleanup: the copied config pointed at the
        // scripts directory and pristine starter removal happened.
        assert!(paths.migration_marker_path().exists());
        assert!(legacy_data.join("config.json").exists());
        assert!(!scripts_dir.contains('\\'));
        let scripts_path = temp.path().join("scripts");
        assert!(!scripts_path.join(".commandeer-seeded").exists());
        assert!(!scripts_path.join("current-time.ps1").exists());
        assert!(paths.data_dir.join(NATIVE_STATE_FILE).exists());
    }

    #[test]
    fn startup_bad_export_starts_defaults_preserves_source_and_retries_later() {
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths::isolated(temp.path());
        fs::create_dir_all(&paths.data_dir).unwrap();
        let bad_export = b"{not valid json";
        fs::write(paths.data_dir.join(RAW_EXPORT_FILE), bad_export).unwrap();

        let first = Profile::load_with_mode(paths.clone(), ProfileMode::Production).unwrap();
        assert!(matches!(
            first.preference_status,
            PreferenceStartupStatus::BadExport(BadExportReason::MalformedJson(_))
        ));
        assert!(!first.game_mode);
        assert!(first.last_command.is_none());
        assert_eq!(
            fs::read(paths.data_dir.join(RAW_EXPORT_FILE)).unwrap(),
            bad_export
        );
        assert!(!paths.data_dir.join(NATIVE_STATE_FILE).exists());
        drop(first);

        write_export(&paths, 2000, "builtin:calculator", "true");
        let second = Profile::load_with_mode(paths.clone(), ProfileMode::Production).unwrap();
        assert_eq!(second.preference_status, PreferenceStartupStatus::Imported);
        assert!(second.game_mode);
        assert_eq!(second.last_command.as_deref(), Some("builtin:calculator"));
        assert!(paths.data_dir.join(NATIVE_STATE_FILE).exists());
    }

    #[test]
    fn startup_stale_export_never_overwrites_newer_native_state() {
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths::isolated(temp.path());
        let bridge = PreferenceBridge::new(
            paths.data_dir.join(NATIVE_STATE_FILE),
            paths.data_dir.join(RAW_EXPORT_FILE),
            WINDOWS_TAURI_ORIGIN,
        );
        write_export(&paths, 1000, "old-export", "false");
        write_export(&paths, 5000, "newer-native", "true");
        bridge.import_now().unwrap();
        let state_before = fs::read(paths.data_dir.join(NATIVE_STATE_FILE)).unwrap();

        write_export(&paths, 4000, "stale-export", "false");
        let export_before = fs::read(paths.data_dir.join(RAW_EXPORT_FILE)).unwrap();

        let profile = Profile::load_with_mode(paths.clone(), ProfileMode::Production).unwrap();
        assert_eq!(
            profile.preference_status,
            PreferenceStartupStatus::StaleExport(StaleExportReason::NativeStateNewer)
        );
        assert!(profile.game_mode);
        assert_eq!(profile.last_command.as_deref(), Some("newer-native"));
        assert_eq!(
            fs::read(paths.data_dir.join(NATIVE_STATE_FILE)).unwrap(),
            state_before
        );
        assert_eq!(
            fs::read(paths.data_dir.join(RAW_EXPORT_FILE)).unwrap(),
            export_before
        );
    }

    #[test]
    fn startup_recovers_interrupted_import_before_serving_preferences() {
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths::isolated(temp.path());
        write_export(&paths, 1000, "builtin:calculator", "true");
        let journal = serde_json::json!({
            "format": "commandeer.preference-transaction",
            "version": 1,
            "kind": "import",
            "targetStateFingerprint": "deadbeefdeadbeef",
            "exportFingerprint": null,
            "startedAtMs": 900,
            "hadPreviousState": false
        });
        fs::write(
            paths
                .data_dir
                .join(format!("{NATIVE_STATE_FILE}.journal.json")),
            serde_json::to_vec(&journal).unwrap(),
        )
        .unwrap();

        let profile = Profile::load_with_mode(paths.clone(), ProfileMode::Production).unwrap();
        assert_eq!(
            profile.preference_recovery,
            Some(InterruptionRecovery::RolledBackUncommittedWrite {
                kind: Some(commandeer_preferences::JournalKind::Import)
            })
        );
        assert_eq!(profile.preference_status, PreferenceStartupStatus::Imported);
        assert!(profile.game_mode);
        assert_eq!(profile.last_command.as_deref(), Some("builtin:calculator"));
        assert!(
            !paths
                .data_dir
                .join(format!("{NATIVE_STATE_FILE}.journal.json"))
                .exists()
        );
    }

    #[test]
    fn startup_corrupt_native_state_uses_defaults_without_overwriting_source() {
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths::isolated(temp.path());
        write_export(&paths, 1000, "builtin:calculator", "true");
        let corrupt_state = b"{not valid native state";
        fs::write(paths.data_dir.join(NATIVE_STATE_FILE), corrupt_state).unwrap();
        let export_before = fs::read(paths.data_dir.join(RAW_EXPORT_FILE)).unwrap();

        let profile = Profile::load_with_mode(paths.clone(), ProfileMode::Production).unwrap();
        assert!(matches!(
            profile.preference_status,
            PreferenceStartupStatus::Failed(_)
        ));
        assert!(!profile.game_mode);
        assert!(profile.last_command.is_none());
        assert_eq!(
            fs::read(paths.data_dir.join(NATIVE_STATE_FILE)).unwrap(),
            corrupt_state
        );
        assert_eq!(
            fs::read(paths.data_dir.join(RAW_EXPORT_FILE)).unwrap(),
            export_before
        );
    }

    #[test]
    fn profile_exposes_config_and_store_overrides_without_persisting_writes() {
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths::isolated(temp.path());
        fs::create_dir_all(&paths.data_dir).unwrap();
        fs::write(
            paths.config_path(),
            r#"{"scripts_dir":"C:/fixture/scripts","theme":"Light","transparency":0.25,"palette_scale":1.25,"ui_style":"Onix"}"#,
        )
        .unwrap();
        fs::write(
            paths.data_dir.join("overrides.json"),
            r#"{"builtin:settings":{"hotkey":"Ctrl+Alt+P"}}"#,
        )
        .unwrap();
        let profile = Profile::load_with_mode(paths.clone(), ProfileMode::Production).unwrap();
        assert_eq!(profile.config.theme.as_deref(), Some("Light"));
        assert_eq!(profile.config.transparency, Some(0.25));
        assert_eq!(profile.config.palette_scale, Some(1.25));
        assert_eq!(profile.config.ui_style.as_deref(), Some("Onix"));
        assert_eq!(
            profile.command_overrides["builtin:settings"]
                .hotkey
                .as_deref(),
            Some("Ctrl+Alt+P")
        );
        assert!(!paths.data_dir.join(NATIVE_STATE_FILE).exists());
    }

    #[test]
    fn startup_report_never_exposes_preference_contents() {
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths::isolated(temp.path());
        fs::create_dir_all(&paths.data_dir).unwrap();
        let secret = "synthetic-secret-preference-value";
        let export = format!(
            r#"{{"format":"wrong","secret":"{secret}","entries":{{"commandeer:last":"{secret}"}}}}"#
        );
        fs::write(paths.data_dir.join(RAW_EXPORT_FILE), export).unwrap();
        let profile = Profile::load_with_mode(paths.clone(), ProfileMode::Production).unwrap();
        let description = profile.preference_status.describe();
        assert!(!description.contains(secret));
        assert!(matches!(
            profile.preference_status,
            PreferenceStartupStatus::BadExport(BadExportReason::WrongFormat)
        ));
    }
}
