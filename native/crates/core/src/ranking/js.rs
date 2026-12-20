//! JavaScript-compatible string and math helpers for the ranking port.
//!
//! The reference implementation runs in a JavaScript engine. Its string
//! operations use UTF-16 code units, ECMAScript whitespace trimming, Unicode
//! `String.prototype.normalize()` (NFC), and full default case conversion
//! (including the Greek final-sigma rule). The matcher and highlight helpers
//! preserve those details so Unicode rankings, positions and aliases match the
//! TypeScript reference.

use unicode_general_category::{GeneralCategory, get_general_category};
use unicode_normalization::UnicodeNormalization;

pub(crate) fn nfc(text: &str) -> String {
    if text.is_ascii() {
        return text.to_owned();
    }
    text.nfc().collect()
}

/// ECMAScript `WhiteSpace` and `LineTerminator` code points used by
/// `String.prototype.trim()`. This differs from Rust's `char::is_whitespace`:
/// U+FEFF is whitespace in JavaScript while U+0085 is not.
pub fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'
            | '\u{000A}'
            | '\u{000B}'
            | '\u{000C}'
            | '\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
            | '\u{FEFF}'
    ) || ('\u{2000}'..='\u{200A}').contains(&c)
}

pub fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

pub fn js_trim_start(text: &str) -> &str {
    text.trim_start_matches(is_js_whitespace)
}

fn is_cased(c: char) -> bool {
    c.is_lowercase()
        || c.is_uppercase()
        || get_general_category(c) == GeneralCategory::TitlecaseLetter
}

fn is_case_ignorable(c: char) -> bool {
    // Unicode Case_Ignorable includes Mn/Me/Cf/Lm/Sk plus the Word_Break
    // MidLetter/MidNumLet/Single_Quote punctuation set.
    matches!(
        get_general_category(c),
        GeneralCategory::NonspacingMark
            | GeneralCategory::EnclosingMark
            | GeneralCategory::Format
            | GeneralCategory::ModifierLetter
            | GeneralCategory::ModifierSymbol
    ) || matches!(
        c,
        '\u{0027}'
            | '\u{00B7}'
            | '\u{05F4}'
            | '\u{2018}'
            | '\u{2019}'
            | '\u{2024}'
            | '\u{2027}'
            | '\u{FE13}'
            | '\u{FE55}'
            | '\u{FF07}'
            | '\u{FF1A}'
            | '\u{FF1B}'
    )
}

fn is_final_sigma(chars: &[char], index: usize) -> bool {
    let mut preceding_cased = false;
    let mut i = index;
    while i > 0 {
        i -= 1;
        let c = chars[i];
        if is_case_ignorable(c) {
            continue;
        }
        preceding_cased = is_cased(c);
        break;
    }
    if !preceding_cased {
        return false;
    }

    let mut j = index + 1;
    while j < chars.len() {
        let c = chars[j];
        if is_case_ignorable(c) {
            j += 1;
            continue;
        }
        if is_cased(c) {
            return false;
        }
        break;
    }
    true
}

/// JavaScript `String.prototype.toLowerCase()` for valid Unicode strings.
pub(crate) fn js_to_lowercase(text: &str) -> String {
    if !text.contains('\u{03A3}') {
        let mut out = String::with_capacity(text.len());
        for c in text.chars() {
            out.extend(c.to_lowercase());
        }
        return out;
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    for (index, &c) in chars.iter().enumerate() {
        if c == '\u{03A3}' && is_final_sigma(&chars, index) {
            out.push('\u{03C2}');
        } else {
            out.extend(c.to_lowercase());
        }
    }
    out
}

/// JavaScript `.toLowerCase().codePointAt(0)` for a single code point or lone
/// UTF-16 surrogate. Rust strings cannot contain lone surrogates, but fzf's
/// UTF-16 rune arrays can (an emoji is two surrogate code units).
pub(crate) fn js_char_lower_first(rune: u32) -> u32 {
    match char::from_u32(rune) {
        Some(c) => c.to_lowercase().next().map(|c| c as u32).unwrap_or(rune),
        None => rune,
    }
}

pub(crate) fn utf16_units(text: &str) -> Vec<u32> {
    text.encode_utf16().map(u32::from).collect()
}

pub(crate) fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

pub(crate) fn is_js_number_char(c: char) -> bool {
    matches!(
        get_general_category(c),
        GeneralCategory::DecimalNumber
            | GeneralCategory::LetterNumber
            | GeneralCategory::OtherNumber
    )
}

pub(crate) fn is_js_letter_char(c: char) -> bool {
    matches!(
        get_general_category(c),
        GeneralCategory::UppercaseLetter
            | GeneralCategory::LowercaseLetter
            | GeneralCategory::TitlecaseLetter
            | GeneralCategory::ModifierLetter
            | GeneralCategory::OtherLetter
    )
}

/// JavaScript `Math.round()` (ties round toward +infinity, negative results
/// in the interval [-0.5, 0) become -0).
pub(crate) fn js_round(x: f64) -> f64 {
    if x.is_nan() || x.is_infinite() || x == 0.0 {
        return x;
    }
    let floor = x.floor();
    let rounded = if x - floor >= 0.5 { floor + 1.0 } else { floor };
    if rounded == 0.0 && x < 0.0 {
        -0.0
    } else {
        rounded
    }
}

pub(crate) fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    if a == 0.0 && b == 0.0 {
        return if a.is_sign_positive() || b.is_sign_positive() {
            0.0
        } else {
            -0.0
        };
    }
    if a > b { a } else { b }
}

pub(crate) fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    if a == 0.0 && b == 0.0 {
        return if a.is_sign_negative() || b.is_sign_negative() {
            -0.0
        } else {
            0.0
        };
    }
    if a < b { a } else { b }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_javascript_trim_whitespace_set() {
        assert_eq!(js_trim("\u{FEFF}  hi \u{3000}\u{2028}"), "hi");
        // U+0085 is not ECMAScript whitespace.
        assert_eq!(js_trim("\u{0085}hi"), "\u{0085}hi");
    }

    #[test]
    fn lowercases_with_final_sigma_context() {
        assert_eq!(js_to_lowercase("ΟΣ"), "ος");
        assert_eq!(js_to_lowercase("ΣΟΣ"), "σος");
        assert_eq!(js_to_lowercase("İ"), "i\u{307}");
        assert_eq!(js_to_lowercase("ẞ"), "ß");
    }

    #[test]
    fn utf16_indices_account_for_surrogate_pairs() {
        assert_eq!(utf16_len("😀 Test"), 7);
        assert_eq!(utf16_units("😀"), vec![0xD83D, 0xDE00]);
    }

    #[test]
    fn round_matches_javascript_ties_and_negative_zero() {
        assert_eq!(js_round(2.5), 3.0);
        assert_eq!(js_round(-1.5), -1.0);
        assert!(js_round(-0.5) == 0.0 && js_round(-0.5).is_sign_negative());
        assert!(js_round(-0.4) == 0.0 && js_round(-0.4).is_sign_negative());
        assert!(js_max(1.0, js_round(-0.5)) == 1.0);
    }
}
