//! Calculator expression, unit, currency and date math.
//!
//! Ported from `src/lib/math.ts` without embedding a JavaScript runtime.

use std::collections::HashMap;

use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

use crate::format::{
    format_money, format_number, is_js_whitespace, js_number_to_string, js_round, js_trim,
};
use crate::timeutil::{self, ToolsContext, WallParts};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalcResult {
    /// Primary display, also what gets copied.
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sublabel: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CurrencyRates {
    pub base: String,
    pub date: String,
    /// Currency code (uppercase) -> units per 1 base unit; includes the base at 1.
    pub rates: HashMap<String, f64>,
}

#[derive(Debug, Clone, Copy)]
struct Val {
    v: f64,
    pct: bool,
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64),
    Name(String),
    Op(char),
    Paren(char),
    Eof,
}

struct Tokenizer {
    input: Vec<char>,
    pos: usize,
    saw_base_literal: bool,
}

impl Tokenizer {
    fn new(input: &str) -> Self {
        let mut normalized = String::with_capacity(input.len());
        let mut in_space = false;
        for ch in input.chars() {
            if is_js_whitespace(ch) {
                if !in_space {
                    normalized.push(' ');
                    in_space = true;
                }
            } else {
                normalized.push(ch);
                in_space = false;
            }
        }
        Self {
            input: normalized.chars().collect(),
            pos: 0,
            saw_base_literal: false,
        }
    }

    fn next(&mut self) -> Result<Token, String> {
        while self.pos < self.input.len() && self.input[self.pos] == ' ' {
            self.pos += 1;
        }
        if self.pos >= self.input.len() {
            return Ok(Token::Eof);
        }
        let ch = self.input[self.pos];
        if ch == '(' || ch == ')' {
            self.pos += 1;
            return Ok(Token::Paren(ch));
        }
        if ch.is_ascii_digit() || ch == '.' {
            // Base literals: 0x…, 0b…, 0o…
            if ch == '0' && self.pos + 1 < self.input.len() {
                let marker = self.input[self.pos + 1].to_ascii_lowercase();
                let valid_digit: Option<fn(char) -> bool> = match marker {
                    'x' => Some(|c: char| c.is_ascii_hexdigit()),
                    'b' => Some(|c: char| c == '0' || c == '1'),
                    'o' => Some(|c: char| ('0'..='7').contains(&c)),
                    _ => None,
                };
                if let Some(valid) = valid_digit {
                    let start = self.pos + 2;
                    let mut end = start;
                    while end < self.input.len() && valid(self.input[end]) {
                        end += 1;
                    }
                    if end > start {
                        self.pos = end;
                        self.saw_base_literal = true;
                        let radix: u32 = match marker {
                            'x' => 16,
                            'b' => 2,
                            _ => 8,
                        };
                        let mut value = 0.0_f64;
                        for digit in &self.input[start..end] {
                            let digit_value = digit.to_digit(radix).expect("validated digit");
                            value = value * radix as f64 + digit_value as f64;
                        }
                        return Ok(Token::Number(value));
                    }
                }
            }
            let start = self.pos;
            let mut dot_count = 0;
            while self.pos < self.input.len()
                && (self.input[self.pos].is_ascii_digit() || self.input[self.pos] == '.')
            {
                if self.input[self.pos] == '.' {
                    dot_count += 1;
                    if dot_count > 1 {
                        break;
                    }
                }
                self.pos += 1;
            }
            let raw: String = self.input[start..self.pos].iter().collect();
            let value =
                parse_decimal_literal(&raw).ok_or_else(|| format!("Invalid number: {raw}"))?;
            return Ok(Token::Number(value));
        }
        if ch.is_ascii_alphabetic() {
            let start = self.pos;
            while self.pos < self.input.len()
                && (self.input[self.pos].is_ascii_alphanumeric() || self.input[self.pos] == '_')
            {
                self.pos += 1;
            }
            let value: String = self.input[start..self.pos].iter().collect();
            return Ok(Token::Name(value));
        }
        if "+-*/^%,|&<>!".contains(ch) {
            self.pos += 1;
            return Ok(Token::Op(ch));
        }
        Err(format!("Unexpected character: {ch}"))
    }
}

fn parse_decimal_literal(raw: &str) -> Option<f64> {
    if raw.is_empty() || raw == "." {
        return None;
    }
    let mut normalized = raw.to_owned();
    if normalized.starts_with('.') {
        normalized.insert(0, '0');
    }
    if normalized.ends_with('.') {
        normalized.push('0');
    }
    let value: f64 = normalized.parse().ok()?;
    if value.is_nan() { None } else { Some(value) }
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    saw_base_literal: bool,
}

impl Parser {
    fn new(input: &str) -> Result<Self, String> {
        let mut tokenizer = Tokenizer::new(input);
        let mut tokens = Vec::new();
        loop {
            let token = tokenizer.next()?;
            let done = token == Token::Eof;
            tokens.push(token);
            if done {
                break;
            }
        }
        Ok(Self {
            tokens,
            pos: 0,
            saw_base_literal: tokenizer.saw_base_literal,
        })
    }

    fn current(&self) -> &Token {
        &self.tokens[self.pos]
    }

    fn peek(&self) -> Result<&Token, String> {
        match self.current() {
            Token::Eof => Err("Unexpected end of input".to_owned()),
            token => Ok(token),
        }
    }

    fn eat(&mut self, expected: Option<char>) -> Result<&Token, String> {
        let token = self.peek()?;
        if let Some(expected) = expected
            && !matches!(token, Token::Op(value) if *value == expected)
        {
            return Err(format!("Expected {expected}"));
        }
        let token = &self.tokens[self.pos];
        self.pos += 1;
        Ok(token)
    }

    fn parse(&mut self) -> Result<f64, String> {
        let result = self.expr()?;
        if !matches!(self.current(), Token::Eof) {
            return Err("Unexpected token at end".to_owned());
        }
        Ok(if result.pct {
            result.v / 100.0
        } else {
            result.v
        })
    }

    fn resolve(val: Val) -> f64 {
        if val.pct { val.v / 100.0 } else { val.v }
    }

    fn expr(&mut self) -> Result<Val, String> {
        let mut left = self.term()?;
        while self.current_op_matches(&['+', '-']) {
            let op = match self.eat(None)? {
                Token::Op(op) => *op,
                _ => unreachable!(),
            };
            let right = self.term()?;
            let value = if right.pct && !left.pct {
                if op == '+' {
                    left.v * (1.0 + right.v / 100.0)
                } else {
                    left.v * (1.0 - right.v / 100.0)
                }
            } else {
                let l = Self::resolve(left);
                let r = Self::resolve(right);
                if op == '+' { l + r } else { l - r }
            };
            left = Val {
                v: value,
                pct: false,
            };
        }
        Ok(left)
    }

    fn term(&mut self) -> Result<Val, String> {
        let mut left = self.factor()?;
        while self.current_op_matches(&['*', '/', '%']) || self.current_name_matches("of") {
            if self.current_name_matches("of") {
                self.pos += 1;
                let right = self.factor()?;
                left = Val {
                    v: Self::resolve(left) * Self::resolve(right),
                    pct: false,
                };
                continue;
            }
            let op = match self.eat(None)? {
                Token::Op(op) => *op,
                _ => unreachable!(),
            };
            let right = self.factor()?;
            let l = Self::resolve(left);
            let r = Self::resolve(right);
            let value = match op {
                '*' => l * r,
                '/' => l / r,
                _ => l % r,
            };
            left = Val {
                v: value,
                pct: false,
            };
        }
        Ok(left)
    }

    fn factor(&mut self) -> Result<Val, String> {
        let mut value = self.unary()?;
        while self.current_op_matches(&['^']) {
            self.eat(None)?;
            let right = self.unary()?;
            value = Val {
                v: Self::resolve(value).powf(Self::resolve(right)),
                pct: false,
            };
        }
        // Postfix percent — only when '%' is not being used as binary modulo
        // (i.e. it is not followed by the start of another operand).
        if self.current_op_matches(&['%']) && !self.next_starts_operand() {
            self.eat(None)?;
            return Ok(Val {
                v: value.v,
                pct: true,
            });
        }
        Ok(value)
    }

    fn next_starts_operand(&self) -> bool {
        let Some(token) = self.tokens.get(self.pos + 1) else {
            return false;
        };
        match token {
            Token::Number(_) => true,
            Token::Paren('(') => true,
            Token::Name(name) => name.to_lowercase() != "of",
            _ => false,
        }
    }

    fn unary(&mut self) -> Result<Val, String> {
        if self.current_op_matches(&['+', '-']) {
            let op = match self.eat(None)? {
                Token::Op(op) => *op,
                _ => unreachable!(),
            };
            let value = self.unary()?;
            return Ok(if op == '+' {
                value
            } else {
                Val {
                    v: -value.v,
                    pct: value.pct,
                }
            });
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<Val, String> {
        let token = self.peek()?.clone();
        match token {
            Token::Number(value) => {
                self.pos += 1;
                Ok(Val {
                    v: value,
                    pct: false,
                })
            }
            Token::Name(name) => {
                self.pos += 1;
                if name.eq_ignore_ascii_case("pi") {
                    return Ok(Val {
                        v: std::f64::consts::PI,
                        pct: false,
                    });
                }
                if name.eq_ignore_ascii_case("e") {
                    return Ok(Val {
                        v: std::f64::consts::E,
                        pct: false,
                    });
                }
                if self.current_paren_matches('(') {
                    self.eat(None)?;
                    let arg = self.expr()?;
                    if !self.current_paren_matches(')') {
                        return Err("Expected closing parenthesis".to_owned());
                    }
                    self.eat(None)?;
                    return Ok(Val {
                        v: apply_function(&name, Self::resolve(arg))?,
                        pct: false,
                    });
                }
                Err(format!("Unknown identifier: {name}"))
            }
            Token::Paren('(') => {
                self.eat(None)?;
                let value = self.expr()?;
                if !self.current_paren_matches(')') {
                    return Err("Expected closing parenthesis".to_owned());
                }
                self.eat(None)?;
                Ok(value)
            }
            _ => Err("Unexpected token".to_owned()),
        }
    }

    fn current_op_matches(&self, ops: &[char]) -> bool {
        matches!(self.current(), Token::Op(value) if ops.contains(value))
    }

    fn current_name_matches(&self, name: &str) -> bool {
        matches!(self.current(), Token::Name(value) if value.to_lowercase() == name)
    }

    fn current_paren_matches(&self, value: char) -> bool {
        matches!(self.current(), Token::Paren(ch) if *ch == value)
    }
}

fn js_sign(value: f64) -> f64 {
    if value.is_nan() || value == 0.0 {
        value
    } else if value > 0.0 {
        1.0
    } else {
        -1.0
    }
}

fn apply_function(name: &str, arg: f64) -> Result<f64, String> {
    let value = match name.to_ascii_lowercase().as_str() {
        "abs" => arg.abs(),
        "acos" => arg.acos(),
        "asin" => arg.asin(),
        "atan" => arg.atan(),
        "ceil" => arg.ceil(),
        "cos" => arg.cos(),
        "exp" => arg.exp(),
        "floor" => arg.floor(),
        "log" => arg.ln(),
        "log10" => arg.log10(),
        "log2" => arg.log2(),
        "round" => js_round(arg),
        "sign" => js_sign(arg),
        "sin" => arg.sin(),
        "sqrt" => arg.sqrt(),
        "tan" => arg.tan(),
        "trunc" => arg.trunc(),
        _ => return Err(format!("Unknown function: {name}")),
    };
    Ok(value)
}

/// Reference `evaluateMath`: arithmetic with percentages, functions and base
/// literals. Non-finite results and parse failures return `None`.
pub fn evaluate_math(input: &str) -> Option<f64> {
    if js_trim(input).is_empty() {
        return None;
    }
    let mut parser = Parser::new(input).ok()?;
    let result = parser.parse().ok()?;
    if !result.is_finite() {
        None
    } else {
        Some(result)
    }
}

// ── Smart evaluation (units, dates, base display) ─────────────────────────────

#[derive(Debug, Clone, Copy)]
struct UnitDef {
    group: &'static str,
    factor: f64,
}

fn lookup_unit_raw(lower: &str) -> Option<UnitDef> {
    let (group, factor) = match lower {
        // length (base: meter)
        "mm" => ("length", 0.001),
        "cm" => ("length", 0.01),
        "m" => ("length", 1.0),
        "km" => ("length", 1000.0),
        "in" | "inch" => ("length", 0.0254),
        "ft" | "feet" | "foot" => ("length", 0.3048),
        "yd" | "yard" => ("length", 0.9144),
        "mi" | "mile" => ("length", 1609.344),
        // mass (base: kilogram)
        "mg" => ("mass", 1e-6),
        "g" => ("mass", 0.001),
        "kg" => ("mass", 1.0),
        "lb" | "lbs" | "pound" => ("mass", 0.453_592_37),
        "oz" => ("mass", 0.028_349_523_125),
        "ton" | "tonne" => ("mass", 1000.0),
        // data (base: byte, decimal + binary prefixes)
        "b" | "byte" => ("data", 1.0),
        "kb" => ("data", 1e3),
        "mb" => ("data", 1e6),
        "gb" => ("data", 1e9),
        "tb" => ("data", 1e12),
        "kib" => ("data", 1024.0),
        "mib" => ("data", 1024.0 * 1024.0),
        "gib" => ("data", 1024.0 * 1024.0 * 1024.0),
        "tib" => ("data", 1024.0 * 1024.0 * 1024.0 * 1024.0),
        "ms" => ("time", 0.001),
        "s" | "sec" | "second" => ("time", 1.0),
        "min" | "minute" => ("time", 60.0),
        "h" | "hr" | "hour" => ("time", 3600.0),
        "day" => ("time", 86_400.0),
        "week" => ("time", 604_800.0),
        "year" => ("time", 31_536_000.0),
        _ => return None,
    };
    Some(UnitDef { group, factor })
}

fn temp_unit(lower: &str) -> Option<&'static str> {
    match lower {
        "c" | "celsius" => Some("c"),
        "f" | "fahrenheit" => Some("f"),
        "k" | "kelvin" => Some("k"),
        _ => None,
    }
}

/// Lookup canonical unit name (used only internally to validate).
fn lookup_unit(raw: &str) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    if lookup_unit_raw(&lower).is_some() || temp_unit(&lower).is_some() {
        return Some(lower);
    }
    if let Some(singular) = lower.strip_suffix('s')
        && (lookup_unit_raw(singular).is_some() || temp_unit(singular).is_some())
    {
        return Some(singular.to_owned());
    }
    None
}

/// Generic unit conversion value helper. Returns `None` for unknown or
/// incompatible units.
pub fn convert_unit_value(value: f64, from: &str, to: &str) -> Option<f64> {
    let from_unit = lookup_unit(from)?;
    let to_unit = lookup_unit(to)?;
    if let (Some(from_temp), Some(to_temp)) = (temp_unit(&from_unit), temp_unit(&to_unit)) {
        return Some(convert_temp(value, from_temp, to_temp));
    }
    let from_def = lookup_unit_raw(&from_unit)?;
    let to_def = lookup_unit_raw(&to_unit)?;
    if from_def.group != to_def.group {
        return None;
    }
    Some((value * from_def.factor) / to_def.factor)
}

fn convert_temp(value: f64, from: &str, to: &str) -> f64 {
    let kelvin = if from == "c" {
        value + 273.15
    } else if from == "f" {
        ((value - 32.0) * 5.0) / 9.0 + 273.15
    } else {
        value
    };
    if to == "c" {
        kelvin - 273.15
    } else if to == "f" {
        ((kelvin - 273.15) * 9.0) / 5.0 + 32.0
    } else {
        kelvin
    }
}

fn verify_span_input(input: &str) -> bool {
    // Shared check for the `.+?` groups: JavaScript `.` excludes line
    // terminators.
    !input
        .chars()
        .any(|ch| matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
}

fn match_units_conversion(input: &str) -> Option<(&str, &str, &str)> {
    if input.is_empty() {
        return None;
    }
    let bytes = input.as_bytes();
    // Group 3: trailing ASCII letters.
    let mut start3 = input.len();
    while start3 > 0 && bytes[start3 - 1].is_ascii_alphabetic() {
        start3 -= 1;
    }
    if start3 == 0 || start3 == input.len() {
        return None;
    }
    // `\s+` before group 3 (must contain at least one whitespace char).
    let mut ws3_start = start3;
    while ws3_start > 0 {
        let ch = input[..ws3_start].chars().next_back()?;
        if is_js_whitespace(ch) {
            ws3_start -= ch.len_utf8();
        } else {
            break;
        }
    }
    if ws3_start == start3 {
        return None;
    }
    // Keyword `in|to|as` (ASCII case-insensitive) immediately before ws3.
    if ws3_start < 2 {
        return None;
    }
    let keyword = &input[ws3_start - 2..ws3_start];
    if !keyword.eq_ignore_ascii_case("in")
        && !keyword.eq_ignore_ascii_case("to")
        && !keyword.eq_ignore_ascii_case("as")
    {
        return None;
    }
    let keyword_start = ws3_start - 2;
    // `\s+` before keyword.
    let mut ws2_start = keyword_start;
    while ws2_start > 0 {
        let ch = input[..ws2_start].chars().next_back()?;
        if is_js_whitespace(ch) {
            ws2_start -= ch.len_utf8();
        } else {
            break;
        }
    }
    if ws2_start == keyword_start {
        return None;
    }
    // Group 2: maximal ASCII letters ending at ws2_start.
    let mut start2 = ws2_start;
    while start2 > 0 && bytes[start2 - 1].is_ascii_alphabetic() {
        start2 -= 1;
    }
    if start2 == ws2_start {
        return None;
    }
    // Optional `\s*` between group 1 and group 2.
    let mut g1_end = start2;
    while g1_end > 0 {
        let ch = input[..g1_end].chars().next_back()?;
        if is_js_whitespace(ch) {
            g1_end -= ch.len_utf8();
        } else {
            break;
        }
    }
    if g1_end == 0 {
        return None;
    }
    let amount_text = &input[..g1_end];
    if !verify_span_input(amount_text) {
        return None;
    }
    Some((amount_text, &input[start2..ws2_start], &input[start3..]))
}

/// Reference `tryUnits`: "<expression> <unit> in|to|as <unit>".
pub fn convert_units(input: &str) -> Option<CalcResult> {
    let trimmed = js_trim(input);
    let (amount_text, from_text, to_text) = match_units_conversion(trimmed)?;
    let from_unit = lookup_unit(from_text)?;
    let to_unit = lookup_unit(to_text)?;
    let value = evaluate_math(amount_text)?;
    let out = convert_unit_value(value, &from_unit, &to_unit)?;
    if !out.is_finite() {
        return None;
    }
    Some(CalcResult {
        label: format!("{} {}", format_number(out), to_text),
        sublabel: Some(format!(
            "{} {} = {} {}",
            format_number(value),
            from_text,
            format_number(out),
            to_text
        )),
    })
}

// Currency symbols the calculator understands on either side of a conversion.
fn currency_symbol(token: &str) -> Option<&'static str> {
    match token {
        "$" => Some("USD"),
        "€" => Some("EUR"),
        "£" => Some("GBP"),
        "¥" => Some("JPY"),
        _ => None,
    }
}

fn currency_code(token: &str, rates: &CurrencyRates) -> Option<String> {
    let code = match currency_symbol(token) {
        Some(code) => code.to_owned(),
        None => token.to_uppercase(),
    };
    if rates.rates.contains_key(&code) {
        Some(code)
    } else {
        None
    }
}

fn match_currency_conversion(input: &str) -> Option<(&str, &str)> {
    if input.is_empty() {
        return None;
    }
    let mut search = 1;
    while search < input.len() {
        if !input.is_char_boundary(search) {
            search += 1;
            continue;
        }
        let ch = input[search..].chars().next()?;
        if !is_js_whitespace(ch) {
            search += ch.len_utf8();
            continue;
        }
        let ws1_start = search;
        let mut ws1_end = ws1_start;
        while ws1_end < input.len() {
            let ch = input[ws1_end..].chars().next()?;
            if is_js_whitespace(ch) {
                ws1_end += ch.len_utf8();
            } else {
                break;
            }
        }
        if ws1_start == 0 {
            search = ws1_end;
            continue;
        }
        let rest = &input[ws1_end..];
        let keyword_len = 2;
        if rest.len() > keyword_len {
            let Some(keyword) = rest.get(..keyword_len) else {
                search = ws1_end;
                continue;
            };
            if keyword.eq_ignore_ascii_case("in")
                || keyword.eq_ignore_ascii_case("to")
                || keyword.eq_ignore_ascii_case("as")
            {
                let after_keyword = &rest[keyword_len..];
                let ws2_len: usize = after_keyword
                    .chars()
                    .take_while(|ch| is_js_whitespace(*ch))
                    .map(char::len_utf8)
                    .sum();
                if ws2_len > 0 && ws2_len < after_keyword.len() {
                    let left = &input[..ws1_start];
                    let right = &after_keyword[ws2_len..];
                    if verify_span_input(left) && verify_span_input(right) {
                        return Some((left, right));
                    }
                    return None;
                }
            }
        }
        search = ws1_end;
    }
    None
}

fn currency_out(amount: f64, from: &str, to: &str, rates: &CurrencyRates) -> Option<f64> {
    let to_rate = *rates.rates.get(to)?;
    let from_rate = *rates.rates.get(from)?;
    let out = (amount * to_rate) / from_rate;
    if out.is_finite() { Some(out) } else { None }
}

/// Generic currency conversion value helper using externally supplied rates.
pub fn convert_currency_value(
    amount: f64,
    from: &str,
    to: &str,
    rates: &CurrencyRates,
) -> Option<f64> {
    let from_code = currency_code(from, rates)?;
    let to_code = currency_code(to, rates)?;
    currency_out(amount, &from_code, &to_code, rates)
}

/// Reference `tryCurrency`: "100 usd in eur", "$100 to gbp",
/// "10 * 2 eur as usd".
pub fn convert_currency(input: &str, rates: &CurrencyRates) -> Option<CalcResult> {
    let trimmed = js_trim(input);
    let (left, right) = match_currency_conversion(trimmed)?;
    let to_cur = currency_code(js_trim(right), rates)?;

    let mut amount_str = js_trim(left).to_owned();
    let mut from_cur: Option<String> = None;

    // Leading symbol: ^([$€£¥])\s*(.+)$
    let mut lead_matched = false;
    if let Some(first) = amount_str.chars().next()
        && currency_symbol(&first.to_string()).is_some()
    {
        let rest = &amount_str[first.len_utf8()..];
        if !rest.is_empty() {
            lead_matched = true;
            // Reference skips the trailing-code branch whenever the
            // leading-symbol regex matched, even for an unavailable currency.
            let candidate = currency_code(&first.to_string(), rates)?;
            from_cur = Some(candidate);
            amount_str = js_trim(rest).to_owned();
        }
    }
    if !lead_matched {
        let bytes = amount_str.as_bytes();
        if bytes.len() >= 3 {
            let tail_start = amount_str.len() - 3;
            if amount_str.is_char_boundary(tail_start) {
                let tail = &amount_str[tail_start..];
                if tail.bytes().all(|byte| byte.is_ascii_alphabetic()) {
                    let prefix = &amount_str[..tail_start];
                    let trimmed_prefix = prefix.trim_end_matches(|ch: char| is_js_whitespace(ch));
                    if let Some(code) = currency_code(tail, rates) {
                        from_cur = Some(code);
                        amount_str = js_trim(trimmed_prefix).to_owned();
                    }
                }
            }
        }
    }
    let from_cur = from_cur?;
    let amount = evaluate_math(&amount_str)?;
    let out = currency_out(amount, &from_cur, &to_cur, rates)?;
    let as_of = if rates.date.is_empty() {
        String::new()
    } else {
        format!(" · rates {}", rates.date)
    };
    Some(CalcResult {
        label: format!("{} {}", format_money(out), to_cur),
        sublabel: Some(format!(
            "{} {} = {} {}{}",
            format_money(amount),
            from_cur,
            format_money(out),
            to_cur,
            as_of
        )),
    })
}

// ── Date math ─────────────────────────────────────────────────────────────────

fn start_of_today(ctx: &ToolsContext, tz: &TimeZone) -> Option<i64> {
    let parts = timeutil::wall_parts_at(ctx.now_ms, tz)?;
    timeutil::local_wall_to_utc(
        WallParts {
            h: 0,
            mi: 0,
            s: 0,
            ms: 0,
            ..parts
        },
        tz,
    )
}

fn parse_ascii_digits(bytes: &[u8]) -> Option<i64> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    bytes.iter().try_fold(0_i64, |acc, byte| {
        acc.checked_mul(10)?.checked_add(i64::from(byte - b'0'))
    })
}

/// Parse an ISO-like `YYYY-M...` date/time. V8's strict ISO form (UTC date-only
/// or local date-time) requires zero-padded month/day/time components; an
/// unpadded date falls back to local-time legacy parsing.
fn parse_iso_date(input: &str, tz: &TimeZone) -> Option<i64> {
    let bytes = input.as_bytes();
    if bytes.len() < 6 || bytes[4] != b'-' || !bytes[..4].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let year = parse_ascii_digits(&bytes[..4])?;

    let month_start = 5;
    let mut index = month_start;
    while index < bytes.len() && bytes[index].is_ascii_digit() && index - month_start < 2 {
        index += 1;
    }
    let month_width = index - month_start;
    if month_width == 0 || (index < bytes.len() && bytes[index].is_ascii_digit()) {
        return None;
    }
    let month = parse_ascii_digits(&bytes[month_start..index])?;
    if !(1..=12).contains(&month) {
        return None;
    }

    let mut day = 1_i64;
    let mut has_day = false;
    let mut day_width = 2_usize;
    if index < bytes.len() && bytes[index] == b'-' {
        index += 1;
        let day_start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() && index - day_start < 2 {
            index += 1;
        }
        day_width = index - day_start;
        if day_width == 0 || (index < bytes.len() && bytes[index].is_ascii_digit()) {
            return None;
        }
        day = parse_ascii_digits(&bytes[day_start..index])?;
        if !(1..=31).contains(&day) {
            return None;
        }
        has_day = true;
    }
    let all_padded = month_width == 2 && (!has_day || day_width == 2);

    let date_ms = timeutil::epoch_ms_from_parts(WallParts {
        y: year,
        mo: month - 1,
        d: day,
        h: 0,
        mi: 0,
        s: 0,
        ms: 0,
    });

    if index == bytes.len() {
        if all_padded {
            return Some(date_ms);
        }
        return timeutil::local_wall_to_utc(
            WallParts {
                y: year,
                mo: month - 1,
                d: day,
                h: 0,
                mi: 0,
                s: 0,
                ms: 0,
            },
            tz,
        );
    }

    let separator = bytes[index];
    if separator != b'T' && separator != b' ' {
        return None;
    }
    index += 1;
    let hour_start = index;
    while index < bytes.len() && bytes[index].is_ascii_digit() && index - hour_start < 2 {
        index += 1;
    }
    let hour_width = index - hour_start;
    if hour_width == 0
        || (index < bytes.len() && bytes[index].is_ascii_digit())
        || (separator == b'T' && hour_width != 2)
    {
        return None;
    }
    let hour = parse_ascii_digits(&bytes[hour_start..index])?;
    if index >= bytes.len() || bytes[index] != b':' {
        return None;
    }
    index += 1;
    if index + 2 > bytes.len() || !bytes[index..index + 2].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let minute = parse_ascii_digits(&bytes[index..index + 2])?;
    index += 2;
    let mut second = 0_i64;
    let mut millisecond = 0_i64;
    if index < bytes.len() && bytes[index] == b':' {
        index += 1;
        if index + 2 > bytes.len() || !bytes[index..index + 2].iter().all(u8::is_ascii_digit) {
            return None;
        }
        second = parse_ascii_digits(&bytes[index..index + 2])?;
        index += 2;
        if index < bytes.len() && bytes[index] == b'.' {
            index += 1;
            let frac_start = index;
            while index < bytes.len() && bytes[index].is_ascii_digit() {
                index += 1;
            }
            if index == frac_start {
                return None;
            }
            let mut frac = input[frac_start..index].to_owned();
            while frac.len() < 3 {
                frac.push('0');
            }
            millisecond = frac[..3].parse().ok()?;
        }
    }
    if hour > 24 || minute > 59 || second > 59 {
        return None;
    }
    if hour == 24 && (minute != 0 || second != 0 || millisecond != 0) {
        return None;
    }

    let mut offset_seconds: Option<i64> = None;
    if index < bytes.len() {
        match bytes[index] {
            b'Z' | b'z' => {
                offset_seconds = Some(0);
                index += 1;
            }
            b'+' | b'-' => {
                let sign = if bytes[index] == b'-' { -1 } else { 1 };
                index += 1;
                if index + 2 > bytes.len()
                    || !bytes[index..index + 2].iter().all(u8::is_ascii_digit)
                {
                    return None;
                }
                let off_hour = parse_ascii_digits(&bytes[index..index + 2])?;
                index += 2;
                let off_minute;
                if index < bytes.len() && bytes[index] == b':' {
                    index += 1;
                    if index + 2 > bytes.len()
                        || !bytes[index..index + 2].iter().all(u8::is_ascii_digit)
                    {
                        return None;
                    }
                    off_minute = parse_ascii_digits(&bytes[index..index + 2])?;
                    index += 2;
                } else {
                    if index + 2 > bytes.len()
                        || !bytes[index..index + 2].iter().all(u8::is_ascii_digit)
                    {
                        return None;
                    }
                    off_minute = parse_ascii_digits(&bytes[index..index + 2])?;
                    index += 2;
                }
                if off_hour > 23 || off_minute > 59 {
                    return None;
                }
                offset_seconds = Some(sign * (off_hour * 3600 + off_minute * 60));
            }
            _ => {}
        }
    }
    if index != bytes.len() {
        return None;
    }
    if let Some(offset_seconds) = offset_seconds {
        let ms = date_ms + hour * 3_600_000 + minute * 60_000 + second * 1000 + millisecond
            - offset_seconds * 1000;
        return Some(ms);
    }
    let parts = WallParts {
        y: year,
        mo: month - 1,
        d: day,
        h: hour,
        mi: minute,
        s: second,
        ms: millisecond,
    };
    timeutil::local_wall_to_utc(parts, tz)
}

fn month_name_to_number(token: &str) -> Option<i64> {
    let lower = token.to_ascii_lowercase();
    let month = match lower.as_str() {
        "jan" | "january" => 1,
        "feb" | "february" => 2,
        "mar" | "march" => 3,
        "apr" | "april" => 4,
        "may" => 5,
        "jun" | "june" => 6,
        "jul" | "july" => 7,
        "aug" | "august" => 8,
        "sep" | "sept" | "september" => 9,
        "oct" | "october" => 10,
        "nov" | "november" => 11,
        "dec" | "december" => 12,
        _ => return None,
    };
    Some(month)
}

fn parse_legacy_time(token: &str) -> Option<(i64, i64, i64)> {
    let mut parts = token.split(':');
    let hour_text = parts.next()?;
    let minute_text = parts.next()?;
    let second_text = parts.next();
    if parts.next().is_some() {
        return None;
    }
    let parse_field = |text: &str, max_digits: usize| -> Option<i64> {
        if text.is_empty()
            || text.len() > max_digits
            || !text.bytes().all(|byte| byte.is_ascii_digit())
        {
            return None;
        }
        parse_ascii_digits(text.as_bytes())
    };
    let hour = parse_field(hour_text, 2)?;
    let minute = parse_field(minute_text, 2)?;
    let second = match second_text {
        Some(text) => parse_field(text, 2)?,
        None => 0,
    };
    if hour > 24 || minute > 59 || second > 59 {
        return None;
    }
    if hour == 24 && (minute != 0 || second != 0) {
        return None;
    }
    Some((hour, minute, second))
}

fn parse_legacy_numeric_date(tokens: &[&str], tz: &TimeZone) -> Option<i64> {
    let first = *tokens.first()?;
    let separator = if first.contains('/') {
        '/'
    } else if first.contains('-') {
        '-'
    } else {
        return None;
    };
    let parts: Vec<&str> = first.split(separator).collect();
    if parts.len() != 2 && parts.len() != 3 {
        return None;
    }
    let parse_num = |part: &str| -> Option<i64> {
        if part.is_empty() || part.len() > 4 || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        parse_ascii_digits(part.as_bytes())
    };
    let month = parse_num(parts[0])?;
    let day = parse_num(parts[1])?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let rest = &tokens[1..];
    let (year, hour, minute, second) = if parts.len() == 3 {
        let year = parse_num(parts[2])?;
        match rest {
            [] => (year, 0, 0, 0),
            [time] => {
                let (h, mi, s) = parse_legacy_time(time)?;
                (year, h, mi, s)
            }
            _ => return None,
        }
    } else {
        match rest {
            [] => (2001, 0, 0, 0),
            [single] => {
                if single.bytes().all(|byte| byte.is_ascii_digit()) && !single.is_empty() {
                    (parse_num(single)?, 0, 0, 0)
                } else {
                    let (h, mi, s) = parse_legacy_time(single)?;
                    (2001, h, mi, s)
                }
            }
            [year, time] => {
                if year.is_empty() || !year.bytes().all(|byte| byte.is_ascii_digit()) {
                    return None;
                }
                let (h, mi, s) = parse_legacy_time(time)?;
                (parse_num(year)?, h, mi, s)
            }
            _ => return None,
        }
    };
    let year = normalize_legacy_year(year);
    timeutil::local_wall_to_utc(
        WallParts {
            y: year,
            mo: month - 1,
            d: day,
            h: hour,
            mi: minute,
            s: second,
            ms: 0,
        },
        tz,
    )
}

fn parse_legacy_date(input: &str, tz: &TimeZone) -> Option<i64> {
    let tokens: Vec<&str> = input
        .split(|ch: char| is_js_whitespace(ch) || ch == ',')
        .filter(|token| !token.is_empty())
        .collect();
    if tokens.is_empty() {
        return None;
    }

    // Numeric slash or dash form: M/D[/Y], M-D[-Y] with an optional time token.
    if tokens[0].contains('/') || tokens[0].contains('-') {
        return parse_legacy_numeric_date(&tokens, tz);
    }

    // Month-name forms.
    if let Some(month) = month_name_to_number(tokens[0]) {
        // Month Day [Year]; V8 tolerates a repeated trailing year token.
        if tokens.len() < 2 || tokens.len() > 4 {
            return None;
        }
        if tokens.len() == 4
            && !(tokens[3].len() == 4 && tokens[3].bytes().all(|byte| byte.is_ascii_digit()))
        {
            return None;
        }
        let day: i64 = tokens[1].parse().ok()?;
        if !(1..=31).contains(&day) {
            return None;
        }
        let year = if tokens.len() >= 3 {
            normalize_legacy_year(tokens[2].parse().ok()?)
        } else {
            2001
        };
        return timeutil::local_wall_to_utc(
            WallParts {
                y: year,
                mo: month - 1,
                d: day,
                h: 0,
                mi: 0,
                s: 0,
                ms: 0,
            },
            tz,
        );
    }
    if tokens.len() >= 3
        && let Some(month) = month_name_to_number(tokens[1])
    {
        // Day Month [Year]
        let day: i64 = tokens[0].parse().ok()?;
        if !(1..=31).contains(&day) {
            return None;
        }
        if tokens.len() != 3 {
            return None;
        }
        let year = normalize_legacy_year(tokens[2].parse().ok()?);
        return timeutil::local_wall_to_utc(
            WallParts {
                y: year,
                mo: month - 1,
                d: day,
                h: 0,
                mi: 0,
                s: 0,
                ms: 0,
            },
            tz,
        );
    }

    // V8's legacy parser accepts unknown alphabetic words followed by a single
    // year token, yielding January 1 of that year ("tomorrow 2026" from
    // parseLooseDate's year suffix).
    if tokens.len() >= 2 {
        let last = tokens[tokens.len() - 1];
        let year_ok = last.len() == 4 && last.bytes().all(|byte| byte.is_ascii_digit());
        let prefix_words_ok = tokens[..tokens.len() - 1]
            .iter()
            .all(|token| !token.is_empty() && token.chars().all(|c| c.is_ascii_alphabetic()));
        if year_ok && prefix_words_ok {
            let year = parse_ascii_digits(last.as_bytes())?;
            return timeutil::local_wall_to_utc(
                WallParts {
                    y: year,
                    mo: 0,
                    d: 1,
                    h: 0,
                    mi: 0,
                    s: 0,
                    ms: 0,
                },
                tz,
            );
        }
    }
    None
}

fn normalize_legacy_year(year: i64) -> i64 {
    if (0..100).contains(&year) {
        if year < 50 { 2000 + year } else { 1900 + year }
    } else {
        year
    }
}

fn parse_js_date(input: &str, tz: &TimeZone) -> Option<i64> {
    let trimmed = js_trim(input);
    if trimmed.is_empty() {
        return None;
    }
    // A bare four-digit year is parsed as UTC January 1 by V8.
    if trimmed.len() == 4 && trimmed.bytes().all(|byte| byte.is_ascii_digit()) {
        let year = parse_ascii_digits(trimmed.as_bytes())?;
        return Some(timeutil::epoch_ms_from_parts(WallParts {
            y: year,
            mo: 0,
            d: 1,
            h: 0,
            mi: 0,
            s: 0,
            ms: 0,
        }));
    }
    // ISO-like strings are governed by the ISO parser even when invalid.
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 5 && bytes[..4].iter().all(u8::is_ascii_digit) && bytes[4] == b'-' {
        return parse_iso_date(trimmed, tz);
    }
    parse_legacy_date(trimmed, tz)
}
fn parse_loose_date(input: &str, ctx: &ToolsContext, tz: &TimeZone) -> Option<i64> {
    let now_parts = timeutil::wall_parts_at(ctx.now_ms, tz)?;
    let with_year = format!("{input} {}", now_parts.y);
    if let Some(ms) = parse_js_date(&with_year, tz) {
        let start = start_of_today(ctx, tz)?;
        if ms < start {
            let parts = timeutil::wall_parts_at(ms, tz)?;
            let shifted = timeutil::local_wall_to_utc(
                WallParts {
                    y: now_parts.y + 1,
                    ..parts
                },
                tz,
            )?;
            return Some(shifted);
        }
        return Some(ms);
    }
    parse_js_date(input, tz)
}

fn match_days_until(input: &str) -> Option<&str> {
    let lower = input.to_ascii_lowercase();
    if !lower.starts_with("day") {
        return None;
    }
    let mut index = 3;
    if lower.as_bytes().get(index) == Some(&b's') {
        index += 1;
    }
    let rest = input.get(index..)?;
    let mut first_non_whitespace = None;
    for (offset, ch) in rest.char_indices() {
        if is_js_whitespace(ch) {
            continue;
        }
        first_non_whitespace = Some(offset);
        break;
    }
    let until_offset = first_non_whitespace?;
    if until_offset == 0 {
        return None;
    }
    if !lower.get(index + until_offset..)?.starts_with("until") {
        return None;
    }
    let after_until = rest.get(until_offset + 5..)?;
    let mut target_offset = 0_usize;
    for (offset, ch) in after_until.char_indices() {
        if is_js_whitespace(ch) {
            target_offset = offset + ch.len_utf8();
        } else {
            break;
        }
    }
    if target_offset == 0 {
        return None;
    }
    let target = &after_until[target_offset..];
    if target.is_empty() || !verify_span_input(target) {
        return None;
    }
    Some(target)
}
struct RelativeDateParts<'a> {
    word: &'a str,
    sign: &'a str,
    number: &'a str,
    unit: &'a str,
}

fn match_relative_date(input: &str) -> Option<RelativeDateParts<'_>> {
    let bytes = input.as_bytes();
    let mut index = 0;
    let mut word: Option<&str> = None;
    for candidate in ["now", "today", "tomorrow"] {
        let Some(prefix) = input.get(..candidate.len()) else {
            continue;
        };
        if !prefix.eq_ignore_ascii_case(candidate) {
            continue;
        }
        let end = candidate.len();
        let next = input[end..].chars().next();
        if next.is_none()
            || next.is_some_and(is_js_whitespace)
            || next == Some('+')
            || next == Some('-')
        {
            word = Some(prefix);
            index = end;
            break;
        }
    }
    let word = word?;
    while index < bytes.len() && is_js_whitespace(input[index..].chars().next()?) {
        index += input[index..].chars().next()?.len_utf8();
    }
    if index >= bytes.len() || (bytes[index] != b'+' && bytes[index] != b'-') {
        return None;
    }
    let sign = &input[index..index + 1];
    index += 1;
    while index < bytes.len() && is_js_whitespace(input[index..].chars().next()?) {
        index += input[index..].chars().next()?.len_utf8();
    }
    let number_start = index;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    if index == number_start {
        return None;
    }
    if index < bytes.len() && bytes[index] == b'.' {
        let dot = index;
        index += 1;
        let frac_start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if index == frac_start {
            return None;
        }
        let _ = dot;
    }
    let number = &input[number_start..index];
    while index < bytes.len() && is_js_whitespace(input[index..].chars().next()?) {
        index += input[index..].chars().next()?.len_utf8();
    }
    let unit = &input[index..];
    if unit.is_empty() || !unit.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        return None;
    }
    Some(RelativeDateParts {
        word,
        sign,
        number,
        unit,
    })
}

fn try_dates(input: &str, ctx: &ToolsContext) -> Option<CalcResult> {
    let tz = ctx.local_time_zone()?;

    if let Some(target_text) = match_days_until(input) {
        let target = parse_loose_date(target_text, ctx, &tz)?;
        let start = start_of_today(ctx, &tz)?;
        let days = js_round((target - start) as f64 / 86_400_000.0);
        let label = format!(
            "{} day{}",
            js_number_to_string(days),
            if days == 1.0 { "" } else { "s" }
        );
        return Some(CalcResult {
            label,
            sublabel: timeutil::to_date_string(target, &tz),
        });
    }

    if let Some(parts) = match_relative_date(input) {
        let word_lower = parts.word.to_ascii_lowercase();
        let mut base = ctx.now_ms;
        if word_lower == "tomorrow" {
            let wall = timeutil::wall_parts_at(base, &tz)?;
            base = timeutil::local_wall_to_utc(
                WallParts {
                    d: wall.d + 1,
                    ..wall
                },
                &tz,
            )?;
        }
        let sign = if parts.sign == "-" { -1.0 } else { 1.0 };
        let amount: f64 = parts.number.parse::<f64>().ok()? * sign;
        let raw_unit = parts.unit.to_ascii_lowercase();
        let unit = match raw_unit.as_str() {
            "minute" | "minutes" => "minute",
            "min" | "mins" => "min",
            "hour" | "hours" => "hour",
            "hr" | "hrs" => "hr",
            "day" | "days" => "day",
            "week" | "weeks" => "week",
            "month" | "months" => "month",
            "year" | "years" => "year",
            _ => return None,
        };

        let result_ms = if unit == "month" {
            let wall = timeutil::wall_parts_at(base, &tz)?;
            let month_value = (wall.mo as f64 + amount).trunc() as i64;
            timeutil::local_wall_to_utc(
                WallParts {
                    mo: month_value,
                    ..wall
                },
                &tz,
            )?
        } else if unit == "year" {
            let wall = timeutil::wall_parts_at(base, &tz)?;
            let year_value = (wall.y as f64 + amount).trunc() as i64;
            timeutil::local_wall_to_utc(
                WallParts {
                    y: year_value,
                    ..wall
                },
                &tz,
            )?
        } else {
            let unit_ms = match unit {
                "minute" | "min" => 60_000.0,
                "hour" | "hr" => 3_600_000.0,
                "day" => 86_400_000.0,
                "week" => 604_800_000.0,
                _ => return None,
            };
            let t = base as f64 + amount * unit_ms;
            if !t.is_finite() || t.abs() > 8.64e15 {
                return None;
            }
            t.trunc() as i64
        };

        let day_granularity = !matches!(unit, "minute" | "min" | "hour" | "hr");
        let label = if day_granularity {
            timeutil::to_date_string(result_ms, &tz)?
        } else {
            timeutil::to_locale_string(result_ms, &tz, &ctx.locale)?
        };
        return Some(CalcResult {
            label,
            sublabel: Some(format!(
                "{} {} {} {}",
                parts.word, parts.sign, parts.number, parts.unit
            )),
        });
    }

    None
}

/// Reference `tryDates`: "days until <date>" and "now/today/tomorrow ± N unit".
pub fn date_math(input: &str, ctx: &ToolsContext) -> Option<CalcResult> {
    let trimmed = js_trim(input);
    if trimmed.is_empty() {
        return None;
    }
    try_dates(trimmed, ctx)
}

fn try_arithmetic(input: &str) -> Option<CalcResult> {
    let mut parser = Parser::new(input).ok()?;
    let value = parser.parse().ok()?;
    if !value.is_finite() {
        return None;
    }
    let mut sublabel = None;
    if parser.saw_base_literal && value.fract() == 0.0 && value >= 0.0 && value < 2_f64.powi(53) {
        let integer = value as u64;
        sublabel = Some(format!("hex 0x{:x} · bin 0b{:b}", integer, integer));
    }
    Some(CalcResult {
        label: format_number(value),
        sublabel,
    })
}

/// Reference `tryArithmetic`: arithmetic plus base-literal disambiguation line.
pub fn evaluate_arithmetic(input: &str) -> Option<CalcResult> {
    let trimmed = js_trim(input);
    if trimmed.is_empty() {
        return None;
    }
    try_arithmetic(trimmed)
}

/// Calculator entry point: arithmetic (with %, hex/bin literals), unit
/// conversions ("5 km in mi"), currency ("100 usd in eur", when `rates` is
/// supplied), and date math ("days until dec 25").
pub fn evaluate_smart(
    input: &str,
    rates: Option<&CurrencyRates>,
    ctx: &ToolsContext,
) -> Option<CalcResult> {
    let trimmed = js_trim(input);
    if trimmed.is_empty() {
        return None;
    }
    let currency = rates.and_then(|rates| convert_currency(trimmed, rates));
    try_dates(trimmed, ctx)
        .or(currency)
        .or_else(|| convert_units(trimmed))
        .or_else(|| try_arithmetic(trimmed))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> ToolsContext {
        ToolsContext::new(1_797_681_600_000, "America/New_York")
    }

    fn label(input: &str) -> Option<String> {
        evaluate_smart(input, None, &ctx()).map(|result| result.label)
    }

    #[test]
    fn javascript_trim_and_whitespace_semantics_are_preserved() {
        assert_eq!(label("\u{feff}6*7"), Some("42".to_owned()));
        assert_eq!(label("6*7\u{00a0}"), Some("42".to_owned()));
        // U+0085 is not ECMAScript whitespace.
        assert_eq!(label("6\u{0085}*7"), None);
        assert_eq!(label("\u{0085}6*7\u{0085}"), None);
        assert_eq!(label("5\u{0085}km in mi"), None);
        assert_eq!(
            label("days\u{00a0}until\u{feff}dec 25"),
            Some("6 days".to_owned())
        );
    }

    #[test]
    fn v8_legacy_date_forms_match_reference() {
        let check = |input: &str, expected_label: &str, expected_sublabel: &str| {
            let result = evaluate_smart(input, None, &ctx())
                .unwrap_or_else(|| panic!("expected some result for {input:?}"));
            assert_eq!(result.label, expected_label, "{input:?}");
            assert_eq!(
                result.sublabel.as_deref(),
                Some(expected_sublabel),
                "{input:?}"
            );
        };
        check("days until 2026", "-352 days", "Wed Dec 31 2025");
        check("days until 2026-1", "-352 days", "Thu Jan 01 2026");
        check("days until 12-25-2026", "6 days", "Fri Dec 25 2026");
        check("days until 12/25/2026 5:00", "6 days", "Fri Dec 25 2026");
        check("days until tomorrow 2026", "-352 days", "Thu Jan 01 2026");

        assert_eq!(label("days until 2026-12-25t5:00"), None);
        assert_eq!(label("days until 2026-12-25T5:00"), None);
        assert_eq!(label("days until 2026-aé"), None);
        assert_eq!(label("days until 2026-1é"), None);
        assert_eq!(label("days until 2026 2026"), None);
        assert_eq!(label("days until tomorrow 2026 extra"), None);
        assert_eq!(label("days until 2026-12-25T00:00:00+05"), None);
        assert_eq!(label("days until 2026-12-25T24:00:01"), None);
        check("days until 2026-12-25 5:00", "6 days", "Fri Dec 25 2026");
    }
}
