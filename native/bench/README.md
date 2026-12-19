# Windows GPUI visual + behavioural parity harness

`windows-parity.ps1` drives the archived reference build and the GPUI build
through the same scripted steps in `parity-scenarios.json`, one app at a time,
captures each palette frame, and compares the pairs with
`parity-compare.ps1`.

## Run

From the repository root (interactive Windows desktop, no other Commandeer
instance running, both builds use `Ctrl+Space`):

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File native/bench/windows-parity.ps1 `
  -Reference "$env:TEMP\commandeer-gpui-reference-91a4244\source\src-tauri\target\release\commandeer.exe" `
  -Native native\target\release\commandeer-gpui.exe `
  -OutputDirectory "$env:TEMP\commandeer-parity-run"
```

Run a subset with `-Scenario`:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File native/bench/windows-parity.ps1 `
  -Reference <reference.exe> -Native <native.exe> -OutputDirectory <dir> `
  -Scenario empty-root,typed-query-ranked,theme-preview
```

The harness refuses to start while any other Commandeer process is running,
generates fresh synthetic fixtures and profiles each run, swaps the isolated
reference app-data profile (`%APPDATA%\dev.commandeer.gpui-reference-91a4244`
by default) and starts the reference with an empty isolated local-data/WebView
profile (`%LOCALAPPDATA%\dev.commandeer.gpui-reference-91a4244` by default),
both with backup/restore, gives the native
build `COMMANDEER_PROFILE_ROOT=<OutputDirectory>\profiles\native`, restores the
cursor and original foreground, closes the fixture, any synthetic Explorer
window it opened, and every app it started.

Outputs under `-OutputDirectory`:

- `fixtures/` — synthetic scripts, files, a long-name file and `Demos/` folder
  shared by both profiles.
- `profiles/reference` and `profiles/native/roaming/dev.commandeer` — identical
  `config.json`, `quicklinks.json`, `notes.json`, `overrides.json`, `themes/`,
  and fresh synthetic `rates.json` (`USD/EUR/GBP/JPY`, `fetched_day` = today).
- `captures/{reference,native}/<scenario>/<capture>.png`
- `differences/<scenario>/<capture>-diff.png`
- `report.json`, `comparison-report.json`, `comparison-report.html`

The HTML comparison report shows reference, native and difference images per
scenario with window size delta, differing-pixel percentage, and connected
bounding boxes. Pixels within the scenario file's `defaultMasks` / scenario
`masks` / capture-step `masks` rectangles (the 1 px caret strips) are excluded
from the comparison and drawn blue in the difference image. Tune the caret
`x` coordinates for the display DPI/font if needed; `-CompareTolerance`
(default 12 per channel) is the pixel difference threshold.

Scenarios never send Enter on system/power/monitor commands, never adjust the
volume/mute keys in the mixer, and never copy to the clipboard. Quick link
add/remove and note add are guarded with exact accessible-text checks so the
build lacking a row skips the Enter instead of activating a fallback row.

## Validate without launching

```powershell
# Profile generation, scenario parsing and planned steps (no app/input/cursor)
powershell -NoProfile -ExecutionPolicy Bypass -File native/bench/windows-parity.ps1 `
  -Reference fake-reference.exe -Native fake-native.exe `
  -OutputDirectory "$env:TEMP\commandeer-parity-dryrun" -DryRun

# Synthetic comparer unit tests (identical, 1 px shift, colour, size, mask)
powershell -NoProfile -ExecutionPolicy Bypass -File native/bench/parity-compare.tests.ps1
```

Scenario steps support: `key` (`chord`, optional `count`, `guardText`,
`intervalMs`), `text`, `replace`, `waitStable` (`quietMs`, `timeoutMs`,
`minMs`), `wait` (`ms`), `capture` (`name`, optional `masks`) and `expect`
(`accessibleText`, `notAccessibleText`, `fieldValue`, `fieldValueContains`,
`selectedRow`, `rangeValue`). `guardText` is an exact accessible-name check;
when absent the key is skipped and recorded. A scenario with
`"foreground": "explorer"` opens a disposable File Explorer window on the
synthetic file root for `@search` and closes it afterwards.
