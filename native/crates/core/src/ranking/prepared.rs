//! Prepared search records and scoring for hot ranking paths.
//!
//! The public `fuzzy_*`, `rank_step_items` and `build_query_results` functions
//! remain the reference implementations. These types precompute the per-record
//! normalization, case folding, word boundaries and character-class bonuses
//! once so repeated queries only run the matcher and score accumulation.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::HashMap;

use super::fzf::{self, FzfScratch, PreparedFzfText};
use super::js;
use super::normalized;
use super::{
    CommandOverride, FrecencyStore, MatchClass, RankedMatch, SearchRecord, SearchSource,
    compare_score_desc, frecency_bonus, index_of_utf16, js_trim,
};

/// Match scores are compared within one [`MatchClass`]; these weights keep
/// the sub-ordering inside a class deterministic and explainable.
const ALIAS_FIELD_WEIGHT: f64 = 0.9;
const ALIAS_SECONDARY_WEIGHT: f64 = 0.35;
const SUBLABEL_WEIGHT: f64 = 0.5;
const SEARCH_TEXT_WEIGHT: f64 = 0.35;
const STRONG_BASE_SCORE: f64 = 100.0;
const STRONG_TOKEN_SCALE: f64 = 24.0;
const STRONG_ORDER_BONUS: f64 = 4.0;
const STRONG_ADJACENCY_BONUS: f64 = 8.0;
/// Extra unmatched label characters make a match slightly less specific.
/// A short unchanged suffix (such as "Alpha"/"Beta") keeps ties stable.
const FREE_EXTRA_LABEL_CHARS: usize = 6;
const EXTRA_CHAR_PENALTY: f64 = 0.35;
const MAX_EXTRA_CHAR_PENALTY: f64 = 28.0;
const SECONDARY_SCORE_SCALE: f64 = 100.0;
const TYPO_BASE_SCORE: f64 = 32.0;
const TOOL_ANSWER_SCORE: f64 = 10_000.0;
const PIN_BONUS: f64 = 10.0;
/// Apps are the usual launch target, so they win near-ties between prefix
/// matches. Small enough that length, frecency and pins still decide.
const APP_PREFIX_BONUS: f64 = 2.5;
/// Cost per label word skipped before an app match ("player" in "VLC media
/// player" is a weaker way to name the app than "excel" in "Microsoft Excel").
const APP_SKIPPED_WORD_PENALTY: f64 = 1.0;
/// Bound the second-pass typo scan so a complete miss stays predictable.
const MAX_TYPO_SCAN: usize = 8_192;
/// Long note/body fields skip verbatim keyword matching so an incidental
/// mention cannot crowd out visible titles, but a distinctive word still finds
/// them through a bounded whole-word/word-prefix fallback.
const MAX_SECONDARY_TEXT_CHARS: usize = 1_024;
const LONG_NOTE_MIN_TOKEN_CHARS: usize = 4;
/// Kept below the minimum short-text weight (`0.55 * SEARCH_TEXT_WEIGHT`) so
/// long-note matches always sort below matches found in short text.
const LONG_NOTE_WEIGHT: f64 = 0.2;
const LONG_NOTE_WORD_QUALITY: f64 = 0.9;
const LONG_NOTE_PREFIX_QUALITY: f64 = 0.8;
/// Single-character label score at or above this value can never be beaten by
/// a weighted secondary field (sublabel weight 0.5 * maximum 160).
const SINGLE_CHAR_LABEL_DOMINATES: f64 = 80.0;

#[derive(Default)]
pub struct RankingScratch {
    fzf: FzfScratch,
    token_matches: Vec<Option<TokenMatch>>,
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

#[derive(Clone, Copy, Debug)]
struct PreparedWord {
    start: usize,
    end: usize,
}

/// Lower-cased, diacritic-folded text plus its word boundaries and initials.
/// Built once per record so queries never rescan raw labels for boundaries.
#[derive(Clone, Debug, Default)]
struct WordData {
    fold: String,
    initials: Vec<char>,
    words: Vec<PreparedWord>,
    char_count: usize,
    first_word_chars: usize,
    /// Membership mask of folded ASCII characters; `u64::MAX` when the field
    /// contains non-ASCII text so filtering can never reject a valid match.
    mask: u64,
    empty: bool,
}

fn is_separator(c: char) -> bool {
    js::is_js_whitespace(c) || matches!(c, '-' | '_' | '.' | '/' | '\\')
}

fn fold_char(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    let lower = c.to_lowercase().next().unwrap_or(c);
    let rune = normalized::normalize_rune(lower as u32);
    char::from_u32(rune).unwrap_or(lower)
}

/// Combining dot above produced by lowercasing `İ` (`i` + U+0307). Record
/// folding lowers per character (the Unicode lowercase of `İ` is `i`), so
/// dropping the mark on both sides keeps query and record folds symmetric.
const COMBINING_DOT_ABOVE: char = '\u{307}';

fn fold_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c == COMBINING_DOT_ABOVE {
            continue;
        }
        out.push(fold_char(c));
    }
    out
}

fn starts_with_ascii_ci(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len() && haystack[..needle.len()].eq_ignore_ascii_case(needle)
}

/// Remove URL scheme noise (`http://`, `https://` and an optional `www.`
/// directly after the scheme) from text used for matching. Case-insensitive and
/// applied to every occurrence; returns the original text when none appear.
fn strip_url_scheme_noise(text: &str) -> Cow<'_, str> {
    let bytes = text.as_bytes();
    let mut out: Option<String> = None;
    let mut last_copied = 0usize;
    let mut index = 0usize;
    while index + 7 <= bytes.len() {
        let scheme_len = if starts_with_ascii_ci(&bytes[index..], b"https://") {
            8
        } else if starts_with_ascii_ci(&bytes[index..], b"http://") {
            7
        } else {
            0
        };
        if scheme_len == 0 {
            index += 1;
            continue;
        }
        let mut skip = scheme_len;
        if starts_with_ascii_ci(&bytes[index + skip..], b"www.") {
            skip += 4;
        }
        let buffer = out.get_or_insert_with(|| String::with_capacity(text.len()));
        buffer.push_str(&text[last_copied..index]);
        index += skip;
        last_copied = index;
    }
    match out {
        Some(mut buffer) => {
            buffer.push_str(&text[last_copied..]);
            Cow::Owned(buffer)
        }
        None => Cow::Borrowed(text),
    }
}

fn mask_bit(c: char) -> Option<u64> {
    if !c.is_ascii() {
        return None;
    }
    let code = c as u8;
    if code.is_ascii_lowercase() {
        Some(1u64 << (code - b'a'))
    } else if code.is_ascii_uppercase() {
        Some(1u64 << (code - b'A'))
    } else if code.is_ascii_digit() {
        Some(1u64 << (26 + code - b'0'))
    } else {
        // Hash ASCII punctuation/whitespace into the remaining 28 bits.
        // Collisions only keep more records, never fewer.
        let hash = ((code as u32).wrapping_mul(0x9E37_79B1) >> 27) as u8 & 27;
        Some(1u64 << (36 + hash))
    }
}

fn add_mask(mask: &mut u64, mask_all: &mut bool, c: char) {
    if *mask_all {
        return;
    }
    match mask_bit(c) {
        Some(bit) => *mask |= bit,
        None => *mask_all = true,
    }
}

fn mask_allows(field_mask: u64, required: Option<u64>) -> bool {
    required.is_none_or(|required| (required & !field_mask) == 0)
}

impl WordData {
    fn new(text: &str, collect_words: bool) -> Self {
        if text.is_empty() {
            return Self {
                fold: String::new(),
                initials: Vec::new(),
                words: Vec::new(),
                char_count: 0,
                first_word_chars: 0,
                mask: 0,
                empty: true,
            };
        }
        let normalized = js::nfc(text);
        let chars: Vec<char> = normalized
            .chars()
            .filter(|&c| c != COMBINING_DOT_ABOVE)
            .collect();
        let mut fold = String::with_capacity(text.len());
        let mut initials = Vec::new();
        let mut words = Vec::new();
        let mut word_start: Option<usize> = None;
        let mut char_count = 0usize;
        let mut mask = 0u64;
        let mut mask_all = false;
        for (index, &c) in chars.iter().enumerate() {
            if is_separator(c) {
                if let Some(start) = word_start.take()
                    && collect_words
                {
                    words.push(PreparedWord {
                        start,
                        end: fold.len(),
                    });
                }
                let folded = fold_char(c);
                add_mask(&mut mask, &mut mask_all, folded);
                fold.push(folded);
                char_count += 1;
                continue;
            }
            let prev = index.checked_sub(1).map(|i| chars[i]);
            let next = chars.get(index + 1).copied();
            let boundary = match prev {
                None => true,
                Some(p) if is_separator(p) => true,
                Some(p) if (p.is_lowercase() || p.is_numeric()) && c.is_uppercase() => true,
                Some(p)
                    if p.is_uppercase()
                        && c.is_uppercase()
                        && next.is_some_and(|n| n.is_lowercase()) =>
                {
                    true
                }
                _ => false,
            };
            if boundary {
                if let Some(start) = word_start.take()
                    && collect_words
                {
                    words.push(PreparedWord {
                        start,
                        end: fold.len(),
                    });
                }
                word_start = Some(fold.len());
            }
            let folded = fold_char(c);
            add_mask(&mut mask, &mut mask_all, folded);
            if word_start == Some(fold.len()) {
                initials.push(folded);
            }
            fold.push(folded);
            char_count += 1;
        }
        if let Some(start) = word_start.take()
            && collect_words
        {
            words.push(PreparedWord {
                start,
                end: fold.len(),
            });
        }
        let first_word_chars = words
            .first()
            .map(|word| fold[word.start..word.end].chars().count())
            .unwrap_or(0);
        Self {
            fold,
            initials,
            words,
            char_count,
            first_word_chars,
            mask: if mask_all { u64::MAX } else { mask },
            empty: false,
        }
    }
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
    label_data: WordData,
    sublabel_data: WordData,
    search_text_data: WordData,
    alias_lower: Option<String>,
    alias_len: usize,
    alias_text: Option<PreparedText>,
    alias_data: Option<WordData>,
    /// Union of field character masks used to reject impossible records
    /// before any token/fzf scanning. Typo matching bypasses this on purpose.
    search_mask: u64,
    calculator: bool,
    app: bool,
    pinned: bool,
    script_tier: u8,
}

impl PreparedRootRecord {
    pub fn new(record: &SearchRecord, alias: Option<&str>, pinned: bool) -> Self {
        Self::build(
            &record.id,
            &record.label,
            record.sublabel.as_deref(),
            record.search_text.as_deref(),
            record.source,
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
        Self::build(
            id,
            label,
            sublabel,
            search_text,
            None,
            is_script,
            alias,
            pinned,
        )
    }

    /// Source-aware constructor for callers that only have the parts. Needed
    /// so calculator/time-conversion rows (`SearchSource::Calculator`) are
    /// recognized as confident tool answers.
    #[allow(clippy::too_many_arguments)]
    pub fn from_parts_with_source(
        id: &str,
        label: &str,
        sublabel: Option<&str>,
        search_text: Option<&str>,
        source: Option<SearchSource>,
        is_script: bool,
        alias: Option<&str>,
        pinned: bool,
    ) -> Self {
        Self::build(
            id,
            label,
            sublabel,
            search_text,
            source,
            is_script,
            alias,
            pinned,
        )
    }

    /// Attach the record source after construction. `Calculator` marks tool
    /// answers and `App` enables later-word prefix matching.
    pub fn with_source(mut self, source: Option<SearchSource>) -> Self {
        self.calculator = matches!(source, Some(SearchSource::Calculator));
        self.app = matches!(source, Some(SearchSource::App));
        self
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        id: &str,
        label: &str,
        sublabel: Option<&str>,
        search_text: Option<&str>,
        source: Option<SearchSource>,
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
        let alias_text = alias.map(PreparedText::new);
        let alias_data = alias.map(|alias| WordData::new(alias, false));
        let label_data = WordData::new(label, true);
        let sublabel_match = strip_url_scheme_noise(sublabel.unwrap_or(""));
        let search_text_match = strip_url_scheme_noise(search_text.unwrap_or(""));
        let sublabel_data = WordData::new(sublabel_match.as_ref(), false);
        let search_text_data = WordData::new(search_text_match.as_ref(), false);
        let search_mask = label_data.mask
            | sublabel_data.mask
            | search_text_data.mask
            | alias_data.as_ref().map(|data| data.mask).unwrap_or(0);
        Self {
            id: id.to_owned(),
            label: PreparedText::new(label),
            sublabel: sublabel
                .map(|_| PreparedText::new(sublabel_match.as_ref()))
                .unwrap_or_else(PreparedText::empty),
            search_text: search_text
                .map(|_| PreparedText::new(search_text_match.as_ref()))
                .unwrap_or_else(PreparedText::empty),
            label_lower: js::js_to_lowercase(label),
            label_data,
            sublabel_data,
            search_text_data,
            alias_lower,
            alias_len,
            alias_text,
            alias_data,
            search_mask,
            // `from_parts` predates source-aware construction; recognize the
            // known inline tool result ids so existing callers keep working.
            app: matches!(source, Some(SearchSource::App)),
            calculator: match source {
                Some(source) => matches!(source, SearchSource::Calculator),
                None => id == "calculator:result" || id == "time:result",
            },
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

#[derive(Clone, Debug)]
struct QueryToken {
    folded: String,
    chars: Vec<char>,
    ascii: bool,
    char_count: usize,
    typo_eligible: bool,
    /// Required character mask for this token, or `None` when a folded
    /// character has no ASCII mask bit.
    mask: Option<u64>,
}

struct RootQuery {
    trimmed_empty: bool,
    trimmed_lower: String,
    trimmed_fold: String,
    trimmed_char_count: usize,
    tokens: Vec<QueryToken>,
    required_mask: Option<u64>,
    typo_pass_eligible: bool,
    tool_expression_like: bool,
    single_char: bool,
    single_units: Vec<u32>,
    pattern: Vec<u32>,
    pattern_ascii: bool,
    label_anchor_score: f64,
}

impl RootQuery {
    fn new(query: &str) -> Self {
        let raw_trimmed = js::js_trim(query);
        let stripped = strip_url_scheme_noise(raw_trimmed);
        let sanitized = js::js_trim(stripped.as_ref());
        let trimmed = if sanitized.is_empty() {
            raw_trimmed
        } else {
            sanitized
        };
        let trimmed_lower = js::js_to_lowercase(trimmed);
        if trimmed_lower.is_empty() {
            return Self {
                trimmed_empty: true,
                trimmed_lower,
                trimmed_fold: String::new(),
                trimmed_char_count: 0,
                tokens: Vec::new(),
                required_mask: None,
                typo_pass_eligible: false,
                tool_expression_like: false,
                single_char: false,
                single_units: Vec::new(),
                pattern: Vec::new(),
                pattern_ascii: false,
                label_anchor_score: 0.0,
            };
        }
        let trimmed_fold = fold_text(&trimmed_lower);
        let trimmed_char_count = trimmed_fold.chars().count();
        let tokens: Vec<QueryToken> = trimmed_lower
            .split(is_query_separator)
            .filter(|token| !token.is_empty())
            .map(|lower| {
                let folded = fold_text(lower);
                let chars: Vec<char> = folded.chars().collect();
                let char_count = chars.len();
                let ascii = folded.is_ascii();
                let mask = {
                    let mut mask = 0u64;
                    let mut all = true;
                    for &ch in &chars {
                        match mask_bit(ch) {
                            Some(bit) => mask |= bit,
                            None => {
                                all = false;
                                break;
                            }
                        }
                    }
                    all.then_some(mask)
                };
                let typo_eligible =
                    (4..=64).contains(&char_count) && lower.chars().all(|c| c.is_alphabetic());
                QueryToken {
                    folded,
                    chars,
                    ascii,
                    char_count,
                    typo_eligible,
                    mask,
                }
            })
            .collect();
        let required_mask = if tokens.is_empty() {
            None
        } else {
            let mut mask = 0u64;
            let mut all = true;
            for token in &tokens {
                match token.mask {
                    Some(token_mask) => mask |= token_mask,
                    None => {
                        all = false;
                        break;
                    }
                }
            }
            all.then_some(mask)
        };
        // Typo tolerance applies only to word-like alphabetic queries; any
        // digit, path separator, punctuation or identifier disables it.
        let typo_pass_eligible = trimmed_lower
            .chars()
            .all(|c| c.is_alphabetic() || is_js_space_char(c))
            && tokens.iter().any(|token| token.typo_eligible);
        let tool_expression_like = trimmed_lower.chars().any(|c| !c.is_alphabetic());
        let single_char = js::utf16_len(&trimmed_lower) == 1;
        let single_units = if single_char {
            js::utf16_units(&trimmed_lower)
        } else {
            Vec::new()
        };
        let (pattern, pattern_ascii) = if single_char {
            (Vec::new(), false)
        } else {
            let pattern = fzf::build_match_pattern(trimmed);
            let ascii = pattern.iter().all(|&rune| rune < 128);
            (pattern, ascii)
        };
        let label_anchor_score = if single_char {
            0.0
        } else {
            // A label that starts with the query matches the entire query
            // contiguously at the first boundary; every such label shares the
            // same base fzf score, which only needs to be computed once.
            let anchor = PreparedText::new(&trimmed_lower);
            let mut scratch = FzfScratch::default();
            fzf::score_prepared_text(&anchor.fzf, &pattern, pattern_ascii, &mut scratch)
                .unwrap_or(0.0)
        };
        Self {
            trimmed_empty: false,
            trimmed_lower,
            trimmed_fold,
            trimmed_char_count,
            tokens,
            required_mask,
            typo_pass_eligible,
            tool_expression_like,
            single_char,
            single_units,
            pattern,
            pattern_ascii,
            label_anchor_score,
        }
    }
}

fn is_js_space_char(c: char) -> bool {
    js::is_js_whitespace(c)
}

fn is_query_separator(c: char) -> bool {
    // Query separators split words just like prepared label words, while
    // meaningful punctuation (`.`, `+`, digits) stays attached to its token.
    is_js_space_char(c) || matches!(c, '-' | '_' | '/' | '\\')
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TokenMatchKind {
    WordExact,
    WordPrefix,
    Initials,
    Substring,
    Composite,
}

#[derive(Clone, Copy, Debug)]
struct TokenMatch {
    kind: TokenMatchKind,
    quality: f64,
    start: usize,
    end: usize,
}

fn pick_better(current: Option<TokenMatch>, candidate: TokenMatch) -> Option<TokenMatch> {
    match current {
        None => Some(candidate),
        Some(existing) => {
            if candidate.quality > existing.quality
                || (candidate.quality == existing.quality && candidate.start < existing.start)
            {
                Some(candidate)
            } else {
                Some(existing)
            }
        }
    }
}

fn match_initials(
    token: &str,
    token_char_count: usize,
    initials: &[char],
    words: Option<&[PreparedWord]>,
) -> Option<TokenMatch> {
    if token_char_count < 2 || token_char_count > initials.len() {
        return None;
    }
    let starts = initials.len() - token_char_count + 1;
    for start in 0..starts {
        let mut matched = true;
        for (offset, ch) in token.chars().enumerate() {
            if initials[start + offset] != ch {
                matched = false;
                break;
            }
        }
        if !matched {
            continue;
        }
        let (span_start, span_end) = match words {
            Some(words) if !words.is_empty() && words.len() == initials.len() => {
                (words[start].start, words[start + token_char_count - 1].end)
            }
            _ => (start, start + token_char_count),
        };
        let quality = if start == 0 && token_char_count == initials.len() {
            1.0
        } else if start == 0 {
            0.92
        } else {
            0.85
        };
        return Some(TokenMatch {
            kind: TokenMatchKind::Initials,
            quality,
            start: span_start,
            end: span_end,
        });
    }
    None
}

fn match_composite_in_label(token: &QueryToken, data: &WordData) -> Option<TokenMatch> {
    if token.char_count < 4 || data.words.is_empty() {
        return None;
    }
    // Concatenated full words: "vscode" against "VS Code".
    for start_word in 0..data.words.len() {
        let mut consumed = 0usize;
        for word_index in start_word..data.words.len() {
            let text = &data.fold[data.words[word_index].start..data.words[word_index].end];
            if !token.folded[consumed..].starts_with(text) {
                break;
            }
            consumed += text.len();
            if consumed == token.folded.len() && word_index > start_word {
                return Some(TokenMatch {
                    kind: TokenMatchKind::Composite,
                    quality: 0.9,
                    start: data.words[start_word].start,
                    end: data.words[word_index].end,
                });
            }
            if consumed >= token.folded.len() {
                break;
            }
        }
    }
    // Consecutive initials followed by the next word: "vscode" against
    // "Visual Studio Code" (vs + code).
    if data.initials.len() >= 2 && data.initials.len() == data.words.len() {
        for start_word in 0..data.words.len() {
            let max_initials = (data.initials.len() - start_word).min(token.char_count - 1);
            for initial_count in 2..=max_initials {
                if token.chars[..initial_count]
                    != data.initials[start_word..start_word + initial_count]
                {
                    continue;
                }
                let Some((suffix_offset, _)) = token.folded.char_indices().nth(initial_count)
                else {
                    continue;
                };
                let suffix = &token.folded[suffix_offset..];
                let word_index = start_word + initial_count;
                if word_index >= data.words.len() || suffix.is_empty() {
                    continue;
                }
                let text = &data.fold[data.words[word_index].start..data.words[word_index].end];
                if text == suffix {
                    return Some(TokenMatch {
                        kind: TokenMatchKind::Composite,
                        quality: 1.0,
                        start: data.words[start_word].start,
                        end: data.words[word_index].end,
                    });
                }
                if text.starts_with(suffix) {
                    return Some(TokenMatch {
                        kind: TokenMatchKind::Composite,
                        quality: 0.86,
                        start: data.words[start_word].start,
                        end: data.words[word_index].end,
                    });
                }
            }
        }
    }
    None
}

fn match_token_in_label(token: &QueryToken, data: &WordData) -> Option<TokenMatch> {
    if token.folded.is_empty() || data.empty {
        return None;
    }
    let token_text = token.folded.as_str();
    let substring = data.fold.find(token_text);
    let mut best: Option<TokenMatch> = None;
    if let Some(position) = substring {
        let mut prefix: Option<TokenMatch> = None;
        for word in &data.words {
            let text = &data.fold[word.start..word.end];
            if text == token_text {
                return Some(TokenMatch {
                    kind: TokenMatchKind::WordExact,
                    quality: 1.0,
                    start: word.start,
                    end: word.end,
                });
            }
            if prefix.is_none() && text.starts_with(token_text) {
                prefix = Some(TokenMatch {
                    kind: TokenMatchKind::WordPrefix,
                    quality: 0.9,
                    start: word.start,
                    end: word.end,
                });
            }
        }
        if let Some(prefix) = prefix {
            best = Some(prefix);
        }
        let matched = TokenMatch {
            kind: TokenMatchKind::Substring,
            quality: 0.65,
            start: position,
            end: position + token_text.len(),
        };
        best = pick_better(best, matched);
    }
    if token.char_count >= 2
        && let Some(matched) = match_initials(
            token_text,
            token.char_count,
            &data.initials,
            Some(&data.words),
        )
    {
        best = pick_better(best, matched);
    }
    if best.is_none()
        && let Some(matched) = match_composite_in_label(token, data)
    {
        best = Some(matched);
    }
    best
}

fn match_token_in_text(
    token: &str,
    token_char_count: usize,
    data: &WordData,
) -> Option<TokenMatch> {
    if token.is_empty() || data.empty {
        return None;
    }
    let mut best: Option<TokenMatch> = None;
    if token_char_count >= 2
        && let Some(matched) = match_initials(token, token_char_count, &data.initials, None)
    {
        let matched = TokenMatch {
            kind: TokenMatchKind::Initials,
            quality: matched.quality * 0.9,
            ..matched
        };
        best = pick_better(best, matched);
    }
    if let Some(position) = data.fold.find(token) {
        let at_start = position == 0;
        let at_boundary = at_start
            || data.fold[..position]
                .chars()
                .next_back()
                .is_some_and(is_separator);
        let quality = if at_start {
            0.85
        } else if at_boundary {
            0.8
        } else {
            0.55
        };
        let matched = TokenMatch {
            kind: TokenMatchKind::Substring,
            quality,
            start: position,
            end: position + token.len(),
        };
        best = pick_better(best, matched);
    }
    best
}

#[derive(Clone, Copy, Debug)]
struct MatchEval {
    class: MatchClass,
    score: f64,
    alias_exact: bool,
    alias_prefix: bool,
}

fn merge_eval(current: Option<MatchEval>, candidate: MatchEval) -> Option<MatchEval> {
    match current {
        None => Some(candidate),
        Some(mut existing) => {
            if candidate.class < existing.class {
                Some(candidate)
            } else if candidate.class == existing.class {
                existing.alias_exact |= candidate.alias_exact;
                existing.alias_prefix |= candidate.alias_prefix;
                if candidate.score > existing.score {
                    existing.score = candidate.score;
                }
                Some(existing)
            } else {
                Some(existing)
            }
        }
    }
}

fn tool_answer_score(record: &PreparedRootRecord, query: &RootQuery) -> Option<f64> {
    if !record.calculator || !query.tool_expression_like || query.trimmed_fold.is_empty() {
        return None;
    }
    if record
        .search_text_data
        .fold
        .contains(query.trimmed_fold.as_str())
    {
        Some(TOOL_ANSWER_SCORE)
    } else {
        None
    }
}

fn fzf_score_prepared(
    text: &PreparedText,
    query: &RootQuery,
    scratch: &mut FzfScratch,
) -> Option<f64> {
    if text.empty {
        return None;
    }
    fzf::score_prepared_text(&text.fzf, &query.pattern, query.pattern_ascii, scratch)
}

fn label_length_penalty(record: &PreparedRootRecord, query: &RootQuery) -> f64 {
    let extra = record
        .label_data
        .char_count
        .saturating_sub(query.trimmed_char_count + FREE_EXTRA_LABEL_CHARS) as f64;
    (extra * EXTRA_CHAR_PENALTY).min(MAX_EXTRA_CHAR_PENALTY)
}

fn typo_length_penalty(record: &PreparedRootRecord, query: &RootQuery) -> f64 {
    let extra = record
        .label_data
        .char_count
        .saturating_sub(query.trimmed_char_count) as f64;
    (extra * EXTRA_CHAR_PENALTY).min(MAX_EXTRA_CHAR_PENALTY)
}

/// A prefix match that leaves most of its first word unmatched is weaker
/// than one that nearly completes a short first word ("ob" -> "OBS Studio").
fn prefix_word_penalty(record: &PreparedRootRecord, query: &RootQuery) -> f64 {
    record
        .label_data
        .first_word_chars
        .saturating_sub(query.trimmed_char_count) as f64
        * 0.5
}

fn app_prefix_bonus(record: &PreparedRootRecord) -> f64 {
    if record.app { APP_PREFIX_BONUS } else { 0.0 }
}

/// People name apps by a later word ("excel", "chrome") or by leading initials
/// ("vs code"). When the whole query runs through consecutive label words like
/// that, an app match is as intentional as a label prefix.
fn app_later_word_score(
    record: &PreparedRootRecord,
    query: &RootQuery,
    matches: &[Option<TokenMatch>],
) -> Option<f64> {
    if !record.app {
        return None;
    }
    let mut previous_end: Option<usize> = None;
    let mut unmatched_chars = 0usize;
    for (matched, token) in matches.iter().zip(&query.tokens) {
        let matched = (*matched)?;
        match matched.kind {
            TokenMatchKind::WordExact => {}
            TokenMatchKind::WordPrefix => {
                unmatched_chars += record.label_data.fold[matched.start..matched.end]
                    .chars()
                    .count()
                    .saturating_sub(token.char_count);
            }
            TokenMatchKind::Initials if matched.start == 0 => {}
            _ => return None,
        }
        if let Some(end) = previous_end
            && !(end <= matched.start
                && record.label_data.fold[end..matched.start]
                    .chars()
                    .all(is_separator))
        {
            return None;
        }
        previous_end = Some(matched.end);
    }
    let start = matches.first().copied().flatten()?.start;
    let skipped_words = record
        .label_data
        .words
        .iter()
        .take_while(|word| word.start < start)
        .count();
    Some(
        query.label_anchor_score + APP_PREFIX_BONUS
            - label_length_penalty(record, query)
            - unmatched_chars as f64 * 0.5
            - skipped_words as f64 * APP_SKIPPED_WORD_PENALTY,
    )
}

fn strong_score(
    record: &PreparedRootRecord,
    query: &RootQuery,
    matches: &[Option<TokenMatch>],
) -> f64 {
    let token_count = matches.len().max(1) as f64;
    let mut quality_sum = 0.0;
    for matched in matches.iter().flatten() {
        quality_sum += matched.quality;
    }
    let mut score = STRONG_BASE_SCORE + STRONG_TOKEN_SCALE * (quality_sum / token_count);
    for pair in matches.windows(2) {
        if let (Some(previous), Some(next)) = (pair[0], pair[1])
            && previous.end <= next.start
        {
            score += STRONG_ORDER_BONUS;
            let gap = &record.label_data.fold[previous.end..next.start];
            if gap.chars().all(is_separator) {
                score += STRONG_ADJACENCY_BONUS;
            }
        }
    }
    let initials_only = matches.len() == 1
        && matches[0].is_some_and(|matched| {
            matched.kind == TokenMatchKind::Initials && matched.quality < 1.0
        });
    if !initials_only {
        score -= label_length_penalty(record, query);
    }
    score
}

fn secondary_token_score(
    record: &PreparedRootRecord,
    query: &RootQuery,
    label_matches: &[Option<TokenMatch>],
) -> Option<f64> {
    let token_count = query.tokens.len();
    if token_count == 0 {
        return None;
    }
    let mut total = 0.0;
    for (token, label_match) in query.tokens.iter().zip(label_matches.iter()) {
        let mut best = label_match.map(|matched| matched.quality).unwrap_or(0.0);
        if best < SUBLABEL_WEIGHT
            && !record.sublabel_data.empty
            && mask_allows(record.sublabel_data.mask, token.mask)
            && let Some(matched) =
                match_token_in_text(&token.folded, token.char_count, &record.sublabel_data)
        {
            let weighted = matched.quality * SUBLABEL_WEIGHT;
            if weighted > best {
                best = weighted;
            }
        }
        if best < SEARCH_TEXT_WEIGHT
            && !record.search_text_data.empty
            && record.search_text_data.char_count <= MAX_SECONDARY_TEXT_CHARS
            && mask_allows(record.search_text_data.mask, token.mask)
            && let Some(matched) =
                match_token_in_text(&token.folded, token.char_count, &record.search_text_data)
        {
            let weighted = matched.quality * SEARCH_TEXT_WEIGHT;
            if weighted > best {
                best = weighted;
            }
        }
        if best < ALIAS_SECONDARY_WEIGHT
            && let Some(alias_data) = record.alias_data.as_ref()
            && mask_allows(alias_data.mask, token.mask)
            && let Some(matched) = match_token_in_text(&token.folded, token.char_count, alias_data)
        {
            let weighted = matched.quality * ALIAS_SECONDARY_WEIGHT;
            if weighted > best {
                best = weighted;
            }
        }
        if best <= 0.0
            && record.search_text_data.char_count > MAX_SECONDARY_TEXT_CHARS
            && !record.search_text_data.empty
            && token.char_count >= LONG_NOTE_MIN_TOKEN_CHARS
            && mask_allows(record.search_text_data.mask, token.mask)
            && let Some(quality) = match_token_in_long_text(token, &record.search_text_data)
        {
            best = quality * LONG_NOTE_WEIGHT;
        }
        if best <= 0.0 {
            return None;
        }
        total += best;
    }
    Some((total / token_count as f64) * SECONDARY_SCORE_SCALE)
}

/// Bounded whole-word / word-prefix scan for long note bodies. Tokens must be
/// word-like (`alphanumeric`), begin at a word boundary, and identify a unique
/// word in the body; short substrings, letters inside a word and incidental
/// repeated mentions never match.
fn match_token_in_long_text(token: &QueryToken, data: &WordData) -> Option<f64> {
    if token.char_count < LONG_NOTE_MIN_TOKEN_CHARS
        || data.empty
        || token.folded.is_empty()
        || !token.chars.iter().all(|c| c.is_alphanumeric())
    {
        return None;
    }
    let fold = data.fold.as_str();
    let needle = token.folded.as_str();
    let mut found: Option<bool> = None;
    let mut search_from = 0usize;
    while search_from < fold.len() {
        let Some(offset) = fold[search_from..].find(needle) else {
            break;
        };
        let position = search_from + offset;
        let at_boundary = position == 0
            || fold[..position]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_alphanumeric());
        if at_boundary {
            if found.is_some() {
                return None;
            }
            let after = position + needle.len();
            let whole_word = after >= fold.len()
                || fold[after..]
                    .chars()
                    .next()
                    .is_none_or(|c| !c.is_alphanumeric());
            found = Some(whole_word);
            search_from = after;
        } else {
            search_from = position
                + fold[position..]
                    .chars()
                    .next()
                    .map(|c| c.len_utf8())
                    .unwrap_or(1);
        }
    }
    found.map(|whole_word| {
        if whole_word {
            LONG_NOTE_WORD_QUALITY
        } else {
            LONG_NOTE_PREFIX_QUALITY
        }
    })
}

fn evaluate_single_char(
    record: &PreparedRootRecord,
    query: &RootQuery,
    scratch: &mut RankingScratch,
) -> Option<MatchEval> {
    let _ = scratch;
    if let Some(score) = tool_answer_score(record, query) {
        return Some(MatchEval {
            class: MatchClass::Exact,
            score,
            alias_exact: false,
            alias_prefix: false,
        });
    }
    let units = &query.single_units;
    let q = query.trimmed_lower.as_str();
    let label_may = mask_allows(record.label_data.mask, query.required_mask);
    let mut eval: Option<MatchEval> = None;
    if !record.label.empty && label_may {
        let label_score = score_single_char_prepared(&record.label, units);
        if label_score > 0.0 {
            let class = if record.label_lower == q {
                MatchClass::Exact
            } else if record.label_lower.starts_with(q) {
                MatchClass::Prefix
            } else {
                MatchClass::Strong
            };
            let mut score = label_score;
            if score < SINGLE_CHAR_LABEL_DOMINATES {
                if !record.sublabel.empty
                    && mask_allows(record.sublabel_data.mask, query.required_mask)
                {
                    let candidate =
                        score_single_char_prepared(&record.sublabel, units) * SUBLABEL_WEIGHT;
                    if candidate > score {
                        score = candidate;
                    }
                }
                if !record.search_text.empty
                    && record.search_text_data.char_count <= MAX_SECONDARY_TEXT_CHARS
                    && mask_allows(record.search_text_data.mask, query.required_mask)
                {
                    let candidate =
                        score_single_char_prepared(&record.search_text, units) * SEARCH_TEXT_WEIGHT;
                    if candidate > score {
                        score = candidate;
                    }
                }
            }
            score -= label_length_penalty(record, query);
            if class == MatchClass::Prefix {
                score -= prefix_word_penalty(record, query);
            }
            eval = Some(MatchEval {
                class,
                score,
                alias_exact: false,
                alias_prefix: false,
            });
        }
    }
    if eval.is_none() {
        let mut best_secondary = 0.0f64;
        if !record.sublabel.empty && mask_allows(record.sublabel_data.mask, query.required_mask) {
            let candidate = score_single_char_prepared(&record.sublabel, units) * SUBLABEL_WEIGHT;
            if candidate > best_secondary {
                best_secondary = candidate;
            }
        }
        if !record.search_text.empty
            && record.search_text_data.char_count <= MAX_SECONDARY_TEXT_CHARS
            && mask_allows(record.search_text_data.mask, query.required_mask)
        {
            let candidate =
                score_single_char_prepared(&record.search_text, units) * SEARCH_TEXT_WEIGHT;
            if candidate > best_secondary {
                best_secondary = candidate;
            }
        }
        if best_secondary > 0.0 {
            eval = Some(MatchEval {
                class: MatchClass::Secondary,
                score: best_secondary,
                alias_exact: false,
                alias_prefix: false,
            });
        }
    }
    if let (Some(alias_lower), Some(alias_text)) =
        (record.alias_lower.as_deref(), record.alias_text.as_ref())
        && record
            .alias_data
            .as_ref()
            .is_none_or(|data| mask_allows(data.mask, query.required_mask))
    {
        let alias_score = score_single_char_prepared(alias_text, units);
        let candidate = if alias_lower == q {
            Some(MatchEval {
                class: MatchClass::Exact,
                score: alias_score,
                alias_exact: true,
                alias_prefix: false,
            })
        } else if alias_lower.starts_with(q) {
            let specificity = if record.alias_len > 0 {
                1.0 / record.alias_len as f64
            } else {
                0.0
            };
            Some(MatchEval {
                class: MatchClass::Prefix,
                score: alias_score * ALIAS_FIELD_WEIGHT + specificity,
                alias_exact: false,
                alias_prefix: true,
            })
        } else if alias_lower.contains(q) {
            Some(MatchEval {
                class: MatchClass::Secondary,
                score: alias_score * ALIAS_SECONDARY_WEIGHT,
                alias_exact: false,
                alias_prefix: false,
            })
        } else {
            None
        };
        if let Some(candidate) = candidate {
            eval = merge_eval(eval, candidate);
        }
    }
    eval
}

fn evaluate_multi(
    record: &PreparedRootRecord,
    query: &RootQuery,
    scratch: &mut RankingScratch,
) -> Option<MatchEval> {
    if let Some(score) = tool_answer_score(record, query) {
        return Some(MatchEval {
            class: MatchClass::Exact,
            score,
            alias_exact: false,
            alias_prefix: false,
        });
    }
    let q = query.trimmed_lower.as_str();
    let label_may = mask_allows(record.label_data.mask, query.required_mask);
    let mut eval: Option<MatchEval> = None;
    if !record.label.empty && label_may {
        let label_lower = record.label_lower.as_str();
        if label_lower == q {
            let score = query.label_anchor_score - label_length_penalty(record, query);
            eval = Some(MatchEval {
                class: MatchClass::Exact,
                score,
                alias_exact: false,
                alias_prefix: false,
            });
        } else if label_lower.starts_with(q) {
            let score = query.label_anchor_score
                - label_length_penalty(record, query)
                - prefix_word_penalty(record, query)
                + app_prefix_bonus(record);
            eval = Some(MatchEval {
                class: MatchClass::Prefix,
                score,
                alias_exact: false,
                alias_prefix: false,
            });
        }
    }
    if eval.is_none() {
        scratch.token_matches.clear();
        let has_label_tokens = !record.label.empty && !query.tokens.is_empty();
        if has_label_tokens {
            for token in &query.tokens {
                // Each token only needs its own mask; the full union mask above
                // is reserved for whole-label matching so a token that matched
                // the label stays visible to Secondary scoring when another
                // token comes from a secondary field.
                let matched = if mask_allows(record.label_data.mask, token.mask) {
                    match_token_in_label(token, &record.label_data)
                } else {
                    None
                };
                scratch.token_matches.push(matched);
            }
        } else {
            scratch.token_matches.resize(query.tokens.len(), None);
        }
        let all_label =
            has_label_tokens && label_may && scratch.token_matches.iter().all(Option::is_some);
        if all_label {
            let (class, score) = match app_later_word_score(record, query, &scratch.token_matches) {
                Some(score) => (MatchClass::Prefix, score),
                None => (
                    MatchClass::Strong,
                    strong_score(record, query, &scratch.token_matches),
                ),
            };
            eval = Some(MatchEval {
                class,
                score,
                alias_exact: false,
                alias_prefix: false,
            });
        } else {
            if !record.label.empty
                && label_may
                && let Some(score) = fzf_score_prepared(&record.label, query, &mut scratch.fzf)
            {
                eval = Some(MatchEval {
                    class: MatchClass::Fuzzy,
                    score: score - label_length_penalty(record, query),
                    alias_exact: false,
                    alias_prefix: false,
                });
            }
            if eval.is_none()
                && let Some(score) = secondary_token_score(record, query, &scratch.token_matches)
            {
                eval = Some(MatchEval {
                    class: MatchClass::Secondary,
                    score,
                    alias_exact: false,
                    alias_prefix: false,
                });
            }
        }
    }
    if let Some(alias_lower) = record.alias_lower.as_deref()
        && let Some(alias_text) = record.alias_text.as_ref()
        && record
            .alias_data
            .as_ref()
            .is_none_or(|data| mask_allows(data.mask, query.required_mask))
    {
        if alias_lower == q {
            let score = fzf_score_prepared(alias_text, query, &mut scratch.fzf).unwrap_or(0.0);
            eval = merge_eval(
                eval,
                MatchEval {
                    class: MatchClass::Exact,
                    score,
                    alias_exact: true,
                    alias_prefix: false,
                },
            );
        } else if alias_lower.starts_with(q) {
            let base = fzf_score_prepared(alias_text, query, &mut scratch.fzf).unwrap_or(0.0);
            let specificity = if record.alias_len > 0 {
                1.0 / record.alias_len as f64
            } else {
                0.0
            };
            eval = merge_eval(
                eval,
                MatchEval {
                    class: MatchClass::Prefix,
                    score: base * ALIAS_FIELD_WEIGHT + specificity,
                    alias_exact: false,
                    alias_prefix: true,
                },
            );
        }
    }
    eval
}

fn is_one_edit_typo<T: PartialEq>(token: &[T], word: &[T]) -> bool {
    if token == word {
        return false;
    }
    if token.len() == word.len() {
        let mut mismatches = 0usize;
        let mut first = None;
        let mut second = None;
        for index in 0..token.len() {
            if token[index] != word[index] {
                mismatches += 1;
                match mismatches {
                    1 => first = Some(index),
                    2 => second = Some(index),
                    _ => return false,
                }
            }
        }
        if mismatches == 1 {
            return true;
        }
        if mismatches == 2 {
            let first = first.unwrap();
            let second = second.unwrap();
            return second == first + 1
                && token[first] == word[second]
                && token[second] == word[first];
        }
        return false;
    }
    if token.len().abs_diff(word.len()) != 1 {
        return false;
    }
    let (shorter, longer) = if token.len() < word.len() {
        (token, word)
    } else {
        (word, token)
    };
    let mut short_index = 0usize;
    let mut long_index = 0usize;
    let mut skipped = false;
    while short_index < shorter.len() && long_index < longer.len() {
        if shorter[short_index] == longer[long_index] {
            short_index += 1;
            long_index += 1;
        } else if skipped {
            return false;
        } else {
            skipped = true;
            long_index += 1;
        }
    }
    true
}

fn typo_matches_word(token: &QueryToken, word: &str) -> bool {
    if token.ascii && word.is_ascii() {
        return is_one_edit_typo(token.folded.as_bytes(), word.as_bytes());
    }
    let word_chars: Vec<char> = word.chars().collect();
    is_one_edit_typo(&token.chars, &word_chars)
}

fn word_length_within_one(token: &QueryToken, word: &str) -> bool {
    let word_len = if token.ascii && word.is_ascii() {
        word.len()
    } else {
        word.chars().count()
    };
    token.char_count.abs_diff(word_len) <= 1
}

fn typo_match(record: &PreparedRootRecord, query: &RootQuery) -> Option<f64> {
    if !query.typo_pass_eligible || record.label_data.words.is_empty() {
        return None;
    }
    let single_token = query.tokens.len() == 1;
    let mut used_typo = false;
    for token in &query.tokens {
        if token.typo_eligible {
            // In the single-token case the caller only enters the typo pass
            // when no record matched the label normally, so skip that rescan.
            if !single_token && match_token_in_label(token, &record.label_data).is_some() {
                continue;
            }
            let mut found = false;
            for word in &record.label_data.words {
                let word_text = &record.label_data.fold[word.start..word.end];
                if word_length_within_one(token, word_text) && typo_matches_word(token, word_text) {
                    found = true;
                    break;
                }
            }
            if !found || used_typo {
                // One edit for the whole query, not one per token.
                return None;
            }
            used_typo = true;
        } else if match_token_in_label(token, &record.label_data).is_none() {
            return None;
        }
    }
    if used_typo {
        Some(TYPO_BASE_SCORE - typo_length_penalty(record, query))
    } else {
        None
    }
}

struct RootRanked {
    index: usize,
    score: f64,
    class: MatchClass,
    alias_exact: bool,
    alias_prefix: bool,
    script_tier: u8,
}

fn record_for_index<'a>(
    static_records: &'a [PreparedRootRecord],
    dynamic_records: &'a [PreparedRootRecord],
    index: usize,
) -> Option<&'a PreparedRootRecord> {
    if index < static_records.len() {
        static_records.get(index)
    } else {
        dynamic_records.get(index - static_records.len())
    }
}

fn root_entry(
    index: usize,
    record: &PreparedRootRecord,
    query: &RootQuery,
    frecency_bonuses: Option<&HashMap<&str, f64>>,
    scratch: &mut RankingScratch,
) -> Option<RootRanked> {
    // Exact normal-pass prefilter. The typo pass scans independently and does
    // not use this membership test because an edit can add a missing letter.
    if let Some(required) = query.required_mask
        && (required & !record.search_mask) != 0
    {
        return None;
    }
    let eval = if query.trimmed_empty {
        MatchEval {
            class: MatchClass::Prefix,
            score: 0.0,
            alias_exact: false,
            alias_prefix: false,
        }
    } else if query.single_char {
        evaluate_single_char(record, query, scratch)?
    } else {
        evaluate_multi(record, query, scratch)?
    };
    let mut score = eval.score;
    if let Some(bonuses) = frecency_bonuses
        && let Some(bonus) = bonuses.get(record.id.as_str())
    {
        score += *bonus;
    }
    if record.pinned {
        score += PIN_BONUS;
    }
    Some(RootRanked {
        index,
        score,
        class: eval.class,
        alias_exact: eval.alias_exact,
        alias_prefix: eval.alias_prefix,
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
    let mut has_label_quality = false;
    if query.trimmed_empty {
        for index in 0..total {
            if let Some(record) = record_for_index(static_records, dynamic_records, index)
                && let Some(entry) =
                    root_entry(index, record, &query, frecency_bonuses.as_ref(), scratch)
            {
                ranked.push(entry);
            }
        }
    } else {
        match candidates {
            Some(candidates) => {
                for &index in candidates {
                    if let Some(record) = record_for_index(static_records, dynamic_records, index)
                        && let Some(entry) =
                            root_entry(index, record, &query, frecency_bonuses.as_ref(), scratch)
                    {
                        if entry.class <= MatchClass::Fuzzy {
                            has_label_quality = true;
                        }
                        ranked.push(entry);
                    }
                }
            }
            None => {
                for index in 0..total {
                    if let Some(record) = record_for_index(static_records, dynamic_records, index)
                        && let Some(entry) =
                            root_entry(index, record, &query, frecency_bonuses.as_ref(), scratch)
                    {
                        if entry.class <= MatchClass::Fuzzy {
                            has_label_quality = true;
                        }
                        ranked.push(entry);
                    }
                }
            }
        }
    }

    if !query.trimmed_empty && !has_label_quality && query.typo_pass_eligible {
        let mut typo_entries: Vec<RootRanked> = Vec::new();
        {
            let mut consider_typo = |index: usize| {
                if index >= total {
                    return;
                }
                if ranked
                    .binary_search_by_key(&index, |entry: &RootRanked| entry.index)
                    .is_ok()
                {
                    return;
                }
                let Some(record) = record_for_index(static_records, dynamic_records, index) else {
                    return;
                };
                let Some(mut score) = typo_match(record, &query) else {
                    return;
                };
                if let Some(bonuses) = frecency_bonuses.as_ref()
                    && let Some(bonus) = bonuses.get(record.id.as_str())
                {
                    score += *bonus;
                }
                if record.pinned {
                    score += PIN_BONUS;
                }
                typo_entries.push(RootRanked {
                    index,
                    score,
                    class: MatchClass::Typo,
                    alias_exact: false,
                    alias_prefix: false,
                    script_tier: record.script_tier,
                });
            };
            match candidates {
                Some(candidates) => {
                    for &index in candidates.iter().take(MAX_TYPO_SCAN) {
                        consider_typo(index);
                    }
                }
                None => {
                    for index in 0..total.min(MAX_TYPO_SCAN) {
                        consider_typo(index);
                    }
                }
            }
        }
        ranked.extend(typo_entries);
    }

    // Exact deliberate aliases bind first; quality class next. Score (match
    // quality plus bounded frecency/pin) resolves the class before the script
    // preference, which remains a within-class tie-break.
    ranked.sort_by(|a, b| {
        if a.alias_exact != b.alias_exact {
            return if a.alias_exact {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        if a.class != b.class {
            return a.class.cmp(&b.class);
        }
        // A deliberate user alias wins ties within its class (typing `ca`
        // with alias `cat` beats an unrelated label that starts with `ca`).
        if a.alias_prefix != b.alias_prefix {
            return if a.alias_prefix {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        let score_order = compare_score_desc(a.score, b.score);
        if score_order != Ordering::Equal {
            return score_order;
        }
        if a.script_tier != b.script_tier {
            return a.script_tier.cmp(&b.script_tier);
        }
        a.index.cmp(&b.index)
    });

    ranked
        .into_iter()
        .map(|entry| RankedMatch {
            index: entry.index,
            score: entry.score,
            class: entry.class,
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
/// which can match `query` (for example the previous matches when
/// [`can_narrow_ranked_query`] is true).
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

/// True when ranking `next` over the previous result subset of `prev` is
/// guaranteed to equal a fresh full ranking.
///
/// Appending ASCII to a trimmed, single-token query preserves subsequence and
/// token matches, so previous results contain every next result. Queries with
/// any separator (spaces, hyphens, underscores, slashes) are rejected:
/// composites tokenize differently across separators and fzf patterns require
/// literal spaces, so a later query can add matches the previous one lacked.
/// Multi-token space queries therefore stay unnarrowed as before. A query with
/// a typo-eligible token can trigger the bounded typo pass over records outside
/// the previous subset, and crossing the long-note word threshold can introduce
/// a long-body word-prefix match, so both also conservatively disable narrowing.
pub fn can_narrow_ranked_query(prev: &str, next: &str) -> bool {
    if prev.is_empty() || !next.starts_with(prev) || next.len() <= prev.len() {
        return false;
    }
    if !prev.is_ascii() || !next.is_ascii() {
        return false;
    }
    if js_trim(prev) != prev || js_trim(next) != next {
        return false;
    }
    if js::utf16_len(prev) < 2 || js::utf16_len(next) < 2 {
        return false;
    }
    if prev.chars().any(is_query_separator) || next.chars().any(is_query_separator) {
        return false;
    }
    let lowered = js::js_to_lowercase(next);
    let typo_eligible = lowered.split(is_js_space_char).any(|token| {
        let count = token.chars().count();
        (4..=64).contains(&count) && token.chars().all(|c| c.is_alphabetic())
    });
    if typo_eligible {
        return false;
    }
    // Calculator tool answers require a non-alphabetic expression; entering
    // that mode can match a long search text the plain query never examined.
    let next_tool_expression_like = lowered.chars().any(|c| !c.is_alphabetic());
    let prev_tool_expression_like = prev.chars().any(|c| !c.is_alphabetic());
    if next_tool_expression_like && !prev_tool_expression_like {
        return false;
    }
    let prev_chars = prev.chars().count();
    let next_chars = next.chars().count();
    !(prev_chars < LONG_NOTE_MIN_TOKEN_CHARS && next_chars >= LONG_NOTE_MIN_TOKEN_CHARS)
}

/// Prepared query for classifying many file candidates while reusing the
/// normalized query pattern and matcher scratch storage.
pub struct FileClassifier {
    query: RootQuery,
    scratch: RankingScratch,
}

impl FileClassifier {
    pub fn new(query: &str) -> Self {
        Self {
            query: RootQuery::new(query),
            scratch: RankingScratch::default(),
        }
    }

    /// Classify a file candidate (basename + full path) using the same match
    /// classes and scoring scale as root ranking.
    pub fn classify(&mut self, name: &str, path: &str) -> Option<(MatchClass, f64)> {
        if self.query.trimmed_empty {
            return None;
        }
        let record = PreparedRootRecord::from_parts(
            "",
            name,
            None,
            if path.is_empty() { None } else { Some(path) },
            false,
            None,
            false,
        );
        let eval = if self.query.single_char {
            evaluate_single_char(&record, &self.query, &mut self.scratch)
        } else {
            evaluate_multi(&record, &self.query, &mut self.scratch)
        };
        if let Some(eval) = eval {
            return Some((eval.class, eval.score));
        }
        if self.query.typo_pass_eligible
            && let Some(score) = typo_match(&record, &self.query)
        {
            return Some((MatchClass::Typo, score));
        }
        None
    }
}

/// Classify a file candidate (basename + full path) using the same match
/// classes and scoring scale as root ranking.
pub fn classify_file(query: &str, name: &str, path: &str) -> Option<(MatchClass, f64)> {
    if js_trim(query).is_empty() {
        return None;
    }
    FileClassifier::new(query).classify(name, path)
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
    lower: String,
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
        let text = match search_text {
            Some(text) => text.to_owned(),
            None => {
                let sublabel = sublabel.unwrap_or("");
                let mut text = String::with_capacity(label.len() + 1 + sublabel.len());
                text.push_str(label);
                text.push(' ');
                text.push_str(sublabel);
                text
            }
        };
        let lower = js::js_to_lowercase(&text);
        Self {
            text: PreparedText::new(&text),
            lower,
        }
    }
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
            .map(|index| RankedMatch {
                index,
                score: 0.0,
                class: MatchClass::Exact,
            })
            .collect();
    }
    let match_query = MatchQuery::new(query);
    let query_lower = js::js_to_lowercase(js_trim(query));
    let classify = |text_lower: &str| -> MatchClass {
        if query_lower.is_empty() {
            MatchClass::Prefix
        } else if text_lower == query_lower {
            MatchClass::Exact
        } else if text_lower.starts_with(&query_lower) {
            MatchClass::Prefix
        } else if text_lower.contains(&query_lower) {
            MatchClass::Strong
        } else {
            MatchClass::Fuzzy
        }
    };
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
                    class: classify(&record.lower),
                });
            }
        } else if let Some(score) = fzf::score_prepared_text(
            &record.text.fzf,
            &match_query.pattern,
            match_query.pattern_ascii,
            scratch,
        ) {
            out.push(RankedMatch {
                index,
                score,
                class: classify(&record.lower),
            });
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
