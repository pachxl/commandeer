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
- A 25-trial zero-delay GPUI run observed the first character in 22 query
  fields, in the previous editor twice, and in neither accessible field once.
  All 25 trials delivered the character after a 40 ms delay. These traces are
  local under `%TEMP%/commandeer-gpui-probe-deps`. The failures still block
  lossless activation parity.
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

On 2026-12-19 `build.ps1 -BuildNative` built the `production-profile` executable
and preflight helper and compiled a 5.8 MB installer with NSIS 3.13. The result
was not executed. Legacy upgrades close the old app before the preflight, since
the running app locks the preference store, and start it again if setup fails.
Install, upgrade, rollback and uninstall still need a disposable Windows profile.

## Command inventory

The 71 rows match the live reference's `generate_handler!` order. Record the
implementation symbol, focused test, Windows observation and reviewer before
marking behavior verified. Retained behavior may move behind a direct Rust API
or an internal UI event.

|  ID | Reference registration                            | Native implementation or disposition          | Evidence                                      | Status            |
| --: | ------------------------------------------------- | --------------------------------------------- | --------------------------------------------- | ----------------- |
|   1 | `commands::appearance::set_dark_mode`             | `windows::appearance::set_dark_mode`          | Compile verified                              | Service extracted |
|   2 | `commands::config::read_config`                   | `ConfigService::read_config`                  | Profile fixtures                              | Service extracted |
|   3 | `commands::config::write_config`                  | `ConfigService::write_config`                 | Atomic save and legacy fixtures               | Service extracted |
|   4 | `commands::fs::list_scripts`                      | `scripts::list_scripts`                       | Synthetic script fixtures                     | Service extracted |
|   5 | `commands::fs::run_script`                        | `scripts::run_script`                         | Compile verified                              | Service extracted |
|   6 | `commands::fs::run_script_capture`                | `scripts::run_script_capture`                 | Synthetic command capture                     | Service extracted |
|   7 | `commands::fs::reveal_path`                       | `scripts::reveal_path`                        | Compile verified                              | Service extracted |
|   8 | `commands::antigravity::antigravity_usage`        | `usage::antigravity::fetch_antigravity_usage` | Synthetic CLI output tests                    | Service extracted |
|   9 | `commands::claude::claude_usage`                  | `usage::claude::fetch_claude_usage`           | Synthetic credentials and local HTTP fixtures | Service extracted |
|  10 | `commands::codex::codex_usage`                    | `usage::codex::fetch_codex_usage`             | Synthetic credentials and local HTTP fixtures | Service extracted |
|  11 | `commands::store::data_dir`                       | `AppPaths::data_dir_string`                   | Isolated paths tests                          | Service extracted |
|  12 | `commands::store::read_quicklinks`                | `StoreService::read_quicklinks`               | Isolated store fixtures                       | Service extracted |
|  13 | `commands::store::write_quicklinks`               | `StoreService::write_quicklinks`              | Isolated store fixtures                       | Service extracted |
|  14 | `commands::store::read_notes`                     | `StoreService::read_notes`                    | Isolated store fixtures                       | Service extracted |
|  15 | `commands::store::write_notes`                    | `StoreService::write_notes`                   | Isolated store fixtures                       | Service extracted |
|  16 | `commands::store::read_overrides`                 | `StoreService::read_overrides`                | Isolated store fixtures                       | Service extracted |
|  17 | `commands::store::write_overrides`                | `StoreService::write_overrides`               | Isolated store fixtures                       | Service extracted |
|  18 | `commands::store::read_themes`                    | `StoreService::read_themes`                   | Isolated store fixtures                       | Service extracted |
|  19 | `commands::paste::paste_to_previous`              | `Foreground::paste`                           | Native prototype Ctrl+Shift+V                 | In progress       |
|  20 | `commands::permissions::permission_status`        | macOS permissions status                      | —                                             | Retired by scope  |
|  21 | `commands::permissions::open_permission_settings` | macOS privacy panes                           | —                                             | Retired by scope  |
|  22 | `commands::clipboard::read_clipboard_history`     | `ClipboardDb::read_all`                       | Synthetic DPAPI SQLite tests                  | Service extracted |
|  23 | `commands::clipboard::clear_clipboard_history`    | `ClipboardDb::clear`                          | Synthetic DPAPI SQLite tests                  | Service extracted |
|  24 | `commands::clipboard::write_clipboard_text`       | `clipboard::write_clipboard_text`             | Compile verified                              | Service extracted |
|  25 | `commands::rates::get_rates`                      | `RatesService`                                | Injected fetch and stale cache fixtures       | Service extracted |
|  26 | `commands::explorer::explorer_location`           | `ExplorerSession::capture_hwnd`               | Session and synthetic location tests          | In progress       |
|  27 | `commands::explorer::list_files_recursive`        | `explorer::list_files_recursive`              | Injected directory tests                      | In progress       |
|  28 | `commands::launcher::list_apps`                   | `apps::installed_apps`                        | Windows app catalog and search smoke          | In progress       |
|  29 | `commands::launcher::running_app_paths`           | —                                             | —                                             | Open              |
|  30 | `commands::launcher::run_app`                     | `apps::launch`                                | Character Map search and launch smoke         | In progress       |
|  31 | `commands::bookmarks::list_bookmarks`             | `BookmarkService::list_bookmarks`             | Synthetic Chromium and Firefox fixtures       | Service extracted |
|  32 | `commands::search::search_files`                  | `FileSearchService::search_files`             | FTS5, Everything adapter and walk tests       | In progress       |
|  33 | `commands::search::file_info`                     | `search::file_info`                           | Synthetic file fixtures                       | Service extracted |
|  34 | `commands::search::path_icon`                     | `IconService::path_icon`                      | Synthetic cache reuse tests                   | Service extracted |
|  35 | `commands::fs::read_text_preview`                 | `scripts::read_text_preview`                  | Synthetic preview tests                       | Service extracted |
|  36 | `commands::process::list_processes`               | `process::list_processes`                     | Windows snapshot smoke                        | Service extracted |
|  37 | `commands::process::kill_process`                 | `process::kill_process`                       | Compile verified                              | Service extracted |
|  38 | `commands::stats::system_stats`                   | `stats::system_stats`                         | Windows stats smoke                           | Service extracted |
|  39 | `commands::system::system_action`                 | `system::system_action`                       | Compile verified                              | Service extracted |
|  40 | `commands::audio::list_audio_devices`             | `audio::list_audio_devices`                   | Windows Core Audio smoke                      | Service extracted |
|  41 | `commands::audio::get_volume`                     | `audio::get_volume`                           | Windows Core Audio smoke                      | Service extracted |
|  42 | `commands::audio::set_volume`                     | `audio::set_volume`                           | Windows Core Audio smoke                      | Service extracted |
|  43 | `commands::audio::list_audio_sessions`            | `audio::list_audio_sessions`                  | Windows Core Audio smoke and GPUI mixer path  | In progress       |
|  44 | `commands::audio::set_audio_session_volume`       | `audio::set_audio_session_volume`             | Windows Core Audio smoke and GPUI mixer path  | In progress       |
|  45 | `commands::audio::toggle_audio_session_mute`      | `audio::toggle_audio_session_mute`            | GPUI mixer path                               | In progress       |
|  46 | `commands::audio::toggle_mute`                    | `audio::toggle_mute`                          | Compile verified                              | Service extracted |
|  47 | `commands::monitor_input::cached_monitor_inputs`  | `monitor_input::cached_monitor_inputs`        | Capability parser tests                       | Service extracted |
|  48 | `commands::monitor_input::list_monitor_inputs`    | `monitor_input::list_monitor_inputs`          | Capability parser tests                       | Service extracted |
|  49 | `commands::monitor_input::set_monitor_input`      | `monitor_input::set_monitor_input`            | Compile verified                              | Service extracted |
|  50 | `commands::palette_surface::set_palette_surface`  | Onix native surface handoff                   | —                                             | Retired by scope  |
|  51 | `commands::window::resize_palette_window`         | macOS animated Onix resize                    | —                                             | Retired by scope  |
|  52 | `commands::window::set_window_transparency`       | `shell::set_transparency`                     | Layered composition probe                     | In progress       |
|  53 | `commands::window_drag::set_window_drag`          | `window_drag::set_window_drag`                | Geometry, overlay and on/off toggle tests     | Service extracted |
|  54 | `commands::alt_tab::set_per_monitor_alt_tab`      | `alt_tab::set_per_monitor_alt_tab`            | Switcher and selection tests                  | Service extracted |
|  55 | `commands::alt_tab::set_alt_tab_theme`            | `alt_tab::set_alt_tab_theme`                  | Compile verified                              | Service extracted |
|  56 | `commands::screenshot::start_screenshot`          | `Overlay::start`                              | Synthetic desktop smoke                       | In progress       |
|  57 | `commands::screenshot::show_screenshot_overlay`   | `show_cloaked`                                | DWM and focus smoke                           | In progress       |
|  58 | `commands::screenshot::reveal_screenshot_overlay` | `cloak`                                       | DWM and focus smoke                           | In progress       |
|  59 | `commands::screenshot::hide_screenshot_overlay`   | `shell::hide`                                 | Escape and recapture smoke                    | In progress       |
|  60 | `commands::screenshot::finish_screenshot`         | `DesktopFrame::save_and_copy`                 | File reservation and stroke tests             | In progress       |
|  61 | `commands::screenshot::pick_frame_color`          | `DesktopFrame::color`                         | Native raw frame sampling                     | In progress       |
|  62 | `commands::screenshot::cancel_screenshot`         | `Overlay::cancel`                             | Escape and recapture smoke                    | In progress       |
|  63 | `commands::shortcuts::set_global_hotkey`          | `Hotkeys::set_global`                         | Transactional binding tests                   | In progress       |
|  64 | `commands::shortcuts::set_screenshot_hotkey`      | `Hotkeys::set_screenshot`                     | Transactional binding tests                   | In progress       |
|  65 | `commands::shortcuts::set_command_hotkey`         | `Hotkeys::set_command`                        | Transactional binding tests                   | In progress       |
|  66 | `set_autostart`                                   | `Autostart::set`                              | Throwaway registry key tests                  | Service extracted |
|  67 | `get_autostart`                                   | `Autostart::is_enabled`                       | Throwaway registry key tests                  | Service extracted |
|  68 | `set_game_mode`                                   | —                                             | —                                             | Open              |
|  69 | `resize_palette`                                  | Wayland layer-shell sizing                    | —                                             | Retired by scope  |
|  70 | `recenter_palette`                                | —                                             | —                                             | Open              |
|  71 | `env_info`                                        | —                                             | —                                             | Open              |
