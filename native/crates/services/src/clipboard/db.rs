//! Encrypted SQLite clipboard history.
//!
//! Ported from `src-tauri/src/commands/clipboard/db.rs` (Windows behavior).

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use super::crypto;
use super::monitor::ClipboardMonitor;
use crate::paths::AppPaths;

pub const MAX_HISTORY: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardItem {
    pub id: String,
    pub text: String,
    pub copied_at: String,
}

fn data_dir(paths: &AppPaths) -> Result<PathBuf, String> {
    let dir = paths.data_dir.clone();
    fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    Ok(dir)
}

fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339()
}

#[derive(Clone)]
pub struct ClipboardDb {
    conn: Arc<Mutex<Connection>>,
}

impl ClipboardDb {
    pub fn open(paths: &AppPaths) -> Result<Self, String> {
        let path = paths.clipboard_db_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let conn = Connection::open(&path).map_err(|error| error.to_string())?;
        conn.execute(
            "CREATE TABLE IF NOT EXISTS clipboard_history (
                id TEXT PRIMARY KEY,
                text BLOB NOT NULL,
                copied_at TEXT NOT NULL
            )",
            [],
        )
        .map_err(|error| error.to_string())?;
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_copied_at ON clipboard_history(copied_at)",
            [],
        )
        .map_err(|error| error.to_string())?;

        let db = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        db.migrate_json(paths)?;
        Ok(db)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Decrypt a stored row. On Windows a failure is fatal (DPAPI always
    /// roundtrips for the same user).
    fn decrypt_row(encrypted: &[u8]) -> Result<String, String> {
        let bytes = crypto::decrypt(encrypted)?;
        String::from_utf8(bytes)
            .map_err(|error| format!("invalid UTF-8 in clipboard entry: {error}"))
    }

    /// One-time migration from the legacy plaintext clipboard.json file.
    fn migrate_json(&self, paths: &AppPaths) -> Result<(), String> {
        let json_path = data_dir(paths)?.join("clipboard.json");
        if !json_path.exists() {
            return Ok(());
        }
        let raw = fs::read_to_string(&json_path).map_err(|error| error.to_string())?;
        let items: Vec<ClipboardItem> = serde_json::from_str(&raw).unwrap_or_default();

        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|error| error.to_string())?;
        for item in items {
            let encrypted = crypto::encrypt(item.text.as_bytes())?;
            let _ = tx.execute(
                "INSERT OR IGNORE INTO clipboard_history (id, text, copied_at) VALUES (?, ?, ?)",
                params![&item.id, &encrypted, &item.copied_at],
            );
        }
        tx.commit().map_err(|error| error.to_string())?;

        // Rename the legacy file so the migration never runs again.
        let mut migrated = json_path.clone();
        migrated.set_extension("json.migrated");
        let _ = fs::rename(&json_path, migrated);
        Ok(())
    }

    /// Read and decrypt up to `limit` history items, newest first.
    pub fn read_all(&self, limit: usize) -> Result<Vec<ClipboardItem>, String> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare(
                "SELECT id, text, copied_at FROM clipboard_history
                 ORDER BY copied_at DESC LIMIT ?",
            )
            .map_err(|error| error.to_string())?;
        let rows = stmt
            .query_map([limit as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(|error| error.to_string())?;

        let mut items = Vec::new();
        for row in rows {
            let (id, encrypted, copied_at) = row.map_err(|error| error.to_string())?;
            let text = Self::decrypt_row(&encrypted)?;
            items.push(ClipboardItem {
                id,
                text,
                copied_at,
            });
        }
        Ok(items)
    }

    /// Insert a new clipboard entry, removing any existing duplicates and
    /// keeping the history at `MAX_HISTORY` items.
    pub fn record(&self, text: &str) -> Result<(), String> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|error| error.to_string())?;

        // Find duplicates by decrypting existing entries. The history is small
        // (MAX_HISTORY items), so this is cheap and avoids storing plaintext
        // hashes for comparison.
        let mut stmt = tx
            .prepare("SELECT id, text, copied_at FROM clipboard_history ORDER BY copied_at DESC")
            .map_err(|error| error.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(|error| error.to_string())?;

        let mut duplicate_ids: Vec<String> = Vec::new();
        let mut kept_count: usize = 0;
        for row in rows {
            let (id, encrypted, _copied_at) = row.map_err(|error| error.to_string())?;
            let decrypted = Self::decrypt_row(&encrypted)?;
            if decrypted == text {
                duplicate_ids.push(id);
            } else {
                kept_count += 1;
            }
        }
        drop(stmt);

        for id in &duplicate_ids {
            tx.execute("DELETE FROM clipboard_history WHERE id = ?", [id])
                .map_err(|error| error.to_string())?;
        }

        let encrypted = crypto::encrypt(text.as_bytes())?;
        let id = uuid::Uuid::new_v4().to_string();
        let copied_at = now_iso();
        tx.execute(
            "INSERT INTO clipboard_history (id, text, copied_at) VALUES (?, ?, ?)",
            params![&id, &encrypted, &copied_at],
        )
        .map_err(|error| error.to_string())?;

        // Truncate oldest items if we're over the limit.
        if kept_count + 1 > MAX_HISTORY {
            let excess = (kept_count + 1 - MAX_HISTORY) as i64;
            tx.execute(
                "DELETE FROM clipboard_history WHERE id IN (
                    SELECT id FROM clipboard_history ORDER BY copied_at ASC LIMIT ?
                )",
                [excess],
            )
            .map_err(|error| error.to_string())?;
        }

        tx.commit().map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Remove all history entries.
    pub fn clear(&self) -> Result<(), String> {
        let conn = self.lock();
        conn.execute("DELETE FROM clipboard_history", [])
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Start the Windows clipboard-change monitor for this database.
    pub fn start_monitor(&self) -> Result<ClipboardMonitor, String> {
        ClipboardMonitor::start(self.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::{crypto, monitor::record_if_changed};
    use std::thread;
    use std::time::Duration;

    fn profile() -> (tempfile::TempDir, AppPaths) {
        let root = tempfile::tempdir().unwrap();
        let paths = AppPaths::isolated(root.path());
        (root, paths)
    }

    #[test]
    fn records_encrypted_deduplicated_history() {
        let (_root, paths) = profile();
        let db = ClipboardDb::open(&paths).unwrap();
        db.record("synthetic alpha").unwrap();
        thread::sleep(Duration::from_millis(2));
        db.record("synthetic beta 🚀").unwrap();
        thread::sleep(Duration::from_millis(2));
        db.record("synthetic alpha").unwrap();

        let items = db.read_all(MAX_HISTORY).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].text, "synthetic alpha");
        assert_eq!(items[1].text, "synthetic beta 🚀");
        assert_ne!(items[0].id, items[1].id);
        assert!(!items[0].copied_at.is_empty());

        db.clear().unwrap();
        assert!(db.read_all(MAX_HISTORY).unwrap().is_empty());
    }

    #[test]
    fn history_is_capped_at_max_history() {
        let (_root, paths) = profile();
        let db = ClipboardDb::open(&paths).unwrap();
        for index in 0..MAX_HISTORY + 2 {
            db.record(&format!("synthetic row {index}")).unwrap();
            thread::sleep(Duration::from_millis(2));
        }
        let items = db.read_all(MAX_HISTORY).unwrap();
        assert_eq!(items.len(), MAX_HISTORY);
        assert_eq!(items[0].text, format!("synthetic row {}", MAX_HISTORY + 1));
        assert!(items.iter().all(|item| item.text != "synthetic row 0"));
    }

    #[test]
    fn legacy_clipboard_json_migrates_idempotently_to_encrypted_rows() {
        let (_root, paths) = profile();
        fs::create_dir_all(&paths.data_dir).unwrap();
        let legacy = r#"[
            {"id":"legacy-a","text":"synthetic legacy alpha","copied_at":"2026-01-01T00:00:00Z"},
            {"id":"legacy-b","text":"synthetic legacy beta","copied_at":"2026-01-02T00:00:00Z"}
        ]"#;
        fs::write(paths.clipboard_json_path(), legacy).unwrap();

        let db = ClipboardDb::open(&paths).unwrap();
        assert!(!paths.clipboard_json_path().exists());
        assert!(paths.data_dir.join("clipboard.json.migrated").exists());
        let items = db.read_all(MAX_HISTORY).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, "legacy-b");
        assert_eq!(items[0].text, "synthetic legacy beta");
        assert_eq!(items[1].id, "legacy-a");
        assert_eq!(items[1].text, "synthetic legacy alpha");

        let conn = Connection::open(paths.clipboard_db_path()).unwrap();
        let stored: Vec<u8> = conn
            .query_row(
                "SELECT text FROM clipboard_history WHERE id = 'legacy-a'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_ne!(stored, b"synthetic legacy alpha");
        assert!(
            !stored
                .windows(b"synthetic legacy alpha".len())
                .any(|window| window == b"synthetic legacy alpha")
        );
        assert_eq!(crypto::decrypt(&stored).unwrap(), b"synthetic legacy alpha");

        drop(db);
        let reopened = ClipboardDb::open(&paths).unwrap();
        assert_eq!(reopened.read_all(MAX_HISTORY).unwrap().len(), 2);
    }

    #[test]
    fn monitor_change_filter_ignores_empty_and_duplicate_text() {
        let (_root, paths) = profile();
        let db = ClipboardDb::open(&paths).unwrap();
        let mut last = String::new();
        record_if_changed("", &mut last, &db);
        assert!(db.read_all(MAX_HISTORY).unwrap().is_empty());

        record_if_changed("synthetic first", &mut last, &db);
        record_if_changed("synthetic first", &mut last, &db);
        record_if_changed("synthetic second", &mut last, &db);
        let items = db.read_all(MAX_HISTORY).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].text, "synthetic second");
        assert_eq!(last, "synthetic second");
    }
}
