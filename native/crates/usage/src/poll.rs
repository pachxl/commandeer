//! Polling state machines, adaptive backoff and persisted localStorage-shaped
//! caching shared by the three usage panels.

use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread::JoinHandle,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::types::{AntigravityGroup, AntigravityUsage, ClaudeLimit, ClaudeUsage, CodexUsage};

pub const CLAUDE_BASE_INTERVAL_MS: u64 = 5 * 60_000;
pub const CLAUDE_MAX_INTERVAL_MS: u64 = 30 * 60_000;
pub const CODEX_BASE_INTERVAL_MS: u64 = 5 * 60_000;
pub const CODEX_MAX_INTERVAL_MS: u64 = 30 * 60_000;
pub const JITTER_MS: u64 = 15_000;
pub const ANTIGRAVITY_BASE_INTERVAL_MS: u64 = 5 * 60_000;
pub const ANTIGRAVITY_JITTER_MS: u64 = 15_000;

pub const CLAUDE_CACHE_KEY: &str = "commandeer:claude-usage";
pub const CLAUDE_STATE_KEY: &str = "commandeer:claude-poll-state-v2";
pub const CLAUDE_ERROR_KEY: &str = "commandeer:claude-usage-error";
pub const CODEX_CACHE_KEY: &str = "commandeer:codex-usage";
pub const CODEX_STATE_KEY: &str = "commandeer:codex-poll-state";
pub const ANTIGRAVITY_CACHE_KEY: &str = "commandeer:antigravity-usage";
pub const ANTIGRAVITY_STATE_KEY: &str = "commandeer:antigravity-poll-state";
pub const ANTIGRAVITY_ERROR_KEY: &str = "commandeer:antigravity-usage-error";

pub trait Clock: Send + Sync {
    fn now_ms(&self) -> u64;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis() as u64)
            .unwrap_or(0)
    }
}

pub trait RandomSource: Send + Sync {
    /// A value in `[0, 1)`, matching `Math.random()`.
    fn next_unit(&self) -> f64;
}

pub struct SystemRandom {
    state: AtomicU64,
}

impl SystemRandom {
    pub fn new() -> Self {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos() as u64)
            .unwrap_or(0x9e37_79b9_7f4a_7c15)
            ^ 0x9e37_79b9_7f4a_7c15;
        Self {
            state: AtomicU64::new(if seed == 0 { 1 } else { seed }),
        }
    }
}

impl Default for SystemRandom {
    fn default() -> Self {
        Self::new()
    }
}

impl RandomSource for SystemRandom {
    fn next_unit(&self) -> f64 {
        let mut current = self.state.load(Ordering::Relaxed);
        loop {
            let mut next = current;
            next ^= next >> 12;
            next ^= next << 25;
            next ^= next >> 27;
            match self.state.compare_exchange_weak(
                current,
                next,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    let result = next.wrapping_mul(0x2545_f491_4f6c_dd1d);
                    return ((result >> 11) as f64) / ((1u64 << 53) as f64);
                }
                Err(observed) => current = observed,
            }
        }
    }
}

/// Minimal key/value persistence with localStorage semantics. Failures are
/// ignored like quota/private-mode storage failures in the reference.
pub trait KeyValueStore: Send + Sync {
    fn get(&self, key: &str) -> Option<String>;
    fn set(&self, key: &str, value: &str);
    fn remove(&self, key: &str);
}

#[derive(Default)]
pub struct MemoryStore {
    data: Mutex<BTreeMap<String, String>>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn raw(&self, key: &str) -> Option<String> {
        self.data
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(key)
            .cloned()
    }

    pub fn snapshot(&self) -> BTreeMap<String, String> {
        self.data
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }
}

impl KeyValueStore for MemoryStore {
    fn get(&self, key: &str) -> Option<String> {
        self.raw(key)
    }

    fn set(&self, key: &str, value: &str) {
        self.data
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(key.to_owned(), value.to_owned());
    }

    fn remove(&self, key: &str) {
        self.data
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(key);
    }
}

/// File-backed key/value store persisting a JSON object map.
///
/// Callers include the UI thread, so a worker owns the disk. It coalesces
/// queued snapshots and writes only the newest. Dropping the store flushes.
pub struct FileStore {
    data: Mutex<BTreeMap<String, String>>,
    writes: Option<mpsc::Sender<BTreeMap<String, String>>>,
    writer: Option<JoinHandle<()>>,
}

impl FileStore {
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let data = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<BTreeMap<String, String>>(&raw).ok())
            .unwrap_or_default();
        let (writes, queued) = mpsc::channel::<BTreeMap<String, String>>();
        let writer = std::thread::Builder::new()
            .name("commandeer-usage-cache".into())
            .spawn(move || {
                while let Ok(mut snapshot) = queued.recv() {
                    while let Ok(newer) = queued.try_recv() {
                        snapshot = newer;
                    }
                    write_snapshot(&path, &snapshot);
                }
            })
            .ok();
        Self {
            data: Mutex::new(data),
            writes: Some(writes),
            writer,
        }
    }

    fn persist(&self, data: &BTreeMap<String, String>) {
        if let Some(writes) = &self.writes {
            let _ = writes.send(data.clone());
        }
    }
}

impl Drop for FileStore {
    fn drop(&mut self) {
        self.writes.take();
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

fn write_snapshot(path: &Path, data: &BTreeMap<String, String>) {
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        Some(_) => Path::new("."),
        None => return,
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(contents) = serde_json::to_string(data) else {
        return;
    };
    let Ok(mut temp) = tempfile::NamedTempFile::new_in(parent) else {
        return;
    };
    if temp.write_all(contents.as_bytes()).is_err() || temp.as_file().sync_all().is_err() {
        return;
    }
    let _ = temp.persist(path);
}

impl KeyValueStore for FileStore {
    fn get(&self, key: &str) -> Option<String> {
        self.data
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(key)
            .cloned()
    }

    fn set(&self, key: &str, value: &str) {
        let mut data = self
            .data
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        data.insert(key.to_owned(), value.to_owned());
        self.persist(&data);
    }

    fn remove(&self, key: &str) {
        let mut data = self
            .data
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        data.remove(key);
        self.persist(&data);
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedClaude {
    pub limits: Vec<ClaudeLimit>,
    pub fetched_at: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedCodex {
    pub data: CodexUsage,
    pub fetched_at: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedAntigravity {
    pub groups: Vec<AntigravityGroup>,
    pub fetched_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdaptivePollState {
    pub interval: u64,
    pub next_allowed_at: u64,
}

impl Default for AdaptivePollState {
    fn default() -> Self {
        Self {
            interval: CLAUDE_BASE_INTERVAL_MS,
            next_allowed_at: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimplePollState {
    pub next_allowed_at: u64,
}

pub fn clamp_interval(ms: u64) -> u64 {
    ms.clamp(CLAUDE_BASE_INTERVAL_MS, CLAUDE_MAX_INTERVAL_MS)
}

fn clamp_interval_f64(ms: f64) -> u64 {
    if !ms.is_finite() {
        return CLAUDE_BASE_INTERVAL_MS;
    }
    clamp_interval(ms.round().max(0.0) as u64)
}

/// Extract the retry-after seconds from the reference rate-limit error string
/// (`rate limited; retry after {n}s`).
pub fn parse_rate_limit_seconds(message: &str) -> Option<u64> {
    const NEEDLE: &str = "rate limited; retry after ";
    let start = message.find(NEEDLE)? + NEEDLE.len();
    let rest = &message[start..];
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || rest.as_bytes().get(digits) != Some(&b's') {
        return None;
    }
    rest[..digits].parse::<u64>().ok()
}

fn json_number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
        Value::Null => Some(0.0),
        Value::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
        _ => None,
    }
}

fn load_adaptive_state_with(
    store: Option<&Arc<dyn KeyValueStore>>,
    state_key: &str,
    error_key: Option<&str>,
    setup_prefix: &str,
) -> AdaptivePollState {
    let Some(store) = store else {
        return AdaptivePollState::default();
    };
    if let Some(error_key) = error_key
        && store
            .get(error_key)
            .is_some_and(|error| error.starts_with(setup_prefix))
    {
        return AdaptivePollState::default();
    }
    let Some(raw) = store.get(state_key) else {
        return AdaptivePollState::default();
    };
    let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
        return AdaptivePollState::default();
    };
    let interval = json_number(parsed.get("interval"))
        .map(clamp_interval_f64)
        .unwrap_or(CLAUDE_BASE_INTERVAL_MS);
    let next_allowed_at = json_number(parsed.get("nextAllowedAt"))
        .filter(|value| value.is_finite())
        .map(|value| value.max(0.0).round() as u64)
        .unwrap_or(0);
    AdaptivePollState {
        interval,
        next_allowed_at,
    }
}

fn load_simple_state(
    store: Option<&Arc<dyn KeyValueStore>>,
    state_key: &str,
    error_key: &str,
    setup_prefix: &str,
) -> SimplePollState {
    let Some(store) = store else {
        return SimplePollState::default();
    };
    if store
        .get(error_key)
        .is_some_and(|error| error.starts_with(setup_prefix))
    {
        return SimplePollState::default();
    }
    let Some(raw) = store.get(state_key) else {
        return SimplePollState::default();
    };
    let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
        return SimplePollState::default();
    };
    let next_allowed_at = json_number(parsed.get("nextAllowedAt"))
        .filter(|value| value.is_finite())
        .map(|value| value.max(0.0).round() as u64)
        .unwrap_or(0);
    SimplePollState { next_allowed_at }
}

fn load_error(store: Option<&Arc<dyn KeyValueStore>>, key: &str) -> Option<String> {
    store
        .and_then(|store| store.get(key))
        .filter(|error| !error.is_empty())
}

pub fn load_claude_cache(store: &dyn KeyValueStore) -> Option<CachedClaude> {
    let raw = store.get(CLAUDE_CACHE_KEY)?;
    let parsed: Value = serde_json::from_str(&raw).ok()?;
    if let Some(array) = parsed.as_array() {
        if array.is_empty() {
            return None;
        }
        let limits: Vec<ClaudeLimit> = serde_json::from_value(Value::Array(array.clone())).ok()?;
        return (!limits.is_empty()).then_some(CachedClaude {
            limits,
            fetched_at: 0,
        });
    }
    let limits_value = parsed.get("limits")?.as_array()?;
    if limits_value.is_empty() {
        // Older builds cached the current API response as an empty legacy
        // array. Remove its matching cooldown so the normalized backend is
        // queried now.
        store.remove(CLAUDE_CACHE_KEY);
        store.remove(CLAUDE_STATE_KEY);
        return None;
    }
    let fetched_at = json_number(parsed.get("fetchedAt"))?;
    if fetched_at == 0.0 {
        return None;
    }
    let limits: Vec<ClaudeLimit> =
        serde_json::from_value(Value::Array(limits_value.clone())).ok()?;
    Some(CachedClaude {
        limits,
        fetched_at: fetched_at.max(0.0) as u64,
    })
}

pub fn load_codex_cache(store: &dyn KeyValueStore) -> Option<CachedCodex> {
    let raw = store.get(CODEX_CACHE_KEY)?;
    let parsed: Value = serde_json::from_str(&raw).ok()?;
    let data = parsed.get("data")?;
    if data.is_null() {
        return None;
    }
    let fetched_at = json_number(parsed.get("fetchedAt"))?;
    if fetched_at == 0.0 {
        return None;
    }
    let data: CodexUsage = serde_json::from_value(data.clone()).ok()?;
    Some(CachedCodex {
        data,
        fetched_at: fetched_at.max(0.0) as u64,
    })
}

pub fn load_antigravity_cache(store: &dyn KeyValueStore) -> Option<CachedAntigravity> {
    let raw = store.get(ANTIGRAVITY_CACHE_KEY)?;
    let parsed: Value = serde_json::from_str(&raw).ok()?;
    let groups_value = parsed.get("groups")?.as_array()?;
    if groups_value.is_empty() {
        return None;
    }
    let fetched_at = json_number(parsed.get("fetchedAt"))?;
    if fetched_at == 0.0 {
        return None;
    }
    let groups: Vec<AntigravityGroup> =
        serde_json::from_value(Value::Array(groups_value.clone())).ok()?;
    Some(CachedAntigravity {
        groups,
        fetched_at: fetched_at.max(0.0) as u64,
    })
}

#[derive(Clone)]
pub struct UsageSession {
    context: crate::context::UsageContext,
    store: Option<Arc<dyn KeyValueStore>>,
    claude_cache: Option<CachedClaude>,
    claude_poll: AdaptivePollState,
    claude_error: Option<String>,
    claude_rate_limited_until: u64,
    codex_cache: Option<CachedCodex>,
    codex_poll: AdaptivePollState,
    codex_error: Option<String>,
    codex_rate_limited_until: u64,
    antigravity_cache: Option<CachedAntigravity>,
    antigravity_poll: SimplePollState,
    antigravity_error: Option<String>,
}

impl UsageSession {
    pub fn new(
        context: crate::context::UsageContext,
        store: Option<Arc<dyn KeyValueStore>>,
    ) -> Self {
        let claude_cache = store.as_deref().and_then(load_claude_cache);
        let codex_cache = store.as_deref().and_then(load_codex_cache);
        let antigravity_cache = store.as_deref().and_then(load_antigravity_cache);
        let claude_poll = load_adaptive_state_with(
            store.as_ref(),
            CLAUDE_STATE_KEY,
            Some(CLAUDE_ERROR_KEY),
            "Claude Code",
        );
        let codex_poll = load_adaptive_state_with(store.as_ref(), CODEX_STATE_KEY, None, "");
        let antigravity_poll = load_simple_state(
            store.as_ref(),
            ANTIGRAVITY_STATE_KEY,
            ANTIGRAVITY_ERROR_KEY,
            "Antigravity",
        );
        let claude_error = load_error(store.as_ref(), CLAUDE_ERROR_KEY);
        let antigravity_error = load_error(store.as_ref(), ANTIGRAVITY_ERROR_KEY);
        Self {
            context,
            store,
            claude_cache,
            claude_poll,
            claude_error,
            claude_rate_limited_until: 0,
            codex_cache,
            codex_poll,
            codex_error: None,
            codex_rate_limited_until: 0,
            antigravity_cache,
            antigravity_poll,
            antigravity_error,
        }
    }

    pub fn context(&self) -> &crate::context::UsageContext {
        &self.context
    }

    pub fn now_ms(&self) -> u64 {
        self.context.clock.now_ms()
    }

    pub fn claude_cache(&self) -> Option<&CachedClaude> {
        self.claude_cache.as_ref()
    }

    pub fn claude_error(&self) -> Option<&str> {
        self.claude_error.as_deref()
    }

    pub fn claude_rate_limited_until(&self) -> u64 {
        self.claude_rate_limited_until
    }

    pub fn claude_poll_state(&self) -> AdaptivePollState {
        self.claude_poll
    }

    pub fn claude_next_allowed_at(&self) -> u64 {
        self.claude_poll.next_allowed_at
    }

    pub fn claude_initial_loading(&self, now: u64) -> bool {
        self.claude_cache.is_none() && now >= self.claude_poll.next_allowed_at
    }

    pub fn codex_cache(&self) -> Option<&CachedCodex> {
        self.codex_cache.as_ref()
    }

    pub fn codex_error(&self) -> Option<&str> {
        self.codex_error.as_deref()
    }

    pub fn codex_rate_limited_until(&self) -> u64 {
        self.codex_rate_limited_until
    }

    pub fn codex_poll_state(&self) -> AdaptivePollState {
        self.codex_poll
    }

    pub fn codex_next_allowed_at(&self) -> u64 {
        self.codex_poll.next_allowed_at
    }

    pub fn codex_initial_loading(&self, now: u64) -> bool {
        self.codex_cache.is_none() && now >= self.codex_poll.next_allowed_at
    }

    pub fn antigravity_cache(&self) -> Option<&CachedAntigravity> {
        self.antigravity_cache.as_ref()
    }

    pub fn antigravity_error(&self) -> Option<&str> {
        self.antigravity_error.as_deref()
    }

    pub fn antigravity_poll_state(&self) -> SimplePollState {
        self.antigravity_poll
    }

    pub fn antigravity_next_allowed_at(&self) -> u64 {
        self.antigravity_poll.next_allowed_at
    }

    pub fn antigravity_initial_loading(&self, now: u64) -> bool {
        self.antigravity_cache.is_none() && now >= self.antigravity_poll.next_allowed_at
    }

    pub fn begin_codex_refresh(&mut self) {
        self.codex_error = None;
    }

    /// Reference panels unmount when their setting is turned off. Claude's
    /// backoff countdown is ephemeral while its persisted error/state survives.
    pub fn reset_claude_ephemeral(&mut self) {
        self.claude_rate_limited_until = 0;
    }

    /// Codex's error and rate-limit countdown are both ephemeral in the
    /// reference (neither is persisted to localStorage).
    pub fn reset_codex_ephemeral(&mut self) {
        self.codex_error = None;
        self.codex_rate_limited_until = 0;
    }

    fn jitter(&self, max_ms: u64) -> u64 {
        let unit = self.context.random.next_unit();
        let unit = if unit.is_finite() {
            unit.clamp(0.0, 1.0)
        } else {
            0.0
        };
        (unit * max_ms as f64).floor() as u64
    }

    fn store_set(&self, key: &str, value: String) {
        if let Some(store) = &self.store {
            store.set(key, &value);
        }
    }

    fn store_remove(&self, key: &str) {
        if let Some(store) = &self.store {
            store.remove(key);
        }
    }

    fn save_claude_cache(&self, cache: &CachedClaude) {
        if let Ok(json) = serde_json::to_string(cache) {
            self.store_set(CLAUDE_CACHE_KEY, json);
        }
    }

    fn save_adaptive_state(&self, key: &str, state: AdaptivePollState) {
        if let Ok(json) = serde_json::to_string(&state) {
            self.store_set(key, json);
        }
    }

    fn save_error(&self, key: &str, error: Option<&str>) {
        match error.filter(|error| !error.is_empty()) {
            Some(error) => self.store_set(key, error.to_owned()),
            None => self.store_remove(key),
        }
    }

    pub fn complete_claude(&mut self, result: Result<ClaudeUsage, String>) {
        let now = self.context.clock.now_ms();
        let outcome = result.and_then(|usage| {
            let mut limits: Vec<ClaudeLimit> = usage
                .limits
                .into_iter()
                .filter(|limit| matches!(limit.kind.as_str(), "session" | "weekly_all"))
                .collect();
            limits.sort_by_key(|limit| match limit.kind.as_str() {
                "session" => 0,
                "weekly_all" => 1,
                _ => 2,
            });
            if limits.is_empty() {
                Err("Claude usage response did not include session or weekly limits".to_owned())
            } else {
                Ok(limits)
            }
        });
        match outcome {
            Ok(limits) => {
                let cache = CachedClaude {
                    limits,
                    fetched_at: now,
                };
                self.save_claude_cache(&cache);
                self.claude_cache = Some(cache);
                let interval = clamp_interval(self.claude_poll.interval / 2);
                let state = AdaptivePollState {
                    interval,
                    next_allowed_at: now
                        .saturating_add(interval)
                        .saturating_add(self.jitter(JITTER_MS)),
                };
                self.claude_poll = state;
                self.save_adaptive_state(CLAUDE_STATE_KEY, state);
                self.claude_rate_limited_until = 0;
                self.claude_error = None;
                self.save_error(CLAUDE_ERROR_KEY, None);
            }
            Err(message) => {
                let error = message.clone();
                if let Some(retry_seconds) = parse_rate_limit_seconds(&message) {
                    let interval = clamp_interval(
                        retry_seconds
                            .saturating_mul(1000)
                            .max(self.claude_poll.interval.saturating_mul(2)),
                    );
                    let next_allowed_at = now.saturating_add(interval);
                    let state = AdaptivePollState {
                        interval,
                        next_allowed_at,
                    };
                    self.claude_poll = state;
                    self.save_adaptive_state(CLAUDE_STATE_KEY, state);
                    self.claude_rate_limited_until = next_allowed_at;
                } else if message.starts_with("Claude Code") {
                    self.claude_poll.next_allowed_at = 0;
                    self.save_adaptive_state(CLAUDE_STATE_KEY, self.claude_poll);
                } else {
                    self.claude_poll.next_allowed_at = now.saturating_add(CLAUDE_BASE_INTERVAL_MS);
                    self.save_adaptive_state(CLAUDE_STATE_KEY, self.claude_poll);
                }
                self.claude_error = Some(error.clone());
                self.save_error(CLAUDE_ERROR_KEY, Some(&error));
            }
        }
    }

    pub fn complete_codex(&mut self, result: Result<CodexUsage, String>) {
        let now = self.context.clock.now_ms();
        match result {
            Ok(data) => {
                let cache = CachedCodex {
                    data,
                    fetched_at: now,
                };
                if let Ok(json) = serde_json::to_string(&cache) {
                    self.store_set(CODEX_CACHE_KEY, json);
                }
                self.codex_cache = Some(cache);
                let interval = clamp_interval(self.codex_poll.interval / 2);
                let state = AdaptivePollState {
                    interval,
                    next_allowed_at: now
                        .saturating_add(interval)
                        .saturating_add(self.jitter(JITTER_MS)),
                };
                self.codex_poll = state;
                self.save_adaptive_state(CODEX_STATE_KEY, state);
                self.codex_rate_limited_until = 0;
                self.codex_error = None;
            }
            Err(message) => {
                if let Some(retry_seconds) = parse_rate_limit_seconds(&message) {
                    let interval = clamp_interval(
                        retry_seconds
                            .saturating_mul(1000)
                            .max(self.codex_poll.interval.saturating_mul(2)),
                    );
                    let next_allowed_at = now.saturating_add(interval);
                    self.codex_poll = AdaptivePollState {
                        interval,
                        next_allowed_at,
                    };
                    self.codex_rate_limited_until = next_allowed_at;
                } else {
                    self.codex_poll.next_allowed_at = now.saturating_add(CODEX_BASE_INTERVAL_MS);
                }
                self.save_adaptive_state(CODEX_STATE_KEY, self.codex_poll);
                self.codex_error = Some(message);
            }
        }
    }

    pub fn complete_antigravity(&mut self, result: Result<AntigravityUsage, String>) {
        let now = self.context.clock.now_ms();
        let outcome = result.and_then(|usage| {
            if usage.groups.is_empty() {
                Err("agy usage returned no quota groups".to_owned())
            } else {
                Ok(usage.groups)
            }
        });
        match outcome {
            Ok(groups) => {
                let cache = CachedAntigravity {
                    groups,
                    fetched_at: now,
                };
                if let Ok(json) = serde_json::to_string(&cache) {
                    self.store_set(ANTIGRAVITY_CACHE_KEY, json);
                }
                self.antigravity_cache = Some(cache);
                let state = SimplePollState {
                    next_allowed_at: now
                        .saturating_add(ANTIGRAVITY_BASE_INTERVAL_MS)
                        .saturating_add(self.jitter(ANTIGRAVITY_JITTER_MS)),
                };
                self.antigravity_poll = state;
                if let Ok(json) = serde_json::to_string(&state) {
                    self.store_set(ANTIGRAVITY_STATE_KEY, json);
                }
                self.antigravity_error = None;
                self.save_error(ANTIGRAVITY_ERROR_KEY, None);
            }
            Err(message) => {
                let next_allowed_at = if message.starts_with("Antigravity") {
                    0
                } else {
                    now.saturating_add(ANTIGRAVITY_BASE_INTERVAL_MS)
                };
                self.antigravity_poll = SimplePollState { next_allowed_at };
                if let Ok(json) = serde_json::to_string(&self.antigravity_poll) {
                    self.store_set(ANTIGRAVITY_STATE_KEY, json);
                }
                self.antigravity_error = Some(message.clone());
                self.save_error(ANTIGRAVITY_ERROR_KEY, Some(&message));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        context::UsageContext,
        env::UsageEnvironment,
        http::{HttpClient, HttpRequest, HttpResponse},
        process::{ProcessError, ProcessLauncher, ProcessOutput, ProcessSpec},
    };

    struct FixedClock(AtomicU64);
    impl FixedClock {
        fn new(ms: u64) -> Self {
            Self(AtomicU64::new(ms))
        }
        fn set(&self, ms: u64) {
            self.0.store(ms, Ordering::SeqCst);
        }
    }
    impl Clock for FixedClock {
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    struct FixedRandom(f64);
    impl RandomSource for FixedRandom {
        fn next_unit(&self) -> f64 {
            self.0
        }
    }

    struct NoHttp;
    impl HttpClient for NoHttp {
        fn get(&self, _: &HttpRequest) -> Result<HttpResponse, String> {
            Err("not used".into())
        }
    }

    struct NoProcess;
    impl ProcessLauncher for NoProcess {
        fn run(&self, _: &ProcessSpec) -> Result<ProcessOutput, ProcessError> {
            Err(ProcessError::Failed("not used".into()))
        }
    }

    fn context(clock: Arc<dyn Clock>, random: f64) -> UsageContext {
        UsageContext::new(
            UsageEnvironment::default(),
            PathBuf::new(),
            clock,
            Arc::new(FixedRandom(random)),
            Arc::new(NoHttp),
            Arc::new(NoProcess),
        )
    }

    fn claude(session: &str, weekly: f64) -> ClaudeUsage {
        ClaudeUsage {
            limits: vec![
                ClaudeLimit {
                    kind: "weekly_scoped".into(),
                    percent: 99.0,
                    severity: "error".into(),
                    resets_at: String::new(),
                    scope: None,
                },
                ClaudeLimit {
                    kind: weekly_name().into(),
                    percent: weekly,
                    severity: "warning".into(),
                    resets_at: "2026-01-01T00:00:00Z".into(),
                    scope: None,
                },
                ClaudeLimit {
                    kind: session.into(),
                    percent: 25.0,
                    severity: "normal".into(),
                    resets_at: "2026-01-01T00:00:00Z".into(),
                    scope: None,
                },
            ],
        }
    }

    fn weekly_name() -> &'static str {
        "weekly_all"
    }

    #[test]
    fn parses_retry_after_message() {
        assert_eq!(
            parse_rate_limit_seconds("rate limited; retry after 42s"),
            Some(42)
        );
        assert_eq!(
            parse_rate_limit_seconds("rate limited; retry after 0s"),
            Some(0)
        );
        assert_eq!(parse_rate_limit_seconds("other error"), None);
        assert_eq!(
            parse_rate_limit_seconds("rate limited; retry after s"),
            None
        );
    }

    #[test]
    fn claude_success_sorts_filters_caches_and_halves_interval() {
        let clock = Arc::new(FixedClock::new(1_000_000));
        let store = Arc::new(MemoryStore::new());
        let mut session = UsageSession::new(context(clock.clone(), 0.5), Some(store.clone()));
        session.complete_claude(Ok(claude("session", 80.0)));
        let cache = session.claude_cache().unwrap();
        assert_eq!(cache.limits.len(), 2);
        assert_eq!(cache.limits[0].kind, "session");
        assert_eq!(cache.limits[1].kind, "weekly_all");
        assert_eq!(cache.fetched_at, 1_000_000);
        let state = session.claude_poll_state();
        assert_eq!(state.interval, 5 * 60_000);
        assert_eq!(state.next_allowed_at, 1_000_000 + 5 * 60_000 + 7_500);
        assert_eq!(session.claude_rate_limited_until(), 0);
        assert!(session.claude_error().is_none());

        let raw = store.raw(CLAUDE_CACHE_KEY).unwrap();
        assert!(raw.contains("\"fetchedAt\":1000000"));
        let raw_state = store.raw(CLAUDE_STATE_KEY).unwrap();
        assert!(raw_state.contains("\"nextAllowedAt\""));

        // Interval decays toward base, never below it.
        clock.set(2_000_000);
        session.complete_claude(Ok(claude("session", 80.0)));
        assert_eq!(session.claude_poll_state().interval, 5 * 60_000);
    }

    #[test]
    fn claude_rate_limit_escalates_and_keeps_last_good_cache() {
        let clock = Arc::new(FixedClock::new(1_000_000));
        let store = Arc::new(MemoryStore::new());
        let mut session = UsageSession::new(context(clock.clone(), 0.0), Some(store.clone()));
        session.complete_claude(Ok(claude("session", 80.0)));
        let cached = session.claude_cache().cloned().unwrap();
        clock.set(1_100_000);
        session.complete_claude(Err("rate limited; retry after 60s".into()));
        assert_eq!(session.claude_cache(), Some(&cached));
        let state = session.claude_poll_state();
        assert_eq!(state.interval, 10 * 60_000);
        assert_eq!(state.next_allowed_at, 1_100_000 + 10 * 60_000);
        assert_eq!(session.claude_rate_limited_until(), state.next_allowed_at);
        assert_eq!(
            session.claude_error(),
            Some("rate limited; retry after 60s")
        );
        assert_eq!(
            store.raw(CLAUDE_ERROR_KEY).as_deref(),
            Some("rate limited; retry after 60s")
        );
    }

    #[test]
    fn claude_setup_error_retries_immediately_and_persists_error() {
        let clock = Arc::new(FixedClock::new(10_000));
        let store = Arc::new(MemoryStore::new());
        let mut session = UsageSession::new(context(clock, 0.0), Some(store.clone()));
        session.complete_claude(Err(
            "Claude Code is signed out. Run claude auth login".into()
        ));
        assert_eq!(session.claude_next_allowed_at(), 0);
        assert_eq!(
            session.claude_error(),
            Some("Claude Code is signed out. Run claude auth login")
        );
        let reloaded =
            UsageSession::new(context(Arc::new(FixedClock::new(20_000)), 0.0), Some(store));
        assert_eq!(reloaded.claude_next_allowed_at(), 0);
        assert!(reloaded.claude_initial_loading(20_000));
        assert_eq!(
            reloaded.claude_error(),
            Some("Claude Code is signed out. Run claude auth login")
        );
    }

    #[test]
    fn claude_transient_error_uses_base_cooldown_and_persists_error() {
        let clock = Arc::new(FixedClock::new(10_000));
        let store = Arc::new(MemoryStore::new());
        let mut session = UsageSession::new(context(clock, 0.0), Some(store));
        session.complete_claude(Err("read C:\\\\missing: not found".into()));
        assert_eq!(
            session.claude_next_allowed_at(),
            10_000 + CLAUDE_BASE_INTERVAL_MS
        );
        assert_eq!(
            session.claude_error(),
            Some("read C:\\\\missing: not found")
        );
        assert!(!session.claude_initial_loading(10_001));
    }

    #[test]
    fn claude_empty_success_response_is_an_error() {
        let clock = Arc::new(FixedClock::new(10_000));
        let mut session = UsageSession::new(context(clock, 0.0), None);
        session.complete_claude(Ok(ClaudeUsage { limits: Vec::new() }));
        assert_eq!(
            session.claude_error(),
            Some("Claude usage response did not include session or weekly limits")
        );
        assert!(session.claude_cache().is_none());
    }

    #[test]
    fn claude_legacy_cache_migrates_and_empty_cache_clears_state() {
        let store = MemoryStore::new();
        store.set(
            CLAUDE_CACHE_KEY,
            r#"[{"kind":"session","percent":10,"severity":"normal","resets_at":"","scope":null}]"#,
        );
        let cached = load_claude_cache(&store).unwrap();
        assert_eq!(cached.limits.len(), 1);
        assert_eq!(cached.fetched_at, 0);

        store.set(CLAUDE_CACHE_KEY, r#"{"limits":[],"fetchedAt":123}"#);
        store.set(
            CLAUDE_STATE_KEY,
            r#"{"interval":600000,"nextAllowedAt":999}"#,
        );
        assert!(load_claude_cache(&store).is_none());
        assert!(store.raw(CLAUDE_CACHE_KEY).is_none());
        assert!(store.raw(CLAUDE_STATE_KEY).is_none());
    }

    #[test]
    fn codex_success_and_rate_limit_rules() {
        let clock = Arc::new(FixedClock::new(500_000));
        let store = Arc::new(MemoryStore::new());
        let mut session = UsageSession::new(context(clock.clone(), 0.25), Some(store.clone()));
        session.complete_codex(Err("temporary".into()));
        assert_eq!(
            session.codex_next_allowed_at(),
            500_000 + CODEX_BASE_INTERVAL_MS
        );
        assert_eq!(session.codex_error(), Some("temporary"));
        session.begin_codex_refresh();
        assert!(session.codex_error().is_none());
        clock.set(600_000);
        session.complete_codex(Ok(CodexUsage {
            plan_type: Some("plus".into()),
            ..CodexUsage::default()
        }));
        assert_eq!(session.codex_error(), None);
        assert_eq!(session.codex_rate_limited_until(), 0);
        assert_eq!(session.codex_poll_state().interval, CODEX_BASE_INTERVAL_MS);
        assert_eq!(
            session.codex_next_allowed_at(),
            600_000 + CODEX_BASE_INTERVAL_MS + 3_750
        );
        assert!(store.raw(CODEX_CACHE_KEY).is_some());

        clock.set(700_000);
        session.complete_codex(Err("rate limited; retry after 45s".into()));
        assert_eq!(session.codex_poll_state().interval, 10 * 60_000);
        assert_eq!(session.codex_rate_limited_until(), 700_000 + 10 * 60_000);
    }

    #[test]
    fn antigravity_success_and_error_rules() {
        let clock = Arc::new(FixedClock::new(1_000));
        let store = Arc::new(MemoryStore::new());
        let mut session = UsageSession::new(context(clock.clone(), 0.5), Some(store.clone()));
        let usage = AntigravityUsage {
            groups: vec![AntigravityGroup {
                name: "Gemini Models".into(),
                models: "Gemini".into(),
                limits: vec![],
            }],
        };
        session.complete_antigravity(Ok(usage));
        assert_eq!(session.antigravity_cache().unwrap().groups.len(), 1);
        assert_eq!(
            session.antigravity_next_allowed_at(),
            1_000 + ANTIGRAVITY_BASE_INTERVAL_MS + 7_500
        );
        assert!(store.raw(ANTIGRAVITY_CACHE_KEY).is_some());

        clock.set(2_000);
        session.complete_antigravity(Err("agy usage timed out".into()));
        assert_eq!(
            session.antigravity_next_allowed_at(),
            2_000 + ANTIGRAVITY_BASE_INTERVAL_MS
        );
        assert_eq!(session.antigravity_error(), Some("agy usage timed out"));
        assert_eq!(
            store.raw(ANTIGRAVITY_ERROR_KEY).as_deref(),
            Some("agy usage timed out")
        );

        clock.set(3_000);
        session.complete_antigravity(Err(
            "Antigravity is signed out. Run agy in a terminal and sign in, then reopen Commandeer."
                .into(),
        ));
        assert_eq!(session.antigravity_next_allowed_at(), 0);
        let reloaded =
            UsageSession::new(context(Arc::new(FixedClock::new(4_000)), 0.0), Some(store));
        assert_eq!(reloaded.antigravity_next_allowed_at(), 0);
        assert!(reloaded.antigravity_cache().is_some());
    }

    #[test]
    fn antigravity_empty_groups_is_an_error() {
        let clock = Arc::new(FixedClock::new(100));
        let mut session = UsageSession::new(context(clock, 0.0), None);
        session.complete_antigravity(Ok(AntigravityUsage { groups: Vec::new() }));
        assert_eq!(
            session.antigravity_error(),
            Some("agy usage returned no quota groups")
        );
        assert!(session.antigravity_cache().is_none());
    }

    #[test]
    fn file_store_persists_keys_as_json_map() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("usage-cache.json");
        {
            let store = FileStore::open(&path);
            store.set("key", "value");
            assert_eq!(store.get("key").as_deref(), Some("value"));
        }
        let reloaded = FileStore::open(&path);
        assert_eq!(reloaded.get("key").as_deref(), Some("value"));
        reloaded.remove("key");
        assert!(reloaded.get("key").is_none());
        for value in 0..50 {
            reloaded.set("newest", &value.to_string());
        }
        drop(reloaded);
        assert_eq!(FileStore::open(&path).get("newest").as_deref(), Some("49"));
        FileStore::open(&path).remove("newest");
        assert_eq!(std::fs::read_to_string(&path).unwrap().trim(), "{}");
    }
}
