//! JavaScript-compatible number and string formatting helpers.
//!
//! The reference calculator and time-zone logic formats numbers with
//! `String(number)` and `Intl.NumberFormat('en-US', ...)`, and builds Google
//! search URLs with `encodeURIComponent`. These helpers reproduce the
//! observable output without embedding a JavaScript runtime.

/// ECMAScript `WhiteSpace` and `LineTerminator` code points used by
/// `String.prototype.trim()`, `/\s/` and `/\s+/`. U+FEFF is whitespace in
/// JavaScript while U+0085 is not.
pub(crate) fn is_js_whitespace(c: char) -> bool {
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

/// ECMAScript `String.prototype.trim()`.
pub(crate) fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

/// `Math.round` (ties toward +infinity, preserving negative zero).
pub fn js_round(value: f64) -> f64 {
    if !value.is_finite() || value == 0.0 {
        return value;
    }
    if value.fract() == 0.0 {
        return value;
    }
    if value > 0.0 && value < 0.5 {
        return 0.0;
    }
    if value < 0.0 && value > -0.5 {
        return -0.0;
    }
    if value == 0.5 {
        return 1.0;
    }
    if value == -0.5 {
        return -0.0;
    }
    let rounded = (value + 0.5).floor();
    if rounded == 0.0 && value < 0.0 {
        -0.0
    } else {
        rounded
    }
}

/// Shortest round-trip decimal digits of a positive finite non-zero `f64`, plus
/// the base-10 exponent of the first digit. Mirrors ECMAScript
/// `Number::toString`: choose the fewest significant digits that parse back to
/// the same double, and on an exact decimal tie choose the even last digit.
fn shortest_digits(value: f64) -> (String, i32) {
    // The exact decimal expansion of an f64 terminates within 1074 fractional
    // digits (the smallest subnormal); 1100 is enough for every finite value.
    let exact = format!("{:.1100}", value);
    let (int_part, frac_part) = exact
        .split_once('.')
        .expect("fixed formatting always includes a decimal point");
    let mut digits: Vec<u8> = int_part.bytes().chain(frac_part.bytes()).collect();
    let mut point_pos = int_part.len() as i32;
    while digits.last() == Some(&b'0') {
        digits.pop();
    }
    let leading = digits.iter().take_while(|&&digit| digit == b'0').count();
    if leading > 0 {
        digits.drain(..leading);
        point_pos -= leading as i32;
    }
    // `n` is the position of the decimal point relative to the first digit:
    // 10^(n-1) <= value < 10^n.
    let n = point_pos;

    for k in 1..=digits.len() {
        let mut rounded = digits[..k].to_vec();
        let round_up = if k < digits.len() {
            let next = digits[k];
            if next > b'5' {
                true
            } else if next < b'5' {
                false
            } else if digits[k + 1..].iter().any(|&digit| digit != b'0') {
                true
            } else {
                rounded[k - 1] % 2 == 1
            }
        } else {
            false
        };
        let mut overflow = false;
        if round_up {
            let mut carry = true;
            for digit in rounded.iter_mut().rev() {
                if !carry {
                    break;
                }
                if *digit == b'9' {
                    *digit = b'0';
                } else {
                    *digit += 1;
                    carry = false;
                }
            }
            overflow = carry;
        }
        let candidate_n = if overflow {
            rounded = vec![b'0'; k];
            rounded[0] = b'1';
            n + 1
        } else {
            n
        };
        let digit_string = String::from_utf8(rounded).expect("ASCII digits");
        let candidate = format!("{digit_string}e{}", candidate_n - k as i32);
        if let Ok(parsed) = candidate.parse::<f64>()
            && parsed.to_bits() == value.to_bits()
        {
            let trimmed = digit_string.trim_end_matches('0');
            let digits = if trimmed.is_empty() {
                digit_string
            } else {
                trimmed.to_owned()
            };
            return (digits, candidate_n - 1);
        }
    }
    // Every finite f64 round-trips within 17 significant digits.
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific
        .split_once('e')
        .expect("LowerExp always includes an exponent");
    let exponent: i32 = exponent.parse().expect("valid LowerExp exponent");
    let mut digits: String = mantissa.chars().filter(|ch| *ch != '.').collect();
    while digits.len() > 1 && digits.ends_with('0') {
        digits.pop();
    }
    (digits, exponent)
}

/// ECMAScript `Number::toString` for finite and non-finite doubles.
pub fn js_number_to_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value == 0.0 {
        return "0".to_owned();
    }
    if value.is_infinite() {
        return if value.is_sign_negative() {
            "-Infinity".to_owned()
        } else {
            "Infinity".to_owned()
        };
    }

    let sign = if value.is_sign_negative() { "-" } else { "" };
    let (digits, exponent) = shortest_digits(value.abs());
    let k = digits.len() as i32;
    let n = exponent + 1;

    let body = if k <= n && n <= 21 {
        let mut out = digits;
        out.extend(std::iter::repeat_n('0', (n - k) as usize));
        out
    } else if 0 < n && n <= 21 {
        let split = n as usize;
        format!("{}.{}", &digits[..split], &digits[split..])
    } else if -6 < n && n <= 0 {
        let zeros = (-n) as usize;
        format!("0.{}{}", "0".repeat(zeros), digits)
    } else {
        let exp = n - 1;
        let exp_sign = if exp >= 0 { "+" } else { "-" };
        let exp_abs = exp.unsigned_abs();
        if k == 1 {
            format!("{digits}e{exp_sign}{exp_abs}")
        } else {
            format!("{}.{}e{exp_sign}{exp_abs}", &digits[..1], &digits[1..])
        }
    };
    format!("{sign}{body}")
}

/// Reference `formatNumber`: round to six decimal places, then `String(...)`.
pub fn format_number(value: f64) -> String {
    let rounded = js_round(value * 1_000_000.0) / 1_000_000.0;
    js_number_to_string(rounded)
}

/// Round a non-negative finite decimal represented by `digits * 10^(exp-k+1)`
/// to `fraction_digits` fractional places using half-away-from-zero rounding.
/// Returns the scaled integer digits (no decimal point).
fn scaled_rounded_digits(value: f64, fraction_digits: usize) -> String {
    if value == 0.0 {
        return "0".to_owned();
    }
    let (digits, exponent) = shortest_digits(value);
    let k = digits.len() as i32;
    let n = exponent + 1;
    let shift = n - k + fraction_digits as i32;

    if shift >= 0 {
        let mut out = digits;
        out.extend(std::iter::repeat_n('0', shift as usize));
        return out;
    }

    let drop = (-shift) as usize;
    let k = k as usize;
    if drop > k {
        return "0".to_owned();
    }
    if drop == k {
        return if digits.as_bytes()[0] >= b'5' {
            "1".to_owned()
        } else {
            "0".to_owned()
        };
    }

    let keep_len = k - drop;
    let next = digits.as_bytes()[keep_len];
    let mut kept: Vec<u8> = digits.as_bytes()[..keep_len].to_vec();
    if next >= b'5' {
        let mut index = kept.len();
        loop {
            if index == 0 {
                kept.insert(0, b'1');
                break;
            }
            index -= 1;
            if kept[index] == b'9' {
                kept[index] = b'0';
            } else {
                kept[index] += 1;
                break;
            }
        }
    }
    while kept.len() > 1 && kept[0] == b'0' {
        kept.remove(0);
    }
    String::from_utf8(kept).expect("ASCII digits")
}

/// `Intl.NumberFormat('en-US', {minimumFractionDigits: digits,
/// maximumFractionDigits: digits})`.
pub fn format_fixed_en_us(value: f64, fraction_digits: usize) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value.is_sign_negative() {
            "-∞".to_owned()
        } else {
            "∞".to_owned()
        };
    }
    let negative = value.is_sign_negative();
    let abs = value.abs();
    let scaled = scaled_rounded_digits(abs, fraction_digits);
    let mut digits = if scaled.len() <= fraction_digits {
        let mut padded = String::new();
        padded.extend(std::iter::repeat_n('0', fraction_digits + 1 - scaled.len()));
        padded.push_str(&scaled);
        padded
    } else {
        scaled
    };

    let split = digits.len() - fraction_digits;
    let fractional = digits.split_off(split);
    let integer = digits;

    let mut grouped = String::new();
    let first_group = integer.len() % 3;
    let mut index = 0;
    if first_group != 0 {
        grouped.push_str(&integer[..first_group]);
        index = first_group;
    }
    while index < integer.len() {
        if !grouped.is_empty() {
            grouped.push(',');
        }
        grouped.push_str(&integer[index..index + 3]);
        index += 3;
    }
    let sign = if negative { "-" } else { "" };
    if fraction_digits == 0 {
        format!("{sign}{grouped}")
    } else {
        format!("{sign}{grouped}.{fractional}")
    }
}

/// Reference `formatMoney`: two decimals normally, six for sub-cent values.
pub fn format_money(value: f64) -> String {
    let abs = value.abs();
    let digits = if abs != 0.0 && abs < 0.01 { 6 } else { 2 };
    format_fixed_en_us(value, digits)
}

/// ECMAScript `encodeURIComponent` for valid UTF-8 strings.
pub fn encode_uri_component(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &byte in input.as_bytes() {
        let keep = byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            );
        if keep {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_number_to_string_matches_reference_probes() {
        let cases = [
            (0.0, "0"),
            (-0.0, "0"),
            (42.0, "42"),
            (1.0 / 3.0, "0.3333333333333333"),
            (0.1 + 0.2, "0.30000000000000004"),
            (1e-7, "1e-7"),
            (0.000001, "0.000001"),
            (1e21, "1e+21"),
            (1e20, "100000000000000000000"),
            (-123.456, "-123.456"),
        ];
        for (value, expected) in cases {
            assert_eq!(js_number_to_string(value), expected, "{value:?}");
        }
        assert_eq!(format_number(1.0 / 3.0), "0.333333");
        assert_eq!(format_number(0.1 + 0.2), "0.3");
        assert_eq!(format_number(1000000.1234567), "1000000.123457");
        assert_eq!(format_number(-0.0), "0");
    }

    #[test]
    fn format_money_matches_intl_probes() {
        let cases = [
            (0.0, "0.00"),
            (-0.0, "-0.00"),
            (0.001, "0.001000"),
            (0.00123456, "0.001235"),
            (2.675, "2.68"),
            (1.005, "1.01"),
            (1234.5678, "1,234.57"),
            (-1234.5678, "-1,234.57"),
            (1e21, "1,000,000,000,000,000,000,000.00"),
            (1e-7, "0.000000"),
            (999.995, "1,000.00"),
            (1.5, "1.50"),
            (-0.005, "-0.005000"),
        ];
        for (value, expected) in cases {
            assert_eq!(format_money(value), expected, "{value:?}");
        }
    }

    #[test]
    fn encode_uri_component_matches_js() {
        assert_eq!(
            encode_uri_component("12 usd to eur & more? café/東京"),
            "12%20usd%20to%20eur%20%26%20more%3F%20caf%C3%A9%2F%E6%9D%B1%E4%BA%AC"
        );
        assert_eq!(encode_uri_component("a-b_c.d!~*'()"), "a-b_c.d!~*'()");
    }

    #[test]
    fn shortest_digits_uses_even_tie_break_for_large_values() {
        // Exact halfway decimal ties: ...916.25 and ...720.125. ECMAScript
        // chooses the even last digit; clippy's suggested literal rewrites
        // would parse to the neighboring double, so build them from bits.
        let negative_tie = f64::from_bits(0xc301_4d57_14ef_c062);
        let positive_tie = f64::from_bits(0x42e1_997b_9a80_e604);
        assert_eq!(js_number_to_string(negative_tie), "-608763876603916.2");
        assert_eq!(js_number_to_string(positive_tie), "154807211132720.12");
        assert_eq!(
            format_fixed_en_us(negative_tie, 2),
            "-608,763,876,603,916.20"
        );
    }

    #[test]
    fn js_whitespace_matches_trim_semantics() {
        assert_eq!(js_trim("\u{FEFF} 42 \u{00A0}"), "42");
        assert_eq!(js_trim("\u{0085}42\u{0085}"), "\u{0085}42\u{0085}");
        assert!(is_js_whitespace('\u{202F}'));
        assert!(!is_js_whitespace('\u{0085}'));
    }

    #[test]
    fn js_round_handles_half_cases() {
        assert_eq!(js_round(2.5), 3.0);
        assert_eq!(js_round(-2.5), -2.0);
        assert_eq!(js_round(-0.5), -0.0);
        assert_eq!(js_round(0.49999999999999994), 0.0);
        assert_eq!(js_round(0.5), 1.0);
    }
}
