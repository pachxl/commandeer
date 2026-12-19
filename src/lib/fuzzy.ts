import { Fzf, basicMatch } from 'fzf'

export interface FuzzyMatch {
  score: number
  // Indices into `text` of the characters that matched the query, for highlighting
  positions: number[]
}

export function fuzzyMatch(query: string, text: string): FuzzyMatch | null {
  if (!query) return { score: 0, positions: [] }
  const fzf = new Fzf([text], { casing: 'case-insensitive' })
  const results = fzf.find(query)
  if (results.length === 0) return null
  const r = results[0]
  return { score: r.score, positions: [...r.positions].sort((a, b) => a - b) }
}

export interface ScoredItem<T> {
  item: T
  score: number
}

// A weighted field used for multi-field fuzzy ranking. The highest weighted
// score across all fields is used as the item's score.
export interface FuzzyField<T> {
  text: (item: T) => string | undefined
  weight: number
}

function scoreSingleChar(text: string, q: string): number {
  const lower = text.toLowerCase()
  const first = lower.indexOf(q)
  if (first < 0) return 0
  if (first === 0) return 160
  // A later word start beats the first mid-word hit (e.g. "Arc Code").
  for (let i = first; i >= 0; i = lower.indexOf(q, i + 1)) {
    const prev = text[i - 1]
    if (' -_/\\.'.includes(prev) || (prev >= 'a' && prev <= 'z' && text[i] >= 'A' && text[i] <= 'Z')) return 130
  }
  return 90 - Math.min(first, 20)
}

// Score a whole list against a set of weighted fields in one pass, returning a
// map of item → best weighted field score. Builds a single Fzf index per field
// across all items (not one per item), so ranking N items over F fields costs F
// index builds instead of N×F. Root search also retains those indexes between
// queries. One-off sources can use this stateless path.
export function fuzzyScoreFieldsBatch<T>(items: T[], query: string, fields: FuzzyField<T>[]): Map<T, number> {
  const best = new Map<T, number>()

  // Fast path for empty query: all items get score 0
  if (!query) {
    for (const item of items) best.set(item, 0)
    return best
  }

  // Avoid building an Fzf index for a single keystroke.
  if (query.length === 1) {
    const q = query.toLowerCase()
    for (const item of items) {
      let maxScore = 0
      for (const field of fields) {
        const text = field.text(item)
        if (text) maxScore = Math.max(maxScore, field.weight * scoreSingleChar(text, q))
      }
      if (maxScore > 0) best.set(item, maxScore)
    }
    return best
  }

  return prepareFieldSearch(items, fields)(query)
}

// Rank once after combining the fields. Asking Fzf to sort each field
// first wastes work and creates intermediate arrays on broad queries.
export function prepareFieldSearch<T>(items: T[], fields: FuzzyField<T>[]) {
  const indexes = fields.map(({ text, weight }) => {
    const candidates = items
      .map(item => ({ item, text: text(item) }))
      .filter((entry): entry is { item: T; text: string } => !!entry.text)
    const fzf = new Fzf(candidates, {
      selector: entry => entry.text,
      casing: 'case-insensitive',
      sort: false,
      // Fzf's match extension point lets us use its normal Unicode handling
      // and scoring without backtracking to build highlight positions for
      // every candidate. Visible labels compute their own highlights.
      match(query) {
        const scoreOnly: typeof this = Object.create(this)
        scoreOnly.algoFn = (sensitive, normalize, forward, input, pattern, _positions, slab) =>
          this.algoFn(sensitive, normalize, forward, input, pattern, false, slab)
        return (basicMatch<(typeof candidates)[number]>).call(scoreOnly, query)
      },
    })
    return { fzf, weight }
  })
  return (query: string) => {
    const best = new Map<T, number>()
    for (const { fzf, weight } of indexes) {
      for (const r of fzf.find(query)) {
        const weighted = r.score * weight
        const existing = best.get(r.item.item)
        if (existing === undefined || weighted > existing) best.set(r.item.item, weighted)
      }
    }
    return best
  }
}

// Like fuzzyFilterScored but supports a list of weighted fields.
function fuzzyFilterFields<T>(items: T[], query: string, fields: FuzzyField<T>[]): ScoredItem<T>[] {
  if (!query) return items.map(item => ({ item, score: 0 }))
  const best = fuzzyScoreFieldsBatch(items, query, fields)
  return items
    .map(item => {
      const score = best.get(item)
      return score === undefined ? null : { item, score }
    })
    .filter((r): r is ScoredItem<T> => r !== null)
}

function fuzzyFilterScoredSingle<T>(items: T[], query: string, getText: (item: T) => string): ScoredItem<T>[] {
  if (!query) return items.map(item => ({ item, score: 0 }))
  const wrapped = items.map(item => ({ item, text: getText(item) }))
  const fzf = new Fzf(wrapped, { selector: x => x.text, casing: 'case-insensitive' })
  return fzf.find(query).map(r => ({ item: r.item.item, score: r.score }))
}

// Like fuzzyFilter but returns scores so callers can blend in other signals
// (e.g. frecency) before sorting. Accepts either a single text getter or a
// list of weighted fields.
export function fuzzyFilterScored<T>(items: T[], query: string, getText: (item: T) => string): ScoredItem<T>[]
export function fuzzyFilterScored<T>(items: T[], query: string, fields: FuzzyField<T>[]): ScoredItem<T>[]
export function fuzzyFilterScored<T>(
  items: T[],
  query: string,
  getTextOrFields: ((item: T) => string) | FuzzyField<T>[],
): ScoredItem<T>[] {
  if (Array.isArray(getTextOrFields)) {
    return fuzzyFilterFields(items, query, getTextOrFields)
  }
  if (query.length === 1) return fuzzyFilterFields(items, query, [{ text: getTextOrFields, weight: 1 }])
  return fuzzyFilterScoredSingle(items, query, getTextOrFields)
}

export function fuzzyFilter<T>(items: T[], query: string, getText: (item: T) => string): T[]
export function fuzzyFilter<T>(items: T[], query: string, fields: FuzzyField<T>[]): T[]
export function fuzzyFilter<T>(
  items: T[],
  query: string,
  getTextOrFields: ((item: T) => string) | FuzzyField<T>[],
): T[] {
  if (!query) return items
  const scored = Array.isArray(getTextOrFields)
    ? fuzzyFilterScored(items, query, getTextOrFields as FuzzyField<T>[])
    : fuzzyFilterScored(items, query, getTextOrFields as (item: T) => string)
  return scored.sort((a, b) => b.score - a.score).map(r => r.item)
}

// Prefer literal matches. Only run Fzf for rendered labels without one.
export function getHighlightPositions(query: string, text: string): number[] {
  const q = query.trim().toLowerCase()
  if (!q) return []
  const t = text.toLowerCase()
  const positions: number[] = []
  let idx = -1
  while (true) {
    idx = t.indexOf(q, idx + 1)
    if (idx === -1) break
    for (let i = 0; i < q.length; i++) {
      positions.push(idx + i)
    }
  }
  return positions.length || q.length === 1 ? positions : (fuzzyMatch(q, text)?.positions ?? [])
}

// Split `text` into alternating plain/matched segments for highlight rendering
export function highlightSegments(text: string, positions: number[]): { text: string; matched: boolean }[] {
  if (positions.length === 0) return [{ text, matched: false }]
  const matched = new Set(positions)
  const segments: { text: string; matched: boolean }[] = []
  for (let i = 0; i < text.length; i++) {
    const isMatch = matched.has(i)
    const last = segments[segments.length - 1]
    if (last && last.matched === isMatch) last.text += text[i]
    else segments.push({ text: text[i], matched: isMatch })
  }
  return segments
}
