//! Differential tests against outputs generated from the live reference
//! TypeScript modules (`tests/reference/generate_tools_golden.mjs`).

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use commandeer_tools::{
    CalcResult, CurrencyRates, TimeResult, ToolsContext, evaluate_smart, resolve_zone,
    try_time_conversion,
};
use serde_json::Value;

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn load_fixture(name: &str) -> Value {
    let raw = fs::read_to_string(fixture_path(name))
        .unwrap_or_else(|error| panic!("failed to read fixture {name}: {error}"));
    serde_json::from_str(&raw)
        .unwrap_or_else(|error| panic!("failed to parse fixture {name}: {error}"))
}

fn array_field<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_else(|| panic!("expected array field {key:?}"))
}

fn rates_fixtures(fixture: &Value) -> HashMap<String, CurrencyRates> {
    fixture["ratesFixtures"]
        .as_object()
        .expect("ratesFixtures object")
        .iter()
        .map(|(key, value)| {
            (
                key.clone(),
                serde_json::from_value::<CurrencyRates>(value.clone())
                    .expect("valid CurrencyRates fixture"),
            )
        })
        .collect()
}

fn context_from(fixture: &Value, name: &str) -> ToolsContext {
    let value = &fixture["contexts"][name];
    ToolsContext {
        now_ms: value["nowMs"].as_i64().expect("nowMs"),
        local_zone: value["localZone"].as_str().expect("localZone").to_owned(),
        locale: value["locale"].as_str().expect("locale").to_owned(),
    }
}

fn calc_result_json(value: Option<CalcResult>) -> Value {
    match value {
        Some(result) => serde_json::to_value(result).expect("serialize CalcResult"),
        None => Value::Null,
    }
}

fn time_result_json(value: Option<TimeResult>) -> Value {
    match value {
        Some(result) => serde_json::to_value(result).expect("serialize TimeResult"),
        None => Value::Null,
    }
}

#[test]
fn math_and_unit_cases_match_live_reference() {
    let fixture = load_fixture("tools.golden.json");
    let rates = rates_fixtures(&fixture);
    let ctx = context_from(&fixture, "main");
    for case in array_field(&fixture, "mathCases") {
        let id = case["id"].as_str().expect("id");
        let input = case["input"].as_str().expect("input");
        let supplied = case["ratesKey"]
            .as_str()
            .map(|key| rates.get(key).expect("rates fixture"));
        let actual = evaluate_smart(input, supplied, &ctx);
        assert_eq!(
            calc_result_json(actual),
            case["expected"],
            "{id}: input {input:?}"
        );
    }
}

#[test]
fn date_cases_match_live_reference() {
    let fixture = load_fixture("tools.golden.json");
    for case in array_field(&fixture, "dateCases") {
        let id = case["id"].as_str().expect("id");
        let input = case["input"].as_str().expect("input");
        let ctx = context_from(&fixture, case["context"].as_str().expect("context"));
        let actual = evaluate_smart(input, None, &ctx);
        assert_eq!(
            calc_result_json(actual),
            case["expected"],
            "{id}: context {:?}, input {input:?}",
            case["context"]
        );
    }
}

#[test]
fn timezone_cases_match_live_reference() {
    let fixture = load_fixture("tools.golden.json");
    for case in array_field(&fixture, "timezoneCases") {
        let id = case["id"].as_str().expect("id");
        let input = case["input"].as_str().expect("input");
        let ctx = context_from(&fixture, case["context"].as_str().expect("context"));
        let actual = try_time_conversion(input, &ctx);
        assert_eq!(
            time_result_json(actual),
            case["expected"],
            "{id}: context {:?}, input {input:?}",
            case["context"]
        );
    }
}

#[test]
fn every_reference_zone_alias_matches_live_reference() {
    let fixture = load_fixture("tools.golden.json");
    let ctx = context_from(&fixture, "main");
    for case in array_field(&fixture, "aliasCases") {
        let alias = case["alias"].as_str().expect("alias");
        let zone = case["zone"].as_str().expect("zone");
        let input = case["input"].as_str().expect("input");
        assert_eq!(
            resolve_zone(alias),
            Some(zone.to_owned()),
            "alias resolution {alias:?}"
        );
        let actual = try_time_conversion(input, &ctx);
        assert_eq!(
            time_result_json(actual),
            case["expected"],
            "alias {alias:?} input {input:?}"
        );
    }
}

#[test]
fn all_iana_zone_short_names_match_live_reference() {
    let fixture = load_fixture("tools.golden.json");
    let winter_ms = 1_768_478_400_000_i64; // 2026-01-15T12:00:00Z
    let summer_ms = 1_784_116_800_000_i64; // 2026-07-15T12:00:00Z
    let mut mismatches = Vec::new();
    for case in array_field(&fixture, "zoneShortCases") {
        let id = case["id"].as_str().expect("id");
        let input = case["input"].as_str().expect("input");
        let now_ms = if id.starts_with("zone-short:winter:") {
            winter_ms
        } else if id.starts_with("zone-short:summer:") {
            summer_ms
        } else {
            panic!("unexpected id {id}");
        };
        let ctx = ToolsContext::new(now_ms, "UTC");
        let actual = try_time_conversion(input, &ctx);
        let actual_json = time_result_json(actual);
        if actual_json != case["expected"] {
            mismatches.push(format!(
                "{id}: input {input:?}\n  actual:   {actual_json}\n  expected: {}",
                case["expected"]
            ));
        }
    }
    assert!(
        mismatches.is_empty(),
        "{} zone-short mismatches (first 30):\n{}",
        mismatches.len(),
        mismatches
            .iter()
            .take(30)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
