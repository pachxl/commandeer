//! Commandeer calculator, time-zone and currency-rate logic.
//!
//! Ported from the reference TypeScript and Rust sources at commit
//! `91a4244d12e8d848e37d8a95c43da8074b35bc8a` without embedding a JavaScript
//! runtime. Side effects (clipboard, URL open, toast, rates fetch) are typed
//! values returned to the host rather than executed here.

pub mod calculator;
pub mod format;
pub mod math;
pub mod model;
pub mod rates;
pub mod timeutil;
pub mod timezones;
pub mod tools;

pub use calculator::{
    CalcDisplay, CurrencyRatesState, calculator_search, evaluate_calc_query,
    evaluate_calc_query_pure,
};
pub use math::{
    CalcResult, CurrencyRates, convert_currency, convert_currency_value, convert_unit_value,
    convert_units, date_math, evaluate_arithmetic, evaluate_math, evaluate_smart,
};
pub use model::{
    LivePreview, ProviderSpec, StepCommit, ToastLevel, ToolCommandSpec, ToolEffect,
    ToolSearchCommand, ToolSource, ToolStepResult, ToolStepSpec,
};
pub use rates::{
    FETCH_TIMEOUT_SECONDS, RATE_URLS, RATES_FILE_NAME, Rates, RatesFetcher, RatesService,
    atomic_write, parse_frankfurter_response, read_rates_cache, today_day_from_system,
    today_day_from_unix_seconds,
};
pub use timeutil::ToolsContext;
pub use timezones::{
    TimeResult, resolve_zone, time_conversion_search, time_conversion_search_system,
    try_time_conversion,
};
pub use tools::{
    CALCULATOR_COMMAND, CALCULATOR_PROVIDER, CALCULATOR_STEP, TIMEZONES_COMMAND, TIMEZONES_STEP,
    TOOLS_PROVIDER, calc_preview, calculator_command, calculator_step_commit,
    calculator_step_live_preview, calculator_step_on_select, compute_tools_preview,
    preview_at_query, time_preview, timezones_command, timezones_step_commit,
    timezones_step_live_preview, timezones_step_on_select, tools_commands,
};
