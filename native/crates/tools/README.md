# `commandeer-tools`

Pure Rust port of the Commandeer calculator, unit/currency conversion and time-zone
converter, extracted from reference commit `91a4244d12e8d848e37d8a95c43da8074b35bc8a`
(`codex/gpui-migration`). No JavaScript runtime, Tauri handle, window, clipboard,
network call or file system side effect is performed by the parsing/evaluation APIs.

## Source map

| Reference source                                         | Ported module                                       |
| -------------------------------------------------------- | --------------------------------------------------- |
| `src/lib/math.ts`                                        | `src/math.rs`, `src/format.rs`, `src/timeutil.rs`   |
| `src/lib/timezones.ts`                                   | `src/timezones.rs`, `src/timeutil.rs`               |
| `src/providers/calculator.ts` / `src/providers/tools.ts` | `src/calculator.rs`, `src/tools.rs`, `src/model.rs` |
| `src-tauri/src/commands/rates.rs`                        | `src/rates.rs`                                      |

## Public API

- **Live preview (direct):** `calc_preview(query, ctx, rates)`,
  `time_preview(query, ctx)`, `preview_at_query("@calc …" | "@time …", ctx, rates)`
  and `compute_tools_preview(calc_mode, calc_query, time_mode, time_query, ctx, rates)`
  return `LivePreview { label, sublabel, copy }`. These mirror
  `evaluateCalcQuery`/`tryTimeConversion`/`computePreviewResult` and enable the
  parent `ranking.golden.json` `previewCases` suite.
- **Generic evaluation:** `evaluate_smart(input, rates, ctx)`, `evaluate_math`,
  `evaluate_arithmetic`, `convert_units`, `convert_currency`, `date_math`,
  `convert_unit_value`, `convert_currency_value`.
- **Tools providers and steps:** `CALCULATOR_COMMAND`, `TIMEZONES_COMMAND`,
  `CALCULATOR_PROVIDER`, `TOOLS_PROVIDER`, `calculator_search`,
  `calculator_step_live_preview`, `calculator_step_commit`,
  `timezones_step_live_preview`, `timezones_step_commit`. Side effects are typed as
  `ToolEffect::{CopyToClipboard, OpenUrl, Toast}`; the host performs them.
- **Currency rates state/provider:** `CurrencyRatesState` mirrors the reference
  module-scope cache/pending behavior (coalesces concurrent requests, retries
  after a failed initial fetch). `evaluate_calc_query`, `calculator_search`,
  `calculator_step_live_preview` and `calculator_step_commit` take an injected
  fetch starter so no async runtime is required.
- **Rates cache/network service:** `RatesService` with explicit cache path and
  injected day/fetcher, preserving the `rates.json` shape and
  fresh-cache/stale-fallback/error rules. `http` feature enables
  `rates::http::HttpRatesFetcher` with the reference two URLs, 8-second timeout
  and normalization/error strings (disabled by default).
- **Deterministic context:** `ToolsContext { now_ms, local_zone, locale }`;
  `ToolsContext::system()` reads the OS clock/time zone/locale for the app. Tests
  and fixtures pass fixed values.

## Verification

```powershell
cargo test --manifest-path native/crates/tools/Cargo.toml
cargo clippy --manifest-path native/crates/tools/Cargo.toml --all-targets -- -D warnings
# optional network feature compile check
cargo check --manifest-path native/crates/tools/Cargo.toml --features http
```

The crate manifest intentionally has no `[workspace]` table so the parent workspace
can own it (it is currently listed in `native/Cargo.toml` `exclude` alongside
`crates/services` and `crates/windows`).

## Tests and fixtures

- `tests/fixtures/tools.golden.json` and `tests/reference/generate_tools_golden.mjs`
  capture live-reference outputs from the real `src/lib/math.ts` and
  `src/lib/timezones.ts` with a fixed synthetic clock, recorded local zones and
  rates fixtures. Regenerate from the repository root with:
  `node native/crates/tools/tests/reference/generate_tools_golden.mjs`.
  Coverage includes arithmetic/percent/functions/base literals, unit conversions,
  currency formatting/ratios, date math (including DST contexts), time-zone
  parsing/DST/rollover, every reference zone alias, and all Node-supported IANA
  zone short names at winter/summer instants.
- `tests/golden_preview.rs` reads the parent `native/fixtures/ranking.golden.json`
  `previewCases` and checks the direct live-preview API.
- Unit tests cover the rates cache/service, provider effects/IDs, currency-rate
  retry/coalescing, JavaScript number/money formatting probes, and URI escaping.
- Exact reference quirks preserved: left-associative `^`, percentages (`80 + 10%`),
  base-literal sublabels, Intl `en-US` round-half-expand money formatting, zero-padded
  `Date.toDateString()` days, V8 legacy date-parser behavior used by
  `parseLooseDate`, all `@calc`/`@time` errors/labels/toasts and the
  `calculator:*`/`builtin:*` IDs.

Known scope note: `Date.prototype.toLocaleString()` has no locale argument in the
reference; this port implements the `en-US` and `en-GB` patterns used by the
fixtures and Windows system locale detection, with a day-first fallback for other
non-`en` locales. Time-zone short names reproduce the reference runtime's
`en-US` CLDR output (US abbreviations vs `GMT±offset`), verified against all
Node-supported zones rather than relying on raw tzdb abbreviations.
