//! Installer preflight runner.
//!
//! The runner is read-only with respect to the legacy WebView2 profile and
//! preserves already-valid exports/native state. It only writes a new raw
//! export when neither a valid export nor valid native state exists, then
//! drives `PreferenceBridge` (which owns atomic import, journal recovery and
//! native state verification).

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;

use commandeer_preferences::{
    ALLOWLISTED_KEYS, BadExportReason, BridgeError, ImportOutcome, ImportStatus, ImportWarning,
    MAX_EXPORT_BYTES, PreferenceBridge, PreflightStatus, RawTauriExport, StaleExportReason,
    is_allowlisted_key, unix_time_ms, verify_export_bytes,
};
use serde::Serialize;

use crate::config::{PreflightConfig, TAURI_ORIGIN};
use crate::error::PreflightError;
use crate::extractor::ProfileExtractor;
use crate::profile::{SnapshotLimits, SnapshotOutcome, create_snapshot};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    CleanInstall,
    NativeStatePreserved,
    StaleExportPreserved,
    ExistingExportImported,
    InterruptedRecovered,
    LegacyProfileImported,
}

impl Action {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CleanInstall => "clean-install",
            Self::NativeStatePreserved => "native-state-preserved",
            Self::StaleExportPreserved => "stale-export-preserved",
            Self::ExistingExportImported => "existing-export-imported",
            Self::InterruptedRecovered => "interrupted-recovered",
            Self::LegacyProfileImported => "legacy-profile-imported",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotInfo {
    pub files_copied: usize,
    pub bytes_copied: u64,
    pub content_digest: String,
    pub extracted_entries: usize,
    pub dropped_non_allowlisted: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationInfo {
    pub export_fingerprint: Option<String>,
    pub exported_at_ms: Option<u64>,
    pub imported_at_ms: Option<u64>,
    pub native_updated_at_ms: Option<u64>,
    pub previous_state_replaced: bool,
    pub interruption_recovered: bool,
    pub stale_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightReport {
    pub action: Action,
    pub profile_present: bool,
    pub local_storage_present: bool,
    pub snapshot: Option<SnapshotInfo>,
    pub migration: Option<MigrationInfo>,
    pub warnings: Vec<String>,
    pub ignored_entries: usize,
}

fn warning_label(warning: &ImportWarning) -> &'static str {
    match warning {
        ImportWarning::NonStringEntry { .. } => "non-string-entry",
        ImportWarning::OversizedEntry { .. } => "oversized-entry",
        ImportWarning::MalformedEntry { .. } => "malformed-entry",
        ImportWarning::InvalidFrecencyEntry { .. } => "invalid-frecency-entry",
        ImportWarning::UnknownConfirmationKey { .. } => "unknown-confirmation-key",
        ImportWarning::InvalidConfirmationItem => "invalid-confirmation-item",
    }
}

fn warnings_to_labels(warnings: &[ImportWarning]) -> Vec<String> {
    warnings
        .iter()
        .map(|warning| warning_label(warning).to_string())
        .collect()
}

fn stale_reason_text(reason: StaleExportReason) -> String {
    match reason {
        StaleExportReason::AlreadyImported => "already-imported",
        StaleExportReason::NativeStateNewer => "native-state-newer",
        StaleExportReason::EqualTimestamp => "equal-timestamp",
    }
    .to_string()
}

fn verify_native_state(
    bridge: &PreferenceBridge,
    now_ms: u64,
    expected_updated_at_ms: Option<u64>,
) -> Result<(), PreflightError> {
    let state = bridge.load_native(now_ms).map_err(PreflightError::Bridge)?;
    let Some(state) = state else {
        return Err(PreflightError::StateVerification(
            "native preference state is missing after preflight/import".to_string(),
        ));
    };
    if let Some(expected) = expected_updated_at_ms
        && state.updated_at_ms != expected
    {
        return Err(PreflightError::StateVerification(format!(
            "native state timestamp {} does not match expected {expected}",
            state.updated_at_ms
        )));
    }
    if bridge.journal_path().exists() {
        return Err(PreflightError::StateVerification(
            "preference journal still exists after operation".to_string(),
        ));
    }
    Ok(())
}

fn report_from_outcome(
    action: Action,
    outcome: &ImportOutcome,
    interruption_recovered: bool,
    profile_present: bool,
    local_storage_present: bool,
    snapshot: Option<SnapshotInfo>,
) -> PreflightReport {
    let (
        export_fingerprint,
        exported_at_ms,
        imported_at_ms,
        native_updated_at_ms,
        previous_state_replaced,
        stale_reason,
    ) = match &outcome.status {
        ImportStatus::Imported { report } => (
            Some(report.export_fingerprint.clone()),
            Some(report.exported_at_ms),
            Some(report.imported_at_ms),
            Some(report.native_updated_at_ms),
            report.previous_state_replaced,
            None,
        ),
        ImportStatus::StaleExport {
            reason,
            native_updated_at_ms,
            export_exported_at_ms,
        } => (
            None,
            Some(*export_exported_at_ms),
            None,
            Some(*native_updated_at_ms),
            false,
            Some(stale_reason_text(*reason)),
        ),
        ImportStatus::NativeStateOnly { updated_at_ms } => {
            (None, None, None, Some(*updated_at_ms), false, None)
        }
        ImportStatus::CleanInstall | ImportStatus::BadExport(_) => {
            (None, None, None, outcome.updated_at_ms, false, None)
        }
    };
    PreflightReport {
        action,
        profile_present,
        local_storage_present,
        snapshot,
        migration: Some(MigrationInfo {
            export_fingerprint,
            exported_at_ms,
            imported_at_ms,
            native_updated_at_ms,
            previous_state_replaced,
            interruption_recovered,
            stale_reason,
        }),
        warnings: warnings_to_labels(&outcome.warnings),
        ignored_entries: outcome.ignored_entries,
    }
}

fn verify_export_file_unchanged(path: &Path, expected: &[u8]) -> Result<(), PreflightError> {
    let bytes = fs::read(path).map_err(|error| PreflightError::ExportIo {
        path: path.to_path_buf(),
        operation: "read back raw export",
        message: error.to_string(),
    })?;
    if bytes != expected {
        return Err(PreflightError::StateVerification(
            "raw export bytes changed unexpectedly during import".to_string(),
        ));
    }
    Ok(())
}

fn write_export(path: &Path, bytes: &[u8], replace: bool) -> Result<(), PreflightError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| PreflightError::ExportIo {
            path: path.to_path_buf(),
            operation: "create raw export parent",
            message: "export path has no parent directory".to_string(),
        })?;
    fs::create_dir_all(parent).map_err(|error| PreflightError::ExportIo {
        path: path.to_path_buf(),
        operation: "create raw export directory",
        message: error.to_string(),
    })?;
    let mut temp = tempfile::Builder::new()
        .prefix(".commandeer-preflight-export-")
        .tempfile_in(parent)
        .map_err(|error| PreflightError::ExportIo {
            path: path.to_path_buf(),
            operation: "create raw export temp file",
            message: error.to_string(),
        })?;
    temp.write_all(bytes)
        .map_err(|error| PreflightError::ExportIo {
            path: path.to_path_buf(),
            operation: "write raw export temp file",
            message: error.to_string(),
        })?;
    temp.flush().map_err(|error| PreflightError::ExportIo {
        path: path.to_path_buf(),
        operation: "flush raw export temp file",
        message: error.to_string(),
    })?;
    temp.as_file()
        .sync_all()
        .map_err(|error| PreflightError::ExportIo {
            path: path.to_path_buf(),
            operation: "sync raw export temp file",
            message: error.to_string(),
        })?;
    let persisted = if replace {
        temp.persist(path)
    } else {
        temp.persist_noclobber(path)
    };
    match persisted {
        Ok(_) => Ok(()),
        Err(error)
            if !replace
                && (error.error.kind() == std::io::ErrorKind::AlreadyExists || path.exists()) =>
        {
            Err(PreflightError::ExportConflict {
                path: path.to_path_buf(),
            })
        }
        Err(error) => Err(PreflightError::ExportIo {
            path: path.to_path_buf(),
            operation: "publish raw export",
            message: error.error.to_string(),
        }),
    }
}

fn handle_interrupted(
    config: &PreflightConfig,
    bridge: &PreferenceBridge,
    extractor: &dyn ProfileExtractor,
    now_ms: u64,
) -> Result<PreflightReport, PreflightError> {
    let outcome = bridge.import(now_ms).map_err(PreflightError::Bridge)?;
    match &outcome.status {
        ImportStatus::Imported { report } => {
            verify_native_state(bridge, now_ms, Some(report.native_updated_at_ms))?;
            Ok(report_from_outcome(
                Action::InterruptedRecovered,
                &outcome,
                true,
                false,
                false,
                None,
            ))
        }
        ImportStatus::NativeStateOnly { updated_at_ms } => {
            verify_native_state(bridge, now_ms, Some(*updated_at_ms))?;
            Ok(report_from_outcome(
                Action::InterruptedRecovered,
                &outcome,
                true,
                false,
                false,
                None,
            ))
        }
        ImportStatus::StaleExport {
            native_updated_at_ms,
            ..
        } => {
            verify_native_state(bridge, now_ms, Some(*native_updated_at_ms))?;
            Ok(report_from_outcome(
                Action::InterruptedRecovered,
                &outcome,
                true,
                false,
                false,
                None,
            ))
        }
        ImportStatus::CleanInstall => {
            // Recovery resolved a leftover journal with no state/export; fall
            // through to the ordinary legacy profile path.
            migrate_legacy_profile(config, bridge, extractor, now_ms, true, false)
        }
        ImportStatus::BadExport(reason) => Err(PreflightError::ExportRejected(reason.clone())),
    }
}

/// True when the native state is still exactly what an earlier preflight
/// imported. The native app was then never used: setup failed afterwards, or the
/// user went back to the legacy app, which has the newer preferences.
fn import_is_unused(bridge: &PreferenceBridge, now_ms: u64) -> Result<bool, PreflightError> {
    let state = bridge.load_native(now_ms).map_err(PreflightError::Bridge)?;
    Ok(state.is_some_and(|state| {
        now_ms > state.updated_at_ms
            && state.import.as_ref().is_some_and(|import| {
                state.updated_at_ms == import.imported_at_ms.max(import.exported_at_ms)
            })
    }))
}

fn migrate_legacy_profile(
    config: &PreflightConfig,
    bridge: &PreferenceBridge,
    extractor: &dyn ProfileExtractor,
    now_ms: u64,
    interruption_recovered: bool,
    replace_import: bool,
) -> Result<PreflightReport, PreflightError> {
    let snapshot = match create_snapshot(&config.udf_dir, SnapshotLimits::default())? {
        SnapshotOutcome::NoLegacyProfile {
            udf_present,
            local_storage_present,
        } => {
            let mut report = PreflightReport {
                action: Action::CleanInstall,
                profile_present: udf_present,
                local_storage_present,
                snapshot: None,
                migration: None,
                warnings: Vec::new(),
                ignored_entries: 0,
            };
            if interruption_recovered {
                report.migration = Some(MigrationInfo {
                    export_fingerprint: None,
                    exported_at_ms: None,
                    imported_at_ms: None,
                    native_updated_at_ms: None,
                    previous_state_replaced: false,
                    interruption_recovered: true,
                    stale_reason: None,
                });
            }
            return Ok(report);
        }
        SnapshotOutcome::Snapshot(snapshot) => snapshot,
    };

    let extracted = extractor.extract(&snapshot)?;
    let snapshot_meta = snapshot.metadata().clone();
    // Release the disposable snapshot before publishing migration outputs.
    drop(snapshot);

    let mut entries: BTreeMap<String, String> = BTreeMap::new();
    let mut dropped_non_allowlisted = extracted.dropped_keys;
    for (key, value) in extracted.entries {
        if is_allowlisted_key(&key) {
            entries.insert(key, value);
        } else {
            dropped_non_allowlisted += 1;
        }
    }
    // Defensive invariant: never produce an export with keys outside the
    // preferences bridge's fixed nine-key allowlist.
    debug_assert!(
        entries
            .keys()
            .all(|key| ALLOWLISTED_KEYS.contains(&key.as_str()))
    );

    let document = RawTauriExport::new(TAURI_ORIGIN, now_ms, entries);
    let export_bytes = document
        .to_json_bytes()
        .map_err(|error| PreflightError::ExportInvalid(error.to_string()))?;
    if export_bytes.len() > MAX_EXPORT_BYTES {
        return Err(PreflightError::ExportRejected(BadExportReason::TooLarge {
            max_bytes: MAX_EXPORT_BYTES,
            actual_bytes: export_bytes.len() as u64,
        }));
    }
    verify_export_bytes(&export_bytes, TAURI_ORIGIN, now_ms)
        .map_err(PreflightError::ExportRejected)?;
    let extracted_entry_count = document.entries.len();

    write_export(&config.export_path, &export_bytes, replace_import)?;

    let post_write = bridge.preflight_at(now_ms);
    match post_write.status {
        PreflightStatus::ImportReady {
            native_state_present,
            ..
        } if native_state_present == replace_import => {}
        PreflightStatus::ImportReady { .. } => {
            return Err(PreflightError::StateVerification(
                "native state changed concurrently; refusing to overwrite".to_string(),
            ));
        }
        PreflightStatus::BadExport(reason) => {
            return Err(PreflightError::ExportRejected(reason));
        }
        PreflightStatus::NativeStateError(error) => {
            return Err(PreflightError::NativeStateRejected(error));
        }
        PreflightStatus::Interrupted(_) => {
            return Err(PreflightError::Bridge(
                BridgeError::InterruptionUnrecoverable(
                    "preference transaction was interrupted concurrently".to_string(),
                ),
            ));
        }
        PreflightStatus::CleanInstall => {
            return Err(PreflightError::StateVerification(
                "raw export was not visible after publication".to_string(),
            ));
        }
        PreflightStatus::NativeStateOnly { .. } | PreflightStatus::StaleExport { .. } => {
            return Err(PreflightError::StateVerification(
                "unexpected state became visible after raw export publication".to_string(),
            ));
        }
    }

    let outcome = bridge.import(now_ms).map_err(PreflightError::Bridge)?;
    let ImportStatus::Imported { report } = &outcome.status else {
        return Err(PreflightError::StateVerification(format!(
            "unexpected import outcome after publishing legacy export: {:?}",
            outcome.status
        )));
    };
    verify_native_state(bridge, now_ms, Some(report.native_updated_at_ms))?;
    verify_export_file_unchanged(&config.export_path, &export_bytes)?;

    Ok(PreflightReport {
        action: Action::LegacyProfileImported,
        profile_present: true,
        local_storage_present: true,
        snapshot: Some(SnapshotInfo {
            files_copied: snapshot_meta.files_copied,
            bytes_copied: snapshot_meta.bytes_copied,
            content_digest: snapshot_meta.content_digest,
            extracted_entries: extracted_entry_count,
            dropped_non_allowlisted,
        }),
        migration: Some(MigrationInfo {
            export_fingerprint: Some(report.export_fingerprint.clone()),
            exported_at_ms: Some(report.exported_at_ms),
            imported_at_ms: Some(report.imported_at_ms),
            native_updated_at_ms: Some(report.native_updated_at_ms),
            previous_state_replaced: report.previous_state_replaced,
            interruption_recovered,
            stale_reason: None,
        }),
        warnings: warnings_to_labels(&outcome.warnings),
        ignored_entries: outcome.ignored_entries,
    })
}

/// Run migration preflight with an injected clock and extractor.
pub fn run_preflight(
    config: &PreflightConfig,
    extractor: &dyn ProfileExtractor,
    now_ms: u64,
) -> Result<PreflightReport, PreflightError> {
    let bridge = PreferenceBridge::new(&config.state_path, &config.export_path, TAURI_ORIGIN);
    let preflight = bridge.preflight_at(now_ms);
    if matches!(
        preflight.status,
        PreflightStatus::NativeStateOnly { .. } | PreflightStatus::StaleExport { .. }
    ) && import_is_unused(&bridge, now_ms)?
    {
        let report = migrate_legacy_profile(config, &bridge, extractor, now_ms, false, true)?;
        // Without a legacy profile there is nothing newer to read.
        if report.action != Action::CleanInstall {
            return Ok(report);
        }
    }
    match preflight.status {
        PreflightStatus::NativeStateOnly { updated_at_ms } => {
            verify_native_state(&bridge, now_ms, Some(updated_at_ms))?;
            Ok(PreflightReport {
                action: Action::NativeStatePreserved,
                profile_present: false,
                local_storage_present: false,
                snapshot: None,
                migration: Some(MigrationInfo {
                    export_fingerprint: None,
                    exported_at_ms: None,
                    imported_at_ms: None,
                    native_updated_at_ms: Some(updated_at_ms),
                    previous_state_replaced: false,
                    interruption_recovered: false,
                    stale_reason: None,
                }),
                warnings: Vec::new(),
                ignored_entries: 0,
            })
        }
        PreflightStatus::StaleExport {
            reason,
            native_updated_at_ms,
            export_exported_at_ms,
            export_fingerprint,
        } => {
            verify_native_state(&bridge, now_ms, Some(native_updated_at_ms))?;
            Ok(PreflightReport {
                action: Action::StaleExportPreserved,
                profile_present: false,
                local_storage_present: false,
                snapshot: None,
                migration: Some(MigrationInfo {
                    export_fingerprint: Some(export_fingerprint),
                    exported_at_ms: Some(export_exported_at_ms),
                    imported_at_ms: None,
                    native_updated_at_ms: Some(native_updated_at_ms),
                    previous_state_replaced: false,
                    interruption_recovered: false,
                    stale_reason: Some(stale_reason_text(reason)),
                }),
                warnings: Vec::new(),
                ignored_entries: 0,
            })
        }
        PreflightStatus::ImportReady {
            export_fingerprint,
            exported_at_ms,
            native_state_present,
            warnings,
            ignored_entries,
        } => {
            let outcome = bridge.import(now_ms).map_err(PreflightError::Bridge)?;
            let ImportStatus::Imported { report } = &outcome.status else {
                return Err(PreflightError::StateVerification(format!(
                    "unexpected import outcome for ready existing export: {:?}",
                    outcome.status
                )));
            };
            if report.export_fingerprint != export_fingerprint
                || report.exported_at_ms != exported_at_ms
                || report.previous_state_replaced != native_state_present
            {
                return Err(PreflightError::StateVerification(
                    "existing export import report does not match preflight metadata".to_string(),
                ));
            }
            verify_native_state(&bridge, now_ms, Some(report.native_updated_at_ms))?;
            let mut result = report_from_outcome(
                Action::ExistingExportImported,
                &outcome,
                false,
                false,
                false,
                None,
            );
            result.warnings = warnings_to_labels(&warnings);
            result.ignored_entries = ignored_entries;
            Ok(result)
        }
        PreflightStatus::BadExport(reason) => Err(PreflightError::ExportRejected(reason)),
        PreflightStatus::NativeStateError(error) => Err(PreflightError::NativeStateRejected(error)),
        PreflightStatus::Interrupted(_) => handle_interrupted(config, &bridge, extractor, now_ms),
        PreflightStatus::CleanInstall => {
            migrate_legacy_profile(config, &bridge, extractor, now_ms, false, false)
        }
    }
}

/// Wall-clock helper used by the CLI when no explicit `--now-ms` is supplied.
pub fn current_time_ms() -> u64 {
    unix_time_ms()
}
