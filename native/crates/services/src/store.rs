//! Notes, Quick Links, command overrides, and custom themes.
//!
//! Ported from `src-tauri/src/commands/store.rs`. Reads preserve stored IDs and
//! content verbatim; writes use atomic replacement serialized per service.

use std::collections::HashMap;
use std::fs;
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use crate::paths::{AppPaths, forward_slash_path};
use crate::persistence::atomic_write;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Quicklink {
    pub id: String,
    pub name: String,
    pub url: String,
    pub icon: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub id: String,
    pub title: String,
    pub content: String,
}

/// User theme: a name plus the CSS variable map applied to `:root`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Theme {
    pub name: String,
    pub variables: HashMap<String, String>,
}

/// Per-command user overrides (alias, pinned, hotkey), keyed by command id.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CommandOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hotkey: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_at_root: Option<bool>,
}

/// Seeded on first run so quicklinks (and their `{query}` argument flow)
/// aren't an empty feature. Fixed ids keep frecency/overrides stable.
pub fn default_quicklinks() -> Vec<Quicklink> {
    let seed = |id: &str, name: &str, url: &str| Quicklink {
        id: id.to_string(),
        name: name.to_string(),
        url: url.to_string(),
        icon: None,
    };
    vec![
        seed(
            "seed-google",
            "Search Google",
            "https://www.google.com/search?q={query}",
        ),
        seed(
            "seed-youtube",
            "Search YouTube",
            "https://www.youtube.com/results?search_query={query}",
        ),
        seed(
            "seed-github",
            "Search GitHub",
            "https://github.com/search?q={query}",
        ),
        seed(
            "seed-wikipedia",
            "Search Wikipedia",
            "https://en.wikipedia.org/wiki/Special:Search?search={query}",
        ),
    ]
}

fn read_json_file<T>(path: &std::path::Path) -> Result<Vec<T>, String>
where
    T: for<'de> Deserialize<'de>,
{
    if !path.exists() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(path).map_err(|error| error.to_string())?;
    serde_json::from_str(&raw).map_err(|error| error.to_string())
}

fn write_json_file<T>(path: &std::path::Path, value: &[T]) -> Result<(), String>
where
    T: Serialize,
{
    let json = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    atomic_write(path, json)
}

pub struct StoreService {
    paths: AppPaths,
    write_lock: Mutex<()>,
}

impl StoreService {
    pub fn new(paths: AppPaths) -> Self {
        Self {
            paths,
            write_lock: Mutex::new(()),
        }
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    fn lock(&self) -> MutexGuard<'_, ()> {
        self.write_lock
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn ensure_data_dir(&self) -> Result<(), String> {
        fs::create_dir_all(&self.paths.data_dir).map_err(|error| error.to_string())
    }

    /// Data directory in the same forward-slash string shape as the reference
    /// `data_dir` command.
    pub fn data_dir(&self) -> Result<String, String> {
        self.ensure_data_dir()?;
        Ok(forward_slash_path(&self.paths.data_dir))
    }

    pub fn read_quicklinks(&self) -> Result<Vec<Quicklink>, String> {
        let _guard = self.lock();
        self.ensure_data_dir()?;
        let path = self.paths.quicklinks_path();
        if !path.exists() {
            let seeds = default_quicklinks();
            let _ = write_json_file(&path, &seeds);
            return Ok(seeds);
        }
        read_json_file(&path)
    }

    pub fn write_quicklinks(&self, quicklinks: &[Quicklink]) -> Result<(), String> {
        let _guard = self.lock();
        self.ensure_data_dir()?;
        write_json_file(&self.paths.quicklinks_path(), quicklinks)
    }

    pub fn read_notes(&self) -> Result<Vec<Note>, String> {
        self.ensure_data_dir()?;
        read_json_file(&self.paths.notes_path())
    }

    pub fn write_notes(&self, notes: &[Note]) -> Result<(), String> {
        let _guard = self.lock();
        self.ensure_data_dir()?;
        write_json_file(&self.paths.notes_path(), notes)
    }

    pub fn read_overrides(&self) -> Result<HashMap<String, CommandOverride>, String> {
        self.ensure_data_dir()?;
        let path = self.paths.overrides_path();
        if !path.exists() {
            return Ok(HashMap::new());
        }
        let raw = fs::read_to_string(&path).map_err(|error| error.to_string())?;
        serde_json::from_str(&raw).map_err(|error| error.to_string())
    }

    pub fn write_overrides(
        &self,
        overrides: &HashMap<String, CommandOverride>,
    ) -> Result<(), String> {
        let _guard = self.lock();
        self.ensure_data_dir()?;
        let json = serde_json::to_string_pretty(overrides).map_err(|error| error.to_string())?;
        atomic_write(&self.paths.overrides_path(), json)
    }

    /// Themes from `<app-data>/themes/*.json`. The directory is created on
    /// demand so users have a place to drop files. Invalid files are skipped.
    pub fn read_themes(&self) -> Result<Vec<Theme>, String> {
        self.ensure_data_dir()?;
        let dir = self.paths.themes_dir();
        let _ = fs::create_dir_all(&dir);
        let mut themes: Vec<Theme> = Vec::new();
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                    continue;
                }
                let Ok(raw) = fs::read_to_string(&path) else {
                    continue;
                };
                if let Ok(theme) = serde_json::from_str::<Theme>(&raw) {
                    themes.push(theme);
                }
            }
        }
        themes.sort_by_key(|theme| theme.name.to_lowercase());
        Ok(themes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service() -> (tempfile::TempDir, StoreService) {
        let root = tempfile::tempdir().unwrap();
        let paths = AppPaths::isolated(root.path());
        (root, StoreService::new(paths))
    }

    #[test]
    fn quicklinks_seed_once_and_round_trip_ids_and_content() {
        let (_root, service) = service();
        let seeded = service.read_quicklinks().unwrap();
        assert_eq!(seeded.len(), 4);
        assert_eq!(seeded[0].id, "seed-google");
        assert_eq!(seeded[0].url, "https://www.google.com/search?q={query}");
        assert!(service.paths().quicklinks_path().exists());

        let custom = vec![Quicklink {
            id: "user-id/with spaces & unicode 🚀".to_string(),
            name: "My Search\nLine".to_string(),
            url: "https://example.test/?q={query}&x=1".to_string(),
            icon: Some("data:image/png;base64,AAAA".to_string()),
        }];
        service.write_quicklinks(&custom).unwrap();
        assert_eq!(service.read_quicklinks().unwrap(), custom);

        // Existing file is never reseeded.
        service.write_quicklinks(&[]).unwrap();
        assert_eq!(service.read_quicklinks().unwrap(), vec![]);
    }

    #[test]
    fn notes_round_trip_preserves_ids_and_multiline_content() {
        let (_root, service) = service();
        assert!(service.read_notes().unwrap().is_empty());
        let notes = vec![
            Note {
                id: "note-1".to_string(),
                title: "Synthetic\nTitle".to_string(),
                content: "line one\r\nline two — ünïcode 🚀".to_string(),
            },
            Note {
                id: "note-2".to_string(),
                title: "Second".to_string(),
                content: String::new(),
            },
        ];
        service.write_notes(&notes).unwrap();
        let read_back = service.read_notes().unwrap();
        assert_eq!(read_back, notes);
        assert_eq!(read_back[0].content, "line one\r\nline two — ünïcode 🚀");
    }

    #[test]
    fn overrides_round_trip_and_omit_none_fields() {
        let (_root, service) = service();
        assert!(service.read_overrides().unwrap().is_empty());
        let mut overrides = HashMap::new();
        overrides.insert(
            "builtin:example".to_string(),
            CommandOverride {
                alias: Some("ex".to_string()),
                pinned: Some(true),
                hotkey: Some("Ctrl+Alt+X".to_string()),
                show_at_root: Some(false),
            },
        );
        overrides.insert(
            "script:keep/id".to_string(),
            CommandOverride {
                alias: Some("keep".to_string()),
                ..CommandOverride::default()
            },
        );
        service.write_overrides(&overrides).unwrap();
        assert_eq!(service.read_overrides().unwrap(), overrides);

        let raw: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(service.paths().overrides_path()).unwrap())
                .unwrap();
        assert!(raw["script:keep/id"].get("pinned").is_none());
        assert_eq!(raw["builtin:example"]["show_at_root"], false);
    }

    #[test]
    fn corrupted_store_files_error_without_overwriting() {
        let (_root, service) = service();
        service.write_notes(&[]).unwrap();
        fs::write(service.paths().notes_path(), b"{not json").unwrap();
        fs::write(service.paths().overrides_path(), b"{not json").unwrap();
        fs::write(service.paths().quicklinks_path(), b"{not json").unwrap();

        assert!(service.read_notes().is_err());
        assert!(service.read_overrides().is_err());
        assert!(service.read_quicklinks().is_err());
        assert_eq!(
            fs::read(service.paths().notes_path()).unwrap(),
            b"{not json"
        );
        assert_eq!(
            fs::read(service.paths().overrides_path()).unwrap(),
            b"{not json"
        );
        assert_eq!(
            fs::read(service.paths().quicklinks_path()).unwrap(),
            b"{not json"
        );
    }

    #[test]
    fn themes_load_valid_json_sorted_case_insensitively() {
        let (_root, service) = service();
        let themes_dir = service.paths().themes_dir();
        fs::create_dir_all(&themes_dir).unwrap();
        fs::write(
            themes_dir.join("z.json"),
            r##"{"name":"zeta","variables":{"--accent":"#ff0000","--bg":"var(--base)"}}"##,
        )
        .unwrap();
        fs::write(
            themes_dir.join("a.json"),
            r##"{"name":"Alpha","variables":{"--accent":"#00ff00"}}"##,
        )
        .unwrap();
        fs::write(
            themes_dir.join("b.json"),
            r##"{"name":"alpha","variables":{"--accent":"#0000ff"}}"##,
        )
        .unwrap();
        fs::write(themes_dir.join("broken.json"), "{not json").unwrap();
        fs::write(themes_dir.join("notes.txt"), "ignored").unwrap();

        let themes = service.read_themes().unwrap();
        let names: Vec<_> = themes.iter().map(|theme| theme.name.as_str()).collect();
        assert_eq!(names.len(), 3);
        assert_eq!(names[0].to_lowercase(), "alpha");
        assert_eq!(names[1].to_lowercase(), "alpha");
        assert_eq!(names[2], "zeta");
        let zeta = themes.iter().find(|theme| theme.name == "zeta").unwrap();
        assert_eq!(zeta.variables["--bg"], "var(--base)");
        assert_eq!(zeta.variables["--accent"], "#ff0000");
    }

    #[test]
    fn themes_creates_missing_directory_and_data_dir_uses_forward_slashes() {
        let (_root, service) = service();
        assert_eq!(service.read_themes().unwrap(), vec![]);
        assert!(service.paths().themes_dir().is_dir());
        let data_dir = service.data_dir().unwrap();
        assert!(!data_dir.contains('\\'));
        assert!(data_dir.ends_with("/roaming/dev.commandeer"));
    }

    #[test]
    fn concurrent_store_writes_leave_one_complete_payload() {
        let (_root, service) = service();
        let service = std::sync::Arc::new(service);
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(6));
        let mut threads = Vec::new();
        for index in 0..6 {
            let service = std::sync::Arc::clone(&service);
            let barrier = std::sync::Arc::clone(&barrier);
            threads.push(std::thread::spawn(move || {
                barrier.wait();
                for round in 0..10 {
                    let notes = vec![Note {
                        id: format!("note-{index}-{round}"),
                        title: "Synthetic".to_string(),
                        content: format!("payload {index}/{round}"),
                    }];
                    service.write_notes(&notes).unwrap();
                    let overrides = HashMap::from([(
                        format!("command:{index}:{round}"),
                        CommandOverride {
                            alias: Some(format!("alias-{index}-{round}")),
                            ..CommandOverride::default()
                        },
                    )]);
                    service.write_overrides(&overrides).unwrap();
                }
            }));
        }
        for thread in threads {
            thread.join().unwrap();
        }
        let notes = service.read_notes().unwrap();
        assert_eq!(notes.len(), 1);
        let overrides = service.read_overrides().unwrap();
        assert_eq!(overrides.len(), 1);
    }
}
