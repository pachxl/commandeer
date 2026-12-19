use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use commandeer_preferences::{
    BadExportReason, BridgeError, EXPORT_FORMAT, ImportStatus, ImportWarning, MAX_EXPORT_BYTES,
    MAX_FRECENCY_ENTRIES, NativeStateError, PreferenceBridge, PreflightStatus, RawTauriExport,
    SCHEMA_VERSION, StaleExportReason, export_fingerprint, verify_export_bytes,
};
use serde_json::{Value, json};

const ORIGIN: &str = "http://tauri.localhost";

struct Profile {
    _dir: tempfile::TempDir,
    root: PathBuf,
    state_path: PathBuf,
    export_path: PathBuf,
    bridge: PreferenceBridge,
}

impl Profile {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let state_path = root.join("profile").join("ui-preferences.json");
        let export_path = root.join("profile").join("tauri-export.json");
        let bridge = PreferenceBridge::new(&state_path, &export_path, ORIGIN);
        Self {
            _dir: dir,
            root,
            state_path,
            export_path,
            bridge,
        }
    }

    fn write_export_value(&self, exported_at_ms: u64, entries: Value) {
        fs::create_dir_all(self.export_path.parent().unwrap()).unwrap();
        let envelope = json!({
            "format": EXPORT_FORMAT,
            "version": SCHEMA_VERSION,
            "origin": ORIGIN,
            "exportedAtMs": exported_at_ms,
            "entries": entries,
        });
        fs::write(
            &self.export_path,
            serde_json::to_vec_pretty(&envelope).unwrap(),
        )
        .unwrap();
    }

    fn write_raw_export(&self, bytes: &[u8]) {
        fs::create_dir_all(self.export_path.parent().unwrap()).unwrap();
        fs::write(&self.export_path, bytes).unwrap();
    }

    fn full_export_entries(&self) -> Value {
        let frecency = json!({
            "current": {"visitCount": 4, "lastVisitedAt": 100},
            "legacy": {"weight": 2.6, "last": 200},
            "legacy-zero": {"weight": 0, "last": 300},
            "partial": {"visitCount": 9},
            "invalid": {"visitCount": "x", "lastVisitedAt": 5}
        });
        json!({
            "commandeer:gamemode": "true",
            "commandeer:claude-usage-visible": "true",
            "commandeer:codex-usage-visible": "false",
            "commandeer:antigravity-usage-visible": "true",
            "commandeer:web-search-visible": "false",
            "commandeer:system-stats-visible": "false",
            "commandeer:frecency": serde_json::to_string(&frecency).unwrap(),
            "commandeer:last": "builtin:calculator",
            "commandeer:confirm-suppressed": "[\"delete-note\",\"delete-quicklink\",\"delete-everything\",7,\"delete-note\"]",
            "commandeer:scripts": "[{\"path\":\"C:/synthetic/private.ps1\"}]",
            "commandeer:codex-usage": "{\"access_token\":\"secret-token-value\"}",
            "commandeer:claude-poll-state-v2": "{}",
            "unrelated": {"nested": 1}
        })
    }

    fn state_bytes(&self) -> Vec<u8> {
        fs::read(&self.state_path).unwrap()
    }
}

fn assert_defaults(preferences: &commandeer_preferences::NativeUiPreferences) {
    assert!(!preferences.game_mode);
    assert!(!preferences.visibility.claude_usage);
    assert!(!preferences.visibility.codex_usage);
    assert!(!preferences.visibility.antigravity_usage);
    assert!(preferences.visibility.web_search);
    assert!(preferences.visibility.system_stats);
    assert!(preferences.frecency.is_empty());
    assert_eq!(preferences.last_command, None);
    assert!(preferences.suppressed_confirmations.is_empty());
}

#[test]
fn clean_install_is_distinct_and_does_not_create_a_state_file() {
    let profile = Profile::new();
    let report = profile.bridge.preflight_at(1000);
    assert_eq!(report.status, PreflightStatus::CleanInstall);
    assert!(report.is_clean_install());
    assert!(!report.is_import_ready());

    let outcome = profile.bridge.import(1000).unwrap();
    assert_eq!(outcome.status, ImportStatus::CleanInstall);
    assert_eq!(outcome.updated_at_ms, None);
    assert_eq!(outcome.import, None);
    assert_eq!(outcome.interruption, None);
    assert_defaults(&outcome.preferences);
    assert!(!profile.state_path.exists());
    assert!(!profile.bridge.journal_path().exists());
    assert!(!profile.bridge.backup_path().exists());
}

#[test]
fn imports_allowlisted_preferences_ignores_untrusted_data_and_is_idempotent() {
    let profile = Profile::new();
    profile.write_export_value(1000, profile.full_export_entries());

    let report = profile.bridge.preflight_at(2000);
    let PreflightStatus::ImportReady {
        export_fingerprint: preflight_fp,
        exported_at_ms,
        native_state_present,
        warnings,
        ignored_entries,
    } = report.status
    else {
        panic!("expected ImportReady, got {report:?}");
    };
    assert_eq!(exported_at_ms, 1000);
    assert!(!native_state_present);
    assert_eq!(ignored_entries, 4);
    assert_eq!(
        warnings,
        vec![
            ImportWarning::InvalidFrecencyEntry {
                id: "partial".into()
            },
            ImportWarning::InvalidFrecencyEntry {
                id: "invalid".into()
            },
            ImportWarning::UnknownConfirmationKey {
                key: "delete-everything".into()
            },
            ImportWarning::InvalidConfirmationItem,
        ]
    );

    let outcome = profile.bridge.import(2000).unwrap();
    let ImportStatus::Imported { report } = outcome.status else {
        panic!("expected Imported, got {outcome:?}");
    };
    assert_eq!(report.export_fingerprint, preflight_fp);
    assert_eq!(report.exported_at_ms, 1000);
    assert_eq!(report.imported_at_ms, 2000);
    assert_eq!(report.native_updated_at_ms, 2000);
    assert!(!report.previous_state_replaced);
    assert_eq!(outcome.updated_at_ms, Some(2000));
    assert_eq!(outcome.ignored_entries, 4);
    assert_eq!(outcome.warnings.len(), 4);
    assert_eq!(outcome.interruption, None);

    let preferences = &outcome.preferences;
    assert!(preferences.game_mode);
    assert!(preferences.visibility.claude_usage);
    assert!(!preferences.visibility.codex_usage);
    assert!(preferences.visibility.antigravity_usage);
    assert!(!preferences.visibility.web_search);
    assert!(!preferences.visibility.system_stats);
    assert_eq!(
        preferences.last_command.as_deref(),
        Some("builtin:calculator")
    );
    assert_eq!(
        preferences.suppressed_confirmations,
        vec!["delete-note".to_string(), "delete-quicklink".to_string()]
    );
    assert!(!preferences.is_confirmation_suppressed("delete-everything"));
    assert!(preferences.is_confirmation_suppressed("delete-note"));

    assert_eq!(preferences.frecency.len(), 3);
    let ids: Vec<&str> = preferences
        .frecency
        .entries()
        .iter()
        .map(|(id, _)| id.as_str())
        .collect();
    assert_eq!(ids, vec!["current", "legacy", "legacy-zero"]);
    let current = preferences.frecency.get("current").unwrap();
    assert_eq!(current.visit_count, 4.0);
    assert_eq!(current.last_visited_at, 100.0);
    let legacy = preferences.frecency.get("legacy").unwrap();
    assert_eq!(legacy.visit_count, 3.0);
    assert_eq!(legacy.last_visited_at, 200.0);
    assert_eq!(
        preferences.frecency.get("legacy-zero").unwrap().visit_count,
        1.0
    );
    assert_eq!(preferences.frecency.get("partial"), None);
    assert_eq!(preferences.frecency.get("invalid"), None);

    let provenance = outcome.import.clone().unwrap();
    assert_eq!(provenance.export_fingerprint, preflight_fp);
    assert_eq!(provenance.exported_at_ms, 1000);
    assert_eq!(provenance.imported_at_ms, 2000);
    assert_eq!(provenance.origin, ORIGIN);

    // State file is versioned and contains no untrusted strings.
    let raw_text = fs::read_to_string(&profile.state_path).unwrap();
    let raw: Value = serde_json::from_str(&raw_text).unwrap();
    assert_eq!(raw["format"], "commandeer.native-preference-state");
    assert_eq!(raw["version"], 1);
    assert_eq!(raw["updatedAtMs"], 2000);
    assert!(raw["import"].is_object());
    for forbidden in [
        "secret-token-value",
        "private.ps1",
        "commandeer:scripts",
        "unrelated",
    ] {
        assert!(!raw_text.contains(forbidden), "state leaked {forbidden}");
    }
    assert!(!profile.bridge.journal_path().exists());
    assert!(!profile.bridge.backup_path().exists());

    // Repeating the import is a byte-for-byte no-op.
    let state_before = profile.state_bytes();
    let repeat = profile.bridge.import(3000).unwrap();
    assert_eq!(
        repeat.status,
        ImportStatus::StaleExport {
            reason: StaleExportReason::AlreadyImported,
            native_updated_at_ms: 2000,
            export_exported_at_ms: 1000,
        }
    );
    assert_eq!(repeat.updated_at_ms, Some(2000));
    assert_eq!(repeat.preferences, outcome.preferences);
    assert_eq!(repeat.interruption, None);
    assert_eq!(profile.state_bytes(), state_before);
}

#[test]
fn frecency_limit_keeps_best_entries_and_stays_within_200() {
    let profile = Profile::new();
    let now = 10_000.0_f64;
    let mut frecency = serde_json::Map::new();
    for i in 0..200u32 {
        frecency.insert(
            format!("strong-{i:03}"),
            json!({"visitCount": 100, "lastVisitedAt": now}),
        );
    }
    for i in 0..4u32 {
        // Interleave weak entries near the start to verify insertion order of
        // survivors rather than stable-filter side effects.
        frecency.insert(format!("weak-{i}"), json!({"weight": 0.5, "last": 0}));
    }
    let entries = json!({
        "commandeer:frecency": serde_json::to_string(&Value::Object(frecency)).unwrap()
    });
    profile.write_export_value(5000, entries);

    let outcome = profile.bridge.import(now as u64).unwrap();
    assert!(matches!(outcome.status, ImportStatus::Imported { .. }));
    assert_eq!(outcome.preferences.frecency.len(), MAX_FRECENCY_ENTRIES);
    for i in 0..4u32 {
        assert!(
            outcome
                .preferences
                .frecency
                .get(&format!("weak-{i}"))
                .is_none()
        );
    }
    assert!(outcome.preferences.frecency.get("strong-000").is_some());
    assert!(outcome.preferences.frecency.get("strong-199").is_some());
    let persisted: Value = serde_json::from_slice(&profile.state_bytes()).unwrap();
    assert_eq!(
        persisted["preferences"]["frecency"]
            .as_object()
            .unwrap()
            .len(),
        200
    );
}

#[test]
fn stale_exports_never_overwrite_newer_native_state_but_newer_export_applies() {
    let profile = Profile::new();
    let entries = |last: &str| {
        json!({
            "commandeer:last": last,
            "commandeer:gamemode": "true"
        })
    };
    profile.write_export_value(1000, entries("first"));
    let first = profile.bridge.import(5000).unwrap();
    assert!(matches!(first.status, ImportStatus::Imported { .. }));
    assert_eq!(first.updated_at_ms, Some(5000));

    // Older export with different contents.
    profile.write_export_value(4000, entries("older"));
    assert_eq!(
        profile.bridge.preflight_at(5500).status,
        PreflightStatus::StaleExport {
            reason: StaleExportReason::NativeStateNewer,
            native_updated_at_ms: 5000,
            export_exported_at_ms: 4000,
            export_fingerprint: export_fingerprint(&fs::read(&profile.export_path).unwrap()),
        }
    );
    let state_before = profile.state_bytes();
    let stale = profile.bridge.import(5500).unwrap();
    assert_eq!(
        stale.status,
        ImportStatus::StaleExport {
            reason: StaleExportReason::NativeStateNewer,
            native_updated_at_ms: 5000,
            export_exported_at_ms: 4000,
        }
    );
    assert_eq!(stale.preferences.last_command.as_deref(), Some("first"));
    assert_eq!(profile.state_bytes(), state_before);

    // Equal timestamp is also stale, not a replacement.
    profile.write_export_value(5000, entries("equal"));
    let equal = profile.bridge.import(5500).unwrap();
    assert_eq!(
        equal.status,
        ImportStatus::StaleExport {
            reason: StaleExportReason::EqualTimestamp,
            native_updated_at_ms: 5000,
            export_exported_at_ms: 5000,
        }
    );
    assert_eq!(equal.preferences.last_command.as_deref(), Some("first"));
    assert_eq!(profile.state_bytes(), state_before);

    // A strictly newer export is applied and the old state is backed up.
    profile.write_export_value(6000, entries("newer"));
    let newer = profile.bridge.import(5500).unwrap();
    let ImportStatus::Imported { report } = newer.status else {
        panic!("expected Imported, got {newer:?}");
    };
    assert!(report.previous_state_replaced);
    assert_eq!(report.native_updated_at_ms, 6000);
    assert_eq!(newer.updated_at_ms, Some(6000));
    assert_eq!(newer.preferences.last_command.as_deref(), Some("newer"));
    assert_eq!(newer.import.as_ref().unwrap().imported_at_ms, 5500);
    assert_eq!(
        newer.import.as_ref().unwrap().export_fingerprint,
        report.export_fingerprint
    );
    assert_eq!(
        fs::read(profile.bridge.backup_path()).unwrap(),
        state_before
    );
    assert!(!profile.bridge.journal_path().exists());

    let repeated = profile.bridge.import(7000).unwrap();
    assert_eq!(
        repeated.status,
        ImportStatus::StaleExport {
            reason: StaleExportReason::AlreadyImported,
            native_updated_at_ms: 6000,
            export_exported_at_ms: 6000,
        }
    );
}

#[test]
fn bad_exports_are_classified_and_never_modify_valid_native_state() {
    let profile = Profile::new();
    profile.write_export_value(
        1000,
        json!({"commandeer:gamemode": "true", "commandeer:last": "kept"}),
    );
    let original = profile.bridge.import(2000).unwrap();
    let state_before = profile.state_bytes();

    let check = |bytes: &[u8], expected: BadExportReason| {
        profile.write_raw_export(bytes);
        assert_eq!(
            profile.bridge.preflight_at(3000).status,
            PreflightStatus::BadExport(expected.clone())
        );
        let outcome = profile.bridge.import(3000).unwrap();
        assert_eq!(outcome.status, ImportStatus::BadExport(expected));
        assert_eq!(outcome.preferences, original.preferences);
        assert_eq!(outcome.updated_at_ms, Some(2000));
        assert_eq!(profile.state_bytes(), state_before);
        assert!(!profile.bridge.journal_path().exists());
    };
    let check_parse_error = |bytes: &[u8]| {
        profile.write_raw_export(bytes);
        assert!(matches!(
            profile.bridge.preflight_at(3000).status,
            PreflightStatus::BadExport(BadExportReason::MalformedJson(_))
        ));
        let outcome = profile.bridge.import(3000).unwrap();
        assert!(matches!(
            outcome.status,
            ImportStatus::BadExport(BadExportReason::MalformedJson(_))
        ));
        assert_eq!(outcome.preferences, original.preferences);
        assert_eq!(profile.state_bytes(), state_before);
    };

    check_parse_error(b"{not json");
    check_parse_error(b"[]");

    let envelope =
        |format: &str, version: Value, origin: Value, exported: Value, entries: Value| {
            serde_json::to_vec(&json!({
                "format": format,
                "version": version,
                "origin": origin,
                "exportedAtMs": exported,
                "entries": entries,
            }))
            .unwrap()
        };
    check(
        &envelope("other.format", json!(1), json!(ORIGIN), json!(1), json!({})),
        BadExportReason::WrongFormat,
    );
    check(
        &envelope(EXPORT_FORMAT, json!(2), json!(ORIGIN), json!(1), json!({})),
        BadExportReason::UnsupportedVersion { found: 2 },
    );
    check(
        &envelope(
            EXPORT_FORMAT,
            json!("1"),
            json!(ORIGIN),
            json!(1),
            json!({}),
        ),
        BadExportReason::InvalidField("version"),
    );
    check(
        &envelope(
            EXPORT_FORMAT,
            json!(1),
            json!("https://evil.example"),
            json!(1),
            json!({}),
        ),
        BadExportReason::ForeignOrigin {
            expected: ORIGIN.to_string(),
            found: "https://evil.example".to_string(),
        },
    );
    check(
        &envelope(EXPORT_FORMAT, json!(1), Value::Null, json!(1), json!({})),
        BadExportReason::InvalidField("origin"),
    );
    check(
        &envelope(
            EXPORT_FORMAT,
            json!(1),
            json!(ORIGIN),
            Value::Null,
            json!({}),
        ),
        BadExportReason::InvalidField("exportedAtMs"),
    );
    check(
        &envelope(EXPORT_FORMAT, json!(1), json!(ORIGIN), json!(1), json!([])),
        BadExportReason::InvalidEntries,
    );

    // Oversized export.
    let mut huge = vec![b' '; MAX_EXPORT_BYTES + 1];
    huge[0] = b'{';
    profile.write_raw_export(&huge);
    assert_eq!(
        profile.bridge.preflight_at(3000).status,
        PreflightStatus::BadExport(BadExportReason::TooLarge {
            max_bytes: MAX_EXPORT_BYTES,
            actual_bytes: (MAX_EXPORT_BYTES + 1) as u64,
        })
    );

    // An unreadable path (a directory at the export path) is a bad export.
    fs::remove_file(&profile.export_path).unwrap();
    fs::create_dir(&profile.export_path).unwrap();
    assert!(matches!(
        profile.bridge.preflight_at(3000).status,
        PreflightStatus::BadExport(BadExportReason::Unreadable(_))
    ));
}

#[test]
fn bad_export_on_fresh_profile_is_not_reported_as_clean_install() {
    let profile = Profile::new();
    profile.write_raw_export(b"{corrupt");
    assert!(matches!(
        profile.bridge.preflight_at(1000).status,
        PreflightStatus::BadExport(BadExportReason::MalformedJson(_))
    ));
    let outcome = profile.bridge.import(1000).unwrap();
    assert!(matches!(outcome.status, ImportStatus::BadExport(_)));
    assert_eq!(outcome.updated_at_ms, None);
    assert_defaults(&outcome.preferences);
    assert!(!profile.state_path.exists());
}

#[test]
fn corrupt_or_unsupported_native_state_is_never_treated_as_clean_or_overwritten() {
    let profile = Profile::new();
    fs::create_dir_all(profile.state_path.parent().unwrap()).unwrap();
    let corrupt = b"{not valid native state";
    fs::write(&profile.state_path, corrupt).unwrap();
    profile.write_export_value(1000, json!({"commandeer:gamemode": "true"}));

    let report = profile.bridge.preflight_at(2000);
    assert!(matches!(
        report.status,
        PreflightStatus::NativeStateError(NativeStateError::MalformedJson(_))
    ));
    let error = profile.bridge.import(2000).unwrap_err();
    assert!(matches!(
        error,
        BridgeError::NativeState(NativeStateError::MalformedJson(_))
    ));
    assert_eq!(fs::read(&profile.state_path).unwrap(), corrupt);
    assert!(!profile.bridge.journal_path().exists());

    let future = br#"{"format":"commandeer.native-preference-state","version":9,"updatedAtMs":1,"preferences":{}}"#;
    fs::write(&profile.state_path, future).unwrap();
    assert_eq!(
        profile.bridge.preflight_at(2000).status,
        PreflightStatus::NativeStateError(NativeStateError::UnsupportedVersion { found: 9 })
    );
    assert_eq!(
        profile.bridge.import(2000).unwrap_err(),
        BridgeError::NativeState(NativeStateError::UnsupportedVersion { found: 9 })
    );
    assert_eq!(fs::read(&profile.state_path).unwrap(), future);

    let oversized = vec![b' '; MAX_EXPORT_BYTES + 1];
    fs::write(&profile.state_path, oversized).unwrap();
    assert!(matches!(
        profile.bridge.preflight_at(2000).status,
        PreflightStatus::NativeStateError(NativeStateError::TooLarge { .. })
    ));
}

#[test]
fn corrupt_confirmation_values_never_enable_suppression() {
    let profile = Profile::new();
    profile.write_export_value(1000, json!({"commandeer:confirm-suppressed": "{not json"}));
    let outcome = profile.bridge.import(2000).unwrap();
    assert!(matches!(outcome.status, ImportStatus::Imported { .. }));
    assert!(outcome.preferences.suppressed_confirmations.is_empty());
    assert!(
        !outcome
            .preferences
            .is_confirmation_suppressed("delete-note")
    );
    assert!(outcome.warnings.iter().any(|warning| matches!(
        warning,
        ImportWarning::MalformedEntry { key } if key == "commandeer:confirm-suppressed"
    )));

    let raw = br#"{
      "format":"commandeer.native-preference-state",
      "version":1,
      "updatedAtMs":5,
      "preferences": {
        "suppressedConfirmations": ["delete-note", "made-up-key", "delete-note"]
      }
    }"#;
    let parsed = commandeer_preferences::parse_native_state_bytes(raw, 10).unwrap();
    assert_eq!(
        parsed.preferences.suppressed_confirmations,
        vec!["delete-note".to_string()]
    );
    assert!(!parsed.preferences.is_confirmation_suppressed("made-up-key"));

    let non_string = br#"{
      "format":"commandeer.native-preference-state",
      "version":1,
      "updatedAtMs":5,
      "preferences": {"suppressedConfirmations": ["delete-note", 42]}
    }"#;
    assert!(matches!(
        commandeer_preferences::parse_native_state_bytes(non_string, 10),
        Err(NativeStateError::Invalid(_))
    ));
}

#[test]
fn oversized_and_invalid_values_are_dropped_by_limits() {
    let profile = Profile::new();
    let long_last = "x".repeat(1025);
    let long_frecency_id = "f".repeat(1025);
    let frecency = json!({
        "ok": {"visitCount": 1, "lastVisitedAt": 10},
        long_frecency_id.clone(): {"visitCount": 2, "lastVisitedAt": 10}
    });
    let many_confirmations =
        serde_json::to_string(&(0..1100).map(|_| "delete-note").collect::<Vec<_>>()).unwrap();
    let oversized_value = "y".repeat(512 * 1024 + 1);
    let entries = json!({
        "commandeer:last": long_last,
        "commandeer:frecency": serde_json::to_string(&frecency).unwrap(),
        "commandeer:confirm-suppressed": many_confirmations,
        "commandeer:claude-usage-visible": oversized_value,
    });
    profile.write_export_value(1000, entries);

    let outcome = profile.bridge.import(2000).unwrap();
    assert!(matches!(outcome.status, ImportStatus::Imported { .. }));
    assert_eq!(outcome.preferences.last_command, None);
    assert_eq!(outcome.preferences.frecency.len(), 1);
    assert!(outcome.preferences.frecency.get("ok").is_some());
    assert!(outcome.preferences.suppressed_confirmations.is_empty());
    assert!(!outcome.preferences.visibility.claude_usage);
    assert!(outcome.warnings.len() >= 3);
}

#[test]
fn native_save_and_update_round_trip_enforce_limits_and_keep_provenance() {
    let profile = Profile::new();
    profile.write_export_value(
        1000,
        json!({
            "commandeer:gamemode": "false",
            "commandeer:confirm-suppressed": "[\"delete-note\"]"
        }),
    );
    let imported = profile.bridge.import(2000).unwrap();
    let provenance = imported.import.clone().unwrap();

    let updated = profile
        .bridge
        .update_native(7000, |preferences| {
            preferences.game_mode = true;
            preferences.frecency.record_use("builtin:new", 7000.0);
            preferences.last_command = Some("builtin:new".to_string());
            assert!(preferences.suppress_confirmation("clear-clipboard-history"));
            assert!(!preferences.suppress_confirmation("not-a-known-key"));
            preferences
                .suppressed_confirmations
                .push("untrusted-key".to_string());
        })
        .unwrap();
    assert_eq!(updated.updated_at_ms, 7000);
    assert_eq!(updated.import, Some(provenance.clone()));
    assert!(updated.preferences.game_mode);
    assert_eq!(
        updated.preferences.last_command.as_deref(),
        Some("builtin:new")
    );
    assert_eq!(
        updated.preferences.suppressed_confirmations,
        vec![
            "delete-note".to_string(),
            "clear-clipboard-history".to_string()
        ]
    );
    assert_eq!(updated.preferences.frecency.len(), 1);
    assert!(profile.bridge.backup_path().exists());
    assert!(!profile.bridge.journal_path().exists());

    let loaded = profile.bridge.load_native(8000).unwrap().unwrap();
    assert_eq!(loaded, updated);

    // Saving a wide/overlong state sanitizes before writing.
    let mut dirty = updated.clone();
    dirty.updated_at_ms = 9000;
    dirty.preferences.last_command = Some("z".repeat(2000));
    dirty
        .preferences
        .suppressed_confirmations
        .push("unknown".into());
    let mut frecency_entries = Vec::new();
    for i in 0..250u32 {
        frecency_entries.push((
            format!("id-{i}"),
            commandeer_preferences::FrecencyEntry {
                visit_count: 1.0,
                last_visited_at: 7000.0,
            },
        ));
    }
    dirty.preferences.frecency =
        commandeer_preferences::FrecencyBook::from_entries(frecency_entries);
    let saved = profile.bridge.save_native(&dirty, 9000).unwrap();
    assert_eq!(saved.preferences.last_command, None);
    assert_eq!(saved.preferences.frecency.len(), 200);
    assert!(
        !saved
            .preferences
            .suppressed_confirmations
            .contains(&"unknown".into())
    );
    let loaded = profile.bridge.load_native(9000).unwrap().unwrap();
    assert_eq!(loaded, saved);

    // The original export is still recognised as already imported after native
    // edits (provenance fingerprint remains on the state).
    assert_eq!(
        profile.bridge.preflight_at(9500).status,
        PreflightStatus::StaleExport {
            reason: StaleExportReason::AlreadyImported,
            native_updated_at_ms: 9000,
            export_exported_at_ms: 1000,
            export_fingerprint: provenance.export_fingerprint,
        }
    );
}

#[test]
fn raw_export_document_round_trips_public_format() {
    let mut entries = BTreeMap::new();
    entries.insert("commandeer:gamemode".to_string(), "true".to_string());
    entries.insert("commandeer:last".to_string(), "builtin:calc".to_string());
    let document = RawTauriExport::new(ORIGIN, 1234, entries);
    let bytes = document.to_json_bytes().unwrap();
    let verified = verify_export_bytes(&bytes, ORIGIN, 5000).unwrap();
    assert_eq!(verified.exported_at_ms, 1234);
    assert_eq!(verified.fingerprint, export_fingerprint(&bytes));
    assert!(verified.preferences.game_mode);
    assert_eq!(
        verified.preferences.last_command.as_deref(),
        Some("builtin:calc")
    );
    assert_eq!(
        verify_export_bytes(&bytes, "https://other.example", 5000).unwrap_err(),
        BadExportReason::ForeignOrigin {
            expected: "https://other.example".into(),
            found: ORIGIN.into(),
        }
    );
}

#[test]
fn flags_follow_reference_boolean_semantics() {
    let profile = Profile::new();
    profile.write_export_value(
        1000,
        json!({
            "commandeer:gamemode": "TRUE",
            "commandeer:codex-usage-visible": "1",
            "commandeer:web-search-visible": "garbage",
            "commandeer:system-stats-visible": "false",
            "commandeer:antigravity-usage-visible": "true"
        }),
    );
    let outcome = profile.bridge.import(2000).unwrap();
    assert!(!outcome.preferences.game_mode);
    assert!(!outcome.preferences.visibility.codex_usage);
    assert!(outcome.preferences.visibility.web_search);
    assert!(!outcome.preferences.visibility.system_stats);
    assert!(outcome.preferences.visibility.antigravity_usage);
}

#[test]
fn state_path_is_only_ever_the_injected_path() {
    // Regression guard for the no-real-profile rule: an unrelated sentinel
    // profile is untouched while operations run against the explicit temp
    // paths.
    let profile = Profile::new();
    let sentinel = profile.root.join("sentinel-user-profile");
    fs::create_dir_all(&sentinel).unwrap();
    let sentinel_file = sentinel.join("ui-preferences.json");
    fs::write(&sentinel_file, b"sentinel").unwrap();

    profile.write_export_value(1000, json!({"commandeer:gamemode": "true"}));
    let _ = profile.bridge.preflight();
    let outcome = profile.bridge.import_now().unwrap();
    assert!(matches!(outcome.status, ImportStatus::Imported { .. }));
    assert_eq!(fs::read(&sentinel_file).unwrap(), b"sentinel");
    assert_eq!(
        profile.bridge.journal_path(),
        Path::new(&profile.state_path).with_file_name("ui-preferences.json.journal.json")
    );
    assert_eq!(
        profile.bridge.backup_path(),
        Path::new(&profile.state_path).with_file_name("ui-preferences.json.bak.json")
    );
}
