//! Legacy identifier migration and retired starter-script cleanup.
//!
//! Ported from `src-tauri/src/commands/config.rs`. Copies are non-overwriting
//! and copy-only; the legacy `dev.commandeer.app` directories remain for
//! rollback. Partial copies are guarded: files are copied through a temp file
//! in the destination directory and the migration marker is written only after
//! every copy succeeds, so an interrupted migration can safely retry.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use crate::paths::AppPaths;
use crate::persistence::atomic_write;

pub const LEGACY_IDENTIFIER: &str = "dev.commandeer.app";
pub const MIGRATION_MARKER: &str = ".identifier-migrated-v1";
pub const LEGACY_SEED_MARKER: &str = ".commandeer-seeded";

// Exact byte lengths and FNV-1a checksums of the retired starter templates.
// They let upgrades identify pristine generated files without carrying those
// scripts in the binary again or touching a user's edited copy.
pub const LEGACY_STARTERS: &[(&str, usize, u64)] = &[
    ("current-time.ps1", 274, 0xcba3_1776_26b4_811c),
    ("open-scripts-folder.ps1", 267, 0x9938_f8cb_0773_e679),
    ("tutorial.ps1", 1984, 0xe0cf_3c10_a74c_7147),
    ("current-time.sh", 271, 0x25ba_18d8_68df_67a6),
    ("open-scripts-folder.sh", 450, 0xc665_c98e_f3af_860e),
    ("tutorial.sh", 1993, 0xf212_32ce_dd5c_d208),
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrationReport {
    pub already_migrated: bool,
    pub data_files_copied: usize,
    pub cache_files_copied: usize,
    pub files_skipped: usize,
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3)
    })
}

fn copy_file_missing(source: &Path, destination: &Path) -> Result<bool, String> {
    if destination.exists() {
        return Ok(false);
    }
    let parent = destination
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", destination.display()))?;
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;

    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    {
        let mut source_file = fs::File::open(source)
            .map_err(|error| format!("failed to open {}: {error}", source.display()))?;
        let temp_file = temp.as_file();
        let mut writer = temp_file;
        io::copy(&mut source_file, &mut writer)
            .map_err(|error| format!("failed to copy {}: {error}", source.display()))?;
    }
    temp.flush().map_err(|error| error.to_string())?;
    temp.as_file()
        .sync_all()
        .map_err(|error| error.to_string())?;
    if let Ok(metadata) = fs::metadata(source) {
        let _ = temp.as_file().set_permissions(metadata.permissions());
    }

    match temp.persist_noclobber(destination) {
        Ok(_) => Ok(true),
        Err(error)
            if error.error.kind() == io::ErrorKind::AlreadyExists || destination.exists() =>
        {
            Ok(false)
        }
        Err(error) => Err(format!(
            "failed to copy {} to {}: {}",
            source.display(),
            destination.display(),
            error.error
        )),
    }
}

fn copy_dir_missing_with(
    source: &Path,
    destination: &Path,
    copied: &mut usize,
    skipped: &mut usize,
    copy_file: &mut dyn FnMut(&Path, &Path) -> Result<bool, String>,
) -> Result<(), String> {
    if !source.is_dir() {
        return Ok(());
    }
    match fs::metadata(destination) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            // Existing destination wins (copy-only, non-overwriting).
            return Ok(());
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(destination).map_err(|error| {
                format!(
                    "failed to create destination directory {}: {error}",
                    destination.display()
                )
            })?;
        }
        Err(error) => {
            return Err(format!(
                "failed to inspect destination {}: {error}",
                destination.display()
            ));
        }
    }

    let entries = fs::read_dir(source).map_err(|error| {
        format!(
            "failed to read legacy directory {}: {error}",
            source.display()
        )
    })?;
    for entry in entries {
        let entry = entry.map_err(|error| {
            format!(
                "failed to read an entry in legacy directory {}: {error}",
                source.display()
            )
        })?;
        let source_path = entry.path();
        let destination_path = destination.join(entry.file_name());
        let file_type = entry
            .file_type()
            .map_err(|error| format!("failed to inspect {}: {error}", source_path.display()))?;
        if file_type.is_dir() {
            copy_dir_missing_with(&source_path, &destination_path, copied, skipped, copy_file)?;
        } else if file_type.is_file() {
            if copy_file(&source_path, &destination_path)? {
                *copied += 1;
            } else {
                *skipped += 1;
            }
        } else if fs::metadata(&source_path).is_ok_and(|m| m.is_dir()) {
            copy_dir_missing_with(&source_path, &destination_path, copied, skipped, copy_file)?;
        } else if copy_file(&source_path, &destination_path)? {
            *copied += 1;
        } else {
            *skipped += 1;
        }
    }
    Ok(())
}

fn migrate_with(
    paths: &AppPaths,
    copy_file: &mut dyn FnMut(&Path, &Path) -> Result<bool, String>,
) -> Result<MigrationReport, String> {
    let marker = paths.migration_marker_path();
    if marker.exists() {
        return Ok(MigrationReport {
            already_migrated: true,
            ..MigrationReport::default()
        });
    }

    let mut report = MigrationReport::default();
    if let Some(legacy_data) = paths.legacy_data_dir()
        && legacy_data.is_dir()
    {
        copy_dir_missing_with(
            &legacy_data,
            &paths.data_dir,
            &mut report.data_files_copied,
            &mut report.files_skipped,
            copy_file,
        )?;
    }
    if let Some(legacy_cache) = paths.legacy_cache_dir()
        && legacy_cache.is_dir()
    {
        copy_dir_missing_with(
            &legacy_cache,
            &paths.cache_dir,
            &mut report.cache_files_copied,
            &mut report.files_skipped,
            copy_file,
        )?;
    }

    fs::create_dir_all(&paths.data_dir).map_err(|error| {
        format!(
            "failed to create data directory {}: {error}",
            paths.data_dir.display()
        )
    })?;
    atomic_write(&marker, b"migrated from dev.commandeer.app\n")?;
    Ok(report)
}

/// Preserve settings, databases, encryption keys, and icon caches after the
/// bundle identifier changed from `dev.commandeer.app` to `dev.commandeer`.
/// Copy-only and non-overwriting: the old directories remain as a rollback,
/// while anything already written under the new identifier wins. The marker is
/// only written once both copies succeed.
pub fn migrate_legacy_identifier(paths: &AppPaths) -> Result<MigrationReport, String> {
    migrate_with(paths, &mut copy_file_missing)
}

/// Remove untouched examples written by Commandeer versions that seeded the
/// scripts directory at startup. Files the user edited, and all unrelated
/// commands, are preserved. The marker is removed after cleanup has run.
pub fn cleanup_legacy_seeded_scripts_in(dir: &Path) {
    let marker = dir.join(LEGACY_SEED_MARKER);
    if !marker.exists() {
        return;
    }

    for (name, expected_len, expected_hash) in LEGACY_STARTERS {
        let path = dir.join(name);
        if fs::read(&path).is_ok_and(|contents| {
            contents.len() == *expected_len && fnv1a(&contents) == *expected_hash
        }) {
            let _ = fs::remove_file(path);
        }
    }

    // This marker belonged solely to the retired seeding mechanism. Removing
    // it records that cleanup has run; edited starter files are left alone.
    let _ = fs::remove_file(marker);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::AppPaths;
    use std::fs;

    #[test]
    fn legacy_identifier_copy_is_non_overwriting_and_leaves_legacy_for_rollback() {
        let root = tempfile::tempdir().unwrap();
        let paths = AppPaths::isolated(root.path());
        let legacy_data = paths.legacy_data_dir().unwrap();
        let legacy_cache = paths.legacy_cache_dir().unwrap();
        fs::create_dir_all(legacy_data.join("themes")).unwrap();
        fs::create_dir_all(legacy_data.join("nested").join("deep")).unwrap();
        fs::create_dir_all(&legacy_cache).unwrap();
        fs::create_dir_all(&paths.data_dir).unwrap();

        fs::write(legacy_data.join("config.json"), b"{\"old\":true}").unwrap();
        fs::write(
            legacy_data.join("themes").join("custom.json"),
            b"theme-bytes",
        )
        .unwrap();
        fs::write(
            legacy_data.join("nested").join("deep").join("clipboard.db"),
            b"db-bytes",
        )
        .unwrap();
        fs::write(legacy_cache.join("frame.png"), b"cache-bytes").unwrap();
        fs::write(paths.data_dir.join("config.json"), b"{\"new\":true}").unwrap();

        let report = migrate_legacy_identifier(&paths).unwrap();
        assert!(!report.already_migrated);
        assert_eq!(report.data_files_copied, 2);
        assert_eq!(report.cache_files_copied, 1);
        assert_eq!(report.files_skipped, 1);

        assert_eq!(
            fs::read(paths.data_dir.join("config.json")).unwrap(),
            b"{\"new\":true}"
        );
        assert_eq!(
            fs::read(paths.data_dir.join("themes").join("custom.json")).unwrap(),
            b"theme-bytes"
        );
        assert_eq!(
            fs::read(
                paths
                    .data_dir
                    .join("nested")
                    .join("deep")
                    .join("clipboard.db")
            )
            .unwrap(),
            b"db-bytes"
        );
        assert_eq!(
            fs::read(paths.cache_dir.join("frame.png")).unwrap(),
            b"cache-bytes"
        );
        assert_eq!(
            fs::read_to_string(paths.migration_marker_path()).unwrap(),
            "migrated from dev.commandeer.app\n"
        );

        // Legacy copies remain untouched.
        assert_eq!(
            fs::read(legacy_data.join("config.json")).unwrap(),
            b"{\"old\":true}"
        );
        assert_eq!(
            fs::read(legacy_cache.join("frame.png")).unwrap(),
            b"cache-bytes"
        );

        // Second run is a marker-guarded no-op.
        let second = migrate_legacy_identifier(&paths).unwrap();
        assert!(second.already_migrated);
        assert_eq!(second.data_files_copied, 0);
        assert_eq!(second.cache_files_copied, 0);
        assert_eq!(report.files_skipped, 1);
    }

    #[test]
    fn failed_copy_does_not_write_marker_and_retry_completes() {
        let root = tempfile::tempdir().unwrap();
        let paths = AppPaths::isolated(root.path());
        let legacy_data = paths.legacy_data_dir().unwrap();
        fs::create_dir_all(&legacy_data).unwrap();
        fs::write(legacy_data.join("a.json"), b"a").unwrap();
        fs::write(legacy_data.join("b.json"), b"b").unwrap();

        let mut calls = 0;
        let error = migrate_with(&paths, &mut |source, destination| {
            calls += 1;
            if calls == 2 {
                return Err("synthetic copy failure".to_string());
            }
            let destination_parent = destination.parent().unwrap();
            fs::create_dir_all(destination_parent).unwrap();
            fs::copy(source, destination).unwrap();
            Ok(true)
        })
        .unwrap_err();
        assert_eq!(error, "synthetic copy failure");
        assert!(!paths.migration_marker_path().exists());
        assert!(paths.data_dir.join("a.json").exists());
        assert!(!paths.data_dir.join("b.json").exists());

        let retry = migrate_legacy_identifier(&paths).unwrap();
        assert!(!retry.already_migrated);
        assert_eq!(retry.data_files_copied, 1);
        assert_eq!(retry.files_skipped, 1);
        assert_eq!(fs::read(paths.data_dir.join("a.json")).unwrap(), b"a");
        assert_eq!(fs::read(paths.data_dir.join("b.json")).unwrap(), b"b");
        assert!(paths.migration_marker_path().exists());
    }

    #[test]
    fn migration_with_no_legacy_creates_data_dir_and_marker() {
        let root = tempfile::tempdir().unwrap();
        let paths = AppPaths::isolated(root.path());
        let report = migrate_legacy_identifier(&paths).unwrap();
        assert_eq!(
            report,
            MigrationReport {
                already_migrated: false,
                data_files_copied: 0,
                cache_files_copied: 0,
                files_skipped: 0,
            }
        );
        assert!(paths.data_dir.is_dir());
        assert!(paths.migration_marker_path().is_file());
    }

    #[test]
    fn legacy_cleanup_only_removes_untouched_seeded_files() {
        const CURRENT_TIME_PS1: &str = "# @raycast.schemaVersion 1\n# @raycast.title Current Time\n# @raycast.description Show the current local date and time\n# @raycast.icon clock\n# @raycast.mode inline\n# @vicinae.refreshTime 1m\n# @vicinae.keywords [\"date\", \"time\", \"clock\"]\n\nGet-Date -Format 'ddd dd MMM · HH:mm'\n";
        let dir = std::env::temp_dir().join(format!(
            "commandeer-legacy-seed-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(LEGACY_SEED_MARKER), "seeded by commandeer\n").unwrap();
        assert_eq!(CURRENT_TIME_PS1.len(), 274);
        assert_eq!(fnv1a(CURRENT_TIME_PS1.as_bytes()), 0xcba3_1776_26b4_811c);
        fs::write(dir.join("current-time.ps1"), CURRENT_TIME_PS1).unwrap();
        fs::write(dir.join("tutorial.ps1"), "my edited command\n").unwrap();
        fs::write(dir.join("mine.ps1"), "my command\n").unwrap();

        cleanup_legacy_seeded_scripts_in(&dir);

        assert!(!dir.join(LEGACY_SEED_MARKER).exists());
        assert!(!dir.join("current-time.ps1").exists());
        assert_eq!(
            fs::read_to_string(dir.join("tutorial.ps1")).unwrap(),
            "my edited command\n"
        );
        assert!(dir.join("mine.ps1").exists());

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn legacy_cleanup_requires_seed_marker() {
        const CURRENT_TIME_PS1: &str = "# @raycast.schemaVersion 1\n# @raycast.title Current Time\n# @raycast.description Show the current local date and time\n# @raycast.icon clock\n# @raycast.mode inline\n# @vicinae.refreshTime 1m\n# @vicinae.keywords [\"date\", \"time\", \"clock\"]\n\nGet-Date -Format 'ddd dd MMM · HH:mm'\n";
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("current-time.ps1"), CURRENT_TIME_PS1).unwrap();
        cleanup_legacy_seeded_scripts_in(dir.path());
        assert!(dir.path().join("current-time.ps1").exists());
    }
}
