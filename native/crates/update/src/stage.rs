//! Temp-path atomic staging and recovery for verified installer bytes.
//!
//! Staging writes to a uniquely named temporary file in the destination
//! directory, flushes and syncs it, then atomically replaces the final
//! installer path (`tempfile` uses `MoveFileExW(MOVEFILE_REPLACE_EXISTING)` on
//! Windows). Interrupted temporary files are recoverable/cleanable, and a
//! previously staged installer is re-verified before reuse on retry.

use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use semver::Version;

use crate::verify::SignatureVerifier;

const TEMP_PREFIX: &str = ".commandeer-update-";
const TEMP_SUFFIX: &str = ".tmp";
const INSTALLER_PREFIX: &str = "commandeer-";
const INSTALLER_SUFFIX: &str = "-windows-x64-setup.exe";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedInstaller {
    pub version: Version,
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StagedRecovery {
    /// An existing staged installer verified against the candidate signature.
    Reused(StagedInstaller),
    /// Nothing was staged for this version.
    None,
    /// The existing staged file failed verification and was removed.
    DiscardedCorrupt,
}

#[derive(Debug, Clone)]
pub struct Staging {
    dir: PathBuf,
}

#[derive(Debug)]
pub enum StageError {
    Io(io::Error),
}

impl fmt::Display for StageError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "update staging I/O error: {error}"),
        }
    }
}

impl std::error::Error for StageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
        }
    }
}

impl From<io::Error> for StageError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl Staging {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Deterministic final path matching the release asset naming convention.
    /// `Version` cannot contain path separators, so the filename is safe.
    pub fn installer_path(&self, version: &Version) -> PathBuf {
        self.dir
            .join(format!("{INSTALLER_PREFIX}{version}{INSTALLER_SUFFIX}"))
    }

    /// Atomically stage installer bytes: temporary file in the same directory,
    /// write + flush + sync, then replace the final path in one rename.
    pub fn stage(&self, version: &Version, bytes: &[u8]) -> Result<StagedInstaller, StageError> {
        fs::create_dir_all(&self.dir)?;
        let path = self.installer_path(version);
        let mut temp = tempfile::Builder::new()
            .prefix(TEMP_PREFIX)
            .suffix(TEMP_SUFFIX)
            .tempfile_in(&self.dir)?;
        temp.write_all(bytes)?;
        temp.flush()?;
        temp.as_file().sync_all()?;
        temp.persist(&path)
            .map_err(|error| StageError::Io(error.error))?;
        Ok(StagedInstaller {
            version: version.clone(),
            path,
        })
    }

    /// Remove temporary files left by interrupted staging writes. Unrelated
    /// files and final installer paths are untouched.
    pub fn clean_stale_temps(&self) -> Result<usize, StageError> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error.into()),
        };
        let mut removed = 0;
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(TEMP_PREFIX) && name.ends_with(TEMP_SUFFIX) {
                match fs::remove_file(entry.path()) {
                    Ok(()) => removed += 1,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
        Ok(removed)
    }

    /// Recover an installer staged by a previous attempt for `version`.
    ///
    /// Stale temp files are cleaned best-effort. An existing final file is
    /// re-verified with `verifier` and `signature_b64`; a valid file is reused
    /// without network access, while a corrupt file is removed so the caller
    /// re-downloads instead of applying it.
    pub fn recover(
        &self,
        version: &Version,
        signature_b64: &str,
        verifier: &SignatureVerifier,
    ) -> Result<StagedRecovery, StageError> {
        let _ = self.clean_stale_temps();
        let path = self.installer_path(version);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(StagedRecovery::None);
            }
            Err(error) => return Err(error.into()),
        };
        if verifier.verify(&bytes, signature_b64).is_ok() {
            return Ok(StagedRecovery::Reused(StagedInstaller {
                version: version.clone(),
                path,
            }));
        }
        match fs::remove_file(&path) {
            Ok(()) => Ok(StagedRecovery::DiscardedCorrupt),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Ok(StagedRecovery::DiscardedCorrupt)
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Remove staged installers at or below `current_version` (already applied
    /// before this run) and stale temp files. Unrelated files are left alone.
    pub fn cleanup_applied(&self, current_version: &Version) -> Result<usize, StageError> {
        let mut removed = self.clean_stale_temps()?;
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(removed),
            Err(error) => return Err(error.into()),
        };
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let Some(version_text) = name
                .strip_prefix(INSTALLER_PREFIX)
                .and_then(|rest| rest.strip_suffix(INSTALLER_SUFFIX))
            else {
                continue;
            };
            let Ok(version) = Version::parse(version_text) else {
                continue;
            };
            if version <= *current_version {
                match fs::remove_file(entry.path()) {
                    Ok(()) => removed += 1,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{fixture_signature, fixture_verifier};

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn stages_bytes_atomically_and_leaves_no_temp_files() {
        let root = tempfile::tempdir().unwrap();
        let staging = Staging::new(root.path().join("nested").join("updates"));

        let staged = staging.stage(&version("1.2.3"), b"first").unwrap();
        assert_eq!(staged.version, version("1.2.3"));
        assert_eq!(staged.path, staging.installer_path(&version("1.2.3")));
        assert_eq!(fs::read(&staged.path).unwrap(), b"first");

        let replaced = staging.stage(&version("1.2.3"), b"second").unwrap();
        assert_eq!(replaced.path, staged.path);
        assert_eq!(fs::read(&replaced.path).unwrap(), b"second");

        let names: Vec<_> = fs::read_dir(staging.dir())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1);
        assert!(names[0].to_str().unwrap().ends_with(INSTALLER_SUFFIX));
    }

    #[test]
    fn recovers_only_a_verified_staged_installer() {
        let root = tempfile::tempdir().unwrap();
        let staging = Staging::new(root.path());
        let verifier = fixture_verifier();
        let signature = fixture_signature();

        assert_eq!(
            staging
                .recover(&version("1.2.3"), &signature, &verifier)
                .unwrap(),
            StagedRecovery::None
        );

        staging.stage(&version("1.2.3"), b"test").unwrap();
        let recovered = staging
            .recover(&version("1.2.3"), &signature, &verifier)
            .unwrap();
        assert_eq!(
            recovered,
            StagedRecovery::Reused(StagedInstaller {
                version: version("1.2.3"),
                path: staging.installer_path(&version("1.2.3")),
            })
        );
    }

    #[test]
    fn corrupt_staged_file_is_discarded_and_stale_temp_removed() {
        let root = tempfile::tempdir().unwrap();
        let staging = Staging::new(root.path());
        fs::write(staging.installer_path(&version("1.2.3")), b"corrupt").unwrap();
        let stale = root
            .path()
            .join(format!("{TEMP_PREFIX}interrupted{TEMP_SUFFIX}"));
        fs::write(&stale, b"partial").unwrap();

        assert_eq!(
            staging
                .recover(&version("1.2.3"), &fixture_signature(), &fixture_verifier())
                .unwrap(),
            StagedRecovery::DiscardedCorrupt
        );
        assert!(!staging.installer_path(&version("1.2.3")).exists());
        assert!(!stale.exists());
    }

    #[test]
    fn stale_temp_cleanup_only_touches_its_own_temp_files() {
        let root = tempfile::tempdir().unwrap();
        let staging = Staging::new(root.path());
        fs::create_dir_all(root.path()).unwrap();
        let stale_one = root.path().join(format!("{TEMP_PREFIX}one{TEMP_SUFFIX}"));
        let stale_two = root.path().join(format!("{TEMP_PREFIX}two{TEMP_SUFFIX}"));
        let unrelated = root.path().join("keep.txt");
        let temp_like_other = root.path().join(format!("{TEMP_PREFIX}keep.txt"));
        for path in [&stale_one, &stale_two, &unrelated, &temp_like_other] {
            fs::write(path, b"x").unwrap();
        }

        assert_eq!(staging.clean_stale_temps().unwrap(), 2);
        assert!(!stale_one.exists());
        assert!(!stale_two.exists());
        assert!(unrelated.exists());
        assert!(temp_like_other.exists());
    }

    #[test]
    fn cleanup_applied_removes_old_installers_and_preserves_newer_and_unrelated_files() {
        let root = tempfile::tempdir().unwrap();
        let staging = Staging::new(root.path());
        staging.stage(&version("1.0.0"), b"old").unwrap();
        staging.stage(&version("1.2.3"), b"current").unwrap();
        staging.stage(&version("2.0.0"), b"newer").unwrap();
        let stale = root
            .path()
            .join(format!("{TEMP_PREFIX}partial{TEMP_SUFFIX}"));
        let unrelated = root.path().join("notes.txt");
        fs::write(&stale, b"x").unwrap();
        fs::write(&unrelated, b"keep").unwrap();

        assert_eq!(staging.cleanup_applied(&version("1.2.3")).unwrap(), 3);
        assert!(!staging.installer_path(&version("1.0.0")).exists());
        assert!(!staging.installer_path(&version("1.2.3")).exists());
        assert!(staging.installer_path(&version("2.0.0")).exists());
        assert!(!stale.exists());
        assert!(unrelated.exists());
    }

    #[test]
    fn cleanup_on_missing_directory_is_a_no_op() {
        let root = tempfile::tempdir().unwrap();
        let staging = Staging::new(root.path().join("missing"));
        assert_eq!(staging.clean_stale_temps().unwrap(), 0);
        assert_eq!(staging.cleanup_applied(&version("1.0.0")).unwrap(), 0);
    }
}
