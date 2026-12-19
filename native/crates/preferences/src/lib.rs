//! Native preference import/storage bridge for Commandeer.
//!
//! This crate owns only the handoff between the legacy Tauri WebView's durable
//! `localStorage` preferences and the native UI preference file. It deliberately
//! does not locate an application profile, open WebView/browser databases, read
//! real user storage, or implement the WebView exporter or installer. Callers
//! inject explicit export and native-state file paths (and the exact Tauri
//! own-origin string) so tests and preflight tools operate on synthetic
//! profiles.
//!
//! # Formats
//!
//! The raw export is a versioned JSON envelope produced from the Tauri origin's
//! allowlisted keys:
//!
//! ```json
//! {
//!   "format": "commandeer.tauri-preference-export",
//!   "version": 1,
//!   "origin": "http://tauri.localhost",
//!   "exportedAtMs": 1766145600000,
//!   "entries": {
//!     "commandeer:gamemode": "true",
//!     "commandeer:frecency": "{\"cmd\":{\"visitCount\":2,\"lastVisitedAt\":123}}"
//!   }
//! }
//! ```
//!
//! The native state file is also a versioned JSON envelope containing the
//! normalized preferences, freshness timestamp, and import provenance:
//!
//! ```json
//! {
//!   "format": "commandeer.native-preference-state",
//!   "version": 1,
//!   "updatedAtMs": 1766145600000,
//!   "preferences": {
//!     "gameMode": false,
//!     "visibility": {
//!       "claudeUsage": false,
//!       "codexUsage": false,
//!       "antigravityUsage": false,
//!       "webSearch": true,
//!       "systemStats": true
//!     },
//!     "frecency": {},
//!     "suppressedConfirmations": []
//!   },
//!   "import": {
//!     "exportFingerprint": "0123456789abcdef",
//!     "exportedAtMs": 1766145600000,
//!     "importedAtMs": 1766145601000,
//!     "origin": "http://tauri.localhost"
//!   }
//! }
//! ```
//!
//! Only the nine allowlisted localStorage keys are considered:
//! Game Mode, the five visibility switches, frecency, last command and
//! remembered confirmation keys. Everything else in an export is ignored, and
//! confirmation suppression accepts only the three keys known to the live
//! reference. See `README.md` for the API, recovery model and residual risks.

mod bridge;
mod error;
mod export;
mod model;
mod state;

pub use bridge::{
    ImportOutcome, ImportReport, ImportStatus, InterruptionInfo, InterruptionRecovery, JournalKind,
    PreferenceBridge, PreflightReport, PreflightStatus, StaleExportReason, unix_time_ms,
};
pub use error::{BadExportReason, BridgeError, NativeStateError};
pub use export::{
    ImportWarning, RawTauriExport, VerifiedExport, export_fingerprint, is_allowlisted_key,
    verify_export_bytes,
};
pub use model::{
    FrecencyBook, FrecencyEntry, ImportProvenance, KNOWN_CONFIRMATION_KEYS, MAX_COMMAND_ID_BYTES,
    MAX_FRECENCY_ENTRIES, MAX_LAST_COMMAND_BYTES, NativeUiPreferences, NativeUiState,
    VisibilityPreferences, frecency_bonus, is_known_confirmation_key,
};
pub use state::{encode_native_state_bytes, parse_native_state_bytes};

/// Format marker for raw Tauri own-origin exports.
pub const EXPORT_FORMAT: &str = "commandeer.tauri-preference-export";
/// Format marker for the native UI preference file.
pub const NATIVE_STATE_FORMAT: &str = "commandeer.native-preference-state";
/// Supported schema version for both envelopes.
pub const SCHEMA_VERSION: u32 = 1;

/// File names shared by the installed app and migration preflight.
pub const NATIVE_STATE_FILE: &str = "ui-state-v1.json";
pub const RAW_EXPORT_FILE: &str = "webview-prefs-export-v1.json";

/// Maximum accepted raw export file size.
pub const MAX_EXPORT_BYTES: usize = 1024 * 1024;
/// Maximum accepted native state file size.
pub const MAX_NATIVE_STATE_BYTES: usize = 1024 * 1024;
/// Maximum accepted size of one raw localStorage string value.
pub const MAX_ENTRY_VALUE_BYTES: usize = 512 * 1024;
/// Maximum raw frecency map entries inspected before the 200-entry bound.
pub const MAX_RAW_FRECENCY_ENTRIES: usize = 10_000;
/// Maximum confirmation suppression array items inspected.
pub const MAX_CONFIRMATION_ITEMS: usize = 1024;
/// Maximum warnings carried in an outcome/report.
pub const MAX_WARNINGS: usize = 64;
/// Maximum size of the recovery journal.
pub const MAX_JOURNAL_BYTES: usize = 64 * 1024;

/// The live reference exports only these nine localStorage keys.
pub const KEY_GAME_MODE: &str = "commandeer:gamemode";
pub const KEY_CLAUDE_USAGE_VISIBLE: &str = "commandeer:claude-usage-visible";
pub const KEY_CODEX_USAGE_VISIBLE: &str = "commandeer:codex-usage-visible";
pub const KEY_ANTIGRAVITY_USAGE_VISIBLE: &str = "commandeer:antigravity-usage-visible";
pub const KEY_WEB_SEARCH_VISIBLE: &str = "commandeer:web-search-visible";
pub const KEY_SYSTEM_STATS_VISIBLE: &str = "commandeer:system-stats-visible";
pub const KEY_FRECENCY: &str = "commandeer:frecency";
pub const KEY_CONFIRM_SUPPRESSED: &str = "commandeer:confirm-suppressed";
pub const KEY_LAST_COMMAND: &str = "commandeer:last";

/// Complete allowlist of raw Tauri localStorage keys accepted by the bridge.
pub const ALLOWLISTED_KEYS: &[&str] = &[
    KEY_GAME_MODE,
    KEY_CLAUDE_USAGE_VISIBLE,
    KEY_CODEX_USAGE_VISIBLE,
    KEY_ANTIGRAVITY_USAGE_VISIBLE,
    KEY_WEB_SEARCH_VISIBLE,
    KEY_SYSTEM_STATS_VISIBLE,
    KEY_FRECENCY,
    KEY_CONFIRM_SUPPRESSED,
    KEY_LAST_COMMAND,
];

/// Default Windows Tauri v2 own-origin. Callers should pass the exact
/// installed origin they expect rather than assuming this constant.
pub const WINDOWS_TAURI_ORIGIN: &str = "http://tauri.localhost";
