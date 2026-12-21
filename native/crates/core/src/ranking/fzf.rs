//! Exact port of the fzf v0.5.2 matcher options used by Commandeer.
//!
//! Upstream: https://github.com/ajitid/fzf-for-js (fzf v0.5.2)
//! Copyright (c) 2021, Ajit
//! Licensed under BSD 3-Clause:
//!
//! Redistribution and use in source and binary forms, with or without
//! modification, are permitted provided that the following conditions are met:
//!
//! 1. Redistributions of source code must retain the above copyright notice,
//!    this list of conditions and the following disclaimer.
//!
//! 2. Redistributions in binary form must reproduce the above copyright notice,
//!    this list of conditions and the following disclaimer in the documentation
//!    and/or other materials provided with the distribution.
//!
//! 3. Neither the name of the copyright holder nor the names of its
//!    contributors may be used to endorse or promote products derived from
//!    this software without specific prior written permission.
//!
//! THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
//! AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
//! IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
//! ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE
//! LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR
//! CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
//! SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
//! INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
//! CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
//! ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
//! POSSIBILITY OF SUCH DAMAGE.

use super::js;
use super::normalized::normalize_rune;

const MAX_ASCII: u32 = 0x7F;
const CAPITAL_A_RUNE: u32 = b'A' as u32;
const CAPITAL_Z_RUNE: u32 = b'Z' as u32;
const SMALL_A_RUNE: u32 = b'a' as u32;
const SMALL_Z_RUNE: u32 = b'z' as u32;
const NUMERAL_ZERO_RUNE: u32 = b'0' as u32;
const NUMERAL_NINE_RUNE: u32 = b'9' as u32;

const SCORE_MATCH: i32 = 16;
const SCORE_GAP_START: i32 = -3;
const SCORE_GAP_EXTENTION: i32 = -1;
const BONUS_BOUNDARY: i32 = SCORE_MATCH / 2;
const BONUS_NON_WORD: i32 = SCORE_MATCH / 2;
const BONUS_CAMEL_123: i32 = BONUS_BOUNDARY + SCORE_GAP_EXTENTION;
const BONUS_CONSECUTIVE: i32 = -(SCORE_GAP_START + SCORE_GAP_EXTENTION);
const BONUS_FIRST_CHAR_MULTIPLIER: i32 = 2;

/// fzf's global slab size. When `input_runes * pattern_runes` exceeds this
/// cell count, fzf v0.5.2 falls back from v2 to v1.
const SLAB_16_LEN: usize = 100 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RawMatch {
    pub(crate) score: f64,
    pub(crate) positions: Vec<usize>,
    #[allow(dead_code)]
    pub(crate) start: i32,
    #[allow(dead_code)]
    pub(crate) end: i32,
}

fn char_class_of_ascii(rune: u32) -> u8 {
    if (SMALL_A_RUNE..=SMALL_Z_RUNE).contains(&rune) {
        1
    } else if (CAPITAL_A_RUNE..=CAPITAL_Z_RUNE).contains(&rune) {
        2
    } else if (NUMERAL_ZERO_RUNE..=NUMERAL_NINE_RUNE).contains(&rune) {
        4
    } else {
        0
    }
}

fn char_class_of_non_ascii(rune: u32) -> u8 {
    let Some(c) = char::from_u32(rune) else {
        // Lone UTF-16 surrogates behave like uncased, unclassified characters.
        return 0;
    };
    let mut single = String::new();
    single.push(c);
    if single.to_uppercase() != single {
        1
    } else if js::js_to_lowercase(&single) != single {
        2
    } else if js::is_js_number_char(c) {
        4
    } else if js::is_js_letter_char(c) {
        3
    } else {
        0
    }
}

fn char_class_of(rune: u32) -> u8 {
    if rune <= MAX_ASCII {
        char_class_of_ascii(rune)
    } else {
        char_class_of_non_ascii(rune)
    }
}

fn bonus_for(prev_class: u8, curr_class: u8) -> i32 {
    if prev_class == 0 && curr_class != 0 {
        BONUS_BOUNDARY
    } else if (prev_class == 1 && curr_class == 2) || (prev_class != 4 && curr_class == 4) {
        BONUS_CAMEL_123
    } else if curr_class == 0 {
        BONUS_NON_WORD
    } else {
        0
    }
}

fn is_ascii(runes: &[u32]) -> bool {
    runes.iter().all(|&rune| rune < 128)
}

fn try_skip(input: &[u32], char: u32, from: usize) -> Option<usize> {
    if from > input.len() {
        return None;
    }
    let rest = &input[from..];
    let mut idx = rest.iter().position(|&rune| rune == char);
    if idx == Some(0) {
        return Some(from);
    }
    if (SMALL_A_RUNE..=SMALL_Z_RUNE).contains(&char) {
        if let Some(found) = idx {
            if found > 0
                && let Some(upper) = rest[..found].iter().position(|&rune| rune == char - 32)
            {
                idx = Some(upper);
            }
        } else if let Some(upper) = rest.iter().position(|&rune| rune == char - 32) {
            idx = Some(upper);
        }
    }
    idx.map(|i| from + i)
}

fn ascii_fuzzy_index(input: &[u32], pattern: &[u32]) -> i32 {
    if !is_ascii(input) {
        return 0;
    }
    if !is_ascii(pattern) {
        return -1;
    }
    let mut first_idx = 0usize;
    let mut idx = 0usize;
    for (pidx, &pchar) in pattern.iter().enumerate() {
        match try_skip(input, pchar, idx) {
            Some(found) => {
                idx = found;
                if pidx == 0 && idx > 0 {
                    first_idx = idx - 1;
                }
                idx += 1;
            }
            None => return -1,
        }
    }
    first_idx as i32
}

fn lower_and_normalize(rune: u32) -> u32 {
    let lower = if (CAPITAL_A_RUNE..=CAPITAL_Z_RUNE).contains(&rune) {
        rune + 32
    } else if rune > MAX_ASCII {
        js::js_char_lower_first(rune)
    } else {
        rune
    };
    normalize_rune(lower)
}

/// Build the normalized fzf pattern runes for a query.
///
/// Mirrors `query.normalize()` followed by `buildPatternForBasicMatch` with
/// `casing: 'case-insensitive'` and `normalize: true`.
pub(crate) fn build_match_pattern(query: &str) -> Vec<u32> {
    let normalized = js::nfc(query);
    let lowered = js::js_to_lowercase(&normalized);
    js::utf16_units(&lowered)
        .into_iter()
        .map(normalize_rune)
        .collect()
}

fn input_runes(text: &str) -> Vec<u32> {
    let normalized = js::nfc(text);
    js::utf16_units(&normalized)
}

fn fuzzy_match_v2(input: &[u32], pattern: &[u32], with_pos: bool) -> Option<RawMatch> {
    let m = pattern.len();
    if m == 0 {
        return Some(RawMatch {
            score: 0.0,
            positions: Vec::new(),
            start: 0,
            end: 0,
        });
    }
    let n = input.len();
    if n.saturating_mul(m) > SLAB_16_LEN {
        return fuzzy_match_v1(input, pattern, with_pos);
    }
    let idx = ascii_fuzzy_index(input, pattern);
    if idx < 0 {
        return None;
    }
    let idx = idx as usize;

    let mut h0 = vec![0i16; n];
    let mut c0 = vec![0i16; n];
    let mut b = vec![0i16; n];
    let mut f = vec![0i32; m];
    let mut t = vec![0u32; n];

    let mut max_score: i32 = 0;
    let mut max_score_pos: usize = 0;
    let mut pidx: usize = 0;
    let mut last_idx: usize = 0;
    let pchar0 = pattern[0];
    let mut pchar = pattern[0];
    let mut prev_h0: i32 = 0;
    let mut prev_char_class: u8 = 0;
    let mut in_gap = false;

    for (off, &original_char) in input[idx..].iter().enumerate() {
        let pos = idx + off;
        let char_class = char_class_of(original_char);
        let mut ch = original_char;
        if char_class == 2 {
            if ch <= MAX_ASCII {
                ch += 32;
            } else {
                ch = js::js_char_lower_first(ch);
            }
        }
        ch = normalize_rune(ch);
        t[pos] = ch;

        let bonus = bonus_for(prev_char_class, char_class);
        b[pos] = bonus as i16;
        prev_char_class = char_class;

        if ch == pchar {
            if pidx < m {
                f[pidx] = pos as i32;
                pidx += 1;
                pchar = pattern[pidx.min(m - 1)];
            }
            last_idx = pos;
        }

        if ch == pchar0 {
            let score = SCORE_MATCH + bonus * BONUS_FIRST_CHAR_MULTIPLIER;
            h0[pos] = score as i16;
            c0[pos] = 1;
            if m == 1 && score > max_score {
                max_score = score;
                max_score_pos = pos;
                if bonus == BONUS_BOUNDARY {
                    break;
                }
            }
            in_gap = false;
        } else {
            let value = if in_gap {
                prev_h0 + SCORE_GAP_EXTENTION
            } else {
                prev_h0 + SCORE_GAP_START
            }
            .max(0);
            h0[pos] = value as i16;
            c0[pos] = 0;
            in_gap = true;
        }
        prev_h0 = h0[pos] as i32;
    }

    if pidx != m {
        return None;
    }

    if m == 1 {
        return Some(RawMatch {
            score: max_score as f64,
            positions: if with_pos {
                vec![max_score_pos]
            } else {
                Vec::new()
            },
            start: max_score_pos as i32,
            end: max_score_pos as i32 + 1,
        });
    }

    let f0 = f[0] as usize;
    let width = last_idx - f0 + 1;
    let mut h = vec![0i16; width * m];
    let mut c = vec![0i16; width * m];
    h[..width].copy_from_slice(&h0[f0..f0 + width]);
    c[..width].copy_from_slice(&c0[f0..f0 + width]);

    for pidx2 in 1..m {
        let mut in_gap2 = false;
        let pchar2 = pattern[pidx2];
        let row = pidx2 * width;
        let fpos = f[pidx2] as usize;
        let mut left_score: i32 = 0;
        for col in fpos..=last_idx {
            let col_idx = col - f0;
            let mut s1: i32 = 0;
            let s2: i32 = if in_gap2 {
                left_score + SCORE_GAP_EXTENTION
            } else {
                left_score + SCORE_GAP_START
            };
            let mut consecutive: i16 = 0;

            if pchar2 == t[col] {
                let diag_idx = (pidx2 - 1) * width + col_idx - 1;
                let mut s1_val = h[diag_idx] as i32 + SCORE_MATCH;
                let mut bonus_val = b[col] as i32;
                let mut consec = c[diag_idx] as i32 + 1;
                if bonus_val == BONUS_BOUNDARY {
                    consec = 1;
                } else if consec > 1 {
                    let b_idx = col as isize - consec as isize + 1;
                    let b_run = if b_idx >= 0 && (b_idx as usize) < n {
                        b[b_idx as usize] as i32
                    } else {
                        0
                    };
                    bonus_val = bonus_val.max(BONUS_CONSECUTIVE.max(b_run));
                }
                if s1_val + bonus_val < s2 {
                    s1_val += b[col] as i32;
                    consec = 0;
                } else {
                    s1_val += bonus_val;
                }
                s1 = s1_val;
                consecutive = consec as i16;
            }

            c[row + col_idx] = consecutive;
            in_gap2 = s1 < s2;
            let score = s1.max(s2).max(0);
            if pidx2 == m - 1 && score > max_score {
                max_score = score;
                max_score_pos = col;
            }
            let stored = score as i16;
            h[row + col_idx] = stored;
            left_score = stored as i32;
        }
    }

    let mut positions = Vec::new();
    let mut start_j = f0 as i32;
    if with_pos {
        let mut i = (m - 1) as isize;
        let mut j = max_score_pos as isize;
        let mut prefer_match = true;
        loop {
            let iu = i as usize;
            let ju = j as usize;
            let row_base = iu * width;
            let j0 = j - f0 as isize;
            if j0 < 0 || j0 as usize >= width {
                break;
            }
            let j0u = j0 as usize;
            let s = h[row_base + j0u] as i32;
            let mut s1 = 0i32;
            let mut s2 = 0i32;
            if i > 0 && j >= f[iu] as isize && j0u >= 1 {
                s1 = h[(iu - 1) * width + j0u - 1] as i32;
            }
            if j > f[iu] as isize && j0u >= 1 {
                s2 = h[row_base + j0u - 1] as i32;
            }
            if s > s1 && (s > s2 || (s == s2 && prefer_match)) {
                positions.push(ju);
                if i == 0 {
                    start_j = j as i32;
                    break;
                }
                i -= 1;
            }
            let cidx = row_base + j0u;
            let next_idx = row_base + width + j0u + 1;
            prefer_match = c[cidx] > 1 || (next_idx < c.len() && c[next_idx] > 0);
            j -= 1;
            if j < 0 {
                break;
            }
        }
        positions.sort_unstable();
    }

    Some(RawMatch {
        score: max_score as f64,
        positions,
        start: start_j,
        end: max_score_pos as i32 + 1,
    })
}

fn calculate_score(
    text: &[u32],
    pattern: &[u32],
    sidx: usize,
    eidx: usize,
    with_pos: bool,
) -> (f64, Vec<usize>) {
    let mut pidx = 0usize;
    let mut score = 0.0f64;
    let mut in_gap = false;
    let mut consecutive = 0i32;
    let mut first_bonus = 0i32;
    let mut positions = Vec::new();
    let mut prev_char_class = if sidx > 0 {
        char_class_of(text[sidx - 1])
    } else {
        0
    };

    for (idx, &original_rune) in text.iter().enumerate().take(eidx).skip(sidx) {
        let char_class = char_class_of(original_rune);
        let rune = lower_and_normalize(original_rune);
        if pidx < pattern.len() && rune == pattern[pidx] {
            if with_pos {
                positions.push(idx);
            }
            score += SCORE_MATCH as f64;
            let mut bonus = bonus_for(prev_char_class, char_class);
            if consecutive == 0 {
                first_bonus = bonus;
            } else {
                if bonus == BONUS_BOUNDARY {
                    first_bonus = bonus;
                }
                bonus = bonus.max(first_bonus).max(BONUS_CONSECUTIVE);
            }
            if pidx == 0 {
                score += (bonus * BONUS_FIRST_CHAR_MULTIPLIER) as f64;
            } else {
                score += bonus as f64;
            }
            in_gap = false;
            consecutive += 1;
            pidx += 1;
        } else {
            if in_gap {
                score += SCORE_GAP_EXTENTION as f64;
            } else {
                score += SCORE_GAP_START as f64;
            }
            in_gap = true;
            consecutive = 0;
            first_bonus = 0;
        }
        prev_char_class = char_class;
    }
    (score, positions)
}

fn fuzzy_match_v1(input: &[u32], pattern: &[u32], with_pos: bool) -> Option<RawMatch> {
    if pattern.is_empty() {
        return Some(RawMatch {
            score: 0.0,
            positions: Vec::new(),
            start: 0,
            end: 0,
        });
    }
    if ascii_fuzzy_index(input, pattern) < 0 {
        return None;
    }
    let len_pattern = pattern.len();
    let mut pidx = 0usize;
    let mut sidx: isize = -1;
    let mut eidx: isize = -1;
    for (index, &original_rune) in input.iter().enumerate() {
        let rune = lower_and_normalize(original_rune);
        let pchar = pattern[pidx];
        if rune == pchar {
            if sidx < 0 {
                sidx = index as isize;
            }
            pidx += 1;
            if pidx == len_pattern {
                eidx = index as isize + 1;
                break;
            }
        }
    }
    if sidx >= 0 && eidx >= 0 {
        pidx -= 1;
        let mut index = eidx - 1;
        while index >= sidx {
            let tidx = index as usize;
            // fzf v0.5.2 omits normalizeRune() in this backward pass; keep the
            // same behavior for the large-input v1 fallback.
            let lower = {
                let rune = input[tidx];
                if (CAPITAL_A_RUNE..=CAPITAL_Z_RUNE).contains(&rune) {
                    rune + 32
                } else if rune > MAX_ASCII {
                    js::js_char_lower_first(rune)
                } else {
                    rune
                }
            };
            let pchar = pattern[pidx];
            if lower == pchar {
                if pidx == 0 {
                    sidx = index;
                    break;
                }
                pidx -= 1;
            }
            index -= 1;
        }
        let (score, positions) =
            calculate_score(input, pattern, sidx as usize, eidx as usize, with_pos);
        return Some(RawMatch {
            score,
            positions,
            start: sidx as i32,
            end: eidx as i32,
        });
    }
    None
}

// Deliberate deviation: fzf v0.5.2 reuses one module-global, non-zeroed slab
// across calls. Its equal-score backtracking can read unwritten row-prefix
// cells left by earlier calls, making match *positions* history-dependent
// (scores and ordering are unaffected). This port uses freshly zeroed buffers
// per call, matching a fresh fzf isolate; every frozen golden case matches.
fn match_runes(input: &[u32], pattern: &[u32], with_pos: bool) -> Option<RawMatch> {
    if pattern.is_empty() {
        return Some(RawMatch {
            score: 0.0,
            positions: Vec::new(),
            start: 0,
            end: 0,
        });
    }
    if pattern.len() > input.len() {
        return None;
    }
    if input.len().saturating_mul(pattern.len()) > SLAB_16_LEN {
        fuzzy_match_v1(input, pattern, with_pos)
    } else {
        fuzzy_match_v2(input, pattern, with_pos)
    }
}

/// Run fzf for one text and a prebuilt pattern (query already normalized via
/// [`build_match_pattern`]). Text is NFC-normalized and split into UTF-16 code
/// units exactly like fzf's `strToRunes(selector(item).normalize())`.
pub(crate) fn match_text_with_pattern(text: &str, pattern: &[u32]) -> Option<RawMatch> {
    let input = input_runes(text);
    match_runes(&input, pattern, true)
}

/// Prepared normalized text for score-only matching across many queries.
#[derive(Clone, Debug)]
pub(crate) struct PreparedFzfText {
    pub(crate) runes: Vec<u32>,
    pub(crate) folded: Vec<u16>,
    pub(crate) classes: Vec<u8>,
    pub(crate) bonuses: Vec<i8>,
    pub(crate) ascii: bool,
}

impl PreparedFzfText {
    pub(crate) fn new(text: &str) -> Self {
        let normalized = js::nfc(text);
        let runes = js::utf16_units(&normalized);
        let mut folded = Vec::with_capacity(runes.len());
        let mut classes = Vec::with_capacity(runes.len());
        let mut bonuses = Vec::with_capacity(runes.len());
        let mut prev_class = 0u8;
        let mut ascii = true;
        for &rune in &runes {
            if rune >= 128 {
                ascii = false;
            }
            let class = char_class_of(rune);
            let mut ch = rune;
            if class == 2 {
                if ch <= MAX_ASCII {
                    ch += 32;
                } else {
                    ch = js::js_char_lower_first(ch);
                }
            }
            folded.push(normalize_rune(ch) as u16);
            bonuses.push(bonus_for(prev_class, class) as i8);
            classes.push(class);
            prev_class = class;
        }
        Self {
            runes,
            folded,
            classes,
            bonuses,
            ascii,
        }
    }
}

#[derive(Clone, Copy)]
struct RowMatch {
    col: u32,
    h: i16,
    c: i16,
    gap: bool,
}

#[derive(Default)]
pub(crate) struct FzfScratch {
    h0: Vec<i16>,
    c0: Vec<i16>,
    f: Vec<i32>,
    row_a: Vec<RowMatch>,
    row_b: Vec<RowMatch>,
    h_pos: Vec<i16>,
    c_pos: Vec<i16>,
}

/// State after `nonmatch_cols` non-matching columns following a match cell
/// with stored score `h` and gap flag `gap_after_match`. Returns the stored
/// score and gap flag at the last visited column.
fn evolve_gap(h: i32, gap_after_match: bool, nonmatch_cols: usize) -> (i32, bool) {
    if nonmatch_cols == 0 {
        return (h, gap_after_match);
    }
    if gap_after_match {
        let value = h.saturating_sub(nonmatch_cols as i32);
        return (value, value > 0);
    }
    let value = (h - 2 - nonmatch_cols as i32).max(0);
    (value, value > 0)
}

fn try_skip_prepared(input: &[u32], ch: u32, from: usize) -> Option<usize> {
    if from > input.len() {
        return None;
    }
    let upper = if (SMALL_A_RUNE..=SMALL_Z_RUNE).contains(&ch) {
        ch - 32
    } else {
        ch
    };
    for (offset, &rune) in input[from..].iter().enumerate() {
        if rune == ch || rune == upper {
            return Some(from + offset);
        }
    }
    None
}

fn ascii_fuzzy_index_prepared(
    input: &PreparedFzfText,
    pattern: &[u32],
    pattern_ascii: bool,
) -> i32 {
    if !input.ascii {
        return 0;
    }
    if !pattern_ascii {
        return -1;
    }
    let mut first_idx = 0usize;
    let mut idx = 0usize;
    for (pidx, &pchar) in pattern.iter().enumerate() {
        match try_skip_prepared(&input.runes, pchar, idx) {
            Some(found) => {
                idx = found;
                if pidx == 0 && idx > 0 {
                    first_idx = idx - 1;
                }
                idx += 1;
            }
            None => return -1,
        }
    }
    first_idx as i32
}

fn fuzzy_match_v2_prepared(
    input: &PreparedFzfText,
    pattern: &[u32],
    pattern_ascii: bool,
    scratch: &mut FzfScratch,
) -> Option<f64> {
    let m = pattern.len();
    if m == 0 {
        return Some(0.0);
    }
    let n = input.runes.len();
    if n.saturating_mul(m) > SLAB_16_LEN {
        return fuzzy_match_v1_prepared(input, pattern, pattern_ascii);
    }
    let idx = if input.ascii && pattern_ascii {
        // For ASCII text/pattern the first-character search and the greedy
        // f[] pass share the folded array; the greedy pass below validates
        // the rest of the subsequence.
        let first_char = pattern[0] as u16;
        let first = input.folded.iter().position(|&ch| ch == first_char)?;
        if first > 0 { first - 1 } else { 0 }
    } else {
        let idx = ascii_fuzzy_index_prepared(input, pattern, pattern_ascii);
        if idx < 0 {
            return None;
        }
        idx as usize
    };

    let f = &mut scratch.f;
    if f.len() < m {
        f.resize(m, 0);
    }
    let idx_bonus = if idx > 0 {
        bonus_for(0, input.classes[idx])
    } else {
        input.bonuses[idx] as i32
    };
    let pchar0 = pattern[0] as u16;
    let mut max_score: i32 = 0;
    if m == 1 {
        let mut prev_h0: i32 = 0;
        let mut in_gap = false;
        let mut matched = false;
        for (offset, &ch) in input.folded[idx..n].iter().enumerate() {
            let pos = idx + offset;
            let bonus = if pos == idx {
                idx_bonus
            } else {
                input.bonuses[pos] as i32
            };
            if ch == pchar0 {
                matched = true;
                let score = SCORE_MATCH + bonus * BONUS_FIRST_CHAR_MULTIPLIER;
                if score > max_score {
                    max_score = score;
                    if bonus == BONUS_BOUNDARY {
                        break;
                    }
                }
                in_gap = false;
                prev_h0 = score;
            } else {
                let value = if in_gap {
                    prev_h0 + SCORE_GAP_EXTENTION
                } else {
                    prev_h0 + SCORE_GAP_START
                }
                .max(0);
                in_gap = true;
                prev_h0 = value;
            }
        }
        if !matched {
            return None;
        }
        return Some(max_score as f64);
    }

    let mut pidx: usize = 0;
    let mut last_idx: usize = 0;
    let mut pchar = pattern[0] as u16;
    for (offset, &ch) in input.folded[idx..n].iter().enumerate() {
        let pos = idx + offset;
        if ch == pchar {
            if pidx < m {
                f[pidx] = pos as i32;
                pidx += 1;
                pchar = pattern[pidx.min(m - 1)] as u16;
            }
            last_idx = pos;
        }
    }
    if pidx != m {
        return None;
    }

    let f0 = f[0] as usize;
    let last_idx = if last_idx < f0 {
        f[m - 1] as usize
    } else {
        last_idx
    };
    let mut prev = &mut scratch.row_a;
    let mut next = &mut scratch.row_b;
    prev.clear();
    next.clear();

    // Row 0: every match of the first pattern rune in [f0, last_idx].
    for (pos, &ch) in input.folded[f0..=last_idx].iter().enumerate() {
        let col = f0 + pos;
        if ch == pchar0 {
            let bonus = if col == idx {
                idx_bonus
            } else {
                input.bonuses[col] as i32
            };
            let score = (SCORE_MATCH + bonus * BONUS_FIRST_CHAR_MULTIPLIER) as i16;
            prev.push(RowMatch {
                col: col as u32,
                h: score,
                c: 1,
                gap: false,
            });
        }
    }

    for pidx2 in 1..m {
        next.clear();
        let pchar2 = pattern[pidx2] as u16;
        let fpos = f[pidx2] as usize;
        let mut prev_cursor: isize = -1;
        let mut last_col: Option<usize> = None;
        let mut last_h: i32 = 0;
        let mut last_gap = false;
        for (offset, &ch) in input.folded[fpos..=last_idx].iter().enumerate() {
            let pos = fpos + offset;
            if ch != pchar2 {
                continue;
            }
            let diag_x = pos - 1;
            while (prev_cursor + 1) < prev.len() as isize
                && prev[(prev_cursor + 1) as usize].col as usize <= diag_x
            {
                prev_cursor += 1;
            }
            let (h_diag, c_diag) = if prev_cursor < 0 {
                (0i32, 0i16)
            } else {
                let matched = prev[prev_cursor as usize];
                if matched.col as usize == diag_x {
                    (matched.h as i32, matched.c)
                } else {
                    let (value, _) =
                        evolve_gap(matched.h as i32, matched.gap, diag_x - matched.col as usize);
                    (value, 0)
                }
            };
            let (left_score, in_gap) = match last_col {
                Some(previous_col) => evolve_gap(last_h, last_gap, pos - previous_col - 1),
                None => (0, false),
            };
            let s2 = if in_gap {
                left_score + SCORE_GAP_EXTENTION
            } else {
                left_score + SCORE_GAP_START
            };
            let mut s1_val = h_diag + SCORE_MATCH;
            let mut bonus_val = input.bonuses[pos] as i32;
            let mut consec = c_diag as i32 + 1;
            if bonus_val == BONUS_BOUNDARY {
                consec = 1;
            } else if consec > 1 {
                let b_idx = pos as isize - consec as isize + 1;
                let b_run = if b_idx < idx as isize {
                    0
                } else if b_idx as usize == idx {
                    idx_bonus
                } else if (b_idx as usize) < n {
                    input.bonuses[b_idx as usize] as i32
                } else {
                    0
                };
                bonus_val = bonus_val.max(BONUS_CONSECUTIVE.max(b_run));
            }
            if s1_val + bonus_val < s2 {
                s1_val += input.bonuses[pos] as i32;
                consec = 0;
            } else {
                s1_val += bonus_val;
            }
            let in_gap_after = s1_val < s2;
            let score = s1_val.max(s2).max(0);
            let stored = score as i16;
            if pidx2 == m - 1 && score > max_score {
                max_score = score;
            }
            next.push(RowMatch {
                col: pos as u32,
                h: stored,
                c: consec as i16,
                gap: in_gap_after,
            });
            last_col = Some(pos);
            last_h = stored as i32;
            last_gap = in_gap_after;
        }
        std::mem::swap(&mut prev, &mut next);
    }

    Some(max_score as f64)
}

fn calculate_score_prepared(
    input: &PreparedFzfText,
    pattern: &[u32],
    sidx: usize,
    eidx: usize,
) -> f64 {
    let mut pidx = 0usize;
    let mut score = 0.0f64;
    let mut in_gap = false;
    let mut consecutive = 0i32;
    let mut first_bonus = 0i32;
    let mut prev_char_class = if sidx > 0 { input.classes[sidx - 1] } else { 0 };

    for idx in sidx..eidx {
        let original_rune = input.runes[idx];
        let char_class = input.classes[idx];
        let rune = lower_and_normalize(original_rune);
        if pidx < pattern.len() && rune == pattern[pidx] {
            score += SCORE_MATCH as f64;
            let mut bonus = bonus_for(prev_char_class, char_class);
            if consecutive == 0 {
                first_bonus = bonus;
            } else {
                if bonus == BONUS_BOUNDARY {
                    first_bonus = bonus;
                }
                bonus = bonus.max(first_bonus).max(BONUS_CONSECUTIVE);
            }
            if pidx == 0 {
                score += (bonus * BONUS_FIRST_CHAR_MULTIPLIER) as f64;
            } else {
                score += bonus as f64;
            }
            in_gap = false;
            consecutive += 1;
            pidx += 1;
        } else {
            if in_gap {
                score += SCORE_GAP_EXTENTION as f64;
            } else {
                score += SCORE_GAP_START as f64;
            }
            in_gap = true;
            consecutive = 0;
            first_bonus = 0;
        }
        prev_char_class = char_class;
    }
    score
}

fn fuzzy_match_v1_prepared(
    input: &PreparedFzfText,
    pattern: &[u32],
    pattern_ascii: bool,
) -> Option<f64> {
    if pattern.is_empty() {
        return Some(0.0);
    }
    if ascii_fuzzy_index_prepared(input, pattern, pattern_ascii) < 0 {
        return None;
    }
    let len_pattern = pattern.len();
    let mut pidx = 0usize;
    let mut sidx: isize = -1;
    let mut eidx: isize = -1;
    for (index, &original_rune) in input.runes.iter().enumerate() {
        let rune = lower_and_normalize(original_rune);
        let pchar = pattern[pidx];
        if rune == pchar {
            if sidx < 0 {
                sidx = index as isize;
            }
            pidx += 1;
            if pidx == len_pattern {
                eidx = index as isize + 1;
                break;
            }
        }
    }
    if sidx >= 0 && eidx >= 0 {
        pidx -= 1;
        let mut index = eidx - 1;
        while index >= sidx {
            let tidx = index as usize;
            let rune = input.runes[tidx];
            let lower = if (CAPITAL_A_RUNE..=CAPITAL_Z_RUNE).contains(&rune) {
                rune + 32
            } else if rune > MAX_ASCII {
                js::js_char_lower_first(rune)
            } else {
                rune
            };
            let pchar = pattern[pidx];
            if lower == pchar {
                if pidx == 0 {
                    sidx = index;
                    break;
                }
                pidx -= 1;
            }
            index -= 1;
        }
        let score = calculate_score_prepared(input, pattern, sidx as usize, eidx as usize);
        return Some(score);
    }
    None
}

/// Score-only fzf match over a prepared text. Equivalent to
/// `match_text_with_pattern(text, pattern).map(|m| m.score)`.
pub(crate) fn score_prepared_text(
    input: &PreparedFzfText,
    pattern: &[u32],
    pattern_ascii: bool,
    scratch: &mut FzfScratch,
) -> Option<f64> {
    if pattern.is_empty() {
        return Some(0.0);
    }
    if pattern.len() > input.runes.len() {
        return None;
    }
    if input.runes.len().saturating_mul(pattern.len()) > SLAB_16_LEN {
        fuzzy_match_v1_prepared(input, pattern, pattern_ascii)
    } else {
        fuzzy_match_v2_prepared(input, pattern, pattern_ascii, scratch)
    }
}

fn fuzzy_match_v2_positions_prepared(
    input: &PreparedFzfText,
    pattern: &[u32],
    pattern_ascii: bool,
    scratch: &mut FzfScratch,
) -> Option<Vec<usize>> {
    let m = pattern.len();
    if m == 0 {
        return Some(Vec::new());
    }
    let n = input.runes.len();
    if n.saturating_mul(m) > SLAB_16_LEN {
        return fuzzy_match_v1_positions_prepared(input, pattern, pattern_ascii);
    }
    let idx = ascii_fuzzy_index_prepared(input, pattern, pattern_ascii);
    if idx < 0 {
        return None;
    }
    let idx = idx as usize;

    let h0 = &mut scratch.h0;
    if h0.len() < n {
        h0.resize(n, 0);
    }
    let c0 = &mut scratch.c0;
    if c0.len() < n {
        c0.resize(n, 0);
    }
    let f = &mut scratch.f;
    if f.len() < m {
        f.resize(m, 0);
    }
    let idx_bonus = if idx > 0 {
        bonus_for(0, input.classes[idx])
    } else {
        input.bonuses[idx] as i32
    };
    let mut max_score: i32 = 0;
    let mut max_score_pos: usize = 0;
    let mut pidx: usize = 0;
    let mut last_idx: usize = 0;
    let pchar0 = pattern[0] as u16;
    let mut pchar = pattern[0] as u16;
    let mut prev_h0: i32 = 0;
    let mut in_gap = false;

    for pos in idx..n {
        let ch = input.folded[pos];
        let bonus = if pos == idx {
            idx_bonus
        } else {
            input.bonuses[pos] as i32
        };
        if ch == pchar {
            if pidx < m {
                f[pidx] = pos as i32;
                pidx += 1;
                pchar = pattern[pidx.min(m - 1)] as u16;
            }
            last_idx = pos;
        }
        if ch == pchar0 {
            let score = SCORE_MATCH + bonus * BONUS_FIRST_CHAR_MULTIPLIER;
            h0[pos] = score as i16;
            c0[pos] = 1;
            if m == 1 && score > max_score {
                max_score = score;
                max_score_pos = pos;
                if bonus == BONUS_BOUNDARY {
                    break;
                }
            }
            in_gap = false;
        } else {
            let value = if in_gap {
                prev_h0 + SCORE_GAP_EXTENTION
            } else {
                prev_h0 + SCORE_GAP_START
            }
            .max(0);
            h0[pos] = value as i16;
            c0[pos] = 0;
            in_gap = true;
        }
        prev_h0 = h0[pos] as i32;
    }
    if pidx != m {
        return None;
    }
    if m == 1 {
        return Some(vec![max_score_pos]);
    }

    let f0 = f[0] as usize;
    let width = last_idx - f0 + 1;
    let len = width * m;
    let h = &mut scratch.h_pos;
    h.clear();
    h.resize(len, 0);
    let c = &mut scratch.c_pos;
    c.clear();
    c.resize(len, 0);
    h[..width].copy_from_slice(&h0[f0..f0 + width]);
    c[..width].copy_from_slice(&c0[f0..f0 + width]);
    for pidx2 in 1..m {
        let mut in_gap2 = false;
        let pchar2 = pattern[pidx2] as u16;
        let row = pidx2 * width;
        let fpos = f[pidx2] as usize;
        let mut left_score: i32 = 0;
        for col in fpos..=last_idx {
            let col_idx = col - f0;
            let mut s1: i32 = 0;
            let s2 = if in_gap2 {
                left_score + SCORE_GAP_EXTENTION
            } else {
                left_score + SCORE_GAP_START
            };
            let mut consecutive: i16 = 0;
            if pchar2 == input.folded[col] {
                let diag_idx = (pidx2 - 1) * width + col_idx - 1;
                let mut s1_val = h[diag_idx] as i32 + SCORE_MATCH;
                let mut bonus_val = input.bonuses[col] as i32;
                let mut consec = c[diag_idx] as i32 + 1;
                if bonus_val == BONUS_BOUNDARY {
                    consec = 1;
                } else if consec > 1 {
                    let b_idx = col as isize - consec as isize + 1;
                    let b_run = if b_idx < idx as isize {
                        0
                    } else if b_idx as usize == idx {
                        idx_bonus
                    } else if (b_idx as usize) < n {
                        input.bonuses[b_idx as usize] as i32
                    } else {
                        0
                    };
                    bonus_val = bonus_val.max(BONUS_CONSECUTIVE.max(b_run));
                }
                if s1_val + bonus_val < s2 {
                    s1_val += input.bonuses[col] as i32;
                    consec = 0;
                } else {
                    s1_val += bonus_val;
                }
                s1 = s1_val;
                consecutive = consec as i16;
            }
            c[row + col_idx] = consecutive;
            in_gap2 = s1 < s2;
            let score = s1.max(s2).max(0);
            if pidx2 == m - 1 && score > max_score {
                max_score = score;
                max_score_pos = col;
            }
            let stored = score as i16;
            h[row + col_idx] = stored;
            left_score = stored as i32;
        }
    }

    let mut positions = Vec::new();
    let mut i = (m - 1) as isize;
    let mut j = max_score_pos as isize;
    let mut prefer_match = true;
    loop {
        let iu = i as usize;
        let ju = j as usize;
        let row_base = iu * width;
        let j0 = j - f0 as isize;
        if i < 0 || j0 < 0 || j0 as usize >= width {
            break;
        }
        let j0u = j0 as usize;
        let s = h[row_base + j0u] as i32;
        let mut s1 = 0i32;
        let mut s2 = 0i32;
        if i > 0 && j >= f[iu] as isize && j0u >= 1 {
            s1 = h[(iu - 1) * width + j0u - 1] as i32;
        }
        if j > f[iu] as isize && j0u >= 1 {
            s2 = h[row_base + j0u - 1] as i32;
        }
        if s > s1 && (s > s2 || (s == s2 && prefer_match)) {
            positions.push(ju);
            if i == 0 {
                break;
            }
            i -= 1;
        }
        let cidx = row_base + j0u;
        let next_idx = row_base + width + j0u + 1;
        prefer_match = c[cidx] > 1 || (next_idx < c.len() && c[next_idx] > 0);
        j -= 1;
        if j < 0 {
            break;
        }
    }
    positions.sort_unstable();
    Some(positions)
}

fn fuzzy_match_v1_positions_prepared(
    input: &PreparedFzfText,
    pattern: &[u32],
    pattern_ascii: bool,
) -> Option<Vec<usize>> {
    if pattern.is_empty() {
        return Some(Vec::new());
    }
    if ascii_fuzzy_index_prepared(input, pattern, pattern_ascii) < 0 {
        return None;
    }
    let len_pattern = pattern.len();
    let mut pidx = 0usize;
    let mut sidx: isize = -1;
    let mut eidx: isize = -1;
    for (index, &original_rune) in input.runes.iter().enumerate() {
        let rune = lower_and_normalize(original_rune);
        let pchar = pattern[pidx];
        if rune == pchar {
            if sidx < 0 {
                sidx = index as isize;
            }
            pidx += 1;
            if pidx == len_pattern {
                eidx = index as isize + 1;
                break;
            }
        }
    }
    if sidx < 0 || eidx < 0 {
        return None;
    }
    pidx -= 1;
    let mut index = eidx - 1;
    while index >= sidx {
        let tidx = index as usize;
        let rune = input.runes[tidx];
        let lower = if (CAPITAL_A_RUNE..=CAPITAL_Z_RUNE).contains(&rune) {
            rune + 32
        } else if rune > MAX_ASCII {
            js::js_char_lower_first(rune)
        } else {
            rune
        };
        let pchar = pattern[pidx];
        if lower == pchar {
            if pidx == 0 {
                sidx = index;
                break;
            }
            pidx -= 1;
        }
        index -= 1;
    }
    let mut positions = Vec::new();
    let mut pidx = 0usize;
    for (idx, &original_rune) in input
        .runes
        .iter()
        .enumerate()
        .take(eidx as usize)
        .skip(sidx as usize)
    {
        let rune = lower_and_normalize(original_rune);
        if pidx < pattern.len() && rune == pattern[pidx] {
            positions.push(idx);
            pidx += 1;
        }
    }
    Some(positions)
}

/// Position-returning prepared fzf match, equivalent to
/// `match_text_with_pattern(text, pattern).map(|m| m.positions)`.
pub(crate) fn positions_prepared_text(
    input: &PreparedFzfText,
    pattern: &[u32],
    pattern_ascii: bool,
    scratch: &mut FzfScratch,
) -> Option<Vec<usize>> {
    if pattern.is_empty() {
        return Some(Vec::new());
    }
    if pattern.len() > input.runes.len() {
        return None;
    }
    if input.runes.len().saturating_mul(pattern.len()) > SLAB_16_LEN {
        fuzzy_match_v1_positions_prepared(input, pattern, pattern_ascii)
    } else {
        fuzzy_match_v2_positions_prepared(input, pattern, pattern_ascii, scratch)
    }
}

/// Run fzf for one text/query pair with the reference defaults
/// (`casing: 'case-insensitive'`, `normalize: true`, `fuzzy: 'v2'`).
pub(crate) fn match_text(text: &str, query: &str) -> Option<RawMatch> {
    if query.is_empty() {
        return Some(RawMatch {
            score: 0.0,
            positions: Vec::new(),
            start: -1,
            end: -1,
        });
    }
    let pattern = build_match_pattern(query);
    match_text_with_pattern(text, &pattern)
}
