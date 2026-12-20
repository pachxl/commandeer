//! Calculator provider (`src/providers/calculator.ts`): inline search rows.
//!
//! Currency conversion rates come from the host (`GetRates`, mapped to the
//! daily-cached `RatesService`). Evaluation itself stays in `commandeer-tools`
//! (`calculator_search`, `evaluate_smart`, `CurrencyRatesState`).

use commandeer_core::palette::CommandSource;
use commandeer_core::ranking::js_trim;
use commandeer_tools::{
    CurrencyRates, CurrencyRatesState, ToolEffect, ToolSearchCommand, ToolSource, ToolsContext,
    calculator_search,
};

use crate::host::ProviderHost;
use crate::model::{CommandAction, ProviderCommand};

/// `calculatorProvider` has no `getCommands`; kept for registry symmetry.
pub fn calculator_commands() -> Vec<ProviderCommand> {
    Vec::new()
}

/// Build the calculator rates state from a synchronous host request. A fetch
/// failure leaves the cache empty so a later query retries (offline fallback).
pub(crate) fn rates_state_from_host(host: &mut dyn ProviderHost) -> CurrencyRatesState {
    let mut state = CurrencyRatesState::new();
    if let Ok(rates) = host.get_rates() {
        state.complete(Ok(rates));
    }
    state
}

pub(crate) fn tool_search_to_provider(row: ToolSearchCommand) -> ProviderCommand {
    let mut command = ProviderCommand::new(row.id, row.label, row.icon);
    command.description = Some(row.description);
    command.source = Some(match row.source {
        ToolSource::Calculator => CommandSource::Calculator,
        ToolSource::Builtin => CommandSource::Builtin,
    });
    command.keywords = row.keywords;
    command.action = match row.action {
        ToolEffect::CopyToClipboard { text } => Some(CommandAction::CopyText {
            text,
            success_toast: None,
        }),
        ToolEffect::OpenUrl { url } => Some(CommandAction::OpenUrl { url }),
        ToolEffect::Toast { .. } => None,
    };
    command
}

/// Pure calculator search over an already-loaded rates snapshot. Empty queries
/// return early. This never touches the host, so it can run synchronously in
/// the palette's provider path while rates refresh in the background.
pub fn calculator_search_commands_with_rates(
    query: &str,
    context: &ToolsContext,
    rates: Option<&CurrencyRates>,
) -> Vec<ProviderCommand> {
    if js_trim(query).is_empty() {
        return Vec::new();
    }
    let mut state = CurrencyRatesState::new();
    if let Some(rates) = rates {
        state.complete(Ok(rates.clone()));
    }
    let rows = calculator_search(query, context, &mut state, || {});
    rows.into_iter().map(tool_search_to_provider).collect()
}

/// Port of `calculatorProvider.search(query, config)` using the supplied
/// context. Empty queries return early without requesting rates.
pub fn calculator_search_commands_with_context(
    query: &str,
    context: &ToolsContext,
    host: &mut dyn ProviderHost,
) -> Result<Vec<ProviderCommand>, String> {
    let trimmed = js_trim(query);
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let mut state = rates_state_from_host(host);
    let rows = calculator_search(query, context, &mut state, || {});
    Ok(rows.into_iter().map(tool_search_to_provider).collect())
}

/// Port of `calculatorProvider.search(query, config)`.
pub fn calculator_search_commands(
    query: &str,
    host: &mut dyn ProviderHost,
) -> Result<Vec<ProviderCommand>, String> {
    if js_trim(query).is_empty() {
        return Ok(Vec::new());
    }
    let context = ToolsContext::system();
    calculator_search_commands_with_context(query, &context, host)
}

/// Inline time-zone conversion rows ("4pm bst to est") over a supplied
/// context, converted with [`tool_search_to_provider`]. Pure: no host calls;
/// empty unless the query is a confident conversion (explicit time + `to` +
/// resolvable zones).
pub fn time_conversion_search_commands_with_context(
    query: &str,
    context: &ToolsContext,
) -> Vec<ProviderCommand> {
    commandeer_tools::time_conversion_search(query, context)
        .into_iter()
        .map(tool_search_to_provider)
        .collect()
}

/// System-context variant for the host search path. The system context is
/// only built when the query contains a `to` token, so ordinary keystrokes
/// stay allocation-free.
pub fn time_conversion_search_commands(query: &str) -> Vec<ProviderCommand> {
    commandeer_tools::time_conversion_search_system(query)
        .into_iter()
        .map(tool_search_to_provider)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{HostRequest, MemoryHost};
    use commandeer_tools::CurrencyRates;
    use std::collections::HashMap;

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
    fn calculator_search_matches_rows_actions_and_prefix_trimming() {
        let context = ToolsContext::new(1_797_681_600_000, "America/New_York");
        let mut host = MemoryHost::new();
        assert!(
            calculator_search_commands_with_context("  ", &context, &mut host)
                .unwrap()
                .is_empty()
        );
        assert!(host.requests.is_empty());

        let rows = calculator_search_commands_with_context("6*7", &context, &mut host).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "calculator:result");
        assert_eq!(rows[0].label, "42");
        assert_eq!(rows[0].description.as_deref(), Some("Copy result"));
        assert_eq!(rows[0].icon, "calculator");
        assert_eq!(rows[0].source, Some(CommandSource::Calculator));
        assert_eq!(rows[0].keywords, vec!["6*7"]);
        assert_eq!(
            rows[0].action,
            Some(CommandAction::CopyText {
                text: "42".to_string(),
                success_toast: None
            })
        );
        assert_eq!(rows[1].id, "calculator:google");
        assert_eq!(rows[1].label, "Google \"6*7\"");
        assert_eq!(
            rows[1].description.as_deref(),
            Some("Search this expression on Google")
        );
        assert_eq!(rows[1].icon, "search");
        assert_eq!(rows[1].source, Some(CommandSource::Calculator));
        assert_eq!(
            rows[1].action,
            Some(CommandAction::OpenUrl {
                url: "https://www.google.com/search?q=6*7".to_string()
            })
        );

        let rows = calculator_search_commands_with_context("6 * 7", &context, &mut host).unwrap();
        assert_eq!(rows[0].label, "42");
        assert_eq!(
            rows[1].action,
            Some(CommandAction::OpenUrl {
                url: "https://www.google.com/search?q=6%20*%207".to_string()
            })
        );
        // Non-evaluating queries issue the rates request but emit no rows.
        let before = host.requests.len();
        assert!(
            calculator_search_commands_with_context("2 & 3", &context, &mut host)
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            host.requests.get(before),
            Some(HostRequest::GetRates)
        ));
    }

    #[test]
    fn pure_rate_snapshot_search_matches_host_search_without_reads() {
        let context = ToolsContext::new(1_797_681_600_000, "America/New_York");
        let currency = rates();
        let pure =
            calculator_search_commands_with_rates("100 usd in eur", &context, Some(&currency));
        let mut host = MemoryHost::new();
        host.rates = Some(currency.clone());
        let hosted =
            calculator_search_commands_with_context("100 usd in eur", &context, &mut host).unwrap();
        assert_eq!(pure, hosted);
        assert_eq!(pure[0].label, "92.00 EUR");
        assert_eq!(host.requests, vec![HostRequest::GetRates]);

        let untouched = MemoryHost::new();
        let pure = calculator_search_commands_with_rates("6*7", &context, None);
        assert_eq!(pure.len(), 2);
        assert_eq!(pure[0].label, "42");
        assert!(untouched.requests.is_empty());
        assert!(calculator_search_commands_with_rates("  ", &context, Some(&currency)).is_empty());
    }

    #[test]
    fn currency_rates_retry_after_transient_initial_failure() {
        let context = ToolsContext::new(1_797_681_600_000, "America/New_York");
        let mut host = MemoryHost::new();
        assert!(host.rates.is_none());

        let rows =
            calculator_search_commands_with_context("100 usd in eur", &context, &mut host).unwrap();
        assert!(rows.is_empty());
        assert_eq!(host.requests_for("get_rates").len(), 1);

        host.rates = Some(rates());
        let rows =
            calculator_search_commands_with_context("100 usd in eur", &context, &mut host).unwrap();
        assert_eq!(host.requests_for("get_rates").len(), 2);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "calculator:result");
        assert_eq!(rows[0].label, "92.00 EUR");
        assert_eq!(
            rows[0].description.as_deref(),
            Some("100.00 USD = 92.00 EUR · rates 2026-08-07")
        );
        assert_eq!(
            rows[0].action,
            Some(CommandAction::CopyText {
                text: "92.00 EUR".to_string(),
                success_toast: None
            })
        );
    }

    #[test]
    fn currency_rates_coalesce_concurrent_requests_while_loading() {
        let mut state = CurrencyRatesState::new();
        let mut requests = 0;
        assert!(state.currency_rates(|| requests += 1).is_none());
        assert!(state.currency_rates(|| requests += 1).is_none());
        assert_eq!(requests, 1);
        state.complete(Err("offline".to_string()));
        assert!(state.currency_rates(|| requests += 1).is_none());
        assert_eq!(requests, 2);
        state.complete(Ok(rates()));
        assert_eq!(state.currency_rates(|| requests += 1), Some(rates()));
        assert_eq!(requests, 2);
    }
}
