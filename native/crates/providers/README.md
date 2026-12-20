# `commandeer-providers`

Typed, actionable root-command providers for the Windows GPUI migration at
checkpoint `51ad4c4` (`codex/gpui-migration`, reference source `91a4244`).

The crate is deliberately independent: it owns its own `[workspace]` table and
was **not** added to `native/Cargo.toml`, `native/src`, or packaging. It does not
modify or wire the running palette. Integration is a separate composition-root
step described below.

## Scope

Ported from the current reference sources:

| Family                                                                         | Reference source                                                                             | Ported module                       |
| ------------------------------------------------------------------------------ | -------------------------------------------------------------------------------------------- | ----------------------------------- |
| Scripts, folders, metadata, inline live output, web search                     | `src/commands/index.ts`, `src-tauri/src/commands/fs.rs` (via `commandeer-services::scripts`) | `src/scripts.rs`                    |
| Quick Links, `{query}` templates, add/remove flows                             | `src/providers/quicklinks.ts`                                                                | `src/quicklinks.rs`                 |
| Notes, add/remove navigation, copy/detail Markdown                             | `src/providers/notes.ts`                                                                     | `src/notes.rs`                      |
| Windows System commands and confirmations                                      | `src/providers/system.ts`                                                                    | `src/system.rs`                     |
| Settings root/sub-steps, forms, paths, hotkeys, themes, sliders, feature gates | `src/commands/settings.ts`, `src/lib/configPaths.ts`, `src/lib/themes.ts`                    | `src/settings.rs`                   |
| Applications, running dots and launch actions                                  | `src/providers/appLauncher.ts`                                                               | `src/apps.rs`                       |
| Region screenshot trigger                                                      | `src/providers/screenshot.ts`                                                                | `src/screenshot.rs`                 |
| Volume mixer, output-device sliders, mute toggle                               | `src/providers/volume.ts`                                                                    | `src/volume.rs`                     |
| Monitor input commands, browse step and direct switches                        | `src/providers/monitorInput.ts`                                                              | `src/monitor_input.rs`              |
| Clipboard history, paste/copy and clear confirmation                           | `src/providers/clipboard.ts`                                                                 | `src/clipboard.rs`                  |
| Kill Process step, grouping, `kill <name>` inline search                       | `src/providers/processes.ts`                                                                 | `src/processes.rs`                  |
| Calculator/Time Zone input steps, live preview and inline calculator search    | `src/providers/tools.ts`, `src/providers/calculator.ts`                                      | `src/tools.rs`, `src/calculator.rs` |
| Browser bookmarks list and search                                              | `src/providers/bookmarks.ts`                                                                 | `src/bookmarks.rs`                  |
| Ctrl+K item actions, override steps, destructive confirmations                 | `src/lib/paletteActions.ts`                                                                  | `src/actions.rs`                    |
| Provider registry, priority/search ordering, complete root catalog assembly    | `src/providers/index.ts`, `src/App.tsx`                                                      | `src/registry.rs`                   |

Windows-only migration decisions applied:

- System vocabulary is Windows (`Recycle Bin`), Hibernate is present.
- macOS permissions settings and Linux-only gates are not emitted.
- Onix / **Choose Style** is retired. `settings:choose-style` is preserved only as
  `RETIRED_SETTINGS_STYLE_ID` with `redirect_retired_target` mapping it safely to
  `builtin:settings`; it is never reused for another action. `ui_style` stays
  untouched in `AppConfig` for rollback.
- `Hibernate`, `settings:per-monitor-alt-tab`, `settings:window-drag`,
  `settings:screenshot-hotkey` and GPU system stats match Windows behavior.
- All twelve providers are implemented in this crate; `load_root_catalog`
  assembles the complete `App.tsx` `refresh()` catalog in priority order with
  per-provider failure isolation. `build_root_catalog` remains the pure builder
  for host-supplied data providers (`apps`, `monitor-input`, `bookmarks`).

## Safety model

Nothing in this crate opens a URL/path, runs a script, writes config or store
files, confirms a dialog, registers a hotkey, or calls a Windows API. Every
observable operation is a typed `HostRequest` sent to an injected
`ProviderHost`:

```rust
let mut host = MemoryHost::new(); // synthetic, in-memory, records every request
let commands = load_root_catalog(&scripts, &mut host, &[])?;
let outcome = commands[0].activate(&mut host)?;
```

`MemoryHost` is the test/fixture host. It uses synthetic `default_quicklinks()`,
synthetic config, a synthetic data directory, and logs requests; it never touches
a profile, registry, clipboard, shell, or script. Confirmations default to
`false` so destructive commands require an explicit `queue_confirm(true)` (or a
suppressed key).

`File:` / `Path:` / `URL:` helpers are pure:

- Quick Link and web-search templates use the shared JavaScript-compatible
  `commandeer_core::palette::encode_uri_component` (`{query}` replacement matches
  `String.prototype.replace` with a string pattern, i.e. first occurrence only).
- `normalize_absolute_path` / `parse_search_roots` mirror `configPaths.ts`
  exactly (quote stripping, Windows drive/UNC and Unix checks, NUL rejection,
  preserving separators/case, line splitting, Windows case-insensitive dedupe).
- `ScriptService::list_scripts` remains the discovery implementation
  (`discover_script_commands` is an explicit worker-side wrapper). Tests use
  synthetic `ScriptInfo` records and the service's empty-directory sentinel only.
- `SystemActionId::to_windows_action` converts to the current
  `commandeer_windows::system::SystemAction` enum; providers never invoke it.

## Public API

Entry points re-exported from `src/lib.rs`:

- **Root catalog**
  - `settings_command`, `scripts_to_commands`, `web_search_command`,
    `quicklink_commands`, `note_commands`, `system_commands`,
    `legacy_root_prefix`.
  - `screenshot_commands`, `volume_commands`, `clipboard_commands`,
    `process_commands`, `tools_commands`, `calculator_commands` (none),
    `app_commands`/`load_app_commands`, `monitor_input_commands`/
    `load_monitor_input_commands`, `load_bookmark_commands`.
  - `ordered_providers`, `ALL_PROVIDERS`, `ProviderBucket`,
    `build_root_catalog(scripts, quicklinks, notes, features, external)`,
    `load_root_catalog(scripts, host, external)`,
    `search_providers(query, host)`.
  - Measured search classification via `ProviderSpec::search_cost()`
    (`ProviderSearchCost::Pure` for calculator, `Snapshot` for bookmarks and
    processes), plus the host-free
    `search_providers_from_snapshot(query, ProviderSearchSnapshot, rates, context)`
    path used by the palette's synchronous immediate provider search.
    `bookmark_search_from` and `process_search_from_groups` are the pure row
    builders behind it.
- **Provider helpers**
  - `apps::{AppInfo, app_command, app_commands, load_app_commands}`.
  - `volume::{AudioDevice, VOLUME_MIXER_COMMAND_ID, volume_commands}`.
  - `monitor_input::{MonitorInput, MonitorInputs, monitor_names,
monitor_input_commands, load_monitor_input_commands}`.
  - `clipboard::{ClipboardItem, clipboard_type, clipboard_metadata,
clipboard_item_to_palette, clipboard_item_from_item,
clear_clipboard_confirm_options}`.
  - `processes::{ProcessInfo, ProcessGroup, format_memory, group_sublabel,
load_process_groups_from, process_group_to_item, process_search,
process_search_from_groups, kill_all, kill_all_verified, parse_kill_query}`.
    Process kill actions carry the expected image name; activation re-lists
    processes, skips exited/reused PIDs and sends `KillProcessNamed`
    (`host.kill_process_named`) so the Windows adapter checks the image on the
    same process handle before terminating it.
  - `tools::{tools_commands, calculator_live_preview, timezones_live_preview,
commit_calculator_query(_with_context), commit_timezones_query(_with_context)}`.
  - `calculator::{calculator_search_commands(_with_context),
calculator_search_commands_with_rates}`; host searches use
    `ProviderHost::get_rates`, while the palette feeds its in-memory rates
    snapshot through `_with_rates`.
  - `bookmarks::{bookmark_command, bookmark_commands, bookmark_search,
bookmark_search_from}` using `commandeer_files::Bookmark`.
- **Commands**
  - `ProviderCommand` carries all legacy `Command` metadata (`id`, `label`,
    `description`, `icon`, `source`, `folder_name`, `is_folder`, `keywords`,
    `aliases`, `action_label`, `search_only`, `data`, `no_close`, `accessories`,
    `metadata`, `live_output_key`, `running`, `detail_markdown`), typed
    `CommandData`, typed `CommandAction`/`RootStepFactory`, and:
    - `to_core_command()`, `to_palette_item()`, `to_flat_palette_item()`,
      `to_search_record()`, `to_flat_search_record()`;
    - `activation()` (root inline-script intercept, then action, then step),
      `activate(host)`, `deep_link_step()` (navigation-only wrapper for leaf
      commands; confirmation root steps stay confirmation steps).
- **Steps**
  - `ProviderStep { id, label, placeholder, icon, kind, behavior }` with
    `to_core_step()`, `load(host)`, `on_select(item, host)`,
    `on_commit_query(query, host)`, `on_submit(values, host)`,
    `on_highlight(item, host)`, `on_exit(host)`,
    `load_slider_value(host)`, `on_slider_change(value, host)`,
    `live_preview(query, rates)` (tool input steps; deterministic
    `live_preview_with_context(query, rates, context)` also available).
  - `ProviderStepResult::{Done, Push, Replace, Pop, Stay}` and
    `to_core_step_result()` (prefer retaining the `ProviderStep` for handler
    dispatch; core `Step` alone loses callbacks).
  - Confirmation prompts use `commandeer_core::palette::ConfirmOptions` keys
    `delete-quicklink`, `delete-note` and `clear-clipboard-history`; destructive
    System commands use explicit confirm/cancel list steps.
  - Step constructors: `volume_mixer`, `volume_devices`, `volume_slider`,
    `monitor_input_list`, `clipboard_history`, `process_kill`,
    `calculator_input`, `timezones_input`, `override_alias_step`,
    `override_hotkey_step`. `volume_mixer` uses `StepKind::VolumeMixer`.
- **Item actions (Ctrl+K)**
  - `ActionContext { item, command, is_root_command, override_ }`,
    `build_item_actions(&ctx) -> Vec<ItemAction>`,
    `ItemAction { id, label, shortcut, icon, kind, submenu }`,
    `ItemActionKind`, `ItemAction::to_core_action_item()`,
    `find_action(actions, menu_path, action_id)`,
    `execute_item_action(action, host) -> Result<ActionFlow, String>` where
    `ActionFlow = Stay | Close | ActivateCommand | SelectItem | Push(ProviderStep)`.
    Covers file open/reveal/copy submenu, clipboard paste/copy, calculator copy,
    script/system/bookmark/quicklink/note actions, pin/show-at-root, alias and
    hotkey steps (`overrides:alias:<id>`, `overrides:hotkey:<id>`), and
    quicklink/note delete confirmations (refresh commands + reload step).
- **Item payloads**
  - `PaletteItem.data` carries additive typed `ItemPayload` variants for apps,
    clipboard items, bookmarks, quicklinks, notes, processes, monitor inputs
    and audio devices; `ProviderCommand::to_core_command()` maps them through.
- **Script metadata/argument requirements**
  - `CommandData::Script { script }` preserves the full `ScriptInfo` metadata.
  - `script_argument_requirements`, `script_required_argument_indexes`,
    `script_has_arguments`, `script_metadata`, `script_needs_confirmation`,
    `ScriptArgumentRequirement` expose parsed `@vicinae.argument1..3`
    requirements (ordered by index) without pretending legacy execution uses
    them: reference `run_script` still takes only the path, matching
    `docs/scripts.md`.
  - `inline_scripts` returns the focus-only poll descriptors;
    `inline_activation`/root `Activate` re-runs capture and stays open.
- **Settings helpers**
  - `settings_root_items`, `choose_theme_items`, `search_roots_items`,
    `scripts_directory_form_field`, `search_roots_form_field`,
    `theme_catalog_names`, `theme_catalog_from_store`.
  - `normalize_absolute_path`, `parse_search_roots`, `form_text_value`,
    `transparency_to_percent`, `transparency_slider_percent`,
    `percent_to_transparency`, `change_transparency_value`, `scale_to_percent`,
    `percent_to_scale`, `change_scale_value`.
  - `DebouncedConfigWriter` models the reference trailing 300 ms config writer
    (`CONFIG_WRITE_DEBOUNCE_MS`): `schedule`, `take_ready`, `flush`.
  - `FeatureFlags`/`FeatureToggle` mirror the five visibility switches plus
    game mode with reference defaults (web search/system stats on; usage off).
- **Registry**
  - `ProviderSpec` constants and `ordered_providers()` reproduce registration
    order and stable descending-priority sorting:
    `apps, screenshot, system, volume, monitor-input, clipboard, processes,
tools, quicklinks, notes, calculator, bookmarks`.

## Integration points (not yet wired)

The composition root in `native/src` should do the following later; this crate
does not claim these steps are complete:

1. **Build the root catalog**
   - Discover scripts on a worker with `ScriptService` (or
     `discover_script_commands`), derive `FeatureFlags` from native preferences
     (`game_mode` and the five visibility switches; defaults match
     `commandeer-preferences`), and call `load_root_catalog(&scripts, host, &[])`:
     it reads quicklinks/notes/apps/bookmarks/monitor inputs through the host and
     isolates individual provider failures.
   - Convert rows with `to_palette_item()` / `to_flat_palette_item()` and
     `to_search_record()` / `to_flat_search_record()`; ranking continues to use
     `commandeer_core::ranking` and user alias overrides from `overrides.json`.
     Static aliases/keywords are already in `search_text`. Root query search uses
     `search_providers(query, host)`.
2. **Activate root commands**
   - Check the idle/focus/launching guards, call `ProviderCommand::activate(host)`,
     and map `Done` (record use, close unless `no_close`), `Stay`, and
     `Push(ProviderStep)`; errors surface through palette error state. For
     navigation/deep links use `ProviderCommand::deep_link_step()` so a leaf
     command still requires explicit Enter/click.
   - `CommandData` keeps typed records (`ScriptInfo`, `Quicklink`, `Note`, app,
     clipboard, bookmark, process, monitor-input and audio-device payloads) and
     `to_core_command()` maps them onto the additive typed `ItemPayload` variants.
3. **Own step dispatch and Ctrl+K actions**
   - Keep the `ProviderStep` alongside/inside the palette step stack (or keyed by
     step id + instance). Convert metadata only for display via `to_core_step()`;
     dispatch load/select/query/form/slider/highlight/exit/live-preview to the
     matching `ProviderStep` methods. Same-id `Replace` (remove steps, theme step)
     maps to the core preserve-selection replace behavior.
   - Build the action panel from `build_item_actions(&ActionContext { .. })`,
     convert items with `to_core_action_item()`, resolve invocations with
     `find_action(actions, &menu_path, action_id)`, and apply the returned
     `ActionFlow` from `execute_item_action(action, host)`.
4. **Implement `ProviderHost` in the composition root**
   - `handle(request)` is the single mapping point:

| `HostRequest`                                                                 | Suggested mapping to current APIs                                                                                                                                                                       |
| ----------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `ReadQuicklinks` / `WriteQuicklinks`                                          | `StoreService::read_quicklinks` / `write_quicklinks`                                                                                                                                                    |
| `ReadNotes` / `WriteNotes`                                                    | `StoreService::read_notes` / `write_notes`                                                                                                                                                              |
| `ReadConfig` / `WriteConfig`                                                  | `ConfigService::read_config` / `write_config` (atomic, preserves unknown fields and `ui_style`)                                                                                                         |
| `ReadFeatures` / `SetFeature`                                                 | native preference state (`commandeer-preferences` visibility + game mode); applying game mode also re-registers the base/game hotkey; `WebSearch` toggles also refresh root commands                    |
| `NewId`                                                                       | UUID v4 (`uuid` already used by services)                                                                                                                                                               |
| `Confirm`                                                                     | palette confirmation overlay with remembered keys (`delete-note`, `delete-quicklink`, `clear-clipboard-history`)                                                                                        |
| `ReadThemes`                                                                  | `StoreService::read_themes` merged with built-in theme names via `theme_catalog_from_store` / `theme_catalog_names` (or native `assets/themes.json`)                                                    |
| `GetAutostart` / `SetAutostart`                                               | composition root's autostart adapter (registry-backed)                                                                                                                                                  |
| `SetWindowDrag`                                                               | `commandeer_windows::window_drag::set_window_drag` on a worker; persist config only after success                                                                                                       |
| `SetPerMonitorAltTab`                                                         | `commandeer_windows::alt_tab::set_per_monitor_alt_tab` on a worker; persist config only after success                                                                                                   |
| `SetGlobalHotkey` / `SetScreenshotHotkey`                                     | native validation, registration and persistence (reference `set_global_hotkey` / `set_screenshot_hotkey` semantics, collision check + rollback, update shared config)                                   |
| `RunScript` / `RunScriptCapture`                                              | `commandeer_services::scripts::run_script` / `run_script_capture` on a worker (capture keeps the shared single-flight/last-good-output rules)                                                           |
| `OpenUrl`                                                                     | native URL opener (`apps::open_url` / `ShellExecuteW`), never in provider code                                                                                                                          |
| `OpenPath`                                                                    | native shell open for the configured scripts/data/search-root path                                                                                                                                      |
| `CopyText`                                                                    | `commandeer_services::clipboard::write_clipboard_text` on a worker                                                                                                                                      |
| `SystemAction`                                                                | `action.to_windows_action()` then `commandeer_windows::system::system_action` **on the GPUI foreground thread**                                                                                         |
| `SetDarkMode`                                                                 | `commandeer_windows::appearance::set_dark_mode` on a worker                                                                                                                                             |
| `SetWindowTransparency`                                                       | latest-value coalesced window alpha (`set_window_transparency` equivalent)                                                                                                                              |
| `SetPaletteScale`                                                             | live palette scale application; persistence is separate                                                                                                                                                 |
| `ScheduleConfigWrite` / `FlushConfigWrites`                                   | stage shared config immediately, use `DebouncedConfigWriter` + serialized `ConfigService::write_config` worker; flush trailing value on step exit/dismiss                                               |
| `PreviewTheme` / `ApplyTheme` / `ApplyThemeByName` / `ApplyStyle`             | theme resolver (`native/src/theme.rs` + user themes; legacy `dark`/`light` names; fallback Tokyo Night) and Default-only style (missing/Default/Onix/unknown -> Default)                                |
| `DataDir`                                                                     | `AppPaths::data_dir_string` (creates the data dir through the service), then `OpenPath`                                                                                                                 |
| `Toast` / `RefreshCommands`                                                   | palette toast surface / rebuild root command catalog                                                                                                                                                    |
| `ListApps` / `RunningAppPaths` / `RunApp`                                     | app catalog adapter (`native/src/apps.rs`) / running-process match (`Windows` name normalization) / `apps::launch` on a worker; host owns TTL/cache                                                     |
| `ListBookmarks`                                                               | `commandeer_files::BookmarkService::list_bookmarks` on a worker                                                                                                                                         |
| `ReadClipboardHistory` / `ClearClipboardHistory` / `PasteToPrevious`          | `ClipboardDb::read_all` / `ClipboardDb::clear` / paste-to-previous flow (hides palette, writes clipboard, refocuses prior window, sends Ctrl+V; returns delivered bool) on a worker                     |
| `RevealPath`                                                                  | `commandeer_services::reveal_path`                                                                                                                                                                      |
| `ListProcesses` / `KillProcess` / `KillProcessNamed`                          | `commandeer_windows::process::{list_processes, kill_process, kill_process_named}` on a worker                                                                                                           |
| `ListAudioDevices` / `GetVolume` / `SetVolume` / `ToggleMute`                 | `commandeer_windows::audio::{list_audio_devices, get_volume, set_volume, toggle_mute}` on a worker; mixer page uses `list_audio_sessions`/session setters                                               |
| `CachedMonitorInputs` / `ListMonitorInputs` / `SetMonitorInput`               | `commandeer_windows::monitor_input::{cached_monitor_inputs, list_monitor_inputs, set_monitor_input}` on a worker                                                                                        |
| `StartScreenshot`                                                             | native screenshot overlay start (`delay_ms` or 0), same flow as the Insert hotkey                                                                                                                       |
| `HidePalette` / `ShowHud`                                                     | hide the palette window / show the HUD pill with icon (then dismiss after the reference 1 s delay)                                                                                                      |
| `ReadOverrides` / `WriteOverrides` / `SetCommandHotkey` / `ReloadCurrentStep` | `StoreService::{read_overrides, write_overrides}` (update shared override cache)/ `set_command_hotkey` semantics (validate/register/rollback/atomic write, then re-read) / re-run the current step load |
| `GetRates`                                                                    | `RatesService::get_rates` daily-cached offline fallback (synchronous from provider perspective)                                                                                                         |

5. **Provider integration**
   - All providers return typed commands/steps; convert with
     `to_palette_item()` / `to_flat_palette_item()` and dispatch search through
     `search_providers(query, host)`. Existing external buckets are no longer
     needed; `validate_provider_order` rejects them.

## Known scope boundaries

- Shell script argument collection is exposed as metadata only; execution uses
  the reference path-only `run_script` request.
- Theme variable resolution, native confirmation suppression persistence, script
  inline polling timers and single-flight capture are host responsibilities;
  this crate supplies the typed requests and state transitions.
- `System` commands model the Windows target only; Linux/macOS branch vocabulary
  and macOS permission diagnostics are intentionally omitted.
- Clipboard history `Copied` metadata uses the system locale/zone formatting
  approximation of `Date.toLocaleString()`. Calculator currency rates are
  requested through `GetRates`; async request coalescing is modeled by
  `commandeer_tools::CurrencyRatesState` and hosted by the daily `RatesService`.
- App list/running-path caching TTL is host-owned; providers map the records.
  Process/audio/monitor provider records mirror the `commandeer-windows` serde
  records (with `From` conversions on Windows) so the host boundary stays
  `PartialEq` and cfg-independent.

## Verification

```powershell
$env:CARGO_TARGET_DIR="C:\Users\lunat\.t3\worktrees\commandeer\.cargo-target"
$env:CARGO_INCREMENTAL="0"
$env:CARGO_PROFILE_DEV_DEBUG="0"
cargo test --manifest-path native/Cargo.toml -p commandeer-providers
cargo clippy --manifest-path native/Cargo.toml -p commandeer-providers --all-targets -- -D warnings
```

The focused suite covers 87 synthetic cases across registry order/assembly and
failure isolation, provider search, scripts, Quick Links, Notes, System
commands, Settings, Apps, Screenshot, Volume, Monitor Input, Clipboard,
Processes, Tools/Calculator, Bookmarks, Ctrl+K actions/overrides, and host
request ordering. No production profile, registry, clipboard, shell, process or
script is touched; all host interactions use `MemoryHost`.
