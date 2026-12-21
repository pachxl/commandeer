//! Calculator provider and `@calc` query evaluation.
//!
//! Ported from `src/providers/calculator.ts`. Network/clipboard/open-URL
//! effects are injectable or returned as typed values.

use crate::format::{encode_uri_component, js_trim};
use crate::math::{CurrencyRates, evaluate_smart};
use crate::model::{ToolEffect, ToolSearchCommand, ToolSource};
use crate::rates::Rates;
use crate::timeutil::ToolsContext;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalcDisplay {
    pub display: String,
    pub sublabel: Option<String>,
    pub copy: String,
}

/// Async-state model of the reference module-scope `ratesCache` /
/// `ratesPending` pair: cached rates win, concurrent requests coalesce
/// (a second caller while pending does not start another fetch), transient
/// failures clear pending so a later query retries.
#[derive(Debug, Default, Clone)]
pub struct CurrencyRatesState {
    cache: Option<CurrencyRates>,
    pending: bool,
}

impl CurrencyRatesState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_cache(rates: CurrencyRates) -> Self {
        Self {
            cache: Some(rates),
            pending: false,
        }
    }

    pub fn current(&self) -> Option<&CurrencyRates> {
        self.cache.as_ref()
    }

    pub fn is_pending(&self) -> bool {
        self.pending
    }

    /// Reference `currencyRates()`: return cached rates, otherwise mark a
    /// request pending and invoke `start_fetch` exactly once while coalescing
    /// concurrent callers.
    pub fn currency_rates(&mut self, start_fetch: impl FnOnce()) -> Option<CurrencyRates> {
        if let Some(cache) = &self.cache {
            return Some(cache.clone());
        }
        if !self.pending {
            self.pending = true;
            start_fetch();
        }
        None
    }

    /// Complete an in-flight request. Errors are ignored (offline with no
    /// cache leaves no cache) and clear pending so a later query retries.
    pub fn complete(&mut self, result: Result<CurrencyRates, String>) {
        self.pending = false;
        if let Ok(rates) = result {
            self.cache = Some(rates);
        }
    }

    /// Convenience for completing with the cache-service `Rates` shape.
    pub fn complete_rates(&mut self, result: Result<Rates, String>) {
        self.complete(result.map(|rates| rates.currency_rates()));
    }
}

/// Pure evaluation for `@calc` / the Calculator step live preview (no fetch
/// side effect; `rates` are supplied by the caller).
pub fn evaluate_calc_query_pure(
    query: &str,
    ctx: &ToolsContext,
    rates: Option<&CurrencyRates>,
) -> Option<CalcDisplay> {
    let trimmed = js_trim(query);
    if trimmed.is_empty() {
        return None;
    }
    evaluate_smart(trimmed, rates, ctx).map(|result| CalcDisplay {
        display: result.label.clone(),
        sublabel: result.sublabel,
        copy: result.label,
    })
}

/// Reference `evaluateCalcQuery`: triggers the injected rates request when no
/// rates are cached yet (even for non-currency expressions), then evaluates.
pub fn evaluate_calc_query(
    query: &str,
    ctx: &ToolsContext,
    rates_state: &mut CurrencyRatesState,
    start_fetch: impl FnOnce(),
) -> Option<CalcDisplay> {
    let trimmed = js_trim(query);
    if trimmed.is_empty() {
        return None;
    }
    let rates = rates_state.currency_rates(start_fetch);
    evaluate_calc_query_pure(trimmed, ctx, rates.as_ref())
}

/// Reference `calculatorProvider.search(query)`: returns the result row (with
/// clipboard action) and the Google fallback row, or no rows when the
/// expression does not evaluate. A non-empty query always triggers the
/// injected rates request when no cache is present.
pub fn calculator_search(
    query: &str,
    ctx: &ToolsContext,
    rates_state: &mut CurrencyRatesState,
    start_fetch: impl FnOnce(),
) -> Vec<ToolSearchCommand> {
    let trimmed = js_trim(query);
    if trimmed.is_empty() {
        return Vec::new();
    }
    let rates = rates_state.currency_rates(start_fetch);
    // A bare number is an identifier ("0472", "2022"), not a calculation:
    // echoing it back would only push down the file or app it names.
    if trimmed
        .bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'.' | b','))
    {
        return Vec::new();
    }
    let Some(result) = evaluate_smart(trimmed, rates.as_ref(), ctx) else {
        return Vec::new();
    };
    let formatted = result.label;
    let description = result.sublabel.unwrap_or_else(|| "Copy result".to_owned());
    let keywords = vec![query.to_owned()];
    vec![
        ToolSearchCommand {
            id: "calculator:result".to_owned(),
            label: formatted.clone(),
            description,
            icon: "calculator".to_owned(),
            source: ToolSource::Calculator,
            keywords: keywords.clone(),
            action: ToolEffect::copy_text(formatted),
        },
        ToolSearchCommand {
            id: "calculator:google".to_owned(),
            label: format!("Google \"{query}\""),
            description: "Search this expression on Google".to_owned(),
            icon: "search".to_owned(),
            source: ToolSource::Builtin,
            keywords,
            action: ToolEffect::open_url(format!(
                "https://www.google.com/search?q={}",
                encode_uri_component(query)
            )),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn rates() -> CurrencyRates {
        let mut map = HashMap::new();
        map.insert("USD".to_owned(), 1.0);
        map.insert("EUR".to_owned(), 0.92);
        CurrencyRates {
            base: "USD".to_owned(),
            date: "2026-08-07".to_owned(),
            rates: map,
        }
    }

    #[test]
    fn bare_numbers_are_identifiers_not_calculations() {
        let ctx = ToolsContext::system();
        let mut state = CurrencyRatesState::default();
        for query in ["0472", "143022", "3.14", " 1,000 "] {
            assert!(
                calculator_search(query, &ctx, &mut state, || {}).is_empty(),
                "{query}"
            );
        }
        for query in ["2+2", "-(4)", "50%"] {
            assert!(
                !calculator_search(query, &ctx, &mut state, || {}).is_empty(),
                "{query}"
            );
        }
    }

    #[test]
    fn transient_failure_retries_on_later_query() {
        let mut state = CurrencyRatesState::new();
        let mut calls = 0;
        assert!(state.currency_rates(|| calls += 1).is_none());
        assert_eq!(calls, 1);
        assert!(state.is_pending());
        state.complete(Err("offline".to_owned()));
        assert!(!state.is_pending());
        assert!(state.current().is_none());

        assert!(state.currency_rates(|| calls += 1).is_none());
        assert_eq!(calls, 2);
        state.complete(Ok(rates()));
        assert_eq!(state.current(), Some(&rates()));
        // Cache hit does not start another request.
        assert_eq!(state.currency_rates(|| calls += 1), Some(rates()));
        assert_eq!(calls, 2);
    }

    #[test]
    fn concurrent_requests_coalesce_while_pending() {
        let mut state = CurrencyRatesState::new();
        let mut calls = 0;
        assert!(state.currency_rates(|| calls += 1).is_none());
        assert!(state.currency_rates(|| calls += 1).is_none());
        assert_eq!(calls, 1);
        state.complete(Ok(rates()));
        assert_eq!(state.currency_rates(|| calls += 1), Some(rates()));
        assert_eq!(calls, 1);
    }

    #[test]
    fn evaluate_query_triggers_fetch_and_uses_cached_rates() {
        let ctx = ToolsContext::new(1_797_681_600_000, "America/New_York");
        let mut state = CurrencyRatesState::new();
        let mut calls = 0;
        let display = evaluate_calc_query("6*7", &ctx, &mut state, || calls += 1).unwrap();
        assert_eq!(display.display, "42");
        assert_eq!(display.copy, "42");
        assert_eq!(calls, 1);

        state.complete(Ok(rates()));
        let display =
            evaluate_calc_query("100 usd in eur", &ctx, &mut state, || calls += 1).unwrap();
        assert_eq!(display.display, "92.00 EUR");
        assert_eq!(
            display.sublabel.as_deref(),
            Some("100.00 USD = 92.00 EUR · rates 2026-08-07")
        );
        assert_eq!(display.copy, "92.00 EUR");
        assert_eq!(calls, 1);
    }

    #[test]
    fn search_matches_reference_rows_and_actions() {
        let ctx = ToolsContext::new(1_797_681_600_000, "America/New_York");
        let mut state = CurrencyRatesState::new();
        let mut calls = 0;
        assert!(calculator_search("  ", &ctx, &mut state, || calls += 1).is_empty());
        assert_eq!(calls, 0);

        let rows = calculator_search("@calc? 6*7", &ctx, &mut state, || calls += 1);
        assert!(rows.is_empty());
        assert_eq!(calls, 1);

        let rows = calculator_search("6*7", &ctx, &mut state, || calls += 1);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "calculator:result");
        assert_eq!(rows[0].label, "42");
        assert_eq!(rows[0].description, "Copy result");
        assert_eq!(rows[0].icon, "calculator");
        assert_eq!(rows[0].source, ToolSource::Calculator);
        assert_eq!(rows[0].keywords, vec!["6*7".to_owned()]);
        assert_eq!(rows[0].action, ToolEffect::copy_text("42"));
        assert_eq!(rows[1].id, "calculator:google");
        assert_eq!(rows[1].label, "Google \"6*7\"");
        assert_eq!(rows[1].description, "Search this expression on Google");
        assert_eq!(rows[1].icon, "search");
        assert_eq!(rows[1].source, ToolSource::Builtin);
        assert_eq!(
            rows[1].action,
            ToolEffect::open_url("https://www.google.com/search?q=6*7")
        );

        // URL escaping of the raw query.
        let rows = calculator_search("6 * 7", &ctx, &mut state, || calls += 1);
        assert_eq!(rows[0].label, "42");
        assert_eq!(
            rows[1].action,
            ToolEffect::open_url("https://www.google.com/search?q=6%20*%207")
        );
        // Non-evaluating queries still trigger the rates request but emit no rows.
        assert!(calculator_search("2 & 3", &ctx, &mut state, || calls += 1).is_empty());
    }

    #[test]
    fn answer_row_is_calculator_source_google_row_is_builtin() {
        let ctx = ToolsContext::new(1_797_681_600_000, "America/New_York");
        let mut state = CurrencyRatesState::new();
        let rows = calculator_search("2+2", &ctx, &mut state, || {});
        assert_eq!(rows.len(), 2);

        // Answer row: Calculator source, copy action — ranks as a confident
        // tool answer so Enter copies the result.
        assert_eq!(rows[0].id, "calculator:result");
        assert_eq!(rows[0].source, ToolSource::Calculator);
        assert!(matches!(rows[0].action, ToolEffect::CopyToClipboard { .. }));

        // Google row: Builtin source, open-URL action — stays a secondary
        // option below the answer instead of competing as a Calculator row.
        assert_eq!(rows[1].id, "calculator:google");
        assert_eq!(rows[1].source, ToolSource::Builtin);
        assert!(matches!(rows[1].action, ToolEffect::OpenUrl { .. }));
    }

    #[test]
    fn javascript_trim_applies_to_calculator_queries() {
        let ctx = ToolsContext::new(1_797_681_600_000, "America/New_York");
        let mut state = CurrencyRatesState::new();
        let display = evaluate_calc_query("\u{feff}6*7\u{00a0}", &ctx, &mut state, || {});
        assert_eq!(display.as_ref().map(|d| d.display.as_str()), Some("42"));
        // U+0085 is not trimmed by JavaScript and makes the expression invalid.
        assert!(evaluate_calc_query("6\u{0085}*7", &ctx, &mut state, || {}).is_none());
    }
}
