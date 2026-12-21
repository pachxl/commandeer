# Large-catalog query latency (20k commands)

Research/verification note, 2026-12-21. Branch `t3/large-catalog-query-latency`
(from `codex/gpui-migration`). No production changes are committed; all
instrumentation and prototypes were reverted after measurement.

**Method.** Release builds on Windows with `CARGO_INCREMENTAL=0`,
`CARGO_PROFILE_DEV_DEBUG=0`, target dir unset (`native/target`). Other agents
were building in parallel, so absolute timings moved by up to ~1.5x between
runs (baseline ranking p95 7.8-10.6 ms; baseline search-quality p95 3.0-4.4 ms).
Tables below use per-query medians from temporary `Instant` timers (10/20
samples per query for the ranking bench, 3 repeats per query for the
search-quality harness) so within-run comparisons are the reliable signal.
Run-to-run spread is called out where it matters. All prototypes kept the
existing ranking tests green (`commandeer-core` `ranking`: 22/22), and the
search-quality harness passed with the temporary probe test.

## 1. Where the time goes (baseline HEAD)

Two 20k workloads were measured:

- **Ranking bench**: `bench_ranking_20000_commands` (synthetic
  `Script Command N` records).
- **Engine harness**: `search_quality` `latency_queries` (185 queries, 19,999
  commands: 20k padded apps + scripts/notes/bookmarks/quicklinks), measured as
  `Engine.apply_action(SetQuery)` -> `ViewModel` on a fresh session per sample.

### Engine path: 20k fixture, slowest queries (baseline, ms)

| query | matches | rank scan | sort | rows | provider | vm total |
|---|---:|---:|---:|---:|---:|---:|
| sp | 19984 | 4.17 | 0.302 | 0.164 | 0.028 | 4.67 |
| notion | 10719 | 5.05 | 0.194 | 0.211 | 0.034 | 5.48 |
| no | 16608 | 3.78 | 0.221 | 0.140 | 0.052 | 4.20 |
| co | 19951 | 3.89 | 0.171 | 0.126 | 0.029 | 4.31 |
| Paint | 5598 | 4.25 | 0.120 | 0.127 | 0.048 | 4.70 |
| calc | 7674 | 3.62 | 0.150 | 0.120 | 0.027 | 3.96 |
| wt | 10695 | 3.66 | 0.152 | 0.163 | 0.032 | 4.05 |
| dc | 9042 | 3.78 | 0.110 | 0.156 | 0.028 | 3.98 |
| v (1 char) | 4932 | 2.09 | 0.045 | 0.110 | 0.009 | 2.26 |
| d (1 char) | 9058 | 2.34 | 0.100 | 0.117 | 0.009 | 2.65 |
| w (1 char) | 10697 | 2.30 | 0.114 | 0.111 | 0.009 | 2.53 |

Aggregate over all 185 queries (medians / p95 of per-query medians):

| component | median | p95 |
|---|---:|---:|
| rank scan (`root_base_score` + sort/collect) | 2.09 | 2.88 |
| sort (inside rank) | 0.001 | 0.120 |
| collect `RankedMatch` | <0.01 | <0.01 |
| rows (clone + highlight) | 0.052 | 0.153 |
| provider search (`compute_provider_search`) | 0.029 | 0.051 |
| VM total (`view_model`) | 2.25 | 3.13 |

`apply_action` itself (state reducer) is ~0.002 ms; `view_model` overhead outside
rank+rows is ~0.05-0.10 ms.

### Ranking bench: per query (baseline, ms)

| query | matches | scan | sort | collect | all |
|---|---:|---:|---:|---:|---:|
| synthetic | 20000 | 7.792 | 0.034 | 0.008 | 7.834 |
| script command | 20000 | 3.561 | 0.033 | 0.008 | 3.601 |
| script 4 | 6878 | 2.241 | 0.075 | 0.003 | 2.318 |
| script 42 | 1948 | 2.172 | 0.025 | 0.001 | 2.198 |
| cmd 499 | 1114 | 1.954 | 0.015 | 0.000 | 1.969 |
| command 2500 | 84 | 1.741 | 0.003 | 0.000 | 1.744 |
| benchmark 123 | 0 | 1.728 | 0.000 | 0.000 | 1.728 |
| script | 20000 | 1.517 | 0.034 | 0.008 | 1.558 |
| scri | 20000 | 1.198 | 0.036 | 0.009 | 1.241 |
| sc (2 char) | 20000 | 1.132 | 0.037 | 0.009 | 1.176 |
| scr (3 char) | 20000 | 1.037 | 0.037 | 0.009 | 1.084 |
| s (1 char) | 20000 | 0.558 | 0.037 | 0.008 | 0.600 |

### Reading the breakdown

- **Scan/scoring is 90-95% of the work.** Sort, collect, row materialization,
  highlight, provider search and view-model assembly together are typically
  <0.2 ms; even on the slowest query (`synthetic`, 7.8 ms) sort+collect are
  <0.05 ms.
- **p95 is not a slow single-character path.** 1/2/3-character first keystrokes
  in the ranking corpus are 0.60 / 1.18 / 1.08 ms. The slow engine queries are
  multi-character queries whose `search_text` matches a large fraction of the
  catalog: the fixture app flat item has `search_text = "Apps <label> Application"`,
  so `sp` matches 19,984 / 19,999 rows and `notion` matches 10,719 through
  subsequences spanning `Contoso`/`Application`. The scorer still runs full fzf
  DP over those `search_text` fields.
- Single-character engine queries cost 2.2-2.7 ms because `root_base_score`
  calls `score_single_char_prepared` field-by-field (label, sublabel,
  search_text) after chasing each field's heap `lower_units` allocation; the
  mask prototype removes most of that for letters absent from a field.
- **Rows / highlight are small but nonzero** (separate `rows_trace` /
  `items_trace` runs): `build_base_rows` p50 0.025 ms / p95 0.111 ms
  (`PreparedHighlightText::new` 0.016 / 0.043; positions 0.003 / 0.013;
  segments 0.005 / 0.053); cloning 50 `PaletteItem`s p50 0.014 / p95 0.033;
  `store_base_rows` (including `PreparedHighlightQuery::new`) p50 0.039 /
  p95 0.115 ms. Provider search p50 0.029 / p95 0.051 ms.
- `EngineShared::view_model` (`engine.rs` L959-1019) also clones the overrides
  `HashMap`, frecency store and inline-output map on every call; small on the
  fixture (8 overrides) but avoidable.

## 2. Prototypes (measured in isolation, then combined)

All prototypes are evidence only; all touch `core/src/ranking/*` and must be
redone on top of the concurrent ranking-classification rewrite.

### P1 — 64-bit character-set mask prefilter

**Idea.** Each `PreparedFzfText` stores a `u64` mask of folded characters:
`a-z` -> bits 0..25, `0-9` -> 26..35, other ASCII hashed into 36..63; any
non-ASCII folded rune sets `mask = u64::MAX` (conservative, never false-reject).
`MatchQuery` stores the required mask (letters/digits exact, punctuation hashed;
`None` for non-ASCII query runes). `root_base_score` skips the fzf call when
`req & !text.fzf.mask != 0`; the single-char branch applies the same check when
`text.fzf.ascii` (so `folded == lower_units` for ASCII is guaranteed).

Key code (`fzf.rs`, `prepared.rs`):

```rust
// PreparedFzfText::new: per folded rune
match mask_bit(folded_ch) { Some(bit) => mask |= bit, None => mask_all = true }
mask: if mask_all { u64::MAX } else { mask }

// root_base_score, multi-char field loop
if let Some(req) = query.match_query.pattern_mask && req & !text.fzf.mask != 0 {
    continue;
}
// single-char field loop
if text.fzf.ascii && let Some(req) = query.match_query.single_mask
    && req & !text.fzf.mask != 0 { continue; }
```

**Measured gain (isolated vs baseline trace):**

| query | baseline | P1 only |
|---|---:|---:|
| rank `s` (all match) | 0.56 | 0.73 |
| rank `script` (all match) | 1.52 | 2.08 |
| rank `script 42` | 2.17 | 0.78 |
| rank `cmd 499` | 1.95 | 0.76 |
| rank `benchmark 123` | 1.73 | 0.29 |
| rank `command 2500` | 1.74 | 0.26 |
| SQ 20k p50 / p95 | 2.20 / 3.04 | 0.49 / 2.76 |
| SQ `v` | 2.26 | 1.69 |
| SQ `sp`/`notion` | 4.71 / 5.46 | 4.53 / 4.98 |

- Huge win on queries where fields reject (`benchmark 123`, `command 2500`,
  `script 42`): 3-7x.
- Small regression (~0.2-0.4 ms) on the synthetic all-match queries because of
  the extra check and inline struct growth; a `u128` exact-ASCII mask was worse
  (more struct bloat). With P3 also applied, final `script` scan returned to
  baseline (1.52 ms), `synthetic` improved below baseline.
- Correctness: all 22 `core` ranking tests pass. The conservative mask never
  false-rejects; non-ASCII folded text bypasses filtering via `u64::MAX`.

### P2 — single-char scoring single-pass rewrite

Rewrote `score_single_char_prepared` to find the first match with
`lower_units.iter().position(...)` and then scan once for a separator/camel
boundary instead of re-calling `index_of_utf16` for every occurrence.

**Measured gain: none.** Ranking `s` 0.63 vs baseline 0.61 ms; engine `v/d/w`
2.27/2.58/2.68 vs baseline 2.26/2.65/2.53 ms. Removed from the final combo;
the mask prefilter is the real single-char lever, not the loop shape.

### P3 — fzf prepared-text compaction + fused ASCII scan

Two changes in `core/src/ranking/fzf.rs`:

1. **Fuse first-char search with the greedy `f[]` pass** for ASCII text/pattern
   (`input.ascii && pattern_ascii`): replace the separate
   `ascii_fuzzy_index_prepared` pass over `input.runes` + the greedy pass over
   `folded` with a single `folded.iter().position(...)` for the first char followed
   by the existing greedy loop over `folded[idx..]`.
2. **Compact hot arrays**: `folded: Vec<u32>` -> `Vec<u16>` (UTF-16 units always
   fit `u16`), `bonuses: Vec<i32>` -> `Vec<i8>` (all fzf bonuses fit in
   `-8..=8`). Cuts the hot per-field working set from ~8 bytes/char to
   3 bytes/char plus one fewer full scan.

```rust
// v2_prepared: single first-char search on folded for ASCII
let idx = if input.ascii && pattern_ascii {
    let first_char = pattern[0] as u16;
    let Some(first) = input.folded.iter().position(|&ch| ch == first_char) else { return None };
    if first > 0 { first - 1 } else { 0 }
} else { /* existing ascii_fuzzy_index_prepared */ };
```

**Measured gain (isolated vs baseline trace):**

| query | baseline | P3 only |
|---|---:|---:|
| SQ `sp` | 4.71 | 3.44 |
| SQ `notion` | 5.46 | 4.17 |
| SQ `co` | 4.12 | 3.37 |
| SQ `no` | 4.24 | 3.12 |
| SQ `Paint` | 4.68 | 2.62 |
| SQ `calc` | 3.70 | 2.59 |
| SQ `wt` | 3.65 | 2.39 |
| SQ 20k p50 / p95 | 2.20 / 3.04 | 1.61 / 2.59 |

~20-30% on genuinely matching multi-char queries; single-char rows are
unaffected (the isolated P3 trace had one load spike on `v/d/w`; combined runs
showed no regression). Core ranking tests pass (including fzf v1 fallback,
positions and Unicode tests).

### P5 — partial top-50 selection instead of full sort

Replaced `ranked.sort_by(comparator)` in `rank_root_prepared` with a total
comparator (same key + ascending `index` tiebreak, matching the prior stable
sort's input-order tiebreak) and:

```rust
let visible = crate::palette::MAX_VISIBLE_ITEMS.min(ranked.len());
if ranked.len() > visible {
    ranked.select_nth_unstable_by(visible, compare_root);
    ranked[..visible].sort_unstable_by(compare_root);
} else {
    ranked.sort_unstable_by(compare_root);
}
```

Sorted prefix feeds `.take(MAX_VISIBLE_ITEMS)`; unsorted tail still counts toward
`total_matches` and its indices still feed `sorted_match_indices` (which sorts
and dedups on the next narrowing query).

**Measured gain (sort component, ms):**

| query | baseline sort | P5 sort |
|---|---:|---:|
| SQ `sp` | 0.302 | 0.110 |
| SQ `notion` | 0.194 | 0.056 |
| SQ `no` | 0.221 | 0.065 |
| SQ `co` | 0.171 | 0.082 |
| SQ p95 sort | 0.120 | 0.035 |
| rank all-equal `s` | 0.034 | 0.085 |
| rank all-equal `synthetic` | 0.034 | 0.085 |

Mixed-score catalogs benefit (~0.1-0.2 ms on the slowest queries), but the
synthetic equal-score corpus regresses by ~0.05 ms because `select_nth` with an
index tiebreak does more work than the stable sort's equal-run fast path.
Combined with P1+P3, SQ p50/p95 reached **0.54 / 1.87 ms** (vs 2.20 / 3.04
baseline; earlier baseline trace 2.40 / 4.41). Ranking slow query `synthetic`
went 7.83 -> 6.92 ms all (scan 7.79 -> 6.83; sort 0.034 -> 0.085); reject-heavy
queries stayed 2-3x faster.

## 3. Ranked recommendations

1. **Implement mask prefilter + fzf prepared compaction/fusion on top of the
   ranking-classification rewrite** — highest leverage, ~60% p95 cut on the
   fixture (SQ p95 3.0 -> 1.9 ms; slow `search_text` matches ~20-30% faster,
   reject-heavy ~3-7x). Files/functions:
   - `native/crates/core/src/ranking/fzf.rs`: `PreparedFzfText::new` (mask,
     `folded: Vec<u16>`, `bonuses: Vec<i8>`), `fuzzy_match_v2_prepared` (fuse
     ASCII first-char/greedy pass).
   - `native/crates/core/src/ranking/prepared.rs`: `MatchQuery::new`,
     `root_base_score`, `rank_root_prepared`.
   - **Dependency:** another agent is rewriting `core/src/ranking*`
     (classification/match classes/tokens/initials/typos). These prototypes are
     evidence, not merge candidates; re-apply to whatever prepared record/text
     structs that rewrite lands. The mask logic is independent of scoring rules
     (pure necessary-character test) and should be preserved as an invariant,
     but the struct layout will change.
2. **Partial top-50 selection (P5)** in `rank_root_prepared` — cheap, but only
   worth it if varied-score 20k queries remain a tail; it regresses all-equal
   synthetic cases slightly and must be redone with the new comparator.
3. **Safe to implement now in engine/view_model, independent of the ranking
   rewrite** (bounded gains, not a substitute for #1):
   - `native/crates/engine/src/view_model.rs` `build_base_rows` /
     `store_base_rows`: cache or lazily build highlight text per label instead of
     calling `PreparedHighlightText::new` (which builds a full `PreparedFzfText`)
     for all 50 rows per query; `PreparedHighlightQuery::new` also rebuilds
     NFC/lowercase/pattern per row-build. Measured highlight prep 0.016 ms p50 /
     0.043 p95 plus ~0.014 ms p50 query prep; lazy fallback to fzf positions only
     when literal substring lookup misses and query is multi-code-unit avoids
     most `PreparedFzfText` work.
   - `native/crates/engine/src/view_model.rs` root row materialization: cloning
     50 `PaletteItem`s is 0.014 ms p50 / 0.033 p95. Only worth changing if
     `ViewModelRow.item` becomes `Arc<PaletteItem>` (cache `Arc` items in
     `CatalogCache.flat_items` / `ProviderCache.items`); API churn across UI/tests
     for a few tens of microseconds.
   - `native/crates/engine/src/engine.rs` `EngineShared::view_model`:
     `overrides`/`frecency`/`inline_outputs` are cloned per call; hold read
     guards or share `Arc` snapshots. Small on the 8-override fixture, cheap to
     do.
   - Provider search (`search_lane.rs::search_provider_commands`,
     `engine.rs::compute_provider_search`) is already 0.02-0.05 ms p50/p95; no
     urgent change.
4. **Do not prioritize** the single-char loop rewrite (P2, no measured gain) or
   full-sort optimization alone; focus on the fzf/prepared-text hot path and the
   matching mask.
