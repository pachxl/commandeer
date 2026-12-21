# Fast local search and optional content understanding

> The responsiveness of **Everything**, the rendering consistency of **Zed**, and the interaction polish of **Raycast**.

> **Status, 2026-12-21:** instant and indexed search are implemented on the migration branch. Exact content search and semantic search are not started. See the [ledger](windows-gpui-ledger.md#unified-search-round-2026-12-21) for results, decisions and open issues.

**Build a launcher that feels exceptional with no model installed.** Instant matching and indexed retrieval do the everyday work. Semantic search helps when someone remembers what a file contains but cannot name it. It earns its place only if ordinary search stays just as fast, smooth and reliable.

This is a separate, flexible companion to [unified search](windows-gpui-unified-search.md) and [GPUI refinement](windows-gpui-refinement.md) on the Windows migration branch, starting from `c214391`. The unified plan defines the interaction. This plan covers retrieval, local indexing and performance isolation. Choose the next change from actual misses and traces. Any improvement to the first two paths can ship independently. Leave typing shrink timing and motion alone.

## What should happen when I type?

| Query                                   | First useful response                                                                        | What optional content search adds                                                         |
| --------------------------------------- | -------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------- |
| `vs`, `vsc`, `discord`                  | Familiar app, alias or command immediately.                                                  | Nothing. Skip inference for confident launcher intent.                                    |
| `Q4 budget`                             | Find `Budget Q4.xlsx` even among thousands of other budget paths.                            | A spreadsheet or document about year-end spending can appear lower if genuinely relevant. |
| `invoice 0472`                          | Prefer exact invoice number in a filename or an opted-in text index. Preserve leading zeros. | Never substitute a similar invoice number.                                                |
| `where is window snapping implemented`  | Match filenames, symbols and code terms where available.                                     | Find the relevant source passage even if it uses different terminology.                   |
| `screenshot of the rust compiler error` | Surface matching names and any indexed screenshot text.                                      | Find the image by visible content and show a small matching preview.                      |
| `dog running on the beach`              | Keep any literal local matches available immediately.                                        | Find an unnamed photo or a moment in a video. Return a timestamp when supported.          |

One input, no required prefixes. Preserve the existing named tools, scope actions, keyboard behavior and explicit web action. No automatic online search or remote inference. Calculations, aliases, navigation and ordinary file search must work offline without models, accounts or a running content service.

## Instant search · make the right answer appear sooner

- **Improve the first few characters.** Capture synthetic typing sequences, including deletions and replacements. Favor exact aliases, visible names, word starts, initials and useful abbreviations. Test weak scripts against exact app names and common acronyms against irrelevant long labels. Keep versions, extensions, paths and punctuation meaningful.
- **Reuse the work already done.** Inspect [prepared ranking](../native/crates/core/src/ranking/prepared.rs) and [result caching](../native/crates/engine/src/view_model.rs). Reuse normalized fields, Unicode boundaries and scratch storage. Reuse a previous candidate subset only when narrowing cannot exclude a valid result. Check against a fresh full search on backspace, paste, IME commit, token reordering, typo recovery and catalog changes.
- **Spend work on likely winners.** Profile the broadest one-character queries, long note bodies and bookmark URLs. Try inexpensive rejection before expensive scoring, delay highlights until rows are visible and compare bounded top results with a full stable sort. Keep a change only if it preserves order, tie-breaking and total counts while improving latency or memory.
- **Learn conservatively.** Apply existing pins, recency and successful usage to close matches. A frequent weak hit cannot beat a strong literal. Count how many characters establish a stable winner. Prefer fewer high-quality choices over speculative corrections.
- **Protect navigation.** Selection changes, icon arrivals, polling and previews should never rerun matching. Preserve immediate local results, zero added debounce and the current synchronous ranker while it meets the budget. No model-based query classification in this path.

## Indexed search · retrieve the right candidates before ranking them

**First experiment.** The [file service](../native/crates/files/src/search.rs) asks for 100 entries. The [path index](../native/crates/files/src/file_index.rs) fetches up to five times that for mixed-length queries and checks short terms afterward. Generate more than 500 stronger `budget` distractors without `Q4`. Place the only `Q4` hit beyond the cutoff. Verify whether it reaches the candidate set before tuning a single weight.

- Try applying literal short-term constraints before the final limit, or page through ranked candidates under a cancellation and time budget. Benchmark selectivity, Unicode case folding, escaped wildcards and punctuation. Never let an incomplete page silently stand for an exhaustive search.
- For short queries, measure the current substring scan on realistic trees. Try a compact basename or token-prefix lookup for common prefixes and exact extensions. Keep an accurate wider path in dedicated file search. Avoid scanning a whole drive for ordinary one-letter input.
- Guarantee a route for exact basenames before broad directory matches consume the result budget. Compare exact name, stem, extension, path components and reversed terms. Keep active Explorer context as a bounded preference within authorized roots. Collapse duplicate paths, retain distinct same-named files and show just enough parent path to tell them apart.
- Reuse the [newest-query worker](../native/crates/engine/src/search_lane.rs). Keep ordinary file lookup index-only. Reserve Everything IPC and recursive fallbacks for explicit scope. Check cancellation inside long operations, reader/writer contention, watcher bursts, bulk renames, deletes, resume and missed events. Batch background writes and reconcile changes without delaying a foreground lookup.
- Measure indexing time, freshness, disk and memory alongside query speed. Consider a Windows change-journal adapter only if watcher recovery is a measured problem. Preserve configured roots and current exclusions. Keep the existing watcher available.

### Optional exact content search, independent of AI

Offer a separate, default-off choice to index text inside selected folders. No model needed. Begin with plain text, Markdown, code and text-bearing PDFs. Extract bounded passages with file IDs, revision, line ranges or page numbers. Use a separate local full-text index for phrases, identifiers, error codes and exact numbers. Preserve the path-only database and its availability during reindexing.

Show a short relevant excerpt and location on demand. Group multiple hits per file. Support opening a page or line where the viewer supports it, otherwise reveal the file with a clear location hint. A corrupted, encrypted, oversized or unsupported document should be skipped without losing its filename result. OCR for images and scanned PDFs can be evaluated separately.

## Optional semantic search · find things by description

**Suggested first slice.** Use one explicitly selected folder with synthetic screenshots and documents. Compare filename-only, exact contents and local semantic results on the same prompts. Include hard negatives such as similar screenshots with different error messages. Expand to photos, audio segments and sampled video frames only when they provide useful additional hits within the resource budget.

- **Fully local and opt-in.** Default off. With it disabled, no model download, process, model allocation, semantic database, content scan or per-query work. Support an offline model import. If offering a download, require explicit consent, show size and verify the package. Keep inference and extraction offline with no telemetry, cloud fallback or outbound queries. Existing unrelated app services retain their own settings.
- **Explicit scope.** Choose folders and file types independently of ordinary search roots. Show estimated index size and progress, exclusions, pause, resume, removal and deletion. Do not silently ingest every screenshot, clipboard history, browser profile or credential store. Do not follow junctions outside approved roots or hydrate online-only files. Recheck access and scope before returning results.
- **Protect derived data.** Treat snippets, thumbnails, OCR, embeddings and metadata as sensitive. Use user-private local storage with Windows account-bound protection for sensitive persisted data. Keep queries transient. Exclude personal content from diagnostics. On deletion or scope removal, suppress results immediately, cancel queued work, purge derived records and prevent stale jobs from restoring them. Provide separate pause, disable and erase controls.
- **Keep the model replaceable.** Evaluate DigUp's local multimodal approach alongside a smaller text-only option using the same corpus. Compare accuracy, startup, CPU, VRAM, RAM, index size and GPU interference. Verify redistribution terms and supported hardware before packaging. Store model, extractor and chunk format versions with the index. Rebuild affected records in the background without blocking ordinary search.
- **Explain the hit.** Prefer a useful excerpt, page, thumbnail or timestamp over a confidence percentage. Deduplicate by file and choose the best passage. Keep exact IDs, numbers and extensions as constraints. Calibrate confidence with queries that should return nothing. A weak semantic result can be omitted entirely.

## Keep expensive work away from the launcher

1. GPUI publishes instant results immediately. The existing path worker proceeds independently. Neither waits for an optional provider, including startup, cancellation, crash recovery or shutdown.
2. Run optional extraction, content retrieval and inference in a separately managed, low-priority local worker with bounded queues, memory and I/O. Use separate storage and avoid locks shared with the normal index. Send only necessary data over user-restricted local IPC. Limit parsers by time and memory. Never execute indexed files.
3. Use cheap local signals to skip obvious commands and exact matches. For plausible descriptive queries, coalesce bursts only on the optional path. Keep the latest request and discard stale work. Always offer an explicit content-search action when enabled. Never delay the initial list to decide whether to run it.
4. Yield background extraction to input, capture, Game Mode and foreground index work. Test CPU and GPU independently. A separate process still competes for disk, memory and graphics time. Pause, lower concurrency, unload or disable the expensive path on pressure. If automatic inference cannot meet the guardrail, restrict it to explicit invocation or withhold it.
5. Validate session, query, scope, file revision and model generation before publication. Merge small batches without displacing a selected action, changing scroll or stealing focus. Preserve the inline file cap across sources. Stronger evidence may enrich an existing row without changing its target. Reject stale Enter and pointer actions. No spinner, placeholder or extra row for routine background inference.

## How to decide what ships

Use the [Windows release harnesses](../native/bench/README.md) with synthetic profiles and a fixed clock. Improve and measure ordinary search first. Freeze that improved build as the control so new speed gains cannot conceal an optional-feature regression.

| Evidence         | Working target                                                                                                                                                                                                                                                    |
| ---------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Instant response | Preserve or improve the [recorded](windows-gpui-ledger.md) warm query-to-GPUI-frame p95 around 5 ms at 5,000 and 20,000 commands. Track ranking, first key, selection, open, p99 and worst stalls separately.                                                     |
| Indexed files    | Aim for the first useful warm file within 30 ms p95. Measure retrieval, reranking and display separately on 10k, 100k and larger synthetic trees, including cold starts and index churn.                                                                          |
| Accuracy         | Track candidate recall before reranking, correct first choice, top-three coverage, unwanted rows in the first five and keys to a stable winner. Require exact alias, filename and activation fixtures to pass. Hold back unfamiliar queries to catch overfitting. |
| Optional results | Explore warm exact-content hits within 50 ms p95 and semantic hits within 150 ms p95. Report cold start separately. Measure extra correct hits over lexical search and false positives on unrelated prompts. Never trade foreground speed for these goals.        |
| Reliability      | Zero lost keys, wrong launches, stale scope leaks or selection jumps. Test blocked storage, cancellation, corrupt model/index, worker crash, offline startup, interrupted rebuild, revocation and deletion.                                                       |

**Non-negotiable comparison.** Replay the same ordinary workload with optional components absent, installed but off, enabled idle, actively indexing, performing inference and recovering from a forced failure. Include exact-content-only mode. Alternate order across repeated paired runs with the same display, device, files and power state. Check app and worker resource use together, including disk latency, memory pressure and GPU frame pacing. Verify offline operation and no outbound content-service traffic.

Test rapid typing, backspace, Enter, arrows, wheel, overlays, hotkey reopen and capture during each load. Inspect actual presentation on 60 Hz and 280 Hz where available. The GPUI callback is only an application marker. Investigate ambiguous results with additional paired runs. **Any repeatable regression in ordinary response, frame consistency or correctness blocks the optional change.** Keep the standalone improvements.

For small fixes use the closest focused test and before/after trace. Save meaningful decisions in the [ledger](windows-gpui-ledger.md). No need to implement every experiment.

## Ideas worth borrowing

- [Everything's indexing design](https://www.voidtools.com/en-us/support/everything/indexes/) suggests tracking changes incrementally and keeping name lookup cheap.
- [Helix's Nucleo matcher](https://github.com/helix-editor/nucleo) illustrates preparing Unicode boundaries once and bounding work on long inputs. Benchmark against our existing matcher before changing algorithms.
- [SQLite FTS5 trigram behavior](https://www.sqlite.org/fts5.html#the_trigram_tokenizer) explains the short-query gap that deserves dedicated tests.
- [DigUp](https://github.com/ARahim3/DigUp) demonstrates local multimodal retrieval alongside literal matching and links back to the relevant part of a file. Treat it as a design reference. No inference dependency is selected by this plan.
