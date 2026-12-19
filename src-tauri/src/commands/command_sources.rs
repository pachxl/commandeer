//! Watch only directories the command loaders already use. A directory watch
//! survives atomic file replacements. Never send file names or content to JS.
use super::{bookmarks, config};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{Emitter, Manager};

#[derive(Default)]
pub struct SourceWatcher(Mutex<Option<RecommendedWatcher>>);

struct Roots {
    store: PathBuf,
    scripts: PathBuf,
    profiles: HashSet<PathBuf>,
}

impl Roots {
    fn changed(&self, path: &Path) -> Option<&'static str> {
        let parent = path.parent()?;
        let name = path.file_name()?.to_str().unwrap_or_default();
        if parent == self.store {
            match name {
                "notes.json" => return Some("notes"),
                "quicklinks.json" => return Some("quicklinks"),
                _ => {}
            }
        }
        if self.profiles.contains(parent)
            && matches!(
                name,
                "Bookmarks" | "AccountBookmarks" | "places.sqlite" | "places.sqlite-wal"
            )
        {
            return Some("bookmarks");
        }
        if !self.scripts.as_os_str().is_empty()
            && (path == self.scripts
                || parent == self.scripts
                || parent.parent() == Some(self.scripts.as_path()))
        {
            return Some("scripts");
        }
        None
    }
}

fn install(app: tauri::AppHandle) -> Result<bool, String> {
    let home = app.path().home_dir().map_err(|e| e.to_string())?;
    let roots = Roots {
        scripts: PathBuf::from(config::load_config(&app).scripts_dir),
        store: app.path().app_data_dir().map_err(|e| e.to_string())?,
        profiles: bookmarks::chromium_profiles(&home)
            .into_iter()
            .map(|(_, p)| p)
            .chain(bookmarks::firefox_profile(&home))
            .collect(),
    };
    let palette = app.get_webview_window("palette").ok_or("Missing palette")?;
    let (watcher, complete) = subscribe(roots, move |source| {
        let _ = palette.emit("command-source-changed", source);
    })?;
    // Install replacement before retiring old watches. A partial registration
    // still provides notifications but tells App to reconcile on each focus.
    *app.state::<SourceWatcher>()
        .0
        .lock()
        .map_err(|e| e.to_string())? = Some(watcher);
    Ok(complete)
}

fn subscribe(
    roots: Roots,
    emit: impl Fn(&'static str) + Send + 'static,
) -> Result<(RecommendedWatcher, bool), String> {
    let mut dirs = roots.profiles.clone();
    dirs.insert(roots.store.clone());
    // Script discovery is only two levels deep. Avoid recursively watching
    // arbitrary project trees when a user selects a large scripts directory.
    if !roots.scripts.as_os_str().is_empty() {
        dirs.insert(roots.scripts.clone());
        if let Ok(entries) = std::fs::read_dir(&roots.scripts) {
            dirs.extend(entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()));
        }
    }

    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        match event {
            // Linux also reports our own reads; never turn reads into refreshes.
            Ok(event) if matches!(event.kind, EventKind::Access(_)) => {}
            Ok(event) if !event.need_rescan() => {
                for path in event.paths {
                    if let Some(source) = roots.changed(&path) {
                        emit(source);
                    }
                }
            }
            _ => {
                emit("all");
            }
        }
    })
    .map_err(|e| e.to_string())?;
    let mut complete = true;
    for dir in dirs {
        if watcher.watch(&dir, RecursiveMode::NonRecursive).is_err() {
            complete = false;
        }
    }
    Ok((watcher, complete))
}

#[tauri::command]
pub async fn watch_command_sources(app: tauri::AppHandle) -> Result<bool, String> {
    tokio::task::spawn_blocking(move || install(app))
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observes_atomic_bookmark_replacement() {
        let temp = tempfile::tempdir().unwrap();
        let profile = temp.path().join("profile");
        std::fs::create_dir(&profile).unwrap();
        let roots = Roots {
            store: temp.path().into(),
            scripts: PathBuf::new(),
            profiles: HashSet::from([profile.clone()]),
        };
        let (send, recv) = std::sync::mpsc::channel();
        let (_watcher, complete) = subscribe(roots, move |source| {
            let _ = send.send(source);
        })
        .unwrap();
        assert!(complete);
        let staged = profile.join("tmp");
        std::fs::write(&staged, b"{}").unwrap();
        std::fs::rename(&staged, profile.join("Bookmarks")).unwrap();
        assert_eq!(
            recv.recv_timeout(std::time::Duration::from_secs(5))
                .unwrap(),
            "bookmarks"
        );
    }

    #[test]
    fn filters_unrelated_writes_and_observes_only_discovered_levels() {
        let roots = Roots {
            store: "data".into(),
            scripts: "scripts".into(),
            profiles: HashSet::from(["profile".into()]),
        };
        for (path, source) in [
            ("data/notes.json", "notes"),
            ("data/quicklinks.json", "quicklinks"),
            ("profile/Bookmarks", "bookmarks"),
            ("profile/AccountBookmarks", "bookmarks"),
            ("profile/places.sqlite-wal", "bookmarks"),
            ("scripts/test.ps1", "scripts"),
            ("scripts/sub/test.png", "scripts"),
        ] {
            assert_eq!(roots.changed(Path::new(path)), Some(source));
        }
        for path in [
            "data/file-index.db",
            "profile/History",
            "other/Bookmarks",
            "scripts/sub/deep/a.sh",
        ] {
            assert_eq!(roots.changed(Path::new(path)), None);
        }
    }
}
