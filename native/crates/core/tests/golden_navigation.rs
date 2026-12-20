mod common;

use std::collections::HashMap;
use std::sync::Arc;

use commandeer_core::palette::{
    self, Effect, PaletteAction, PaletteState, RequestId, StepKind, StepResult,
};
use serde_json::{Value, json};

use common::{
    array_field, cache_key_for_step_id, load_fixture, normalize_state, palette_action_from_json,
    palette_command, palette_item, step_from_json, step_result_from_json, str_field,
};

struct LateHarness {
    state: PaletteState,
    step_requests: HashMap<String, RequestId>,
    folder_requests: HashMap<String, RequestId>,
    find_requests: HashMap<String, RequestId>,
    provider_requests: HashMap<String, RequestId>,
    folder_counter: usize,
}

impl LateHarness {
    fn new() -> Self {
        Self {
            state: palette::initial_state(),
            step_requests: HashMap::new(),
            folder_requests: HashMap::new(),
            find_requests: HashMap::new(),
            provider_requests: HashMap::new(),
            folder_counter: 0,
        }
    }

    fn bind_auto_requests(&mut self, effects: &[Effect]) {
        for effect in effects {
            if let Effect::LoadFolderItems { request, .. } = effect {
                self.folder_counter += 1;
                self.folder_requests
                    .insert(format!("folder-load-{}", self.folder_counter), *request);
            }
        }
    }

    fn apply(&mut self, action: PaletteAction) -> Vec<Effect> {
        let effects = self.state.apply(action);
        self.bind_auto_requests(&effects);
        effects
    }

    fn capture_step_request(&mut self, label: Option<&str>, effects: &[Effect]) {
        let Some(label) = label else {
            return;
        };
        if let Some(request) = effects.iter().find_map(|effect| match effect {
            Effect::LoadStepItems { request, .. } => Some(*request),
            _ => None,
        }) {
            self.step_requests.insert(label.to_owned(), request);
        }
    }

    fn handle(&mut self, event: &Value) -> String {
        let kind = str_field(event, "type");
        match kind {
            "typeQuery" => {
                let query = str_field(event, "query").to_owned();
                let effects = self.apply(PaletteAction::SetQuery { query });
                let started_folder = effects
                    .iter()
                    .any(|effect| matches!(effect, Effect::LoadFolderItems { .. }));
                if started_folder {
                    "request-started".to_owned()
                } else {
                    "query-typed".to_owned()
                }
            }
            "pushStep" => {
                let step_json = &event["step"];
                let loadable = step_json
                    .get("loadable")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mut step = step_from_json(step_json, StepKind::List);
                step.capabilities.has_load = loadable;
                let effects = self.apply(PaletteAction::PushStep { step });
                let label = event.get("request").and_then(Value::as_str);
                self.capture_step_request(label, &effects);
                if label.is_some() {
                    "request-started".to_owned()
                } else {
                    "step-pushed".to_owned()
                }
            }
            "popStep" => {
                let effects = self.apply(PaletteAction::PopStep);
                self.capture_step_request(event.get("request").and_then(Value::as_str), &effects);
                "popped".to_owned()
            }
            "replaceStep" => {
                let step_json = &event["step"];
                let loadable = step_json
                    .get("loadable")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mut step = step_from_json(step_json, StepKind::List);
                step.capabilities.has_load = loadable;
                let preserve_selection = event
                    .get("preserveSelection")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let effects = self.apply(PaletteAction::ReplaceStep {
                    step,
                    preserve_selection,
                });
                let label = event.get("request").and_then(Value::as_str);
                self.capture_step_request(label, &effects);
                if label.is_some() {
                    "request-started".to_owned()
                } else {
                    "step-replaced".to_owned()
                }
            }
            "setSelection" => {
                let index = event["index"].as_i64().expect("selection index");
                self.apply(PaletteAction::SetSelection { index });
                "selection-set".to_owned()
            }
            "setItems" => {
                let target = cache_key_for_step_id(str_field(event, "stepId"));
                let items: Vec<palette::PaletteItem> = array_field(event, "items")
                    .iter()
                    .map(palette_item)
                    .collect();
                let preserve_selection = event
                    .get("preserveSelection")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                self.apply(PaletteAction::SetItems {
                    target,
                    items,
                    preserve_selection,
                });
                "items-set".to_owned()
            }
            "reloadStep" => {
                let has_load = self
                    .state
                    .current_step()
                    .is_some_and(|step| step.capabilities.has_load);
                let label = event.get("request").and_then(Value::as_str);
                if !has_load || label.is_none() {
                    return "no-loadable-current-step".to_owned();
                }
                let effects = self.apply(PaletteAction::ReloadStep);
                self.capture_step_request(label, &effects);
                "request-started".to_owned()
            }
            "resolveStep" => {
                let label = str_field(event, "request");
                let Some(&request) = self.step_requests.get(label) else {
                    return "ignored-stale".to_owned();
                };
                let current = self
                    .state
                    .requests
                    .step_load
                    .as_ref()
                    .is_some_and(|active| {
                        active.id == request
                            && active.session == self.state.session_id
                            && active.step_instance == self.state.current_step_instance()
                    });
                let items: Vec<palette::PaletteItem> = array_field(event, "items")
                    .iter()
                    .map(palette_item)
                    .collect();
                self.apply(PaletteAction::CompleteStepLoad {
                    request,
                    result: Ok(items),
                });
                if current {
                    "accepted".to_owned()
                } else {
                    "ignored-stale".to_owned()
                }
            }
            "rejectStep" => {
                let label = str_field(event, "request");
                let Some(&request) = self.step_requests.get(label) else {
                    return "ignored-stale".to_owned();
                };
                let current = self
                    .state
                    .requests
                    .step_load
                    .as_ref()
                    .is_some_and(|active| {
                        active.id == request
                            && active.session == self.state.session_id
                            && active.step_instance == self.state.current_step_instance()
                    });
                self.apply(PaletteAction::CompleteStepLoad {
                    request,
                    result: Err(str_field(event, "error").to_owned()),
                });
                if current {
                    "accepted".to_owned()
                } else {
                    "ignored-stale".to_owned()
                }
            }
            "findTimerFires" => {
                let Some(active) = self.state.requests.global_find.as_ref() else {
                    return "no-pending-timer".to_owned();
                };
                let request = active.id;
                let label = str_field(event, "request").to_owned();
                self.find_requests.insert(label, request);
                "request-started".to_owned()
            }
            "resolveFind" => {
                let label = str_field(event, "request");
                let Some(&request) = self.find_requests.get(label) else {
                    return "ignored-stale".to_owned();
                };
                let current = self
                    .state
                    .requests
                    .global_find
                    .as_ref()
                    .is_some_and(|active| {
                        active.id == request && active.session == self.state.session_id
                    });
                let items: Vec<palette::PaletteItem> = array_field(event, "items")
                    .iter()
                    .map(palette_item)
                    .collect();
                self.apply(PaletteAction::CompleteGlobalFind {
                    request,
                    result: Ok(items),
                });
                if current {
                    "accepted".to_owned()
                } else {
                    "ignored-stale".to_owned()
                }
            }
            "rejectFind" => {
                let label = str_field(event, "request");
                let Some(&request) = self.find_requests.get(label) else {
                    return "ignored-stale".to_owned();
                };
                let current = self
                    .state
                    .requests
                    .global_find
                    .as_ref()
                    .is_some_and(|active| {
                        active.id == request && active.session == self.state.session_id
                    });
                self.apply(PaletteAction::CompleteGlobalFind {
                    request,
                    result: Err(str_field(event, "error").to_owned()),
                });
                if current {
                    "accepted".to_owned()
                } else {
                    "ignored-stale".to_owned()
                }
            }
            "focusRefocus" => {
                self.apply(PaletteAction::PaletteShown);
                "folder-cache-cleared".to_owned()
            }
            "resolveFolder" => {
                let label = str_field(event, "request");
                let Some(&request) = self.folder_requests.get(label) else {
                    return "ignored-stale".to_owned();
                };
                let current = self
                    .state
                    .requests
                    .folder_load
                    .as_ref()
                    .is_some_and(|active| {
                        active.id == request && active.session == self.state.session_id
                    });
                let items: Vec<palette::PaletteItem> = array_field(event, "items")
                    .iter()
                    .map(palette_item)
                    .collect();
                self.apply(PaletteAction::CompleteFolderLoad {
                    request,
                    result: Ok(items),
                });
                if current {
                    "accepted".to_owned()
                } else {
                    "ignored-stale".to_owned()
                }
            }
            "rejectFolder" => {
                let label = str_field(event, "request");
                let Some(&request) = self.folder_requests.get(label) else {
                    return "ignored-stale".to_owned();
                };
                let current = self
                    .state
                    .requests
                    .folder_load
                    .as_ref()
                    .is_some_and(|active| {
                        active.id == request && active.session == self.state.session_id
                    });
                self.apply(PaletteAction::CompleteFolderLoad {
                    request,
                    result: Err(str_field(event, "error").to_owned()),
                });
                if current {
                    "accepted".to_owned()
                } else {
                    "ignored-stale".to_owned()
                }
            }
            "providerTimerFires" => {
                let Some(active) = self.state.requests.provider_search.as_ref() else {
                    return "no-pending-timer".to_owned();
                };
                let request = active.id;
                let label = str_field(event, "request").to_owned();
                self.provider_requests.insert(label, request);
                "request-started".to_owned()
            }
            "resolveProvider" => {
                let label = str_field(event, "request");
                let Some(&request) = self.provider_requests.get(label) else {
                    return "ignored-stale".to_owned();
                };
                let current = self
                    .state
                    .requests
                    .provider_search
                    .as_ref()
                    .is_some_and(|active| {
                        active.id == request && active.session == self.state.session_id
                    });
                let commands: Vec<Arc<palette::Command>> = array_field(event, "commands")
                    .iter()
                    .map(|command| Arc::new(palette_command(command)))
                    .collect();
                self.apply(PaletteAction::CompleteProviderSearch {
                    request,
                    result: Ok(commands),
                });
                if current {
                    "accepted".to_owned()
                } else {
                    "ignored-stale".to_owned()
                }
            }
            "rejectProvider" => {
                let label = str_field(event, "request");
                let Some(&request) = self.provider_requests.get(label) else {
                    return "ignored-stale-error".to_owned();
                };
                let current = self
                    .state
                    .requests
                    .provider_search
                    .as_ref()
                    .is_some_and(|active| {
                        active.id == request && active.session == self.state.session_id
                    });
                self.apply(PaletteAction::CompleteProviderSearch {
                    request,
                    result: Err(str_field(event, "error").to_owned()),
                });
                if current {
                    "current-error-ignored".to_owned()
                } else {
                    "ignored-stale-error".to_owned()
                }
            }
            other => panic!("unhandled late-result event type {other:?}"),
        }
    }
}

#[test]
fn reducer_traces_match_reference_initial_and_event_states() {
    let fixture = load_fixture("navigation.golden.json");
    for trace in array_field(&fixture, "reducerTraces") {
        let id = str_field(trace, "id");
        let mut state = palette::initial_state();
        assert_eq!(
            normalize_state(&state),
            trace["initial"],
            "{id}: initial state"
        );
        for (index, record) in array_field(trace, "events").iter().enumerate() {
            let action = palette_action_from_json(&record["action"]);
            state.apply(action);
            assert_eq!(
                normalize_state(&state),
                record["expected"],
                "{id}: event {index} ({})",
                record["action"]["type"]
            );
        }
    }
}

#[test]
fn clamp_cases_match_reference() {
    let fixture = load_fixture("navigation.golden.json");
    for case in array_field(&fixture, "clampCases") {
        let index = case["index"].as_i64().expect("index");
        let item_count = case["itemCount"].as_u64().expect("itemCount") as usize;
        let expected = case["expectedClamped"].as_u64().expect("clamped") as usize;
        assert_eq!(
            palette::clamp_selection_index(index, item_count),
            expected,
            "clamp({index}, {item_count})"
        );
    }
}

#[test]
fn selection_clamp_trace_matches_reference_and_visible_cap() {
    let fixture = load_fixture("navigation.golden.json");
    let trace = &fixture["selectionClampTrace"];
    let id = str_field(trace, "id");
    let mut state = palette::initial_state();
    for (index, event) in array_field(trace, "events").iter().enumerate() {
        match str_field(event, "kind") {
            "action" => {
                let action = palette_action_from_json(&event["action"]);
                state.apply(action);
                assert_eq!(
                    normalize_state(&state),
                    event["expected"],
                    "{id}: event {index} action"
                );
            }
            "render-clamp" => {
                let visible_count = event["visibleCount"].as_u64().expect("visibleCount") as usize;
                let raw = state.selected_index as u64;
                assert_eq!(
                    raw,
                    event["rawSelectedIndex"].as_u64().expect("raw index"),
                    "{id}: event {index} raw selected index"
                );
                let clamped = state.clamped_selection(visible_count);
                assert_eq!(
                    clamped as u64,
                    event["expectedClampedIndex"]
                        .as_u64()
                        .expect("expected clamped"),
                    "{id}: event {index} clamped index"
                );
                let would_dispatch = if state.selected_index == clamped {
                    json!([])
                } else {
                    json!([{ "type": "SET_SELECTION", "index": clamped }])
                };
                assert_eq!(
                    would_dispatch, event["wouldDispatch"],
                    "{id}: event {index} wouldDispatch"
                );
                if state.selected_index != clamped {
                    state.apply(PaletteAction::SetSelection {
                        index: clamped as i64,
                    });
                }
            }
            other => panic!("unknown clamp trace event {other:?}"),
        }
    }

    assert_eq!(palette::MAX_VISIBLE_ITEMS, 50);
    let items: Vec<palette::PaletteItem> = (0..60)
        .map(|index| palette::PaletteItem::new(format!("r{index}"), format!("r{index}"), "script"))
        .collect();
    assert_eq!(
        palette::visible_slice(&items).len(),
        palette::MAX_VISIBLE_ITEMS
    );
}

#[test]
fn step_result_traces_match_reference_transitions_and_effects() {
    let fixture = load_fixture("navigation.golden.json");
    for trace in array_field(&fixture, "stepResultTraces") {
        let id = str_field(trace, "id");
        let result = step_result_from_json(&trace["result"]);
        let preserve_selection = trace["opts"]
            .get("preserveSelectionOnReplace")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut state = palette::initial_state();

        match result.clone() {
            StepResult::Done => {
                state.query = "pending".to_owned();
                state.loading = true;
                state.error = Some("pending".to_owned());
                state.apply(PaletteAction::PushStep {
                    step: palette::Step::new("pending", "Pending", "Search...", StepKind::List),
                });
                let effects = palette::apply_step_result(&mut state, result, preserve_selection);
                assert_eq!(
                    normalize_state(&state),
                    normalize_state(&palette::initial_state()),
                    "{id}: done resets state"
                );
                assert_eq!(effects, vec![Effect::HidePalette], "{id}: done hides");
            }
            StepResult::Push(step) => {
                let effects = palette::apply_step_result(&mut state, result, preserve_selection);
                assert_eq!(
                    state.current_step().map(|current| current.id.as_str()),
                    Some(step.id.as_str()),
                    "{id}: pushed step"
                );
                assert_eq!(
                    state.current_step().map(|current| current.label.as_str()),
                    Some(step.label.as_str()),
                    "{id}: pushed label"
                );
                assert!(
                    !effects.contains(&Effect::HidePalette),
                    "{id}: push must not hide"
                );
            }
            StepResult::Replace(step) => {
                state.query = "tool2".to_owned();
                state.selected_index = 1;
                let effects = palette::apply_step_result(&mut state, result, preserve_selection);
                assert_eq!(
                    state.current_step().map(|current| current.id.as_str()),
                    Some(step.id.as_str()),
                    "{id}: replaced step"
                );
                assert_eq!(
                    state.current_step().map(|current| current.label.as_str()),
                    Some(step.label.as_str()),
                    "{id}: replaced label"
                );
                if preserve_selection {
                    assert_eq!(state.query, "tool2", "{id}: preserve query");
                    assert_eq!(state.selected_index, 1, "{id}: preserve selection");
                } else {
                    assert_eq!(state.query, "", "{id}: reset query");
                    assert_eq!(state.selected_index, 0, "{id}: reset selection");
                }
                assert!(
                    !effects.contains(&Effect::HidePalette),
                    "{id}: replace must not hide"
                );
            }
            StepResult::Pop => {
                let effects = palette::apply_step_result(&mut state, result, preserve_selection);
                assert!(state.step_stack.is_empty(), "{id}: pop empties stack");
                assert!(
                    !effects.contains(&Effect::HidePalette),
                    "{id}: pop must not hide"
                );
            }
            StepResult::Stay => {
                let before = normalize_state(&state);
                let effects = palette::apply_step_result(&mut state, result, preserve_selection);
                assert!(effects.is_empty(), "{id}: stay has no effects");
                assert_eq!(normalize_state(&state), before, "{id}: stay is a no-op");
            }
        }
    }
}

#[test]
fn step_result_hide_error_is_host_owned_while_core_emits_reset_and_hide() {
    let fixture = load_fixture("navigation.golden.json");
    let trace = array_field(&fixture, "stepResultTraces")
        .iter()
        .find(|trace| trace["id"] == "done-hide-error-still-dispatches-reset")
        .expect("done hide-error fixture");
    assert_eq!(trace["expected"]["error"], "hide-failed");
    assert_eq!(
        trace["expected"]["ops"],
        json!(["dispatch:RESET", "window.hide"])
    );

    // The pure core always resets and then emits HidePalette; propagating an OS
    // hide failure after that effect is the host adapter's responsibility.
    let mut state = palette::initial_state();
    state.query = "pending".to_owned();
    let effects = palette::apply_step_result(&mut state, StepResult::Done, false);
    assert_eq!(
        normalize_state(&state),
        normalize_state(&palette::initial_state())
    );
    assert_eq!(effects, vec![Effect::HidePalette]);
}

#[test]
fn late_result_scenarios_match_reference_state_outcomes_and_provider_ids() {
    let fixture = load_fixture("navigation.golden.json");
    for scenario in array_field(&fixture, "lateResultScenarios") {
        let id = str_field(scenario, "id");
        let mut harness = LateHarness::new();
        for (index, record) in array_field(scenario, "events").iter().enumerate() {
            let event = &record["event"];
            let expected = &record["expected"];
            let outcome = harness.handle(event);
            assert_eq!(
                outcome,
                str_field(expected, "outcome"),
                "{id}: event {index} ({}) outcome",
                event["type"]
            );
            assert_eq!(
                normalize_state(&harness.state),
                expected["state"],
                "{id}: event {index} ({}) state",
                event["type"]
            );
            if let Some(expected_provider_ids) = expected.get("providerCommandIds") {
                let actual_ids: Vec<&str> = harness
                    .state
                    .provider_commands
                    .iter()
                    .map(|command| command.id.as_str())
                    .collect();
                assert_eq!(
                    json!(actual_ids),
                    *expected_provider_ids,
                    "{id}: event {index} ({}) providerCommandIds",
                    event["type"]
                );
            }
        }
    }
}

#[test]
fn fixture_meta_documents_late_result_model_and_reference() {
    let fixture = load_fixture("navigation.golden.json");
    let meta = &fixture["meta"];
    assert_eq!(
        meta["lateResultModelNote"],
        "Reducer traces and clamp outputs are produced by the real TypeScript reducer/helpers. lateResultScenarios replay Palette.tsx effect guards + paletteReducer; they are a deterministic model of the effect control flow, not a mounted React component test."
    );
    // Keep the key list explicit so adding a fixture suite requires a test
    // mapping decision (direct, adapted or blocked).
    let keys: Vec<&str> = fixture
        .as_object()
        .expect("navigation fixture object")
        .keys()
        .map(String::as_str)
        .collect();
    for required in [
        "meta",
        "reducerTraces",
        "clampCases",
        "selectionClampTrace",
        "stepResultTraces",
        "lateResultScenarios",
    ] {
        assert!(keys.contains(&required), "missing fixture key {required}");
    }
}
