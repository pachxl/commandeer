//! Synthetic-fixture-only tests for the installer preflight helper.
//!
//! Every profile/source directory is a fresh `tempfile::TempDir`; no test
//! reads or writes the real user profile, browser profiles, clipboard or
//! registry, and no test launches the WebView2 runtime. Production WebView2
//! message validation is covered by pure unit tests inside the module.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

use commandeer_preferences::{
    ALLOWLISTED_KEYS, EXPORT_FORMAT, PreferenceBridge, RawTauriExport, SCHEMA_VERSION,
    WINDOWS_TAURI_ORIGIN, verify_export_bytes,
};
use commandeer_preflight::profile::{SnapshotLimits, create_snapshot};
use commandeer_preflight::{
    Action, DisposableSnapshot, EXTRACT_MESSAGE_KIND, ExtractedEntries, NATIVE_STATE_FILE,
    PreflightConfig, PreflightError, ProfileExtractor, RAW_EXPORT_FILE, ReportDocument,
    SnapshotInfo, TAURI_ORIGIN, UDF_DIR_NAME, parse_cli, run_preflight, write_report,
};
use serde_json::Value;

const NOW_MS: u64 = 1_765_000_000_000;

fn text(path: impl AsRef<Path>) -> String {
    path.as_ref().to_string_lossy().into_owned()
}

macro_rules! args {
    ($($value:expr),* $(,)?) => {
        vec![$($value.to_string()),*]
    };
}

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    data_dir: PathBuf,
    local_data_dir: PathBuf,
    udf_dir: PathBuf,
    state_path: PathBuf,
    export_path: PathBuf,
    report_path: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_path_buf();
        let data_dir = root.join("roaming").join("dev.commandeer");
        let local_data_dir = root.join("local").join("dev.commandeer");
        let udf_dir = local_data_dir.join(UDF_DIR_NAME);
        let state_path = data_dir.join(NATIVE_STATE_FILE);
        let export_path = data_dir.join(RAW_EXPORT_FILE);
        let report_path = root.join("report.json");
        Self {
            _temp: temp,
            root,
            data_dir,
            local_data_dir,
            udf_dir,
            state_path,
            export_path,
            report_path,
        }
    }

    fn config(&self) -> PreflightConfig {
        let args = vec![
            "--preflight".to_string(),
            "--data-dir".to_string(),
            self.data_dir.to_string_lossy().into_owned(),
            "--local-dir".to_string(),
            self.local_data_dir.to_string_lossy().into_owned(),
            "--udf".to_string(),
            self.udf_dir.to_string_lossy().into_owned(),
            "--report".to_string(),
            self.report_path.to_string_lossy().into_owned(),
        ];
        parse_cli(args).unwrap().resolve().unwrap()
    }

    fn leveldb_path(&self) -> PathBuf {
        self.udf_dir
            .join("Default")
            .join("Local Storage")
            .join("leveldb")
    }

    fn write_synthetic_profile(&self) -> BTreeMap<String, Vec<u8>> {
        let leveldb = self.leveldb_path();
        fs::create_dir_all(&leveldb).unwrap();
        let files: BTreeMap<String, Vec<u8>> = [
            ("CURRENT", b"MANIFEST-000001\n".to_vec()),
            ("MANIFEST-000001", b"synthetic-manifest-bytes".to_vec()),
            (
                "000004.log",
                b"synthetic-write-ahead-log-bytes-not-a-real-database".to_vec(),
            ),
            (
                "000005.ldb",
                vec![0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88],
            ),
            ("LOCK", Vec::new()),
            ("LOG", b"synthetic-log-line\n".to_vec()),
        ]
        .into_iter()
        .map(|(name, bytes)| (name.to_string(), bytes))
        .collect();
        for (name, bytes) in &files {
            fs::write(leveldb.join(name), bytes).unwrap();
        }
        files
    }

    fn read_profile_bytes(&self) -> BTreeMap<String, Vec<u8>> {
        let mut result = BTreeMap::new();
        for entry in fs::read_dir(self.leveldb_path()).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            result.insert(name, fs::read(entry.path()).unwrap());
        }
        result
    }

    fn write_export(&self, exported_at_ms: u64, entries: BTreeMap<String, String>) -> Vec<u8> {
        fs::create_dir_all(&self.data_dir).unwrap();
        let bytes = RawTauriExport::new(TAURI_ORIGIN, exported_at_ms, entries)
            .to_json_bytes()
            .unwrap();
        fs::write(&self.export_path, &bytes).unwrap();
        bytes
    }
}

#[derive(Clone)]
enum FakeResult {
    Entries(BTreeMap<String, String>),
    Error(&'static str),
    Unavailable(&'static str),
    PanicIfCalled,
}

#[derive(Clone)]
struct FakeExtractor {
    result: FakeResult,
    calls: Rc<RefCell<Vec<SnapshotObservation>>>,
}

#[derive(Clone, Debug)]
struct SnapshotObservation {
    user_data_folder: PathBuf,
    leveldb_dir: PathBuf,
    copied_current: Vec<u8>,
}

impl FakeExtractor {
    fn returning(entries: BTreeMap<String, String>) -> Self {
        Self {
            result: FakeResult::Entries(entries),
            calls: Rc::new(RefCell::new(Vec::new())),
        }
    }

    fn failing() -> Self {
        Self {
            result: FakeResult::Error("synthetic extractor failure"),
            calls: Rc::new(RefCell::new(Vec::new())),
        }
    }

    fn missing_runtime() -> Self {
        Self {
            result: FakeResult::Unavailable("synthetic: WebView2 runtime is not installed"),
            calls: Rc::new(RefCell::new(Vec::new())),
        }
    }

    fn forbidden() -> Self {
        Self {
            result: FakeResult::PanicIfCalled,
            calls: Rc::new(RefCell::new(Vec::new())),
        }
    }

    fn call_count(&self) -> usize {
        self.calls.borrow().len()
    }
}

impl ProfileExtractor for FakeExtractor {
    fn extract(&self, snapshot: &DisposableSnapshot) -> Result<ExtractedEntries, PreflightError> {
        if matches!(self.result, FakeResult::PanicIfCalled) {
            panic!("extractor must not be called when valid export/state exists");
        }
        let copied_current = fs::read(snapshot.leveldb_dir().join("CURRENT")).unwrap_or_default();
        self.calls.borrow_mut().push(SnapshotObservation {
            user_data_folder: snapshot.user_data_folder().to_path_buf(),
            leveldb_dir: snapshot.leveldb_dir().to_path_buf(),
            copied_current,
        });
        match &self.result {
            FakeResult::Entries(entries) => Ok(ExtractedEntries {
                entries: entries.clone(),
                dropped_keys: 0,
            }),
            FakeResult::Error(message) => {
                Err(PreflightError::ExtractorRuntime((*message).to_string()))
            }
            FakeResult::Unavailable(message) => {
                Err(PreflightError::ExtractorUnavailable((*message).to_string()))
            }
            FakeResult::PanicIfCalled => unreachable!(),
        }
    }
}

fn full_valid_entries() -> BTreeMap<String, String> {
    let frecency = r#"{"builtin:calculator":{"visitCount":3,"lastVisitedAt":100}}"#;
    [
        ("commandeer:gamemode", "true"),
        ("commandeer:claude-usage-visible", "true"),
        ("commandeer:codex-usage-visible", "false"),
        ("commandeer:antigravity-usage-visible", "true"),
        ("commandeer:web-search-visible", "false"),
        ("commandeer:system-stats-visible", "false"),
        ("commandeer:frecency", frecency),
        ("commandeer:last", "builtin:calculator"),
        (
            "commandeer:confirm-suppressed",
            r#"["delete-note","unknown-action"]"#,
        ),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_string(), value.to_string()))
    .collect()
}

#[test]
fn origin_and_allowlist_match_preferences_crate() {
    assert_eq!(TAURI_ORIGIN, WINDOWS_TAURI_ORIGIN);
    assert_eq!(TAURI_ORIGIN, "http://tauri.localhost");
    assert_eq!(ALLOWLISTED_KEYS.len(), 9);
    assert_eq!(EXTRACT_MESSAGE_KIND, "commandeer.preflight.extract.v1");
}

#[test]
fn parses_nsis_contract_and_fallback_aliases() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let data = root.join("roaming").join("dev.commandeer");
    let local = root.join("local").join("dev.commandeer");
    let install = root.join("install");
    let report = root.join("preflight-report.json");

    let nsis = args![
        "--install-dir",
        text(&install),
        "--legacy-version",
        "1.2.3",
        "--data-dir",
        text(&data),
        "--local-data-dir",
        text(&local),
        "--report",
        text(&report),
    ];
    let config = parse_cli(nsis).unwrap().resolve().unwrap();
    assert_eq!(config.data_dir, data);
    assert_eq!(config.local_data_dir, local);
    assert_eq!(config.udf_dir, local.join(UDF_DIR_NAME));
    assert_eq!(
        config.state_path,
        data.join(commandeer_preferences::NATIVE_STATE_FILE)
    );
    assert_eq!(
        config.export_path,
        data.join(commandeer_preferences::RAW_EXPORT_FILE)
    );
    assert_eq!(config.export_path, data.join(RAW_EXPORT_FILE));
    assert_eq!(config.report_path.as_deref(), Some(report.as_path()));
    assert_eq!(config.legacy_version.as_deref(), Some("1.2.3"));

    let alias = args![
        "--preflight",
        "--data-dir",
        text(&data),
        "--local-dir",
        text(&local),
        "--udf",
        text(local.join(UDF_DIR_NAME)),
        "--report",
        text(&report),
    ];
    let alias_config = parse_cli(alias).unwrap().resolve().unwrap();
    assert_eq!(alias_config.udf_dir, config.udf_dir);

    // The Tauri data root passed as --udf maps to its EBWebView child.
    let tauri_root_udf = args![
        "--data-dir",
        text(&data),
        "--local-dir",
        text(&local),
        "--udf",
        text(&local),
    ];
    assert_eq!(
        parse_cli(tauri_root_udf)
            .unwrap()
            .resolve()
            .unwrap()
            .udf_dir,
        local.join(UDF_DIR_NAME)
    );
}

#[test]
fn rejects_unowned_paths_arbitrary_profiles_and_conflicts() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let good_local = root.join("local").join("dev.commandeer");

    let good_data = root.join("roaming").join("dev.commandeer");
    let cases: Vec<Vec<String>> = vec![
        args![
            "--data-dir",
            text(
                root.join("roaming")
                    .join("Google")
                    .join("Chrome")
                    .join("User Data")
            ),
            "--local-dir",
            text(&good_local),
        ],
        args![
            "--data-dir",
            text(&good_data),
            "--local-dir",
            text(root.join("local").join("other.app")),
        ],
        args![
            "--data-dir",
            text(&good_data),
            "--local-dir",
            text(&good_local),
            "--udf",
            text(
                root.join("local")
                    .join("Google")
                    .join("Chrome")
                    .join("User Data")
            ),
        ],
        args![
            "--data-dir",
            text(&good_data),
            "--local-dir",
            text(&good_local),
            "--udf",
            text(root.join("other").join("dev.commandeer").join(UDF_DIR_NAME)),
        ],
        args![
            "--data-dir",
            text(&good_data),
            "--local-dir",
            text(&good_local),
            "--udf",
            text(good_local.join("not-ebwebview")),
        ],
        args![
            "--data-dir",
            text(&good_data),
            "--local-dir",
            text(&good_local),
            "--state",
            text(good_local.join(UDF_DIR_NAME).join("state.json")),
        ],
        args![
            "--data-dir",
            text(&good_data),
            "--local-dir",
            text(&good_local),
            "--report",
            text(good_local.join(UDF_DIR_NAME).join("report.json")),
        ],
        args![
            "--data-dir",
            text(&good_data),
            "--local-dir",
            text(&good_local),
            "--local-data-dir",
            text(&good_local),
        ],
    ];
    for case in cases {
        let parsed = parse_cli(case).unwrap();
        assert!(
            parsed.resolve().is_err(),
            "expected rejection for {parsed:?}"
        );
    }

    assert!(matches!(
        parse_cli(args![
            "--data-dir",
            text(&good_data),
            "--local-dir",
            text(&good_local),
            "--unknown",
        ]),
        Err(PreflightError::Usage(_))
    ));

    // Legacy app-owned sibling EBWebView override is accepted.
    let legacy_udf = root
        .join("local")
        .join("dev.commandeer.app")
        .join(UDF_DIR_NAME);
    let config = parse_cli(args![
        "--data-dir",
        text(&good_data),
        "--local-dir",
        text(&good_local),
        "--udf",
        text(&legacy_udf),
    ])
    .unwrap()
    .resolve()
    .unwrap();
    assert_eq!(config.udf_dir, legacy_udf);
}

#[test]
fn missing_profile_is_clean_install_without_extractor_or_writes() {
    let fixture = Fixture::new();
    let config = fixture.config();
    let extractor = FakeExtractor::forbidden();

    let report = run_preflight(&config, &extractor, NOW_MS).unwrap();
    assert_eq!(report.action, Action::CleanInstall);
    assert!(!report.profile_present);
    assert!(!report.local_storage_present);
    assert_eq!(extractor.call_count(), 0);
    assert!(!fixture.state_path.exists());
    assert!(!fixture.export_path.exists());

    let document = ReportDocument::success(&config, NOW_MS, &report);
    write_report(&fixture.report_path, &document).unwrap();
    let json: Value = serde_json::from_slice(&fs::read(&fixture.report_path).unwrap()).unwrap();
    assert_eq!(json["ok"], true);
    assert_eq!(json["action"], "clean-install");
    assert_eq!(json["origin"], TAURI_ORIGIN);
    assert_eq!(json["format"], "commandeer.migration-preflight-report");
    assert_eq!(json["version"], 1);
    assert_eq!(json["snapshot"], Value::Null);
}

#[test]
fn legacy_profile_snapshot_imports_only_allowlisted_keys_and_preserves_original() {
    let fixture = Fixture::new();
    let originals = fixture.write_synthetic_profile();
    let config = fixture.config();

    let mut entries = full_valid_entries();
    entries.insert(
        "commandeer:scripts".to_string(),
        "[\"SENSITIVE-NOT-ALLOWLISTED\"]".to_string(),
    );
    entries.insert("unrelated".to_string(), "SENSITIVE-UNRELATED".to_string());
    let extractor = FakeExtractor::returning(entries);

    let report = run_preflight(&config, &extractor, NOW_MS).unwrap();
    assert_eq!(report.action, Action::LegacyProfileImported);
    assert!(report.profile_present);
    assert!(report.local_storage_present);
    assert_eq!(extractor.call_count(), 1);

    let calls = extractor.calls.borrow();
    let observation = &calls[0];
    assert!(
        observation.leveldb_dir.ends_with(
            Path::new("EBWebView")
                .join("Default")
                .join("Local Storage")
                .join("leveldb")
        )
    );
    assert_ne!(
        observation.user_data_folder, fixture.local_data_dir,
        "extractor must only see the disposable snapshot"
    );
    assert!(!observation.user_data_folder.starts_with(&fixture.root));
    assert_eq!(observation.copied_current, originals["CURRENT"]);
    let snapshot_root = observation.user_data_folder.parent().unwrap().to_path_buf();
    drop(calls);
    assert!(
        !snapshot_root.exists(),
        "snapshot temp dir must be cleaned up by RAII"
    );

    let snapshot = report.snapshot.as_ref().unwrap();
    assert_eq!(snapshot.files_copied, originals.len());
    assert_eq!(snapshot.dropped_non_allowlisted, 2);
    assert_eq!(snapshot.extracted_entries, full_valid_entries().len());

    // Original profile bytes are untouched.
    assert_eq!(fixture.read_profile_bytes(), originals);

    // Raw export contains only the fixed nine-key allowlist and exact origin.
    let export_bytes = fs::read(&fixture.export_path).unwrap();
    let verified = verify_export_bytes(&export_bytes, TAURI_ORIGIN, NOW_MS).unwrap();
    assert_eq!(verified.origin, "http://tauri.localhost");
    assert_eq!(verified.exported_at_ms, NOW_MS);
    assert_eq!(verified.ignored_entries, 0);
    let export_json: Value = serde_json::from_slice(&export_bytes).unwrap();
    assert_eq!(export_json["format"], EXPORT_FORMAT);
    assert_eq!(export_json["version"], SCHEMA_VERSION);
    let exported_entries = export_json["entries"].as_object().unwrap();
    assert_eq!(exported_entries.len(), full_valid_entries().len());
    for key in exported_entries.keys() {
        assert!(ALLOWLISTED_KEYS.contains(&key.as_str()));
    }
    let export_text = String::from_utf8_lossy(&export_bytes);
    assert!(!export_text.contains("SENSITIVE-NOT-ALLOWLISTED"));
    assert!(!export_text.contains("SENSITIVE-UNRELATED"));

    // Native state is imported and verified; untrusted keys/values never leak.
    let bridge = PreferenceBridge::new(&fixture.state_path, &fixture.export_path, TAURI_ORIGIN);
    let state = bridge.load_native(NOW_MS).unwrap().unwrap();
    assert!(state.preferences.game_mode);
    assert!(!state.preferences.visibility.web_search);
    assert_eq!(
        state.preferences.last_command.as_deref(),
        Some("builtin:calculator")
    );
    assert_eq!(
        state.preferences.suppressed_confirmations,
        vec!["delete-note".to_string()]
    );
    assert_eq!(state.preferences.frecency.len(), 1);
    assert!(!bridge.journal_path().exists());
    let state_text = fs::read_to_string(&fixture.state_path).unwrap();
    assert!(!state_text.contains("SENSITIVE-NOT-ALLOWLISTED"));
    assert!(!state_text.contains("SENSITIVE-UNRELATED"));
    assert!(!state_text.contains("unknown-action"));

    let document = ReportDocument::success(&config, NOW_MS, &report);
    write_report(&fixture.report_path, &document).unwrap();
    let report_text = fs::read_to_string(&fixture.report_path).unwrap();
    assert!(!report_text.contains("SENSITIVE-NOT-ALLOWLISTED"));
    assert!(!report_text.contains("SENSITIVE-UNRELATED"));
    assert!(!report_text.contains("builtin:calculator"));
    let report_json: Value = serde_json::from_str(&report_text).unwrap();
    assert_eq!(report_json["ok"], true);
    assert_eq!(report_json["action"], "legacy-profile-imported");
    assert_eq!(
        report_json["snapshot"]["droppedNonAllowlisted"],
        Value::from(2)
    );
}

#[test]
fn existing_valid_export_is_preserved_and_imported_without_snapshot() {
    let fixture = Fixture::new();
    let entries = BTreeMap::from([
        ("commandeer:gamemode".to_string(), "true".to_string()),
        (
            "commandeer:last".to_string(),
            "existing-export-command".to_string(),
        ),
    ]);
    let export_before = fixture.write_export(1_000, entries);
    let config = fixture.config();
    let extractor = FakeExtractor::forbidden();

    let report = run_preflight(&config, &extractor, NOW_MS).unwrap();
    assert_eq!(report.action, Action::ExistingExportImported);
    assert_eq!(extractor.call_count(), 0);
    assert_eq!(fs::read(&fixture.export_path).unwrap(), export_before);
    let bridge = PreferenceBridge::new(&fixture.state_path, &fixture.export_path, TAURI_ORIGIN);
    let state = bridge.load_native(NOW_MS).unwrap().unwrap();
    assert!(state.preferences.game_mode);
    assert_eq!(
        state.preferences.last_command.as_deref(),
        Some("existing-export-command")
    );
    assert_eq!(
        state.import.as_ref().unwrap().export_fingerprint,
        report
            .migration
            .as_ref()
            .unwrap()
            .export_fingerprint
            .clone()
            .unwrap()
    );
    assert!(!bridge.journal_path().exists());

    // Re-running is idempotent and preserves both export and state bytes.
    let state_before = fs::read(&fixture.state_path).unwrap();
    let repeat = run_preflight(&config, &extractor, NOW_MS + 10).unwrap();
    assert_eq!(repeat.action, Action::StaleExportPreserved);
    assert_eq!(extractor.call_count(), 0);
    assert_eq!(fs::read(&fixture.export_path).unwrap(), export_before);
    assert_eq!(fs::read(&fixture.state_path).unwrap(), state_before);
}

#[test]
fn existing_valid_native_state_is_preserved_over_profile() {
    let fixture = Fixture::new();
    fixture.write_synthetic_profile();
    let entries = BTreeMap::from([("commandeer:gamemode".to_string(), "true".to_string())]);
    fixture.write_export(1_000, entries);
    let bridge = PreferenceBridge::new(&fixture.state_path, &fixture.export_path, TAURI_ORIGIN);
    bridge.import(2_000).unwrap();
    bridge
        .update_native(2_500, |preferences| preferences.game_mode = false)
        .unwrap();
    fs::remove_file(&fixture.export_path).unwrap();
    let state_before = fs::read(&fixture.state_path).unwrap();
    let profile_before = fixture.read_profile_bytes();
    let config = fixture.config();
    let extractor = FakeExtractor::forbidden();

    let report = run_preflight(&config, &extractor, 5_000).unwrap();
    assert_eq!(report.action, Action::NativeStatePreserved);
    assert_eq!(extractor.call_count(), 0);
    assert_eq!(fs::read(&fixture.state_path).unwrap(), state_before);
    assert!(!fixture.export_path.exists());
    assert_eq!(fixture.read_profile_bytes(), profile_before);
}

#[test]
fn unused_import_is_replaced_by_newer_legacy_preferences() {
    let fixture = Fixture::new();
    fixture.write_synthetic_profile();
    let config = fixture.config();
    let first = FakeExtractor::returning(BTreeMap::from([(
        "commandeer:last".to_string(),
        "first".to_string(),
    )]));
    run_preflight(&config, &first, 1_000).unwrap();

    // Setup failed after this preflight and the user kept using the old app.
    let second = FakeExtractor::returning(BTreeMap::from([(
        "commandeer:last".to_string(),
        "second".to_string(),
    )]));
    let report = run_preflight(&config, &second, 9_000).unwrap();
    assert_eq!(report.action, Action::LegacyProfileImported);
    assert!(report.migration.unwrap().previous_state_replaced);
    let bridge = PreferenceBridge::new(&fixture.state_path, &fixture.export_path, TAURI_ORIGIN);
    let state = bridge.load_native(9_000).unwrap().unwrap();
    assert_eq!(state.preferences.last_command.as_deref(), Some("second"));

    // Once the native app has written state, it is never replaced.
    bridge
        .update_native(10_000, |preferences| preferences.game_mode = true)
        .unwrap();
    let forbidden = FakeExtractor::forbidden();
    let report = run_preflight(&config, &forbidden, 11_000).unwrap();
    assert_eq!(report.action, Action::StaleExportPreserved);
}

#[test]
fn stale_export_never_overwrites_newer_native_state_and_preserves_bytes() {
    let fixture = Fixture::new();
    fixture.write_synthetic_profile();
    fixture.write_export(
        1_000,
        BTreeMap::from([("commandeer:last".to_string(), "first".to_string())]),
    );
    let bridge = PreferenceBridge::new(&fixture.state_path, &fixture.export_path, TAURI_ORIGIN);
    bridge.import(2_000).unwrap();
    bridge
        .update_native(2_500, |preferences| preferences.game_mode = false)
        .unwrap();
    let stale_export = RawTauriExport::new(
        TAURI_ORIGIN,
        1_500,
        BTreeMap::from([("commandeer:last".to_string(), "stale".to_string())]),
    )
    .to_json_bytes()
    .unwrap();
    fs::write(&fixture.export_path, &stale_export).unwrap();
    let state_before = fs::read(&fixture.state_path).unwrap();
    let config = fixture.config();
    let extractor = FakeExtractor::forbidden();

    let report = run_preflight(&config, &extractor, 3_000).unwrap();
    assert_eq!(report.action, Action::StaleExportPreserved);
    assert_eq!(extractor.call_count(), 0);
    assert_eq!(fs::read(&fixture.export_path).unwrap(), stale_export);
    assert_eq!(fs::read(&fixture.state_path).unwrap(), state_before);
    let migration = report.migration.unwrap();
    assert_eq!(
        migration.stale_reason.as_deref(),
        Some("native-state-newer")
    );
}

#[test]
fn interrupted_journal_is_recovered_and_valid_state_preserved() {
    let fixture = Fixture::new();
    fixture.write_export(
        1_000,
        BTreeMap::from([("commandeer:gamemode".to_string(), "true".to_string())]),
    );
    let bridge = PreferenceBridge::new(&fixture.state_path, &fixture.export_path, TAURI_ORIGIN);
    bridge.import(2_000).unwrap();
    fs::remove_file(&fixture.export_path).unwrap();
    let state_before = fs::read(&fixture.state_path).unwrap();
    let journal_path = bridge.journal_path();
    fs::write(&journal_path, b"{not a valid journal").unwrap();
    let config = fixture.config();
    let extractor = FakeExtractor::forbidden();

    let report = run_preflight(&config, &extractor, 3_000).unwrap();
    assert_eq!(report.action, Action::InterruptedRecovered);
    assert_eq!(extractor.call_count(), 0);
    assert_eq!(fs::read(&fixture.state_path).unwrap(), state_before);
    assert!(!journal_path.exists());
    assert!(!fixture.export_path.exists());
    assert!(report.migration.as_ref().unwrap().interruption_recovered);
}

#[test]
fn invalid_export_and_corrupt_state_fail_closed_without_mutation() {
    // Bad export bytes.
    let fixture = Fixture::new();
    fixture.write_synthetic_profile();
    let original_profile = fixture.read_profile_bytes();
    fs::create_dir_all(&fixture.data_dir).unwrap();
    let corrupt_export = b"{not valid json";
    fs::write(&fixture.export_path, corrupt_export).unwrap();
    let config = fixture.config();
    let extractor = FakeExtractor::forbidden();

    let error = run_preflight(&config, &extractor, NOW_MS).unwrap_err();
    assert!(matches!(error, PreflightError::ExportRejected(_)));
    assert_eq!(error.code(), "export-rejected");
    assert_eq!(error.exit_code(), 1);
    assert_eq!(fs::read(&fixture.export_path).unwrap(), corrupt_export);
    assert!(!fixture.state_path.exists());
    assert_eq!(extractor.call_count(), 0);
    assert_eq!(fixture.read_profile_bytes(), original_profile);

    let document = ReportDocument::failure(&config, NOW_MS, &error);
    write_report(&fixture.report_path, &document).unwrap();
    let report_json: Value =
        serde_json::from_slice(&fs::read(&fixture.report_path).unwrap()).unwrap();
    assert_eq!(report_json["ok"], false);
    assert_eq!(report_json["action"], "failed");
    assert_eq!(report_json["error"]["code"], "export-rejected");

    // Unsupported export schema version.
    let unsupported = serde_json::to_vec(&serde_json::json!({
        "format": EXPORT_FORMAT,
        "version": 2,
        "origin": TAURI_ORIGIN,
        "exportedAtMs": 1000,
        "entries": {}
    }))
    .unwrap();
    fs::write(&fixture.export_path, &unsupported).unwrap();
    let error = run_preflight(&config, &extractor, NOW_MS).unwrap_err();
    assert!(matches!(
        error,
        PreflightError::ExportRejected(
            commandeer_preferences::BadExportReason::UnsupportedVersion { found: 2 }
        )
    ));
    assert_eq!(fs::read(&fixture.export_path).unwrap(), unsupported);

    // Corrupt native state with valid export.
    let fixture = Fixture::new();
    fixture.write_synthetic_profile();
    fixture.write_export(
        1_000,
        BTreeMap::from([("commandeer:gamemode".to_string(), "true".to_string())]),
    );
    fs::create_dir_all(&fixture.data_dir).unwrap();
    let corrupt_state = b"{not valid native state";
    fs::write(&fixture.state_path, corrupt_state).unwrap();
    let config = fixture.config();
    let extractor = FakeExtractor::forbidden();
    let error = run_preflight(&config, &extractor, NOW_MS).unwrap_err();
    assert!(matches!(error, PreflightError::NativeStateRejected(_)));
    assert_eq!(fs::read(&fixture.state_path).unwrap(), corrupt_state);
    assert_eq!(extractor.call_count(), 0);
}

#[test]
fn extractor_failure_fails_closed_and_cleans_snapshot() {
    let fixture = Fixture::new();
    let originals = fixture.write_synthetic_profile();
    let config = fixture.config();
    let extractor = FakeExtractor::failing();

    let error = run_preflight(&config, &extractor, NOW_MS).unwrap_err();
    assert!(matches!(error, PreflightError::ExtractorRuntime(_)));
    assert_eq!(error.code(), "extractor-runtime");
    assert_eq!(extractor.call_count(), 1);
    let calls = extractor.calls.borrow();
    let snapshot_root = calls[0].user_data_folder.parent().unwrap().to_path_buf();
    drop(calls);
    assert!(
        !snapshot_root.exists(),
        "failed extraction must clean snapshot RAII"
    );
    assert!(!fixture.export_path.exists());
    assert!(!fixture.state_path.exists());
    assert_eq!(fixture.read_profile_bytes(), originals);
}

#[test]
fn missing_webview2_runtime_fails_closed_and_preserves_original_bytes() {
    let fixture = Fixture::new();
    let originals = fixture.write_synthetic_profile();
    let config = fixture.config();
    let extractor = FakeExtractor::missing_runtime();

    let error = run_preflight(&config, &extractor, NOW_MS).unwrap_err();
    assert!(matches!(error, PreflightError::ExtractorUnavailable(_)));
    assert_eq!(error.code(), "extractor-unavailable");
    assert_eq!(error.exit_code(), 1);
    assert_eq!(extractor.call_count(), 1);
    let calls = extractor.calls.borrow();
    let snapshot_root = calls[0].user_data_folder.parent().unwrap().to_path_buf();
    drop(calls);
    assert!(
        !snapshot_root.exists(),
        "unavailable extraction must clean the disposable snapshot"
    );
    assert!(!fixture.export_path.exists());
    assert!(!fixture.state_path.exists());
    assert_eq!(fixture.read_profile_bytes(), originals);

    let document = ReportDocument::failure(&config, NOW_MS, &error);
    write_report(&fixture.report_path, &document).unwrap();
    let report_json: Value =
        serde_json::from_slice(&fs::read(&fixture.report_path).unwrap()).unwrap();
    assert_eq!(report_json["ok"], false);
    assert_eq!(report_json["error"]["code"], "extractor-unavailable");
}

#[cfg(target_os = "windows")]
#[test]
fn locked_profile_fails_closed_and_preserves_original_bytes() {
    let fixture = Fixture::new();
    let originals = fixture.write_synthetic_profile();
    let lock_path = fixture.leveldb_path().join("LOCK");
    let held_handle = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&lock_path)
        .unwrap();
    let config = fixture.config();
    let extractor = FakeExtractor::forbidden();

    let error = run_preflight(&config, &extractor, NOW_MS).unwrap_err();
    assert!(matches!(error, PreflightError::ProfileLocked { .. }));
    assert_eq!(error.code(), "profile-locked");
    assert_eq!(extractor.call_count(), 0);
    assert!(!fixture.export_path.exists());
    assert!(!fixture.state_path.exists());
    assert_eq!(fixture.read_profile_bytes(), originals);
    drop(held_handle);
}

#[test]
fn profile_snapshot_bounds_and_incomplete_leveldb_fail_closed() {
    let fixture = Fixture::new();
    let originals = fixture.write_synthetic_profile();
    let limits = SnapshotLimits {
        max_files: 2,
        max_file_bytes: 1024,
        max_total_bytes: 1024,
    };
    let error = create_snapshot(&fixture.udf_dir, limits).unwrap_err();
    assert!(matches!(
        error,
        PreflightError::ProfileSnapshotTooLarge { .. }
    ));
    assert_eq!(fixture.read_profile_bytes(), originals);

    let small_total = SnapshotLimits {
        max_files: 64,
        max_file_bytes: 1024,
        max_total_bytes: 8,
    };
    let error = create_snapshot(&fixture.udf_dir, small_total).unwrap_err();
    assert!(matches!(
        error,
        PreflightError::ProfileSnapshotTooLarge { .. }
    ));
    assert_eq!(fixture.read_profile_bytes(), originals);

    // An existing LevelDB directory missing CURRENT/MANIFEST is corrupt, not clean.
    let incomplete = Fixture::new();
    let leveldb = incomplete.leveldb_path();
    fs::create_dir_all(&leveldb).unwrap();
    fs::write(leveldb.join("000004.log"), b"unexpected").unwrap();
    let config = incomplete.config();
    let extractor = FakeExtractor::forbidden();
    let error = run_preflight(&config, &extractor, NOW_MS).unwrap_err();
    assert!(matches!(error, PreflightError::ProfileInvalid { .. }));
    assert_eq!(error.code(), "profile-invalid");
    assert!(!incomplete.export_path.exists());
    assert!(!incomplete.state_path.exists());
    assert_eq!(fs::read(leveldb.join("000004.log")).unwrap(), b"unexpected");

    // UDF present but no Local Storage is a clean install (no prefs ever stored).
    let no_storage = Fixture::new();
    fs::create_dir_all(no_storage.udf_dir.join("Default")).unwrap();
    let config = no_storage.config();
    let report = run_preflight(&config, &extractor, NOW_MS).unwrap();
    assert_eq!(report.action, Action::CleanInstall);
    assert!(report.profile_present);
    assert!(!report.local_storage_present);
    assert_eq!(extractor.call_count(), 0);
}

#[test]
fn explicit_udf_and_state_export_report_overrides_are_used() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let data_dir = root.join("roaming").join("dev.commandeer");
    let local_data_dir = root.join("local").join("dev.commandeer");
    let legacy_udf = root
        .join("local")
        .join("dev.commandeer.app")
        .join(UDF_DIR_NAME);
    let leveldb = legacy_udf
        .join("Default")
        .join("Local Storage")
        .join("leveldb");
    fs::create_dir_all(&leveldb).unwrap();
    fs::write(leveldb.join("CURRENT"), b"MANIFEST-000001\n").unwrap();
    fs::write(leveldb.join("MANIFEST-000001"), b"manifest").unwrap();
    let state_path = root.join("custom-state.json");
    let export_path = root.join("custom-export.json");
    let report_path = root.join("custom-report.json");

    let config = parse_cli(vec![
        "--preflight".to_string(),
        "--data-dir".to_string(),
        data_dir.to_string_lossy().into_owned(),
        "--local-dir".to_string(),
        local_data_dir.to_string_lossy().into_owned(),
        "--udf".to_string(),
        legacy_udf.to_string_lossy().into_owned(),
        "--state".to_string(),
        state_path.to_string_lossy().into_owned(),
        "--export".to_string(),
        export_path.to_string_lossy().into_owned(),
        "--report".to_string(),
        report_path.to_string_lossy().into_owned(),
    ])
    .unwrap()
    .resolve()
    .unwrap();
    assert_eq!(config.udf_dir, legacy_udf);
    assert_eq!(config.state_path, state_path);
    assert_eq!(config.export_path, export_path);

    let extractor = FakeExtractor::returning(BTreeMap::from([(
        "commandeer:gamemode".to_string(),
        "true".to_string(),
    )]));
    let report = run_preflight(&config, &extractor, NOW_MS).unwrap();
    assert_eq!(report.action, Action::LegacyProfileImported);
    assert!(export_path.exists());
    assert!(state_path.exists());
}

#[test]
fn report_snapshot_conversion_carries_counts_without_values() {
    let fixture = Fixture::new();
    let config = fixture.config();
    let report = commandeer_preflight::PreflightReport {
        action: Action::LegacyProfileImported,
        profile_present: true,
        local_storage_present: true,
        snapshot: Some(SnapshotInfo {
            files_copied: 3,
            bytes_copied: 42,
            content_digest: "0123456789abcdef".to_string(),
            extracted_entries: 2,
            dropped_non_allowlisted: 1,
        }),
        migration: None,
        warnings: vec!["malformed-entry".to_string()],
        ignored_entries: 4,
    };
    let document = ReportDocument::success(&config, NOW_MS, &report);
    write_report(&fixture.report_path, &document).unwrap();
    let json: Value = serde_json::from_slice(&fs::read(&fixture.report_path).unwrap()).unwrap();
    assert_eq!(json["snapshot"]["filesCopied"], 3);
    assert_eq!(json["snapshot"]["bytesCopied"], 42);
    assert_eq!(json["snapshot"]["extractedEntries"], 2);
    assert_eq!(json["snapshot"]["droppedNonAllowlisted"], 1);
    assert_eq!(json["ignoredEntries"], 4);
    assert_eq!(json["warnings"][0], "malformed-entry");
}

#[test]
fn invalid_current_reference_is_rejected_as_incomplete_profile() {
    let fixture = Fixture::new();
    let leveldb = fixture.leveldb_path();
    fs::create_dir_all(&leveldb).unwrap();
    fs::write(leveldb.join("CURRENT"), b"MANIFEST-999999\n").unwrap();
    fs::write(leveldb.join("MANIFEST-000001"), b"manifest").unwrap();
    let config = fixture.config();
    let extractor = FakeExtractor::forbidden();
    let error = run_preflight(&config, &extractor, NOW_MS).unwrap_err();
    assert!(matches!(error, PreflightError::ProfileInvalid { .. }));
    assert!(!fixture.export_path.exists());
    assert!(!fixture.state_path.exists());
}

#[test]
fn cli_succeeds_on_synthetic_clean_profile_without_launching_webview2() {
    let fixture = Fixture::new();
    let output = Command::new(env!("CARGO_BIN_EXE_commandeer-preflight"))
        .arg("--install-dir")
        .arg(fixture.root.join("install"))
        .arg("--legacy-version")
        .arg("1.2.3")
        .arg("--data-dir")
        .arg(&fixture.data_dir)
        .arg("--local-data-dir")
        .arg(&fixture.local_data_dir)
        .arg("--report")
        .arg(&fixture.report_path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(fixture.report_path.exists());
    let report: Value = serde_json::from_slice(&fs::read(&fixture.report_path).unwrap()).unwrap();
    assert_eq!(report["ok"], true);
    assert_eq!(report["action"], "clean-install");
    assert_eq!(report["legacyVersion"], "1.2.3");
    assert!(!fixture.export_path.exists());
    assert!(!fixture.state_path.exists());
}

#[test]
fn cli_fails_nonzero_on_bad_export_and_preserves_original_bytes() {
    let fixture = Fixture::new();
    fs::create_dir_all(&fixture.data_dir).unwrap();
    let bad_export = b"{not valid json";
    fs::write(&fixture.export_path, bad_export).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_commandeer-preflight"))
        .arg("--preflight")
        .arg("--data-dir")
        .arg(&fixture.data_dir)
        .arg("--local-dir")
        .arg(&fixture.local_data_dir)
        .arg("--report")
        .arg(&fixture.report_path)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(fs::read(&fixture.export_path).unwrap(), bad_export);
    assert!(!fixture.state_path.exists());
    let report: Value = serde_json::from_slice(&fs::read(&fixture.report_path).unwrap()).unwrap();
    assert_eq!(report["ok"], false);
    assert_eq!(report["error"]["code"], "export-rejected");
}

#[test]
fn cli_rejects_unowned_path_without_writing_into_profile() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let bad_data = root.join("roaming").join("Google").join("Chrome");
    let local = root.join("local").join("dev.commandeer");
    let report_inside_profile = local.join(UDF_DIR_NAME).join("report.json");
    let output = Command::new(env!("CARGO_BIN_EXE_commandeer-preflight"))
        .arg("--data-dir")
        .arg(&bad_data)
        .arg("--local-dir")
        .arg(&local)
        .arg("--report")
        .arg(&report_inside_profile)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!report_inside_profile.exists());
    assert!(!bad_data.exists());
}

#[test]
fn incomplete_placeholder_leveldb_missing_files_is_never_a_snapshot() {
    let fixture = Fixture::new();
    let leveldb = fixture.leveldb_path();
    fs::create_dir_all(&leveldb).unwrap();
    fs::write(leveldb.join("CURRENT"), b"MANIFEST-000001\n").unwrap();
    match create_snapshot(&fixture.udf_dir, SnapshotLimits::default()) {
        Err(PreflightError::ProfileInvalid { .. }) => {}
        other => panic!("expected incomplete LevelDB rejection, got {other:?}"),
    }
    assert_eq!(
        fs::read(leveldb.join("CURRENT")).unwrap(),
        b"MANIFEST-000001\n"
    );
}
