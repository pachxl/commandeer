import { describe, expect, it } from 'vitest'
import { fuzzyFilter, fuzzyScoreFieldsBatch, getHighlightPositions, highlightSegments } from './fuzzy'

interface Item {
  title: string
  alias?: string
}

const fields = [
  { text: (item: Item) => item.title, weight: 1 },
  { text: (item: Item) => item.alias, weight: 2 },
]

describe('weighted fuzzy matching', () => {
  it('excludes non-matches from the single-character fast path', () => {
    const items = [{ title: 'Alpha' }, { title: 'Beta' }, { title: 'Clock' }]

    expect(fuzzyFilter(items, 'a', fields)).toEqual([items[0], items[1]])
  })

  it('matches a single character case-insensitively', () => {
    const items = [{ title: 'Alpha' }, { title: 'Beta' }]

    expect(fuzzyFilter(items, 'A', fields)).toEqual(items)
  })

  it('uses the highest matching field weight for short queries', () => {
    const titleMatch = { title: 'Calculator' }
    const aliasMatch = { title: 'System information', alias: 'Calculator' }
    const scores = fuzzyScoreFieldsBatch([titleMatch, aliasMatch], 'c', fields)

    expect(scores.get(titleMatch)).toBe(160)
    expect(scores.get(aliasMatch)).toBe(320)
    expect(fuzzyFilter([titleMatch, aliasMatch], 'c', fields)).toEqual([aliasMatch, titleMatch])
  })

  it('ranks prefixes, word starts, then earlier mid-word hits in both search paths', () => {
    const items = ['Music', 'Discord', 'Visual Studio Code', 'Chrome'].map(title => ({ title }))
    const expected = [...items].reverse()
    expect(fuzzyFilter(items, 'c', fields)).toEqual(expected)
    expect(fuzzyFilter(items, 'C', item => item.title)).toEqual(expected)
  })

  it.each([' ', '-', '_', '/', '\\', '.', ''])('finds a later word start after "%s" and applies its weight', sep => {
    const item = { title: 'Chrome', alias: 'Arc' + sep + 'Code' }
    expect(fuzzyScoreFieldsBatch([item], 'c', fields).get(item)).toBe(260)
  })
})

describe('label highlights', () => {
  it('prefers literal matches and groups adjacent letters', () => {
    expect(highlightSegments('Cat coat CAT', getHighlightPositions(' cat ', 'Cat coat CAT'))).toEqual([
      { text: 'Cat', matched: true },
      { text: ' coat ', matched: false },
      { text: 'CAT', matched: true },
    ])
  })

  it('falls back to fuzzy positions only for a matching query', () => {
    expect(getHighlightPositions(' vsc ', 'Visual Studio Code')).toEqual([0, 7, 14])
    expect(getHighlightPositions('   ', 'Visual Studio Code')).toEqual([])
    expect(getHighlightPositions('xyz', 'Visual Studio Code')).toEqual([])
  })
})
