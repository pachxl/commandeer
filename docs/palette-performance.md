# Palette search performance on Windows

The test branch compared root command search with commit `abe3d5d` on Windows
using Node 26.13.1 and the project's installed Fzf 0.5.2. Matching the 5,000-row
fixture took about 5 ms less per query at the median. Broad searches still took
multiple frames at 60 Hz.

| Commands | Before median | After median | Time saved | Before p95 | After p95 |
| -------: | ------------: | -----------: | ---------: | ---------: | --------: |
|      500 |       1.48 ms |      1.16 ms |      21.7% |    2.92 ms |   2.82 ms |
|    2,000 |       6.00 ms |      4.70 ms |      21.7% |   12.33 ms |  10.50 ms |
|    5,000 |      21.77 ms |     16.80 ms |      22.8% |   46.69 ms |  38.95 ms |

## Reproduce the comparison

Run `npm run bench:compare` from a trusted checkout with the baseline in Git
history. It loads the baseline helpers from Git and the candidate helpers
from the working tree. Both use the same dependencies, empty usage history
and deterministic command data. It checks all returned IDs in order, including
rows beyond the first 50, after every pair. No branch switching is required.

Each run warms both implementations with the same 20 queries, then makes
six passes of 20 queries per size. The first implementation alternates each
pass. The table reports the median of three runs for each statistic, using
unrounded timings to compute reductions. All 1,080 timed pairs agreed.

Separate-process runs varied considerably, including a worse p95 for the
new code at 5,000 commands in one batch (71 ms vs 49 ms). The paired runs
gave both revisions the same runtime conditions. Neither method measures
cold indexing, browser IO, IPC, UI rendering, or hotkey-to-paint latency.
The cache trades memory for CPU. Measure retained memory and real input
latency on representative PCs before deciding whether to change the renderer.

## Avoided work

The `npm run bench:palette` fixture mounts App with a stub palette, simulated
focus events and mocked native commands. It also calls the provider registry
for twenty ordinary queries that have passed the debounce. These are call
counts, independent of how long a real browser database takes to read.

| Scenario                     | Operation                    | Before | After |
| ---------------------------- | ---------------------------- | -----: | ----: |
| 10 warm focus events         | Script loads                 |     10 |     0 |
| 10 warm focus events         | Bookmark loads               |     10 |     0 |
| 10 warm focus events         | New command arrays published |     10 |     0 |
| 20 settled provider searches | Bookmark loads               |     20 |     0 |

A source change, a failed watch, a running-app change or the reconciliation
interval can cause real work on focus. The fixture holds those inputs steady.
See [testing](testing.md#palette-performance) for live timing and regression checks.

## Design references

[Everything's index documentation](https://www.voidtools.com/en-us/support/everything/indexes/)
describes reusing current indexes and tracking changes. [File Pilot's directory
tracking notes](https://filepilot.tech/starlog/2025-11-08-v0.6.0) describe native
change notifications. Commandeer uses its existing cross-platform `notify`
dependency for the specific directories contributing commands. The existing
SQLite global file index and screenshot pipeline remain separate.
