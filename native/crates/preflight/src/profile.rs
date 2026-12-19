//! Bounded, private, disposable snapshot of the legacy WebView2 profile.
//!
//! The original profile is only ever opened for reading. On Windows each
//! source file is opened with no sharing allowed, which fails closed when the
//! old application (or any other writer) still holds a profile file open. Only
//! the legacy LevelDB directory that stores `localStorage` is copied, inside
//! explicit size/file-count bounds, into a fresh private temporary directory.
//! The temporary directory is removed by RAII (`TempDir` + `Drop` retry).

use std::collections::BTreeSet;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use tempfile::TempDir;

use crate::config::UDF_DIR_NAME;
use crate::error::PreflightError;

/// Hard bounds applied while inspecting and copying the legacy profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotLimits {
    pub max_files: usize,
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
}

impl Default for SnapshotLimits {
    fn default() -> Self {
        Self {
            max_files: 512,
            max_file_bytes: 32 * 1024 * 1024,
            max_total_bytes: 64 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotMetadata {
    pub files_copied: usize,
    pub bytes_copied: u64,
    /// FNV-1a digest of copied file names and bytes (diagnostic only).
    pub content_digest: String,
}

#[derive(Debug)]
pub enum SnapshotOutcome {
    NoLegacyProfile {
        udf_present: bool,
        local_storage_present: bool,
    },
    Snapshot(DisposableSnapshot),
}

/// Private disposable snapshot laid out so `WebView2Extractor` can pass
/// [`DisposableSnapshot::user_data_folder`] as WebView2's user data folder.
/// The copied Chromium profile lives at
/// `<user_data_folder>/EBWebView/Default/Local Storage/leveldb`.
#[derive(Debug)]
pub struct DisposableSnapshot {
    temp: Option<TempDir>,
    user_data_folder: PathBuf,
    leveldb_dir: PathBuf,
    metadata: SnapshotMetadata,
}

impl DisposableSnapshot {
    pub fn user_data_folder(&self) -> &Path {
        &self.user_data_folder
    }

    pub fn leveldb_dir(&self) -> &Path {
        &self.leveldb_dir
    }

    pub fn metadata(&self) -> &SnapshotMetadata {
        &self.metadata
    }

    /// Root of the private temporary snapshot. Exposed for tests/diagnostics.
    pub fn root_path(&self) -> &Path {
        self.user_data_folder
            .parent()
            .expect("snapshot user data folder always has a temp root parent")
    }
}

impl Drop for DisposableSnapshot {
    fn drop(&mut self) {
        if let Some(temp) = self.temp.take() {
            let path = temp.path().to_path_buf();
            drop(temp);
            // A just-closed WebView2 child can briefly retain handles on
            // Windows. Retry a bounded number of times, then let the RAII
            // attempt stand (the location is still a private per-user temp
            // directory and never the original profile).
            for _ in 0..20 {
                if !path.exists() {
                    break;
                }
                let _ = fs::remove_dir_all(&path);
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }
}

pub fn leveldb_path(udf_dir: &Path) -> PathBuf {
    udf_dir
        .join("Default")
        .join("Local Storage")
        .join("leveldb")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpectedDir {
    Missing,
    Directory,
}

fn is_link_or_reparse(metadata: &Metadata) -> bool {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_type().is_symlink()
            || (metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(target_os = "windows"))]
    {
        metadata.file_type().is_symlink()
    }
}

fn inspect_expected_dir(
    path: &Path,
    label: &str,
    io_path: &Path,
) -> Result<ExpectedDir, PreflightError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ExpectedDir::Missing);
        }
        Err(error) => {
            return Err(PreflightError::ProfileIo {
                path: io_path.to_path_buf(),
                operation: "inspect profile directory",
                message: error.to_string(),
            });
        }
    };
    if is_link_or_reparse(&metadata) {
        return Err(PreflightError::ProfileInvalid {
            reason: format!("{label} must not be a symbolic link or reparse point"),
        });
    }
    if !metadata.is_dir() {
        return Err(PreflightError::ProfileInvalid {
            reason: format!("{label} is not a directory"),
        });
    }
    Ok(ExpectedDir::Directory)
}

fn inspect_profile_layout(udf_dir: &Path) -> Result<(bool, bool), PreflightError> {
    if let Some(parent) = udf_dir.parent() {
        match fs::symlink_metadata(parent) {
            Ok(metadata) => {
                if is_link_or_reparse(&metadata) {
                    return Err(PreflightError::ProfileInvalid {
                        reason:
                            "app local data directory must not be a symbolic link or reparse point"
                                .to_string(),
                    });
                }
                if !metadata.is_dir() {
                    return Err(PreflightError::ProfileInvalid {
                        reason: "app local data directory path is not a directory".to_string(),
                    });
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(PreflightError::ProfileIo {
                    path: parent.to_path_buf(),
                    operation: "inspect app local data directory",
                    message: error.to_string(),
                });
            }
        }
    }
    let udf = inspect_expected_dir(udf_dir, "legacy WebView2 user data folder", udf_dir)?;
    if udf == ExpectedDir::Missing {
        return Ok((false, false));
    }
    let default_dir = udf_dir.join("Default");
    if inspect_expected_dir(
        &default_dir,
        "legacy WebView2 Default profile",
        &default_dir,
    )? == ExpectedDir::Missing
    {
        return Ok((true, false));
    }
    let local_storage = default_dir.join("Local Storage");
    if inspect_expected_dir(
        &local_storage,
        "legacy WebView2 Local Storage",
        &local_storage,
    )? == ExpectedDir::Missing
    {
        return Ok((true, false));
    }
    let leveldb = local_storage.join("leveldb");
    if inspect_expected_dir(&leveldb, "legacy WebView2 Local Storage leveldb", &leveldb)?
        == ExpectedDir::Missing
    {
        return Ok((true, false));
    }
    Ok((true, true))
}

fn open_source_exclusive(path: &Path) -> Result<File, PreflightError> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // No sharing: succeeds only if no other handle (the running old app,
        // a browser process, or a holder of LOCK) is open on the file.
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    match options.open(path) {
        Ok(file) => {
            let metadata = file.metadata().map_err(|error| PreflightError::ProfileIo {
                path: path.to_path_buf(),
                operation: "inspect opened profile file",
                message: error.to_string(),
            })?;
            if !metadata.is_file() || is_link_or_reparse(&metadata) {
                return Err(PreflightError::ProfileInvalid {
                    reason: "opened profile entry is not a regular file".to_owned(),
                });
            }
            Ok(file)
        }
        Err(error) => {
            #[cfg(target_os = "windows")]
            {
                const ERROR_SHARING_VIOLATION: i32 = 32;
                const ERROR_LOCK_VIOLATION: i32 = 33;
                if matches!(
                    error.raw_os_error(),
                    Some(ERROR_SHARING_VIOLATION) | Some(ERROR_LOCK_VIOLATION)
                ) {
                    return Err(PreflightError::ProfileLocked {
                        path: path.to_path_buf(),
                    });
                }
            }
            Err(PreflightError::ProfileIo {
                path: path.to_path_buf(),
                operation: "open profile file for exclusive read",
                message: error.to_string(),
            })
        }
    }
}

fn fnv1a_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn copy_bounded(
    source_path: &Path,
    guard: Option<&File>,
    dest_path: &Path,
    limits: SnapshotLimits,
    total_bytes: &mut u64,
    digest: &mut u64,
) -> Result<(usize, u64), PreflightError> {
    let metadata = match fs::symlink_metadata(source_path) {
        Ok(metadata) => metadata,
        Err(error) => {
            return Err(PreflightError::ProfileIo {
                path: source_path.to_path_buf(),
                operation: "inspect profile file",
                message: error.to_string(),
            });
        }
    };
    if is_link_or_reparse(&metadata) {
        return Err(PreflightError::ProfileInvalid {
            reason: format!(
                "profile file {} must not be a symbolic link or reparse point",
                source_path.display()
            ),
        });
    }
    if !metadata.is_file() {
        return Err(PreflightError::ProfileInvalid {
            reason: format!(
                "unexpected non-file entry in legacy Local Storage leveldb: {}",
                source_path.display()
            ),
        });
    }
    if metadata.len() > limits.max_file_bytes {
        return Err(PreflightError::ProfileSnapshotTooLarge {
            reason: format!(
                "file {} is {} bytes, above per-file limit {}",
                source_path.display(),
                metadata.len(),
                limits.max_file_bytes
            ),
        });
    }

    let mut source = if let Some(guard) = guard {
        guard
            .try_clone()
            .map_err(|error| PreflightError::ProfileIo {
                path: source_path.to_path_buf(),
                operation: "duplicate exclusive LevelDB lock handle",
                message: error.to_string(),
            })?
    } else {
        open_source_exclusive(source_path)?
    };
    // Use the opened file metadata so the size/type checks and copy refer to
    // the same handle that holds exclusive access.
    let opened_metadata = source
        .metadata()
        .map_err(|error| PreflightError::ProfileIo {
            path: source_path.to_path_buf(),
            operation: "read profile file metadata",
            message: error.to_string(),
        })?;
    if opened_metadata.len() > limits.max_file_bytes {
        return Err(PreflightError::ProfileSnapshotTooLarge {
            reason: format!(
                "file {} is {} bytes, above per-file limit {}",
                source_path.display(),
                opened_metadata.len(),
                limits.max_file_bytes
            ),
        });
    }

    let mut destination = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest_path)
    {
        Ok(file) => file,
        Err(error) => {
            return Err(PreflightError::ProfileIo {
                path: dest_path.to_path_buf(),
                operation: "create snapshot file",
                message: error.to_string(),
            });
        }
    };

    let mut buffer = [0u8; 64 * 1024];
    let mut file_bytes: u64 = 0;
    loop {
        let read = source
            .read(&mut buffer)
            .map_err(|error| PreflightError::ProfileIo {
                path: source_path.to_path_buf(),
                operation: "read profile file",
                message: error.to_string(),
            })?;
        if read == 0 {
            break;
        }
        file_bytes = file_bytes.saturating_add(read as u64);
        *total_bytes = total_bytes.saturating_add(read as u64);
        if file_bytes > limits.max_file_bytes {
            return Err(PreflightError::ProfileSnapshotTooLarge {
                reason: format!(
                    "file {} grew above per-file limit {}",
                    source_path.display(),
                    limits.max_file_bytes
                ),
            });
        }
        if *total_bytes > limits.max_total_bytes {
            return Err(PreflightError::ProfileSnapshotTooLarge {
                reason: format!(
                    "profile snapshot exceeds total limit {} bytes",
                    limits.max_total_bytes
                ),
            });
        }
        *digest = fnv1a_update(*digest, &buffer[..read]);
        destination
            .write_all(&buffer[..read])
            .map_err(|error| PreflightError::ProfileIo {
                path: dest_path.to_path_buf(),
                operation: "write snapshot file",
                message: error.to_string(),
            })?;
    }
    if file_bytes != opened_metadata.len() {
        return Err(PreflightError::ProfileIo {
            path: source_path.to_path_buf(),
            operation: "verify profile snapshot copy",
            message: format!(
                "copied {file_bytes} bytes but source reported {} bytes",
                opened_metadata.len()
            ),
        });
    }
    destination
        .flush()
        .map_err(|error| PreflightError::ProfileIo {
            path: dest_path.to_path_buf(),
            operation: "flush snapshot file",
            message: error.to_string(),
        })?;
    Ok((1, file_bytes))
}

/// Inspect a validated app-owned legacy UDF path and, if it contains a
/// Local Storage LevelDB, create a bounded private disposable snapshot.
pub fn create_snapshot(
    udf_dir: &Path,
    limits: SnapshotLimits,
) -> Result<SnapshotOutcome, PreflightError> {
    let (udf_present, local_storage_present) = inspect_profile_layout(udf_dir)?;
    if !udf_present {
        return Ok(SnapshotOutcome::NoLegacyProfile {
            udf_present: false,
            local_storage_present: false,
        });
    }
    if !local_storage_present {
        return Ok(SnapshotOutcome::NoLegacyProfile {
            udf_present: true,
            local_storage_present: false,
        });
    }

    let source_leveldb = leveldb_path(udf_dir);
    let lock_path = source_leveldb.join("LOCK");
    // Hold LevelDB's existing lock file without sharing across the entire
    // copy. A WebView that starts during enumeration cannot acquire its lock
    // and write new data between individual file reads.
    let lock_guard = match fs::symlink_metadata(&lock_path) {
        Ok(_) => Some(open_source_exclusive(&lock_path)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(PreflightError::ProfileIo {
                path: lock_path,
                operation: "inspect LevelDB lock file",
                message: error.to_string(),
            });
        }
    };
    let entries = fs::read_dir(&source_leveldb).map_err(|error| PreflightError::ProfileIo {
        path: source_leveldb.clone(),
        operation: "read legacy Local Storage leveldb directory",
        message: error.to_string(),
    })?;

    let mut files: Vec<(String, PathBuf, u64)> = Vec::new();
    let mut seen_names = BTreeSet::new();
    for entry_result in entries {
        let entry = entry_result.map_err(|error| PreflightError::ProfileIo {
            path: source_leveldb.clone(),
            operation: "read legacy Local Storage leveldb entry",
            message: error.to_string(),
        })?;
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            return Err(PreflightError::ProfileInvalid {
                reason: "legacy Local Storage leveldb contains a non-UTF-8 file name".to_string(),
            });
        };
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.contains('/')
            || name.contains('\\')
        {
            return Err(PreflightError::ProfileInvalid {
                reason: "legacy Local Storage leveldb contains an unsafe file name".to_string(),
            });
        }
        if !seen_names.insert(name.to_string()) {
            return Err(PreflightError::ProfileInvalid {
                reason: format!("duplicate legacy Local Storage leveldb entry {name:?}"),
            });
        }
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path).map_err(|error| PreflightError::ProfileIo {
            path: path.clone(),
            operation: "inspect legacy Local Storage leveldb entry",
            message: error.to_string(),
        })?;
        if is_link_or_reparse(&metadata) {
            return Err(PreflightError::ProfileInvalid {
                reason: format!(
                    "legacy Local Storage leveldb entry {name:?} must not be a symlink or reparse point"
                ),
            });
        }
        if !metadata.is_file() {
            return Err(PreflightError::ProfileInvalid {
                reason: format!(
                    "legacy Local Storage leveldb entry {name:?} is not a regular file"
                ),
            });
        }
        if files.len() >= limits.max_files {
            return Err(PreflightError::ProfileSnapshotTooLarge {
                reason: format!(
                    "legacy Local Storage leveldb contains more than {} files",
                    limits.max_files
                ),
            });
        }
        files.push((name.to_string(), path, metadata.len()));
    }

    let current_entry = files
        .iter()
        .find(|(name, _, _)| name.eq_ignore_ascii_case("CURRENT"));
    let manifest_names: Vec<&str> = files
        .iter()
        .filter(|(name, _, _)| {
            name.len() > "MANIFEST-".len() && name.to_ascii_uppercase().starts_with("MANIFEST-")
        })
        .map(|(name, _, _)| name.as_str())
        .collect();
    let Some((_, current_path, current_size)) = current_entry else {
        return Err(PreflightError::ProfileInvalid {
            reason: "legacy Local Storage leveldb is incomplete (missing CURRENT); refusing to treat it as empty".to_string(),
        });
    };
    if manifest_names.is_empty() {
        return Err(PreflightError::ProfileInvalid {
            reason: "legacy Local Storage leveldb is incomplete (missing MANIFEST-*); refusing to treat it as empty".to_string(),
        });
    }
    if *current_size > 256 {
        return Err(PreflightError::ProfileInvalid {
            reason: "legacy Local Storage leveldb CURRENT file is oversized".to_string(),
        });
    }
    let mut current_file = open_source_exclusive(current_path)?;
    let mut current_bytes = Vec::new();
    (&mut current_file)
        .take(257)
        .read_to_end(&mut current_bytes)
        .map_err(|error| PreflightError::ProfileIo {
            path: current_path.clone(),
            operation: "read legacy Local Storage CURRENT file",
            message: error.to_string(),
        })?;
    if current_bytes.len() > 256 {
        return Err(PreflightError::ProfileInvalid {
            reason: "legacy Local Storage leveldb CURRENT file is oversized".to_string(),
        });
    }
    let current_text =
        std::str::from_utf8(&current_bytes).map_err(|_| PreflightError::ProfileInvalid {
            reason: "legacy Local Storage leveldb CURRENT file is not valid UTF-8".to_string(),
        })?;
    let manifest_ref = current_text.trim_end_matches(['\r', '\n']);
    if manifest_ref.is_empty() || !manifest_names.contains(&manifest_ref) {
        return Err(PreflightError::ProfileInvalid {
            reason: "legacy Local Storage leveldb CURRENT does not reference an existing MANIFEST-* file"
                .to_string(),
        });
    }
    // Release the exclusive validation handle before the snapshot copy opens
    // CURRENT again with no-sharing access.
    drop(current_file);
    drop(current_bytes);
    let declared_total: u64 = files
        .iter()
        .try_fold(0u64, |sum, (_, _, size)| sum.checked_add(*size))
        .ok_or_else(|| PreflightError::ProfileSnapshotTooLarge {
            reason: "legacy Local Storage leveldb size overflow".to_string(),
        })?;
    if declared_total > limits.max_total_bytes {
        return Err(PreflightError::ProfileSnapshotTooLarge {
            reason: format!(
                "legacy Local Storage leveldb is {declared_total} bytes, above total limit {}",
                limits.max_total_bytes
            ),
        });
    }
    files.sort_by(|left, right| left.0.cmp(&right.0));

    let temp = tempfile::Builder::new()
        .prefix("commandeer-preflight-")
        .tempdir()
        .map_err(|error| PreflightError::ProfileIo {
            path: udf_dir.to_path_buf(),
            operation: "create private snapshot directory",
            message: error.to_string(),
        })?;
    let temp_root = temp.path().to_path_buf();
    let user_data_folder = temp_root.join("udf");
    let snapshot_udf = user_data_folder.join(UDF_DIR_NAME);
    let snapshot_leveldb = snapshot_udf
        .join("Default")
        .join("Local Storage")
        .join("leveldb");
    fs::create_dir_all(&snapshot_leveldb).map_err(|error| PreflightError::ProfileIo {
        path: snapshot_leveldb.clone(),
        operation: "create snapshot profile directories",
        message: error.to_string(),
    })?;

    let mut files_copied = 0usize;
    let mut bytes_copied = 0u64;
    let mut digest: u64 = 0xcbf2_9ce4_8422_2325;
    for (name, source_path, _) in &files {
        let dest_path = snapshot_leveldb.join(name);
        let (count, bytes) = copy_bounded(
            source_path,
            name.eq_ignore_ascii_case("LOCK")
                .then_some(lock_guard.as_ref())
                .flatten(),
            &dest_path,
            limits,
            &mut bytes_copied,
            &mut digest,
        )?;
        files_copied += count;
        digest = fnv1a_update(digest, name.as_bytes());
        digest = fnv1a_update(digest, &bytes.to_le_bytes());
    }

    Ok(SnapshotOutcome::Snapshot(DisposableSnapshot {
        temp: Some(temp),
        user_data_folder,
        leveldb_dir: snapshot_leveldb,
        metadata: SnapshotMetadata {
            files_copied,
            bytes_copied,
            content_digest: format!("{digest:016x}"),
        },
    }))
}
