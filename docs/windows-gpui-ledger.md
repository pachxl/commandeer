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
