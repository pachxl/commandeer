//! Pure ranking, frecency and highlight logic for the Windows GPUI palette.
//!
//! The fzf/highlight/frecency helpers are behavioral ports of the TypeScript
//! helpers (`src/lib/fuzzy.ts`, `src/lib/frecency.ts`). Root ranking adds the
//! deliberate relevance improvements: [`MatchClass`] tiers, multiword/initials
//! matching, bounded typo tolerance, tool-answer priority and shared prepared
//! matching. It performs no GUI, OS, storage or clock calls: the caller
//! supplies records, overrides, frecency state and a fixed `now_ms` timestamp.
//!
//! Unicode indexing contract
//! -------------------------
//! The JavaScript implementation operates on UTF-16 code units:
//! - fzf positions and alias lengths are UTF-16 code-unit indexes/lengths.
//! - `fuzzy_match` returns positions into the NFC-normalized text's UTF-16
//!   code units (what fzf stores in its runes list), identical to the reference.
//! - `get_highlight_positions` returns UTF-16 code-unit indexes computed from
//!   the original text/literals, falling back to `fuzzy_match` positions when a
//!   literal match is absent and the trimmed query is longer than one code unit.
//! - `highlight_segments` walks the original text's UTF-16 code units.
//!
//! Longer-query matching additionally normalizes to NFC and applies fzf's
//! `normalizeRune` diacritic table; the one-character fast path uses
//! JavaScript whole-string lowercasing without NFC (matching the live code).

mod frecency;
mod fzf;
mod js;
mod normalized;
mod prepared;

pub use js::{is_js_whitespace, js_trim, js_trim_start};
pub use prepared::{
    FileClassifier, PreparedHighlightQuery, PreparedHighlightText, PreparedRootRecord,
    PreparedStepRecord, RankingScratch, build_query_results_prepared,
    build_query_results_prepared_subset, can_narrow_ranked_query, classify_file,
    get_highlight_positions_prepared, rank_step_items_prepared, rank_step_items_prepared_subset,
};

#[cfg(test)]
mod tests;

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

pub use frecency::{
    FrecencyEntry, FrecencyRawEntry, FrecencyStore, MAX_FRECENCY_ENTRIES, frecency_bonus,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchSource {
    Builtin,
    Script,
    App,
    Window,
    File,
    Calculator,
    System,
    Quicklink,
    Clipboard,
    Bookmark,
    Note,
}

/// Typed subset of `PaletteItem` consumed by ranking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchRecord {
    pub id: String,
    pub label: String,
    pub sublabel: Option<String>,
    pub search_text: Option<String>,
    pub source: Option<SearchSource>,
}

/// Typed shape of `CommandOverride` (`overrides.json` / `CommandOverride`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandOverride {
    pub alias: Option<String>,
    pub pinned: bool,
    pub hotkey: Option<String>,
    pub show_at_root: Option<bool>,
}

pub type Overrides = HashMap<String, CommandOverride>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchField {
    Label,
    Sublabel,
    SearchText,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeightedField {
    pub field: SearchField,
    pub weight: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FuzzyMatch {
    pub score: f64,
    /// UTF-16 code-unit offsets into the NFC-normalized text, ascending.
    pub positions: Vec<usize>,
}

/// Match quality, best first. Derive Ord so that a smaller value is a better class.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MatchClass {
    /// Label equals query (case-insensitive, trimmed), exact deliberate alias,
    /// or a confident tool answer.
    Exact,
    /// Label starts with query, or alias starts with query.
    Prefix,
    /// Every query token matches a label word start / initials / acronym, or
    /// all tokens occur in the label in any order.
    Strong,
    /// fzf subsequence match on the label only.
    Fuzzy,
    /// Matched only via sublabel / searchText / keywords / URL / path.
    Secondary,
    /// Matched only by the bounded typo pass.
    Typo,
}

/// Ordered result referencing an input record by its stable index.
#[derive(Clone, Debug, PartialEq)]
pub struct RankedMatch {
    pub index: usize,
    pub score: f64,
    pub class: MatchClass,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AliasRank {
    pub tier: u8,
    /// Length of the lower-cased alias in UTF-16 code units, as in JS.
    pub len: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HighlightSegment {
    pub text: String,
    pub matched: bool,
}

fn record_field(record: &SearchRecord, field: SearchField) -> Option<&str> {
    match field {
        SearchField::Label => Some(&record.label),
        SearchField::Sublabel => record.sublabel.as_deref(),
        SearchField::SearchText => record.search_text.as_deref(),
    }
}

fn index_of_utf16(haystack: &[u32], needle: &[u32], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return Some(from.min(haystack.len()));
    }
    if from > haystack.len() || needle.len() > haystack.len() - from {
        return None;
    }
    let last_start = haystack.len() - needle.len();
    for start in from..=last_start {
        if haystack[start..start + needle.len()] == *needle {
            return Some(start);
        }
    }
    None
}

/// Port of `scoreSingleChar(text, q)` with `q` already lower-cased by the
/// caller. All indexes are UTF-16 code-unit indexes.
fn score_single_char(text: &str, q_lower: &str) -> f64 {
    let lower = js::js_to_lowercase(text);
    let lower_units = js::utf16_units(&lower);
    let q_units = js::utf16_units(q_lower);
    let original_units = js::utf16_units(text);
    let Some(first) = index_of_utf16(&lower_units, &q_units, 0) else {
        return 0.0;
    };
    if first == 0 {
        return 160.0;
    }
    let mut i = first;
    loop {
        if i > 0
            && let Some(&prev) = original_units.get(i - 1)
        {
            let separator = matches!(prev, 0x20 | 0x2D | 0x5F | 0x2F | 0x5C | 0x2E);
            let camel = (0x61..=0x7A).contains(&prev)
                && original_units
                    .get(i)
                    .map(|&cur| (0x41..=0x5A).contains(&cur))
                    .unwrap_or(false);
            if separator || camel {
                return 130.0;
            }
        }
        match index_of_utf16(&lower_units, &q_units, i + 1) {
            Some(next) => i = next,
            None => break,
        }
    }
    90.0 - (first.min(20) as f64)
}

/// Port of `fuzzyMatch(query, text)`.
pub fn fuzzy_match(query: &str, text: &str) -> Option<FuzzyMatch> {
    if query.is_empty() {
        return Some(FuzzyMatch {
            score: 0.0,
            positions: Vec::new(),
        });
    }
    fzf::match_text(text, query).map(|matched| FuzzyMatch {
        score: matched.score,
        positions: matched.positions,
    })
}

/// Port of `fuzzyScoreFieldsBatch(items, query, fields)` returning one entry
/// per input index (`None` when the item did not match).
pub fn fuzzy_score_fields_batch(
    items: &[SearchRecord],
    query: &str,
    fields: &[WeightedField],
) -> Vec<Option<f64>> {
    let mut best = vec![None; items.len()];
    if query.is_empty() {
        best.fill(Some(0.0));
        return best;
    }

    if js::utf16_len(query) == 1 {
        let q = js::js_to_lowercase(query);
        for (index, item) in items.iter().enumerate() {
            let mut max_score = 0.0f64;
            for field in fields {
                let Some(text) = record_field(item, field.field).filter(|text| !text.is_empty())
                else {
                    continue;
                };
                let weighted = field.weight * score_single_char(text, &q);
                max_score = js::js_max(max_score, weighted);
            }
            if max_score > 0.0 {
                best[index] = Some(max_score);
            }
        }
        return best;
    }

    let pattern = fzf::build_match_pattern(query);
    for field in fields {
        for (index, item) in items.iter().enumerate() {
            let Some(text) = record_field(item, field.field).filter(|text| !text.is_empty()) else {
                continue;
            };
            let Some(matched) = fzf::match_text_with_pattern(text, &pattern) else {
                continue;
            };
            let weighted = matched.score * field.weight;
            let existing = best[index];
            if existing.is_none() || weighted > existing.unwrap() {
                best[index] = Some(weighted);
            }
        }
    }
    best
}

fn compare_score_desc(score_a: f64, score_b: f64) -> Ordering {
    // JS: (a, b) => b.score - a.score; NaN is treated as 0 by sort().
    let diff = score_b - score_a;
    if diff < 0.0 {
        Ordering::Less
    } else if diff > 0.0 {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

fn plain_text_class(query_lower: &str, text_lower: &str) -> MatchClass {
    if query_lower.is_empty() {
        MatchClass::Prefix
    } else if text_lower == query_lower {
        MatchClass::Exact
    } else if text_lower.starts_with(query_lower) {
        MatchClass::Prefix
    } else if text_lower.contains(query_lower) {
        MatchClass::Strong
    } else {
        MatchClass::Fuzzy
    }
}

fn classify_field_match(
    query: &str,
    record: &SearchRecord,
    fields: &[WeightedField],
) -> MatchClass {
    let q = js::js_to_lowercase(js::js_trim(query));
    if q.is_empty() {
        return MatchClass::Prefix;
    }
    let mut best: Option<MatchClass> = None;
    for field in fields {
        let Some(text) = record_field(record, field.field).filter(|text| !text.is_empty()) else {
            continue;
        };
        let lowered = js::js_to_lowercase(text);
        let class = if field.field == SearchField::Label {
            plain_text_class(&q, &lowered)
        } else if lowered == q || lowered.starts_with(&q) || lowered.contains(&q) {
            MatchClass::Secondary
        } else {
            MatchClass::Fuzzy
        };
        if best.is_none_or(|existing| class < existing) {
            best = Some(class);
        }
    }
    best.unwrap_or(MatchClass::Fuzzy)
}

/// Sorted-field overload of `fuzzyFilter(items, query, fields)`. Returns
/// indexes and scores in descending score order, stable on ties.
pub fn fuzzy_filter_fields(
    items: &[SearchRecord],
    query: &str,
    fields: &[WeightedField],
) -> Vec<RankedMatch> {
    if query.is_empty() {
        return (0..items.len())
            .map(|index| RankedMatch {
                index,
                score: 0.0,
                class: MatchClass::Prefix,
            })
            .collect();
    }
    let best = fuzzy_score_fields_batch(items, query, fields);
    let mut scored: Vec<RankedMatch> = best
        .into_iter()
        .enumerate()
        .filter_map(|(index, score)| {
            score.map(|score| RankedMatch {
                index,
                score,
                class: classify_field_match(query, &items[index], fields),
            })
        })
        .collect();
    scored.sort_by(|a, b| compare_score_desc(a.score, b.score));
    scored
}

/// Port of `fuzzyFilterScored(items, query, getText)` for string getters,
/// preserving the reference's ordering difference: the one-code-unit fast path
/// returns input order (`fuzzyFilterFields`), while longer queries return fzf
/// results sorted by descending score (stable on ties).
fn fuzzy_filter_scored_single_texts(texts: &[String], query: &str) -> Vec<RankedMatch> {
    if query.is_empty() {
        return (0..texts.len())
            .map(|index| RankedMatch {
                index,
                score: 0.0,
                class: MatchClass::Prefix,
            })
            .collect();
    }
    let q = js::js_to_lowercase(js::js_trim(query));
    if js::utf16_len(query) == 1 {
        let single_q = js::js_to_lowercase(query);
        let mut out = Vec::new();
        for (index, text) in texts.iter().enumerate() {
            if text.is_empty() {
                continue;
            }
            let weighted = 1.0 * score_single_char(text, &single_q);
            if weighted > 0.0 {
                let class = plain_text_class(&q, &js::js_to_lowercase(text));
                out.push(RankedMatch {
                    index,
                    score: weighted,
                    class,
                });
            }
        }
        return out;
    }
    let pattern = fzf::build_match_pattern(query);
    let mut out = Vec::new();
    for (index, text) in texts.iter().enumerate() {
        if let Some(matched) = fzf::match_text_with_pattern(text, &pattern) {
            let class = plain_text_class(&q, &js::js_to_lowercase(text));
            out.push(RankedMatch {
                index,
                score: matched.score,
                class,
            });
        }
    }
    out.sort_by(|a, b| compare_score_desc(a.score, b.score));
    out
}

fn step_search_text(record: &SearchRecord) -> String {
    match &record.search_text {
        Some(text) => text.clone(),
        None => format!(
            "{} {}",
            record.label,
            record.sublabel.as_deref().unwrap_or("")
        ),
    }
}

/// Port of the step/folder branch of `computeMatchedItems`:
/// `fuzzyFilter(rawItems, query, i => i.searchText ?? i.label + ' ' + (i.sublabel ?? ''))`.
pub fn rank_step_items(items: &[SearchRecord], query: &str) -> Vec<RankedMatch> {
    if query.is_empty() {
        return (0..items.len())
            .map(|index| RankedMatch {
                index,
                score: 0.0,
                class: MatchClass::Exact,
            })
            .collect();
    }
    let texts: Vec<String> = items.iter().map(step_search_text).collect();
    let mut scored = fuzzy_filter_scored_single_texts(&texts, query);
    scored.sort_by(|a, b| compare_score_desc(a.score, b.score));
    scored
}

fn ends_with_ascii_ci(text: &str, suffix: &str) -> bool {
    if text.len() < suffix.len() || !text.is_char_boundary(text.len() - suffix.len()) {
        return false;
    }
    text[text.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
}

fn has_ascii_ci_suffix_with_segment_boundary(text: &str, suffix: &str) -> bool {
    if text.len() < suffix.len() || !text.is_char_boundary(text.len() - suffix.len()) {
        return false;
    }
    let split = text.len() - suffix.len();
    if !text[split..].eq_ignore_ascii_case(suffix) {
        return false;
    }
    if split == 0 {
        return true;
    }
    let prefix = &text[..split];
    prefix.ends_with('/') || prefix.ends_with('\\')
}

fn file_relevance_multiplier(path: &str) -> f64 {
    // Ordered exactly like JUNK_PATTERNS in globalFileSearch.ts; first match
    // wins.
    let lower_ascii_tail = |suffix: &str| ends_with_ascii_ci(path, suffix);
    if lower_ascii_tail(".tmp")
        || lower_ascii_tail(".obj")
        || lower_ascii_tail(".pdb")
        || lower_ascii_tail(".o")
        || lower_ascii_tail(".swp")
        || lower_ascii_tail(".swo")
        || lower_ascii_tail(".swm")
    {
        return 0.5;
    }
    if lower_ascii_tail(".crdownload") {
        return 0.3;
    }
    if path.ends_with('~') {
        return 0.3;
    }
    if path.contains("#autosave#") {
        return 0.1;
    }
    if path.contains(".#lock") {
        return 0.1;
    }
    if path.starts_with("~$") || path.contains("/~$") || path.contains("\\~$") {
        return 0.1;
    }
    if has_ascii_ci_suffix_with_segment_boundary(path, "thumbs.db") {
        return 0.1;
    }
    if has_ascii_ci_suffix_with_segment_boundary(path, "desktop.ini") {
        return 0.1;
    }
    1.0
}

#[allow(dead_code)]
fn substring_match_multiplier(query: &str, filename: &str) -> f64 {
    let q = js::js_to_lowercase(query);
    let f = js::js_to_lowercase(filename);
    let f_units = js::utf16_units(&f);
    let q_units = js::utf16_units(&q);
    let Some(index) = index_of_utf16(&f_units, &q_units, 0) else {
        return 1.0;
    };
    if index == 0 {
        return 1.5;
    }
    let original_units = js::utf16_units(filename);
    if let Some(&prev) = original_units.get(index - 1)
        && matches!(
            prev,
            0x20 | 0x2F | 0x5C | 0x2D | 0x5F | 0x2E | 0x3A | 0x28 | 0x5B
        )
    {
        return 1.5;
    }
    1.05
}

/// Port of `rankFileItems(items, query)` from `src/commands/globalFileSearch.ts`.
pub fn rank_global_file_items(items: &[SearchRecord], query: &str) -> Vec<RankedMatch> {
    let q = js::js_trim(query);
    if q.is_empty() {
        return (0..items.len())
            .map(|index| RankedMatch {
                index,
                score: 0.0,
                class: MatchClass::Prefix,
            })
            .collect();
    }
    let mut ranked: Vec<RankedMatch> = items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let path = item.sublabel.as_deref().unwrap_or("");
            let (class, score) = classify_file(q, &item.label, path)?;
            let relevance = file_relevance_multiplier(path);
            Some(RankedMatch {
                index,
                score: score * relevance,
                class,
            })
        })
        .collect();
    ranked.sort_by(|a, b| {
        a.class
            .cmp(&b.class)
            .then_with(|| compare_score_desc(a.score, b.score))
            .then_with(|| a.index.cmp(&b.index))
    });
    ranked
}

/// Port of `applyOverride(item, ov)` from `src/lib/paletteRanking.ts`.
pub fn apply_override(record: &SearchRecord, ov: Option<&CommandOverride>) -> SearchRecord {
    let Some(alias) = ov
        .and_then(|ov| ov.alias.as_deref())
        .filter(|alias| !alias.is_empty())
    else {
        return record.clone();
    };
    let mut out = record.clone();
    let existing = record
        .search_text
        .clone()
        .unwrap_or_else(|| record.label.clone());
    out.search_text = Some(format!("{existing} {alias}"));
    out
}

/// Port of `aliasPrefixRank(query, ov)`.
pub fn alias_prefix_rank(query: &str, ov: Option<&CommandOverride>) -> Option<AliasRank> {
    let alias = ov
        .and_then(|ov| ov.alias.as_deref())
        .filter(|alias| !alias.is_empty())?;
    let alias = js::js_to_lowercase(alias);
    let q = js::js_to_lowercase(js::js_trim(query));
    let len = js::utf16_len(&alias);
    if alias == q {
        Some(AliasRank { tier: 0, len })
    } else if alias.starts_with(&q) {
        Some(AliasRank { tier: 1, len })
    } else {
        None
    }
}

/// Root query ranking. The prepared implementation is the production path;
/// this reference wrapper builds prepared records from `items` and runs the
/// exact same matcher so both stay in lockstep.
pub fn build_query_results(
    items: &[SearchRecord],
    query: &str,
    overrides: &Overrides,
    frecency: &FrecencyStore,
    now_ms: f64,
) -> Vec<RankedMatch> {
    let prepared: Vec<PreparedRootRecord> = items
        .iter()
        .map(|item| {
            let ov = overrides.get(&item.id);
            PreparedRootRecord::new(
                item,
                ov.and_then(|ov| ov.alias.as_deref()),
                ov.is_some_and(|ov| ov.pinned),
            )
        })
        .collect();
    let mut scratch = RankingScratch::default();
    build_query_results_prepared(&prepared, &[], query, frecency, now_ms, &mut scratch)
}

/// Root query candidate merge from `computeMatchedItems`: root items win
/// duplicate IDs, provider items get their alias override folded into search
/// text, and the first occurrence of each stable ID is kept.
pub fn merge_root_search_records(
    raw_items: &[SearchRecord],
    provider_items: &[SearchRecord],
    overrides: &Overrides,
) -> Vec<SearchRecord> {
    let mut merged = Vec::with_capacity(raw_items.len() + provider_items.len());
    let mut seen: HashSet<String> = HashSet::new();
    for item in raw_items {
        if seen.insert(item.id.clone()) {
            merged.push(item.clone());
        }
    }
    for item in provider_items {
        let prepared = apply_override(item, overrides.get(&item.id));
        if seen.insert(prepared.id.clone()) {
            merged.push(prepared);
        }
    }
    merged
}

/// Port of `getHighlightPositions(query, text)` in `src/lib/fuzzy.ts`.
pub fn get_highlight_positions(query: &str, text: &str) -> Vec<usize> {
    let q = js::js_to_lowercase(js::js_trim(query));
    if q.is_empty() {
        return Vec::new();
    }
    let t = js::js_to_lowercase(text);
    let q_units = js::utf16_units(&q);
    let t_units = js::utf16_units(&t);
    let mut positions = Vec::new();
    let mut search_from = 0usize;
    while let Some(index) = index_of_utf16(&t_units, &q_units, search_from) {
        for offset in 0..q_units.len() {
            positions.push(index + offset);
        }
        search_from = index + 1;
    }
    if !positions.is_empty() || js::utf16_len(&q) == 1 {
        return positions;
    }
    fuzzy_match(&q, text)
        .map(|matched| matched.positions)
        .unwrap_or_default()
}

/// Port of `highlightSegments(text, positions)` in `src/lib/fuzzy.ts`.
pub fn highlight_segments(text: &str, positions: &[usize]) -> Vec<HighlightSegment> {
    if positions.is_empty() {
        return vec![HighlightSegment {
            text: text.to_owned(),
            matched: false,
        }];
    }
    let matched: HashSet<usize> = positions.iter().copied().collect();
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut segments: Vec<(Vec<u16>, bool)> = Vec::new();
    for (index, &unit) in units.iter().enumerate() {
        let is_match = matched.contains(&index);
        match segments.last_mut() {
            Some((buffer, previous)) if *previous == is_match => buffer.push(unit),
            _ => segments.push((vec![unit], is_match)),
        }
    }
    segments
        .into_iter()
        .map(|(units, matched)| HighlightSegment {
            text: String::from_utf16_lossy(&units),
            matched,
        })
        .collect()
}
