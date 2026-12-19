//! Frecency migration and scoring ported from `src/lib/frecency.ts`.
//!
//! The pure model owns the two-term frecency formula, legacy and current entry
//! migration, use recording with an injectable clock, and the 200-entry save
//! bound. Webview storage, JSON parsing/serialization and the 50 ms debounce
//! belong to the persistence adapter.

use super::js;

pub const MAX_FRECENCY_ENTRIES: usize = 200;

#[derive(Clone, Debug, PartialEq)]
pub struct FrecencyEntry {
    pub visit_count: f64,
    pub last_visited_at: f64,
}

/// Typed shape of one raw legacy/localStorage entry. Fields hold numbers only
/// when the source value passed JavaScript's `typeof value === 'number'`
/// check; non-numbers and missing keys are `None`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FrecencyRawEntry {
    pub visit_count: Option<f64>,
    pub last_visited_at: Option<f64>,
    pub weight: Option<f64>,
    pub last: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FrecencyStore {
    // Insertion order mirrors JavaScript object property insertion order for
    // the non-integer command ids Commandeer uses. Existing keys update in
    // place without changing their position.
    entries: Vec<(String, FrecencyEntry)>,
}

impl FrecencyStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Port of `migrate(entries: Record<string, unknown>)`.
    ///
    /// Current `{visitCount, lastVisitedAt}` entries win when both numbers are
    /// present. Legacy `{weight, last}` entries infer visits with
    /// `Math.max(1, Math.round(weight))`. Anything else is discarded.
    pub fn migrate(raw: impl IntoIterator<Item = (String, FrecencyRawEntry)>) -> Self {
        let mut store = Self::new();
        for (id, raw) in raw {
            let entry = if let (Some(visit_count), Some(last_visited_at)) =
                (raw.visit_count, raw.last_visited_at)
            {
                Some(FrecencyEntry {
                    visit_count,
                    last_visited_at,
                })
            } else if let (Some(weight), Some(last)) = (raw.weight, raw.last) {
                Some(FrecencyEntry {
                    visit_count: js::js_max(1.0, js::js_round(weight)),
                    last_visited_at: last,
                })
            } else {
                None
            };
            if let Some(entry) = entry {
                store.insert_or_replace(id, entry);
            }
        }
        store
    }

    pub fn from_entries(entries: impl IntoIterator<Item = (String, FrecencyEntry)>) -> Self {
        let mut store = Self::new();
        for (id, entry) in entries {
            store.insert_or_replace(id, entry);
        }
        store
    }

    pub fn entries(&self) -> &[(String, FrecencyEntry)] {
        &self.entries
    }

    pub fn get(&self, id: &str) -> Option<&FrecencyEntry> {
        self.entries
            .iter()
            .find_map(|(key, entry)| (key == id).then_some(entry))
    }

    fn insert_or_replace(&mut self, id: String, entry: FrecencyEntry) {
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

    /// Port of `recordUse(id)`, with the timestamp supplied by the caller.
    pub fn record_use(&mut self, id: &str, now_ms: f64) {
        if let Some(existing) = self
            .entries
            .iter_mut()
            .find_map(|(key, entry)| (key == id).then_some(entry))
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

    /// Port of `frecencyBonus(id)` with an injectable clock.
    pub fn bonus(&self, id: &str, now_ms: f64) -> f64 {
        match self.get(id) {
            Some(entry) => frecency_bonus(entry, now_ms),
            None => 0.0,
        }
    }

    /// Port of the eviction half of `doSave`: when more than 200 entries
    /// exist, remove the lowest-scoring entries (stable on ties, preserving
    /// insertion order). Returns the number evicted.
    pub fn prune_to_limit(&mut self, now_ms: f64) -> usize {
        self.prune_to_max(now_ms, MAX_FRECENCY_ENTRIES)
    }

    fn prune_to_max(&mut self, now_ms: f64, max_entries: usize) -> usize {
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
}

/// Combined frecency boost:
/// `freq = 5 * ln(1 + visits * 0.1)`,
/// `recency = 10 * exp(-daysSinceLastUse / 30)`,
/// `boost = min(25, freq + recency)`.
pub fn frecency_bonus(entry: &FrecencyEntry, now_ms: f64) -> f64 {
    let days = (now_ms - entry.last_visited_at) / (24.0 * 60.0 * 60.0 * 1000.0);
    let freq = 5.0 * (1.0 + entry.visit_count * 0.1).ln();
    let recency = 10.0 * (-days / 30.0).exp();
    js::js_min(25.0, freq + recency)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw_current(visit_count: f64, last_visited_at: f64) -> FrecencyRawEntry {
        FrecencyRawEntry {
            visit_count: Some(visit_count),
            last_visited_at: Some(last_visited_at),
            ..FrecencyRawEntry::default()
        }
    }

    fn raw_legacy(weight: f64, last: f64) -> FrecencyRawEntry {
        FrecencyRawEntry {
            weight: Some(weight),
            last: Some(last),
            ..FrecencyRawEntry::default()
        }
    }

    #[test]
    fn migrates_current_and_legacy_entries_and_skips_invalid() {
        let store = FrecencyStore::migrate(vec![
            ("current".to_string(), raw_current(4.0, 100.0)),
            ("legacy".to_string(), raw_legacy(2.5, 200.0)),
            ("legacy-zero".to_string(), raw_legacy(0.0, 300.0)),
            ("legacy-negative".to_string(), raw_legacy(-0.5, 400.0)),
            (
                "partial".to_string(),
                FrecencyRawEntry {
                    visit_count: Some(9.0),
                    ..FrecencyRawEntry::default()
                },
            ),
            (
                "both-preferred-current".to_string(),
                FrecencyRawEntry {
                    visit_count: Some(7.0),
                    last_visited_at: Some(500.0),
                    weight: Some(99.0),
                    last: Some(1.0),
                },
            ),
        ]);
        assert_eq!(store.entries().len(), 5);
        assert_eq!(
            store.get("current"),
            Some(&FrecencyEntry {
                visit_count: 4.0,
                last_visited_at: 100.0
            })
        );
        assert_eq!(
            store.get("legacy"),
            Some(&FrecencyEntry {
                visit_count: 3.0,
                last_visited_at: 200.0
            })
        );
        assert_eq!(store.get("legacy-zero").unwrap().visit_count, 1.0);
        assert_eq!(store.get("legacy-negative").unwrap().visit_count, 1.0);
        assert_eq!(store.get("partial"), None);
        assert_eq!(
            store.get("both-preferred-current").unwrap().visit_count,
            7.0
        );
    }

    #[test]
    fn records_use_and_updates_existing_position() {
        let mut store = FrecencyStore::migrate(vec![
            ("a".to_string(), raw_current(1.0, 10.0)),
            ("b".to_string(), raw_current(2.0, 20.0)),
        ]);
        store.record_use("a", 300.0);
        store.record_use("c", 400.0);
        let ids: Vec<&str> = store.entries().iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, vec!["a", "b", "c"]);
        assert_eq!(store.get("a").unwrap().visit_count, 2.0);
        assert_eq!(store.get("a").unwrap().last_visited_at, 300.0);
        assert_eq!(store.get("c").unwrap().visit_count, 1.0);
    }

    #[test]
    fn bonus_formula_matches_reference_values_and_cap() {
        let entry = FrecencyEntry {
            visit_count: 10.0,
            last_visited_at: 0.0,
        };
        let day = 86_400_000.0;
        let expected = 5.0 * (1.0 + 10.0 * 0.1_f64).ln() + 10.0 * (-(3.0_f64 / 30.0)).exp();
        let actual = frecency_bonus(&entry, 3.0 * day);
        assert!((actual - expected).abs() < 1e-12);
        let capped = FrecencyEntry {
            visit_count: 1000.0,
            last_visited_at: 0.0,
        };
        assert_eq!(frecency_bonus(&capped, 0.0), 25.0);
        assert_eq!(frecency_bonus(&capped, -day), 25.0);
    }

    #[test]
    fn prune_evicts_lowest_scores_and_keeps_insertion_order() {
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
        // Four weak entries over the 200 bound; all must be evicted.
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
        let mut store = FrecencyStore::from_entries(entries);
        assert_eq!(store.prune_to_limit(now), 4);
        assert_eq!(store.entries().len(), 200);
        for i in 0..4u32 {
            assert!(store.get(&format!("weak-{i}")).is_none());
        }
        assert_eq!(store.entries()[0].0, "strong-000");
        assert_eq!(store.entries()[199].0, "strong-199");
    }

    #[test]
    fn prune_breaks_equal_score_ties_by_insertion_order() {
        let mut entries = Vec::new();
        for i in 0..203u32 {
            entries.push((
                format!("id-{i:03}"),
                FrecencyEntry {
                    visit_count: 1.0,
                    last_visited_at: 0.0,
                },
            ));
        }
        let mut store = FrecencyStore::from_entries(entries);
        assert_eq!(store.prune_to_limit(10_000.0), 3);
        assert_eq!(store.entries().len(), 200);
        // Stable ascending sort evicts the first three insertion-order keys.
        assert_eq!(store.get("id-000"), None);
        assert_eq!(store.get("id-001"), None);
        assert_eq!(store.get("id-002"), None);
        assert!(store.get("id-003").is_some());
        assert_eq!(store.entries()[0].0, "id-003");
    }
}
