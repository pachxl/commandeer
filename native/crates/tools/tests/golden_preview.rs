//! Enables the parent `ranking.golden.json` `previewCases` suite through the
//! tools crate's compact direct `@calc` / `@time` live-preview API.

use std::fs;
use std::path::PathBuf;

use commandeer_tools::{
    LivePreview, ToolsContext, calc_preview, compute_tools_preview, preview_at_query, time_preview,
};
use serde_json::Value;

fn parent_ranking_fixture() -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("fixtures")
        .join("ranking.golden.json");
    let raw = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()));
    serde_json::from_str(&raw)
        .unwrap_or_else(|error| panic!("failed to parse {}: {error}", path.display()))
}

fn preview_json(preview: Option<LivePreview>) -> Value {
    match preview {
        Some(preview) => serde_json::to_value(preview).expect("serialize LivePreview"),
        None => Value::Null,
    }
}

#[test]
fn parent_preview_cases_match_reference_through_direct_api() {
    let fixture = parent_ranking_fixture();
    let cases = fixture["previewCases"]
        .as_array()
        .expect("previewCases array");
    assert!(!cases.is_empty());
    let now_ms = fixture["frecency"]["nowMs"]
        .as_i64()
        .unwrap_or(1_797_681_600_000);
    let ctx = ToolsContext::new(now_ms, "UTC");

    for case in cases {
        let id = case["id"].as_str().expect("id");
        let params = &case["params"];
        assert!(
            params["currentStep"].is_null(),
            "{id}: parent preview case unexpectedly supplies a step"
        );
        let calc_mode = params["calcMode"].as_bool().unwrap_or(false);
        let calc_query = params["calcQuery"].as_str().unwrap_or("");
        let time_mode = params["timeMode"].as_bool().unwrap_or(false);
        let time_query = params["timeQuery"].as_str().unwrap_or("");

        let actual = if calc_mode && !calc_query.is_empty() {
            calc_preview(calc_query, &ctx, None)
        } else if time_mode && !time_query.is_empty() {
            time_preview(time_query, &ctx)
        } else {
            None
        };
        assert_eq!(
            preview_json(actual.clone()),
            case["expected"],
            "{id}: params {params}"
        );
        let modular =
            compute_tools_preview(calc_mode, calc_query, time_mode, time_query, &ctx, None);
        assert_eq!(
            preview_json(modular),
            case["expected"],
            "{id}: compute_tools_preview"
        );

        // For @calc/@time root queries, the shorthand parser yields the same
        // preview record without the caller re-parsing modes.
        let query = params["query"].as_str().unwrap_or("");
        let direct = preview_at_query(query, &ctx, None);
        assert_eq!(
            preview_json(direct),
            case["expected"],
            "{id}: preview_at_query({query:?})"
        );
    }
}
