import { describe, expect, it } from 'vitest'
import type { PaletteItem } from '../types'
import { applyOverride, buildQueryResults } from './paletteRanking'
import { Fzf } from 'fzf'
import { prepareFieldSearch } from './fuzzy'

const item = (id: string, label: string): PaletteItem => ({ id, label, icon: 'app', sublabel: 'Apps' })
describe('root command snapshots', () => {
  it('deduplicates by ID, retaining the first action and stable provider order', () => {
    const first = item('app', 'Code')
    const raw = [first, item('app', 'Other'), item('b', 'Code')]
    const extra = item('calc', 'Code')
    expect(buildQueryResults(raw, 'co', {}, [item('app', 'Code'), extra, item('calc', 'Code')])).toEqual([
      first,
      raw[2],
      extra,
    ])
    expect(buildQueryResults(raw, 'other', {})).toEqual([])
    expect(buildQueryResults(raw, 'co', {})).toEqual([first, raw[2]])
  })

  it('replaces the snapshot on edits, honors aliases, and keeps one-character scoring', () => {
    const old = [item('1', 'Editor')]
    expect(buildQueryResults(old, 'xy', {})).toEqual([])
    const override = { alias: 'xy' }
    const next = [applyOverride(item('1', 'New'), override), item('2', 'Xylophone')]
    expect(buildQueryResults(next, 'xy', { '1': override })).toEqual(next)
    expect(buildQueryResults(next, 'x', { '1': override })[0]).toBe(next[0])
    expect(buildQueryResults(next, 'editor', {})).toEqual([])
  })

  it('returns fresh scores in both directions including Unicode, missing fields and ties', () => {
    const rows = [item('a', 'Résumé'), item('b', 'Résumé'), item('c', '東京'), item('d', 'Git Client')]
    const fields = [
      { text: (i: PaletteItem) => i.label, weight: 1 },
      { text: (i: PaletteItem) => i.sublabel, weight: 0.5 },
      { text: (i: PaletteItem) => i.searchText, weight: 0.35 },
    ]
    const score = prepareFieldSearch(rows, fields)
    for (const q of ['re', 'res', '東京', 'git', 'zz', 'app', 're']) {
      const expected = new Map<PaletteItem, number>()
      for (const field of fields) {
        for (const row of rows) {
          const text = field.text(row)
          if (!text) continue
          const hit = new Fzf([text], { casing: 'case-insensitive' }).find(q)[0]
          if (hit) expected.set(row, Math.max(expected.get(row) ?? 0, hit.score * field.weight))
        }
      }
      expect(score(q)).toEqual(expected)
    }
    expect(score('re').size).toBe(2)
    expect(score('東京').has(rows[2])).toBe(true)
  })
})
