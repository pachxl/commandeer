//! Installer-only, read-only migration preflight helper for legacy Tauri
//! WebView2 preferences on Windows.
//!
//! This crate is separate from the GPUI application runtime. It validates
//! app-owned `dev.commandeer` profile paths, takes a bounded private
//! disposable snapshot of the quiescent legacy WebView2 Local Storage LevelDB,
//! extracts only the fixed allowlisted own-origin keys through a folder-mapped
//! WebView2 page, and drives `commandeer-preferences`'s `PreferenceBridge`.
//! Any lock, copy, extraction, schema, import or verification failure returns
//! an error (nonzero process exit) before the installer mutates the old app.

pub mod config;
pub mod error;
pub mod extractor;
pub mod profile;
pub mod report;
pub mod runner;
#[cfg(target_os = "windows")]
mod webview2;

pub use config::{
    APP_IDENTIFIER, CliArgs, LEGACY_APP_IDENTIFIER, NATIVE_STATE_FILE, PreflightConfig,
    RAW_EXPORT_FILE, TAURI_ORIGIN, UDF_DIR_NAME, parse_cli,
};
pub use error::PreflightError;
pub use extractor::{EXTRACT_MESSAGE_KIND, ExtractedEntries, ProfileExtractor, WebView2Extractor};
pub use profile::{
    DisposableSnapshot, SnapshotLimits, SnapshotMetadata, SnapshotOutcome, create_snapshot,
};
pub use report::{REPORT_FORMAT, REPORT_VERSION, ReportDocument, write_report};
pub use runner::{
    Action, MigrationInfo, PreflightReport, SnapshotInfo, current_time_ms, run_preflight,
};
