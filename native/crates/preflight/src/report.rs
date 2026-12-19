//! JSON report document written by the installer preflight helper.
//!
//! Reports contain paths, classifications, counts, fingerprints and error
//! codes only — never raw preference values, localStorage payloads, clipboard
//! content or unrelated profile data.

use std::fs;
use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::config::{PreflightConfig, TAURI_ORIGIN};
use crate::error::PreflightError;
use crate::runner::PreflightReport;

pub const REPORT_FORMAT: &str = "commandeer.migration-preflight-report";
pub const REPORT_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportDocument {
    pub format: String,
    pub version: u32,
    pub ok: bool,
    pub action: String,
    pub origin: String,
    pub install_dir: Option<String>,
    pub legacy_version: Option<String>,
    pub data_dir: String,
    pub local_data_dir: String,
    pub udf_dir: String,
    pub state_path: String,
    pub export_path: String,
    pub checked_at_ms: u64,
    pub profile_present: bool,
    pub local_storage_present: bool,
    pub snapshot: Option<SnapshotReport>,
    pub migration: Option<MigrationReport>,
    pub warnings: Vec<String>,
    pub ignored_entries: usize,
    pub error: Option<ErrorReport>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotReport {
    pub files_copied: usize,
    pub bytes_copied: u64,
    pub content_digest: String,
    pub extracted_entries: usize,
    pub dropped_non_allowlisted: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MigrationReport {
    pub export_fingerprint: Option<String>,
    pub exported_at_ms: Option<u64>,
    pub imported_at_ms: Option<u64>,
    pub native_updated_at_ms: Option<u64>,
    pub previous_state_replaced: bool,
    pub interruption_recovered: bool,
    pub stale_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorReport {
    pub code: String,
}

impl ReportDocument {
    pub fn success(config: &PreflightConfig, checked_at_ms: u64, report: &PreflightReport) -> Self {
        let snapshot = report.snapshot.as_ref().map(SnapshotReport::from);
        Self {
            format: REPORT_FORMAT.to_string(),
            version: REPORT_VERSION,
            ok: true,
            action: report.action.as_str().to_string(),
            origin: TAURI_ORIGIN.to_string(),
            install_dir: config.install_dir.as_deref().map(path_text),
            legacy_version: config.legacy_version.clone(),
            data_dir: path_text(&config.data_dir),
            local_data_dir: path_text(&config.local_data_dir),
            udf_dir: path_text(&config.udf_dir),
            state_path: path_text(&config.state_path),
            export_path: path_text(&config.export_path),
            checked_at_ms,
            profile_present: report.profile_present,
            local_storage_present: report.local_storage_present,
            snapshot,
            migration: report.migration.as_ref().map(|migration| MigrationReport {
                export_fingerprint: migration.export_fingerprint.clone(),
                exported_at_ms: migration.exported_at_ms,
                imported_at_ms: migration.imported_at_ms,
                native_updated_at_ms: migration.native_updated_at_ms,
                previous_state_replaced: migration.previous_state_replaced,
                interruption_recovered: migration.interruption_recovered,
                stale_reason: migration.stale_reason.clone(),
            }),
            warnings: report.warnings.clone(),
            ignored_entries: report.ignored_entries,
            error: None,
        }
    }

    pub fn failure(config: &PreflightConfig, checked_at_ms: u64, error: &PreflightError) -> Self {
        Self {
            format: REPORT_FORMAT.to_string(),
            version: REPORT_VERSION,
            ok: false,
            action: "failed".to_string(),
            origin: TAURI_ORIGIN.to_string(),
            install_dir: config.install_dir.as_deref().map(path_text),
            legacy_version: config.legacy_version.clone(),
            data_dir: path_text(&config.data_dir),
            local_data_dir: path_text(&config.local_data_dir),
            udf_dir: path_text(&config.udf_dir),
            state_path: path_text(&config.state_path),
            export_path: path_text(&config.export_path),
            checked_at_ms,
            profile_present: false,
            local_storage_present: false,
            snapshot: None,
            migration: None,
            warnings: Vec::new(),
            ignored_entries: 0,
            // Only the stable error code is persisted: Display text can embed
            // raw values from malformed JSON, which a saved report must not keep.
            error: Some(ErrorReport {
                code: error.code().to_string(),
            }),
        }
    }
}

impl From<&crate::runner::SnapshotInfo> for SnapshotReport {
    fn from(info: &crate::runner::SnapshotInfo) -> Self {
        Self {
            files_copied: info.files_copied,
            bytes_copied: info.bytes_copied,
            content_digest: info.content_digest.clone(),
            extracted_entries: info.extracted_entries,
            dropped_non_allowlisted: info.dropped_non_allowlisted,
        }
    }
}

fn path_text(path: &std::path::Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Atomic report write (same directory temp file + flush + sync + replace).
pub fn write_report(path: &Path, document: &ReportDocument) -> Result<(), PreflightError> {
    let mut bytes =
        serde_json::to_vec_pretty(document).map_err(|error| PreflightError::ReportIo {
            path: path.to_path_buf(),
            message: format!("serialize report: {error}"),
        })?;
    bytes.push(b'\n');
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| PreflightError::ReportIo {
            path: path.to_path_buf(),
            message: "report path has no parent directory".to_string(),
        })?;
    fs::create_dir_all(parent).map_err(|error| PreflightError::ReportIo {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    let mut temp = tempfile::Builder::new()
        .prefix(".commandeer-preflight-report-")
        .tempfile_in(parent)
        .map_err(|error| PreflightError::ReportIo {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
    temp.write_all(&bytes)
        .map_err(|error| PreflightError::ReportIo {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
    temp.flush().map_err(|error| PreflightError::ReportIo {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    temp.as_file()
        .sync_all()
        .map_err(|error| PreflightError::ReportIo {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
    temp.persist(path)
        .map_err(|error| PreflightError::ReportIo {
            path: path.to_path_buf(),
            message: error.error.to_string(),
        })?;
    Ok(())
}
