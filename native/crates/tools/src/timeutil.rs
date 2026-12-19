//! Shared civil-time, time-zone database and locale-formatting utilities.
//!
//! The reference runs in a JavaScript engine and relies on `Date` and `Intl`.
//! This module reproduces the observable pieces used by the calculator and
//! time-zone converter with an injectable clock, local zone and locale.

use std::time::{SystemTime, UNIX_EPOCH};

use jiff::Timestamp;
use jiff::tz::TimeZone;

/// Injectable time/locale environment for calculator date math and time-zone
/// conversion. Tests and golden fixtures pass fixed values; the app can use
/// [`ToolsContext::system`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolsContext {
    /// Milliseconds since the Unix epoch (`Date.now()`).
    pub now_ms: i64,
    /// IANA identifier used as `Intl.DateTimeFormat().resolvedOptions().timeZone`.
    pub local_zone: String,
    /// BCP-47-ish locale used by `Date.prototype.toLocaleString()` (the
    /// reference passes no locale argument). `en-US` and `en-GB` are
    /// distinguished; other locales fall back to the `en-US` pattern.
    pub locale: String,
}

impl ToolsContext {
    /// Fixed clock and local zone, with `en-US` locale formatting.
    pub fn new(now_ms: i64, local_zone: impl Into<String>) -> Self {
        Self {
            now_ms,
            local_zone: local_zone.into(),
            locale: "en-US".to_owned(),
        }
    }

    pub fn with_locale(mut self, locale: impl Into<String>) -> Self {
        self.locale = locale.into();
        self
    }

    /// Current system time, local time zone and user locale.
    pub fn system() -> Self {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis() as i64)
            .unwrap_or(0);
        let system_zone = TimeZone::system();
        let local_zone = system_zone
            .iana_name()
            .or_else(|| system_zone.primary_iana_name())
            .unwrap_or("UTC")
            .to_owned();
        Self {
            now_ms,
            local_zone,
            locale: detect_system_locale(),
        }
    }

    pub(crate) fn local_time_zone(&self) -> Option<TimeZone> {
        TimeZone::get(&self.local_zone).ok()
    }
}

fn detect_system_locale() -> String {
    #[cfg(target_os = "windows")]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetUserDefaultLocaleName(lp_locale_name: *mut u16, cch_locale_name: i32) -> i32;
        }
        let mut buffer = [0u16; 85];
        // SAFETY: `buffer` is valid for writes of `buffer.len()` UTF-16 units.
        let len = unsafe { GetUserDefaultLocaleName(buffer.as_mut_ptr(), buffer.len() as i32) };
        if len > 0 {
            return String::from_utf16_lossy(&buffer[..(len as usize - 1)]);
        }
        "en-US".to_owned()
    }
    #[cfg(not(target_os = "windows"))]
    {
        for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(value) = std::env::var(key) {
                let trimmed = value.split(['.', '@']).next().unwrap_or("").trim();
                if !trimmed.is_empty() && trimmed != "C" && trimmed != "POSIX" {
                    return trimmed.replace('_', "-");
                }
            }
        }
        "en-US".to_owned()
    }
}

/// Local wall-clock fields (month is zero-based, as in JavaScript `Date`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WallParts {
    pub y: i64,
    pub mo: i64,
    pub d: i64,
    pub h: i64,
    pub mi: i64,
    pub s: i64,
    pub ms: i64,
}

fn floor_div(value: i64, divisor: i64) -> i64 {
    value.div_euclid(divisor)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year - if month <= 2 { 1 } else { 0 };
    let era = floor_div(year, 400);
    let yoe = year - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = floor_div(z, 146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += if month <= 2 { 1 } else { 0 };
    (year, month, day)
}

/// Days since 1970-01-01 for a normalized (overflow-tolerant) civil date.
pub(crate) fn day_number(year: i64, month0: i64, day: i64) -> i64 {
    let total_months = year * 12 + month0;
    let normalized_year = floor_div(total_months, 12);
    let normalized_month = total_months.rem_euclid(12) + 1;
    days_from_civil(normalized_year, normalized_month, 1) + (day - 1)
}

pub(crate) fn parts_from_epoch_ms(epoch_ms: i64) -> WallParts {
    let days = floor_div(epoch_ms, 86_400_000);
    let time_ms = epoch_ms - days * 86_400_000;
    let (year, month, day) = civil_from_days(days);
    let hour = time_ms / 3_600_000;
    let rem = time_ms % 3_600_000;
    let minute = rem / 60_000;
    let rem = rem % 60_000;
    let second = rem / 1000;
    let millisecond = rem % 1000;
    WallParts {
        y: year,
        mo: month - 1,
        d: day,
        h: hour,
        mi: minute,
        s: second,
        ms: millisecond,
    }
}

/// Pseudo-UTC epoch milliseconds for wall fields (overflow normalizes, like
/// `Date.UTC`/`MakeDate`).
pub(crate) fn epoch_ms_from_parts(parts: WallParts) -> i64 {
    let days = day_number(parts.y, parts.mo, parts.d);
    days * 86_400_000 + parts.h * 3_600_000 + parts.mi * 60_000 + parts.s * 1000 + parts.ms
}

pub(crate) fn weekday_from_days(days: i64) -> i64 {
    // 1970-01-01 was Thursday (4 with Sunday = 0).
    (days + 4).rem_euclid(7)
}

fn timestamp_from_ms(utc_ms: i64) -> Option<Timestamp> {
    Timestamp::from_millisecond(utc_ms).ok()
}

pub(crate) fn zone_offset_seconds(zone: &TimeZone, utc_ms: i64) -> Option<i64> {
    let timestamp = timestamp_from_ms(utc_ms)?;
    Some(zone.to_offset(timestamp).seconds() as i64)
}

pub(crate) struct ZoneOffsetInfo {
    pub offset_seconds: i64,
    pub abbreviation: String,
}

pub(crate) fn zone_offset_info(zone: &TimeZone, utc_ms: i64) -> Option<ZoneOffsetInfo> {
    let timestamp = timestamp_from_ms(utc_ms)?;
    let info = zone.to_offset_info(timestamp);
    Some(ZoneOffsetInfo {
        offset_seconds: info.offset().seconds() as i64,
        abbreviation: info.abbreviation().to_owned(),
    })
}

/// Wall-clock time of an instant in `zone`.
pub(crate) fn wall_parts_at(utc_ms: i64, zone: &TimeZone) -> Option<WallParts> {
    let offset_ms = zone_offset_seconds(zone, utc_ms)? * 1000;
    Some(parts_from_epoch_ms(utc_ms + offset_ms))
}

/// JavaScript local-TimeZone conversion (`Date` setters / constructors): uses
/// the Temporal-compatible disambiguation (gap -> after, fold -> earlier).
pub(crate) fn local_wall_to_utc(wall: WallParts, zone: &TimeZone) -> Option<i64> {
    // Normalize overflow fields first (MakeDate semantics).
    let normalized = parts_from_epoch_ms(epoch_ms_from_parts(wall));
    if !(-9999..=9999).contains(&normalized.y) {
        return None;
    }
    let datetime = jiff::civil::DateTime::new(
        normalized.y as i16,
        (normalized.mo + 1) as i8,
        normalized.d as i8,
        normalized.h as i8,
        normalized.mi as i8,
        normalized.s as i8,
        (normalized.ms * 1_000_000) as i32,
    )
    .ok()?;
    let timestamp = zone.to_ambiguous_timestamp(datetime).compatible().ok()?;
    Some(timestamp.as_millisecond())
}

/// Reference `zonedToUtc`: guess-and-correct exactly twice so DST transitions
/// follow the JavaScript reference algorithm.
pub(crate) fn zoned_to_utc(wall: WallParts, zone: &TimeZone) -> Option<i64> {
    let target = epoch_ms_from_parts(wall);
    let mut timestamp_ms = target;
    for _ in 0..2 {
        let observed = wall_parts_at(timestamp_ms, zone)?;
        timestamp_ms += target - epoch_ms_from_parts(observed);
    }
    Some(timestamp_ms)
}

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// `Date.prototype.toDateString()` (V8 zero-pads the day).
pub(crate) fn to_date_string(utc_ms: i64, zone: &TimeZone) -> Option<String> {
    let parts = wall_parts_at(utc_ms, zone)?;
    let days = day_number(parts.y, parts.mo, parts.d);
    let weekday = WEEKDAYS[weekday_from_days(days) as usize];
    let month = MONTHS[usize::try_from(parts.mo).ok()?];
    Some(format!("{weekday} {month} {:02} {}", parts.d, parts.y))
}

fn is_day_first_locale(locale: &str) -> bool {
    let lower = locale.to_ascii_lowercase();
    ["en-gb", "en-au", "en-nz", "en-ie", "en-in"]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
        || !lower.starts_with("en")
}

/// `Date.prototype.toLocaleString()` for the injectable locale context.
pub(crate) fn to_locale_string(utc_ms: i64, zone: &TimeZone, locale: &str) -> Option<String> {
    let parts = wall_parts_at(utc_ms, zone)?;
    if is_day_first_locale(locale) {
        Some(format!(
            "{:02}/{:02}/{:04}, {:02}:{:02}:{:02}",
            parts.d,
            parts.mo + 1,
            parts.y,
            parts.h,
            parts.mi,
            parts.s
        ))
    } else {
        let hour12 = match parts.h % 12 {
            0 => 12,
            hour => hour,
        };
        let meridiem = if parts.h < 12 { "AM" } else { "PM" };
        Some(format!(
            "{}/{}/{}, {}:{:02}:{:02} {meridiem}",
            parts.mo + 1,
            parts.d,
            parts.y,
            hour12,
            parts.mi,
            parts.s
        ))
    }
}

#[derive(Clone, Copy)]
enum UsZoneFamily {
    Eastern,
    Central,
    Mountain,
    Pacific,
    Atlantic,
    Alaska,
    HawaiiAleutian,
    Hawaii,
}

fn us_zone_family(name: &str) -> Option<UsZoneFamily> {
    use UsZoneFamily::*;
    Some(match name {
        "America/Cancun"
        | "America/Cayman"
        | "America/Coral_Harbour"
        | "America/Atikokan"
        | "America/Detroit"
        | "America/Grand_Turk"
        | "America/Indiana/Marengo"
        | "America/Indiana/Petersburg"
        | "America/Indiana/Vevay"
        | "America/Indiana/Vincennes"
        | "America/Indiana/Winamac"
        | "America/Indianapolis"
        | "America/Iqaluit"
        | "America/Jamaica"
        | "America/Kentucky/Monticello"
        | "America/Louisville"
        | "America/Nassau"
        | "America/New_York"
        | "America/Panama"
        | "America/Port-au-Prince"
        | "America/Toronto" => Eastern,
        "America/Bahia_Banderas"
        | "America/Belize"
        | "America/Chicago"
        | "America/Chihuahua"
        | "America/Costa_Rica"
        | "America/El_Salvador"
        | "America/Guatemala"
        | "America/Indiana/Knox"
        | "America/Indiana/Tell_City"
        | "America/Matamoros"
        | "America/Menominee"
        | "America/Merida"
        | "America/Managua"
        | "America/Mexico_City"
        | "America/Monterrey"
        | "America/North_Dakota/Beulah"
        | "America/North_Dakota/Center"
        | "America/North_Dakota/New_Salem"
        | "America/Ojinaga"
        | "America/Rankin_Inlet"
        | "America/Regina"
        | "America/Resolute"
        | "America/Swift_Current"
        | "America/Tegucigalpa"
        | "America/Winnipeg" => Central,
        "America/Boise"
        | "America/Cambridge_Bay"
        | "America/Ciudad_Juarez"
        | "America/Creston"
        | "America/Dawson_Creek"
        | "America/Denver"
        | "America/Edmonton"
        | "America/Fort_Nelson"
        | "America/Inuvik"
        | "America/Phoenix" => Mountain,
        "America/Los_Angeles" | "America/Tijuana" | "America/Vancouver" => Pacific,
        "America/Anguilla"
        | "America/Antigua"
        | "America/Aruba"
        | "America/Barbados"
        | "America/Blanc-Sablon"
        | "America/Curacao"
        | "America/Dominica"
        | "America/Glace_Bay"
        | "America/Goose_Bay"
        | "America/Grenada"
        | "America/Guadeloupe"
        | "America/Halifax"
        | "America/Kralendijk"
        | "America/Lower_Princes"
        | "America/Marigot"
        | "America/Martinique"
        | "America/Moncton"
        | "America/Montserrat"
        | "America/Port_of_Spain"
        | "America/Puerto_Rico"
        | "America/Santo_Domingo"
        | "America/St_Barthelemy"
        | "America/St_Kitts"
        | "America/St_Lucia"
        | "America/St_Thomas"
        | "America/St_Vincent"
        | "America/Thule"
        | "America/Tortola"
        | "Atlantic/Bermuda" => Atlantic,
        "America/Anchorage" | "America/Juneau" | "America/Metlakatla" | "America/Nome"
        | "America/Sitka" | "America/Yakutat" => Alaska,
        "America/Adak" => HawaiiAleutian,
        "Pacific/Honolulu" => Hawaii,
        _ => return None,
    })
}

fn us_zone_abbreviation(family: UsZoneFamily, offset_seconds: i64) -> Option<&'static str> {
    use UsZoneFamily::*;
    Some(match (family, offset_seconds) {
        (Eastern, -18000) => "EST",
        (Eastern, -14400) => "EDT",
        (Central, -21600) => "CST",
        (Central, -18000) => "CDT",
        (Mountain, -25200) => "MST",
        (Mountain, -21600) => "MDT",
        (Pacific, -28800) => "PST",
        (Pacific, -25200) => "PDT",
        (Atlantic, -14400) => "AST",
        (Atlantic, -10800) => "ADT",
        (Alaska, -32400) => "AKST",
        (Alaska, -28800) => "AKDT",
        (HawaiiAleutian, -36000) => "HAST",
        (HawaiiAleutian, -32400) => "HADT",
        (Hawaii, -36000) => "HST",
        _ => return None,
    })
}

fn format_gmt_offset(offset_seconds: i64, include_zero_plus: bool) -> String {
    if offset_seconds == 0 {
        return if include_zero_plus {
            "GMT+0".to_owned()
        } else {
            "GMT".to_owned()
        };
    }
    let sign = if offset_seconds < 0 { '-' } else { '+' };
    let total_minutes = offset_seconds.abs() / 60;
    let hours = total_minutes / 60;
    let minutes = total_minutes % 60;
    if minutes == 0 {
        format!("GMT{sign}{hours}")
    } else {
        format!("GMT{sign}{hours}:{minutes:02}")
    }
}

/// `Intl.DateTimeFormat('en-US', {timeZone, hour:'numeric', minute:'2-digit',
/// hour12:true, timeZoneName:'short'})` minus the time portion.
pub(crate) fn short_zone_name(zone: &TimeZone, utc_ms: i64) -> Option<String> {
    let info = zone_offset_info(zone, utc_ms)?;
    let primary = zone.primary_iana_name();
    let iana = zone.iana_name();
    let family = primary
        .and_then(us_zone_family)
        .or_else(|| iana.and_then(us_zone_family));
    if let Some(family) = family
        && let Some(abbreviation) = us_zone_abbreviation(family, info.offset_seconds)
    {
        return Some(abbreviation.to_owned());
    }
    if info.abbreviation == "UTC" {
        return Some("UTC".to_owned());
    }
    let canonical = primary.or(iana).unwrap_or("");
    if matches!(canonical, "UTC" | "Etc/UTC") {
        return Some("UTC".to_owned());
    }
    if info.abbreviation == "GMT" {
        return Some("GMT".to_owned());
    }
    if canonical == "Antarctica/Troll" && info.offset_seconds == 0 {
        return Some("GMT".to_owned());
    }
    if matches!(canonical, "GMT" | "Etc/GMT") {
        return Some("UTC".to_owned());
    }
    Some(format_gmt_offset(info.offset_seconds, true))
}

/// `Intl.DateTimeFormat('en-US', {timeZone, hour:'numeric', minute:'2-digit',
/// hour12:true, timeZoneName:'short'}).format(date)` with U+202F normalized to
/// a space, as in the reference.
pub(crate) fn fmt_in_zone(utc_ms: i64, zone: &TimeZone) -> Option<String> {
    let parts = wall_parts_at(utc_ms, zone)?;
    let hour12 = match parts.h % 12 {
        0 => 12,
        hour => hour,
    };
    let meridiem = if parts.h < 12 { "AM" } else { "PM" };
    let zone_name = short_zone_name(zone, utc_ms)?;
    Some(format!("{hour12}:{:02} {meridiem} {zone_name}", parts.mi))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_round_trips() {
        let parts = WallParts {
            y: 2026,
            mo: 11,
            d: 19,
            h: 13,
            mi: 5,
            s: 9,
            ms: 123,
        };
        let ms = epoch_ms_from_parts(parts);
        assert_eq!(parts_from_epoch_ms(ms), parts);
        assert_eq!(day_number(2026, 11, 19), 20_806);
    }

    #[test]
    fn weekday_and_date_string_match_reference() {
        let zone = TimeZone::get("America/New_York").unwrap();
        let ms = 1_797_681_600_000; // 2026-12-19T12:00:00Z
        assert_eq!(
            to_date_string(ms, &zone).as_deref(),
            Some("Sat Dec 19 2026")
        );
        assert_eq!(
            to_locale_string(ms, &zone, "en-US").as_deref(),
            Some("12/19/2026, 7:00:00 AM")
        );
        assert_eq!(
            to_locale_string(ms, &zone, "en-GB").as_deref(),
            Some("19/12/2026, 07:00:00")
        );
    }
}
