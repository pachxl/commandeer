//! Tauri-free Windows services extracted from the Commandeer reference
//! (`91a4244d12e8d848e37d8a95c43da8074b35bc8a`).
//!
//! All services take explicit [`AppPaths`] instead of reading a Tauri handle, and
//! expose synchronous methods intended to be called from application workers.
//! No runtime or UI is created here.

pub mod config;
pub mod migration;
pub mod paths;
pub mod persistence;
pub mod scripts;
pub mod store;

#[cfg(target_os = "windows")]
pub mod clipboard;

pub use config::{AppConfig, ConfigService, default_scripts_dir, default_scripts_dir_for};
pub use migration::{
    LEGACY_IDENTIFIER, LEGACY_SEED_MARKER, LEGACY_STARTERS, MIGRATION_MARKER, MigrationReport,
    cleanup_legacy_seeded_scripts_in, migrate_legacy_identifier,
};
pub use paths::{APP_IDENTIFIER, AppPaths, forward_slash_path};
pub use persistence::atomic_write;
pub use scripts::{
    ScriptArgument, ScriptInfo, ScriptMetadata, ScriptService, list_scripts, read_text_preview,
    reveal_path, run_script, run_script_capture,
};
pub use store::{CommandOverride, Note, Quicklink, StoreService, Theme, default_quicklinks};

#[cfg(target_os = "windows")]
pub use clipboard::{
    ClipboardDb, ClipboardItem, ClipboardMonitor, MAX_HISTORY as CLIPBOARD_MAX_HISTORY,
    read_clipboard_text, write_clipboard_text,
};
