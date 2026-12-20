//! Time zone conversion for the `@time` prefix and the Tools converter.
//!
//! Ported from `src/lib/timezones.ts`:
//! Grammar: `[time] [source-zone] to <target-zone>`.

use jiff::tz::TimeZone;

use crate::format::{is_js_whitespace, js_trim};
use crate::model::{ToolEffect, ToolSearchCommand, ToolSource};
use crate::timeutil::{self, ToolsContext, WallParts};

// Abbreviation/city -> IANA zone. Ambiguous abbreviations pick the most common
// reading (IST = India, CST = US Central, AST = Atlantic).
const ZONES: &[(&str, &str)] = &[
    // UTC & Europe
    ("utc", "UTC"),
    ("gmt", "UTC"),
    ("z", "UTC"),
    ("zulu", "UTC"),
    ("bst", "Europe/London"),
    ("wet", "Europe/Lisbon"),
    ("west", "Europe/Lisbon"),
    ("cet", "Europe/Paris"),
    ("cest", "Europe/Paris"),
    ("eet", "Europe/Athens"),
    ("eest", "Europe/Athens"),
    ("msk", "Europe/Moscow"),
    ("trt", "Europe/Istanbul"),
    // North America
    ("est", "America/New_York"),
    ("edt", "America/New_York"),
    ("et", "America/New_York"),
    ("cst", "America/Chicago"),
    ("cdt", "America/Chicago"),
    ("ct", "America/Chicago"),
    ("mst", "America/Denver"),
    ("mdt", "America/Denver"),
    ("mt", "America/Denver"),
    ("pst", "America/Los_Angeles"),
    ("pdt", "America/Los_Angeles"),
    ("pt", "America/Los_Angeles"),
    ("akst", "America/Anchorage"),
    ("akdt", "America/Anchorage"),
    ("hst", "Pacific/Honolulu"),
    ("ast", "America/Halifax"),
    ("nst", "America/St_Johns"),
    // South America
    ("brt", "America/Sao_Paulo"),
    ("art", "America/Argentina/Buenos_Aires"),
    ("clt", "America/Santiago"),
    ("cot", "America/Bogota"),
    ("pet", "America/Lima"),
    // Africa & Middle East
    ("sast", "Africa/Johannesburg"),
    ("wat", "Africa/Lagos"),
    ("cat", "Africa/Harare"),
    ("eat", "Africa/Nairobi"),
    ("gst", "Asia/Dubai"),
    ("idt", "Asia/Jerusalem"),
    // Asia
    ("ist", "Asia/Kolkata"),
    ("pkt", "Asia/Karachi"),
    ("bdt", "Asia/Dhaka"),
    ("ict", "Asia/Bangkok"),
    ("wib", "Asia/Jakarta"),
    ("sgt", "Asia/Singapore"),
    ("myt", "Asia/Kuala_Lumpur"),
    ("hkt", "Asia/Hong_Kong"),
    ("pht", "Asia/Manila"),
    ("jst", "Asia/Tokyo"),
    ("kst", "Asia/Seoul"),
    // Oceania
    ("awst", "Australia/Perth"),
    ("acst", "Australia/Adelaide"),
    ("acdt", "Australia/Adelaide"),
    ("aest", "Australia/Sydney"),
    ("aedt", "Australia/Sydney"),
    ("nzst", "Pacific/Auckland"),
    ("nzdt", "Pacific/Auckland"),
    // Cities (spaces stripped before lookup, so "new york" → newyork)
    ("london", "Europe/London"),
    ("dublin", "Europe/Dublin"),
    ("lisbon", "Europe/Lisbon"),
    ("paris", "Europe/Paris"),
    ("berlin", "Europe/Berlin"),
    ("madrid", "Europe/Madrid"),
    ("rome", "Europe/Rome"),
    ("amsterdam", "Europe/Amsterdam"),
    ("brussels", "Europe/Brussels"),
    ("zurich", "Europe/Zurich"),
    ("vienna", "Europe/Vienna"),
    ("prague", "Europe/Prague"),
    ("warsaw", "Europe/Warsaw"),
    ("stockholm", "Europe/Stockholm"),
    ("oslo", "Europe/Oslo"),
    ("copenhagen", "Europe/Copenhagen"),
    ("helsinki", "Europe/Helsinki"),
    ("athens", "Europe/Athens"),
    ("budapest", "Europe/Budapest"),
    ("moscow", "Europe/Moscow"),
    ("istanbul", "Europe/Istanbul"),
    ("kyiv", "Europe/Kyiv"),
    ("kiev", "Europe/Kyiv"),
    ("newyork", "America/New_York"),
    ("nyc", "America/New_York"),
    ("boston", "America/New_York"),
    ("miami", "America/New_York"),
    ("toronto", "America/Toronto"),
    ("montreal", "America/Toronto"),
    ("chicago", "America/Chicago"),
    ("dallas", "America/Chicago"),
    ("houston", "America/Chicago"),
    ("denver", "America/Denver"),
    ("phoenix", "America/Phoenix"),
    ("losangeles", "America/Los_Angeles"),
    ("la", "America/Los_Angeles"),
    ("seattle", "America/Los_Angeles"),
    ("sanfrancisco", "America/Los_Angeles"),
    ("sf", "America/Los_Angeles"),
    ("vancouver", "America/Vancouver"),
    ("anchorage", "America/Anchorage"),
    ("honolulu", "Pacific/Honolulu"),
    ("mexicocity", "America/Mexico_City"),
    ("saopaulo", "America/Sao_Paulo"),
    ("buenosaires", "America/Argentina/Buenos_Aires"),
    ("santiago", "America/Santiago"),
    ("bogota", "America/Bogota"),
    ("lima", "America/Lima"),
    ("cairo", "Africa/Cairo"),
    ("lagos", "Africa/Lagos"),
    ("nairobi", "Africa/Nairobi"),
    ("johannesburg", "Africa/Johannesburg"),
    ("capetown", "Africa/Johannesburg"),
    ("dubai", "Asia/Dubai"),
    ("riyadh", "Asia/Riyadh"),
    ("telaviv", "Asia/Jerusalem"),
    ("jerusalem", "Asia/Jerusalem"),
    ("tehran", "Asia/Tehran"),
    ("karachi", "Asia/Karachi"),
    ("delhi", "Asia/Kolkata"),
    ("mumbai", "Asia/Kolkata"),
    ("kolkata", "Asia/Kolkata"),
    ("bangalore", "Asia/Kolkata"),
    ("dhaka", "Asia/Dhaka"),
    ("bangkok", "Asia/Bangkok"),
    ("jakarta", "Asia/Jakarta"),
    ("singapore", "Asia/Singapore"),
    ("kualalumpur", "Asia/Kuala_Lumpur"),
    ("hongkong", "Asia/Hong_Kong"),
    ("manila", "Asia/Manila"),
    ("beijing", "Asia/Shanghai"),
    ("shanghai", "Asia/Shanghai"),
    ("taipei", "Asia/Taipei"),
    ("tokyo", "Asia/Tokyo"),
    ("osaka", "Asia/Tokyo"),
    ("seoul", "Asia/Seoul"),
    ("perth", "Australia/Perth"),
    ("adelaide", "Australia/Adelaide"),
    ("brisbane", "Australia/Brisbane"),
    ("sydney", "Australia/Sydney"),
    ("melbourne", "Australia/Melbourne"),
    ("auckland", "Pacific/Auckland"),
    ("wellington", "Pacific/Auckland"),
];

fn is_valid_iana(zone: &str) -> bool {
    TimeZone::get(zone).is_ok()
}

/// Resolve free text ("bst", "new york", "america/new_york") to an IANA zone.
pub fn resolve_zone(text: &str) -> Option<String> {
    let key: String = text
        .to_lowercase()
        .chars()
        .filter(|ch| !(is_js_whitespace(*ch) || *ch == '_' || *ch == '-'))
        .collect();
    if let Some((_, zone)) = ZONES.iter().find(|(alias, _)| *alias == key) {
        return Some((*zone).to_owned());
    }
    // IANA ids pass through (allow spaces for underscores: "america/new york")
    let mut iana = String::new();
    let mut previous_whitespace = false;
    for ch in text.trim_matches(is_js_whitespace).chars() {
        if is_js_whitespace(ch) {
            if !previous_whitespace {
                iana.push('_');
            }
            previous_whitespace = true;
        } else {
            iana.push(ch);
            previous_whitespace = false;
        }
    }
    if iana.contains('/') && is_valid_iana(&iana) {
        return Some(iana);
    }
    None
}

fn parse_time(tokens: &[String]) -> Option<(i64, i64, usize)> {
    let first = tokens.first()?;
    if first == "noon" {
        return Some((12, 0, 1));
    }
    if first == "midnight" {
        return Some((0, 0, 1));
    }

    let bytes = first.as_bytes();
    let mut index = 0;
    while index < bytes.len() && bytes[index].is_ascii_digit() && index < 2 {
        index += 1;
    }
    if index == 0 {
        return None;
    }
    // More than two digits is not matched by `\d{1,2}`.
    if index < bytes.len() && bytes[index].is_ascii_digit() {
        return None;
    }
    let mut hour: i64 = first[..index].parse().ok()?;
    let mut minute: i64 = 0;
    if index < bytes.len() && bytes[index] == b':' {
        index += 1;
        if index + 2 > bytes.len()
            || !bytes[index].is_ascii_digit()
            || !bytes[index + 1].is_ascii_digit()
        {
            return None;
        }
        minute = first[index..index + 2].parse().ok()?;
        index += 2;
    }
    let mut meridiem: Option<&str> = match &first[index..] {
        "" => None,
        "am" => Some("am"),
        "pm" => Some("pm"),
        _ => return None,
    };
    let mut consumed = 1;
    if meridiem.is_none()
        && let Some(next) = tokens.get(1)
        && (next == "am" || next == "pm")
    {
        meridiem = Some(if next == "am" { "am" } else { "pm" });
        consumed = 2;
    }
    if minute > 59 {
        return None;
    }
    if let Some(meridiem) = meridiem {
        if !(1..=12).contains(&hour) {
            return None;
        }
        if meridiem == "pm" && hour != 12 {
            hour += 12;
        }
        if meridiem == "am" && hour == 12 {
            hour = 0;
        }
    } else if hour > 23 {
        return None;
    }
    Some((hour, minute, consumed))
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TimeResult {
    /// The converted time in the target zone, e.g. "11:00 AM EST".
    pub label: String,
    /// Full picture: "4:00 PM GMT → 11:00 AM EST (next day)".
    pub sublabel: String,
    /// Clipboard payload (same as `label`).
    pub copy: String,
}

/// Lowercase and split on JS whitespace, mirroring the reference tokenizer.
fn tokenize(input: &str) -> Vec<String> {
    let lowered = js_trim(input).to_lowercase();
    let mut tokens: Vec<String> = Vec::new();
    let mut current = String::new();
    for ch in lowered.chars() {
        if is_js_whitespace(ch) {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

/// Convert "…[time] [zone] to <zone>". Returns null when the input doesn't
/// parse as a time conversion.
pub fn try_time_conversion(input: &str, ctx: &ToolsContext) -> Option<TimeResult> {
    let tokens = tokenize(input);
    let to_idx = tokens.iter().position(|token| token == "to")?;
    if to_idx == tokens.len() - 1 {
        return None;
    }

    let target_name = tokens[to_idx + 1..].join(" ");
    let target = resolve_zone(&target_name)?;
    let target_tz = TimeZone::get(&target).ok()?;

    let left = &tokens[..to_idx];
    let time = parse_time(left);
    let zone_text = match time {
        Some((_, _, consumed)) => left[consumed.min(left.len())..].join(" "),
        None => left.join(" "),
    };
    let source = if zone_text.is_empty() {
        ctx.local_zone.clone()
    } else {
        resolve_zone(&zone_text)?
    };
    let source_tz = TimeZone::get(&source).ok()?;

    let now = ctx.now_ms;
    let instant = if let Some((hour, minute, _)) = time {
        let today = timeutil::wall_parts_at(now, &source_tz)?;
        timeutil::zoned_to_utc(
            WallParts {
                h: hour,
                mi: minute,
                s: 0,
                ms: 0,
                ..today
            },
            &source_tz,
        )?
    } else {
        now
    };

    let source_text = timeutil::fmt_in_zone(instant, &source_tz)?;
    let target_text = timeutil::fmt_in_zone(instant, &target_tz)?;

    let sw = timeutil::wall_parts_at(instant, &source_tz)?;
    let tw = timeutil::wall_parts_at(instant, &target_tz)?;
    let sw_days = timeutil::day_number(sw.y, sw.mo, sw.d);
    let tw_days = timeutil::day_number(tw.y, tw.mo, tw.d);
    let day_delta = tw_days - sw_days;
    let day_suffix = if day_delta > 0 {
        " (next day)"
    } else if day_delta < 0 {
        " (previous day)"
    } else {
        ""
    };

    Some(TimeResult {
        label: target_text.clone(),
        sublabel: format!("{source_text} → {target_text}{day_suffix}"),
        copy: target_text,
    })
}

/// Allocation-free check for a standalone `to` token (any case, bounded by JS
/// whitespace or the string edges). Runs on every keystroke before any
/// parsing, so ordinary queries never allocate.
fn has_to_token(query: &str) -> bool {
    let mut previous: Option<char> = None;
    let mut chars = query.chars().peekable();
    while let Some(ch) = chars.next() {
        if (ch == 't' || ch == 'T')
            && let Some(&next) = chars.peek()
            && (next == 'o' || next == 'O')
        {
            let before_ok = previous.is_none_or(is_js_whitespace);
            chars.next();
            let after_ok = chars.peek().is_none_or(|&c| is_js_whitespace(c));
            if before_ok && after_ok {
                return true;
            }
            previous = Some('o');
            continue;
        }
        previous = Some(ch);
    }
    false
}

/// Inline search row for a confident time-zone conversion ("4pm bst to est"),
/// the same inline-answer pattern as the calculator's `125 * 1.2` → `150`.
///
/// Returns one row only when the query has an explicit time before `to` and
/// [`try_time_conversion`] succeeds. Zone-only queries ("pst to gmt",
/// "paris to london") still convert via `@time` and the Tools converter but
/// produce no inline row, keeping ordinary searches uncluttered. The
/// allocation-free [`has_to_token`] check runs first because this is
/// evaluated on every keystroke.
pub fn time_conversion_search(query: &str, ctx: &ToolsContext) -> Vec<ToolSearchCommand> {
    if !has_to_token(query) {
        return Vec::new();
    }
    let tokens = tokenize(query);
    let Some(to_idx) = tokens.iter().position(|token| token == "to") else {
        return Vec::new();
    };
    // Confident inline answer: the left side must start with an explicit
    // time, not just zone names (those convert "now" and stay out of search).
    if parse_time(&tokens[..to_idx]).is_none() {
        return Vec::new();
    }
    let Some(result) = try_time_conversion(query, ctx) else {
        return Vec::new();
    };
    let TimeResult {
        label,
        sublabel,
        copy,
    } = result;
    vec![ToolSearchCommand {
        id: "time:result".to_owned(),
        label,
        description: sublabel,
        icon: "clock".to_owned(),
        source: ToolSource::Calculator,
        keywords: vec![query.to_owned()],
        action: ToolEffect::copy_text(copy),
    }]
}

/// Host-path variant of [`time_conversion_search`] using the system clock,
/// zone and locale. The context (OS time/zone/locale lookups) is only built
/// when the query contains a `to` token, so ordinary keystrokes stay
/// allocation-free.
pub fn time_conversion_search_system(query: &str) -> Vec<ToolSearchCommand> {
    if !has_to_token(query) {
        return Vec::new();
    }
    time_conversion_search(query, &ToolsContext::system())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(now_ms: i64, zone: &str) -> ToolsContext {
        ToolsContext::new(now_ms, zone)
    }

    #[test]
    fn basic_conversion_matches_reference_example() {
        let ctx = ctx(1_797_681_600_000, "Europe/London");
        let result = try_time_conversion("4pm bst to est", &ctx).unwrap();
        assert_eq!(result.label, "11:00 AM EST");
        assert_eq!(result.sublabel, "4:00 PM GMT → 11:00 AM EST");
        assert_eq!(result.copy, "11:00 AM EST");
    }

    #[test]
    fn resolves_aliases_cities_and_iana() {
        assert_eq!(resolve_zone("BST"), Some("Europe/London".to_owned()));
        assert_eq!(
            resolve_zone("new york"),
            Some("America/New_York".to_owned())
        );
        assert_eq!(
            resolve_zone("america/new york"),
            Some("america/new_york".to_owned())
        );
        assert_eq!(resolve_zone("mars"), None);
    }

    #[test]
    fn javascript_trim_and_whitespace_semantics_are_preserved() {
        let ctx = ctx(1_797_681_600_000, "America/New_York");
        let expected = try_time_conversion("4pm est to utc", &ctx).unwrap();
        assert_eq!(
            try_time_conversion("\u{feff}4pm est to utc", &ctx),
            Some(expected.clone())
        );
        assert_eq!(
            try_time_conversion("4pm est to\u{feff}utc", &ctx),
            Some(expected)
        );
        // U+0085 is not ECMAScript whitespace and stays part of the zone name.
        assert!(try_time_conversion("4pm est to utc\u{0085}", &ctx).is_none());
        assert_eq!(
            resolve_zone("new\u{feff}york"),
            Some("America/New_York".to_owned())
        );
    }

    #[test]
    fn rejects_invalid_time_forms() {
        let ctx = ctx(1_797_681_600_000, "UTC");
        assert!(try_time_conversion("4pm to", &ctx).is_none());
        assert!(try_time_conversion("25:00 utc to est", &ctx).is_none());
        assert!(try_time_conversion("4:60 utc to est", &ctx).is_none());
        assert!(try_time_conversion("4pm utc to mars", &ctx).is_none());
    }

    #[test]
    fn inline_search_shows_confident_conversions() {
        let ctx = ctx(1_797_681_600_000, "Europe/London");

        let rows = time_conversion_search("4pm bst to est", &ctx);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "time:result");
        assert_eq!(rows[0].label, "11:00 AM EST");
        assert_eq!(rows[0].description, "4:00 PM GMT → 11:00 AM EST");
        assert_eq!(rows[0].icon, "clock");
        assert_eq!(rows[0].source, ToolSource::Calculator);
        assert_eq!(rows[0].keywords, vec!["4pm bst to est".to_owned()]);
        assert_eq!(rows[0].action, ToolEffect::copy_text("11:00 AM EST"));

        // No source zone: the local zone (Europe/London) is the source.
        let rows = time_conversion_search("16:30 to tokyo", &ctx);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "time:result");
        assert_eq!(rows[0].label, "1:30 AM GMT+9");
        assert_eq!(
            rows[0].description,
            "4:30 PM GMT → 1:30 AM GMT+9 (next day)"
        );
        assert_eq!(rows[0].action, ToolEffect::copy_text("1:30 AM GMT+9"));

        let rows = time_conversion_search("9am pst to london", &ctx);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].label, "5:00 PM GMT");
        assert_eq!(rows[0].description, "9:00 AM PST → 5:00 PM GMT");

        // Case-insensitive, like `try_time_conversion`; keywords keep the
        // raw query.
        let rows = time_conversion_search("4PM BST TO EST", &ctx);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].label, "11:00 AM EST");
        assert_eq!(rows[0].keywords, vec!["4PM BST TO EST".to_owned()]);
    }

    #[test]
    fn inline_search_rejects_queries_without_explicit_time() {
        let ctx = ctx(1_797_681_600_000, "Europe/London");
        // Zone-only conversions still work via `@time`; they just must not
        // produce an inline row.
        assert!(try_time_conversion("pst to gmt", &ctx).is_some());
        assert!(try_time_conversion("paris to london", &ctx).is_some());
        for query in [
            "pst to gmt",
            "paris to london",
            "path to file",
            "back to work",
            "4pm bst to",
            "to est",
            "est",
            "time",
            "",
        ] {
            assert!(
                time_conversion_search(query, &ctx).is_empty(),
                "expected no inline row for {query:?}"
            );
        }
    }
}
