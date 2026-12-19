//! File-backed bridge with explicit paths, atomic writes and recovery.
//!
//! Every public operation takes a [`PreferenceBridge`] built from three
//! injected inputs: the native state file path, the raw export file path, and
//! the exact expected Tauri own-origin. No environment, application-data,
//! browser or WebView paths are discovered or opened here.
//!
//! Writes use a same-directory temp file, fsync and atomic replace. An import
//! or native save first writes a sibling journal and rotates the previous state
//! into a sibling backup. If the process is interrupted between any two steps,
//! the next preflight reports [`PreflightStatus::Interrupted`] and the next
//! import/save resolves the journal before continuing:
//! - state already matches the journal target -> committed, remove journal;
//! - old state still valid -> rolled back/uncommitted, remove journal;
//! - state missing/corrupt with a valid backup -> restore backup.

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use crate::error::{BadExportReason, BridgeError, NativeStateError};
use crate::export::{ImportWarning, VerifiedExport, verify_export_bytes};
use crate::model::{ImportProvenance, NativeUiPreferences, NativeUiState};
use crate::state::{encode_native_state_bytes, parse_native_state_bytes};
use crate::{MAX_EXPORT_BYTES, MAX_JOURNAL_BYTES, MAX_NATIVE_STATE_BYTES, SCHEMA_VERSION};

const JOURNAL_FORMAT: &str = "commandeer.preference-transaction";
const JOURNAL_VERSION: u32 = SCHEMA_VERSION;

/// Current wall-clock time in Unix milliseconds.
pub fn unix_time_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn fnv1a_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn path_key(path: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        path.to_path_buf()
    }
}

fn path_lock(path: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let key = path_key(path);
    let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|error| error.into_inner());
    guard
        .entry(key)
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

fn io_error(path: &Path, operation: &'static str, error: impl std::fmt::Display) -> BridgeError {
    BridgeError::Io {
        path: path.to_path_buf(),
        operation,
        message: error.to_string(),
    }
}

fn atomic_write_bytes(path: &Path, contents: &[u8]) -> Result<(), BridgeError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| {
            BridgeError::InvalidConfiguration(format!("{} has no parent directory", path.display()))
        })?;
    fs::create_dir_all(parent).map_err(|error| io_error(parent, "create directory", error))?;

    let mut temp = tempfile::Builder::new()
        .prefix(".commandeer-pref-tmp-")
        .tempfile_in(parent)
        .map_err(|error| io_error(path, "create temp file", error))?;
    temp.write_all(contents)
        .map_err(|error| io_error(path, "write temp file", error))?;
    temp.flush()
        .map_err(|error| io_error(path, "flush temp file", error))?;
    temp.as_file()
        .sync_all()
        .map_err(|error| io_error(path, "sync temp file", error))?;
    temp.persist(path)
        .map_err(|error| io_error(path, "replace file", error.error))?;

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fs::File::open(parent)
        .and_then(|dir| dir.sync_all())
        .map_err(|error| io_error(parent, "sync directory", error))?;

    Ok(())
}

enum FileRead {
    Missing,
    Bytes(Vec<u8>),
    TooLarge { actual_bytes: u64 },
    Unreadable(String),
}

fn read_limited(path: &Path, max_bytes: usize) -> FileRead {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return FileRead::Missing,
        Err(error) => return FileRead::Unreadable(error.to_string()),
    };
    if let Ok(metadata) = file.metadata()
        && metadata.len() > max_bytes as u64
    {
        return FileRead::TooLarge {
            actual_bytes: metadata.len(),
        };
    }
    let mut bytes = Vec::new();
    let limit = (max_bytes as u64).saturating_add(1);
    match file.take(limit).read_to_end(&mut bytes) {
        Ok(_) if bytes.len() > max_bytes => FileRead::TooLarge {
            actual_bytes: bytes.len() as u64,
        },
        Ok(_) => FileRead::Bytes(bytes),
        Err(error) => FileRead::Unreadable(error.to_string()),
    }
}

fn remove_file_optional(path: &Path) -> Result<(), BridgeError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_error(path, "remove file", error)),
    }
}

/// Whether a journal was written for an import or for a native state save.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JournalKind {
    Import,
    Save,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TransactionJournal {
    format: String,
    version: u32,
    kind: JournalKind,
    target_state_fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    export_fingerprint: Option<String>,
    started_at_ms: u64,
    had_previous_state: bool,
}

fn parse_journal(bytes: &[u8]) -> Option<TransactionJournal> {
    let journal: TransactionJournal = serde_json::from_slice(bytes).ok()?;
    if journal.format != JOURNAL_FORMAT
        || journal.version != JOURNAL_VERSION
        || journal.target_state_fingerprint.is_empty()
        || journal.target_state_fingerprint.len() > 128
    {
        return None;
    }
    Some(journal)
}

/// Why a valid export was not applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaleExportReason {
    /// The exact same export bytes were already imported.
    AlreadyImported,
    /// Native state has a strictly newer timestamp.
    NativeStateNewer,
    /// Native state and export have the same timestamp.
    EqualTimestamp,
}

/// Read-only description of an unfinished journal found by preflight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterruptionInfo {
    pub journal_present: bool,
    pub journal_valid: bool,
    pub kind: Option<JournalKind>,
    pub state_present: bool,
    pub state_valid: bool,
    /// True when the native state already contains the journal's target bytes.
    pub target_applied: bool,
    pub backup_present: bool,
    pub backup_valid: bool,
    pub had_previous_state: bool,
    pub export_fingerprint: Option<String>,
}

/// How an interrupted transaction was resolved before continuing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InterruptionRecovery {
    /// The state write had completed before the journal was removed.
    CompletedCommittedWrite { kind: Option<JournalKind> },
    /// The previous valid state was still in place; the journal was discarded.
    RolledBackUncommittedWrite { kind: Option<JournalKind> },
    /// The primary state was missing/corrupt and the last backup was restored.
    RestoredBackup { kind: Option<JournalKind> },
    /// The leftover journal itself was unreadable; it was discarded.
    DiscardedInvalidJournal,
}

/// Result of the read-only preflight used by an installer-side caller.
#[derive(Debug, Clone, PartialEq)]
pub struct PreflightReport {
    pub status: PreflightStatus,
}

impl PreflightReport {
    pub fn is_clean_install(&self) -> bool {
        matches!(self.status, PreflightStatus::CleanInstall)
    }

    pub fn is_import_ready(&self) -> bool {
        matches!(self.status, PreflightStatus::ImportReady { .. })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum PreflightStatus {
    /// Neither native state nor an export exists. Safe fresh defaults.
    CleanInstall,
    /// A valid export should be applied (to a fresh or older native state).
    ImportReady {
        export_fingerprint: String,
        exported_at_ms: u64,
        native_state_present: bool,
        warnings: Vec<ImportWarning>,
        ignored_entries: usize,
    },
    /// Native state exists and no export was supplied. Use the native state.
    NativeStateOnly { updated_at_ms: u64 },
    /// A valid export is older than or already applied to valid native state.
    StaleExport {
        reason: StaleExportReason,
        native_updated_at_ms: u64,
        export_exported_at_ms: u64,
        export_fingerprint: String,
    },
    /// An export path exists but is invalid/unreadable; never treated as clean.
    BadExport(BadExportReason),
    /// Native state exists but is invalid/unreadable; never overwritten.
    NativeStateError(NativeStateError),
    /// A previous journal/temp transaction was interrupted and needs recovery.
    Interrupted(InterruptionInfo),
}

/// Detailed report for a successful import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportReport {
    pub export_fingerprint: String,
    pub exported_at_ms: u64,
    pub imported_at_ms: u64,
    pub native_updated_at_ms: u64,
    pub previous_state_replaced: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ImportStatus {
    CleanInstall,
    Imported {
        report: ImportReport,
    },
    NativeStateOnly {
        updated_at_ms: u64,
    },
    StaleExport {
        reason: StaleExportReason,
        native_updated_at_ms: u64,
        export_exported_at_ms: u64,
    },
    BadExport(BadExportReason),
}

/// Effective preferences and classification of one importer invocation.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportOutcome {
    pub status: ImportStatus,
    /// Effective preferences after the call: imported/native preferences, or
    /// defaults when a clean install or bad export has no native state.
    pub preferences: NativeUiPreferences,
    pub updated_at_ms: Option<u64>,
    pub import: Option<ImportProvenance>,
    /// Set when a prior interrupted transaction was resolved during this call.
    pub interruption: Option<InterruptionRecovery>,
    pub warnings: Vec<ImportWarning>,
    pub ignored_entries: usize,
}

enum ExportRead {
    Missing,
    Bad(BadExportReason),
    Verified(VerifiedExport),
}

/// File-backed preference bridge bound to explicit injected paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreferenceBridge {
    state_path: PathBuf,
    export_path: PathBuf,
    expected_origin: String,
}

impl PreferenceBridge {
    /// Bind to explicit paths and the exact Tauri origin expected in exports.
    /// No defaults are resolved from the environment or OS profile.
    pub fn new(
        state_path: impl Into<PathBuf>,
        export_path: impl Into<PathBuf>,
        expected_origin: impl Into<String>,
    ) -> Self {
        Self {
            state_path: state_path.into(),
            export_path: export_path.into(),
            expected_origin: expected_origin.into(),
        }
    }

    pub fn state_path(&self) -> &Path {
        &self.state_path
    }

    pub fn export_path(&self) -> &Path {
        &self.export_path
    }

    pub fn expected_origin(&self) -> &str {
        &self.expected_origin
    }

    /// Sibling transaction journal derived from the injected state path.
    pub fn journal_path(&self) -> PathBuf {
        append_suffix(&self.state_path, ".journal.json")
    }

    /// Sibling last-good backup derived from the injected state path.
    pub fn backup_path(&self) -> PathBuf {
        append_suffix(&self.state_path, ".bak.json")
    }

    fn validate_config(&self) -> Result<(), BridgeError> {
        if self.state_path.as_os_str().is_empty() {
            return Err(BridgeError::InvalidConfiguration(
                "native state path must not be empty".to_string(),
            ));
        }
        if self.export_path.as_os_str().is_empty() {
            return Err(BridgeError::InvalidConfiguration(
                "export path must not be empty".to_string(),
            ));
        }
        if self.expected_origin.is_empty() || self.expected_origin.len() > 512 {
            return Err(BridgeError::InvalidConfiguration(
                "expected origin must be a non-empty origin string".to_string(),
            ));
        }
        Ok(())
    }

    /// Read-only preflight at the current wall clock.
    pub fn preflight(&self) -> PreflightReport {
        self.preflight_at(unix_time_ms())
    }

    /// Read-only preflight with an injected clock. Performs no writes.
    pub fn preflight_at(&self, now_ms: u64) -> PreflightReport {
        let lock = path_lock(&self.state_path);
        let _guard = lock.lock().unwrap_or_else(|error| error.into_inner());
        PreflightReport {
            status: self.preflight_unlocked(now_ms),
        }
    }

    fn preflight_unlocked(&self, now_ms: u64) -> PreflightStatus {
        if self.validate_config().is_err() {
            return PreflightStatus::NativeStateError(NativeStateError::Invalid(
                "invalid preference bridge configuration".to_string(),
            ));
        }
        if let Some(info) = self.inspect_interruption(now_ms) {
            return PreflightStatus::Interrupted(info);
        }

        let state = match self.load_state_unlocked(now_ms) {
            Ok(state) => state,
            Err(BridgeError::NativeState(error)) => {
                return PreflightStatus::NativeStateError(error);
            }
            Err(other) => {
                return PreflightStatus::NativeStateError(NativeStateError::Unreadable(
                    other.to_string(),
                ));
            }
        };

        match self.read_export_unlocked(now_ms) {
            ExportRead::Missing => match state {
                Some(state) => PreflightStatus::NativeStateOnly {
                    updated_at_ms: state.updated_at_ms,
                },
                None => PreflightStatus::CleanInstall,
            },
            ExportRead::Bad(reason) => PreflightStatus::BadExport(reason),
            ExportRead::Verified(verified) => {
                if let Some(state) = state {
                    match compare_export_to_state(&verified, &state) {
                        Some(reason) => PreflightStatus::StaleExport {
                            reason,
                            native_updated_at_ms: state.updated_at_ms,
                            export_exported_at_ms: verified.exported_at_ms,
                            export_fingerprint: verified.fingerprint,
                        },
                        None => PreflightStatus::ImportReady {
                            export_fingerprint: verified.fingerprint,
                            exported_at_ms: verified.exported_at_ms,
                            native_state_present: true,
                            warnings: verified.warnings,
                            ignored_entries: verified.ignored_entries,
                        },
                    }
                } else {
                    PreflightStatus::ImportReady {
                        export_fingerprint: verified.fingerprint,
                        exported_at_ms: verified.exported_at_ms,
                        native_state_present: false,
                        warnings: verified.warnings,
                        ignored_entries: verified.ignored_entries,
                    }
                }
            }
        }
    }

    /// Import a raw export at the current wall clock.
    pub fn import_now(&self) -> Result<ImportOutcome, BridgeError> {
        self.import(unix_time_ms())
    }

    /// Import a raw export with an injected clock. Idempotent: repeating the
    /// same export after success reports a stale/already-imported outcome
    /// without rewriting files. A prior interrupted transaction is recovered
    /// first and reported in [`ImportOutcome::interruption`].
    pub fn import(&self, now_ms: u64) -> Result<ImportOutcome, BridgeError> {
        self.validate_config()?;
        let lock = path_lock(&self.state_path);
        let _guard = lock.lock().unwrap_or_else(|error| error.into_inner());
        self.import_unlocked(now_ms)
    }

    fn import_unlocked(&self, now_ms: u64) -> Result<ImportOutcome, BridgeError> {
        let interruption = self.recover_interrupted_unlocked(now_ms)?;
        let state = self.load_state_unlocked(now_ms)?;

        let outcome_from_state = |status: ImportStatus,
                                  state: Option<&NativeUiState>,
                                  warnings: Vec<ImportWarning>,
                                  ignored_entries: usize| {
            match state {
                Some(state) => ImportOutcome {
                    status,
                    preferences: state.preferences.clone(),
                    updated_at_ms: Some(state.updated_at_ms),
                    import: state.import.clone(),
                    interruption: interruption.clone(),
                    warnings,
                    ignored_entries,
                },
                None => ImportOutcome {
                    status,
                    preferences: NativeUiPreferences::default(),
                    updated_at_ms: None,
                    import: None,
                    interruption: interruption.clone(),
                    warnings,
                    ignored_entries,
                },
            }
        };

        match self.read_export_unlocked(now_ms) {
            ExportRead::Missing => {
                let status = match &state {
                    Some(state) => ImportStatus::NativeStateOnly {
                        updated_at_ms: state.updated_at_ms,
                    },
                    None => ImportStatus::CleanInstall,
                };
                Ok(outcome_from_state(status, state.as_ref(), Vec::new(), 0))
            }
            ExportRead::Bad(reason) => Ok(outcome_from_state(
                ImportStatus::BadExport(reason),
                state.as_ref(),
                Vec::new(),
                0,
            )),
            ExportRead::Verified(verified) => {
                if let Some(current) = &state
                    && let Some(reason) = compare_export_to_state(&verified, current)
                {
                    let status = ImportStatus::StaleExport {
                        reason,
                        native_updated_at_ms: current.updated_at_ms,
                        export_exported_at_ms: verified.exported_at_ms,
                    };
                    return Ok(outcome_from_state(
                        status,
                        Some(current),
                        verified.warnings,
                        verified.ignored_entries,
                    ));
                }

                let VerifiedExport {
                    origin,
                    exported_at_ms,
                    fingerprint,
                    preferences,
                    ignored_entries,
                    warnings,
                } = verified;
                let mut preferences = preferences;
                preferences.sanitize(now_ms as f64);
                let provenance = ImportProvenance {
                    export_fingerprint: fingerprint.clone(),
                    exported_at_ms,
                    imported_at_ms: now_ms,
                    origin,
                };
                let new_state = NativeUiState {
                    updated_at_ms: now_ms.max(exported_at_ms),
                    preferences,
                    import: Some(provenance.clone()),
                };
                let previous_state_replaced = state.is_some();
                let saved = self.write_transaction_unlocked(
                    &new_state,
                    now_ms,
                    JournalKind::Import,
                    Some(&fingerprint),
                )?;
                let report = ImportReport {
                    export_fingerprint: fingerprint,
                    exported_at_ms,
                    imported_at_ms: now_ms,
                    native_updated_at_ms: saved.updated_at_ms,
                    previous_state_replaced,
                };
                Ok(ImportOutcome {
                    status: ImportStatus::Imported { report },
                    preferences: saved.preferences,
                    updated_at_ms: Some(saved.updated_at_ms),
                    import: saved.import,
                    interruption,
                    warnings,
                    ignored_entries,
                })
            }
        }
    }

    /// Read native state without repairing journals. Prefer [`Self::preflight`]
    /// when an installer needs to detect an interrupted transaction.
    pub fn load_native_now(&self) -> Result<Option<NativeUiState>, BridgeError> {
        self.load_native(unix_time_ms())
    }

    pub fn load_native(&self, now_ms: u64) -> Result<Option<NativeUiState>, BridgeError> {
        self.validate_config()?;
        let lock = path_lock(&self.state_path);
        let _guard = lock.lock().unwrap_or_else(|error| error.into_inner());
        self.load_state_unlocked(now_ms)
    }

    /// Persist the complete native state atomically with journal/backup
    /// recovery. Existing corrupt or unsupported native state is never
    /// overwritten.
    pub fn save_native(
        &self,
        state: &NativeUiState,
        now_ms: u64,
    ) -> Result<NativeUiState, BridgeError> {
        self.validate_config()?;
        let lock = path_lock(&self.state_path);
        let _guard = lock.lock().unwrap_or_else(|error| error.into_inner());
        let _ = self.recover_interrupted_unlocked(now_ms)?;
        self.write_transaction_unlocked(state, now_ms, JournalKind::Save, None)
    }

    /// Atomically load-modify-write native preferences while retaining import
    /// provenance. Creates fresh default state if none exists.
    pub fn update_native(
        &self,
        now_ms: u64,
        update: impl FnOnce(&mut NativeUiPreferences),
    ) -> Result<NativeUiState, BridgeError> {
        self.validate_config()?;
        let lock = path_lock(&self.state_path);
        let _guard = lock.lock().unwrap_or_else(|error| error.into_inner());
        let _ = self.recover_interrupted_unlocked(now_ms)?;
        let mut existing = self.load_state_unlocked(now_ms)?;
        if existing.is_none() {
            // Creating default state here would make an export that startup
            // could not read yet look stale for good.
            let _ = self.import_unlocked(now_ms)?;
            existing = self.load_state_unlocked(now_ms)?;
        }
        let mut state = existing.unwrap_or_else(|| NativeUiState {
            updated_at_ms: now_ms,
            preferences: NativeUiPreferences::default(),
            import: None,
        });
        update(&mut state.preferences);
        state.preferences.sanitize(now_ms as f64);
        state.updated_at_ms = now_ms.max(state.updated_at_ms);
        self.write_transaction_unlocked(&state, now_ms, JournalKind::Save, None)
    }

    fn load_state_unlocked(&self, now_ms: u64) -> Result<Option<NativeUiState>, BridgeError> {
        match read_limited(&self.state_path, MAX_NATIVE_STATE_BYTES) {
            FileRead::Missing => Ok(None),
            FileRead::Unreadable(message) => Err(BridgeError::NativeState(
                NativeStateError::Unreadable(message),
            )),
            FileRead::TooLarge { actual_bytes } => {
                Err(BridgeError::NativeState(NativeStateError::TooLarge {
                    max_bytes: MAX_NATIVE_STATE_BYTES,
                    actual_bytes,
                }))
            }
            FileRead::Bytes(bytes) => parse_native_state_bytes(&bytes, now_ms)
                .map(Some)
                .map_err(BridgeError::NativeState),
        }
    }

    fn read_export_unlocked(&self, now_ms: u64) -> ExportRead {
        match read_limited(&self.export_path, MAX_EXPORT_BYTES) {
            FileRead::Missing => ExportRead::Missing,
            FileRead::Unreadable(message) => ExportRead::Bad(BadExportReason::Unreadable(message)),
            FileRead::TooLarge { actual_bytes } => ExportRead::Bad(BadExportReason::TooLarge {
                max_bytes: MAX_EXPORT_BYTES,
                actual_bytes,
            }),
            FileRead::Bytes(bytes) => {
                match verify_export_bytes(&bytes, &self.expected_origin, now_ms) {
                    Ok(verified) => ExportRead::Verified(verified),
                    Err(reason) => ExportRead::Bad(reason),
                }
            }
        }
    }

    fn inspect_interruption(&self, now_ms: u64) -> Option<InterruptionInfo> {
        let journal_read = read_limited(&self.journal_path(), MAX_JOURNAL_BYTES);
        if matches!(journal_read, FileRead::Missing) {
            return None;
        }
        let journal = match &journal_read {
            FileRead::Bytes(bytes) => parse_journal(bytes),
            _ => None,
        };

        let state_read = read_limited(&self.state_path, MAX_NATIVE_STATE_BYTES);
        let (state_present, state_valid, state_fingerprint) = match &state_read {
            FileRead::Missing => (false, false, None),
            FileRead::Bytes(bytes) => (
                true,
                parse_native_state_bytes(bytes, now_ms).is_ok(),
                Some(fnv1a_hex(bytes)),
            ),
            _ => (true, false, None),
        };
        let target_applied = journal.as_ref().is_some_and(|journal| {
            state_valid
                && state_fingerprint.as_deref() == Some(journal.target_state_fingerprint.as_str())
        });

        let backup_read = read_limited(&self.backup_path(), MAX_NATIVE_STATE_BYTES);
        let (backup_present, backup_valid) = match backup_read {
            FileRead::Missing => (false, false),
            FileRead::Bytes(bytes) => (true, parse_native_state_bytes(&bytes, now_ms).is_ok()),
            _ => (true, false),
        };

        Some(InterruptionInfo {
            journal_present: true,
            journal_valid: journal.is_some(),
            kind: journal.as_ref().map(|journal| journal.kind),
            state_present,
            state_valid,
            target_applied,
            backup_present,
            backup_valid,
            had_previous_state: journal
                .as_ref()
                .is_some_and(|journal| journal.had_previous_state),
            export_fingerprint: journal
                .as_ref()
                .and_then(|journal| journal.export_fingerprint.clone()),
        })
    }

    fn recover_interrupted_unlocked(
        &self,
        now_ms: u64,
    ) -> Result<Option<InterruptionRecovery>, BridgeError> {
        let journal_path = self.journal_path();
        let journal_read = read_limited(&journal_path, MAX_JOURNAL_BYTES);
        if matches!(journal_read, FileRead::Missing) {
            return Ok(None);
        }
        let journal = match &journal_read {
            FileRead::Bytes(bytes) => parse_journal(bytes),
            _ => None,
        };
        let journal_kind = journal.as_ref().map(|journal| journal.kind);

        let state_read = read_limited(&self.state_path, MAX_NATIVE_STATE_BYTES);
        let state_valid = match &state_read {
            FileRead::Bytes(bytes) => parse_native_state_bytes(bytes, now_ms).is_ok(),
            _ => false,
        };
        let state_fingerprint = match &state_read {
            FileRead::Bytes(bytes) => Some(fnv1a_hex(bytes)),
            _ => None,
        };

        if let Some(journal) = &journal
            && state_valid
            && state_fingerprint.as_deref() == Some(journal.target_state_fingerprint.as_str())
        {
            remove_file_optional(&journal_path)?;
            return Ok(Some(InterruptionRecovery::CompletedCommittedWrite {
                kind: journal_kind,
            }));
        }

        if state_valid {
            remove_file_optional(&journal_path)?;
            return Ok(Some(match journal_kind {
                Some(kind) => InterruptionRecovery::RolledBackUncommittedWrite { kind: Some(kind) },
                None => InterruptionRecovery::DiscardedInvalidJournal,
            }));
        }

        let backup_read = read_limited(&self.backup_path(), MAX_NATIVE_STATE_BYTES);
        if let FileRead::Bytes(backup_bytes) = backup_read
            && parse_native_state_bytes(&backup_bytes, now_ms).is_ok()
        {
            atomic_write_bytes(&self.state_path, &backup_bytes)?;
            match read_limited(&self.state_path, MAX_NATIVE_STATE_BYTES) {
                FileRead::Bytes(current) if current == backup_bytes => {}
                _ => {
                    return Err(BridgeError::VerificationFailed {
                        path: self.state_path.clone(),
                        message: "restored backup did not match after atomic replace".to_string(),
                    });
                }
            }
            remove_file_optional(&journal_path)?;
            return Ok(Some(InterruptionRecovery::RestoredBackup {
                kind: journal_kind,
            }));
        }

        match state_read {
            FileRead::Missing => {
                if journal
                    .as_ref()
                    .is_some_and(|journal| journal.had_previous_state)
                {
                    return Err(BridgeError::InterruptionUnrecoverable(
                        "previous native state and backup are both missing".to_string(),
                    ));
                }
                remove_file_optional(&journal_path)?;
                Ok(Some(match journal_kind {
                    Some(kind) => {
                        InterruptionRecovery::RolledBackUncommittedWrite { kind: Some(kind) }
                    }
                    None => InterruptionRecovery::DiscardedInvalidJournal,
                }))
            }
            FileRead::Bytes(bytes) => {
                let error = parse_native_state_bytes(&bytes, now_ms)
                    .err()
                    .unwrap_or_else(|| {
                        NativeStateError::Invalid("corrupt native state".to_string())
                    });
                Err(BridgeError::NativeState(error))
            }
            FileRead::TooLarge { actual_bytes } => {
                Err(BridgeError::NativeState(NativeStateError::TooLarge {
                    max_bytes: MAX_NATIVE_STATE_BYTES,
                    actual_bytes,
                }))
            }
            FileRead::Unreadable(message) => Err(BridgeError::NativeState(
                NativeStateError::Unreadable(message),
            )),
        }
    }

    fn write_transaction_unlocked(
        &self,
        state: &NativeUiState,
        now_ms: u64,
        kind: JournalKind,
        export_fingerprint: Option<&str>,
    ) -> Result<NativeUiState, BridgeError> {
        if !matches!(
            read_limited(&self.journal_path(), MAX_JOURNAL_BYTES),
            FileRead::Missing
        ) {
            return Err(BridgeError::InterruptionUnrecoverable(
                "a transaction journal already exists; run preflight/import recovery first"
                    .to_string(),
            ));
        }

        let previous_bytes = match read_limited(&self.state_path, MAX_NATIVE_STATE_BYTES) {
            FileRead::Missing => None,
            FileRead::Unreadable(message) => {
                return Err(BridgeError::NativeState(NativeStateError::Unreadable(
                    message,
                )));
            }
            FileRead::TooLarge { actual_bytes } => {
                return Err(BridgeError::NativeState(NativeStateError::TooLarge {
                    max_bytes: MAX_NATIVE_STATE_BYTES,
                    actual_bytes,
                }));
            }
            FileRead::Bytes(bytes) => {
                parse_native_state_bytes(&bytes, now_ms).map_err(BridgeError::NativeState)?;
                Some(bytes)
            }
        };

        let normalized = state.normalized(now_ms);
        let new_bytes = encode_native_state_bytes(&normalized, now_ms)?;
        let target_state_fingerprint = fnv1a_hex(&new_bytes);
        let journal = TransactionJournal {
            format: JOURNAL_FORMAT.to_string(),
            version: JOURNAL_VERSION,
            kind,
            target_state_fingerprint,
            export_fingerprint: export_fingerprint.map(str::to_string),
            started_at_ms: now_ms,
            had_previous_state: previous_bytes.is_some(),
        };
        let mut journal_bytes = serde_json::to_vec_pretty(&journal).map_err(|error| {
            BridgeError::InvalidConfiguration(format!("failed to serialize journal: {error}"))
        })?;
        journal_bytes.push(b'\n');
        atomic_write_bytes(&self.journal_path(), &journal_bytes)?;

        if let Some(previous) = &previous_bytes {
            if let Err(error) = atomic_write_bytes(&self.backup_path(), previous) {
                let _ = remove_file_optional(&self.journal_path());
                return Err(error);
            }
        } else {
            let _ = remove_file_optional(&self.backup_path());
        }

        // Failure here deliberately leaves the journal and backup in place so
        // the next preflight classifies the interruption and recovery can
        // safely retry with the old state intact.
        atomic_write_bytes(&self.state_path, &new_bytes)?;

        match read_limited(&self.state_path, MAX_NATIVE_STATE_BYTES) {
            FileRead::Bytes(current) if current == new_bytes => {}
            FileRead::Bytes(_) => {
                return Err(BridgeError::VerificationFailed {
                    path: self.state_path.clone(),
                    message: "state bytes differ after atomic replace".to_string(),
                });
            }
            _ => {
                return Err(BridgeError::VerificationFailed {
                    path: self.state_path.clone(),
                    message: "state could not be read back after atomic replace".to_string(),
                });
            }
        }

        remove_file_optional(&self.journal_path())?;
        Ok(normalized)
    }
}

fn compare_export_to_state(
    verified: &VerifiedExport,
    state: &NativeUiState,
) -> Option<StaleExportReason> {
    if state
        .import
        .as_ref()
        .is_some_and(|import| import.export_fingerprint == verified.fingerprint)
    {
        return Some(StaleExportReason::AlreadyImported);
    }
    if verified.exported_at_ms < state.updated_at_ms {
        Some(StaleExportReason::NativeStateNewer)
    } else if verified.exported_at_ms == state.updated_at_ms {
        Some(StaleExportReason::EqualTimestamp)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::RawTauriExport;
    use crate::{EXPORT_FORMAT, SCHEMA_VERSION};
    use std::collections::BTreeMap;

    const ORIGIN: &str = "http://tauri.localhost";

    struct Profile {
        _dir: tempfile::TempDir,
        bridge: PreferenceBridge,
        export_path: PathBuf,
        state_path: PathBuf,
    }

    impl Profile {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().to_path_buf();
            let state_path = root.join("data").join("ui-preferences.json");
            let export_path = root.join("data").join("tauri-export.json");
            let bridge = PreferenceBridge::new(&state_path, &export_path, ORIGIN);
            Self {
                _dir: dir,
                bridge,
                export_path,
                state_path,
            }
        }

        fn write_export(&self, exported_at_ms: u64, last: &str, game_mode: &str) {
            fs::create_dir_all(self.export_path.parent().unwrap()).unwrap();
            let mut entries = BTreeMap::new();
            entries.insert("commandeer:last".to_string(), last.to_string());
            entries.insert("commandeer:gamemode".to_string(), game_mode.to_string());
            let document = RawTauriExport::new(ORIGIN, exported_at_ms, entries);
            fs::write(&self.export_path, document.to_json_bytes().unwrap()).unwrap();
        }

        fn state_bytes(&self) -> Vec<u8> {
            fs::read(&self.state_path).unwrap()
        }

        fn write_journal(
            &self,
            kind: JournalKind,
            target_state_fingerprint: String,
            had_previous_state: bool,
            export_fingerprint: Option<String>,
        ) {
            let journal = TransactionJournal {
                format: JOURNAL_FORMAT.to_string(),
                version: JOURNAL_VERSION,
                kind,
                target_state_fingerprint,
                export_fingerprint,
                started_at_ms: 9000,
                had_previous_state,
            };
            let mut bytes = serde_json::to_vec_pretty(&journal).unwrap();
            bytes.push(b'\n');
            fs::create_dir_all(self.state_path.parent().unwrap()).unwrap();
            fs::write(self.bridge.journal_path(), bytes).unwrap();
        }
    }

    #[test]
    fn first_native_write_imports_a_pending_export() {
        let profile = Profile::new();
        profile.write_export(1000, "first", "true");
        let state = profile
            .bridge
            .update_native(2000, |preferences| {
                preferences.suppress_confirmation("synthetic");
            })
            .unwrap();
        assert_eq!(state.preferences.last_command.as_deref(), Some("first"));
        assert!(state.preferences.game_mode);
        assert!(state.import.is_some());
    }

    #[test]
    fn recovers_committed_write_left_with_journal() {
        let profile = Profile::new();
        profile.write_export(1000, "first", "true");
        let imported = profile.bridge.import(2000).unwrap();
        let state_before = profile.state_bytes();
        profile.write_journal(
            JournalKind::Import,
            fnv1a_hex(&state_before),
            true,
            imported
                .import
                .as_ref()
                .map(|import| import.export_fingerprint.clone()),
        );

        let report = profile.bridge.preflight_at(2500);
        let PreflightStatus::Interrupted(info) = report.status else {
            panic!("expected Interrupted, got {report:?}");
        };
        assert!(info.journal_present);
        assert!(info.journal_valid);
        assert_eq!(info.kind, Some(JournalKind::Import));
        assert!(info.state_present);
        assert!(info.state_valid);
        assert!(info.target_applied);
        assert!(!info.backup_present);

        let outcome = profile.bridge.import(3000).unwrap();
        assert_eq!(
            outcome.interruption,
            Some(InterruptionRecovery::CompletedCommittedWrite {
                kind: Some(JournalKind::Import)
            })
        );
        assert_eq!(
            outcome.status,
            ImportStatus::StaleExport {
                reason: StaleExportReason::AlreadyImported,
                native_updated_at_ms: 2000,
                export_exported_at_ms: 1000,
            }
        );
        assert_eq!(outcome.preferences.last_command.as_deref(), Some("first"));
        assert!(!profile.bridge.journal_path().exists());
        assert_eq!(profile.state_bytes(), state_before);
    }

    #[test]
    fn rolls_back_uncommitted_write_when_old_state_is_valid() {
        let profile = Profile::new();
        profile.write_export(1000, "first", "true");
        profile.bridge.import(2000).unwrap();
        let state_before = profile.state_bytes();
        profile.write_journal(JournalKind::Import, "deadbeefdeadbeef".into(), true, None);

        assert!(matches!(
            profile.bridge.preflight_at(2500).status,
            PreflightStatus::Interrupted(InterruptionInfo {
                target_applied: false,
                state_valid: true,
                ..
            })
        ));
        let outcome = profile.bridge.import(3000).unwrap();
        assert_eq!(
            outcome.interruption,
            Some(InterruptionRecovery::RolledBackUncommittedWrite {
                kind: Some(JournalKind::Import)
            })
        );
        assert_eq!(profile.state_bytes(), state_before);
        assert!(!profile.bridge.journal_path().exists());
        assert_eq!(outcome.preferences.last_command.as_deref(), Some("first"));
    }

    #[test]
    fn restores_backup_when_interrupted_state_is_corrupt_and_export_is_bad() {
        let profile = Profile::new();
        profile.write_export(1000, "first", "true");
        profile.bridge.import(2000).unwrap();
        let good_state = profile.state_bytes();
        fs::write(profile.bridge.backup_path(), &good_state).unwrap();
        fs::write(&profile.state_path, b"{corrupt state").unwrap();
        profile.write_journal(JournalKind::Import, "deadbeefdeadbeef".into(), true, None);
        // Bad export lets the test inspect the recovered state without a new
        // import overwriting it.
        fs::write(&profile.export_path, b"{bad export").unwrap();

        let report = profile.bridge.preflight_at(3000);
        let PreflightStatus::Interrupted(info) = report.status else {
            panic!("expected Interrupted, got {report:?}");
        };
        assert!(info.state_present);
        assert!(!info.state_valid);
        assert!(info.backup_present);
        assert!(info.backup_valid);
        assert!(!info.target_applied);

        let outcome = profile.bridge.import(3000).unwrap();
        assert_eq!(
            outcome.interruption,
            Some(InterruptionRecovery::RestoredBackup {
                kind: Some(JournalKind::Import)
            })
        );
        assert!(matches!(outcome.status, ImportStatus::BadExport(_)));
        assert_eq!(outcome.preferences.last_command.as_deref(), Some("first"));
        assert_eq!(profile.state_bytes(), good_state);
        assert!(!profile.bridge.journal_path().exists());
    }

    #[test]
    fn fresh_interrupted_import_without_previous_state_retries_cleanly() {
        let profile = Profile::new();
        profile.write_export(1000, "first", "true");
        profile.write_journal(JournalKind::Import, "deadbeefdeadbeef".into(), false, None);

        // No state and no backup existed before the interrupted fresh import.
        assert!(matches!(
            profile.bridge.preflight_at(1500).status,
            PreflightStatus::Interrupted(InterruptionInfo {
                state_present: false,
                had_previous_state: false,
                ..
            })
        ));
        let outcome = profile.bridge.import(2000).unwrap();
        assert_eq!(
            outcome.interruption,
            Some(InterruptionRecovery::RolledBackUncommittedWrite {
                kind: Some(JournalKind::Import)
            })
        );
        assert!(matches!(outcome.status, ImportStatus::Imported { .. }));
        assert_eq!(outcome.preferences.last_command.as_deref(), Some("first"));
        assert!(!profile.bridge.journal_path().exists());
    }

    #[test]
    fn discards_invalid_journal_and_then_uses_valid_native_state() {
        let profile = Profile::new();
        profile.write_export(1000, "first", "true");
        profile.bridge.import(2000).unwrap();
        let state_before = profile.state_bytes();
        fs::write(profile.bridge.journal_path(), b"{not a journal").unwrap();

        assert!(matches!(
            profile.bridge.preflight_at(2500).status,
            PreflightStatus::Interrupted(InterruptionInfo {
                journal_valid: false,
                state_valid: true,
                ..
            })
        ));
        fs::remove_file(&profile.export_path).unwrap();
        let outcome = profile.bridge.import(3000).unwrap();
        assert_eq!(
            outcome.interruption,
            Some(InterruptionRecovery::DiscardedInvalidJournal)
        );
        assert!(matches!(
            outcome.status,
            ImportStatus::NativeStateOnly { .. }
        ));
        assert_eq!(outcome.preferences.last_command.as_deref(), Some("first"));
        assert_eq!(profile.state_bytes(), state_before);
        assert!(!profile.bridge.journal_path().exists());
    }

    #[test]
    fn missing_previous_state_with_backup_restores_backup() {
        let profile = Profile::new();
        profile.write_export(1000, "first", "true");
        profile.bridge.import(2000).unwrap();
        let good = profile.state_bytes();
        fs::remove_file(&profile.state_path).unwrap();
        fs::write(profile.bridge.backup_path(), &good).unwrap();
        profile.write_journal(JournalKind::Save, "deadbeefdeadbeef".into(), true, None);
        fs::remove_file(&profile.export_path).unwrap();

        let outcome = profile.bridge.import(3000).unwrap();
        assert_eq!(
            outcome.interruption,
            Some(InterruptionRecovery::RestoredBackup {
                kind: Some(JournalKind::Save)
            })
        );
        assert!(matches!(
            outcome.status,
            ImportStatus::NativeStateOnly { .. }
        ));
        assert_eq!(profile.state_bytes(), good);
        assert!(!profile.bridge.journal_path().exists());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn failed_atomic_replace_leaves_journal_old_state_and_retry_completes() {
        let profile = Profile::new();
        profile.write_export(1000, "first", "true");
        profile.bridge.import(2000).unwrap();
        let old_state = profile.state_bytes();

        profile.write_export(5000, "second", "false");
        let original_permissions = fs::metadata(&profile.state_path).unwrap().permissions();
        let mut readonly = original_permissions.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&profile.state_path, readonly).unwrap();

        let error = profile.bridge.import(6000).unwrap_err();
        assert!(matches!(error, BridgeError::Io { .. }));
        assert_eq!(profile.state_bytes(), old_state);
        assert!(profile.bridge.journal_path().exists());
        assert!(profile.bridge.backup_path().exists());
        assert!(matches!(
            profile.bridge.preflight_at(6000).status,
            PreflightStatus::Interrupted(InterruptionInfo {
                state_valid: true,
                target_applied: false,
                ..
            })
        ));

        fs::set_permissions(&profile.state_path, original_permissions).unwrap();
        let retry = profile.bridge.import(6000).unwrap();
        assert_eq!(
            retry.interruption,
            Some(InterruptionRecovery::RolledBackUncommittedWrite {
                kind: Some(JournalKind::Import)
            })
        );
        assert!(matches!(retry.status, ImportStatus::Imported { .. }));
        assert_eq!(retry.preferences.last_command.as_deref(), Some("second"));
        assert!(!retry.preferences.game_mode);
        assert!(!profile.bridge.journal_path().exists());
        assert_eq!(fs::read(profile.bridge.backup_path()).unwrap(), old_state);
    }

    #[test]
    fn save_failure_recovers_before_next_save() {
        let profile = Profile::new();
        profile.write_export(1000, "first", "true");
        profile.bridge.import(2000).unwrap();
        let mut next = profile.bridge.load_native(2500).unwrap().unwrap();
        next.preferences.last_command = Some("native-edit".into());
        next.updated_at_ms = 3000;

        // Simulate an interruption after the journal was written but before
        // the state replace by writing the journal manually and leaving the
        // old state valid. The next save must resolve it and succeed.
        profile.write_journal(JournalKind::Save, "deadbeefdeadbeef".into(), true, None);
        let saved = profile.bridge.save_native(&next, 3000).unwrap();
        assert_eq!(
            saved.preferences.last_command.as_deref(),
            Some("native-edit")
        );
        assert!(!profile.bridge.journal_path().exists());
        assert_eq!(
            profile
                .bridge
                .load_native(3000)
                .unwrap()
                .unwrap()
                .preferences
                .last_command
                .as_deref(),
            Some("native-edit")
        );
    }

    #[test]
    fn missing_previous_state_and_backup_is_unrecoverable_not_fresh() {
        let profile = Profile::new();
        profile.write_journal(JournalKind::Import, "deadbeefdeadbeef".into(), true, None);
        let report = profile.bridge.preflight_at(1000);
        assert!(matches!(report.status, PreflightStatus::Interrupted(_)));
        let error = profile.bridge.import(1000).unwrap_err();
        assert!(matches!(error, BridgeError::InterruptionUnrecoverable(_)));
        assert!(!profile.state_path.exists());
    }

    #[test]
    fn journal_format_round_trips() {
        let journal = TransactionJournal {
            format: JOURNAL_FORMAT.to_string(),
            version: JOURNAL_VERSION,
            kind: JournalKind::Save,
            target_state_fingerprint: "0123456789abcdef".into(),
            export_fingerprint: None,
            started_at_ms: 1,
            had_previous_state: false,
        };
        let bytes = serde_json::to_vec(&journal).unwrap();
        assert!(parse_journal(&bytes).is_some());
    }

    #[test]
    fn export_empty_entries_is_valid_default_preferences() {
        let profile = Profile::new();
        fs::create_dir_all(profile.export_path.parent().unwrap()).unwrap();
        let bytes = serde_json::to_vec(&serde_json::json!({
            "format": EXPORT_FORMAT,
            "version": SCHEMA_VERSION,
            "origin": ORIGIN,
            "exportedAtMs": 1,
            "entries": {}
        }))
        .unwrap();
        fs::write(&profile.export_path, bytes).unwrap();
        let outcome = profile.bridge.import(2).unwrap();
        assert!(matches!(outcome.status, ImportStatus::Imported { .. }));
        assert!(!outcome.preferences.game_mode);
        assert!(outcome.preferences.visibility.web_search);
        assert!(outcome.preferences.visibility.system_stats);
    }
}
