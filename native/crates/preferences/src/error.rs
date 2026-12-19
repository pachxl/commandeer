//! Error and rejection types for the preference bridge.

use std::fmt;
use std::path::PathBuf;

/// Why a raw Tauri export was rejected. The native state is never modified
/// when any of these is returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BadExportReason {
    /// The export file exceeds [`crate::MAX_EXPORT_BYTES`].
    TooLarge { max_bytes: usize, actual_bytes: u64 },
    /// The export path exists but could not be opened or read.
    Unreadable(String),
    /// The file is not valid JSON or its top level is not an object.
    MalformedJson(String),
    /// The `format` marker does not name a Commandeer Tauri export.
    WrongFormat,
    /// A syntactically valid export used an unsupported schema version.
    UnsupportedVersion { found: u64 },
    /// The export claimed a different origin than the injected own origin.
    ForeignOrigin { expected: String, found: String },
    /// A required envelope field was missing or had the wrong JSON type.
    InvalidField(&'static str),
    /// `entries` was present but not a JSON object.
    InvalidEntries,
}

impl fmt::Display for BadExportReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge {
                max_bytes,
                actual_bytes,
            } => write!(
                f,
                "export is {actual_bytes} bytes, exceeding the {max_bytes}-byte limit"
            ),
            Self::Unreadable(message) => write!(f, "export could not be read: {message}"),
            Self::MalformedJson(message) => write!(f, "export is not valid JSON: {message}"),
            Self::WrongFormat => write!(f, "export format marker is not recognised"),
            Self::UnsupportedVersion { found } => {
                write!(f, "export schema version {found} is not supported")
            }
            Self::ForeignOrigin { expected, found } => {
                write!(
                    f,
                    "export origin {found:?} does not match expected {expected:?}"
                )
            }
            Self::InvalidField(field) => write!(f, "export field {field:?} is missing or invalid"),
            Self::InvalidEntries => write!(f, "export entries must be a JSON object"),
        }
    }
}

impl std::error::Error for BadExportReason {}

/// Why a native preference state file was rejected. It is deliberately
/// distinct from "file missing" so an unreadable or corrupt profile is never
/// mistaken for a clean install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeStateError {
    Unreadable(String),
    TooLarge { max_bytes: usize, actual_bytes: u64 },
    MalformedJson(String),
    WrongFormat,
    UnsupportedVersion { found: u64 },
    Invalid(String),
}

impl fmt::Display for NativeStateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(message) => write!(f, "native state could not be read: {message}"),
            Self::TooLarge {
                max_bytes,
                actual_bytes,
            } => write!(
                f,
                "native state is {actual_bytes} bytes, exceeding the {max_bytes}-byte limit"
            ),
            Self::MalformedJson(message) => {
                write!(f, "native state is not valid JSON: {message}")
            }
            Self::WrongFormat => write!(f, "native state format marker is not recognised"),
            Self::UnsupportedVersion { found } => {
                write!(f, "native state version {found} is not supported")
            }
            Self::Invalid(message) => write!(f, "native state is invalid: {message}"),
        }
    }
}

impl std::error::Error for NativeStateError {}

/// Failures that prevent the bridge from completing a storage operation.
/// An invalid export is reported as a normal [`crate::ImportStatus::BadExport`]
/// outcome instead, because preserving the existing profile is expected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeError {
    NativeState(NativeStateError),
    Io {
        path: PathBuf,
        operation: &'static str,
        message: String,
    },
    StateTooLarge {
        max_bytes: usize,
        actual_bytes: usize,
    },
    VerificationFailed {
        path: PathBuf,
        message: String,
    },
    InterruptionUnrecoverable(String),
    InvalidConfiguration(String),
}

impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NativeState(error) => write!(f, "{error}"),
            Self::Io {
                path,
                operation,
                message,
            } => write!(f, "{operation} failed for {}: {message}", path.display()),
            Self::StateTooLarge {
                max_bytes,
                actual_bytes,
            } => write!(
                f,
                "native state is {actual_bytes} bytes, exceeding the {max_bytes}-byte limit"
            ),
            Self::VerificationFailed { path, message } => {
                write!(f, "verification failed for {}: {message}", path.display())
            }
            Self::InterruptionUnrecoverable(message) => {
                write!(
                    f,
                    "interrupted preference transaction cannot be recovered: {message}"
                )
            }
            Self::InvalidConfiguration(message) => {
                write!(f, "invalid preference bridge configuration: {message}")
            }
        }
    }
}

impl std::error::Error for BridgeError {}

impl From<NativeStateError> for BridgeError {
    fn from(error: NativeStateError) -> Self {
        Self::NativeState(error)
    }
}
