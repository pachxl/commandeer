//! Portable Windows usage-command ports and polling state for the GPUI
//! palette's Claude, Codex and Antigravity panels.
//!
//! Every ambient dependency (credentials/roots via the environment, cache
//! directory, clock, random source, HTTP transport and CLI process launcher)
//! is injected so tests use synthetic credentials and local sockets only.

pub mod antigravity;
pub mod claude;
pub mod codex;
pub mod context;
pub mod env;
pub mod format;
pub mod http;
pub mod poll;
pub mod process;
pub mod secret;
pub mod types;

pub use antigravity::{
    AGY_LOG_FILE_NAME, AGY_NOT_FOUND, AGY_SIGNED_OUT, AGY_USAGE_ERROR, USAGE_TIMEOUT,
    fetch_antigravity_usage, find_agy, parse_usage_output,
};
pub use claude::{
    credentials_path as claude_credentials_path, fetch_claude_usage, normalize_usage_payload,
};
pub use codex::{
    credential_field as codex_credential_field, credential_paths as codex_credential_paths,
    fetch_codex_usage,
};
pub use context::{CLAUDE_USAGE_URL, CODEX_USAGE_URL, UsageContext, UsageEndpoints};
pub use env::UsageEnvironment;
pub use format::{
    StatLevel, format_duration_ms, format_gb, format_reset_epoch, format_reset_iso, group_label,
    normalized_percent, plan_label, stat_level, window_label,
};
pub use http::{HttpClient, HttpRequest, HttpResponse, ReqwestClient};
pub use poll::{
    AdaptivePollState, CachedAntigravity, CachedClaude, CachedCodex, Clock, FileStore,
    KeyValueStore, MemoryStore, RandomSource, SimplePollState, SystemClock, SystemRandom,
    UsageSession, clamp_interval, load_antigravity_cache, load_claude_cache, load_codex_cache,
    parse_rate_limit_seconds,
};
pub use process::{
    ProcessError, ProcessLauncher, ProcessOutput, ProcessSpec, WindowsProcessLauncher,
};
pub use secret::SecretString;
pub use types::{
    AntigravityGroup, AntigravityLimit, AntigravityUsage, ClaudeLimit, ClaudeModel, ClaudeScope,
    ClaudeUsage, CodexAdditionalRateLimit, CodexCredits, CodexRateLimit, CodexRateLimitWindow,
    CodexUsage,
};
