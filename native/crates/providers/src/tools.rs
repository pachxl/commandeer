//! Tools built-ins provider (`src/providers/tools.ts`): Calculator and Time
//! Zone Converter input steps with live preview and clipboard/toast commits.
//!
//! The mathematical/time-zone logic stays in `commandeer-tools`; this module
//! maps the host requests and step behavior.

use commandeer_core::palette::{CommandSource, LivePreview};
use commandeer_core::ranking::js_trim;
use commandeer_tools::{
    CALCULATOR_COMMAND, TIMEZONES_COMMAND, ToolCommandSpec, ToolEffect, ToolSource, ToolStepResult,
    ToolsContext, calc_preview, calculator_step_commit, time_preview, timezones_step_commit,
};

use crate::host::ProviderHost;
use crate::model::{
    CommandData, ProviderCommand, ProviderStepResult, RootStepFactory, StepBehavior, ToastTone,
};

fn from_spec(spec: ToolCommandSpec) -> ProviderCommand {
    let mut command = ProviderCommand::new(spec.id, spec.label, spec.icon);
    command.description = Some(spec.description.to_string());
    command.source = Some(match spec.source {
        ToolSource::Calculator => CommandSource::Calculator,
        ToolSource::Builtin => CommandSource::Builtin,
    });
    command.folder_name = spec.folder_name.map(str::to_string);
    command.keywords = spec
        .keywords
        .iter()
        .map(|keyword| (*keyword).to_string())
        .collect();
    command.data = CommandData::None;
    command.root_step = Some(match spec.id {
        "builtin:calculator" => RootStepFactory::CalculatorInput,
        _ => RootStepFactory::TimezonesInput,
    });
    command
}

/// Port of `toolsProvider.getCommands()` in reference order.
pub fn tools_commands() -> Vec<ProviderCommand> {
    vec![from_spec(CALCULATOR_COMMAND), from_spec(TIMEZONES_COMMAND)]
}

/// Port of the Calculator input step's `livePreview(query)`.
pub fn calculator_live_preview(
    query: &str,
    rates: Option<&commandeer_tools::CurrencyRates>,
    context: &ToolsContext,
) -> Option<LivePreview> {
    calc_preview(query, context, rates).map(|preview| LivePreview {
        label: preview.label,
        sublabel: preview.sublabel,
        copy: preview.copy,
    })
}

/// Port of the Time Zone Converter input step's `livePreview(query)`.
pub fn timezones_live_preview(query: &str, context: &ToolsContext) -> Option<LivePreview> {
    time_preview(query, context).map(|preview| LivePreview {
        label: preview.label,
        sublabel: preview.sublabel,
        copy: preview.copy,
    })
}

pub(crate) fn live_preview_for_behavior(
    behavior: &StepBehavior,
    query: &str,
    rates: Option<&commandeer_tools::CurrencyRates>,
    context: &ToolsContext,
) -> Option<LivePreview> {
    match behavior {
        StepBehavior::CalculatorInput => calculator_live_preview(query, rates, context),
        StepBehavior::TimezonesInput => timezones_live_preview(query, context),
        _ => None,
    }
}

fn apply_commit(
    commit: commandeer_tools::StepCommit,
    host: &mut dyn ProviderHost,
) -> Result<ProviderStepResult, String> {
    let result = match commit.result {
        ToolStepResult::Done => ProviderStepResult::Done,
        ToolStepResult::Pop => ProviderStepResult::Pop,
        ToolStepResult::Stay => ProviderStepResult::Stay,
    };
    for effect in commit.effects {
        match effect {
            ToolEffect::CopyToClipboard { text } => host.copy_text(&text)?,
            ToolEffect::OpenUrl { url } => host.open_url(&url)?,
            ToolEffect::Toast { message, .. } => host.toast(&message, ToastTone::Success),
        }
    }
    Ok(result)
}

/// Calculator step `onCommitQuery` with an injected context.
pub fn commit_calculator_query_with_context(
    query: &str,
    context: &ToolsContext,
    host: &mut dyn ProviderHost,
) -> Result<ProviderStepResult, String> {
    if js_trim(query).is_empty() {
        return Ok(ProviderStepResult::Pop);
    }
    let mut state = crate::calculator::rates_state_from_host(host);
    let commit = calculator_step_commit(query, context, &mut state, || {})?;
    apply_commit(commit, host)
}

/// Calculator step `onCommitQuery` using the system clock/zone/locale.
pub fn commit_calculator_query(
    query: &str,
    host: &mut dyn ProviderHost,
) -> Result<ProviderStepResult, String> {
    if js_trim(query).is_empty() {
        return Ok(ProviderStepResult::Pop);
    }
    let context = ToolsContext::system();
    let mut state = crate::calculator::rates_state_from_host(host);
    let commit = calculator_step_commit(query, &context, &mut state, || {})?;
    apply_commit(commit, host)
}

/// Time Zone Converter step `onCommitQuery` with an injected context.
pub fn commit_timezones_query_with_context(
    query: &str,
    context: &ToolsContext,
    host: &mut dyn ProviderHost,
) -> Result<ProviderStepResult, String> {
    let commit = timezones_step_commit(query, context)?;
    apply_commit(commit, host)
}

/// Time Zone Converter step `onCommitQuery` using the system clock/zone/locale.
pub fn commit_timezones_query(
    query: &str,
    host: &mut dyn ProviderHost,
) -> Result<ProviderStepResult, String> {
    let context = ToolsContext::system();
    let commit = timezones_step_commit(query, &context)?;
    apply_commit(commit, host)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{HostRequest, MemoryHost};
    use crate::model::{ActivationOutcome, ProviderStep, ToastTone};
    use commandeer_tools::CurrencyRates;
    use std::collections::HashMap;

    fn context() -> ToolsContext {
        ToolsContext::new(1_797_681_600_000, "Europe/London")
    }

    fn rates() -> CurrencyRates {
        let mut map = HashMap::new();
        map.insert("USD".to_string(), 1.0);
        map.insert("EUR".to_string(), 0.92);
        CurrencyRates {
            base: "USD".to_string(),
            date: "2026-08-07".to_string(),
            rates: map,
        }
    }

    #[test]
    fn commands_match_reference_fields_and_root_steps() {
        let commands = tools_commands();
        assert_eq!(
            commands
                .iter()
                .map(|command| command.id.as_str())
                .collect::<Vec<_>>(),
            vec!["builtin:calculator", "builtin:timezones"]
        );
        let calculator = &commands[0];
        assert_eq!(calculator.label, "Calculator");
        assert_eq!(
            calculator.description.as_deref(),
            Some("Evaluate expressions, convert units and currency")
        );
        assert_eq!(calculator.icon, "calculator");
        assert_eq!(calculator.source, Some(CommandSource::Calculator));
        assert_eq!(calculator.folder_name.as_deref(), Some("Tools"));
        assert_eq!(
            calculator.keywords,
            vec!["calc", "calculator", "math", "convert", "currency"]
        );
        assert_eq!(calculator.action_label, None);
        assert_eq!(calculator.root_step, Some(RootStepFactory::CalculatorInput));

        let timezones = &commands[1];
        assert_eq!(timezones.label, "Time Zone Converter");
        assert_eq!(
            timezones.description.as_deref(),
            Some("Convert times between zones (4pm bst to est)")
        );
        assert_eq!(timezones.icon, "clock");
        assert_eq!(timezones.source, Some(CommandSource::Builtin));
        assert_eq!(timezones.folder_name.as_deref(), Some("Tools"));
        assert_eq!(
            timezones.keywords,
            vec!["time", "timezone", "zone", "convert", "clock", "utc"]
        );
        assert_eq!(timezones.root_step, Some(RootStepFactory::TimezonesInput));

        let mut host = MemoryHost::new();
        let ActivationOutcome::Push(step) = calculator.activate(&mut host).unwrap() else {
            panic!("expected calculator input step");
        };
        assert_eq!(step.id, "calculator:input");
        assert_eq!(step.label, "Calculator");
        assert_eq!(
            step.placeholder,
            "Type an expression (e.g. 40+2, 100 usd to eur)..."
        );
        assert!(step.kind.is_input_step());
        let capabilities = step.capabilities();
        assert!(capabilities.has_commit_query);
        assert!(capabilities.has_live_preview);
    }

    #[test]
    fn live_preview_matches_calculator_and_timezone_logic() {
        let context = context();
        let calculator = ProviderStep::calculator_input();
        assert_eq!(
            calculator.live_preview_with_context(" 6*7 ", None, &context),
            Some(LivePreview {
                label: "42".to_string(),
                sublabel: None,
                copy: "42".to_string(),
            })
        );
        assert_eq!(
            calculator.live_preview_with_context("   ", None, &context),
            None
        );
        assert_eq!(
            calculator.live_preview_with_context("1+", None, &context),
            None
        );

        let with_rates = calculator
            .live_preview_with_context("100 usd in eur", Some(&rates()), &context)
            .unwrap();
        assert_eq!(with_rates.label, "92.00 EUR");
        assert_eq!(with_rates.copy, "92.00 EUR");
        assert_eq!(
            with_rates.sublabel.as_deref(),
            Some("100.00 USD = 92.00 EUR · rates 2026-08-07")
        );

        let timezones = ProviderStep::timezones_input();
        let preview = timezones
            .live_preview_with_context(" 4pm bst to est ", None, &context)
            .unwrap();
        assert_eq!(preview.label, "11:00 AM EST");
        assert_eq!(
            preview.sublabel.as_deref(),
            Some("4:00 PM GMT → 11:00 AM EST")
        );
        assert_eq!(preview.copy, "11:00 AM EST");
        assert!(
            timezones
                .live_preview_with_context("nope", None, &context)
                .is_none()
        );
    }

    #[test]
    fn step_commit_copies_toasts_and_stays_or_pops() {
        let calculator = ProviderStep::calculator_input();
        let mut host = MemoryHost::new();
        assert_eq!(
            calculator
                .on_select(&Default::default(), &mut host)
                .unwrap(),
            ProviderStepResult::Done
        );
        assert_eq!(
            commit_calculator_query_with_context("  ", &context(), &mut host).unwrap(),
            ProviderStepResult::Pop
        );
        assert!(host.requests.is_empty());

        let error = commit_calculator_query_with_context("1+", &context(), &mut host).unwrap_err();
        assert_eq!(error, "Could not evaluate '1+'");

        host.requests.clear();
        host.rates = Some(rates());
        assert_eq!(
            commit_calculator_query_with_context(" 6*7 ", &context(), &mut host).unwrap(),
            ProviderStepResult::Stay
        );
        assert_eq!(
            host.requests,
            vec![
                HostRequest::GetRates,
                HostRequest::CopyText {
                    text: "42".to_string()
                },
                HostRequest::Toast {
                    message: "42 — copied".to_string(),
                    tone: ToastTone::Success,
                },
            ]
        );

        let timezones = ProviderStep::timezones_input();
        host.requests.clear();
        assert_eq!(
            commit_timezones_query_with_context("4pm bst to est", &context(), &mut host).unwrap(),
            ProviderStepResult::Stay
        );
        assert_eq!(
            host.requests,
            vec![
                HostRequest::CopyText {
                    text: "11:00 AM EST".to_string()
                },
                HostRequest::Toast {
                    message: "4:00 PM GMT → 11:00 AM EST — copied".to_string(),
                    tone: ToastTone::Success,
                },
            ]
        );
        let error = commit_timezones_query_with_context("nope", &context(), &mut host).unwrap_err();
        assert_eq!(error, "Could not parse 'nope' — try '4pm bst to est'");
        assert_eq!(
            commit_timezones_query_with_context(" ", &context(), &mut host).unwrap(),
            ProviderStepResult::Pop
        );
        assert_eq!(
            timezones.on_select(&Default::default(), &mut host).unwrap(),
            ProviderStepResult::Done
        );
    }

    #[test]
    fn provider_step_live_preview_uses_system_context_without_host_requests() {
        let step = ProviderStep::calculator_input();
        let preview = step.live_preview("2+2", None).unwrap();
        assert_eq!(preview.label, "4");
        let time = ProviderStep::timezones_input();
        assert!(time.live_preview("", None).is_none());
        // Input steps expose the same methods for all other step kinds.
        assert_eq!(
            ProviderStep::settings_root().live_preview("anything", None),
            None
        );
    }
}
