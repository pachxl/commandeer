# `commandeer-providers`

Typed, actionable root-command providers for the Windows GPUI migration at
checkpoint `51ad4c4` (`codex/gpui-migration`, reference source `91a4244`).

The crate is deliberately independent: it owns its own `[workspace]` table and
was **not** added to `native/Cargo.toml`, `native/src`, or packaging. It does not
modify or wire the running palette. Integration is a separate composition-root
step described below.

## Scope

Ported from the current reference sources:

| Family                                                                         | Reference source                                                                             | Ported module       |
| ------------------------------------------------------------------------------ | -------------------------------------------------------------------------------------------- | ------------------- |
| Scripts, folders, metadata, inline live output, web search                     | `src/commands/index.ts`, `src-tauri/src/commands/fs.rs` (via `commandeer-services::scripts`) | `src/scripts.rs`    |
| Quick Links, `{query}` templates, add/remove flows                             | `src/providers/quicklinks.ts`                                                                | `src/quicklinks.rs` |
| Notes, add/remove navigation, copy/detail Markdown                             | `src/providers/notes.ts`                                                                     | `src/notes.rs`      |
| Windows System commands and confirmations                                      | `src/providers/system.ts`                                                                    | `src/system.rs`     |
| Settings root/sub-steps, forms, paths, hotkeys, themes, sliders, feature gates | `src/commands/settings.ts`, `src/lib/configPaths.ts`, `src/lib/themes.ts`                    | `src/settings.rs`   |
| Provider registry, priority ordering, root catalog assembly                    | `src/providers/index.ts`, `src/App.tsx`                                                      | `src/registry.rs`   |

Windows-only migration decisions applied:

- System vocabulary is Windows (`Recycle Bin`), Hibernate is present.
- macOS permissions settings and Linux-only gates are not emitted.
- Onix / **Choose Style** is retired. `settings:choose-style` is preserved only as
  `RETIRED_SETTINGS_STYLE_ID` with `redirect_retired_target` mapping it safely to
  `builtin:settings`; it is never reused for another action. `ui_style` stays
  untouched in `AppConfig` for rollback.
- `Hibernate`, `settings:per-monitor-alt-tab`, `settings:window-drag`,
  `settings:screenshot-hotkey` and GPU system stats match Windows behavior.

Not implemented in this crate: the other providers (Apps, Screenshot, Volume,
Monitor Input, Clipboard, Processes, Tools, Calculator, Bookmarks). They are
accepted as external `ProviderBucket`s by `build_root_catalog` so priority and
tie ordering remain exact. No stub is presented as wired.

## Safety model

Nothing in this crate opens a URL/path, runs a script, writes config or store
files, confirms a dialog, registers a hotkey, or calls a Windows API. Every
observable operation is a typed `HostRequest` sent to an injected
`ProviderHost`:

```rust
let mut host = MemoryHost::new(); // synthetic, in-memory, records every request
let commands = build_root_catalog(&scripts, &quicklinks, &notes, &features, &external)?;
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
  - `ordered_providers`, `ALL_PROVIDERS`, `ProviderBucket`,
    `build_root_catalog(scripts, quicklinks, notes, features, external)`,
    `load_root_catalog(scripts, host, external)`.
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
    `load_slider_value(host)`, `on_slider_change(value, host)`.
  - `ProviderStepResult::{Done, Push, Replace, Pop, Stay}` and
    `to_core_step_result()` (prefer retaining the `ProviderStep` for handler
    dispatch; core `Step` alone loses callbacks).
  - Confirmation prompts use `commandeer_core::palette::ConfirmOptions` keys
    `delete-quicklink` and `delete-note`; destructive System commands use
    explicit confirm/cancel list steps.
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
     `discover_script_commands`), read quicklinks/notes with `StoreService`
     (`read_quicklinks` seeds stable default IDs; `read_notes`), derive
     `FeatureFlags` from native preferences (`game_mode` and the five visibility
     switches; defaults match `commandeer-preferences`), and pass remaining
     providers as `ProviderBucket`s to `build_root_catalog`.
   - Convert rows with `to_palette_item()` / `to_flat_palette_item()` and
     `to_search_record()` / `to_flat_search_record()`; ranking continues to use
     `commandeer_core::ranking` and user alias overrides from `overrides.json`.
     Static aliases/keywords are already in `search_text`.
2. **Activate root commands**
   - Check the idle/focus/launching guards, call `ProviderCommand::activate(host)`,
     and map `Done` (record use, close unless `no_close`), `Stay`, and
     `Push(ProviderStep)`; errors surface through palette error state. For
     navigation/deep links use `ProviderCommand::deep_link_step()` so a leaf
     command still requires explicit Enter/click.
   - `ProviderCommand::data` keeps the typed legacy payload (`ScriptInfo`,
     `Quicklink`, `Note`); core `PaletteItem.data` remains a string payload
     because `commandeer_core::palette::ItemPayload` has no custom variants.
3. **Own step dispatch**
   - Keep the `ProviderStep` alongside/inside the palette step stack (or keyed by
     step id + instance). Convert metadata only for display via `to_core_step()`;
     dispatch load/select/query/form/slider/highlight/exit to the matching
     `ProviderStep` methods. Same-id `Replace` (remove steps, theme step) maps to
     the core preserve-selection replace behavior.
4. **Implement `ProviderHost` in the composition root**
   - `handle(request)` is the single mapping point:

| `HostRequest`                                                     | Suggested mapping to current APIs                                                                                                                                                    |
| ----------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `ReadQuicklinks` / `WriteQuicklinks`                              | `StoreService::read_quicklinks` / `write_quicklinks`                                                                                                                                 |
| `ReadNotes` / `WriteNotes`                                        | `StoreService::read_notes` / `write_notes`                                                                                                                                           |
| `ReadConfig` / `WriteConfig`                                      | `ConfigService::read_config` / `write_config` (atomic, preserves unknown fields and `ui_style`)                                                                                      |
| `ReadFeatures` / `SetFeature`                                     | native preference state (`commandeer-preferences` visibility + game mode); applying game mode also re-registers the base/game hotkey; `WebSearch` toggles also refresh root commands |
| `NewId`                                                           | UUID v4 (`uuid` already used by services)                                                                                                                                            |
| `Confirm`                                                         | palette confirmation overlay with remembered keys (`delete-note`, `delete-quicklink`)                                                                                                |
| `ReadThemes`                                                      | `StoreService::read_themes` merged with built-in theme names via `theme_catalog_from_store` / `theme_catalog_names` (or native `assets/themes.json`)                                 |
| `GetAutostart` / `SetAutostart`                                   | composition root's autostart adapter (registry-backed)                                                                                                                               |
| `SetWindowDrag`                                                   | `commandeer_windows::window_drag::set_window_drag` on a worker; persist config only after success                                                                                    |
| `SetPerMonitorAltTab`                                             | `commandeer_windows::alt_tab::set_per_monitor_alt_tab` on a worker; persist config only after success                                                                                |
| `SetGlobalHotkey` / `SetScreenshotHotkey`                         | native validation, registration and persistence (reference `set_global_hotkey` / `set_screenshot_hotkey` semantics, collision check + rollback, update shared config)                |
| `RunScript` / `RunScriptCapture`                                  | `commandeer_services::scripts::run_script` / `run_script_capture` on a worker (capture keeps the shared single-flight/last-good-output rules)                                        |
| `OpenUrl`                                                         | native URL opener (`apps::open_url` / `ShellExecuteW`), never in provider code                                                                                                       |
| `OpenPath`                                                        | native shell open for the configured scripts/data/search-root path                                                                                                                   |
| `CopyText`                                                        | `commandeer_services::clipboard::write_clipboard_text` on a worker                                                                                                                   |
| `SystemAction`                                                    | `action.to_windows_action()` then `commandeer_windows::system::system_action` **on the GPUI foreground thread**                                                                      |
| `SetDarkMode`                                                     | `commandeer_windows::appearance::set_dark_mode` on a worker                                                                                                                          |
| `SetWindowTransparency`                                           | latest-value coalesced window alpha (`set_window_transparency` equivalent)                                                                                                           |
| `SetPaletteScale`                                                 | live palette scale application; persistence is separate                                                                                                                              |
| `ScheduleConfigWrite` / `FlushConfigWrites`                       | stage shared config immediately, use `DebouncedConfigWriter` + serialized `ConfigService::write_config` worker; flush trailing value on step exit/dismiss                            |
| `PreviewTheme` / `ApplyTheme` / `ApplyThemeByName` / `ApplyStyle` | theme resolver (`native/src/theme.rs` + user themes; legacy `dark`/`light` names; fallback Tokyo Night) and Default-only style (missing/Default/Onix/unknown -> Default)             |
| `DataDir`                                                         | `AppPaths::data_dir_string` (creates the data dir through the service), then `OpenPath`                                                                                              |
| `Toast` / `RefreshCommands`                                       | palette toast surface / rebuild root command catalog                                                                                                                                 |

5. **Follow-up providers**
   - Supply Apps, Screenshot, Volume, Monitor Input, Clipboard, Processes, Tools,
     Calculator and Bookmarks as `ProviderBucket`s once their crates/adapters are
     wired; reject duplicates is already enforced by `build_root_catalog`.

## Known scope boundaries

- Shell script argument collection is exposed as metadata only; execution uses
  the reference path-only `run_script` request.
- Theme variable resolution, native confirmation suppression persistence, script
  inline polling timers and single-flight capture are host responsibilities;
  this crate supplies the typed requests and state transitions.
- `System` commands model the Windows target only; Linux/macOS branch vocabulary
  and macOS permission diagnostics are intentionally omitted.
- `CommandData::Quicklink` / `Note` are not representable in the core
  `ItemPayload`; host dispatch should use `ProviderCommand.data` and item ids.

## Verification

```powershell
$env:CARGO_TARGET_DIR="$env:TEMP\commandeer-providers-target"
cargo test --manifest-path native/crates/providers/Cargo.toml --offline
cargo clippy --manifest-path native/crates/providers/Cargo.toml --offline --all-targets -- -D warnings
```

The focused suite covers 46 synthetic cases across registry order/assembly,
script metadata/arguments/confirmation/inline refresh, Quick Link templates/add
/remove/URL encoding, Notes preview/copy/add/remove, Windows System commands and
confirmations, Settings root/sub-steps/forms/paths/hotkeys/themes/sliders/feature
gates and request ordering. No production profile, registry, clipboard, shell or
script is touched.
