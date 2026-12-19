# Commandeer · GPUI implementation and parity checklist

Use the [Windows GPUI migration ledger](windows-gpui-ledger.md) for the current
branch, reference revision and supported scope. The checklist below retains the
earlier cross-platform audit material.

[Read the full migration plan](./Commandeer-GPUI-migration.md) · Baseline `c93f37a07d85cf100fc5988d0f348efe88992c3f`

**All boxes start open.** This is a work inventory. For each line add the implementing commit, destination symbol or retired behavior, test or recording, target OS and reviewer before checking it. Record an unsupported platform only where the current product already has that limitation. Keep this inventory synchronized with changes during migration.

## Release evidence

| Target                     | Baseline | Native shell and input | Default visuals | Commands and services | Capture | Install, import and rollback | Performance | Reviewer |
| -------------------------- | -------- | ---------------------- | --------------- | --------------------- | ------- | ---------------------------- | ----------- | -------- |
| Windows x64                | Pending  | Pending                | Pending         | Pending               | Pending | Pending                      | Pending     | Pending  |
| Linux x64 COSMIC / Wayland | Pending  | Pending                | Pending         | Pending               | Pending | Pending                      | Pending     | Pending  |
| Linux x64 X11 paths        | Pending  | Pending                | Pending         | Pending               | Pending | Pending                      | Pending     | Pending  |
| macOS arm64                | Pending  | Pending                | Pending         | Pending               | Pending | Pending                      | Pending     | Pending  |
| macOS x64                  | Pending  | Pending                | Pending         | Pending               | Pending | Pending                      | Pending     | Pending  |

## Mandatory replay scenarios

For each case save initial state, exact input events, expected visible frames, selection, ordered actions, final durable state and allowed OS differences. Use synthetic profiles. Compare destructive effects with a recording stub.

- [ ] Warm and cold hotkey → immediately type → erase → open folder → ArrowLeft → empty Backspace → reopen. No dropped keys, stale query or unintended command.
- [ ] Exercise repeat navigation through 0, 1, 24, 25, 50 and 51+ results at three scales. Keep pointer fixed, scroll, replace results, press Enter. The action matches the visible selection.
- [ ] Enter a partial @ token, select it and check the inserted space. Exercise all five modes, blank text, cancellation, no-match fallbacks and delayed out-of-order success/error.
- [ ] Fuzzy ties, aliases, pinned scripts, aliases with punctuation, identical IDs, Unicode, legacy usage and same-score rows. Compare all returned IDs, then visible highlight spans.
- [ ] Warm focus ten times with unchanged data, edit and rename scripts/bookmarks while hidden, fail watcher registration and change a running app. Confirm expected source calls.
- [ ] Rapid input → results → Ctrl+K → Copy submenu → Escape through each level. Confirm pointer, letters, numbers, Right and Enter follow the correct context.
- [ ] Open a deletion confirmation and interrupt via blur, toggle, new link, capture and another confirm. Reopen and press Enter. No previous action fires. Remember applies only after positive acceptance.
- [ ] Textarea newline, Tab, Ctrl/Cmd+Enter, selection, composition, paste, dead keys and screen-reader navigation. Check focus returns after errors.
- [ ] Theme preview → cancel → preview → save, then change scale and transparency rapidly. Interrupt on final tick. Reopen and restart with final persisted value. Test legacy Onix and unknown styles.
- [ ] Verify 2-second toasts, 1-second HUD auto-dismiss, replacement and cancellation. Old timers cannot hide the next invocation.
- [ ] Test each feature in section 6 of the plan with success, no-data, unsupported, stale and failure fixtures. Exercise two-second mixer and one-second stats refresh, and focus-gated assistant polling.
- [ ] Compare screenshot toolbar, raw color and annotated pixels, repeated captures, clipboard failure, cancellation and mixed-monitor transforms.
- [ ] Validate native shell routing on startup and second launch, tray toggle, game mode, hotkey collision, swapped hotkeys, autostart, URI navigation and registration after upgrade.
- [ ] Exercise stock, customized, read-only, corrupted, skipped-release and interrupted profiles. Verify secrets stay out of logs. Preserve user files and key identity.
- [ ] Run all installer and recovery paths, including damaged payload rejection and native-to-native second update. Verify no dependency on webview or frontend tooling.
- [ ] Attach paired release benchmark distributions and sign off on visual comparisons and real keyboard use per supported target.

## 72 registered operations

Extracted from `src-tauri/src/lib.rs`, `generate_handler!`. Two platform definitions of `run_script` count as one operation. The labels below name the intended Rust owner. Window and presentation IPC methods become internal native operations. Preserve their user-visible effect and error semantics.

### P5 · platform / system · match OS actions, variants and errors

- [ ] `set_dark_mode`
- [ ] `list_processes`
- [ ] `kill_process`
- [ ] `system_stats`
- [ ] `system_action`

### P2 · services / storage · retain atomic writes, paths and rollback compatibility

- [ ] `read_config`
- [ ] `write_config`
- [ ] `data_dir`
- [ ] `read_quicklinks`
- [ ] `write_quicklinks`
- [ ] `read_notes`
- [ ] `write_notes`
- [ ] `read_overrides`
- [ ] `write_overrides`
- [ ] `read_themes`

### P5 · services / scripts · keep scanner, open/reveal, previews, launch and capture

- [ ] `list_scripts`
- [ ] `run_script`
- [ ] `run_script_capture`
- [ ] `reveal_path`
- [ ] `read_text_preview`

### P5 · services / external · reuse retrieval, caches, normalization and error paths

- [ ] `antigravity_usage`
- [ ] `claude_usage`
- [ ] `codex_usage`
- [ ] `get_rates`

### P5 · platform / clipboard · monitor, encrypt, deduplicate and restore focus

- [ ] `paste_to_previous`
- [ ] `read_clipboard_history`
- [ ] `clear_clipboard_history`
- [ ] `write_clipboard_text`

### P5 · platform / permissions · preserve status checks and settings links

- [ ] `permission_status`
- [ ] `open_permission_settings`

### P5 · services / files · watchers, index and OS search fallbacks

- [ ] `explorer_location`
- [ ] `list_files_recursive`
- [ ] `watch_command_sources`
- [ ] `search_files`
- [ ] `file_info`
- [ ] `path_icon`

### P5 · services / discovery · reuse scanning, platform launch and icon adapters

- [ ] `list_apps`
- [ ] `running_app_paths`
- [ ] `run_app`
- [ ] `list_bookmarks`

### P5 · platform / audio · device controls and exact session IDs

- [ ] `list_audio_devices`
- [ ] `get_volume`
- [ ] `set_volume`
- [ ] `list_audio_sessions`
- [ ] `set_audio_session_volume`
- [ ] `toggle_audio_session_mute`
- [ ] `toggle_mute`

### P5 · platform / inputs · keep DDC capability detection, caching and switching

- [ ] `cached_monitor_inputs`
- [ ] `list_monitor_inputs`
- [ ] `set_monitor_input`

### P4 · platform / palette · replace IPC with native geometry, opacity and Default material only

- [ ] `set_palette_surface`
- [ ] `resize_palette_window`
- [ ] `set_window_transparency`
- [ ] `resize_palette`
- [ ] `recenter_palette`

### P5 · platform / drag · retain platform pumps, hit tests and mover

- [ ] `set_window_drag`

### P5 · platform / switcher · preserve overlay, theme and focus rules

- [ ] `set_per_monitor_alt_tab`
- [ ] `set_alt_tab_theme`

### P6 · platform + UI / capture · replace webview presentation, retain image processing

- [ ] `start_screenshot`
- [ ] `show_screenshot_overlay`
- [ ] `reveal_screenshot_overlay`
- [ ] `hide_screenshot_overlay`
- [ ] `finish_screenshot`
- [ ] `pick_frame_color`
- [ ] `cancel_screenshot`

### P5 · platform / activation · replace host registration, preserve intent and rollback

- [ ] `set_global_hotkey`
- [ ] `set_screenshot_hotkey`
- [ ] `set_command_hotkey`
- [ ] `set_autostart`
- [ ] `get_autostart`
- [ ] `set_game_mode`

### P2 · app / diagnostics · expose equivalent environment details

- [ ] `env_info`

## Frontend implementation · 74

- [ ] `src/App.tsx` — P3 · core / assembly · port provider order, refresh and cache behavior
- [ ] `src/commands/fileSearch.ts` — P3 · core / file modes · preserve folder snapshots, global ranking and activation
- [ ] `src/commands/globalFileSearch.ts` — P3 · core / file modes · preserve folder snapshots, global ranking and activation
- [ ] `src/commands/index.ts` — P3 · core / scripts · retain generated IDs, folders, launch and confirmation
- [ ] `src/commands/settings.ts` — P5 · core + UI / settings · omit style chooser, test persistence and validation
- [ ] `src/components/ActionPanel.tsx` — P4 · UI / navigation · check order, visibility, submenus and shortcuts
- [ ] `src/components/AntigravityUsage.tsx` — P5 · UI / panels · match data, status, backoff and focus rules
- [ ] `src/components/ClaudeUsage.tsx` — P5 · UI / panels · match data, status, backoff and focus rules
- [ ] `src/components/CodexUsage.tsx` — P5 · UI / panels · match data, status, backoff and focus rules
- [ ] `src/components/ConfirmOverlay.tsx` — P4 · UI / feedback · test timing, cancellation and error recovery
- [ ] `src/components/DetailPane.tsx` — P4 · UI / detail · port supported Markdown, rendering and actions
- [ ] `src/components/Footer.tsx` — P4 · UI / navigation · check order, visibility, submenus and shortcuts
- [ ] `src/components/FormView.tsx` — P4 · UI / editing · test text composition, field-specific shortcuts and focus
- [ ] `src/components/HighlightedLabel.tsx` — P4 · UI / results · match layout, scroll, hit tests and selection
- [ ] `src/components/HudOverlay.tsx` — P4 · UI / feedback · test timing, cancellation and error recovery
- [ ] `src/components/Icon.tsx` — P4 · UI / assets · port SVG registry, named icons, fallbacks and tint
- [ ] `src/components/OnixOpticalShell.tsx` — P9 · remove Onix · verify safe Default fallback, no optical dependencies
- [ ] `src/components/Palette.tsx` — P4 · UI / palette · test activation, dismissal and focus during reload
- [ ] `src/components/PaletteStatePanel.tsx` — P4 · UI / feedback · test timing, cancellation and error recovery
- [ ] `src/components/ResultRow.tsx` — P4 · UI / results · match layout, scroll, hit tests and selection
- [ ] `src/components/ResultsGrid.tsx` — P4 · UI / results · match layout, scroll, hit tests and selection
- [ ] `src/components/ResultsList.tsx` — P4 · UI / results · match layout, scroll, hit tests and selection
- [ ] `src/components/ScreenshotOverlay.tsx` — P6 · UI / screenshot · triggers, gesture and frame parity, retry and clear
- [ ] `src/components/SearchInput.tsx` — P4 · UI / editing · test text composition, field-specific shortcuts and focus
- [ ] `src/components/SelectionLens.tsx` — P4 · UI / selection · retire lens, retain hit-test and highlight invariants
- [ ] `src/components/StepBreadcrumb.tsx` — P4 · UI / navigation · check order, visibility, submenus and shortcuts
- [ ] `src/components/SystemStats.tsx` — P5 · UI / panels · match data, status, backoff and focus rules
- [ ] `src/components/Toast.tsx` — P4 · UI / feedback · test timing, cancellation and error recovery
- [ ] `src/components/VolumeMixer.tsx` — P5 · UI / audio · retain app sessions, controls and navigation
- [ ] `src/hooks/useInlineScripts.ts` — P5 · services / scripts · verify single flight, timers, refresh and timeout
- [ ] `src/hooks/useOnixOptics.ts` — P9 · remove Onix · verify safe Default fallback, no optical dependencies
- [ ] `src/hooks/usePaletteFeedback.ts` — P4 · UI / feedback · test timing, cancellation and error recovery
- [ ] `src/hooks/usePaletteWindowSize.ts` — P4 · UI / geometry · keep Default timing and DPI cases, retire bloom
- [ ] `src/hooks/useWindowFocused.ts` — P4 · UI / focus · native visibility, no stale callbacks or hidden polling
- [ ] `src/index.css` — P4 · UI / Default · translate surviving tokens and retire optical rules
- [ ] `src/lib/appEvents.ts` — P2 · app / host · replace global bridge and IPC with typed Rust calls
- [ ] `src/lib/commandDeepLink.ts` — P3 · core / navigation · replay reducer, menu, deep-link and confirmation traces
- [ ] `src/lib/configPaths.ts` — P5 · core + UI / settings · omit style chooser, test persistence and validation
- [ ] `src/lib/confirm.ts` — P3 · core / navigation · replay reducer, menu, deep-link and confirmation traces
- [ ] `src/lib/frecency.ts` — P3 · core / search · reproduce full order, highlights and use history
- [ ] `src/lib/fuzzy.ts` — P3 · core / search · reproduce full order, highlights and use history
- [ ] `src/lib/markdown.ts` — P4 · UI / detail · port supported Markdown, rendering and actions
- [ ] `src/lib/math.ts` — P3 · core / tools · exact calculation, formatting and DST fixtures
- [ ] `src/lib/onixPresentation.ts` — P9 · remove Onix · verify safe Default fallback, no optical dependencies
- [ ] `src/lib/overrides.ts` — P5 · core + UI / settings · omit style chooser, test persistence and validation
- [ ] `src/lib/paletteActions.ts` — P3 · core / navigation · replay reducer, menu, deep-link and confirmation traces
- [ ] `src/lib/paletteItems.ts` — P3 · core / command model · preserve typed IDs, items, steps and effects
- [ ] `src/lib/paletteModes.ts` — P3 · core / navigation · replay reducer, menu, deep-link and confirmation traces
- [ ] `src/lib/paletteNavigation.ts` — P3 · core / navigation · replay reducer, menu, deep-link and confirmation traces
- [ ] `src/lib/paletteRanking.ts` — P3 · core / search · reproduce full order, highlights and use history
- [ ] `src/lib/paletteReducer.ts` — P3 · core / navigation · replay reducer, menu, deep-link and confirmation traces
- [ ] `src/lib/performance.ts` — P8 · instrumentation · native timing spans without private data
- [ ] `src/lib/scroll.ts` — P4 · UI / results · match layout, scroll, hit tests and selection
- [ ] `src/lib/styles.ts` — P4 · UI / Default · translate surviving tokens and retire optical rules
- [ ] `src/lib/tauri.ts` — P2 · app / host · replace global bridge and IPC with typed Rust calls
- [ ] `src/lib/themes.ts` — P4 · UI / themes · 27 palettes, user maps, preview, native colors
- [ ] `src/lib/timezones.ts` — P3 · core / tools · exact calculation, formatting and DST fixtures
- [ ] `src/main.tsx` — P2 · app / host · replace global bridge and IPC with typed Rust calls
- [ ] `src/providers/appLauncher.ts` — P3 · core / providers · verify each emitted ID, label, action and platform filter
- [ ] `src/providers/bookmarks.ts` — P3 · core / providers · verify each emitted ID, label, action and platform filter
- [ ] `src/providers/calculator.ts` — P3 · core / tools · exact calculation, formatting and DST fixtures
- [ ] `src/providers/clipboard.ts` — P3 · core / providers · verify each emitted ID, label, action and platform filter
- [ ] `src/providers/index.ts` — P3 · core / assembly · port provider order, refresh and cache behavior
- [ ] `src/providers/monitorInput.ts` — P3 · core / providers · verify each emitted ID, label, action and platform filter
- [ ] `src/providers/notes.ts` — P3 · core / providers · verify each emitted ID, label, action and platform filter
- [ ] `src/providers/processes.ts` — P3 · core / providers · verify each emitted ID, label, action and platform filter
- [ ] `src/providers/quicklinks.ts` — P3 · core / providers · verify each emitted ID, label, action and platform filter
- [ ] `src/providers/screenshot.ts` — P6 · UI / screenshot · triggers, gesture and frame parity, retry and clear
- [ ] `src/providers/snapshot.ts` — P3 · core / assembly · port provider order, refresh and cache behavior
- [ ] `src/providers/system.ts` — P3 · core / providers · verify each emitted ID, label, action and platform filter
- [ ] `src/providers/tools.ts` — P3 · core / providers · verify each emitted ID, label, action and platform filter
- [ ] `src/providers/volume.ts` — P3 · core / providers · verify each emitted ID, label, action and platform filter
- [ ] `src/types.ts` — P3 · core / command model · preserve typed IDs, items, steps and effects
- [ ] `src/vite-env.d.ts` — P9 · retire frontend build declaration

## Frontend regression suites · 28

- [ ] `src/commands/settingsPaths.test.ts` — P5 · core + UI / settings · omit style chooser, test persistence and validation
- [ ] `src/components/AntigravityUsage.test.tsx` — P5 · UI / panels · match data, status, backoff and focus rules
- [ ] `src/components/ClaudeUsage.test.tsx` — P5 · UI / panels · match data, status, backoff and focus rules
- [ ] `src/components/Footer.test.tsx` — P4 · UI / navigation · check order, visibility, submenus and shortcuts
- [ ] `src/components/FormView.test.tsx` — P4 · UI / editing · test text composition, field-specific shortcuts and focus
- [ ] `src/components/OnixOpticalShell.test.tsx` — P9 · remove Onix · verify safe Default fallback, no optical dependencies
- [ ] `src/components/PaletteRefresh.test.tsx` — P4 · UI / palette · test activation, dismissal and focus during reload
- [ ] `src/components/ResultsList.test.tsx` — P4 · UI / results · match layout, scroll, hit tests and selection
- [ ] `src/components/SearchInput.test.tsx` — P4 · UI / editing · test text composition, field-specific shortcuts and focus
- [ ] `src/components/SelectionLens.test.tsx` — P4 · UI / selection · retire lens, retain hit-test and highlight invariants
- [ ] `src/components/SystemStats.test.tsx` — P5 · UI / panels · match data, status, backoff and focus rules
- [ ] `src/components/VolumeMixer.test.ts` — P5 · UI / audio · retain app sessions, controls and navigation
- [ ] `src/hooks/useInlineScripts.test.ts` — P5 · services / scripts · verify single flight, timers, refresh and timeout
- [ ] `src/hooks/useOnixOptics.test.ts` — P9 · remove Onix · verify safe Default fallback, no optical dependencies
- [ ] `src/hooks/usePaletteFeedback.test.ts` — P4 · UI / feedback · test timing, cancellation and error recovery
- [ ] `src/hooks/usePaletteWindowSize.test.tsx` — P4 · UI / geometry · keep Default timing and DPI cases, retire bloom
- [ ] `src/hooks/useWindowFocused.test.ts` — P4 · UI / focus · native visibility, no stale callbacks or hidden polling
- [ ] `src/lib/commandDeepLink.test.ts` — P3 · core / navigation · replay reducer, menu, deep-link and confirmation traces
- [ ] `src/lib/configPaths.test.ts` — P5 · core + UI / settings · omit style chooser, test persistence and validation
- [ ] `src/lib/fuzzy.test.ts` — P3 · core / search · reproduce full order, highlights and use history
- [ ] `src/lib/onixPresentation.test.ts` — P9 · remove Onix · verify safe Default fallback, no optical dependencies
- [ ] `src/lib/paletteItems.test.ts` — P3 · core / command model · preserve typed IDs, items, steps and effects
- [ ] `src/lib/paletteRanking.test.ts` — P3 · core / search · reproduce full order, highlights and use history
- [ ] `src/lib/paletteReducer.test.ts` — P3 · core / navigation · replay reducer, menu, deep-link and confirmation traces
- [ ] `src/lib/styles.test.ts` — P4 · UI / Default · translate surviving tokens and retire optical rules
- [ ] `src/providers/calculator.test.ts` — P3 · core / tools · exact calculation, formatting and DST fixtures
- [ ] `src/providers/destructiveActions.test.ts` — P3 · core / navigation · replay reducer, menu, deep-link and confirmation traces
- [ ] `src/providers/monitorInput.test.ts` — P3 · core / providers · verify each emitted ID, label, action and platform filter

## Rust source, including non-IPC services · 44

- [ ] `src-tauri/src/commands/alt_tab.rs` — P5 · platform / switcher · preserve overlay, theme and focus rules
- [ ] `src-tauri/src/commands/antigravity.rs` — P5 · services / external · reuse retrieval, caches, normalization and error paths
- [ ] `src-tauri/src/commands/appearance.rs` — P5 · platform / system · match OS actions, variants and errors
- [ ] `src-tauri/src/commands/audio.rs` — P5 · platform / audio · device controls and exact session IDs
- [ ] `src-tauri/src/commands/bookmarks.rs` — P5 · services / discovery · reuse scanning, platform launch and icon adapters
- [ ] `src-tauri/src/commands/claude.rs` — P5 · services / external · reuse retrieval, caches, normalization and error paths
- [ ] `src-tauri/src/commands/clipboard.rs` — P5 · platform / clipboard · monitor, encrypt, deduplicate and restore focus
- [ ] `src-tauri/src/commands/clipboard/crypto.rs` — P5 · platform / clipboard · monitor, encrypt, deduplicate and restore focus
- [ ] `src-tauri/src/commands/clipboard/db.rs` — P5 · platform / clipboard · monitor, encrypt, deduplicate and restore focus
- [ ] `src-tauri/src/commands/codex.rs` — P5 · services / external · reuse retrieval, caches, normalization and error paths
- [ ] `src-tauri/src/commands/command_sources.rs` — P5 · services / files · watchers, index and OS search fallbacks
- [ ] `src-tauri/src/commands/config.rs` — P2 · services / storage · retain atomic writes, paths and rollback compatibility
- [ ] `src-tauri/src/commands/deeplink.rs` — P5 · platform / activation · replace host registration, preserve intent and rollback
- [ ] `src-tauri/src/commands/desktop.rs` — P5 · services / discovery · reuse scanning, platform launch and icon adapters
- [ ] `src-tauri/src/commands/explorer.rs` — P5 · services / files · watchers, index and OS search fallbacks
- [ ] `src-tauri/src/commands/file_index.rs` — P5 · services / files · watchers, index and OS search fallbacks
- [ ] `src-tauri/src/commands/fs.rs` — P5 · services / scripts · keep scanner, open/reveal, previews, launch and capture
- [ ] `src-tauri/src/commands/icons.rs` — P5 · services / discovery · reuse scanning, platform launch and icon adapters
- [ ] `src-tauri/src/commands/launcher.rs` — P5 · services / discovery · reuse scanning, platform launch and icon adapters
- [ ] `src-tauri/src/commands/linux_shortcuts.rs` — P5 · platform / activation · replace host registration, preserve intent and rollback
- [ ] `src-tauri/src/commands/mod.rs` — P2 · app / startup · replace Tauri wiring and OS event routing
- [ ] `src-tauri/src/commands/monitor_input.rs` — P5 · platform / inputs · keep DDC capability detection, caching and switching
- [ ] `src-tauri/src/commands/palette_surface.rs` — P4 · platform / palette · replace IPC with native geometry, opacity and Default material only
- [ ] `src-tauri/src/commands/paste.rs` — P5 · platform / clipboard · monitor, encrypt, deduplicate and restore focus
- [ ] `src-tauri/src/commands/permissions.rs` — P5 · platform / permissions · preserve status checks and settings links
- [ ] `src-tauri/src/commands/persistence.rs` — P2 · services / storage · retain atomic writes, paths and rollback compatibility
- [ ] `src-tauri/src/commands/process.rs` — P5 · platform / system · match OS actions, variants and errors
- [ ] `src-tauri/src/commands/rates.rs` — P5 · services / external · reuse retrieval, caches, normalization and error paths
- [ ] `src-tauri/src/commands/screenshot.rs` — P6 · platform + UI / capture · replace webview presentation, retain image processing
- [ ] `src-tauri/src/commands/search.rs` — P5 · services / files · watchers, index and OS search fallbacks
- [ ] `src-tauri/src/commands/shortcuts.rs` — P5 · platform / activation · replace host registration, preserve intent and rollback
- [ ] `src-tauri/src/commands/stats.rs` — P5 · platform / system · match OS actions, variants and errors
- [ ] `src-tauri/src/commands/store.rs` — P2 · services / storage · retain atomic writes, paths and rollback compatibility
- [ ] `src-tauri/src/commands/system.rs` — P5 · platform / system · match OS actions, variants and errors
- [ ] `src-tauri/src/commands/updater.rs` — P7 · update · replace plugin and preserve signed update behavior
- [ ] `src-tauri/src/commands/window_drag.rs` — P5 · platform / drag · retain platform pumps, hit tests and mover
- [ ] `src-tauri/src/commands/window_drag/mac.rs` — P5 · platform / drag · retain platform pumps, hit tests and mover
- [ ] `src-tauri/src/commands/window_drag/win.rs` — P5 · platform / drag · retain platform pumps, hit tests and mover
- [ ] `src-tauri/src/commands/window_drag/win/hover.rs` — P5 · platform / drag · retain platform pumps, hit tests and mover
- [ ] `src-tauri/src/commands/window_drag/win/mover.rs` — P5 · platform / drag · retain platform pumps, hit tests and mover
- [ ] `src-tauri/src/commands/window_drag/win/snap.rs` — P5 · platform / drag · retain platform pumps, hit tests and mover
- [ ] `src-tauri/src/commands/window.rs` — P4 · platform / palette · replace IPC with native geometry, opacity and Default material only
- [ ] `src-tauri/src/lib.rs` — P2 · app / startup · replace Tauri wiring and OS event routing
- [ ] `src-tauri/src/main.rs` — P2 · app / startup · replace Tauri wiring and OS event routing

## Benchmarks, release and agent integration · 12

- [ ] `.agents/hooks/check-agent-sync.mjs` — P9 · verify synchronized native shipping steps and repository hooks
- [ ] `.agents/hooks/ship-reminder.mjs` — P9 · verify synchronized native shipping steps and repository hooks
- [ ] `.agents/skills/ship-change/SKILL.md` — P9 · verify synchronized native shipping steps and repository hooks
- [ ] `.claude/settings.json` — P9 · verify synchronized native shipping steps and repository hooks
- [ ] `.claude/skills/ship-change/SKILL.md` — P9 · verify synchronized native shipping steps and repository hooks
- [ ] `.codex/hooks.json` — P9 · verify synchronized native shipping steps and repository hooks
- [ ] `.github/scripts/atomic-release.mjs` — P7 · preserve release contract, version tests, identity and assets in native packaging
- [ ] `.github/scripts/atomic-release.node-test.mjs` — P7 · preserve release contract, version tests, identity and assets in native packaging
- [ ] `.github/workflows/release.yml` — P7 · preserve release contract, version tests, identity and assets in native packaging
- [ ] `bench/compare.mjs` — P0 + P8 · freeze old fixture and port paired comparisons to Rust
- [ ] `bench/fixture.ts` — P0 + P8 · freeze old fixture and port paired comparisons to Rust
- [ ] `bench/palette.test.ts` — P0 + P8 · freeze old fixture and port paired comparisons to Rust

## Additional configuration and documentation · 27

- [ ] `src-tauri/Cargo.toml` — P2 + P9 · root workspace, pinned dependencies, native formatting and clean build
- [ ] `src-tauri/Cargo.lock` — P2 + P9 · root workspace, pinned dependencies, native formatting and clean build
- [ ] `src-tauri/build.rs` — P9 · migrate remaining responsibilities and assets, retire obsolete frontend or Tauri build files
- [ ] `src-tauri/capabilities/default.json` — P9 · migrate remaining responsibilities and assets, retire obsolete frontend or Tauri build files
- [ ] `src-tauri/rustfmt.toml` — P2 + P9 · root workspace, pinned dependencies, native formatting and clean build
- [ ] `src-tauri/tauri.conf.json` — P7 · preserve release contract, version tests, identity and assets in native packaging
- [ ] `src-tauri/tauri.linux.conf.json` — P7 · preserve release contract, version tests, identity and assets in native packaging
- [ ] `src-tauri/icons/` — P7 · preserve release contract, version tests, identity and assets in native packaging
- [ ] `.husky/pre-commit` — P9 · verify synchronized native shipping steps and repository hooks
- [ ] `index.html` — P9 · migrate remaining responsibilities and assets, retire obsolete frontend or Tauri build files
- [ ] `favicon.svg` — P9 · migrate remaining responsibilities and assets, retire obsolete frontend or Tauri build files
- [ ] `package.json` — P9 · migrate remaining responsibilities and assets, retire obsolete frontend or Tauri build files
- [ ] `bun.lock` — P9 · migrate remaining responsibilities and assets, retire obsolete frontend or Tauri build files
- [ ] `vite.config.ts` — P9 · migrate remaining responsibilities and assets, retire obsolete frontend or Tauri build files
- [ ] `tsconfig.json` — P9 · migrate remaining responsibilities and assets, retire obsolete frontend or Tauri build files
- [ ] `eslint.config.js` — P9 · migrate remaining responsibilities and assets, retire obsolete frontend or Tauri build files
- [ ] `release.cjs` — P7 · preserve release contract, version tests, identity and assets in native packaging
- [ ] `tauri.cjs` — P7 · preserve release contract, version tests, identity and assets in native packaging
- [ ] `tauri-version-tests.cjs` — P7 · preserve release contract, version tests, identity and assets in native packaging
- [ ] `AGENTS.md` — P9 · align documentation and editor support with the new workspace
- [ ] `CLAUDE.md` — P9 · verify synchronized native shipping steps and repository hooks
- [ ] `README.md` — P9 · align documentation and editor support with the new workspace
- [ ] `RELEASING.md` — P9 · align documentation and editor support with the new workspace
- [ ] `TODO.md` — P9 · align documentation and editor support with the new workspace
- [ ] `docs/` — P9 · align documentation and editor support with the new workspace
- [ ] `.vscode/` — P9 · align documentation and editor support with the new workspace
- [ ] `.zed/` — P9 · align documentation and editor support with the new workspace
