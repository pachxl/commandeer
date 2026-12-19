//! Built-in Tools commands (Calculator, Time Zone Converter) and the compact
//! `@calc` / `@time` live-preview API.

use crate::calculator::{CurrencyRatesState, evaluate_calc_query, evaluate_calc_query_pure};
use crate::format::js_trim;
use crate::math::CurrencyRates;
use crate::model::{
    LivePreview, ProviderSpec, StepCommit, ToastLevel, ToolCommandSpec, ToolEffect, ToolSource,
    ToolStepResult, ToolStepSpec,
};
use crate::timeutil::ToolsContext;
use crate::timezones::try_time_conversion;

pub const CALCULATOR_PROVIDER: ProviderSpec = ProviderSpec {
    id: "calculator",
    name: "Calculator",
    priority: 10,
};

pub const TOOLS_PROVIDER: ProviderSpec = ProviderSpec {
    id: "tools",
    name: "Tools",
    priority: 15,
};

pub const CALCULATOR_STEP: ToolStepSpec = ToolStepSpec {
    id: "calculator:input",
    label: "Calculator",
    placeholder: "Type an expression (e.g. 40+2, 100 usd to eur)...",
    is_input_step: true,
};

pub const TIMEZONES_STEP: ToolStepSpec = ToolStepSpec {
    id: "timezones:input",
    label: "Time Zone Converter",
    placeholder: "e.g. 4pm bst to est, 16:30 to tokyo, pst to gmt...",
    is_input_step: true,
};

pub const CALCULATOR_COMMAND: ToolCommandSpec = ToolCommandSpec {
    id: "builtin:calculator",
    label: "Calculator",
    description: "Evaluate expressions, convert units and currency",
    icon: "calculator",
    source: ToolSource::Calculator,
    folder_name: Some("Tools"),
    keywords: &["calc", "calculator", "math", "convert", "currency"],
    step: CALCULATOR_STEP,
};

pub const TIMEZONES_COMMAND: ToolCommandSpec = ToolCommandSpec {
    id: "builtin:timezones",
    label: "Time Zone Converter",
    description: "Convert times between zones (4pm bst to est)",
    icon: "clock",
    source: ToolSource::Builtin,
    folder_name: Some("Tools"),
    keywords: &["time", "timezone", "zone", "convert", "clock", "utc"],
    step: TIMEZONES_STEP,
};

pub fn calculator_command() -> ToolCommandSpec {
    CALCULATOR_COMMAND
}

pub fn timezones_command() -> ToolCommandSpec {
    TIMEZONES_COMMAND
}

/// `toolsProvider.getCommands()` order.
pub fn tools_commands() -> [ToolCommandSpec; 2] {
    [CALCULATOR_COMMAND, TIMEZONES_COMMAND]
}

pub fn calculator_step_on_select() -> ToolStepResult {
    ToolStepResult::Done
}

pub fn timezones_step_on_select() -> ToolStepResult {
    ToolStepResult::Done
}

/// Calculator input step `livePreview(query)`.
pub fn calculator_step_live_preview(
    query: &str,
    ctx: &ToolsContext,
    rates_state: &mut CurrencyRatesState,
    start_fetch: impl FnOnce(),
) -> Option<LivePreview> {
    let trimmed = js_trim(query);
    if trimmed.is_empty() {
        return None;
    }
    evaluate_calc_query(trimmed, ctx, rates_state, start_fetch).map(|display| LivePreview {
        label: display.display,
        sublabel: display.sublabel,
        copy: display.copy,
    })
}

/// Time Zone Converter input step `livePreview(query)`.
pub fn timezones_step_live_preview(query: &str, ctx: &ToolsContext) -> Option<LivePreview> {
    let trimmed = js_trim(query);
    if trimmed.is_empty() {
        return None;
    }
    try_time_conversion(trimmed, ctx).map(|result| LivePreview {
        label: result.label,
        sublabel: Some(result.sublabel),
        copy: result.copy,
    })
}

/// Calculator input step `onCommitQuery(query)`. Returns typed effects for the
/// host to apply (clipboard write + `"<display> — copied"` toast) and stays on
/// the step; empty input pops; unparseable input returns the reference error.
pub fn calculator_step_commit(
    query: &str,
    ctx: &ToolsContext,
    rates_state: &mut CurrencyRatesState,
    start_fetch: impl FnOnce(),
) -> Result<StepCommit, String> {
    let trimmed = js_trim(query);
    if trimmed.is_empty() {
        return Ok(StepCommit {
            result: ToolStepResult::Pop,
            effects: Vec::new(),
        });
    }
    let Some(result) = evaluate_calc_query(trimmed, ctx, rates_state, start_fetch) else {
        return Err(format!("Could not evaluate '{trimmed}'"));
    };
    Ok(StepCommit {
        result: ToolStepResult::Stay,
        effects: vec![
            ToolEffect::copy_text(result.copy),
            ToolEffect::Toast {
                message: format!("{} — copied", result.display),
                level: ToastLevel::Success,
            },
        ],
    })
}

/// Time Zone Converter input step `onCommitQuery(query)`.
pub fn timezones_step_commit(query: &str, ctx: &ToolsContext) -> Result<StepCommit, String> {
    let trimmed = js_trim(query);
    if trimmed.is_empty() {
        return Ok(StepCommit {
            result: ToolStepResult::Pop,
            effects: Vec::new(),
        });
    }
    let Some(result) = try_time_conversion(trimmed, ctx) else {
        return Err(format!(
            "Could not parse '{trimmed}' — try '4pm bst to est'"
        ));
    };
    Ok(StepCommit {
        result: ToolStepResult::Stay,
        effects: vec![
            ToolEffect::copy_text(result.copy),
            ToolEffect::Toast {
                message: format!("{} — copied", result.sublabel),
                level: ToastLevel::Success,
            },
        ],
    })
}

// ── Compact direct Rust live-preview API ─────────────────────────────────────

/// Direct `@calc` live preview: evaluates a trimmed expression with optional
/// supplied rates and returns the palette preview record.
pub fn calc_preview(
    query: &str,
    ctx: &ToolsContext,
    rates: Option<&CurrencyRates>,
) -> Option<LivePreview> {
    evaluate_calc_query_pure(query, ctx, rates).map(|display| LivePreview {
        label: display.display,
        sublabel: display.sublabel,
        copy: display.copy,
    })
}

/// Direct `@time` live preview: converts a trimmed time-zone expression.
pub fn time_preview(query: &str, ctx: &ToolsContext) -> Option<LivePreview> {
    let trimmed = js_trim(query);
    if trimmed.is_empty() {
        return None;
    }
    try_time_conversion(trimmed, ctx).map(|result| LivePreview {
        label: result.label,
        sublabel: Some(result.sublabel),
        copy: result.copy,
    })
}

/// Root-mode preview equivalent of the reference `computePreviewResult`
/// branch for `@calc` / `@time`: callers own `parseAtQuery` (or pass its
/// `calcMode`/`calcQuery`/`timeMode`/`timeQuery` fields directly) and the
/// current-step branch.
pub fn compute_tools_preview(
    calc_mode: bool,
    calc_query: &str,
    time_mode: bool,
    time_query: &str,
    ctx: &ToolsContext,
    rates: Option<&CurrencyRates>,
) -> Option<LivePreview> {
    if calc_mode && !calc_query.is_empty() {
        calc_preview(calc_query, ctx, rates)
    } else if time_mode && !time_query.is_empty() {
        time_preview(time_query, ctx)
    } else {
        None
    }
}

/// Convenience entry point for the root `@calc …` / `@time …` query form
/// (same token/whitespace rules as `parseAtQuery` for those two modes).
pub fn preview_at_query(
    query: &str,
    ctx: &ToolsContext,
    rates: Option<&CurrencyRates>,
) -> Option<LivePreview> {
    let at_raw = query.strip_prefix('@')?;
    let space = at_raw.find(' ')?;
    let token = at_raw[..space].to_ascii_lowercase();
    let rest = js_trim(&at_raw[space + 1..]);
    if rest.is_empty() {
        return None;
    }
    match token.as_str() {
        "calc" => calc_preview(rest, ctx, rates),
        "time" => time_preview(rest, ctx),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> ToolsContext {
        ToolsContext::new(1_797_681_600_000, "Europe/London")
    }

    #[test]
    fn command_specs_match_reference_ids_and_modes() {
        assert_eq!(TOOLS_PROVIDER.id, "tools");
        assert_eq!(TOOLS_PROVIDER.name, "Tools");
        assert_eq!(TOOLS_PROVIDER.priority, 15);
        assert_eq!(CALCULATOR_PROVIDER.id, "calculator");
        assert_eq!(CALCULATOR_PROVIDER.name, "Calculator");
        assert_eq!(CALCULATOR_PROVIDER.priority, 10);

        let commands = tools_commands();
        assert_eq!(commands[0].id, "builtin:calculator");
        assert_eq!(commands[0].label, "Calculator");
        assert_eq!(
            commands[0].description,
            "Evaluate expressions, convert units and currency"
        );
        assert_eq!(commands[0].icon, "calculator");
        assert_eq!(commands[0].source, ToolSource::Calculator);
        assert_eq!(commands[0].folder_name, Some("Tools"));
        assert_eq!(
            commands[0].keywords,
            &["calc", "calculator", "math", "convert", "currency"]
        );
        assert_eq!(commands[0].step.id, "calculator:input");
        assert_eq!(commands[0].step.label, "Calculator");
        assert_eq!(
            commands[0].step.placeholder,
            "Type an expression (e.g. 40+2, 100 usd to eur)..."
        );
        assert!(commands[0].step.is_input_step);

        assert_eq!(commands[1].id, "builtin:timezones");
        assert_eq!(commands[1].label, "Time Zone Converter");
        assert_eq!(
            commands[1].description,
            "Convert times between zones (4pm bst to est)"
        );
        assert_eq!(commands[1].icon, "clock");
        assert_eq!(commands[1].source, ToolSource::Builtin);
        assert_eq!(commands[1].folder_name, Some("Tools"));
        assert_eq!(
            commands[1].keywords,
            &["time", "timezone", "zone", "convert", "clock", "utc"]
        );
        assert_eq!(commands[1].step.id, "timezones:input");
        assert_eq!(commands[1].step.label, "Time Zone Converter");
        assert_eq!(
            commands[1].step.placeholder,
            "e.g. 4pm bst to est, 16:30 to tokyo, pst to gmt..."
        );
        assert!(commands[1].step.is_input_step);
    }

    #[test]
    fn step_commit_effects_and_errors_match_reference() {
        let ctx = ctx();
        let mut state = CurrencyRatesState::new();
        let commit = calculator_step_commit("  ", &ctx, &mut state, || {}).unwrap();
        assert_eq!(commit.result, ToolStepResult::Pop);
        assert!(commit.effects.is_empty());

        let err = calculator_step_commit("1+", &ctx, &mut state, || {}).unwrap_err();
        assert_eq!(err, "Could not evaluate '1+'");

        let commit = calculator_step_commit("6*7", &ctx, &mut state, || {}).unwrap();
        assert_eq!(commit.result, ToolStepResult::Stay);
        assert_eq!(
            commit.effects,
            vec![
                ToolEffect::copy_text("42"),
                ToolEffect::success_toast("42 — copied"),
            ]
        );

        let commit = timezones_step_commit("4pm bst to est", &ctx).unwrap();
        assert_eq!(commit.result, ToolStepResult::Stay);
        assert_eq!(
            commit.effects,
            vec![
                ToolEffect::copy_text("11:00 AM EST"),
                ToolEffect::success_toast("4:00 PM GMT → 11:00 AM EST — copied"),
            ]
        );

        let err = timezones_step_commit("nope", &ctx).unwrap_err();
        assert_eq!(err, "Could not parse 'nope' — try '4pm bst to est'");

        let commit = timezones_step_commit("", &ctx).unwrap();
        assert_eq!(commit.result, ToolStepResult::Pop);
        assert_eq!(calculator_step_on_select(), ToolStepResult::Done);
        assert_eq!(timezones_step_on_select(), ToolStepResult::Done);
    }

    #[test]
    fn live_preview_api_handles_modes_and_trimming() {
        let ctx = ctx();
        let preview = calc_preview(" 6*7 ", &ctx, None).unwrap();
        assert_eq!(preview.label, "42");
        assert_eq!(preview.sublabel, None);
        assert_eq!(preview.copy, "42");
        assert!(calc_preview("", &ctx, None).is_none());

        let preview = time_preview(" 4pm bst to est ", &ctx).unwrap();
        assert_eq!(preview.label, "11:00 AM EST");
        assert_eq!(
            preview.sublabel.as_deref(),
            Some("4:00 PM GMT → 11:00 AM EST")
        );
        assert_eq!(preview.copy, "11:00 AM EST");

        assert_eq!(
            preview_at_query("@calc 6*7", &ctx, None),
            Some(LivePreview {
                label: "42".to_owned(),
                sublabel: None,
                copy: "42".to_owned(),
            })
        );
        assert!(preview_at_query("@time 4pm bst to est", &ctx, None).is_some());
        assert!(preview_at_query("@calc ", &ctx, None).is_none());
        // parseAtQuery lower-cases the @ token before mode matching.
        assert_eq!(
            preview_at_query("@CALC 5+5", &ctx, None),
            Some(LivePreview {
                label: "10".to_owned(),
                sublabel: None,
                copy: "10".to_owned(),
            })
        );
        assert!(preview_at_query("@find test", &ctx, None).is_none());
    }

    #[test]
    fn live_preview_uses_javascript_trim_semantics() {
        let ctx = ctx();
        assert_eq!(
            preview_at_query("@calc \u{feff}6*7\u{00a0}", &ctx, None),
            Some(LivePreview {
                label: "42".to_owned(),
                sublabel: None,
                copy: "42".to_owned(),
            })
        );
        assert_eq!(
            time_preview("\u{feff}4pm bst to est\u{00a0}", &ctx).map(|p| p.label),
            Some("11:00 AM EST".to_owned())
        );
        // U+0085 is not whitespace in JavaScript.
        assert!(calc_preview("\u{0085}6*7", &ctx, None).is_none());
    }
}
