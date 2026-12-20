//! Prepared search records and scoring for hot ranking paths.
//!
//! The public `fuzzy_*`, `rank_step_items` and `build_query_results` functions
//! remain the reference implementations. These types precompute the per-record
//! normalization, case folding and character-class bonuses once so repeated
//! queries only run the matcher and score accumulation.

use std::cmp::Ordering;
use std::collections::HashMap;

use super::fzf::{self, FzfScratch, PreparedFzfText};
use super::js;
use super::{
    AliasRank, CommandOverride, FrecencyStore, ROOT_RANK_FIELDS, RankedMatch, SearchField,
    SearchRecord, SearchSource, compare_score_desc, frecency_bonus, index_of_utf16,
};

#[derive(Default)]
pub struct RankingScratch {
    fzf: FzfScratch,
}

#[derive(Clone, Debug)]
struct PreparedText {
    single: PreparedSingleChar,
    fzf: PreparedFzfText,
    empty: bool,
}

#[derive(Clone, Debug)]
struct PreparedSingleChar {
    original_units: Vec<u32>,
    lower_units: Vec<u32>,
}

impl PreparedText {
    fn new(text: &str) -> Self {
        let original_units = js::utf16_units(text);
        let lower = js::js_to_lowercase(text);
        let lower_units = js::utf16_units(&lower);
        Self {
            single: PreparedSingleChar {
                original_units,
                lower_units,
            },
            fzf: PreparedFzfText::new(text),
            empty: text.is_empty(),
        }
    }

    fn empty() -> Self {
        Self {
            single: PreparedSingleChar {
                original_units: Vec::new(),
                lower_units: Vec::new(),
            },
            fzf: PreparedFzfText::new(""),
            empty: true,
        }
    }
}

struct MatchQuery {
    single: bool,
    single_units: Vec<u32>,
    pattern: Vec<u32>,
    pattern_ascii: bool,
}

impl MatchQuery {
    fn new(query: &str) -> Self {
        if js::utf16_len(query) == 1 {
            Self {
                single: true,
                single_units: js::utf16_units(&js::js_to_lowercase(query)),
                pattern: Vec::new(),
                pattern_ascii: false,
            }
        } else {
            let pattern = fzf::build_match_pattern(query);
            let pattern_ascii = pattern.iter().all(|&rune| rune < 128);
            Self {
                single: false,
                single_units: Vec::new(),
                pattern,
                pattern_ascii,
            }
        }
    }
}

struct RootQuery {
    empty: bool,
    match_query: MatchQuery,
    trimmed_lower: String,
}

impl RootQuery {
    fn new(query: &str) -> Self {
        Self {
            empty: query.is_empty(),
            match_query: MatchQuery::new(query),
            trimmed_lower: js::js_to_lowercase(js::js_trim(query)),
        }
    }
}

fn score_single_char_prepared(text: &PreparedText, q_units: &[u32]) -> f64 {
    let lower_units = &text.single.lower_units;
    let original_units = &text.single.original_units;
    let Some(first) = index_of_utf16(lower_units, q_units, 0) else {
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
        match index_of_utf16(lower_units, q_units, i + 1) {
            Some(next) => i = next,
            None => break,
        }
    }
    90.0 - (first.min(20) as f64)
}

/// Prepared root-search record. Matching data is normalized and folded once
/// per catalog/override revision; query scoring only reads these arrays.
#[derive(Clone, Debug)]
pub struct PreparedRootRecord {
    id: String,
    label: PreparedText,
    sublabel: PreparedText,
    search_text: PreparedText,
    label_lower: String,
    alias_lower: Option<String>,
    alias_len: usize,
    pinned: bool,
    script_tier: u8,
}

impl PreparedRootRecord {
    pub fn new(record: &SearchRecord, alias: Option<&str>, pinned: bool) -> Self {
        Self::from_parts(
            &record.id,
            &record.label,
            record.sublabel.as_deref(),
            record.search_text.as_deref(),
            matches!(record.source, Some(SearchSource::Script)),
            alias,
            pinned,
        )
    }

    pub fn from_record(record: &SearchRecord) -> Self {
        Self::new(record, None, false)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn from_parts(
        id: &str,
        label: &str,
        sublabel: Option<&str>,
        search_text: Option<&str>,
        is_script: bool,
        alias: Option<&str>,
        pinned: bool,
    ) -> Self {
        let alias = alias.filter(|alias| !alias.is_empty());
        let alias_lower = alias.map(js::js_to_lowercase);
        let alias_len = alias_lower
            .as_ref()
            .map(|alias| js::utf16_len(alias))
            .unwrap_or(0);
        Self {
            id: id.to_owned(),
            label: PreparedText::new(label),
            sublabel: sublabel
                .map(PreparedText::new)
                .unwrap_or_else(PreparedText::empty),
            search_text: search_text
                .map(PreparedText::new)
                .unwrap_or_else(PreparedText::empty),
            label_lower: js::js_to_lowercase(label),
            alias_lower,
            alias_len,
            pinned,
            script_tier: if is_script { 0 } else { 1 },
        }
    }

    pub fn from_record_with_override(record: &SearchRecord, ov: Option<&CommandOverride>) -> Self {
        Self::new(
            record,
            ov.and_then(|ov| ov.alias.as_deref()),
            ov.is_some_and(|ov| ov.pinned),
        )
    }

    fn field(&self, field: SearchField) -> &PreparedText {
        match field {
            SearchField::Label => &self.label,
            SearchField::Sublabel => &self.sublabel,
            SearchField::SearchText => &self.search_text,
        }
    }
}

/// Prepared highlight query shared by every visible row in one row build.
#[derive(Clone, Debug)]
pub struct PreparedHighlightQuery {
    q_lower: String,
    q_units: Vec<u32>,
    single_code_unit: bool,
    pattern: Vec<u32>,
    pattern_ascii: bool,
}

impl PreparedHighlightQuery {
    pub fn new(query: &str) -> Self {
        let q_lower = js::js_to_lowercase(js::js_trim(query));
        if q_lower.is_empty() {
            return Self {
                q_lower,
                q_units: Vec::new(),
                single_code_unit: false,
                pattern: Vec::new(),
                pattern_ascii: true,
            };
        }
        let q_units = js::utf16_units(&q_lower);
        let single_code_unit = js::utf16_len(&q_lower) == 1;
        let (pattern, pattern_ascii) = if single_code_unit {
            (Vec::new(), false)
        } else {
            let pattern = fzf::build_match_pattern(&q_lower);
            let ascii = pattern.iter().all(|&rune| rune < 128);
            (pattern, ascii)
        };
        Self {
            q_lower,
            q_units,
            single_code_unit,
            pattern,
            pattern_ascii,
        }
    }
}

/// Prepared label text for highlighting many times without re-normalizing.
#[derive(Clone, Debug)]
pub struct PreparedHighlightText {
    lower_units: Vec<u32>,
    fzf: PreparedFzfText,
}

impl PreparedHighlightText {
    pub fn new(text: &str) -> Self {
        let lower = js::js_to_lowercase(text);
        Self {
            lower_units: js::utf16_units(&lower),
            fzf: PreparedFzfText::new(text),
        }
    }
}

/// Prepared counterpart of [`super::get_highlight_positions`].
pub fn get_highlight_positions_prepared(
    query: &PreparedHighlightQuery,
    text: &PreparedHighlightText,
    scratch: &mut RankingScratch,
) -> Vec<usize> {
    if query.q_lower.is_empty() {
        return Vec::new();
    }
    let mut positions = Vec::new();
    let mut search_from = 0usize;
    while let Some(index) = index_of_utf16(&text.lower_units, &query.q_units, search_from) {
        for offset in 0..query.q_units.len() {
            positions.push(index + offset);
        }
        search_from = index + 1;
    }
    if !positions.is_empty() || query.single_code_unit {
        return positions;
    }
    fzf::positions_prepared_text(
        &text.fzf,
        &query.pattern,
        query.pattern_ascii,
        &mut scratch.fzf,
    )
    .unwrap_or_default()
}

/// Prepared step/folder search record using the exact
/// `searchText ?? label + ' ' + (sublabel ?? '')` text contract.
#[derive(Clone, Debug)]
pub struct PreparedStepRecord {
    text: PreparedText,
}

impl PreparedStepRecord {
    pub fn new(record: &SearchRecord) -> Self {
        Self::from_parts(
            &record.label,
            record.sublabel.as_deref(),
            record.search_text.as_deref(),
        )
    }

    pub fn from_parts(label: &str, sublabel: Option<&str>, search_text: Option<&str>) -> Self {
        match search_text {
            Some(text) => Self {
                text: PreparedText::new(text),
            },
            None => {
                let sublabel = sublabel.unwrap_or("");
                let mut text = String::with_capacity(label.len() + 1 + sublabel.len());
                text.push_str(label);
                text.push(' ');
                text.push_str(sublabel);
                Self {
                    text: PreparedText::new(&text),
                }
            }
        }
    }
}

fn root_base_score(
    record: &PreparedRootRecord,
    query: &RootQuery,
    scratch: &mut FzfScratch,
) -> Option<f64> {
    if query.match_query.single {
        let mut max_score = 0.0f64;
        for field in &ROOT_RANK_FIELDS {
            let text = record.field(field.field);
            if text.empty {
                continue;
            }
            if field.weight > 0.0 && max_score > 0.0 && field.weight * 160.0 <= max_score {
                continue;
            }
            let weighted =
                field.weight * score_single_char_prepared(text, &query.match_query.single_units);
            max_score = js::js_max(max_score, weighted);
        }
        if max_score > 0.0 {
            Some(max_score)
        } else {
            None
        }
    } else {
        // A matched pattern rune adds at most SCORE_MATCH (16) plus the
        // largest bonus (8); the first rune's bonus is doubled. This upper
        // bound is exact for both fzf v2 and the v1 slab fallback.
        let max_raw = 8.0 + 24.0 * query.match_query.pattern.len() as f64;
        let mut best: Option<f64> = None;
        for field in &ROOT_RANK_FIELDS {
            let text = record.field(field.field);
            if text.empty {
                continue;
            }
            if field.weight > 0.0
                && let Some(existing) = best
                && field.weight * max_raw <= existing
            {
                continue;
            }
            let Some(score) = fzf::score_prepared_text(
                &text.fzf,
                &query.match_query.pattern,
                query.match_query.pattern_ascii,
                scratch,
            ) else {
                continue;
            };
            let weighted = score * field.weight;
            if best.is_none() || weighted > best.unwrap() {
                best = Some(weighted);
            }
        }
        best
    }
}

struct RootRanked {
    index: usize,
    score: f64,
    alias_rank: Option<AliasRank>,
    script_tier: u8,
}

fn root_entry(
    index: usize,
    record: &PreparedRootRecord,
    query: &RootQuery,
    frecency_bonuses: Option<&HashMap<&str, f64>>,
    scratch: &mut FzfScratch,
) -> Option<RootRanked> {
    let base_score = root_base_score(record, query, scratch)?;
    let mut score = base_score;
    let q = query.trimmed_lower.as_str();
    let label = record.label_lower.as_str();
    if label == q {
        score += 300.0;
    } else if label.starts_with(q) {
        score += 120.0;
    } else if label.contains(q) {
        score += 40.0;
    }
    if let Some(alias) = record.alias_lower.as_deref() {
        if alias == q {
            score += 200.0;
        } else if alias.starts_with(q) {
            score += 80.0;
        } else if alias.contains(q) {
            score += 25.0;
        }
    }
    if let Some(bonuses) = frecency_bonuses
        && let Some(bonus) = bonuses.get(record.id.as_str())
    {
        score += *bonus;
    }
    if record.pinned {
        score += 10.0;
    }
    let alias_rank = match record.alias_lower.as_deref() {
        Some(alias) if alias == q => Some(AliasRank {
            tier: 0,
            len: record.alias_len,
        }),
        Some(alias) if alias.starts_with(q) => Some(AliasRank {
            tier: 1,
            len: record.alias_len,
        }),
        _ => None,
    };
    Some(RootRanked {
        index,
        score,
        alias_rank,
        script_tier: record.script_tier,
    })
}

fn rank_root_prepared(
    static_records: &[PreparedRootRecord],
    dynamic_records: &[PreparedRootRecord],
    query: &str,
    frecency: &FrecencyStore,
    now_ms: f64,
    scratch: &mut RankingScratch,
    candidates: Option<&[usize]>,
) -> Vec<RankedMatch> {
    let total = static_records.len() + dynamic_records.len();
    let query = RootQuery::new(query);
    let empty_query = query.empty;

    let frecency_bonuses: Option<HashMap<&str, f64>> = if frecency.entries().is_empty() {
        None
    } else {
        Some(
            frecency
                .entries()
                .iter()
                .map(|(id, entry)| (id.as_str(), frecency_bonus(entry, now_ms)))
                .collect(),
        )
    };

    let mut ranked: Vec<RootRanked> = Vec::new();
    let mut consider = |index: usize| {
        if index >= total {
            return;
        }
        let record = if index < static_records.len() {
            &static_records[index]
        } else {
            &dynamic_records[index - static_records.len()]
        };
        let entry = if empty_query {
            // Matches `fuzzy_score_fields_batch` for an empty query: every
            // record scores zero and still receives label/alias/frecency/pin.
            let mut score = 0.0f64;
            let q = query.trimmed_lower.as_str();
            let label = record.label_lower.as_str();
            if label == q {
                score += 300.0;
            } else if label.starts_with(q) {
                score += 120.0;
            } else if label.contains(q) {
                score += 40.0;
            }
            if let Some(alias) = record.alias_lower.as_deref() {
                if alias == q {
                    score += 200.0;
                } else if alias.starts_with(q) {
                    score += 80.0;
                } else if alias.contains(q) {
                    score += 25.0;
                }
            }
            if let Some(bonuses) = frecency_bonuses.as_ref()
                && let Some(bonus) = bonuses.get(record.id.as_str())
            {
                score += *bonus;
            }
            if record.pinned {
                score += 10.0;
            }
            let alias_rank = match record.alias_lower.as_deref() {
                Some(alias) if alias == q => Some(AliasRank {
                    tier: 0,
                    len: record.alias_len,
                }),
                Some(alias) if alias.starts_with(q) => Some(AliasRank {
                    tier: 1,
                    len: record.alias_len,
                }),
                _ => None,
            };
            Some(RootRanked {
                index,
                score,
                alias_rank,
                script_tier: record.script_tier,
            })
        } else {
            root_entry(
                index,
                record,
                &query,
                frecency_bonuses.as_ref(),
                &mut scratch.fzf,
            )
        };
        if let Some(entry) = entry {
            ranked.push(entry);
        }
    };

    if empty_query {
        for index in 0..total {
            consider(index);
        }
    } else {
        match candidates {
            Some(candidates) => {
                for &index in candidates {
                    consider(index);
                }
            }
            None => {
                for index in 0..total {
                    consider(index);
                }
            }
        }
    }

    ranked.sort_by(|a, b| match (&a.alias_rank, &b.alias_rank) {
        (Some(alias_a), Some(alias_b)) => alias_a
            .tier
            .cmp(&alias_b.tier)
            .then_with(|| alias_a.len.cmp(&alias_b.len)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => {
            if a.script_tier != b.script_tier {
                a.script_tier.cmp(&b.script_tier)
            } else {
                compare_score_desc(a.score, b.score)
            }
        }
    });

    ranked
        .into_iter()
        .map(|entry| RankedMatch {
            index: entry.index,
            score: entry.score,
        })
        .collect()
}

/// Prepared counterpart of [`super::build_query_results`]. `static_records`
/// and `dynamic_records` are ranked as one concatenated input; result indexes
/// below `static_records.len()` point into the static slice, the rest into the
/// dynamic slice offset by `static_records.len()`.
pub fn build_query_results_prepared(
    static_records: &[PreparedRootRecord],
    dynamic_records: &[PreparedRootRecord],
    query: &str,
    frecency: &FrecencyStore,
    now_ms: f64,
    scratch: &mut RankingScratch,
) -> Vec<RankedMatch> {
    rank_root_prepared(
        static_records,
        dynamic_records,
        query,
        frecency,
        now_ms,
        scratch,
        None,
    )
}

/// Incremental variant of [`build_query_results_prepared`]. `candidates` must
/// be strictly ascending combined input indexes that contain every record
/// which can match `query` (for example the previous matches when `query`
/// only appends normalized ASCII to the previous query).
pub fn build_query_results_prepared_subset(
    static_records: &[PreparedRootRecord],
    dynamic_records: &[PreparedRootRecord],
    candidates: &[usize],
    query: &str,
    frecency: &FrecencyStore,
    now_ms: f64,
    scratch: &mut RankingScratch,
) -> Vec<RankedMatch> {
    rank_root_prepared(
        static_records,
        dynamic_records,
        query,
        frecency,
        now_ms,
        scratch,
        Some(candidates),
    )
}

fn step_scores(
    records: &[PreparedStepRecord],
    query: &str,
    scratch: &mut FzfScratch,
    candidates: Option<&[usize]>,
) -> Vec<RankedMatch> {
    let mut out = Vec::new();
    if query.is_empty() {
        return (0..records.len())
            .map(|index| RankedMatch { index, score: 0.0 })
            .collect();
    }
    let match_query = MatchQuery::new(query);
    let mut consider = |index: usize| {
        let Some(record) = records.get(index) else {
            return;
        };
        if record.text.empty {
            return;
        }
        if match_query.single {
            let weighted =
                1.0 * score_single_char_prepared(&record.text, &match_query.single_units);
            if weighted > 0.0 {
                out.push(RankedMatch {
                    index,
                    score: weighted,
                });
            }
        } else if let Some(score) = fzf::score_prepared_text(
            &record.text.fzf,
            &match_query.pattern,
            match_query.pattern_ascii,
            scratch,
        ) {
            out.push(RankedMatch { index, score });
        }
    };
    match candidates {
        Some(candidates) => {
            for &index in candidates {
                consider(index);
            }
        }
        None => {
            for index in 0..records.len() {
                consider(index);
            }
        }
    }
    out.sort_by(|a, b| compare_score_desc(a.score, b.score));
    out
}

/// Prepared counterpart of [`super::rank_step_items`].
pub fn rank_step_items_prepared(
    records: &[PreparedStepRecord],
    query: &str,
    scratch: &mut RankingScratch,
) -> Vec<RankedMatch> {
    step_scores(records, query, &mut scratch.fzf, None)
}

/// Incremental variant of [`rank_step_items_prepared`] over ascending
/// combined candidate indexes.
pub fn rank_step_items_prepared_subset(
    records: &[PreparedStepRecord],
    candidates: &[usize],
    query: &str,
    scratch: &mut RankingScratch,
) -> Vec<RankedMatch> {
    step_scores(records, query, &mut scratch.fzf, Some(candidates))
}
