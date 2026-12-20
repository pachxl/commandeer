# Fast input and smooth resizing in the Windows GPUI palette

For the next round, follow the [responsiveness and visual refinement plan](windows-gpui-refinement.md). The typing shrink timing experiments below are deferred.

> The responsiveness of **Everything**, the rendering consistency of **Zed**, and the interaction polish of **Raycast**.

Use that standard to decide what ships. **Speed always wins.** The first key belongs in the launcher. The highlight follows every input immediately. The search field stays still as the panel changes beneath it. Nothing waits for an effect to finish. If the fastest version already looks clean, ship it without animation.

This is an implementation plan for the Windows Default palette on `codex/gpui-migration`. Starting point `fa83cfd`. Keep the [Windows scope and evidence](windows-gpui-ledger.md), [handoff constraints](windows-gpui-handoff.md) and [Default comparison harness](../native/bench/README.md). Keep the Tauri reference runnable. No redesign, new style, platform expansion or release is part of this work.

**Use this as a flexible outline.** If a new bug, bottleneck or simpler speed-up has more impact, tackle it first. Reorder, combine or skip ideas as the evidence changes. The numbers guide investigation. Stop when the interaction feels fast and stable and the relevant checks support that judgment.

## The standard in practice

| Standard   | User-visible outcome                                                                                    | Proof                                                                                                                     |
| ---------- | ------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------- |
| Everything | Type, erase, navigate and hit Enter as fast as possible. The correct command runs once.                 | Measure key to visible text, key to correct rows, and activation identity during fast input.                              |
| Zed        | No long frame when icons arrive, the list shrinks, a worker finishes or the keyboard repeats.           | Inspect individual presented frames, worst stalls, UI thread work and resize counts at each refresh rate.                 |
| Raycast    | Stable anchor, crisp text, predictable focus, minimal scrolling and no flash of empty or stale content. | Compare frame sequences and actual pointer targets against the Default reference. Review in real time before slow motion. |

Correctness comes first, then input latency, then consistent presentation, then optional motion. Reject any change that makes an earlier priority worse to improve a later one.

## Performance targets and reference measurements

The [ledger](windows-gpui-ledger.md) records the 2026-12-20 overhaul: on the 280 Hz reference display with 5,000 commands, query input to frame is p50 2.0–2.7 ms and p95 4.0–4.6 ms, ranking p95 is 0.4–0.55 ms, and hotkey to first frame p95 is 9.3–9.9 ms. The 5,000-command view-model benchmark improved from 6.550 ms median / 11.369 ms p95 to 0.48 ms / 2.0 ms; the earlier figures remain the baseline. Benchmarks exclude actual drawing, and no trace proves displayed pixels. The previous zero-delay activation trace put 22 of 25 first characters in the native query field before the startup race fix; a fresh live zero-delay trace remains open.

**Proposed targets** apply to warmed Windows release builds on the ledger machine, at scale 1.0, with 5,000 commands unless stated. Measure the current GPUI commit before changing it. Use the Tauri reference for behavior and appearance, the unchanged native build for speed, and the same optimized build with motion disabled for the motion comparison.

| Metric                          | Target                                                                                              | Measurement boundary                                                                                                                        |
| ------------------------------- | --------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------- |
| First key, focus and activation | Zero lost, leaked, duplicated or wrong-target events                                                | Shortcut through query, previous editor, selection, dispatched command ID and focus return                                                  |
| Warm open                       | p95 ≤20 ms at 144 Hz and higher, ≤33.4 ms at 60 Hz                                                  | Hotkey receipt to first correct displayed palette with input ready. Report foreground acquisition separately.                               |
| Selection-only CPU              | p95 ≤0.5 ms, zero reranks                                                                           | Navigation dispatch to updated selection and required effects, excluding paint                                                              |
| Local ranking                   | p95 ≤1 ms at 500 commands and ≤4 ms at 5,000                                                        | Ready query to ordered local IDs, excluding external I/O. Include broad and one-character queries.                                          |
| Complete warm view model        | p95 ≤6 ms at 5,000                                                                                  | Same 240-sample fixture as the ledger. Also measure the real engine path with dynamic results and populated history.                        |
| UI thread work                  | p95 ≤2 ms per active frame and p99 <3.57 ms at 280 Hz                                               | All foreground work for a frame, including event processing, layout, painting and synchronous native calls. Report blocked time separately. |
| Visible text and selection      | Aim for the next refresh, p95 within two refresh intervals                                          | Input event to first displayed matching caret, text or highlight change                                                                     |
| Correct local results           | p95 ≤16 ms at 144 Hz and higher, ≤33.4 ms at 60 Hz                                                  | Key to first displayed correct local list. Report debounced providers and file I/O on separate timelines.                                   |
| Window stability                | Zero same-size native writes, zero height-only origin shifts, at most one geometry commit per frame | Compare requested and actual physical bounds including DPI rounding. Count ignored requests too.                                            |
| Idle                            | Zero palette animation ticks or redraws while hidden and settled                                    | Ten minutes after indexing. Track resident CPU, GPU, memory and wakeups separately from required background services.                       |

A refresh interval is 16.67 ms at 60 Hz, 6.94 at 144, 4.17 at 240 and 3.57 at 280. A search can span multiple frames without freezing input. During continuous changes, aim for fewer than 1% of expected visual updates missing their intended refresh and no unexplained gap longer than two refreshes. Exclude static scenes and intentional holds from this calculation. Report stalls individually. Never average different refresh rates together.

### Current policy constants

Verified in source on 2026-12-20. Keep this table and the plan statuses below in sync with the owning modules.

| Constant                |    Value | Owner                                                  | Role                                                            |
| ----------------------- | -------: | ------------------------------------------------------ | --------------------------------------------------------------- |
| `PROVIDER_DEBOUNCE_MS`  |      `0` | [palette.rs](../native/crates/core/src/palette.rs)     | Provider results apply without debounce                         |
| `FIND_DEBOUNCE_MS`      |  `50 ms` | [palette.rs](../native/crates/core/src/palette.rs)     | File-find debounce                                              |
| `SPINNER_SHOW_DELAY`    | `120 ms` | [icons.rs](../native/src/views/icons.rs)               | Loading spinner appears after 120 ms so fast work never flashes |
| `SPINNER_MAX_FPS`       |     `30` | [icons.rs](../native/src/views/icons.rs)               | Loading spinner animation cap                                   |
| `SHRINK_DEBOUNCE`       | `100 ms` | [layout_calc.rs](../native/src/palette/layout_calc.rs) | Shrink hold while typing                                        |
| `DETAIL_PRELOAD_BUDGET` |   `6 ms` | [sync.rs](../native/src/palette/sync.rs)               | Maximum `prepare_open` wait for off-thread detail preload       |
| `DETAIL_CACHE_CAPACITY` |     `16` | [detail.rs](../native/src/palette/detail.rs)           | Detail entries kept across hide                                 |

### Measurement options

- Add an opt-in bounded event buffer using one monotonic timebase. Carry session, input sequence, query generation, catalog revision, frame number and resize generation. Use synthetic IDs only. Capture timings and counts without query strings, clipboard contents, file paths or private labels. Flush outside the measured loop.
- Mark hotkey, focus, text delivery, reducer, ranking queue/start/end, result adoption, layout, requested size, actual size, bounds notification, draw and present. Correlate with a Windows presentation trace and a deterministic visual change. Confirm ambiguous events with high-speed video. GPU submission, a GPUI render callback and a foreground HWND are all insufficient evidence of displayed content.
- Count rank calls, candidate copies, row builds, invalidations by cause, scroll requests, icon batches, resize attempts, writes, dead-band skips and late worker results. Measure instrumentation overhead in an otherwise identical run.
- Save baseline traces for open → type, broad → narrow → broad, repeated Up/Down, mouse hover, step entry/exit, empty → results and async icon bursts. For each slow frame determine whether CPU work, scheduling, resize, GPU or presentation dominated. Retain the worst trace alongside percentiles.

## Areas to explore

Start with the most noticeable problem and the smallest useful change. Preserve the direct rendering path as the control. Add complexity only where measurements justify it.

### A. Make geometry predictable

**Status (2026-12-20):** Implemented; steps 1–4 done. Step 5 (shorter shrink-hold comparison) remains open; the 100 ms control hold (`SHRINK_DEBOUNCE`) is retained.

**Files** [layout_calc.rs](../native/src/palette/layout_calc.rs), [render.rs](../native/src/palette/render.rs), [sync.rs](../native/src/palette/sync.rs), [shell.rs](../native/src/shell.rs), [lifecycle.rs](../native/src/palette/lifecycle.rs).

Today `sync_ui` and `render` both synchronize window height. Rendering then computes layout again. While the panel is taller than the target, another synchronization can recreate the 100 ms shrink timer even if the target is unchanged. An icon repaint can therefore postpone a shrink. The shell can ignore a sub-two-pixel change and still receive a deferred GPUI bounds notification from the caller.

1. Extract a pure resize controller driven by layout changes, show/hide, DPI, scale, timers and frame ticks. Track desired logical size, last confirmed physical bounds, pending target, deadline, generation and session. Inject the clock and a fake native adapter for tests. **Done.**
2. Compute one immutable layout per geometry revision. Include header, breadcrumb, list/grid, detail, form, mixer, panels, error and footer. Invalidate on actual dimension changes. Feed that snapshot to both sizing and painting. Move native writes out of `render`. Preserve explicit size invalidation for independently updating child views and late detail loads. **Done.**
3. First retain the 100 ms policy as a comparison. An unchanged pending shrink keeps its original deadline. A changed target replaces the pending size. Recovery cancels it. Growth applies at the first safe layout opportunity. Flush at most one latest target per frame without adding an unconditional frame of latency. A bounded deadline prevents perpetual postponement during typing. **Done; current policy keeps 100 ms.**
4. Return applied, unchanged or failed from the shell adapter. Record actual bounds only after success. Notify GPUI once when needed, skip redundant bounds work and avoid recursive updates. Preserve the physical pixel dead band, fixed top edge, cursor-monitor choice, DPI and width-only recentering. Reconcile external resizes. Cancel pending work on hide. Reopen at the correct size before revealing. **Done.**
5. Compare immediate shrink, one-frame coalescing, 24 ms and 40 ms holds against the corrected 100 ms control. Prefer the shortest stable policy. Use immediate sizing for initial open, explicit step changes, panel visibility toggles, scale and DPI changes. During a typing shrink hold, content keeps its natural height and top alignment; the footer follows the content and the unused strip below it is plain window background, matching the Tauri reference (no growing spacer or stretched section). Never combine a long wait with a long transition. **Open:** visual comparison pending; 100 ms retained.

**Exit test** Simulate 360 → 180 with 8 ms repaints for 200 ms. Exactly one shrink occurs at the original deadline under the control policy. Test 360 → 180 → 360, 180 → 360 → 220, repeated same-size events, rapid reversals, rounding, failure, hide/reopen and monitor changes. No stale callback may resize the next session. Record the bottom edge, footer and first row frame by frame.

### B. Separate ranking from selection

**Status (2026-12-20):** Done. Prepared ranking caches, view-model work and painted-row activation snapshots are covered in the [ledger](windows-gpui-ledger.md).

**Files** [engine.rs](../native/crates/engine/src/engine.rs), [view_model.rs](../native/crates/engine/src/view_model.rs), [ranking.rs](../native/crates/core/src/ranking.rs), [keys.rs](../native/src/palette/keys.rs).

- Split matching, visible-row projection and selection-dependent state. Cache ordered IDs and stable tie order by session/mode, step instance, query, catalog, provider results, override and frecency revisions. Invalidate on a real scoring change. Use a consistent clock snapshot while navigating.
- Moving the selection reuses ranked results. Update only old/new selection, footer, relevant actions, accessibility, scroll and selected detail or preview. Preserve step highlight effects, confirmation ownership and theme preview. A live-output or icon update cannot rerank.
- Replace cloning the entire static record collection for dynamic results with borrowed static and dynamic inputs. Preserve duplicate suppression, first ID wins, exact alias tiers, script priority, Unicode semantics and stable tie order. Cache normalized search fields by changed record. Keep a full-order comparison path before considering bounded top-50 selection.
- Remove per-key copies of visible items where a borrowed slice or shared immutable snapshot suffices. Use the drawn snapshot for pointer activation and preserve keyboard ordering when navigation and Enter arrive within one frame.

**Exit test** Replay the [golden fixtures](../native/fixtures/README.md) with fixed time. Compare all ordered IDs, highlights and emitted effects. After one query, 1,000 selection changes must perform zero additional full searches. Include changes to pins, alias, last-use, live output, script removal and provider collisions.

### C. Reduce work per redraw

**Status (2026-12-20):** Done. Loading spinners wait `SPINNER_SHOW_DELAY` (120 ms) and animate at `SPINNER_MAX_FPS` (30 fps); redraw, icon-batch and hover/scroll work is reduced.

**Files** [sync.rs](../native/src/palette/sync.rs), [render.rs](../native/src/palette/render.rs), [results_list.rs](../native/src/views/results_list.rs), [events.rs](../native/src/palette/events.rs).

- Keep GPUI list virtualization. Pass shared row data to list and grid instead of rebuilding owned item vectors every draw. Cache text highlights and avoid repeated icon-map construction when inputs are unchanged.
- Replace the joined string signature in `sync_icons` with stable revisions and icon keys. Prioritize visible rows, bound outstanding work, deduplicate identical requests and batch completed icons into one UI update per frame. Keep measured slots fixed. Discard outdated responses and preserve already resolved icons across compatible updates.
- Gate nearest-row scrolling on keyboard selection or viewport changes. Respect deliberate wheel scrolling. Require real pointer movement for hover. A stationary pointer must never steal keyboard selection after relayout.
- Separate input, selection, results, details, usage and mixer invalidation. Collect redundant notifications within the same update. Only split GPUI entities where tracing shows a benefit. A stats tick or caret blink must never schedule a native resize unless dimensions changed.
- During current-query loading preserve useful, still-valid results and stable viewport height. Avoid flashing loading, empty and error panels for superseded work. Show clear pending feedback for slow sources. Never present a previous query's actions as current. Keep stale content non-interactive if briefly retained.

**Exit test** Inject 50 icon completions, a delayed detail pane, panel polls, wheel scroll and a stationary cursor while navigating. No selection drift, scroll snap-back, placeholder flash, repeated height changes or full rerank from cosmetic updates.

### D. Keep typing independent of expensive work

**Status (2026-12-20):** Ranking stays synchronous (step 1 decided not needed); steps 2–4 done; step 5's live zero-delay trace remains open.

**Files** [engine.rs](../native/crates/engine/src/engine.rs), [events.rs](../native/src/palette/events.rs), [keys.rs](../native/src/palette/keys.rs), [lifecycle.rs](../native/src/palette/lifecycle.rs).

1. Profile synchronous matching after B. Keep a measured fast path for small catalogs. When recent costs or input size predict a UI budget miss, move local ranking to a bounded worker with one active job and one replaceable pending job. No extra debounce on ordinary typing. Publish input and caret immediately. **Decided (2026-12-20): not needed** — live 20,000-command ranking p95 is 1.5–1.8 ms; `PROVIDER_DEBOUNCE_MS = 0`.
2. Send immutable data and generation tags. Check cancellation between batches. Validate session, mode, step instance, query, catalog and provider revisions before adopting successes, failures or loading state. No UI-thread waits on the worker, including shutdown. Drop obsolete work promptly. **Done.**
3. Preserve effect order. If Enter arrives during a pending query, retain at most one activation intent for that exact generation. Resolve navigation in event order against fresh results. Only dispatch once the matching selection is established for display. Never run an action if the ID or action changed under the user. Cancel on new query, focus loss, Escape, step change, composition, target replacement or session reset. Require existing confirmations. Ignore stale pointer targets. Never replay Enter against a fallback after a failed search. **Done.**
4. Keep file and provider work independent. Reuse the session Explorer snapshot, cancel superseded searches and publish an atomic snapshot of rows and action targets. Investigate catalog refresh on show. Reuse unchanged sources and coalesce watcher invalidations without breaking manual refresh, changed roots, installed/running app detection or recovery from missed events. **Done.**
5. Recheck the pre-open character fix with a previous-window text fixture. Distinguish text delivered to the wrong process from text received by the correct input and subsequently cleared. Avoid global interception of ordinary typing. **Done in headless tests; live recheck open.**

**Exit test** Force reversed completions, stalled worker, changed catalog, late errors, IME composition, immediate Enter, repeated Enter and hide/reopen. Check exact action IDs with effect spies. Compare synchronous and worker outputs over the same traces. If the worker adds latency to cheap queries, raise its threshold or remove that path.

### E. Test a stable native window only if resize traces justify it

**Status (2026-12-20):** Decided — not justified; no resize stalls and same-size writes ~0. No alternate native host was built.

First measure the corrected direct-size implementation. If `SetWindowPos`, swap-chain resizing or compositor work still causes visible stalls, prototype an isolated alternative behind a development switch.

- Allocate a bounded host surface for the current monitor and scale. Vary the clipped visual panel inside it. Size for the supported content range, including tall forms and mixer, and clamp to the work area. Keep the visible anchor and text rasterization unchanged.
- Prove that empty space outside the visible surface is actually transparent to both composition and input. Test Acrylic, shadows, corners, alpha, mouse wheel, click-through to another process, touch, focus, accessibility bounds, outside-click dismissal, screenshots and display changes. Test mixed DPI and negative monitor origins. A transparent pixel alone does not prove click-through.
- Compare GPU memory, idle work, first presentation, resize stalls and CPU against A. Reject the alternate host if it intercepts even one outside click, leaves a backdrop rectangle, breaks focus or costs more without a clear improvement. Remove the losing implementation after the decision.

### F. Add the smallest useful amount of motion

**Status (2026-12-20):** Decided — motion stays off; no visible bottom-edge jump remains.

Start with motion **off**. Only experiment if a visible bottom-edge jump remains after A–E. Test a single short, monotonic ease-out on the bottom edge. Compare 0, 40 and 60 ms. Cap total intentional delay plus motion at 80 ms from the first changed target. Never animate a native resize per tick if that recreates the stalls fixed in A.

| Interaction                                                                           | Policy                                                                                                                 |
| ------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------- |
| Open, close, query, caret, selection, hover, key repeat, Enter, Escape                | Immediate. No fade, slide, easing or input lock.                                                                       |
| Growth that reveals new results or controls                                           | Immediate. The user can see and use the new content on its first eligible frame.                                       |
| Small changes, rapid typing, repeated reversals, DPI or scale changes                 | Direct, coalesced geometry. No queued transitions.                                                                     |
| Large settled contraction or step change with spare space                             | Optional bottom-edge easing only if the entire active content stays visible and hit testing follows the painted frame. |
| Reduced motion, hidden window, missed frame budget or unsupported compositor behavior | Finish immediately and stop requesting frames.                                                                         |

Use elapsed time and display-driven scheduling. Keep the top, input, first row and text scale fixed. Retarget from the current edge without overshoot. Never restart a full duration on each update. Catch up after a missed frame. Cancel on new input if the transition could delay it. No springs, bounce, scaling, blur animation, animated selection or artificial pause. If a direct transition ties the animated one in review, choose direct.

## Verification and delivery

Choose checks proportional to the change. A focused regression test and a short before/after trace may be enough for a small fix. Reserve the larger sample counts and display matrix below for broad changes or final qualification.

### Automated checks

Add focused tests alongside each changed module. Use a fake clock and native geometry adapter for A, exact ranking and invalidation counters for B, GPUI pointer and scroll tests for C, deterministic worker scheduling for D, and frame-by-frame geometry tests at variable refresh intervals for E/F. Assert final bounds, monotonic progress, bounded retargeting and no requested frames after settling.

From the repository root, use the relevant subset of these existing commands. Run the full native checks after integrated changes. Use this checkout's private `native/target` and the locked toolchain.

```powershell
cargo test --manifest-path native/Cargo.toml --locked -p commandeer-engine
cargo test --manifest-path native/Cargo.toml --locked -p commandeer-gpui palette::tests
cargo test --manifest-path native/Cargo.toml --locked -p commandeer-engine --release -- --ignored --nocapture bench_view_model_5000_commands_p95
cargo fmt --manifest-path native/Cargo.toml --all --check
cargo clippy --manifest-path native/Cargo.toml --locked --workspace --all-targets -- -D warnings
cargo test --manifest-path native/Cargo.toml --locked --workspace
cargo build --manifest-path native/Cargo.toml --locked --release
```

### Interactive release runs

Use disposable synthetic profiles only. Follow [bench setup and safety checks](../native/bench/README.md). Arrange exclusive desktop time with the owner first. Run one build at a time, keep production closed during the trial, and exclude installer, production profile, destructive commands and real clipboard data. Keep synthetic screenshots and traces outside Git.

| Trial                    | Protocol and pass condition                                                                                                                                                                                                                                                                                |
| ------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Activation               | Run [windows-activation.ps1](../native/bench/windows-activation.ps1) with `-TypeDelayMs 0`, five batches of 200 opens. Test 5 and 15 ms delays separately. Record first key, previous editor, visible focus, first correct frame and dismissal. Every failure requires investigation.                      |
| Typing and navigation    | Extend the harness with 500, 2,000, 5,000 and 20,000 mixed commands. Alternate single characters, broad matches, no match, paste, erase and aliases. Hold Down, reverse direction and hit Enter before and during refresh. Compare dispatched IDs and timing. Treat 20,000 as stress evidence.             |
| Size churn               | Alternate 0/1/2/12/13/14/24/25/50 rows, threshold crossings, long labels, grid, detail, form, slider and mixer. Run short bursts at 8, 16, 33 and 100 ms spacing plus real manual typing. Check every intermediate frame for blank strips, ghost content, footer jumps, clipping and pointer misalignment. |
| Async pressure           | Inject cold icons, delayed and failed providers, catalog edits, timer ticks, file searches and out-of-order completions during input. Report queue delay, time to first usable result and final settled time separately.                                                                                   |
| Visual and accessibility | Run [windows-parity.ps1](../native/bench/windows-parity.ps1) and inspect the comparison HTML. Add frame sequences because settled screenshots miss jitter. Test dark, light and custom themes, reduced motion, high contrast, keyboard-only use and IME. Verify screen reader selection and focus.         |
| Display matrix           | Test available 60/144/240/280 Hz modes, mixed displays, Windows 100/125/150/200% DPI and app scale 0.5/1/1.5. Prioritize 60 and 280 Hz with mixed DPI. Exercise monitor moves, sleep and recovery. Mark unavailable combinations unverified.                                                               |
| Soak                     | Run 1,000 open/close cycles and ten minutes of settled idle. Check resident memory, GPU allocations, handles, timers and background work. Require no sustained growth or hidden animation loop.                                                                                                            |

### Evidence and decision rule

Use identical power settings, driver, displays, data and release flags. Alternate build order across at least three paired batches of 100 interactions per primary case. Keep cold starts separate. Report sample counts, p50/p95/p99, worst frames, missed refreshes, geometry writes, ranking counts, memory and input errors per build and display. Include missing or dropped samples explicitly. Inspect any repeated regression, even when both builds meet the target.

Summarize meaningful findings and decisions in the [Windows ledger](windows-gpui-ledger.md). Include enough context to reproduce measurements and distinguish results from goals. Keep checkpoints on the migration branch.

- [ ] **Everything** — all input and activation traces correct. No waiting for presentation effects. Local latency targets met or remaining gaps documented.
- [ ] **Zed** — no unexplained long frames, repeated native writes, redundant ranking on selection or redraw loop while hidden.
- [ ] **Raycast** — stable geometry, focus, hit areas and Default appearance approved at real speed, including rapid interruptions.
- [ ] **Speed wins** — compare motion on and off with identical traces. Reject any repeatable input or result latency regression, additional missed frames or delayed access to content. Keep motion off unless it clearly improves the visible transition.

## Keeping this plan current

Update this page when timing boundaries, thresholds, resize policy, benchmark commands or verification scope change. Keep actual measurements and unresolved hardware checks in the ledger. Link any new harness from the bench README.
