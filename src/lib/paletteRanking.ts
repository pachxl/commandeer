// Query ranking for the command palette.
//
// Pure, JSX-free helpers extracted from Palette.tsx: user overrides (aliases &
// pins) and the weighted fuzzy ranking that orders root query results.

import { fuzzyScoreFieldsBatch, prepareFieldSearch } from './fuzzy'
import { frecencyBonus } from './frecency'
import type { CommandOverride } from './tauri'
import type { PaletteItem } from '../types'

export type Overrides = Record<string, CommandOverride>

// Fold a user alias into the item's search text and display metadata
export function applyOverride(item: PaletteItem, ov?: CommandOverride): PaletteItem {
  if (!ov?.alias) return item
  return {
    ...item,
    searchText: `${item.searchText ?? item.label} ${ov.alias}`,
  }
}

// Alias-prefix matches sort above everything else; shorter aliases win ties.
export function aliasPrefixRank(query: string, ov?: CommandOverride): { tier: number; len: number } | null {
  if (!ov?.alias) return null
  const alias = ov.alias.toLowerCase()
  const q = query.trim().toLowerCase()
  if (alias === q) return { tier: 0, len: alias.length }
  if (alias.startsWith(q)) return { tier: 1, len: alias.length }
  return null
}

// Weighted fields for multi-field fuzzy scoring: label is the strongest signal,
// sublabel weaker, and the full search text (description, folder, keywords)
// weakest — enough to surface a match without outranking label hits.
const RANK_FIELDS = [
  { text: (item: PaletteItem) => item.label, weight: 1.0 },
  { text: (item: PaletteItem) => item.sublabel, weight: 0.5 },
  { text: (item: PaletteItem) => item.searchText, weight: 0.35 },
]

// The flat array is immutable and replaced when commands or overrides change.
// A fresh array from a provider must never invalidate this much larger index.
function snapshot(raw: PaletteItem[]) {
  const ids = new Set<string>()
  const items = raw.filter(item => {
    if (ids.has(item.id)) return false
    ids.add(item.id)
    return true
  })
  let search: ReturnType<typeof prepareFieldSearch<PaletteItem>> | undefined
  return {
    items,
    ids,
    score(query: string) {
      if (query.length < 2) return fuzzyScoreFieldsBatch(items, query, RANK_FIELDS)
      search ??= prepareFieldSearch(items, RANK_FIELDS)
      return search(query)
    },
  }
}
const snapshots = new WeakMap<PaletteItem[], ReturnType<typeof snapshot>>()

// Root query results: scripts and provider results ranked together by weighted
// fuzzy score, hard bonuses for exact/prefix label matches, alias matches,
// pins, and frecency. Alias-prefix matches are hoisted above everything.
// Array.sort is stable, so ties preserve input order (no row flicker).
export function buildQueryResults(
  raw: PaletteItem[],
  query: string,
  overrides: Overrides,
  dynamic: PaletteItem[] = [],
): PaletteItem[] {
  const q = query.trim().toLowerCase()
  let base = snapshots.get(raw)
  if (!base) {
    base = snapshot(raw)
    snapshots.set(raw, base)
  }
  const baseScores = base.score(query)
  let items = base.items
  if (dynamic.length) {
    const ids = base.ids
    const seen = new Set<string>()
    const extra = dynamic.filter(i => {
      if (ids.has(i.id) || seen.has(i.id)) return false
      seen.add(i.id)
      return true
    })
    for (const [item, score] of fuzzyScoreFieldsBatch(extra, query, RANK_FIELDS)) baseScores.set(item, score)
    items = items.concat(extra)
  }

  // Use for-loop instead of map+filter to avoid intermediate array allocations
  const ranked: Array<{
    item: PaletteItem
    score: number
    aliasRank: { tier: number; len: number } | null
    scriptTier: number
  }> = []

  for (const item of items) {
    const baseScore = baseScores.get(item)
    if (baseScore === undefined) continue

    let score = baseScore
    const label = item.label.toLowerCase()
    if (label === q) score += 300
    else if (label.startsWith(q)) score += 120
    else if (label.includes(q)) score += 40

    const ov = overrides[item.id]
    const alias = ov?.alias?.toLowerCase()
    if (alias) {
      if (alias === q) score += 200
      else if (alias.startsWith(q)) score += 80
      else if (alias.includes(q)) score += 25
    }

    score += frecencyBonus(item.id)
    if (ov?.pinned) score += 10

    ranked.push({
      item,
      score,
      aliasRank: aliasPrefixRank(query, ov),
      scriptTier: item.source === 'script' ? 0 : 1,
    })
  }

  ranked.sort((a, b) => {
    if (a.aliasRank && b.aliasRank) {
      if (a.aliasRank.tier !== b.aliasRank.tier) return a.aliasRank.tier - b.aliasRank.tier
      return a.aliasRank.len - b.aliasRank.len
    }
    if (a.aliasRank) return -1
    if (b.aliasRank) return 1
    if (a.scriptTier !== b.scriptTier) return a.scriptTier - b.scriptTier
    return b.score - a.score
  })

  return ranked.map(r => r.item)
}
