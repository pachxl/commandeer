//! Atomic, serialized persistence for app-owned JSON files.
//!
//! Ported from `src-tauri/src/commands/persistence.rs`: write and sync a
//! temporary file in the destination directory, then atomically replace the
//! destination. Writes to the same path are serialized in-process so overlapping
//! saves cannot race their temp files or replace ordering.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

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

/// Replace a persistent file atomically so an interrupted write cannot leave
/// valid data truncated or partially rewritten. The temporary file lives in
/// the destination directory, which keeps the final rename on one filesystem.
pub fn atomic_write(path: &Path, contents: impl AsRef<[u8]>) -> Result<(), String> {
    let lock = path_lock(path);
    let _guard = lock.lock().unwrap_or_else(|error| error.into_inner());
    atomic_write_unlocked(path, contents)
}

fn atomic_write_unlocked(path: &Path, contents: impl AsRef<[u8]>) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", path.display()))?;
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;

    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    temp.write_all(contents.as_ref())
        .map_err(|error| error.to_string())?;
    temp.flush().map_err(|error| error.to_string())?;
    temp.as_file()
        .sync_all()
        .map_err(|error| error.to_string())?;
    temp.persist(path)
        .map_err(|error| error.error.to_string())?;

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fs::File::open(parent)
        .and_then(|dir| dir.sync_all())
        .map_err(|error| error.to_string())?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::atomic_write;
    use std::fs;
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn creates_and_replaces_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");

        atomic_write(&path, b"first").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"first");

        atomic_write(&path, b"second").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"second");
    }

    #[test]
    fn failed_write_preserves_the_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        atomic_write(&path, b"valid").unwrap();

        let impossible = path.join("child.json");
        assert!(atomic_write(&impossible, b"invalid").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"valid");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn read_only_destination_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        atomic_write(&path, b"original").unwrap();
        let original_permissions = fs::metadata(&path).unwrap().permissions();
        let mut readonly = original_permissions.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&path, readonly).unwrap();

        let error = atomic_write(&path, b"replacement").unwrap_err();
        assert!(!error.is_empty());
        assert_eq!(fs::read(&path).unwrap(), b"original");

        fs::set_permissions(&path, original_permissions).unwrap();
    }

    #[test]
    fn concurrent_writes_to_one_path_are_serialized() {
        let dir = tempfile::tempdir().unwrap();
        let path = Arc::new(dir.path().join("data.json"));
        let barrier = Arc::new(std::sync::Barrier::new(8));
        let mut threads = Vec::new();

        for index in 0..8 {
            let path = Arc::clone(&path);
            let barrier = Arc::clone(&barrier);
            threads.push(thread::spawn(move || {
                barrier.wait();
                for round in 0..25 {
                    let payload = format!("{{\"thread\":{index},\"round\":{round}}}");
                    atomic_write(&path, payload).unwrap();
                }
            }));
        }
        for thread in threads {
            thread.join().unwrap();
        }

        let final_raw = fs::read_to_string(path.as_path()).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&final_raw).unwrap();
        assert!(parsed["thread"].is_u64());
        assert!(parsed["round"].is_u64());

        let entries: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name())
            .collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0], "data.json");
    }
}
