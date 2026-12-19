//! Versioned preference model shared by the Tauri export parser and the native
//! preference file.
//!
//! Formats mirror the live TypeScript owners:
//! - `src/App.tsx`: Game Mode and the five panel/feature visibility flags.
//! - `src/lib/frecency.ts`: current and legacy entry shapes, 200-entry bound.
//! - `src/lib/confirm.ts`: remembered confirmation keys.
//! - `src/components/Palette.tsx`: last selected command id.

use std::collections::HashSet;

use serde::de::{MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

/// Maximum frecency entries retained, matching `MAX_ENTRIES` in
/// `src/lib/frecency.ts`.
pub const MAX_FRECENCY_ENTRIES: usize = 200;
/// Maximum byte length of a command id in frecency or `last`.
pub const MAX_COMMAND_ID_BYTES: usize = 1024;
/// Maximum byte length of the stored last command id.
pub const MAX_LAST_COMMAND_BYTES: usize = 1024;

/// Confirmation keys that exist in the live reference. Any other key is
/// untrusted data and must never suppress a prompt.
pub const KNOWN_CONFIRMATION_KEYS: &[&str] =
    &["clear-clipboard-history", "delete-note", "delete-quicklink"];

pub fn is_known_confirmation_key(key: &str) -> bool {
    KNOWN_CONFIRMATION_KEYS.contains(&key)
}

fn default_true() -> bool {
    true
}

/// The five visibility switches owned by `src/App.tsx`. Defaults match the
/// reference initializers: usage panels off, web search and system stats on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisibilityPreferences {
    #[serde(default)]
    pub claude_usage: bool,
    #[serde(default)]
    pub codex_usage: bool,
    #[serde(default)]
    pub antigravity_usage: bool,
    #[serde(default = "default_true")]
    pub web_search: bool,
    #[serde(default = "default_true")]
    pub system_stats: bool,
}

impl Default for VisibilityPreferences {
    fn default() -> Self {
        Self {
            claude_usage: false,
            codex_usage: false,
            antigravity_usage: false,
            web_search: true,
            system_stats: true,
        }
    }
}

/// One migrated frecency entry using the current `{visitCount, lastVisitedAt}`
/// shape. Legacy `{weight, last}` entries are converted on read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrecencyEntry {
    pub visit_count: f64,
    pub last_visited_at: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SerializedFrecencyEntry {
    visit_count: f64,
    last_visited_at: f64,
}

impl FrecencyEntry {
    fn is_valid(&self) -> bool {
        self.visit_count.is_finite()
            && self.last_visited_at.is_finite()
            && self.visit_count >= 0.0
            && self.last_visited_at >= 0.0
    }
}

fn js_round(value: f64) -> f64 {
    // JavaScript Math.round rounds ties toward +infinity.
    (value + 0.5).floor()
}

fn number_field(object: &serde_json::Map<String, Value>, key: &str) -> Option<f64> {
    match object.get(key) {
        Some(Value::Number(number)) => number.as_f64().filter(|value| value.is_finite()),
        _ => None,
    }
}

/// Parse one raw frecency entry. Current fields take precedence when both
/// fields have JSON number types; otherwise the legacy `weight`/`last` shape is
/// converted exactly like `migrate()` in `src/lib/frecency.ts`. Entries with
/// wrong types, missing pairs or unsafe numeric values are discarded.
pub(crate) fn parse_frecency_entry(value: &Value) -> Option<FrecencyEntry> {
    let object = value.as_object()?;
    let visit_count = number_field(object, "visitCount");
    let last_visited_at = number_field(object, "lastVisitedAt");
    let has_current = object.contains_key("visitCount") && object.contains_key("lastVisitedAt");
    if has_current {
        if let (Some(visit_count), Some(last_visited_at)) = (visit_count, last_visited_at) {
            let entry = FrecencyEntry {
                visit_count,
                last_visited_at,
            };
            return entry.is_valid().then_some(entry);
        }
        // The JS code checks typeof before falling back; a present but
        // non-numeric current pair is corrupt and never a legacy entry.
        if matches!(object.get("visitCount"), Some(Value::Number(_)))
            && matches!(object.get("lastVisitedAt"), Some(Value::Number(_)))
        {
            return None;
        }
    }

    let weight = number_field(object, "weight");
    let last = number_field(object, "last");
    if let (Some(weight), Some(last)) = (weight, last) {
        let entry = FrecencyEntry {
            visit_count: 1.0_f64.max(js_round(weight)),
            last_visited_at: last,
        };
        return entry.is_valid().then_some(entry);
    }
    None
}

/// Combined frecency boost, ported from `src/lib/frecency.ts`:
/// `freq = 5 * ln(1 + visits * 0.1)`,
/// `recency = 10 * exp(-daysSinceLastUse / 30)`,
/// `boost = min(25, freq + recency)`.
pub fn frecency_bonus(entry: &FrecencyEntry, now_ms: f64) -> f64 {
    let days = (now_ms - entry.last_visited_at) / 86_400_000.0;
    let freq = 5.0 * (1.0 + entry.visit_count * 0.1).ln();
    let recency = 10.0 * (-days / 30.0).exp();
    (freq + recency).min(25.0)
}

/// Insertion-ordered frecency map with the live 200-entry bound and legacy
/// migration.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrecencyBook {
    entries: Vec<(String, FrecencyEntry)>,
}

impl FrecencyBook {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_entries(entries: impl IntoIterator<Item = (String, FrecencyEntry)>) -> Self {
        let mut book = Self::new();
        for (id, entry) in entries {
            book.insert(id, entry);
        }
        book
    }

    pub fn entries(&self) -> &[(String, FrecencyEntry)] {
        &self.entries
    }

    pub fn into_entries(self) -> Vec<(String, FrecencyEntry)> {
        self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, id: &str) -> Option<&FrecencyEntry> {
        self.entries
            .iter()
            .find_map(|(key, entry)| (key == id).then_some(entry))
    }

    /// Insert or replace while keeping the original insertion position, like a
    /// JavaScript object property update.
    pub(crate) fn insert(&mut self, id: String, entry: FrecencyEntry) {
        if let Some(existing) = self
            .entries
            .iter_mut()
            .find_map(|(key, existing)| (key == &id).then_some(existing))
        {
            *existing = entry;
        } else {
            self.entries.push((id, entry));
        }
    }

    /// Record a use at `now_ms` (integer milliseconds, matching `Date.now()`).
    /// Empty or overlong ids are ignored to enforce the storage limits.
    pub fn record_use(&mut self, id: &str, now_ms: f64) {
        if !is_valid_command_id(id) || !now_ms.is_finite() {
            return;
        }
        if let Some(existing) = self
            .entries
            .iter_mut()
            .find_map(|(key, existing)| (key == id).then_some(existing))
        {
            existing.visit_count += 1.0;
            existing.last_visited_at = now_ms;
        } else {
            self.entries.push((
                id.to_owned(),
                FrecencyEntry {
                    visit_count: 1.0,
                    last_visited_at: now_ms,
                },
            ));
        }
    }

    /// Evict the lowest-scoring entries down to `max_entries`, stable on ties
    /// so earlier insertion order survives. Mirrors the eviction in
    /// `src/lib/frecency.ts` `doSave`.
    pub fn prune_to_max(&mut self, now_ms: f64, max_entries: usize) -> usize {
        if self.entries.len() <= max_entries {
            return 0;
        }
        let mut order: Vec<usize> = (0..self.entries.len()).collect();
        order.sort_by(|&a, &b| {
            let score_a = frecency_bonus(&self.entries[a].1, now_ms);
            let score_b = frecency_bonus(&self.entries[b].1, now_ms);
            let diff = score_a - score_b;
            if diff < 0.0 {
                std::cmp::Ordering::Less
            } else if diff > 0.0 {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        });
        let remove_count = self.entries.len() - max_entries;
        let mut remove = vec![false; self.entries.len()];
        for &index in order.iter().take(remove_count) {
            remove[index] = true;
        }
        let mut index = 0usize;
        self.entries.retain(|_| {
            let keep = !remove[index];
            index += 1;
            keep
        });
        remove_count
    }

    pub fn prune_to_limit(&mut self, now_ms: f64) -> usize {
        self.prune_to_max(now_ms, MAX_FRECENCY_ENTRIES)
    }

    /// Remove invalid/overlong ids and numeric values, then enforce the bound.
    pub fn sanitize(&mut self, now_ms: f64) {
        self.entries
            .retain(|(id, entry)| is_valid_command_id(id) && entry.is_valid());
        self.prune_to_limit(now_ms);
    }
}

pub(crate) fn is_valid_command_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_COMMAND_ID_BYTES
}

impl Serialize for FrecencyBook {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut map = serializer.serialize_map(Some(self.entries.len()))?;
        for (id, entry) in &self.entries {
            map.serialize_entry(
                id,
                &SerializedFrecencyEntry {
                    visit_count: entry.visit_count,
                    last_visited_at: entry.last_visited_at,
                },
            )?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for FrecencyBook {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct FrecencyVisitor;

        impl<'de> Visitor<'de> for FrecencyVisitor {
            type Value = FrecencyBook;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("an object mapping command ids to frecency entries")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut book = FrecencyBook::new();
                while let Some(id) = map.next_key::<String>()? {
                    let value: Value = map.next_value()?;
                    if let Some(entry) = parse_frecency_entry(&value) {
                        book.insert(id, entry);
                    }
                }
                Ok(book)
            }
        }

        deserializer.deserialize_map(FrecencyVisitor)
    }
}

/// Durable UI preferences migrated out of WebView localStorage. Native-only
/// UI state beyond these fields belongs to the native settings files, not
/// this WebView handoff.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeUiPreferences {
    #[serde(default)]
    pub game_mode: bool,
    #[serde(default)]
    pub visibility: VisibilityPreferences,
    #[serde(default)]
    pub frecency: FrecencyBook,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_command: Option<String>,
    #[serde(default)]
    pub suppressed_confirmations: Vec<String>,
}

impl NativeUiPreferences {
    /// Enforce every storage bound and reject untrusted values. Safe to call
    /// on both imported and native state.
    pub fn sanitize(&mut self, now_ms: f64) {
        self.frecency.sanitize(now_ms);

        if let Some(last) = self.last_command.as_deref()
            && (last.is_empty() || last.len() > MAX_LAST_COMMAND_BYTES)
        {
            self.last_command = None;
        }

        let mut seen = HashSet::new();
        let mut clean = Vec::new();
        for key in self.suppressed_confirmations.drain(..) {
            if is_known_confirmation_key(&key) && seen.insert(key.clone()) {
                clean.push(key);
            }
        }
        self.suppressed_confirmations = clean;
    }

    /// True only when `key` is a known confirmation action and was remembered.
    /// Unknown keys never enable suppression.
    pub fn is_confirmation_suppressed(&self, key: &str) -> bool {
        is_known_confirmation_key(key) && self.suppressed_confirmations.iter().any(|k| k == key)
    }

    /// Remember a known confirmation key. Returns `true` when it was newly
    /// added; unknown keys are ignored.
    pub fn suppress_confirmation(&mut self, key: &str) -> bool {
        if !is_known_confirmation_key(key) || self.suppressed_confirmations.iter().any(|k| k == key)
        {
            return false;
        }
        self.suppressed_confirmations.push(key.to_owned());
        true
    }
}

/// Provenance of a completed export import. Used to make repeated imports
/// idempotent and to decide whether a later export is stale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportProvenance {
    pub export_fingerprint: String,
    pub exported_at_ms: u64,
    pub imported_at_ms: u64,
    pub origin: String,
}

/// Native preference state plus freshness metadata persisted in the versioned
/// native file.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeUiState {
    pub updated_at_ms: u64,
    pub preferences: NativeUiPreferences,
    pub import: Option<ImportProvenance>,
}

impl NativeUiState {
    pub fn new(preferences: NativeUiPreferences, updated_at_ms: u64) -> Self {
        Self {
            updated_at_ms,
            preferences,
            import: None,
        }
    }

    pub fn normalized(&self, now_ms: u64) -> Self {
        let mut normalized = self.clone();
        normalized.preferences.sanitize(now_ms as f64);
        normalized
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visibility_defaults_match_reference_initializers() {
        let visibility = VisibilityPreferences::default();
        assert!(!visibility.claude_usage);
        assert!(!visibility.codex_usage);
        assert!(!visibility.antigravity_usage);
        assert!(visibility.web_search);
        assert!(visibility.system_stats);
    }

    #[test]
    fn frecency_migrates_current_legacy_and_skips_invalid_entries() {
        let raw = serde_json::json!({
            "current": {"visitCount": 4, "lastVisitedAt": 100},
            "legacy": {"weight": 2.5, "last": 200},
            "legacy-zero": {"weight": 0, "last": 300},
            "legacy-negative": {"weight": -0.5, "last": 400},
            "partial": {"visitCount": 9},
            "invalid": {"visitCount": "x", "lastVisitedAt": 5},
            "current-wins": {"visitCount": 7, "lastVisitedAt": 500, "weight": 99, "last": 1}
        });
        let book: FrecencyBook = serde_json::from_value(raw).unwrap();
        assert_eq!(book.len(), 5);
        assert_eq!(
            book.get("current"),
            Some(&FrecencyEntry {
                visit_count: 4.0,
                last_visited_at: 100.0
            })
        );
        assert_eq!(
            book.get("legacy"),
            Some(&FrecencyEntry {
                visit_count: 3.0,
                last_visited_at: 200.0
            })
        );
        assert_eq!(book.get("legacy-zero").unwrap().visit_count, 1.0);
        assert_eq!(book.get("legacy-negative").unwrap().visit_count, 1.0);
        assert_eq!(book.get("partial"), None);
        assert_eq!(book.get("invalid"), None);
        assert_eq!(book.get("current-wins").unwrap().visit_count, 7.0);
        let ids: Vec<&str> = book.entries().iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "current",
                "legacy",
                "legacy-zero",
                "legacy-negative",
                "current-wins"
            ]
        );
    }

    #[test]
    fn prune_keeps_highest_scores_and_insertion_order() {
        let now = 10_000.0;
        let mut entries = Vec::new();
        for i in 0..200u32 {
            entries.push((
                format!("strong-{i:03}"),
                FrecencyEntry {
                    visit_count: 100.0,
                    last_visited_at: now,
                },
            ));
        }
        for i in 0..4u32 {
            entries.insert(
                10 + i as usize,
                (
                    format!("weak-{i}"),
                    FrecencyEntry {
                        visit_count: 1.0,
                        last_visited_at: now - 10_000.0 * 86_400_000.0,
                    },
                ),
            );
        }
        let mut book = FrecencyBook::from_entries(entries);
        assert_eq!(book.prune_to_limit(now), 4);
        assert_eq!(book.len(), 200);
        for i in 0..4u32 {
            assert!(book.get(&format!("weak-{i}")).is_none());
        }
        assert_eq!(book.entries()[0].0, "strong-000");
    }

    #[test]
    fn unknown_or_corrupt_confirmation_keys_are_never_suppressed() {
        let mut preferences = NativeUiPreferences {
            suppressed_confirmations: vec![
                "delete-note".into(),
                "unknown-action".into(),
                "delete-note".into(),
                "delete-quicklink".into(),
            ],
            ..NativeUiPreferences::default()
        };
        preferences.sanitize(0.0);
        assert_eq!(
            preferences.suppressed_confirmations,
            vec!["delete-note".to_string(), "delete-quicklink".to_string()]
        );
        assert!(preferences.is_confirmation_suppressed("delete-note"));
        assert!(!preferences.is_confirmation_suppressed("unknown-action"));
        assert!(!preferences.suppress_confirmation("unknown-action"));
        assert!(preferences.suppress_confirmation("clear-clipboard-history"));
    }
}
