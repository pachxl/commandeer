//! Bookmarks provider (`src/providers/bookmarks.ts`, Windows behavior).
//!
//! Bookmark discovery itself stays in `commandeer_files::BookmarkService`; the
//! provider reads `Vec<Bookmark>` through the host and builds commands/search
//! rows with the reference metadata and Open URL action.

use std::sync::Arc;

use commandeer_core::palette::{Command as CoreCommand, CommandSource};
use commandeer_core::ranking::js_trim;
use commandeer_files::Bookmark;

use crate::host::ProviderHost;
use crate::model::{CommandAction, CommandData, ProviderCommand};

/// Port of `bookmarkCommand`.
pub fn bookmark_command(bookmark: &Bookmark) -> ProviderCommand {
    let mut command = ProviderCommand::new(
        format!("bookmark:{}", bookmark.url),
        &bookmark.name,
        "bookmark",
    );
    command.description = Some(format!("{} · {}", bookmark.browser, bookmark.url));
    command.source = Some(CommandSource::Bookmark);
    command.folder_name = Some("Bookmarks".to_string());
    command.keywords = vec![
        bookmark.name.clone(),
        bookmark.url.clone(),
        bookmark.browser.clone(),
    ];
    command.action_label = Some("Open".to_string());
    command.data = CommandData::Bookmark {
        bookmark: bookmark.clone(),
    };
    command.action = Some(CommandAction::OpenUrl {
        url: bookmark.url.clone(),
    });
    command
}

/// Port of `loadBookmarkCommands()` over supplied bookmark records.
pub fn bookmark_commands(bookmarks: &[Bookmark]) -> Vec<ProviderCommand> {
    bookmarks.iter().map(bookmark_command).collect()
}

/// Port of `loadBookmarkCommands()` through the injected host.
pub fn load_bookmark_commands(host: &mut dyn ProviderHost) -> Result<Vec<ProviderCommand>, String> {
    let bookmarks = host.list_bookmarks()?;
    Ok(bookmark_commands(&bookmarks))
}

/// Pure bookmark search over an already-warmed snapshot. Lowercase substring
/// match over name/url requiring at least two UTF-16 code units; shorter
/// queries return early. The rows, order and filters match [`bookmark_search`].
pub fn bookmark_search_from(bookmarks: &[Bookmark], query: &str) -> Vec<ProviderCommand> {
    let trimmed = js_trim(query).to_lowercase();
    if trimmed.is_empty() || trimmed.encode_utf16().count() < 2 {
        return Vec::new();
    }
    bookmarks
        .iter()
        .filter(|bookmark| {
            bookmark.name.to_lowercase().contains(&trimmed)
                || bookmark.url.to_lowercase().contains(&trimmed)
        })
        .map(bookmark_command)
        .collect()
}

/// Prepared bookmark record with lowercase match fields and ready provider/core
/// commands shared by Arc. The snapshot builds these once off the UI thread so
/// searches only perform substring checks and share matching rows.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedBookmark {
    name_lower: String,
    url_lower: String,
    command: Arc<ProviderCommand>,
    core_command: Arc<CoreCommand>,
}

impl PreparedBookmark {
    pub fn new(bookmark: &Bookmark) -> Self {
        let command = bookmark_command(bookmark);
        let core_command = Arc::new(command.to_core_command());
        Self {
            name_lower: bookmark.name.to_lowercase(),
            url_lower: bookmark.url.to_lowercase(),
            command: Arc::new(command),
            core_command,
        }
    }

    fn matches(&self, trimmed_lower: &str) -> bool {
        self.name_lower.contains(trimmed_lower) || self.url_lower.contains(trimmed_lower)
    }

    pub fn provider_command(&self) -> &ProviderCommand {
        &self.command
    }

    pub fn provider_command_arc(&self) -> Arc<ProviderCommand> {
        Arc::clone(&self.command)
    }

    pub fn core_command(&self) -> &CoreCommand {
        &self.core_command
    }

    pub fn core_command_arc(&self) -> Arc<CoreCommand> {
        Arc::clone(&self.core_command)
    }
}

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn hash_bytes(hash: &mut u64, bytes: &[u8]) {
    for &byte in bytes {
        *hash ^= u64::from(byte);
        *hash = hash.wrapping_mul(FNV_PRIME);
    }
}

fn hash_usize(hash: &mut u64, value: usize) {
    hash_bytes(hash, &(value as u64).to_le_bytes());
}

fn hash_str(hash: &mut u64, value: &str) {
    hash_usize(hash, value.len());
    hash_bytes(hash, value.as_bytes());
}

/// Cheap content fingerprint over the raw bookmark records, computed while
/// preparing the snapshot so publication can compare it off the hot lock.
fn fingerprints(bookmarks: &[Bookmark]) -> u64 {
    let mut hash = FNV_OFFSET_BASIS;
    hash_usize(&mut hash, bookmarks.len());
    for bookmark in bookmarks {
        hash_str(&mut hash, &bookmark.name);
        hash_str(&mut hash, &bookmark.url);
        hash_str(&mut hash, &bookmark.browser);
    }
    hash
}

/// Warmed bookmark snapshot prepared for repeated synchronous searches.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedBookmarks {
    entries: Vec<Arc<PreparedBookmark>>,
    fingerprint: u64,
}

impl Default for PreparedBookmarks {
    fn default() -> Self {
        Self::new(&[])
    }
}

impl PreparedBookmarks {
    pub fn new(bookmarks: &[Bookmark]) -> Self {
        Self {
            fingerprint: fingerprints(bookmarks),
            entries: bookmarks
                .iter()
                .map(|bookmark| Arc::new(PreparedBookmark::new(bookmark)))
                .collect(),
        }
    }

    /// Cheap content identity for snapshot publication; equal bookmark records
    /// always produce the same fingerprint.
    pub fn content_fingerprint(&self) -> u64 {
        self.fingerprint
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Lowercase substring match over prepared name/url fields, preserving the
    /// exact row order, ids and output of [`bookmark_search_from`].
    pub fn search(&self, query: &str) -> Vec<Arc<PreparedBookmark>> {
        let trimmed = js_trim(query).to_lowercase();
        if trimmed.is_empty() || trimmed.encode_utf16().count() < 2 {
            return Vec::new();
        }
        self.entries
            .iter()
            .filter(|bookmark| bookmark.matches(&trimmed))
            .cloned()
            .collect()
    }

    /// Owned provider rows for tests and legacy callers; shares prepared data.
    pub fn search_commands(&self, query: &str) -> Vec<ProviderCommand> {
        self.search(query)
            .iter()
            .map(|bookmark| bookmark.provider_command().clone())
            .collect()
    }
}

/// Port of `bookmarksProvider.search(query, config)`: lowercase substring
/// match over name/url requiring at least two UTF-16 code units; queries shorter
/// than that return early without reading bookmarks.
pub fn bookmark_search(
    query: &str,
    host: &mut dyn ProviderHost,
) -> Result<Vec<ProviderCommand>, String> {
    let trimmed = js_trim(query).to_lowercase();
    if trimmed.is_empty() || trimmed.encode_utf16().count() < 2 {
        return Ok(Vec::new());
    }
    let bookmarks = host.list_bookmarks()?;
    Ok(bookmark_search_from(&bookmarks, query))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{HostRequest, MemoryHost};
    use crate::model::{ActivationOutcome, RootActivation};

    fn bookmark(name: &str, url: &str, browser: &str) -> Bookmark {
        Bookmark {
            name: name.to_string(),
            url: url.to_string(),
            browser: browser.to_string(),
        }
    }

    #[test]
    fn bookmark_command_matches_reference_fields_and_open_action() {
        let bookmark = bookmark("Example", "https://example.test/path", "Chrome");
        let command = bookmark_command(&bookmark);
        assert_eq!(command.id, "bookmark:https://example.test/path");
        assert_eq!(command.label, "Example");
        assert_eq!(
            command.description.as_deref(),
            Some("Chrome · https://example.test/path")
        );
        assert_eq!(command.icon, "bookmark");
        assert_eq!(command.source, Some(CommandSource::Bookmark));
        assert_eq!(command.folder_name.as_deref(), Some("Bookmarks"));
        assert_eq!(
            command.keywords,
            vec!["Example", "https://example.test/path", "Chrome"]
        );
        assert_eq!(command.action_label.as_deref(), Some("Open"));
        assert_eq!(
            command.data,
            CommandData::Bookmark {
                bookmark: bookmark.clone()
            }
        );
        assert_eq!(
            command.activation(),
            RootActivation::Action(CommandAction::OpenUrl {
                url: "https://example.test/path".to_string()
            })
        );
        let mut host = MemoryHost::new();
        assert_eq!(
            command.activate(&mut host).unwrap(),
            ActivationOutcome::Done
        );
        assert_eq!(
            host.requests,
            vec![HostRequest::OpenUrl {
                url: "https://example.test/path".to_string()
            }]
        );
        let item = command.to_palette_item();
        assert_eq!(item.label, "Example");
        assert_eq!(
            item.sublabel.as_deref(),
            Some("Chrome · https://example.test/path")
        );
    }

    #[test]
    fn load_and_search_read_bookmarks_from_host_with_reference_filters() {
        let mut host = MemoryHost::new();
        host.bookmarks = vec![
            bookmark("Alpha", "https://alpha.test/", "Chrome"),
            bookmark("Beta", "https://beta.test/alpha", "Firefox"),
            bookmark("Gamma", "https://gamma.test/", "Edge"),
        ];
        let commands = load_bookmark_commands(&mut host).unwrap();
        assert_eq!(
            commands
                .iter()
                .map(|command| command.id.as_str())
                .collect::<Vec<_>>(),
            vec![
                "bookmark:https://alpha.test/",
                "bookmark:https://beta.test/alpha",
                "bookmark:https://gamma.test/",
            ]
        );
        assert_eq!(host.requests, vec![HostRequest::ListBookmarks]);

        // Short queries do not touch the bookmarks listing.
        host.requests.clear();
        assert!(bookmark_search(" a ", &mut host).unwrap().is_empty());
        assert!(host.requests.is_empty());

        let matches = bookmark_search("  ALPHA ", &mut host).unwrap();
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0].id, "bookmark:https://alpha.test/");
        assert_eq!(matches[1].id, "bookmark:https://beta.test/alpha");
        assert_eq!(host.requests, vec![HostRequest::ListBookmarks]);

        let snapshot = [
            bookmark("Alpha", "https://alpha.test/", "Chrome"),
            bookmark("Beta", "https://beta.test/alpha", "Firefox"),
            bookmark("Gamma", "https://gamma.test/", "Edge"),
        ];
        assert_eq!(bookmark_search_from(&snapshot, "  ALPHA "), matches);
        assert!(bookmark_search_from(&snapshot, " a ").is_empty());
    }

    #[test]
    fn prepared_search_matches_legacy_bookmark_search_exactly() {
        let bookmarks = vec![
            bookmark("Alpha", "https://alpha.test/", "Chrome"),
            bookmark("ßeta Straße", "https://BETA.test/STRASSE", "Firefox"),
            bookmark("Éclair", "https://éclair.test/café", "Edge"),
            bookmark("Duplicate", "https://alpha.test/", "Edge"),
            bookmark("Another", "https://github.com/example/project", "Chrome"),
            bookmark("HTTPS", "HTTPS://UPPER.TEST/HT", "Chrome"),
        ];
        let queries = [
            "  ALPHA ",
            " a ",
            "",
            "ht",
            "HT",
            "  ",
            "straße",
            "STRASSE",
            "éclair",
            "ÉCLAIR",
            "github",
            "https://alpha.test/",
            "d",
            "\u{feff}ht",
            " no-match ",
        ];
        let prepared = PreparedBookmarks::new(&bookmarks);
        assert_eq!(prepared.len(), bookmarks.len());

        let mut host = MemoryHost::new();
        host.bookmarks = bookmarks.clone();
        for query in queries {
            let expected = bookmark_search(query, &mut host).unwrap();
            assert_eq!(
                prepared.search_commands(query),
                expected,
                "prepared provider rows differ for query {query:?}"
            );
            assert_eq!(
                bookmark_search_from(&bookmarks, query),
                expected,
                "reference snapshot rows differ for query {query:?}"
            );
            let matches = prepared.search(query);
            let provider: Vec<ProviderCommand> = matches
                .iter()
                .map(|bookmark| bookmark.provider_command().clone())
                .collect();
            assert_eq!(provider, expected, "provider rows differ for {query:?}");
            let core: Vec<Arc<CoreCommand>> = matches
                .iter()
                .map(|bookmark| bookmark.core_command_arc())
                .collect();
            let expected_core: Vec<Arc<CoreCommand>> = expected
                .iter()
                .map(|command| Arc::new(command.to_core_command()))
                .collect();
            assert_eq!(core, expected_core, "core rows differ for {query:?}");
        }
        // Repeated searches share the prepared records rather than rebuilding.
        let first = prepared.search("alpha");
        let second = prepared.search("alpha");
        assert_eq!(first.len(), second.len());
        assert!(
            first
                .iter()
                .zip(&second)
                .all(|(left, right)| Arc::ptr_eq(left, right))
        );
    }
}
