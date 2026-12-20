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

## Latency harness and report

`windows-latency.ps1` starts one GPUI executable with a disposable synthetic
profile (`COMMANDEER_PROFILE_ROOT`), an opt-in perf trace (`COMMANDEER_PERF_TRACE`)
and `COMMANDEER_NO_AUTOHIDE=1`, then runs named trials. Each trial is recorded
with a name and ISO timestamps in `trials.json` and gets its own trace CSV
sliced from the append-only trace file (the app flushes the trace when the
palette hides, so every measured block hides between interactions).

### Run the live trial

Arrange exclusive desktop time with the owner first. Close every Commandeer
process (the script refuses to start while `commandeer`, `commandeer-gpui` or
the given executable name is running) and use a disposable output directory
outside the production `%APPDATA%\dev.commandeer*` and
`%LOCALAPPDATA%\dev.commandeer*` profiles:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File native/bench/windows-latency.ps1 `
  -Executable native\target\release\commandeer-gpui.exe `
  -OutputDirectory "$env:TEMP\commandeer-latency-run"
```

Options: `-Commands 500|2000|5000|20000` (default 5000 synthetic scripts),
`-Rounds` (default 3, repetitions per condition),
`-Trials open-type,typing,navigation,churn,idle` (default all; comma-separated
names or repeated arguments; `all` selects all), `-IdleSeconds` (default 4),
`-StartupDelayMs` (default 4000), `-WarnSeconds` (default 2), `-OpenTimeoutMs`,
`-HideTimeoutMs` and `-DryRun`. The default suite at 5000 commands is nominally
about 72 seconds by timing arithmetic; treat that as a design estimate, not a
measured run (indexing 20,000 scripts, slow startup or repeated retries add
time).

Trials:

- `open-type` — hotkey, then characters after 0/5/15 ms, settle, dismiss; three
  cycles per block.
- `typing` — one character, broad (`perf`), narrow (`00042`), no match
  (`zzzzzzzz`), erase (Backspace x8) and retype at 8/16/33/100 ms.
- `navigation` — query `bkt-h` (50 rows), hold Down, reverse Up; then query
  `bkt-b` (2 rows), hold Down, reverse, hold Down and press Enter while the key
  is held. The harness reads the selected accessibility row before Enter and
  checks the activation marker log contains that exact `script:<id>` once.
- `churn` — queries `bkt-z`, `bkt-a`, `bkt-b`, `bkt-c`, `bkt-d`, `bkt-e`,
  `bkt-f`, `bkt-g`, `bkt-h` yielding 0/1/2/12/13/14/24/25/50 script matches at
  8/16/33/100 ms spacing.
- `idle` — palette hidden and settled for `-IdleSeconds`; records process CPU
  time, handle count, private/working-set memory, thread count and trace bytes,
  then uses a short show/hide flush probe to count trace events buffered while
  hidden (events before the probe's `Hotkey`).

Generated synthetic scripts live under `fixtures/scripts/` (`lat*.ps1`,
titles `Perf Command 00001` …). Their only side effect is appending their
`script:<forward path>` id to `markers/activated.log` inside the output
directory. The profile mirrors `windows-parity.ps1`:
`profiles/native/roaming/dev.commandeer/` (`config.json`, `quicklinks.json`,
`notes.json`, `overrides.json`, `rates.json`, `themes/synthetic-parity.json`,
`.identifier-migrated-v1`), `profiles/native/local/dev.commandeer/` and
`profiles/native/home/Documents/synthetic-home.txt`.

Safety: the live run warns for `-WarnSeconds` before taking the desktop,
shows its own full-screen fixture form, moves the cursor to that form, records
the cursor and previous foreground HWND/process, and restores both in
`finally`. It stops only the process it started (never by process name), uses
no clipboard operations and any synthetic activation writes only inside the
output directory. Before every injected chord, character, Backspace and key
repeat it checks that the foreground window still belongs to the palette or
its own fixture/typing target; if foreground leaves those processes it throws
immediately without sending the pending input. Runs and dry runs never touch
production profiles.

Harness fixes: foreground waits tolerate the transient no-foreground gap after
hide; the navigation Enter check accepts any synthetic `bkt` row in 1..50
(fuzzy matching ranks rows 1–50) and still verifies the activated id matches the
selected row; Markdown report numbers format with invariant culture instead of
printing literal `0.###`/`0.####` format strings.

### Report a trace

`latency-report.ps1` reads one or two trace CSVs (`nanos,mark,a,b`) plus
optional `trials.json` metadata and writes `latency-report.json` and
`latency-report.md` (and prints the Markdown; `-Quiet` prints only the paths):

```powershell
# All trials from one live run (metadata references its per-trial traces)
powershell -NoProfile -ExecutionPolicy Bypass -File native/bench/latency-report.ps1 `
  -Metadata "$env:TEMP\commandeer-latency-run\trials.json" `
  -OutputDirectory "$env:TEMP\commandeer-latency-report"

# Two inputs side by side (before/after), with trial metadata
powershell -NoProfile -ExecutionPolicy Bypass -File native/bench/latency-report.ps1 `
  -Trace "before\traces\typing.csv,after\traces\typing.csv" `
  -Metadata "before\trials.json,after\trials.json" `
  -OutputDirectory "$env:TEMP\commandeer-latency-compare" -RefreshHz 144
```

`-Trace` accepts one or two trace CSVs, metadata JSON, or directories
containing `trials.json`; `-Metadata` pairs trial metadata by index or selects
the matching trial by trace filename/name. Outputs per trial: sample counts,
nearest-rank p50/p95/p99/max for `QueryInput->RenderEnd`,
`QueryInput->Frame`, `KeyInput->RenderEnd`, `RankStart->RankEnd`,
`RenderStart->RenderEnd` and `Show->Frame`; work counts (ranks, rows built,
layouts, resize requests/writes/skips, renders, icon batches, scrolls) and
per-input-event ratios; same-size writes; frame gaps in active Show..Hide
sessions; dropped/malformed events; geometry and idle summaries when metadata
provides them; and a before/after table for two inputs.

Pairing definitions are printed in the report and encoded in
`latency-report.ps1`: each `RenderEnd` pairs the most recent `QueryInput` (or
`KeyInput`) since the previous `RenderEnd`, so several inputs before one render
are coalesced to the newest and the earlier ones are counted as coalesced; a
trailing input with no render is counted as an unmatched/missing render.
`QueryInput->Frame` pairs the oldest queued `RenderEnd` with the next `Frame`
callback. `Show->Frame` pairs the first `Frame` after each `Show`; the `Show`
mark now fires earlier in the open sequence, so use `Hotkey -> first Frame` for
open-latency comparisons. Percentiles use nearest rank
(`sorted[ceil(p/100*n)-1]`) on raw nanoseconds, then milliseconds rounded to 3
decimals; empty samples are `n/a`/`null`.

### Compare before and after

Run release builds with the same command count and trial set, close every other
Commandeer instance, and keep the desktop hands-off during each run (no other
input, screenshots or video). Alternate build order across pairs and give each
run its own output directory outside production profiles:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File native/bench/windows-latency.ps1 `
  -Executable <before.exe> -OutputDirectory <before> -Commands 5000
powershell -NoProfile -ExecutionPolicy Bypass -File native/bench/windows-latency.ps1 `
  -Executable <after.exe> -OutputDirectory <after> -Commands 5000

powershell -NoProfile -ExecutionPolicy Bypass -File native/bench/latency-report.ps1 `
  -Metadata "<before>\trials.json,<after>\trials.json" `
  -OutputDirectory <report> -RefreshHz <hz>
```

Use `-Commands 20000` for the stress comparison and set `-RefreshHz` to the
display refresh rate (for example 280). One before/after pair per report; run a
separate report for each additional pair.

Metric caveats: `KeyInput -> RenderEnd` p95 can show an inflated value (about
9.4 ms in the final build) because the harness sends Ctrl+A, waits 8 ms and
select-all no longer causes a palette render, so the report pairs it with the
next character's render. Frame "long gaps" while active are expected because
frames are only produced on change.

Limits: `Mark::Frame` is a GPUI `Window::on_next_frame` callback, not proof of
displayed pixels, swap-chain presentation, DWM composition or visual
correctness. Trace timestamps omit hardware input and presentation latency.
`ResizeWrite` records a native size write attempt, not actual bounds; use
`geometry/<trial>.csv` (`block,elapsedNanos,left,top,right,bottom,width,height`,
changes only) and the geometry summary sampled by a separate high-resolution
`GetWindowRect` thread. Same-size writes are consecutive `ResizeWrite` events
with identical dimensions. Frame gaps are GPUI callback gaps inside active
sessions, not refresh misses; frames are only produced on change. The
131,072-event trace buffer drops overflow events and reports them as
`DroppedEvents`; missing events can make pairing and
gaps incomplete, and an empty trace is not evidence of no work. Hidden idle
events are only observable at the next hide flush, so the idle probe flush
separates hidden-buffered events from probe events. The harness does not
capture pixels, GPU timing or DWM presentation.

### Validate without launching

```powershell
# Generate synthetic fixtures/profile and the plan only (no app/input/cursor)
powershell -NoProfile -ExecutionPolicy Bypass -File native/bench/windows-latency.ps1 `
  -Executable fake-native.exe -OutputDirectory "$env:TEMP\commandeer-latency-dryrun" `
  -Commands 500 -DryRun

# Synthetic report unit tests (coalescing, missing renders, dropped events, empty trace, comparison)
powershell -NoProfile -ExecutionPolicy Bypass -File native/bench/latency-report.tests.ps1
```
