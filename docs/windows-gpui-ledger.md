# Windows GPUI migration ledger

The Windows reference is `91a4244d12e8d848e37d8a95c43da8074b35bc8a` on
`codex/gpui-migration`. It contains the same application source as its parent
`abe3d5d`. Keep the reference build runnable alongside development with an
isolated profile. Develop and push on the migration branch only.

The target retains Windows feature, data, Default visual and installer parity.
Linux, macOS and Onix are retired. Keep saved theme names, custom themes and the
legacy style value for rollback. The older
[migration plan](Commandeer-GPUI-migration.md) and
[checklist](Commandeer-GPUI-checklist.md) supply detailed historical contracts
where they agree with this scope and reference. The Windows release workflow
stays dormant during branch development.

## Baseline evidence

- `npm test` passed 95 Vitest tests and 7 Node release and config tests.
- `cargo test --locked --manifest-path src-tauri/Cargo.toml` passed 113 Windows
  tests, including both Core Audio smoke tests.
- An unbundled release built from the pinned source archive with three
  isolation changes in the archived copy. It has a distinct identifier,
  skips runtime protocol registration and skips the desktop clipboard monitor.
  The synthetic profile pins Default and Tokyo Night, sets empty synthetic
  scripts and one fixture file root, suppresses identifier import, and disables
  updates. Packaging, clipboard monitoring and production profile behavior are
  outside this reference run.
- The machine runs Windows 11 build 26300 with a Core i7-14700F, Radeon RX 5700 XT,
  driver 32.0.21045.35002 and a 1920×1080, 280 Hz primary display.
- The [activation harness](../native/bench/windows-activation.ps1) uses a
  synthetic foreground editor and sends the default shortcut and `n` with no
  intentional delay. Across 25 samples at 96 DPI, all 25 keys reached the fixture
  editor, and all 25 dismissals returned to the fixture. Foreground acquisition
  measured p50 15.517 ms, p95 26.781 ms, and p99/max 51.628 ms using nearest-rank
  percentiles. The sample includes the first activation. These are foreground
  timings. First correct presentation requires a display trace.
- The reference Default screenshot and raw activation CSV are local under
  `%TEMP%/commandeer-gpui-reference-91a4244/activation-0ms`.
  Mixed-DPI activation, paste, displayed-frame timing, resource consumption and
  installer migration still require evidence.

## Native feasibility

`native/` builds the independent Windows GPUI feasibility executable. Its
pinned GPUI revision is `531fd5df2f7fb9c6f8406f885c5254dfa5755ba9`
(`v0.3.0`), with the standalone Windows backend and D3D11 enabled. The pilot
keeps a resident palette, discovers Shell AppsFolder entries on a worker and
exercises search and launch. Use a Windows MSVC toolchain and SDK with the
Direct3D shader compiler for release builds.

```powershell
Set-Location native
cargo build --locked --release
```

For comparison, use a disposable reference or native process with the production
instance closed so both can use Ctrl+Space. Run the harness from an interactive
Windows desktop. The harness captures only synthetic input outcomes and a
cropped palette frame when explicitly requested.

[Golden fixtures](../native/fixtures/README.md) replay the pinned TypeScript
ranking, modes and navigation on synthetic data.

## Candidate evidence

- The isolated native app opened the palette, accepted a Character Map query,
  launched the selected application with Enter, and reopened after dismissal.
- The earlier 25-trial zero-delay GPUI trace observed the first character in 22
  query fields, in the previous editor twice, and in neither accessible field
  once. The startup audit found a real Windows message-order race: the old
  hotkey callback showed and focused the window before the queued `Shown`
  intent marked the palette visible, so a `WM_CHAR` delivered in that gap
  reached `TextInput` while hidden. The shared `run_open_action` flow now
  captures the previous foreground window and prepares palette state before
  native reveal, adopts input text already present before syncing, and defers
  engine/usage polling to `finish_open`. Covered by
  `palette::tests::flows::text_delivered_before_open_intent_is_kept`,
  `palette::tests::redraw::fast_typing_before_open_keeps_every_character_once`
  and `palette::tests::redraw::catalog_event_before_open_keeps_text_typed_early`.
  A fresh live zero-delay trace has not been rerun in this environment.
- The ignored release open benchmark
  `palette::tests::open::bench_open_prepare_5000_commands_p95` uses 5,000
  synthetic script commands, all usage panels enabled with synthetic cached
  data, and synthetic services. It reports p50/p95/max for `prepare_open`,
  `finish_open`, each prepare/finish stage and the first `window.draw`.
- Revealed open geometry is stable without UI-thread content I/O: a 16-entry
  detail cache keyed by item id + path is kept across hide and validated with
  `std::fs::metadata` size+mtime only (no content/thumbnail reads), so a warm
  reopen with the same selection needs no loader call. On a cache miss the
  loader runs off the UI thread and `prepare_open` waits at most
  `DETAIL_PRELOAD_BUDGET` (6 ms) before revealing; a slower result lands
  afterwards as today. Usage panels reserve minimum two-limit heights from
  visibility so loading -> loaded stays stable, while larger notices still
  grow the panel without clipping. Covered by
  `palette::tests::open::open_with_default_synthetic_panels_reveals_at_final_height`,
  `palette::tests::open::preload_detail_fast_load_reveals_at_final_height`,
  `palette::tests::open::detail_cache_hit_reopen_reveals_at_final_height_without_reload`,
  `palette::tests::open::preload_detail_slow_load_bounds_prepare_and_applies_late`,
  `palette::tests::open::usage_panel_content_update_keeps_opened_height` and
  `usage_panels::tests::layout_height_uses_reserved_minimums_and_grows_for_notices`.
- Panel visibility toggles are treated as explicit layout changes and resize
  the palette immediately in the same update; during a typing-driven shrink
  hold the window keeps its old height but content stays top-aligned at its
  natural height with plain background below the footer (matching the Tauri
  reference) instead of a growing spacer or stretched section. Adjacent
  top-level sections share one 1px `theme.divider` line: the fixed-height
  header/state panel suppresses its bottom border when the next section's top
  border (first usage panel or footer) already draws it. Covered by
  `palette::tests::geometry::panel_visibility_changes_resize_immediately_without_stretching`,
  `palette::tests::geometry::typing_shrink_holds_without_stretching_content`,
  `palette::tests::geometry::shrink_hold_keeps_content_height_and_blank_background_below_footer`,
  `palette::tests::geometry::rendered_height_matches_computed_layout_and_footer_follows_panels`
  and `views::layout::tests::adjacent_sections_paint_exactly_one_divider`.
- The in-memory desktop capture passed two Escape/cancel cycles and showed a
  changed synthetic fixture on the second capture. The report includes DWM
  visibility and foreground observations. Displayed-frame timing, the saved
  crop and clipboard evidence still require separate validation.
- The prototype uses a disposable file profile under `%TEMP%/commandeer-gpui-preview`
  unless `COMMANDEER_PROFILE_ROOT` is set. It searches that profile's configured
  roots with its FTS5 index and walk fallback. The real Everything integration is
  implemented at the service boundary. Active Explorer search uses a
  session-owned snapshot and reuses the names when the query changes.
- Windows services, profile/storage, file discovery and calculator/time
  providers are independently testable Rust crates. The signed updater core
  verifies Tauri-compatible manifests and stages verified bytes. Installation
  and production profile activation remain outside the prototype.
- The GPUI editor has an Apache-2.0 notice in
  [LICENSE-GPUI-EXAMPLE](../native/LICENSE-GPUI-EXAMPLE). The ranker's
  fzf port includes upstream attribution in its source.

## Parity audit evidence

- Row/step parity fixes in the 2026-12-20 audit: ECMAScript whitespace trimming
  across root modes, fallback rows, calculator/time inputs, notes, quick links,
  paths/hotkeys, bookmarks, processes, clipboard classification and action
  overrides; first-space-only HDMI search keyword removal; action-panel row
  hover now closes the panel like the reference selection-change effect;
  Ctrl+R no longer bypasses confirmation/action handling as a palette shortcut;
  manual inline-script refresh joins an in-flight capture and still reports
  `Refreshed` or `Refresh failed`; and mixer failures render in the palette
  error panel instead of an inline mixer row.
- Real GPUI pointer-event coverage added in
  `native/src/palette/tests/pointer.rs`: footer buttons, slider drag, action
  panel entries/submenu/back header/hover, confirmation buttons and remember
  checkbox, grid cells, form field/submit, mixer row/slider/mute and usage
  panels, plus a standalone `FormView` pointer test. The form dropdown menu is
  deferred and occluding so an option click cannot also activate a control
  behind it.
- `palette::tests::flows::overlays_keep_the_mouse_from_the_rows_behind` now
  clicks a point inside both the action panel and the result row behind it
  (verified against painted debug bounds). Removing `.occlude()` from the action
  panel makes the test fail because the row click closes the panel.
- Release view-model benchmark with 5,000 synthetic commands (240 samples):
  median 6.550 ms, p95 11.369 ms, max 11.656 ms.
- Accessibility slice covered by `palette::tests::accessibility`: rows, cells and
  actions expose labels, descriptions (sublabel, accessories, running, folder),
  selected state and set position/size from cached `RowDisplay` strings; the
  focused search input carries the selected row/cell/action as an AccessKit
  active descendant through GPUI's synthetic-children hook (GPUI's
  `aria_active_descendant` only applies to a focused ancestor); dialog focus
  moves inside and restores on close; slider exposes numeric value/min/max/step;
  state panels, toasts and HUD set polite live regions; PageUp/PageDown page the
  list and grid (grid keeps its column), Ctrl+Home/End jump to first/last and
  plain Home/End remain text-caret keys. Headless tests cover the live
  accessibility tree via `simulate_accessibility_activation`.

## File-search performance work

File Pilot's developer demonstrated asynchronous sort/filter and maintaining
selection while file entries arrive. The matching Commandeer experiment keeps
one Explorer snapshot per palette session, cancels superseded query tasks and
publishes only current results. Next compare visible-row icon and detail work
with a bounded worker queue, then measure warm SQLite queries, short queries,
folder scans, ranking and first displayed result separately on synthetic trees.
Absent display traces, report query completion independently from presentation.
Keep ordering, stable IDs and the Enter target in the replay assertions.
[File Pilot developer demonstrations](https://filepilot.handmade.network/posts)

Run the isolated backend measurements on Windows with
`cargo run --manifest-path native/Cargo.toml -p commandeer-files --release --example file_search_bench -- --files 2000 --active-files 400 --samples 25 --warmups 2`.
Across 25 warmed samples, SQLite FTS measured p95 0.69 ms, short-query LIKE
measured p95 0.86 ms, and the active-folder listing measured p95 2.81 ms.
The synthetic trace measures each service operation in isolation.

## Performance overhaul: live measurements and decisions (2026-12-20)

Windows 11, 280 Hz display, release builds on a synthetic profile. Baseline is
commit `063175e` with trace marks but no optimisations; final is the current
branch tip. Runs alternated build order. Raw evidence is local traces (not
committed); reproduce with the [bench README](../native/bench/README.md).

### Live measurements, 5,000 commands

Two before/after pairs, consistent:

| Metric                    | Before     | After        |
| ------------------------- | ---------- | ------------ |
| Query input -> frame p50  | 4.7–6.5 ms | 2.0–2.7 ms   |
| Query input -> frame p95  | 6.9–8.1 ms | 4.0–4.6 ms   |
| Query input -> frame p99  | 7.2–8.2 ms | 4.3–5.0 ms   |
| Ranking p95               | 2.3–3.9 ms | 0.4–0.55 ms  |
| Hotkey -> first frame p50 | 7.3 ms     | 4.9 ms       |
| Hotkey -> first frame p95 | 23–24 ms   | 9.3–9.9 ms   |
| Work per run: rank calls  | baseline   | -30% to -67% |
| Work per run: row builds  | baseline   | -35% to -73% |

| Query input -> frame p50 by trial | Before | After  |
| --------------------------------- | ------ | ------ |
| `open-type`                       | 6.5 ms | 2.7 ms |
| `typing`                          | 4.8 ms | 2.0 ms |
| `navigation`                      | 5.3 ms | 2.5 ms |
| `churn`                           | 5.5 ms | 2.3 ms |

Geometry and resources:

| Measure                             | Before  | After   |
| ----------------------------------- | ------- | ------- |
| Same-size native writes in `typing` | 10      | 1       |
| Height changes while opening        | —       | 0       |
| Hidden idle (4.3 s) trace events    | 0       | 0       |
| Hidden idle CPU                     | ~0      | ~0      |
| Threads                             | 39–40   | 42      |
| Private bytes, 5,000 commands       | ~98 MB  | ~106 MB |
| Private bytes, 20,000 commands      | ~211 MB | ~246 MB |

The one remaining same-size write in `typing` is an open item (target zero). An
intermediate build regressed to 54 height changes while opening because the
detail preview landed after reveal; fixed with a 16-entry detail cache
(`DETAIL_CACHE_CAPACITY`) kept across hide plus a 6 ms bounded off-thread
preload (`DETAIL_PRELOAD_BUDGET` in [sync.rs](../native/src/palette/sync.rs)),
and usage panels reserve a minimum height so data arriving never resizes. Typing
now shrinks/grows the window to fit results at the shrink deadline
(`SHRINK_DEBOUNCE` = 100 ms in
[layout_calc.rs](../native/src/palette/layout_calc.rs)); baseline never shrank
during typing because repaints kept restarting the 100 ms shrink timer, the bug
the plan describes. Hidden idle (4.3 s) had no trace events and ~0 CPU in both
builds. Memory growth above comes from prepared ranking caches and is a
trade-off to watch.

### Live measurements, 20,000 commands

One before/after pair:

| Metric                           | Before  | After  |
| -------------------------------- | ------- | ------ |
| Query -> frame p50 (`open-type`) | 15.2 ms | 4.0 ms |
| Query -> frame p95 (`typing`)    | 15.6 ms | 5.0 ms |
| Ranking p95                      | 13.7 ms | 1.5 ms |
| Hotkey -> first frame p95        | 60 ms   | 16 ms  |

### Headless benchmarks

Earlier in the overhaul:

| Benchmark                             | Before   | After    |
| ------------------------------------- | -------- | -------- |
| 5,000-command view model median       | 6.54 ms  | 0.48 ms  |
| 5,000-command view model p95          | 11.3 ms  | 2.0 ms   |
| Provider result p50                   | 150.6 ms | 0.098 ms |
| Indexed `@find`                       | 17 ms    | 0.74 ms  |
| 20,000-bookmark `ht` search p95       | 20.7 ms  | 1.05 ms  |
| UI search during bookmark publish p95 | 2.52 ms  | 0.56 ms  |
| `prepare_open` p95                    | —        | 0.032 ms |
| `finish_open` p95                     | —        | 0.038 ms |

### Report metric caveats

- `KeyInput -> RenderEnd` p95 shows ~9.4 ms in the final build. It is an
  artefact: the harness sends Ctrl+A then waits 8 ms before typing; select-all
  no longer causes a palette render, so the report pairs it with the next
  character's render.
- `Show -> Frame` changed meaning because the `Show` mark moved earlier in the
  open sequence; compare `Hotkey -> first Frame` instead.
- Frame "long gaps" while active are expected because frames are only produced
  on change.

### Decisions

- Plan D (move ranking off the UI thread): not needed; 20,000-command ranking p95
  is 1.5–1.8 ms live.
- Plan E (alternate stable native window host): not justified; no resize stalls,
  same-size writes ~0.
- Plan F (motion): stays off; no visible bottom-edge jump remains.
- GPUI patch for hidden vsync wakeups: not needed; hidden idle shows no work.

Current constants (verified in source): `PROVIDER_DEBOUNCE_MS = 0` and
`FIND_DEBOUNCE_MS = 50` in
[palette.rs](../native/crates/core/src/palette.rs); `SPINNER_SHOW_DELAY = 120 ms`
and `SPINNER_MAX_FPS = 30` in [icons.rs](../native/src/views/icons.rs);
`SHRINK_DEBOUNCE = 100 ms` in
[layout_calc.rs](../native/src/palette/layout_calc.rs);
`DETAIL_PRELOAD_BUDGET = 6 ms` in [sync.rs](../native/src/palette/sync.rs);
`DETAIL_CACHE_CAPACITY = 16` in
[detail.rs](../native/src/palette/detail.rs).

### Correctness fixes after independent review

- Keyboard and pointer activation run exactly the painted row and command: view
  models carry provider snapshots, and the action panel pins its target.
- Input drag ranges are cancelled on every edit.
- Snapshot refresh races and lost wakeups fixed.
- Explorer captures guarded with a generation.
- Superseded `@find` requests retired.
- Late currency-rate refreshes applied.
- `HotkeyBridge` no longer uses `unsafe Send`.
- Rollback hides first and restores focus only if the user has not moved on.
- Obsolete icon batches cache quietly.
- Bookmark publication compares fingerprints off-lock.

### Harness fixes

- Tolerate the transient no-foreground gap after hide.
- Accept any synthetic `bkt` row before Enter (fuzzy matching ranks rows 1–50);
  the marker check still proves the selected script ran.
- Markdown report number formatting fixed.

### Known issues and hardware checks

- One same-size write remains in `typing`.
- Memory growth from prepared ranking caches (above).
- `commandeer-services`
  `persistence::tests::concurrent_writes_to_one_path_are_serialized` is a
  load-sensitive flake: fails rarely under full-workspace load, passes alone;
  the crate is untouched by the overhaul.
- Not yet checked on real hardware: first-frame visual correctness by eye,
  foreground-denied rollback, `WM_CHAR` ordering under load, IME composition,
  DPI changes and moving between monitors, screen-reader speech, global hotkey
  path after the `HotkeyBridge` change, pointer double-click-and-type drag.
- Shrink-hold alternatives (immediate, one frame, 24 ms, 40 ms) not yet compared
  by eye. Panel-toggle immediate resizing and the single-line divider seams
  also need an eye check on the real app.

## Unified search round (2026-12-21)

Ordinary text now searches every local source, including indexed files, with no
prefix. All figures below are headless release runs on synthetic data. No live
desktop run was done for this round, so query-to-frame and hotkey-to-frame
times are **not** remeasured.

### Search quality

The [quality harness](../native/crates/engine/tests/search_quality.rs) drives the
real engine and view model over a
[synthetic corpus](../native/fixtures/search-quality/corpus.json).

| Measure                      | Set     | Before | After |
| ---------------------------- | ------- | ------ | ----- |
| Expected result first        | Tuning  | 39.5%  | 96.9% |
| Expected result first        | Holdout | 52.5%  | 100%  |
| Expected result in top three | Tuning  | 53.5%  | 99.2% |
| Expected result in top three | Holdout | 67.8%  | 100%  |
| Mean visible rows            | Tuning  | 24.8   | 7.4   |

The holdout set was hidden from the agent that tuned ranking, but its failures
were visible during integration. Treat the last few points as weaker evidence
and add fresh cases before the next tuning round.

Remaining tuning misses: `gh` (GitHub CLI before GitHub Desktop), `.xlsx` (an
arbitrary choice between workbooks), `release notes` (bookmarks with that exact
title beat `Release v1.2 Notes`) and `@find report.pdf` (picks the other copy).

### Latency

p95 before the round, then the median of three runs after it:

| Benchmark                              | Before  | After    |
| -------------------------------------- | ------- | -------- |
| Ranking, 5,000 commands                | 1.85 ms | 0.57 ms  |
| Ranking, 20,000 commands               | 8.63 ms | 2.91 ms  |
| View model, 5,000 commands             | 1.93 ms | 0.62 ms  |
| Engine with providers and frecency, 5k | 1.57 ms | 0.56 ms  |
| Selection only, view model             | —       | 0.001 ms |
| Indexed file result, 1,000 paths       | 1.94 ms | 0.45 ms  |

File index at 100,000 paths, median p95 of three runs, old query against new:

| Query           | Old             | New     | New, during writes |
| --------------- | --------------- | ------- | ------------------ |
| `report.pdf`    | 6.5 ms          | 0.29 ms | 6.6 ms             |
| `q4 budget`     | 11.8 ms, missed | 4.5 ms  | 15.7 ms            |
| `invoice april` | 21.3 ms         | 6.3 ms  | 20.3 ms            |
| `re`            | 22.5 ms         | 14.6 ms | 20.9 ms            |
| `xlsx`          | 18.8 ms         | 10.6 ms | 26.0 ms            |
| `pdf`           | 41.3 ms         | 22.8 ms | 43.2 ms            |

The 30 ms target holds for all of these on an idle index. During constant writes
it does not: the worst `pdf` run reached 97 ms. That delays file rows only, never
local results. An earlier run on a machine busy with builds also exceeded 30 ms.

### Decisions

- **Match classes decide first.** Order is exact alias, class (exact, prefix,
  strong, fuzzy, secondary, typo), alias prefix, score with bounded history,
  script tier, then stable index. A weak script can no longer beat an exact app.
- **Apps match by later words and initials.** `excel`, `chrome` and `vs code`
  count as prefix matches for apps, with a cost per skipped word.
- **One typo per query**, only when nothing better matched. Tools and process
  actions are never reached through a typo.
- **Bare numbers are identifiers.** `0472` finds the file and shows no calculator
  row. Inline time conversion needs an explicit time.
- **Long notes** match on whole words or word starts of four or more letters,
  below every short-text match.
- **Late files never displace a strong local row.** Before interaction they may
  pass weaker rows. After interaction they always go below the selection.
- **Legacy prefixes** still work when typed exactly with a trailing space. They
  are never suggested or inserted. Other `@` text is literal.
- **`kill <name>` keeps its existing behaviour**, which has no confirmation. It
  needs the explicit word `kill`; fuzzy and typo matching cannot produce it.
- **File index schema v4** rebuilds itself on first start, because the index is
  derived data. It uses a write-ahead log and two read-only connections, so
  lookups do not wait for the watcher. Disk use for 100,000 paths rose from
  45 MB to 100 MB.
- **Golden ranking fixtures stay unchanged.** Two intentional order differences
  are listed with reasons in
  [golden_ranking.rs](../native/crates/core/tests/golden_ranking.rs).
- **No semantic search** and no new network use.

### Independent review findings, all fixed

- Releasing the mouse could run a different row if the selection changed while
  the button was held. A release now runs exactly the pressed row or nothing.
- Down then Enter between a file result arriving and the next paint could open a
  file that was never shown. Navigation now resolves against painted rows.
- Clearing and retyping a query could bring back old file rows.
- Reusing earlier results while typing punctuation could hide matches.
- `C:\...` queries missed indexed paths, and pasted paths never reached the main
  list.
- `https` and `www` matched every bookmark through its URL.
- Web addresses were treated as file names.

### Known issues

- `views::form_view::tests::real_pointer_events_drive_fields_dropdown_checkbox_and_submit`
  failed once in five full runs and passes alone. This round did not touch that
  file, and the cause is unknown.
- Folders are not indexed, only files.
- Not yet checked on a real desktop: this round's result order and merging by
  eye, live latency, and the first index rebuild on a real profile.

## Shared build cache

Cargo identifies workspace crates by relative path. Worktrees that share one
`CARGO_TARGET_DIR` can therefore reuse each other's crates and pass tests
against the wrong source. Record evidence only from a build directory used by a
single checkout, such as the default `native/target`.

## Release version

The updater, `profile::APP_VERSION` and the executable's version resource all use
`COMMANDEER_RELEASE_VERSION`, falling back to the crate version for local builds.
`build.ps1` sets it and rejects an executable whose `ProductVersion` differs. A
release must be newer than the last Tauri release, or the updater will install
that release over it.

The native app reads the same update feed as the Tauri app, and every push to
`main` publishes a higher Tauri version there. Stop the Tauri release workflow in
the same change that ships the first native release.

## Installer evidence

On 2026-12-20 `native/packaging/build.ps1 -BuildNative -Version 1.0.0` built the
`production-profile` executable (28,891,648 bytes) and packaged it with the
release preflight helper (807,936 bytes) using NSIS 3.13. The installer is
`commandeer-1.0.0-windows-x64-setup.exe`, 7,985,961 bytes, sha256
`e3b0838a37b54295a40ddb1a4c04c54815bdc5907a01e347d9c12283d39a5f5b`.
Compilation completed without NSIS errors or warnings. The result was not
executed. Legacy upgrades close the old app before the preflight, since the
running app locks the preference store, and start it again if setup fails.
Install, upgrade, rollback and uninstall still need a disposable Windows profile.

## Command inventory

The 71 rows match the live reference's `generate_handler!` order. The third
column names the native owner symbol or scope disposition. `Wired` means the
merged code connects the composition root and has service or headless test
coverage; `Needs live check` is reserved for behavior that cannot be verified
without a real Windows desktop, hardware, or foreground input session.

|  ID | Reference registration                            | Native owner or disposition                        | Evidence                                                                  | Status                |
| --: | ------------------------------------------------- | -------------------------------------------------- | ------------------------------------------------------------------------- | --------------------- |
|   1 | `commands::appearance::set_dark_mode`             | `windows::appearance::set_dark_mode`               | Provider action wired; OS theme change not run in tests                   | Needs live check      |
|   2 | `commands::config::read_config`                   | `ConfigService::read_config`                       | Profile defaults, corrupt-file and round-trip tests                       | Wired                 |
|   3 | `commands::config::write_config`                  | `ConfigService::write_config`                      | Atomic save, read-only and concurrency tests                              | Wired                 |
|   4 | `commands::fs::list_scripts`                      | `scripts::list_scripts`                            | Synthetic script discovery fixtures                                       | Wired                 |
|   5 | `commands::fs::run_script`                        | `scripts::run_script`                              | Script provider action tests; process launch compile-tested               | Wired                 |
|   6 | `commands::fs::run_script_capture`                | `scripts::run_script_capture`                      | Synthetic capture and inline-refresh tests                                | Wired                 |
|   7 | `commands::fs::reveal_path`                       | `scripts::reveal_path`                             | Shell host requests tested                                                | Wired                 |
|   8 | `commands::antigravity::antigravity_usage`        | `usage::antigravity::fetch_antigravity_usage`      | Synthetic CLI output and usage-panel tests                                | Wired                 |
|   9 | `commands::claude::claude_usage`                  | `usage::claude::fetch_claude_usage`                | Synthetic credentials, local HTTP and panel tests                         | Wired                 |
|  10 | `commands::codex::codex_usage`                    | `usage::codex::fetch_codex_usage`                  | Synthetic credentials, local HTTP and panel tests                         | Wired                 |
|  11 | `commands::store::data_dir`                       | `AppPaths::data_dir_string`                        | Isolated paths tests                                                      | Wired                 |
|  12 | `commands::store::read_quicklinks`                | `StoreService::read_quicklinks`                    | Isolated store fixtures                                                   | Wired                 |
|  13 | `commands::store::write_quicklinks`               | `StoreService::write_quicklinks`                   | Isolated store fixtures                                                   | Wired                 |
|  14 | `commands::store::read_notes`                     | `StoreService::read_notes`                         | Isolated store fixtures                                                   | Wired                 |
|  15 | `commands::store::write_notes`                    | `StoreService::write_notes`                        | Isolated store fixtures                                                   | Wired                 |
|  16 | `commands::store::read_overrides`                 | `StoreService::read_overrides`                     | Isolated store fixtures                                                   | Wired                 |
|  17 | `commands::store::write_overrides`                | `StoreService::write_overrides`                    | Isolated store fixtures                                                   | Wired                 |
|  18 | `commands::store::read_themes`                    | `StoreService::read_themes`                        | Isolated store fixtures                                                   | Wired                 |
|  19 | `commands::paste::paste_to_previous`              | `UiRequest::PasteToPrevious` + `Foreground::paste` | Headless missing-window test; real paste needs desktop                    | Needs live check      |
|  20 | `commands::permissions::permission_status`        | macOS permissions status                           | —                                                                         | Retired by scope      |
|  21 | `commands::permissions::open_permission_settings` | macOS privacy panes                                | —                                                                         | Retired by scope      |
|  22 | `commands::clipboard::read_clipboard_history`     | `ClipboardDb::read_all`                            | Synthetic DPAPI SQLite and clipboard-provider tests                       | Wired                 |
|  23 | `commands::clipboard::clear_clipboard_history`    | `ClipboardDb::clear`                               | Synthetic DPAPI SQLite and destructive-confirm tests                      | Wired                 |
|  24 | `commands::clipboard::write_clipboard_text`       | `clipboard::write_clipboard_text`                  | Clipboard host requests and provider copy tests                           | Wired                 |
|  25 | `commands::rates::get_rates`                      | `RatesService`                                     | Injected fetch and stale-cache fixtures                                   | Wired                 |
|  26 | `commands::explorer::explorer_location`           | `ExplorerSession::capture_hwnd`                    | Synthetic location tests; active Explorer needs desktop                   | Needs live check      |
|  27 | `commands::explorer::list_files_recursive`        | `explorer::list_files_recursive`                   | Injected directory tests                                                  | Wired                 |
|  28 | `commands::launcher::list_apps`                   | `HostServices` apps cache + `WindowsApps`          | `host::tests::app_cache_*`; shell enumeration needs desktop               | Needs live check      |
|  29 | `commands::launcher::running_app_paths`           | `match_running_apps_windows` + TTL refresh         | `host::tests::running_apps_never_block_*`                                 | Wired                 |
|  30 | `commands::launcher::run_app`                     | `WindowsApps::run_app` via engine host             | Provider action tests; launching real app needs desktop                   | Needs live check      |
|  31 | `commands::bookmarks::list_bookmarks`             | `BookmarkService::list_bookmarks`                  | Synthetic Chromium and Firefox fixtures                                   | Wired                 |
|  32 | `commands::search::search_files`                  | `FileSearchService::search_files`                  | FTS5, Everything adapter and walk tests                                   | Wired                 |
|  33 | `commands::search::file_info`                     | `search::file_info`                                | Synthetic file fixtures                                                   | Wired                 |
|  34 | `commands::search::path_icon`                     | `IconService::path_icon`                           | Synthetic cache reuse tests                                               | Wired                 |
|  35 | `commands::fs::read_text_preview`                 | `scripts::read_text_preview`                       | Synthetic preview tests                                                   | Wired                 |
|  36 | `commands::process::list_processes`               | `process::list_processes`                          | Windows snapshot smoke and provider grouping tests                        | Wired                 |
|  37 | `commands::process::kill_process`                 | `process::kill_process`                            | Compile verified; provider `kill_all` error tests                         | Wired                 |
|  38 | `commands::stats::system_stats`                   | `stats::system_stats`                              | Windows stats smoke and usage-panel tests                                 | Wired                 |
|  39 | `commands::system::system_action`                 | `system::system_action`                            | Provider requests tested; power/session actions need desktop              | Needs live check      |
|  40 | `commands::audio::list_audio_devices`             | `audio::list_audio_devices`                        | Windows Core Audio smoke                                                  | Wired                 |
|  41 | `commands::audio::get_volume`                     | `audio::get_volume`                                | Windows Core Audio smoke                                                  | Wired                 |
|  42 | `commands::audio::set_volume`                     | `audio::set_volume`                                | Windows Core Audio smoke                                                  | Wired                 |
|  43 | `commands::audio::list_audio_sessions`            | `audio::list_audio_sessions`                       | Core Audio smoke; mixer pointer/error tests                               | Wired                 |
|  44 | `commands::audio::set_audio_session_volume`       | `audio::set_audio_session_volume`                  | Core Audio smoke; mixer slider pointer tests                              | Wired                 |
|  45 | `commands::audio::toggle_audio_session_mute`      | `audio::toggle_audio_session_mute`                 | Core Audio smoke; mixer mute pointer tests                                | Wired                 |
|  46 | `commands::audio::toggle_mute`                    | `audio::toggle_mute`                               | Provider mute request test; Core Audio compile-tested                     | Wired                 |
|  47 | `commands::monitor_input::cached_monitor_inputs`  | `monitor_input::cached_monitor_inputs`             | Capability parser and cached command tests                                | Wired                 |
|  48 | `commands::monitor_input::list_monitor_inputs`    | `monitor_input::list_monitor_inputs`               | Capability parser tests; DDC query needs real monitor                     | Needs live check      |
|  49 | `commands::monitor_input::set_monitor_input`      | `monitor_input::set_monitor_input`                 | Provider request tests; DDC switch needs real monitor                     | Needs live check      |
|  50 | `commands::palette_surface::set_palette_surface`  | Onix native surface handoff                        | —                                                                         | Retired by scope      |
|  51 | `commands::window::resize_palette_window`         | macOS animated Onix resize                         | —                                                                         | Retired by scope      |
|  52 | `commands::window::set_window_transparency`       | `shell::set_transparency` via `UiRequest`          | Headless request test; pointer slider test; needs desktop                 | Needs live check      |
|  53 | `commands::window_drag::set_window_drag`          | `window_drag::set_window_drag`                     | Geometry, overlay and toggle tests; live drag needs desktop               | Needs live check      |
|  54 | `commands::alt_tab::set_per_monitor_alt_tab`      | `alt_tab::set_per_monitor_alt_tab`                 | Switcher/selection tests; live overlay needs desktop                      | Needs live check      |
|  55 | `commands::alt_tab::set_alt_tab_theme`            | `theme::alt_tab_theme` + set at apply              | `theme::tests::alt_tab_theme_*`; preview requests                         | Wired                 |
|  56 | `commands::screenshot::start_screenshot`          | `Overlay::start` via `UiRequest` timer             | Headless reply test; synthetic smoke; needs desktop                       | Needs live check      |
|  57 | `commands::screenshot::show_screenshot_overlay`   | `show_cloaked`                                     | DWM/focus smoke; displayed capture needs desktop                          | Needs live check      |
|  58 | `commands::screenshot::reveal_screenshot_overlay` | `cloak`                                            | DWM/focus smoke; displayed capture needs desktop                          | Needs live check      |
|  59 | `commands::screenshot::hide_screenshot_overlay`   | `shell::hide`                                      | Escape/recapture smoke; live overlay needs desktop                        | Needs live check      |
|  60 | `commands::screenshot::finish_screenshot`         | `DesktopFrame::save_and_copy`                      | File reservation/stroke tests; live save/copy needs desktop               | Needs live check      |
|  61 | `commands::screenshot::pick_frame_color`          | `DesktopFrame::color`                              | Raw frame sampling tests; live overlay needs desktop                      | Needs live check      |
|  62 | `commands::screenshot::cancel_screenshot`         | `Overlay::cancel`                                  | Escape/recapture smoke; live overlay needs desktop                        | Needs live check      |
|  63 | `commands::shortcuts::set_global_hotkey`          | `Hotkeys::set_global` + persist/rollback           | Mock binding/rollback tests; live grab needs desktop                      | Needs live check      |
|  64 | `commands::shortcuts::set_screenshot_hotkey`      | `Hotkeys::set_screenshot` + persist/rollback       | Mock binding/rollback tests; live grab needs desktop                      | Needs live check      |
|  65 | `commands::shortcuts::set_command_hotkey`         | `Hotkeys::set_command` + persist/rollback          | Mock binding/rollback tests; live grab needs desktop                      | Needs live check      |
|  66 | `set_autostart`                                   | `Autostart::set` via tray/host service             | Throwaway registry round-trip tests                                       | Wired                 |
|  67 | `get_autostart`                                   | `Autostart::is_enabled` startup/tray               | Throwaway registry round-trip and startup tests                           | Wired                 |
|  68 | `set_game_mode`                                   | `UiRequest::SetGameMode` + game-mode swap          | `hotkeys::tests::game_mode_swaps_the_base_binding_and_routes_follow`      | Wired                 |
|  69 | `resize_palette`                                  | Wayland layer-shell sizing                         | —                                                                         | Retired by scope      |
|  70 | `recenter_palette`                                | `shell::show_scaled` recenter on width change      | `shell::tests::palette_width_tracks_scale_and_clamps_to_reference_bounds` | Wired                 |
|  71 | `env_info`                                        | —                                                  | Only Linux/macOS `@search` fallback calls it                              | Not needed on Windows |
