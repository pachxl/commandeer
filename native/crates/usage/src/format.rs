//! Reference display formatting for reset countdowns, durations and stats.

use chrono::{DateTime, Datelike, Local};

const DAY_MS: i128 = 24 * 60 * 60 * 1000;

fn format_reset_at_ms(target_ms: i128, now_ms: u64) -> String {
    let diff = target_ms - now_ms as i128;
    if diff <= 0 {
        return "resets now".to_owned();
    }
    if diff < DAY_MS {
        let total_seconds = ((diff + 999) / 1000) as u64;
        let hours = total_seconds / 3600;
        let minutes = (total_seconds % 3600) / 60;
        let seconds = total_seconds % 60;
        return format!("resets in {hours}:{minutes:02} ({hours}:{minutes:02}:{seconds:02})");
    }
    let Some(target) = DateTime::from_timestamp_millis(target_ms as i64) else {
        return String::new();
    };
    let local = target.with_timezone(&Local);
    let text = format!(
        "{}, {} {}",
        local.format("%a"),
        local.format("%b"),
        local.day()
    )
    .to_lowercase();
    format!("resets {text}")
}

/// Format an ISO timestamp like the Claude and Antigravity panels.
pub fn format_reset_iso(iso: &str, now_ms: u64) -> String {
    if iso.is_empty() {
        return String::new();
    }
    let Ok(parsed) = DateTime::parse_from_rfc3339(iso) else {
        return String::new();
    };
    format_reset_at_ms(parsed.timestamp_millis() as i128, now_ms)
}

/// Format a Unix-seconds reset timestamp like the Codex panel.
pub fn format_reset_epoch(seconds: Option<u64>, now_ms: u64) -> String {
    let Some(seconds) = seconds.filter(|seconds| *seconds != 0) else {
        return String::new();
    };
    format_reset_at_ms(seconds as i128 * 1000, now_ms)
}

pub fn format_duration_ms(ms: i128) -> String {
    let total_seconds = if ms <= 0 {
        0
    } else {
        ((ms + 999) / 1000) as u64
    };
    let minutes = total_seconds / 60;
    let seconds = total_seconds % 60;
    if minutes > 0 {
        format!("{minutes}m {seconds}s")
    } else {
        format!("{seconds}s")
    }
}

pub fn format_gb(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
}

/// Clamp and round like the reference `StatCell`: non-finite and missing
/// values stay pending instead of rendering a bogus gauge.
pub fn normalized_percent(value: f32) -> Option<u8> {
    if !value.is_finite() {
        return None;
    }
    Some(value.clamp(0.0, 100.0).round() as u8)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatLevel {
    Pending,
    Healthy,
    Warning,
    Critical,
}

pub fn stat_level(percent: u8) -> StatLevel {
    if percent >= 90 {
        StatLevel::Critical
    } else if percent >= 75 {
        StatLevel::Warning
    } else {
        StatLevel::Healthy
    }
}

/// "Gemini Models" -> "Gemini", "Claude and GPT models" -> "Claude & GPT".
pub fn group_label(name: &str) -> String {
    let trimmed = name.trim();
    let without_models = strip_trailing_models(trimmed);
    replace_first_and(without_models).trim().to_owned()
}

fn strip_trailing_models(name: &str) -> &str {
    let trimmed = name.trim_end();
    let lower = trimmed.to_ascii_lowercase();
    let suffix_len = if lower.ends_with("models") {
        6
    } else if lower.ends_with("model") {
        5
    } else {
        0
    };
    if suffix_len > 0 && trimmed.len() >= suffix_len {
        let before = &trimmed[..trimmed.len() - suffix_len];
        if before.chars().last().is_some_and(char::is_whitespace) {
            return before.trim_end();
        }
    }
    trimmed
}

fn replace_first_and(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut output = String::with_capacity(value.len());
    let mut index = 0;
    let mut replaced = false;
    while index < bytes.len() {
        if !replaced && let Some(replacement_len) = match_and_phrase(&bytes[index..]) {
            output.push_str(" & ");
            index += replacement_len;
            replaced = true;
            continue;
        }
        let character = value[index..].chars().next().unwrap_or_default();
        output.push(character);
        index += character.len_utf8();
    }
    output
}

/// Matches `\s+and\s+` at the start of `bytes`, returning its byte length.
fn match_and_phrase(bytes: &[u8]) -> Option<usize> {
    let mut index = 0;
    while index < bytes.len() && bytes[index].is_ascii_whitespace() {
        index += 1;
    }
    if index == 0 {
        return None;
    }
    if bytes.len() < index + 3 || !bytes[index..index + 3].eq_ignore_ascii_case(b"and") {
        return None;
    }
    index += 3;
    let after_and = index;
    while index < bytes.len() && bytes[index].is_ascii_whitespace() {
        index += 1;
    }
    (index > after_and).then_some(index)
}

pub fn window_label(window: &str) -> String {
    match window {
        "5h" => "5-hour limit".to_owned(),
        "weekly" => "Weekly limit".to_owned(),
        other => format!("{other} limit"),
    }
}

pub fn plan_label(plan: &str) -> String {
    if plan.is_empty() {
        return String::new();
    }
    plan.split('_')
        .map(|word| {
            let mut characters = word.chars();
            match characters.next() {
                Some(first) => first.to_uppercase().collect::<String>() + characters.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn within_day_reset_uses_ceiling_seconds() {
        let now = 1_000_000;
        assert_eq!(
            format_reset_iso("1970-01-01T01:17:41Z", now),
            "resets in 1:01 (1:01:01)"
        );
        assert_eq!(format_reset_iso("", now), "");
        assert_eq!(format_reset_iso("not-a-date", now), "");
        assert_eq!(format_reset_iso("1970-01-01T00:00:00Z", now), "resets now");
    }

    #[test]
    fn epoch_reset_ignores_zero_and_missing() {
        assert_eq!(format_reset_epoch(None, 0), "");
        assert_eq!(format_reset_epoch(Some(0), 0), "");
        let now = 1_000_000;
        assert_eq!(
            format_reset_epoch(Some(1000 + 3600 + 60 + 1), now),
            "resets in 1:01 (1:01:01)"
        );
    }

    #[test]
    fn long_reset_formats_lowercase_short_date() {
        // 10 days after the Unix epoch; local date spelling may differ by zone,
        // but the reference lowercases the locale short date.
        let text = format_reset_iso("1970-01-11T12:00:00Z", 0);
        assert!(text.starts_with("resets "));
        assert_eq!(text, text.to_lowercase());
    }

    #[test]
    fn durations_and_memory_formatting_match_reference() {
        assert_eq!(format_duration_ms(1000), "1s");
        assert_eq!(format_duration_ms(1001), "2s");
        assert_eq!(format_duration_ms(60_000), "1m 0s");
        assert_eq!(format_duration_ms(61_500), "1m 2s");
        assert_eq!(format_duration_ms(-5), "0s");
        assert_eq!(format_gb(12 * 1024 * 1024 * 1024), "12.0");
        assert_eq!(format_gb(16 * 1024 * 1024 * 1024), "16.0");
    }

    #[test]
    fn stat_levels_clamp_round_and_threshold() {
        assert_eq!(normalized_percent(74.0), Some(74));
        assert_eq!(normalized_percent(74.6), Some(75));
        assert_eq!(normalized_percent(-4.0), Some(0));
        assert_eq!(normalized_percent(120.0), Some(100));
        assert_eq!(normalized_percent(f32::NAN), None);
        assert_eq!(normalized_percent(f32::INFINITY), None);
        assert_eq!(stat_level(74), StatLevel::Healthy);
        assert_eq!(stat_level(75), StatLevel::Warning);
        assert_eq!(stat_level(90), StatLevel::Critical);
    }

    #[test]
    fn antigravity_labels_and_plan_labels() {
        assert_eq!(group_label("Gemini Models"), "Gemini");
        assert_eq!(group_label("Claude and GPT models"), "Claude & GPT");
        assert_eq!(group_label("Gemini model"), "Gemini");
        assert_eq!(group_label("Models"), "Models");
        assert_eq!(window_label("5h"), "5-hour limit");
        assert_eq!(window_label("weekly"), "Weekly limit");
        assert_eq!(window_label("daily"), "daily limit");
        assert_eq!(plan_label("pro_plus"), "Pro Plus");
        assert_eq!(plan_label(""), "");
    }
}
