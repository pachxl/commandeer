# Windows GPUI · Responsiveness, reliability and visual refinement

> The responsiveness of **Everything**, the rendering consistency of **Zed**, and the interaction polish of **Raycast**.

**Speed always wins.** Open immediately, keep every keystroke, and let the user act as soon as the right result appears. Smoothness means the interface holds still where the user is looking, even as work finishes elsewhere. Visual changes should make the next action easier to see.

This is the current round on `codex/gpui-migration`, starting at `b360701`. Use it as a menu of opportunities. Follow the most noticeable problem or the strongest new finding. Combine, reorder or drop work freely. A small fix that removes a visible hitch is worth more than a faster benchmark nobody can feel.

**Leave the 100 ms typing shrink policy alone this round.** No timing experiments or changes to its deadline. Keep immediate growth, explicit panel and step resizing, top alignment and single dividers. Keep motion off. The [earlier plan](windows-gpui-performance.md) remains background for the completed overhaul.

## Where to start

Try one ordinary interaction with the release build. Open over an editor, type immediately, arrow through files with previews, open Actions, back out, clear the query, toggle a usage panel and dismiss. Repeat with cold icons, a slow file path and the pointer resting over the results. Watch the caret, first row, selected item and footer at normal speed. Start with whichever breaks the rhythm. If everything looks stable, move to the first-key and focus checks.

The [ledger](windows-gpui-ledger.md) records 5,000-command ranking at 0.4–0.55 ms p95 and 20,000 at 1.5 ms p95. Keep the current synchronous ranker unless new traces implicate it. The best remaining opportunities are likely in opening, asynchronous updates, frame consistency and execution under load.

## Keep the whole interaction smooth

| Moment                      | Improvement to try                                                                                                                                                                                          | Evidence it helped                                                                                          |
| --------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------- |
| First reveal                | Trace focus, detail preparation, first draw and first correct displayed frame separately. Preserve a stable opening height and working input while details arrive.                                          | No blank or stale first frame, lost first key, focus steal or second jump on a warm open.                   |
| Fast typing and clearing    | Keep caret and text independent of provider work. Coalesce superseded visual updates. Hold stable space for a pending source only when it prevents a visible flash.                                         | No transient empty state, stale clickable results or suggestion flicker. The most recent query wins.        |
| Arrow keys, hover and wheel | Repaint only changed selection, detail and footer information. Recheck scrolling when icons or results arrive under a stationary pointer.                                                                   | No reranking for pure selection, scroll snap-back, ghost hover or mismatch between highlight and Enter.     |
| Files and previews          | Prioritize visible icons and the selected detail. Reuse image handles, bound pending requests and ignore superseded completions. Check long paths, missing files, large images and rapid direction changes. | Names arrive promptly, icons resolve in place, and previews never show another selection's contents.        |
| Panels and controls         | Check mixer polling, usage data, stats, live scripts, sliders and theme previews while typing. Keep numbers and units aligned. Recompute layout only when measured content needs it.                        | No shifting columns, focus resets, unintended resizing or sluggish drag. Longer messages still fit.         |
| Secondary surfaces          | Exercise forms, menus, confirmations, HUD, toasts, grid, Alt+Tab and screenshot selection. Check pointer capture, keyboard ownership, fast cancellation and reopening.                                      | No input through overlays, stale messages, late dismissal, black capture frame or toolbar lag.              |
| Display changes             | Trace same-size native writes, DPI conversion and bounds notifications. Keep a necessary repair if Windows changed the real bounds.                                                                         | No avoidable duplicate writes, one-pixel oscillation, clipped controls or drift between pointer and target. |

### Investigate the preview path first if opening stutters

[Open preparation](../native/src/palette/lifecycle.rs) calls [detail preload](../native/src/palette/sync.rs). A cache miss can wait up to 6 ms for a worker. A [cache hit](../native/src/palette/detail.rs) can still read file metadata synchronously. The worker timeout does not bound that filesystem call. These are plausible causes of occasional stalls. Measure their actual contribution before replacing anything.

- Trace cache lookup, metadata, worker queue, wait and reveal separately for hit, miss, changed, deleted and deliberately delayed synthetic files. Include a delay longer than the preload budget. Compare the first usable frame and final geometry.
- If a stall is measurable, reserve known pane geometry from memory and validate metadata off the UI thread. Show an immediately useful label or neutral preview area while validation runs. Never expose stale private content. Apply a result only to the owning session, query, selection, path and file version.
- Bound worker concurrency and cancel or discard superseded work. Remove synchronous waiting only if the result stays visually stable. Repeatedly reopen and change selection while a previous load is still running. Check for leaked threads and a second layout jump.

## Refine Default without losing its character

Keep the compact silhouette, familiar hierarchy, theme identity, existing controls and keyboard muscle memory. Start with the **search field, one selected result and the footer together**. These are visible on nearly every invocation. Make a small before/after pair and judge it at actual size. Carry a successful detail into other views only where it solves the same problem.

| Area                    | Specific direction                                                                                                                                                                                  | Reject the change if…                                                                                                    |
| ----------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------ |
| Typography              | Align the search glyph, caret and text optically. Separate command names, secondary paths and shortcuts through restrained weight and contrast. Check descenders, mixed scripts and fallback fonts. | Text becomes heavier everywhere, long names truncate earlier without a clear benefit, or the caret moves during loading. |
| Result rows             | Normalize apparent icon size within existing slots. Align leading edges, running dots, labels and right-side metadata. Make fuzzy highlights readable inside the selection.                         | Rows shift when icons load, selection becomes ambiguous, fewer commands fit or the user's theme loses its accent.        |
| Spacing and edges       | Carry a consistent horizontal inset through search, results and footer. Check single-pixel separators, corner clipping and edge contrast over bright and dark desktops.                             | Extra chrome competes with content, fractional DPI blurs lines or the surface flickers when resized.                     |
| Actions and feedback    | Keep key hints quiet but legible. Match baseline, corner treatment and pressed/focused states across Actions, forms and confirmations. Let destructive actions stand out clearly.                   | The primary action, keyboard focus or danger is harder to identify, or hit areas shrink.                                 |
| Panels and empty states | Align values, progress bars and reset times. Give errors a clear next action. Keep loading and empty states visually quiet and proportionate.                                                       | A polling tick moves adjacent content or a simple status starts looking like a dashboard.                                |

Avoid decorative gradients, glowing borders, nested cards, pills around every label, oversized whitespace, animated selection and new effects added for novelty. No Onix revival. Use existing [theme roles](../native/src/theme.rs) and [shared layout](../native/src/views/layout.rs) first. Introduce a shared value when multiple surfaces genuinely need it. Preserve custom theme files and accessibility settings.

**Visual review.** Use the [view gallery](../native/examples/view_gallery.rs) for quick comparisons, then test the real palette with Tokyo Night, a light theme and a custom theme. Check ordinary and dense data, keyboard and pointer, high contrast, 100% and fractional Windows DPI, and reduced/enlarged app scale. Compare aligned stills and a short real-time recording. Look for faster recognition, cleaner alignment or less distraction. If the improvement is hard to explain, keep the simpler version. Record intentional differences before updating visual baselines.

## Reliability takes priority whenever it breaks

- **Activation.** Retest the current hotkey bridge under idle and CPU/disk pressure. Send the first character immediately, then burst typing, IME composition and Enter. Inspect the previous editor as well as the palette. If foreground acquisition fails, dismiss safely without pulling focus back from a newer window.
- **Execution.** Force late catalog refresh, removed items, reordered provider results and rapid menu reopening. Use harmless fixture actions to confirm that only the intended visible target runs once. Cancel a confirmation by blur, toggle and Escape. No pending action can survive dismissal.
- **Persistence.** Reproduce the intermittent `concurrent_writes_to_one_path_are_serialized` failure in [persistence.rs](../native/crates/services/src/persistence.rs) under contention. Capture the actual failing operation and OS error. Distinguish test interference from a real write failure. Preserve atomicity, final settings and recovery. Avoid masking the failure with sleeps or blanket retries.
- **Real Windows paths.** Check paste, Explorer, Everything, tray, hotkeys, screen-reader announcements, mixed monitors, mouse double-click then drag/type, capture save/copy and cancellation. Keep installer, Tauri upgrade, signed update and rollback rehearsals on a disposable Windows profile or VM before release. No production profile access or installer runs on the owner's machine.

## Reduce memory without buying it back with latency

The overhaul increased private bytes from roughly 98 to 106 MB at 5,000 commands and 211 to 246 MB at 20,000. Profile retained allocations after startup, repeated searches, catalog replacement, image-heavy browsing and settling hidden. Separate CPU allocations, GPU textures, file caches and transient peaks.

Check duplicate normalized strings and record ownership first. Then consider sharing immutable data, dropping superseded snapshots and bounding icon/preview caches by bytes. Preserve hot reopen data. Avoid aggressive trimming on hide that simply moves work to the next open. Keep a change only if it reduces retained memory without a repeatable regression in typing, opening or scrolling.

## Targets and proportionate verification

These are guideposts for warmed release builds on the ledger machine. Rebaseline the current tip because the last recorded performance pairs predate the latest panel fixes. Treat timing numbers as diagnostic aids. Wrong actions, lost input and data loss always require a fix.

| Signal                          | Aim                                                                                                                                                                             |
| ------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Hotkey to first GPUI frame mark | Preserve approximately 10 ms p95 or better at 5,000 commands and 16 ms at 20,000.                                                                                               |
| Query input to GPUI frame mark  | Preserve ≤5 ms p95 at 5,000 and around 5 ms at 20,000. Inspect p99 and worst cases independently.                                                                               |
| Actual presentation             | Aim for visible text and selection within two refreshes at p95. At 280 Hz that is about 7.1 ms. Investigate repeated gaps during active input and judge on slower displays too. |
| UI work and selection           | Aim for ≤2 ms p95 foreground work per active frame and ≤0.5 ms p95 for selection-only processing. Avoid new blocking I/O.                                                       |
| Stability                       | Zero wrong targets, lost or leaked keys, unintended focus changes, stale overlays or avoidable layout jumps. No hidden palette redraw loop.                                     |
| Resources                       | First recover the measured memory increase where practical. Below 80 MB at 5,000 commands is exploratory. No sustained growth across repeated open/close cycles.                |

**For a small change**, reproduce the issue, run the nearest focused test and replay the affected interaction before and after. A typography fix can use a gallery pair and an actual-size keyboard check. A cache change deserves paired warm/cold measurements and a stale-result test. Skip unrelated work.

**For broader changes**, use the [Windows harnesses](../native/bench/README.md) and an isolated release build with a private target directory. Alternate build order with identical fixture, DPI, refresh rate and power settings. Include 5,000 and 20,000 commands, cold and warm runs, normal and stressed conditions. Report sample counts, p50/p95/p99 where meaningful, worst stalls and missed samples. Verify on 60 Hz and the 280 Hz display where available. Keep untested combinations explicit.

The [frame marker](../native/src/palette/render.rs) uses a GPUI next-frame callback. Pair application traces with display traces or high-speed video before claiming screen latency. Check the query-specific marks because Ctrl+A followed by delayed typing can distort generic key timing. Exclude periods when nothing should change.

**Before release**, arrange exclusive desktop time for the live trials. Aim for 1,000 zero-delay activations across batches and a ten-minute hidden idle check. Run the wider native checks and the remaining upgrade rehearsals. Record meaningful results, trade-offs and unresolved issues in the [ledger](windows-gpui-ledger.md). Keep the Tauri reference available and all intermediate changes on the migration branch.

**Stop when the interaction is fast, steady and trustworthy.** A polish change earns its place by making the existing launcher clearer or easier to use. If it introduces hesitation, remove it.
