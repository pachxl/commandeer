//! Fail-closed error taxonomy for the installer preflight helper.

use std::fmt;
use std::path::PathBuf;

use commandeer_preferences::{BadExportReason, BridgeError, NativeStateError};

/// Errors that must abort installer preflight with a nonzero exit code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreflightError {
    Usage(String),
    PathNotAppOwned {
        field: &'static str,
        reason: String,
    },
    PathConflict {
        detail: String,
    },
    ProfileInvalid {
        reason: String,
    },
    ProfileLocked {
        path: PathBuf,
    },
    ProfileSnapshotTooLarge {
        reason: String,
    },
    ProfileIo {
        path: PathBuf,
        operation: &'static str,
        message: String,
    },
    ExtractorUnavailable(String),
    ExtractorRuntime(String),
    ExtractorProtocol(String),
    ExtractorTimeout,
    ExportRejected(BadExportReason),
    ExportInvalid(String),
    ExportConflict {
        path: PathBuf,
    },
    ExportIo {
        path: PathBuf,
        operation: &'static str,
        message: String,
    },
    NativeStateRejected(NativeStateError),
    Bridge(BridgeError),
    StateVerification(String),
    ReportIo {
        path: PathBuf,
        message: String,
    },
}

impl PreflightError {
    /// Stable machine-readable code written to the report.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Usage(_) => "invalid-arguments",
            Self::PathNotAppOwned { .. } => "path-not-app-owned",
            Self::PathConflict { .. } => "path-conflict",
            Self::ProfileInvalid { .. } => "profile-invalid",
            Self::ProfileLocked { .. } => "profile-locked",
            Self::ProfileSnapshotTooLarge { .. } => "profile-snapshot-too-large",
            Self::ProfileIo { .. } => "profile-io",
            Self::ExtractorUnavailable(_) => "extractor-unavailable",
            Self::ExtractorRuntime(_) => "extractor-runtime",
            Self::ExtractorProtocol(_) => "extractor-protocol",
            Self::ExtractorTimeout => "extractor-timeout",
            Self::ExportRejected(_) => "export-rejected",
            Self::ExportInvalid(_) => "export-invalid",
            Self::ExportConflict { .. } => "export-conflict",
            Self::ExportIo { .. } => "export-io",
            Self::NativeStateRejected(_) => "native-state-rejected",
            Self::Bridge(_) => "bridge-error",
            Self::StateVerification(_) => "state-verification",
            Self::ReportIo { .. } => "report-io",
        }
    }

    /// Nonzero process exit code. Usage errors use 2, operational failures 1.
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Usage(_) => 2,
            _ => 1,
        }
    }
}

impl fmt::Display for PreflightError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usage(message) => write!(f, "{message}"),
            Self::PathNotAppOwned { field, reason } => {
                write!(f, "{field} is not an accepted app-owned path: {reason}")
            }
            Self::PathConflict { detail } => write!(f, "conflicting paths: {detail}"),
            Self::ProfileInvalid { reason } => {
                write!(f, "legacy WebView2 profile is invalid: {reason}")
            }
            Self::ProfileLocked { path } => write!(
                f,
                "legacy WebView2 profile is in use or locked: {}",
                path.display()
            ),
            Self::ProfileSnapshotTooLarge { reason } => {
                write!(f, "legacy profile snapshot exceeds bounds: {reason}")
            }
            Self::ProfileIo {
                path,
                operation,
                message,
            } => write!(f, "{operation} failed for {}: {message}", path.display()),
            Self::ExtractorUnavailable(message) => {
                write!(f, "preference extractor unavailable: {message}")
            }
            Self::ExtractorRuntime(message) => {
                write!(f, "preference extractor runtime failed: {message}")
            }
            Self::ExtractorProtocol(message) => {
                write!(f, "preference extractor rejected the result: {message}")
            }
            Self::ExtractorTimeout => {
                write!(
                    f,
                    "preference extractor timed out before returning preferences"
                )
            }
            Self::ExportRejected(reason) => write!(f, "raw preference export rejected: {reason}"),
            Self::ExportInvalid(message) => {
                write!(f, "raw preference export could not be produced: {message}")
            }
            Self::ExportConflict { path } => write!(
                f,
                "refusing to overwrite an export that appeared at {}",
                path.display()
            ),
            Self::ExportIo {
                path,
                operation,
                message,
            } => write!(f, "{operation} failed for {}: {message}", path.display()),
            Self::NativeStateRejected(error) => {
                write!(f, "native preference state is invalid: {error}")
            }
            Self::Bridge(error) => write!(f, "preference bridge failed: {error}"),
            Self::StateVerification(message) => {
                write!(f, "native preference state verification failed: {message}")
            }
            Self::ReportIo { path, message } => {
                write!(
                    f,
                    "failed to write preflight report {}: {message}",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for PreflightError {}

impl From<BridgeError> for PreflightError {
    fn from(error: BridgeError) -> Self {
        Self::Bridge(error)
    }
}
