//! Browser bookmarks reader (Windows layout).
//!
//! Chromium-based browsers keep bookmarks in a JSON `Bookmarks` file inside the
//! profile directory; Firefox keeps them in `places.sqlite`. Browser roots and
//! the Firefox SQLite copy cache are injected explicitly — no environment or
//! real browser profile is read by this crate. Ported from
//! `src-tauri/src/commands/bookmarks.rs` (Windows behavior).

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bookmark {
    pub name: String,
    pub url: String,
    pub browser: String,
}

#[derive(Debug, Deserialize)]
struct ChromiumRoot {
    roots: serde_json::Value,
}

fn walk_chromium_node(node: &serde_json::Value, out: &mut Vec<Bookmark>, browser: &str) {
    if let Some(children) = node.get("children").and_then(|c| c.as_array()) {
        for child in children {
            if let Some(type_str) = child.get("type").and_then(|t| t.as_str()) {
                if type_str == "url" {
                    if let (Some(name), Some(url)) = (
                        child.get("name").and_then(|n| n.as_str()),
                        child.get("url").and_then(|u| u.as_str()),
                    ) && !name.is_empty()
                        && !url.is_empty()
                    {
                        out.push(Bookmark {
                            name: name.to_string(),
                            url: url.to_string(),
                            browser: browser.to_string(),
                        });
                    }
                } else if type_str == "folder" {
                    walk_chromium_node(child, out, browser);
                }
            }
        }
    }
}

fn read_chromium_bookmarks(path: &Path, browser: &str, out: &mut Vec<Bookmark>) {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return;
    };
    let Ok(root): Result<ChromiumRoot, _> = serde_json::from_str(&raw) else {
        return;
    };
    if let Some(obj) = root.roots.as_object() {
        for (_, node) in obj {
            walk_chromium_node(node, out, browser);
        }
    }
}

/// Read every bookmarks store inside a single Chromium profile directory.
///
/// A local-only profile writes a plain `Bookmarks` JSON file. A signed-in
/// profile stores its account-synced bookmarks in `AccountBookmarks` instead
/// (and may not write `Bookmarks` at all). Both use the identical schema, so we
/// read whichever exists; the later dedup-by-URL collapses any overlap.
fn read_chromium_profile(profile_dir: &Path, browser: &str, out: &mut Vec<Bookmark>) {
    read_chromium_bookmarks(&profile_dir.join("Bookmarks"), browser, out);
    read_chromium_bookmarks(&profile_dir.join("AccountBookmarks"), browser, out);
}

fn firefox_profile_dir(parent: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(parent).ok()?;
    let mut fallback = None;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.ends_with(".default-release") || name_str.ends_with(".default") {
            // Prefer a release profile over a dev edition / nightly default.
            if name_str.contains("default-release") {
                return Some(entry.path());
            }
            fallback = Some(entry.path());
        }
    }
    fallback
}

fn read_firefox_bookmarks(profile_dir: &Path, cache_dir: &Path, out: &mut Vec<Bookmark>) {
    let places = profile_dir.join("places.sqlite");
    if !places.exists() {
        return;
    }

    // Firefox may have the database locked; copy it to the injected transient
    // cache directory before reading.
    let _ = std::fs::create_dir_all(cache_dir);
    let tmp = cache_dir.join("places.sqlite");
    let _ = std::fs::remove_file(&tmp);
    if std::fs::copy(&places, &tmp).is_err() {
        return;
    }

    let Ok(conn) =
        rusqlite::Connection::open_with_flags(&tmp, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
    else {
        return;
    };

    let mut stmt = match conn.prepare(
        "SELECT b.title, p.url
         FROM moz_bookmarks b
         JOIN moz_places p ON b.fk = p.id
         WHERE b.type = 1 AND p.url NOT NULL AND p.url <> ''",
    ) {
        Ok(s) => s,
        Err(_) => return,
    };

    let rows = stmt.query_map([], |row| {
        let title: Option<String> = row.get(0)?;
        let url: String = row.get(1)?;
        Ok((title.unwrap_or_default(), url))
    });

    if let Ok(rows) = rows {
        for row in rows.flatten() {
            let (title, url) = row;
            let name = if title.trim().is_empty() {
                url.clone()
            } else {
                title
            };
            out.push(Bookmark {
                name,
                url,
                browser: "Firefox".to_string(),
            });
        }
    }
}

/// Chromium profile roots under an injected `%LOCALAPPDATA%`, matching the
/// reference Windows browser names and order.
pub fn windows_chromium_browser_paths(local_app_data: &Path) -> Vec<(String, PathBuf)> {
    let base = local_app_data;
    // On Windows, Chromium browsers nest their profiles under a
    // "User Data" subdirectory.
    vec![
        ("Chrome".to_string(), base.join("Google/Chrome/User Data")),
        (
            "Chrome Canary".to_string(),
            base.join("Google/Chrome SxS/User Data"),
        ),
        ("Edge".to_string(), base.join("Microsoft/Edge/User Data")),
        (
            "Brave".to_string(),
            base.join("BraveSoftware/Brave-Browser/User Data"),
        ),
    ]
}

/// Firefox profiles parent directory under an injected `%APPDATA%`.
pub fn windows_firefox_profiles_dir(roaming_app_data: &Path) -> PathBuf {
    roaming_app_data.join("Mozilla/Firefox/Profiles")
}

/// Bookmark discovery over explicit browser roots and a Firefox SQLite copy
/// cache. All methods are blocking; call from an application worker.
#[derive(Debug, Clone)]
pub struct BookmarkService {
    chromium_roots: Vec<(String, PathBuf)>,
    firefox_profiles_dir: Option<PathBuf>,
    firefox_cache_dir: PathBuf,
}

impl BookmarkService {
    /// Build the Windows layout from injected `%LOCALAPPDATA%`, `%APPDATA%` and
    /// a transient cache directory for Firefox's copied `places.sqlite`.
    pub fn windows(
        local_app_data: &Path,
        roaming_app_data: &Path,
        firefox_cache_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            chromium_roots: windows_chromium_browser_paths(local_app_data),
            firefox_profiles_dir: Some(windows_firefox_profiles_dir(roaming_app_data)),
            firefox_cache_dir: firefox_cache_dir.into(),
        }
    }

    /// Fixture/custom constructor with fully injected sources.
    pub fn from_sources(
        chromium_roots: Vec<(String, PathBuf)>,
        firefox_profiles_dir: Option<PathBuf>,
        firefox_cache_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            chromium_roots,
            firefox_profiles_dir,
            firefox_cache_dir: firefox_cache_dir.into(),
        }
    }

    /// Read all available bookmark stores, dedupe by URL keeping the first
    /// (Chrome before Chrome Canary/Edge/Brave/Firefox), and sort by
    /// lowercased name. Missing or malformed stores are ignored.
    pub fn list_bookmarks(&self) -> Result<Vec<Bookmark>, String> {
        let mut out: Vec<Bookmark> = Vec::new();

        for (name, root) in &self.chromium_roots {
            // Some Chromium variants keep profiles under "Default", others use
            // "Profile 1", etc. Read Default if present; also read Profile N.
            let default_profile = root.join("Default");
            if default_profile.exists() {
                read_chromium_profile(&default_profile, name, &mut out);
            }
            if let Ok(entries) = std::fs::read_dir(root) {
                for entry in entries.flatten() {
                    let file_name = entry.file_name();
                    let fname = file_name.to_string_lossy();
                    if fname.starts_with("Profile ") {
                        read_chromium_profile(&entry.path(), name, &mut out);
                    }
                }
            }
        }

        if let Some(parent) = &self.firefox_profiles_dir
            && let Some(profile) = firefox_profile_dir(parent)
        {
            read_firefox_bookmarks(&profile, &self.firefox_cache_dir, &mut out);
        }

        // Dedupe by URL, keeping the first (usually Chrome before Edge, etc.).
        let mut seen = HashSet::new();
        out.retain(|b| seen.insert(b.url.clone()));

        out.sort_by_key(|a| a.name.to_lowercase());
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write_file(path: &Path, content: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    #[test]
    fn chromium_profiles_are_discovered_deduped_and_sorted() {
        let dir = tempfile::tempdir().unwrap();
        let chrome = dir.path().join("Chrome/User Data");
        let edge = dir.path().join("Edge/User Data");

        write_file(
            &chrome.join("Default/Bookmarks"),
            r#"{"roots":{"bookmark_bar":{"type":"folder","children":[
                {"type":"folder","name":"Nested","children":[
                    {"type":"url","name":"Alpha","url":"https://alpha.test/"}
                ]},
                {"type":"url","name":"Zeta","url":"https://zeta.test/"},
                {"type":"url","name":"","url":"https://empty-name.test/"},
                {"type":"url","name":"No URL","url":""}
            ]}}}"#,
        );
        write_file(
            &chrome.join("Default/AccountBookmarks"),
            r#"{"roots":{"sync":{"type":"folder","children":[
                {"type":"url","name":"Synced","url":"https://synced.test/"}
            ]}}}"#,
        );
        write_file(
            &chrome.join("Profile 1/Bookmarks"),
            r#"{"roots":{"bookmark_bar":{"type":"folder","children":[
                {"type":"url","name":"Profile One","url":"https://profile1.test/"}
            ]}}}"#,
        );
        // Invalid JSON, non-"Profile " folder, and unrelated files are ignored.
        write_file(&chrome.join("Profile 2/Bookmarks"), "not json");
        write_file(
            &chrome.join("ProfileX/Bookmarks"),
            r#"{"roots":{"bookmark_bar":{"type":"url","name":"Ignored","url":"https://ignored.test/"}}}"#,
        );
        write_file(
            &edge.join("Default/Bookmarks"),
            r#"{"roots":{"bookmark_bar":{"type":"folder","children":[
                {"type":"url","name":"Edge Only","url":"https://edge.test/"},
                {"type":"url","name":"Duplicate Alpha","url":"https://alpha.test/"}
            ]}}}"#,
        );

        let service = BookmarkService::from_sources(
            vec![("Chrome".to_string(), chrome), ("Edge".to_string(), edge)],
            None,
            dir.path().join("cache"),
        );
        let bookmarks = service.list_bookmarks().unwrap();
        let summary: Vec<(&str, &str, &str)> = bookmarks
            .iter()
            .map(|b| (b.name.as_str(), b.browser.as_str(), b.url.as_str()))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("Alpha", "Chrome", "https://alpha.test/"),
                ("Edge Only", "Edge", "https://edge.test/"),
                ("Profile One", "Chrome", "https://profile1.test/"),
                ("Synced", "Chrome", "https://synced.test/"),
                ("Zeta", "Chrome", "https://zeta.test/"),
            ]
        );
    }

    fn create_places_sqlite(profile_dir: &Path) {
        fs::create_dir_all(profile_dir).unwrap();
        let conn = rusqlite::Connection::open(profile_dir.join("places.sqlite")).unwrap();
        conn.execute_batch(
            "CREATE TABLE moz_places (id INTEGER PRIMARY KEY, url TEXT);
             CREATE TABLE moz_bookmarks (id INTEGER PRIMARY KEY, type INTEGER, fk INTEGER, title TEXT);
             INSERT INTO moz_places (id, url) VALUES
                (1, 'https://firefox.test/'),
                (2, 'https://null-title.test/'),
                (3, ''),
                (4, 'https://whitespace.test/');
             INSERT INTO moz_bookmarks (id, type, fk, title) VALUES
                (10, 1, 1, 'Firefox Bookmark'),
                (11, 1, 2, NULL),
                (12, 1, 3, 'Empty URL'),
                (13, 1, 4, '   '),
                (14, 2, 1, 'Folder');
            ",
        )
        .unwrap();
    }

    #[test]
    fn firefox_prefers_default_release_and_reads_places_sqlite() {
        let dir = tempfile::tempdir().unwrap();
        let profiles = dir.path().join("Firefox/Profiles");
        create_places_sqlite(&profiles.join("aaa.default"));
        create_places_sqlite(&profiles.join("zzz.default-release"));
        // Overwrite the release copy with the expected fixture (same helper is
        // deterministic, but make the distinction explicit).
        let release = profiles.join("zzz.default-release/places.sqlite");
        let conn = rusqlite::Connection::open(&release).unwrap();
        conn.execute(
            "UPDATE moz_bookmarks SET title = 'Release Bookmark' WHERE id = 10",
            [],
        )
        .unwrap();
        drop(conn);

        let cache = dir.path().join("cache");
        let service = BookmarkService::from_sources(vec![], Some(profiles), &cache);
        let bookmarks = service.list_bookmarks().unwrap();
        let names: Vec<&str> = bookmarks.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "https://null-title.test/",
                "https://whitespace.test/",
                "Release Bookmark",
            ]
        );
        assert!(bookmarks.iter().all(|b| b.browser == "Firefox"));
        assert!(cache.join("places.sqlite").is_file());
        assert!(bookmarks.iter().all(|b| !b.url.is_empty()));
    }

    #[test]
    fn firefox_falls_back_to_default_profile_and_missing_sources_are_empty() {
        let dir = tempfile::tempdir().unwrap();
        let profiles = dir.path().join("profiles");
        create_places_sqlite(&profiles.join("abc.default"));
        fs::create_dir_all(profiles.join("not-a-profile")).unwrap();

        let cache = dir.path().join("cache");
        let service = BookmarkService::from_sources(vec![], Some(profiles.clone()), &cache);
        let bookmarks = service.list_bookmarks().unwrap();
        assert_eq!(bookmarks.len(), 3);
        assert!(bookmarks.iter().all(|b| b.browser == "Firefox"));

        let missing = BookmarkService::from_sources(
            vec![("Chrome".to_string(), dir.path().join("missing-chrome"))],
            Some(dir.path().join("missing-profiles")),
            dir.path().join("cache2"),
        );
        assert!(missing.list_bookmarks().unwrap().is_empty());
    }

    #[test]
    fn windows_layout_uses_injected_appdata_paths() {
        let local = Path::new("fixture-local");
        let roaming = Path::new("fixture-roaming");
        let browsers = windows_chromium_browser_paths(local);
        let names: Vec<&str> = browsers.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, vec!["Chrome", "Chrome Canary", "Edge", "Brave"]);
        assert_eq!(browsers[0].1, local.join("Google/Chrome/User Data"));
        assert_eq!(browsers[1].1, local.join("Google/Chrome SxS/User Data"));
        assert_eq!(browsers[2].1, local.join("Microsoft/Edge/User Data"));
        assert_eq!(
            browsers[3].1,
            local.join("BraveSoftware/Brave-Browser/User Data")
        );
        assert_eq!(
            windows_firefox_profiles_dir(roaming),
            roaming.join("Mozilla/Firefox/Profiles")
        );

        let service = BookmarkService::windows(local, roaming, "fixture-cache");
        assert_eq!(service.chromium_roots.len(), 4);
        assert_eq!(service.firefox_cache_dir, PathBuf::from("fixture-cache"));
    }
}
