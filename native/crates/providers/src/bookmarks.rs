//! Bookmarks provider (`src/providers/bookmarks.ts`, Windows behavior).
//!
//! Bookmark discovery itself stays in `commandeer_files::BookmarkService`; the
//! provider reads `Vec<Bookmark>` through the host and builds commands/search
//! rows with the reference metadata and Open URL action.

use commandeer_core::palette::CommandSource;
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
}
