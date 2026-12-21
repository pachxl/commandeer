//! Tauri-free Windows file services extracted from the Commandeer reference
//! (`91a4244d12e8d848e37d8a95c43da8074b35bc8a`).
//!
//! Modules mirror the reference command modules:
//! - [`file_index`]: SQLite + FTS5 trigram index, scanning, and a stoppable
//!   watcher manager.
//! - [`search`]: global file search order (index -> Windows Everything IPC ->
//!   walkdir fallback), file metadata/thumbnail info, and the Everything wire
//!   protocol.
//! - [`explorer`]: Explorer foreground-location capture (injected HWND integer
//!   at the native boundary) and recursive folder listing.
//! - [`icons`]: native shell icons with the reference representative reuse
//!   rules and an injectable resolver for fixtures.
//! - [`bookmarks`]: Chromium profile and Firefox `places.sqlite` bookmark
//!   discovery from injected roots.
//!
//! Everything is synchronous and intended to be called from application
//! workers. Paths, roots, SQLite databases, browser profiles and fixtures are
//! injected explicitly; no runtime, UI, or Tauri handle is created here.

pub mod bookmarks;
pub mod explorer;
pub mod file_index;
pub mod icons;
pub mod locations;
pub mod search;

mod util;

pub use bookmarks::{Bookmark, BookmarkService};
#[cfg(target_os = "windows")]
pub use explorer::decode_file_url;
pub use explorer::{ExplorerSession, FileEntry, LocationResolver, list_files_recursive};
pub use file_index::{
    FileIndex, IndexEvent, IndexManager, IndexedBatch, IndexedFile, apply_event, read_search_roots,
    scan_index,
};
pub use icons::{IconService, NativeIconResolver, WindowsIconResolver, is_current_executable};
pub use locations::SearchLocations;
pub use search::{
    EverythingSearch, FileInfo, FileResult, FileSearchService, fallback_file_search,
    fallback_file_search_cancellable, file_info, scoped_everything_query,
};
