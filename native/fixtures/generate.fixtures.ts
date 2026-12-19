import { writeFileSync } from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { format, resolveConfig } from 'prettier'
import { describe, expect, it, vi } from 'vitest'
import type { AppConfig, Command, PaletteAction, PaletteItem, PaletteState, Step, StepResult } from '../../src/types'
import {
  fuzzyFilter,
  fuzzyMatch,
  fuzzyScoreFieldsBatch,
  getHighlightPositions,
  highlightSegments,
  type FuzzyField,
} from '../../src/lib/fuzzy'
import { aliasPrefixRank, applyOverride, buildQueryResults, type Overrides } from '../../src/lib/paletteRanking'
import { frecencyBonus, recordUse } from '../../src/lib/frecency'
import { AT_PREFIXES, computeMatchedItems, computePreviewResult, parseAtQuery } from '../../src/lib/paletteModes'
import { commandToItem } from '../../src/lib/paletteItems'
import { clampSelectionIndex, initialState, reducer } from '../../src/lib/paletteReducer'
import { applyStepResult } from '../../src/lib/paletteNavigation'

const REFERENCE_COMMIT = '91a4244d12e8d848e37d8a95c43da8074b35bc8a'
const REFERENCE_BRANCH = 'codex/gpui-migration'
const FIXTURE_NOW_ISO = '2026-12-19T12:00:00.000Z'
const NOW = Date.parse(FIXTURE_NOW_ISO)
const DAY_MS = 24 * 60 * 60 * 1000
const FIXTURE_DIR = path.dirname(fileURLToPath(import.meta.url))

const windowMock = vi.hoisted(() => ({
  events: [] as string[],
  failHide: false,
}))

vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => ({
    hide: async () => {
      windowMock.events.push('window.hide')
      if (windowMock.failHide) throw new Error('hide-failed')
    },
    show: async () => {},
    setFocus: async () => {},
    onFocusChanged: async () => () => {},
  }),
}))

const config: AppConfig = { scripts_dir: '' }

function createMemoryStorage() {
  const values = new Map<string, string>()
  return {
    getItem: (key: string) => (values.has(key) ? values.get(key)! : null),
    setItem: (key: string, value: string) => {
      values.set(key, String(value))
    },
    removeItem: (key: string) => {
      values.delete(key)
    },
    clear: () => values.clear(),
    key: (index: number) => [...values.keys()][index] ?? null,
    get length() {
      return values.size
    },
  } as unknown as Storage
}

function makeItem(id: string, label: string, patch: Partial<PaletteItem> = {}): PaletteItem {
  return { id, label, icon: 'script', ...patch }
}

function makeCommand(id: string, label: string, patch: Partial<Command> = {}): Command {
  return { id, label, icon: 'app', source: 'builtin', ...patch }
}

function makeStep(id: string, label = id, patch: Partial<Step> = {}): Step {
  return {
    id,
    label,
    placeholder: 'Search...',
    onSelect: async () => ({ type: 'stay' }),
    ...patch,
  }
}

function describeStep(step: Step) {
  return { id: step.id, label: step.label, placeholder: step.placeholder }
}

function describeAction(action: PaletteAction) {
  switch (action.type) {
    case 'SET_QUERY':
      return { type: action.type, query: action.query }
    case 'SET_ITEMS':
      return {
        type: action.type,
        stepId: action.stepId,
        items: action.items.map(i => ({ id: i.id, label: i.label, icon: i.icon })),
        preserveSelection: action.preserveSelection === true,
      }
    case 'SET_SELECTION':
      return { type: action.type, index: action.index }
    case 'SET_LOADING':
      return { type: action.type, loading: action.loading }
    case 'SET_ERROR':
      return { type: action.type, error: action.error }
    case 'PUSH_STEP':
      return { type: action.type, step: describeStep(action.step) }
    case 'POP_STEP':
      return { type: action.type }
    case 'REPLACE_STEP':
      return {
        type: action.type,
        step: describeStep(action.step),
        preserveSelection: action.preserveSelection === true,
      }
    case 'RESET':
      return { type: action.type }
  }
}

function serializeState(state: PaletteState) {
  return {
    query: state.query,
    stepStack: state.stepStack.map(step => describeStep(step)),
    selectionStack: state.selectionStack.map(entry => ({ ...entry })),
    itemCache: Object.fromEntries(
      Object.entries(state.itemCache).map(([key, items]) => [key, items.map(item => item.id)]),
    ),
    selectedIndex: state.selectedIndex,
    loading: state.loading,
    error: state.error,
  }
}

function highlight(query: string, text: string) {
  const positions = getHighlightPositions(query, text)
  return {
    query,
    text,
    positions,
    segments: highlightSegments(text, positions),
  }
}

function meta(suite: string, sourceFiles: string[]) {
  return {
    suite,
    referenceCommit: REFERENCE_COMMIT,
    referenceBranch: REFERENCE_BRANCH,
    generatedBy: 'native/fixtures/generate.fixtures.ts',
    generationCommand: 'npx vitest run --config native/fixtures/vitest.config.ts',
    sourceFiles,
    syntheticDataOnly: true,
    platform: process.platform,
    fixtureClockUtc: FIXTURE_NOW_ISO,
  }
}

const FUZZY_SOURCE_FILES = [
  'src/lib/fuzzy.ts',
  'src/lib/paletteRanking.ts',
  'src/lib/frecency.ts',
  'src/lib/paletteModes.ts',
  'src/lib/paletteItems.ts',
]

const NAVIGATION_SOURCE_FILES = [
  'src/lib/paletteReducer.ts',
  'src/lib/paletteNavigation.ts',
  'src/components/Palette.tsx',
]

// ---------------------------------------------------------------------------
// Ranking fixtures
// ---------------------------------------------------------------------------

const TOP_LEVEL_FIELDS: FuzzyField<PaletteItem>[] = [
  { text: item => item.label, weight: 1.0 },
  { text: item => item.sublabel, weight: 0.5 },
  { text: item => item.searchText, weight: 0.35 },
]

function fuzzyCase(
  id: string,
  description: string,
  query: string,
  items: PaletteItem[],
  fields: FuzzyField<PaletteItem>[] = TOP_LEVEL_FIELDS,
  fieldNames: string[] = ['label', 'sublabel', 'searchText'],
) {
  const scoreMap = fuzzyScoreFieldsBatch(items, query, fields)
  const filtered = fuzzyFilter(items, query, fields)
  const matches = items.map(item => {
    const match = fuzzyMatch(query, item.label)
    return { id: item.id, label: item.label, match }
  })
  return {
    id,
    description,
    query,
    fieldNames,
    fieldWeights: fields.map(field => field.weight),
    items: items.map(item => {
      const extra = item as PaletteItem & { title?: string; alias?: string }
      return {
        id: item.id,
        label: item.label,
        ...(item.sublabel !== undefined ? { sublabel: item.sublabel } : {}),
        ...(item.searchText !== undefined ? { searchText: item.searchText } : {}),
        ...(extra.title !== undefined ? { title: extra.title } : {}),
        ...(extra.alias !== undefined ? { alias: extra.alias } : {}),
      }
    }),
    expected: {
      scores: items.flatMap(item => (scoreMap.has(item) ? [{ id: item.id, score: scoreMap.get(item)! }] : [])),
      filteredOrder: filtered.map(item => item.id),
      labelMatches: matches,
    },
  }
}

function buildRankingFixture() {
  const fuzzyCases = [
    fuzzyCase(
      'single-letter-tiers-and-stable-ties',
      'Single-character fast path: prefix 160, word-start/separator/camelCase 130, mid-word 90-min(index,20); ties keep input order in fuzzyFilter.',
      'c',
      [
        makeItem('chrome', 'Chrome'),
        makeItem('arc-code', 'ArcCode'),
        makeItem('arc-code-sep', 'Arc-Code'),
        makeItem('visual', 'Visual Studio Code'),
        makeItem('discord', 'Discord'),
        makeItem('music', 'Music'),
        makeItem('clock', 'Clock'),
        makeItem('beta', 'Beta'),
        makeItem('alpha', 'Alpha'),
      ],
    ),
    fuzzyCase(
      'single-letter-uppercase-query',
      'Single-character lookup lowercases the query and text; ordering is identical to lowercase.',
      'C',
      [
        makeItem('music', 'Music'),
        makeItem('discord', 'Discord'),
        makeItem('visual', 'Visual Studio Code'),
        makeItem('chrome', 'Chrome'),
      ],
    ),
    fuzzyCase(
      'single-letter-excludes-non-matches',
      'Single-character fast path omits items whose fields do not contain the character.',
      'a',
      [makeItem('alpha', 'Alpha'), makeItem('beta', 'Beta'), makeItem('clock', 'Clock')],
    ),
    fuzzyCase(
      'single-letter-later-word-start',
      'Finds a later word start for every supported separator and camelCase boundary and applies field weight.',
      'c',
      [' ', '-', '_', '/', '\\', '.']
        .map((sep, index) => makeItem(`arc-code-${index}`, 'Chrome', { searchText: `Arc${sep}Code` }))
        .concat([makeItem('camel', 'Chrome', { searchText: 'ArcCode' })]),
    ),
    fuzzyCase(
      'single-letter-waits-for-custom-field-weights',
      'When custom fields are used, the highest weighted score across fields wins (existing fuzzy.test.ts case).',
      'c',
      [
        { ...makeItem('title-match', 'Calculator'), title: 'Calculator' } as PaletteItem,
        {
          ...makeItem('alias-match', 'System information'),
          title: 'System information',
          alias: 'Calculator',
        } as PaletteItem,
      ],
      [
        { text: item => (item as unknown as { title?: string }).title, weight: 1 },
        { text: item => (item as unknown as { alias?: string }).alias, weight: 2 },
      ],
      ['title', 'alias'],
    ),
    fuzzyCase(
      'single-letter-prefix-word-start-mid-order',
      'Prefix beats word-start beats mid-word; existing fuzzy.test.ts ordering case with a single title field.',
      'c',
      [
        makeItem('music', 'Music'),
        makeItem('discord', 'Discord'),
        makeItem('visual', 'Visual Studio Code'),
        makeItem('chrome', 'Chrome'),
      ],
      [{ text: item => item.label, weight: 1 }],
      ['label'],
    ),
    fuzzyCase(
      'multi-char-camelcase',
      'Multi-character matching uses Fzf case-insensitive scoring; camelCase abbreviations match initials.',
      'vsc',
      [makeItem('vsc', 'Visual Studio Code'), makeItem('vscode', 'VSCode'), makeItem('code', 'Code')],
    ),
    fuzzyCase(
      'multi-char-weighted-fields',
      'Multi-character weighted fields: label/sublabel/searchText each indexed by Fzf, best weighted score kept per item.',
      'display',
      [
        makeItem('label-hit', 'Display Settings'),
        makeItem('sublabel-hit', 'System Preferences', { sublabel: 'Display' }),
        makeItem('search-hit', 'System Preferences', { searchText: 'system display settings' }),
        makeItem('no-hit', 'Network'),
      ],
    ),
    fuzzyCase(
      'empty-query',
      'Empty query returns all items in input order with score 0 and fuzzyMatch scores 0 with no positions.',
      '',
      [makeItem('one', 'One'), makeItem('two', 'Two')],
    ),
    fuzzyCase(
      'unicode-accented-single-char',
      'JS toLowerCase preserves accents; accented letters match case-insensitively across fields. Scores use UTF-16 code-unit index.',
      'é',
      [
        makeItem('eclair', 'Éclair'),
        makeItem('ecole', 'ÉCOLE'),
        makeItem('cafe-accent', 'Café'),
        makeItem('cafe-plain', 'Cafe'),
      ],
    ),
    fuzzyCase(
      'unicode-cjk-single-char',
      'CJK single-character fast path uses UTF-16 code-unit index; prefix ties keep input order.',
      '设',
      [makeItem('settings-cjk', '设置'), makeItem('system-settings-cjk', '系统设置'), makeItem('config-cjk', '配置')],
    ),
    fuzzyCase(
      'unicode-emoji-single-char',
      'Emoji are two UTF-16 code units; scoreSingleChar index reflects UTF-16 length, and highlight positions are UTF-16 offsets.',
      'l',
      [makeItem('rocket-launch', '🚀 Launch'), makeItem('launch-plain', 'Launch'), makeItem('dark', 'Dark')],
    ),
    fuzzyCase(
      'unicode-dotted-turkish-i',
      'JS toLowerCase("İ") is i + combining dot (length grows); reference scoring/highlighting observes the lowered string. Edge case recorded for explicit parity decisions.',
      's',
      [makeItem('istanbul', 'İstanbul'), makeItem('samsun', 'Samsun')],
    ),
  ]

  const fuzzyMatchCases = [
    {
      id: 'match-empty-query',
      query: '',
      text: 'Anything',
      expected: fuzzyMatch('', 'Anything'),
    },
    {
      id: 'match-no-match',
      query: 'xyz',
      text: 'Visual Studio Code',
      expected: fuzzyMatch('xyz', 'Visual Studio Code'),
    },
    {
      id: 'match-camel-initials',
      query: 'vsc',
      text: 'Visual Studio Code',
      expected: fuzzyMatch('vsc', 'Visual Studio Code'),
    },
    {
      id: 'match-unicode-accents',
      query: 'éc',
      text: 'Éclair',
      expected: fuzzyMatch('éc', 'Éclair'),
    },
    {
      id: 'match-cjk',
      query: '设置',
      text: '系统设置',
      expected: fuzzyMatch('设置', '系统设置'),
    },
    {
      id: 'match-emoji',
      query: 'l',
      text: '🚀 Launch',
      expected: fuzzyMatch('l', '🚀 Launch'),
    },
    {
      id: 'match-emoji-query',
      query: '🚀 l',
      text: '🚀 Launch',
      expected: fuzzyMatch('🚀 l', '🚀 Launch'),
    },
    {
      id: 'match-turkish-dotted-i',
      query: 's',
      text: 'İstanbul',
      expected: fuzzyMatch('s', 'İstanbul'),
    },
  ]

  const highlightCases = [
    {
      id: 'literal-all-occurrences',
      query: ' cat ',
      text: 'Cat coat CAT',
      expected: highlight(' cat ', 'Cat coat CAT'),
    },
    {
      id: 'literal-grouped-segments',
      query: 'cat',
      text: 'Cat coat CAT',
      expected: highlight('cat', 'Cat coat CAT'),
    },
    {
      id: 'fuzzy-fallback-only-when-matching',
      query: 'vsc',
      text: 'Visual Studio Code',
      expected: highlight('vsc', 'Visual Studio Code'),
    },
    {
      id: 'whitespace-query-no-highlight',
      query: '   ',
      text: 'Visual Studio Code',
      expected: highlight('   ', 'Visual Studio Code'),
    },
    {
      id: 'non-matching-query-no-highlight',
      query: 'xyz',
      text: 'Visual Studio Code',
      expected: highlight('xyz', 'Visual Studio Code'),
    },
    {
      id: 'single-char-literal-positions',
      query: 'c',
      text: 'ArcCode Chrome',
      expected: highlight('c', 'ArcCode Chrome'),
    },
    {
      id: 'unicode-emoji-utf16-positions',
      query: 'l',
      text: '🚀 Launch Lab',
      expected: highlight('l', '🚀 Launch Lab'),
    },
    {
      id: 'unicode-accented-positions',
      query: 'é',
      text: 'Éclair ÉCOLE',
      expected: highlight('é', 'Éclair ÉCOLE'),
    },
    {
      id: 'unicode-cjk-positions',
      query: '设置',
      text: '系统设置与设置',
      expected: highlight('设置', '系统设置与设置'),
    },
    {
      id: 'unicode-dotted-i-reference-behavior',
      query: 's',
      text: 'İstanbul',
      expected: highlight('s', 'İstanbul'),
    },
    {
      id: 'unicode-emoji-query-positions',
      query: '🚀 l',
      text: '🚀 Launch',
      expected: highlight('🚀 l', '🚀 Launch'),
    },
  ]

  const applyOverrideCases = [
    {
      id: 'no-override-returns-same-object',
      description: 'Missing override returns the original item reference and leaves searchText undefined.',
      item: makeItem('plain', 'Plain'),
      override: undefined,
      expected: (() => {
        const item = makeItem('plain', 'Plain')
        const result = applyOverride(item, undefined)
        return { searchText: result.searchText ?? null, sameReference: result === item }
      })(),
    },
    {
      id: 'alias-without-search-text-uses-label',
      description: 'Alias is appended to label when the item has no pre-existing searchText.',
      item: makeItem('calc', 'Calculator'),
      override: { alias: 'math' },
      expected: (() => {
        const item = makeItem('calc', 'Calculator')
        const result = applyOverride(item, { alias: 'math' })
        return { searchText: result.searchText ?? null, sameReference: result === item }
      })(),
    },
    {
      id: 'alias-with-search-text-appends',
      description: 'Alias is appended to existing searchText with a single separating space.',
      item: makeItem('sys', 'System', { searchText: 'System info settings' }),
      override: { alias: 'sysinfo' },
      expected: (() => {
        const item = makeItem('sys', 'System', { searchText: 'System info settings' })
        const result = applyOverride(item, { alias: 'sysinfo' })
        return { searchText: result.searchText ?? null, sameReference: result === item }
      })(),
    },
    {
      id: 'empty-alias-no-op',
      description: 'Empty alias is falsy and returns the original item unchanged.',
      item: makeItem('noop', 'Noop'),
      override: { alias: '' },
      expected: (() => {
        const item = makeItem('noop', 'Noop')
        const result = applyOverride(item, { alias: '' })
        return { searchText: result.searchText ?? null, sameReference: result === item }
      })(),
    },
  ]

  const aliasPrefixCases = [
    { id: 'no-override', query: 'c', override: undefined },
    { id: 'exact-case-insensitive', query: ' CODE ', override: { alias: 'Code' } },
    { id: 'prefix-case-insensitive', query: 'Co', override: { alias: 'Code' } },
    { id: 'prefix-longer-alias', query: 'code', override: { alias: 'codec' } },
    { id: 'not-prefix', query: 'ode', override: { alias: 'Code' } },
    { id: 'empty-query-prefix', query: '   ', override: { alias: 'Code' } },
    { id: 'empty-alias', query: '', override: { alias: '' } },
  ].map(entry => ({
    ...entry,
    expected: aliasPrefixRank(entry.query, entry.override),
  }))

  const rankingCases: Array<Record<string, unknown>> = []
  function addRankingCase(
    id: string,
    description: string,
    query: string,
    items: PaletteItem[],
    overrides: Overrides = {},
  ) {
    const order = buildQueryResults(items, query, overrides)
    rankingCases.push({
      id,
      description,
      query,
      items,
      overrides,
      expected: {
        order: order.map(item => item.id),
        rows: order.map(item => ({
          id: item.id,
          label: item.label,
          aliasRank: aliasPrefixRank(query, overrides[item.id]),
          highlight: highlight(query, item.label),
        })),
      },
    })
  }

  addRankingCase(
    'label-exact-prefix-includes-bonuses',
    'Label exact (+300) beats prefix (+120), which beats includes (+40); fuzzy base scores still order within tiers.',
    'calc',
    [
      makeItem('includes', 'Super Calc'),
      makeItem('prefix', 'Calculator'),
      makeItem('exact', 'Calc'),
      makeItem('camel', 'CaLC', { source: 'builtin' }),
    ],
  )

  addRankingCase(
    'alias-prefix-hoisting-and-shorter-alias-ties',
    'Alias exact (tier 0) then alias prefix (tier 1) are hoisted above all non-alias rows; shorter alias wins tier-1 ties; equal tier+length preserves input order.',
    'ca',
    [
      makeItem('normal', 'Cable'),
      makeItem('alias-tie-a', 'Zulu', { searchText: 'Zulu cat' }),
      makeItem('alias-includes', 'Jet', { searchText: 'Jet jet ca' }),
      makeItem('alias-long-prefix', 'Zulu', { searchText: 'Zulu calendar' }),
      makeItem('label-exact-ca', 'ca'),
      makeItem('script-match', 'Cabin', { source: 'script' }),
      makeItem('alias-tie-b', 'Zulu', { searchText: 'Zulu car' }),
      makeItem('alias-short-prefix', 'Zulu', { searchText: 'Zulu calc' }),
      makeItem('alias-exact', 'Zulu', { searchText: 'Zulu ca' }),
    ],
    {
      'alias-tie-a': { alias: 'cat' },
      'alias-tie-b': { alias: 'car' },
      'alias-includes': { alias: 'jet ca' },
      'alias-long-prefix': { alias: 'calendar' },
      'label-exact-ca': {},
      'script-match': {},
      'alias-short-prefix': { alias: 'calc' },
      'alias-exact': { alias: 'ca' },
    },
  )

  addRankingCase(
    'alias-includes-bonus-without-prefix-rank',
    'Alias substring match grants +25 but does not set aliasRank, so it ranks purely by normal tiers/scores.',
    'ca',
    [
      makeItem('no-alias-script', 'Cable', { source: 'script' }),
      makeItem('alias-includes', 'River', { searchText: 'River jet ca' }),
      makeItem('alias-prefix', 'River 2', { searchText: 'River 2 catch' }),
    ],
    {
      'alias-includes': { alias: 'jet ca' },
      'alias-prefix': { alias: 'catch' },
    },
  )

  addRankingCase(
    'script-tier-before-score-and-stable-ties',
    'Non-alias sort puts every source=script item before non-scripts regardless of score, then descends score, then preserves input order on equal scores.',
    'sync',
    [
      makeItem('builtin-a', 'Sync'),
      makeItem('script-a', 'Sync', { source: 'script' }),
      makeItem('builtin-b', 'Sync'),
      makeItem('script-b', 'Sync', { source: 'script' }),
    ],
  )

  addRankingCase(
    'pin-bonus-ordering',
    'Pinned override adds +10, flipping equal-label rows; unpinned equal rows keep input order.',
    'tick',
    [makeItem('tick-a', 'Tick'), makeItem('tick-b', 'Tick'), makeItem('tick-c', 'Tick')],
    { 'tick-b': { pinned: true } },
  )

  addRankingCase(
    'frecency-ordering',
    'Seeded frecency adds capped boost (frequency + recency); order is frequent-old > recent-once > unseen.',
    'sync',
    [makeItem('freq-none', 'Sync'), makeItem('freq-recent', 'Sync'), makeItem('freq-frequent', 'Sync')],
  )

  addRankingCase(
    'frecency-vs-pin-boundary',
    'Seeded recent-once frecency bonus is about 10.4766, slightly above pin +10, so recent wins over pinned equal-label row.',
    'sync',
    [makeItem('pin-only', 'Sync'), makeItem('freq-recent', 'Sync')],
    { 'pin-only': { pinned: true } },
  )

  addRankingCase(
    'unicode-ranking-accented',
    'Accented exact/prefix/word matches rank using JS lowercasing and UTF-16 positions.',
    'é',
    [
      makeItem('cafe', 'Café'),
      makeItem('ecole', 'ÉCOLE'),
      makeItem('eclair', 'Éclair'),
      makeItem('cafe-plain', 'Cafe'),
    ],
  )

  addRankingCase(
    'unicode-ranking-cjk',
    'CJK label exact (+300) beats includes; equal fuzzy ties keep input order.',
    '设置',
    [makeItem('system-cjk', '系统设置'), makeItem('exact-cjk', '设置'), makeItem('other-cjk', '配置设置')],
  )

  addRankingCase(
    'unicode-ranking-emoji',
    'Emoji-bearing label ranks and highlights by UTF-16 code-unit offsets.',
    'l',
    [makeItem('rocket-launch', '🚀 Launch'), makeItem('launch-plain', 'Launch'), makeItem('dark', 'Dark')],
  )

  const rankingTieSeedItem = makeItem('alias-via-override', 'Sync', {
    searchText: applyOverride(makeItem('alias-via-override', 'Sync'), { alias: 'collaborate' }).searchText,
  })
  addRankingCase(
    'alias-folded-into-search-text',
    'After applyOverride folds an alias into searchText, buildQueryResults matches the alias text and applies alias bonuses/rank.',
    'collab',
    [makeItem('other', 'Other'), rankingTieSeedItem],
    { 'alias-via-override': { alias: 'collaborate' } },
  )

  // Matched-item mode fixtures (computeMatchedItems + parseAtQuery).
  const modeItems = [
    makeItem('queue', 'Queue Tasks', { sublabel: 'Background jobs', searchText: 'Queue Tasks Background jobs' }),
    makeItem('quick', 'Quick Note', { sublabel: 'Scratchpad', searchText: 'Quick Note Scratchpad' }),
    makeItem('settings', 'Settings', { searchText: 'Settings Preferences' }),
    makeItem('zzz', 'Zzz', { searchText: 'Zzz Impossible' }),
  ]
  const rankingToolsStep = makeStep('tools', 'Tools')

  const modeCases = [
    '@',
    '@f',
    '@fi',
    '@find',
    '@findx',
    '@find ',
    '@find  alpha  ',
    '@FIND beta',
    '@findx beta',
    '@search ',
    '@search  vol  ',
    '@web ',
    '@web  hello world ',
    '@calc ',
    '@calc 6*7',
    '@time ',
    'plain',
    ' @find leading-space',
  ].map(query => ({
    id: `parse-${query === '' ? 'empty' : query}`,
    query,
    hasStep: false,
    expected: parseAtQuery(query, false),
  }))

  modeCases.push({
    id: 'parse-with-step-disables-all-modes',
    query: '@find alpha',
    hasStep: true,
    expected: parseAtQuery('@find alpha', true),
  })

  function matchedCase(
    id: string,
    description: string,
    opts: {
      query: string
      rawItems: PaletteItem[]
      providerCommands?: Command[]
      overrides?: Overrides
      step?: Step | null
      flags?: {
        isInputStep?: boolean
        isSliderStep?: boolean
        isFormStep?: boolean
      }
    },
  ) {
    const at = parseAtQuery(opts.query, !!opts.step)
    const isInputStep = opts.flags?.isInputStep ?? false
    const isSliderStep = opts.flags?.isSliderStep ?? false
    const isFormStep = opts.flags?.isFormStep ?? false
    const rawItems = opts.rawItems
    const providerCommands = opts.providerCommands ?? []
    const overrides = opts.overrides ?? {}
    const rows = computeMatchedItems({
      at,
      currentStep: opts.step ?? null,
      isInputStep,
      isSliderStep,
      isFormStep,
      rawItems,
      query: opts.query,
      providerCommands,
      overrides,
    })
    const highlightQuery = at.atRaw === null ? opts.query.trim() : at.folderQuery || at.findQuery
    return {
      id,
      description,
      query: opts.query,
      rawItems,
      providerCommands,
      overrides,
      step: opts.step ? describeStep(opts.step) : null,
      flags: { isInputStep, isSliderStep, isFormStep },
      expected: {
        order: rows.map(row => row.id),
        rows: rows.map(row => ({
          id: row.id,
          label: row.label,
          sublabel: row.sublabel ?? null,
          icon: row.icon,
          actionLabel: row.actionLabel ?? null,
          dataKind:
            typeof row.data === 'object' && row.data !== null ? ((row.data as { kind?: string }).kind ?? null) : null,
          highlight: highlight(highlightQuery, row.label),
        })),
      },
    }
  }

  const matchedItemCases = [
    matchedCase('root-browse-empty-query', 'Root empty query returns raw items untouched; provider commands ignored.', {
      query: '',
      rawItems: modeItems,
      providerCommands: [makeCommand('prov-ignored', 'Provider Ignored')],
    }),
    matchedCase(
      'root-query-merges-dedupes-and-applies-provider-overrides',
      'Root query merges raw items then provider commands, keeps first occurrence per id, and applies item overrides to provider commands.',
      {
        query: 'sync',
        rawItems: [
          makeItem('shared', 'Sync Raw', { source: 'script' }),
          makeItem('raw-sync', 'Sync Raw Two', { source: 'script' }),
        ],
        providerCommands: [
          makeCommand('shared', 'Sync Provider Duplicate'),
          makeCommand('provider-sync', 'Zed', { aliases: ['synchronize'] }),
          makeCommand('provider-alias-override', 'Kilo', { description: 'sync via override' }),
          makeCommand('provider-sync', 'Sync Provider Duplicate Second'),
        ],
        overrides: { 'provider-alias-override': { alias: 'sync' } },
      },
    ),
    matchedCase(
      'root-query-no-match-fallback-order',
      'No matches return synthetic web/files/GitHub fallback rows in fixed order with trimmed query.',
      {
        query: '  zzz-nothing  ',
        rawItems: [makeItem('settings', 'Settings')],
      },
    ),
    matchedCase(
      'root-query-deduped-provider-only-alias-match',
      'Provider command alias folded into searchText matches; preserves first occurrence dedupe.',
      {
        query: 'calc',
        rawItems: [],
        providerCommands: [
          makeCommand('calc-provider', 'Calculator', { aliases: ['math'] }),
          makeCommand('calc-provider', 'Calculator Duplicate'),
          makeCommand('calculator-2', 'Calc Thing'),
        ],
      },
    ),
    matchedCase(
      'step-query-filters-with-searchtext-or-label-sublabel',
      'Inside a step, query filters rawItems with fuzzyFilter using searchText ?? label + sublabel; step does not merge providers or rank by root bonuses.',
      {
        query: 'vol',
        rawItems: [
          makeItem('volume-mixer', 'Volume Mixer', { sublabel: 'System', searchText: 'Volume Mixer System' }),
          makeItem('volume-slider', 'Volume', { sublabel: 'Audio output' }),
          makeItem('other', 'Other', { sublabel: 'Nothing' }),
        ],
        providerCommands: [makeCommand('provider-ignored', 'Volume Provider')],
        step: rankingToolsStep,
      },
    ),
    matchedCase(
      'step-query-without-searchtext-uses-label-and-sublabel',
      'Step getter includes label plus sublabel when searchText is undefined.',
      {
        query: 'scratch',
        rawItems: [
          makeItem('quick', 'Quick Note', { sublabel: 'Scratchpad' }),
          makeItem('queue', 'Queue Tasks', { sublabel: 'Background jobs' }),
        ],
        step: rankingToolsStep,
      },
    ),
    matchedCase(
      'folder-mode-uses-searchtext-or-label-sublabel',
      '@search filters folder items using @search rest trimmed at start; raw ordering feeds fuzzy scores.',
      {
        query: '@search vol',
        rawItems: [
          makeItem('file-volume', 'volume.txt', {
            sublabel: 'C:\\Synthetic\\volume.txt',
            searchText: 'volume.txt C:\\Synthetic\\volume.txt',
          }),
          makeItem('file-other', 'other.txt', { sublabel: 'C:\\Synthetic\\other.txt' }),
        ],
        providerCommands: [makeCommand('ignored', 'Volume Ignored')],
      },
    ),
    matchedCase(
      'find-mode-passthrough',
      '@find returns rawItems unchanged because global search already ranked them.',
      {
        query: '@find alpha',
        rawItems: [
          makeItem('file:1', 'alpha.txt', { sublabel: 'C:\\Synthetic\\alpha.txt' }),
          makeItem('file:2', 'zeta.txt'),
        ],
      },
    ),
    matchedCase('web-mode-row', '@web non-empty query yields a single web search row.', {
      query: '@web  hello world ',
      rawItems: modeItems,
    }),
    matchedCase('web-mode-empty-query', '@web with empty trimmed rest yields no rows.', {
      query: '@web   ',
      rawItems: modeItems,
    }),
    matchedCase('calc-mode-no-list-rows', '@calc yields no list rows (preview only).', {
      query: '@calc 6*7',
      rawItems: modeItems,
    }),
    matchedCase('time-mode-no-list-rows', '@time yields no list rows (preview only).', {
      query: '@time 4pm bst to est',
      rawItems: modeItems,
    }),
    matchedCase('at-suggest-at', '@ alone lists all AT_PREFIXES in declaration order.', {
      query: '@',
      rawItems: modeItems,
    }),
    matchedCase('at-suggest-partial-f', '@f lists prefixes starting with @f.', {
      query: '@f',
      rawItems: modeItems,
    }),
    matchedCase('at-suggest-full-token-without-space', '@find without trailing space is still suggestion mode.', {
      query: '@find',
      rawItems: modeItems,
    }),
    matchedCase('at-suggest-unknown-prefix', 'Unknown partial prefix yields no suggestions.', {
      query: '@findx',
      rawItems: modeItems,
    }),
    matchedCase(
      'input-step-no-list-rows',
      'Input/slider/form and volume mixer steps return no list rows even at root-like query.',
      {
        query: 'anything',
        rawItems: modeItems,
        flags: { isInputStep: true },
      },
    ),
    matchedCase('slider-step-no-list-rows', 'Slider step returns no list rows.', {
      query: 'anything',
      rawItems: modeItems,
      flags: { isSliderStep: true },
    }),
    matchedCase('form-step-no-list-rows', 'Form step returns no list rows.', {
      query: 'anything',
      rawItems: modeItems,
      flags: { isFormStep: true },
    }),
    matchedCase('step-rejects-at-mode-prefix', '@find inside a step is ordinary step query text, not @-mode.', {
      query: '@find alpha',
      rawItems: [makeItem('file:1', '@find alpha'), makeItem('other', 'Other')],
      step: rankingToolsStep,
    }),
  ]

  const previewCases = [
    {
      id: 'calc-preview-6-times-7',
      query: '6*7',
      params: {
        currentStep: null,
        query: '@calc 6*7',
        calcMode: true,
        calcQuery: '6*7',
        timeMode: false,
        timeQuery: '',
      },
      expected: computePreviewResult({
        currentStep: null,
        query: '@calc 6*7',
        calcMode: true,
        calcQuery: '6*7',
        timeMode: false,
        timeQuery: '',
      }),
    },
  ]

  // Frecency fixtures: fixed clock + synthetic seeded entries.
  const frecencySeed: Record<string, unknown> = {
    'freq-recent': { visitCount: 1, lastVisitedAt: NOW },
    'freq-frequent': { visitCount: 200, lastVisitedAt: NOW - 60 * DAY_MS },
    'freq-none': {},
    'legacy-entry': { weight: 4.2, last: NOW - 30 * DAY_MS },
    'very-frequent': { visitCount: 500, lastVisitedAt: NOW - 1000 * DAY_MS },
    'cap-over-25': { visitCount: 100000, lastVisitedAt: NOW },
    'invalid-entry': { visitCount: 'x', lastVisitedAt: NOW },
  }
  const frecencyIds = [
    'freq-recent',
    'freq-frequent',
    'freq-none',
    'legacy-entry',
    'very-frequent',
    'cap-over-25',
    'invalid-entry',
    'missing-id',
  ]

  return {
    meta: {
      ...meta('ranking', FUZZY_SOURCE_FILES),
      highlightIndexUnit: 'UTF-16 code units into the JS string (not Rust UTF-8 bytes or Unicode scalar indices)',
      scorePrecision:
        'exact JS double emitted by JSON.stringify; compare Rust scores with tolerance while matching order exactly',
      atPrefixes: AT_PREFIXES,
    },
    fuzzyCases,
    fuzzyMatchCases,
    highlightCases,
    applyOverrideCases,
    aliasPrefixCases,
    rankingCases,
    modeCases,
    matchedItemCases,
    previewCases,
    frecency: {
      nowUtc: FIXTURE_NOW_ISO,
      nowMs: NOW,
      seed: frecencySeed,
      invalidSeedHandling:
        'Invalid JSON falls back to empty map; entries lacking both visitCount+lastVisitedAt and weight+last are ignored; legacy weight/last migrates to visitCount=max(1,round(weight)) preserving last timestamp.',
      bonuses: frecencyIds.map(id => ({ id, bonus: frecencyBonus(id) })),
      recordUseSequence: null as null | Record<string, unknown>,
    },
  }
}

// ---------------------------------------------------------------------------
// Navigation fixtures
// ---------------------------------------------------------------------------

async function buildNavigationFixture() {
  const item = (id: string) => makeItem(id, id)
  const rootItems = (count: number) => Array.from({ length: count }, (_, index) => item(`r${index}`))

  function reducerTrace(id: string, description: string, actions: PaletteAction[]) {
    let state = initialState(config)
    const initial = serializeState(state)
    const events = actions.map(action => {
      state = reducer(state, action)
      return { action: describeAction(action), expected: serializeState(state) }
    })
    return { id, description, initial, events }
  }

  const stepTools = makeStep('tools', 'Tools')
  const stepVolume = makeStep('volume', 'Volume', { isSliderStep: true, minValue: 0, maxValue: 100, stepValue: 5 })
  const stepToolsReplacement = makeStep('tools', 'Tools Reloaded')

  const reducerTraces = [
    reducerTrace(
      'root-query-selection-and-errors',
      'Root query reset selects first row and clears error; selection is absolute and floored at 0; loading clears error; SET_ERROR stops loading.',
      [
        { type: 'SET_ITEMS', stepId: '__root__', items: rootItems(5), preserveSelection: false },
        { type: 'SET_SELECTION', index: 3 },
        { type: 'SET_QUERY', query: 'sync' },
        { type: 'SET_SELECTION', index: -4 },
        { type: 'SET_ERROR', error: 'boom' },
        { type: 'SET_LOADING', loading: true },
        { type: 'SET_LOADING', loading: false },
        { type: 'SET_ERROR', error: 'again' },
        { type: 'SET_ITEMS', stepId: '__root__', items: rootItems(2), preserveSelection: false },
      ],
    ),
    reducerTrace(
      'push-pop-restores-query-and-selection',
      'PUSH_STEP saves query+selection on selectionStack and resets query/selection; nested POP restores each level; extra POP at root yields empty query/zero selection.',
      [
        { type: 'SET_ITEMS', stepId: '__root__', items: rootItems(6), preserveSelection: false },
        { type: 'SET_QUERY', query: 'abc' },
        { type: 'SET_SELECTION', index: 2 },
        { type: 'PUSH_STEP', step: stepTools },
        { type: 'SET_QUERY', query: 'vol' },
        { type: 'SET_SELECTION', index: 1 },
        { type: 'SET_ITEMS', stepId: 'tools', items: [item('t1'), item('t2')], preserveSelection: false },
        { type: 'PUSH_STEP', step: stepVolume },
        { type: 'SET_ERROR', error: 'nested error' },
        { type: 'POP_STEP' },
        { type: 'POP_STEP' },
        { type: 'POP_STEP' },
      ],
    ),
    reducerTrace(
      'replace-step-resets-unless-preserve',
      'REPLACE_STEP without preserveSelection resets query and selection; selectionStack is left untouched; then preserveSelection keeps query/highlight and clears loading/error.',
      [
        { type: 'PUSH_STEP', step: stepTools },
        { type: 'SET_ITEMS', stepId: 'tools', items: [item('t1'), item('t2'), item('t3')], preserveSelection: false },
        { type: 'SET_QUERY', query: 'tool' },
        { type: 'SET_SELECTION', index: 2 },
        { type: 'SET_ERROR', error: 'old error' },
        { type: 'REPLACE_STEP', step: stepToolsReplacement, preserveSelection: false },
        { type: 'SET_QUERY', query: 'tool2' },
        { type: 'SET_SELECTION', index: 1 },
        { type: 'SET_LOADING', loading: true },
        { type: 'REPLACE_STEP', step: makeStep('tools', 'Tools Reloaded Again'), preserveSelection: true },
      ],
    ),
    reducerTrace(
      'set-items-preserve-selection-behavior',
      'SET_ITEMS always clears loading; preserveSelection=true keeps raw selectedIndex even when new list is shorter (render clamp handles that separately), false resets to 0.',
      [
        { type: 'SET_ITEMS', stepId: '__root__', items: rootItems(5), preserveSelection: false },
        { type: 'SET_SELECTION', index: 4 },
        { type: 'SET_LOADING', loading: true },
        { type: 'SET_ITEMS', stepId: '__root__', items: rootItems(2), preserveSelection: true },
        { type: 'SET_SELECTION', index: 3 },
        { type: 'SET_ITEMS', stepId: '__root__', items: rootItems(4), preserveSelection: false },
      ],
    ),
    reducerTrace(
      'reset-preserves-item-cache',
      'RESET clears query/stacks/selection/loading/error but keeps itemCache entries (including __root__ and step caches).',
      [
        { type: 'SET_ITEMS', stepId: '__root__', items: [item('root-a'), item('root-b')], preserveSelection: false },
        { type: 'PUSH_STEP', step: stepTools },
        { type: 'SET_ITEMS', stepId: 'tools', items: [item('tool-a')], preserveSelection: false },
        { type: 'SET_QUERY', query: 'tool' },
        { type: 'SET_SELECTION', index: 0 },
        { type: 'SET_ERROR', error: 'oops' },
        { type: 'RESET' },
      ],
    ),
  ]

  const clampCases = [
    [12, 3],
    [12, 0],
    [-1, 3],
    [0, 0],
    [49, 60],
    [50, 60],
    [55, 50],
    [51, 51],
    [51, 50],
    [2, 3],
  ].map(([index, itemCount]) => ({
    index,
    itemCount,
    expectedClamped: clampSelectionIndex(index, itemCount),
  }))

  // Selection clamp trace: raw reducer state vs render clamp (visibleItems = matchedItems.slice(0, 50)).
  const clampTraceEvents: Array<Record<string, unknown>> = []
  {
    let state = initialState(config)
    const dispatch = (action: PaletteAction, note?: string) => {
      state = reducer(state, action)
      clampTraceEvents.push({
        kind: 'action',
        ...(note ? { note } : {}),
        action: describeAction(action),
        expected: serializeState(state),
      })
    }
    const renderClamp = (visibleCount: number, note: string) => {
      const clamped = clampSelectionIndex(state.selectedIndex, visibleCount)
      clampTraceEvents.push({
        kind: 'render-clamp',
        note,
        rawSelectedIndex: state.selectedIndex,
        visibleCount,
        expectedClampedIndex: clamped,
        wouldDispatch: state.selectedIndex === clamped ? [] : [{ type: 'SET_SELECTION', index: clamped }],
      })
      if (state.selectedIndex !== clamped) {
        state = reducer(state, { type: 'SET_SELECTION', index: clamped })
      }
    }
    dispatch(
      { type: 'SET_ITEMS', stepId: '__root__', items: rootItems(60), preserveSelection: false },
      'root has 60 matched items; visible cap is 50',
    )
    dispatch({ type: 'SET_SELECTION', index: 55 }, 'raw selection can exceed visible cap')
    renderClamp(50, 'Palette clamps rendered highlight to visibleItems.length=50 and dispatches SET_SELECTION 49')
    dispatch(
      { type: 'SET_ITEMS', stepId: '__root__', items: rootItems(3), preserveSelection: true },
      'preserve-selection reload shrinks list to 3',
    )
    renderClamp(3, 'raw index 49 clamps to 2; Enter must target row index 2 in the rendered list')
  }
  const selectionClampTrace = {
    id: 'selection-clamp-after-shrink',
    description:
      'Reducer keeps raw index across preserveSelection reload; the Palette render clamp (clampSelectionIndex over visibleItems capped at 50) drives SET_SELECTION so highlight and Enter target stay aligned.',
    source: 'src/components/Palette.tsx:560,578-588',
    events: clampTraceEvents,
  }

  async function runStepResultTrace(
    id: string,
    description: string,
    result: StepResult,
    opts: { preserveSelectionOnReplace?: boolean } = {},
    failHide = false,
  ) {
    const actions: PaletteAction[] = []
    windowMock.events = []
    windowMock.failHide = failHide
    const dispatch = ((action: PaletteAction) => {
      actions.push(action)
      windowMock.events.push(`dispatch:${action.type}`)
    }) as unknown as Parameters<typeof applyStepResult>[0]
    let error: string | null = null
    try {
      await applyStepResult(dispatch, result, opts)
    } catch (err) {
      error = err instanceof Error ? err.message : String(err)
    } finally {
      windowMock.failHide = false
    }
    const serializedResult =
      result.type === 'push' || result.type === 'replace'
        ? { type: result.type, step: describeStep(result.step) }
        : { type: result.type }
    return {
      id,
      description,
      result: serializedResult,
      opts,
      expected: {
        ops: windowMock.events,
        dispatched: actions.map(describeAction),
        error,
      },
    }
  }

  async function buildStepResultTraces() {
    return [
      await runStepResultTrace('done-dispatch-reset-then-hide', 'done dispatches RESET then awaits window.hide().', {
        type: 'done',
      }),
      await runStepResultTrace('push-step', 'push dispatches PUSH_STEP and never hides the window.', {
        type: 'push',
        step: stepTools,
      }),
      await runStepResultTrace(
        'replace-default-resets',
        'replace without preserveSelectionOnReplace dispatches REPLACE_STEP with preserveSelection false/undefined semantics.',
        { type: 'replace', step: stepToolsReplacement },
      ),
      await runStepResultTrace(
        'replace-preserve-selection',
        'replace with preserveSelectionOnReplace true keeps query and highlighted row.',
        { type: 'replace', step: stepToolsReplacement },
        { preserveSelectionOnReplace: true },
      ),
      await runStepResultTrace('pop-step', 'pop dispatches POP_STEP.', { type: 'pop' }),
      await runStepResultTrace('stay-no-op', 'stay dispatches nothing and does not hide.', { type: 'stay' }),
      await runStepResultTrace(
        'done-hide-error-still-dispatches-reset',
        'done dispatches RESET before hide; hide error propagates to caller after dispatch.',
        { type: 'done' },
        {},
        true,
      ),
    ]
  }

  // ---------------------------------------------------------------------------
  // Late-result models (derived from Palette.tsx effect guards; reducer is real)
  // ---------------------------------------------------------------------------

  type TraceEvent = Record<string, unknown>
  type TraceExpected = {
    outcome: string
    actions: ReturnType<typeof describeAction>[]
    state: ReturnType<typeof serializeState>
    providerCommandIds?: string[]
    [key: string]: unknown
  }
  type LateEventRecord = { event: TraceEvent; expected: TraceExpected }

  function stepDescriptorWithLoad(step: { id: string; label?: string; loadable?: boolean }): Step {
    return makeStep(step.id, step.label ?? step.id, step.loadable ? { load: async () => [] } : {})
  }

  function runStepLateScenario(id: string, description: string, script: TraceEvent[]) {
    let state = initialState(config)
    let stepLoadSeq = 1 // initial mount effect ran with no step: seq = ++stepLoadSeq
    let cleanupActive = false
    let currentStep: Step | null = null
    const requests = new Map<string, { seq: number; step: Step }>()
    let actionLog: PaletteAction[] = []
    const events: LateEventRecord[] = []

    const dispatch = (action: PaletteAction) => {
      actionLog.push(action)
      state = reducer(state, action)
    }
    const stepLoadEffect = (newStep: Step | null, requestLabel?: string) => {
      // Previous effect cleanup exists only when previous step had a load().
      if (cleanupActive) stepLoadSeq++
      cleanupActive = false
      const seq = ++stepLoadSeq
      if (!newStep?.load) return
      dispatch({ type: 'SET_LOADING', loading: true })
      cleanupActive = true
      if (requestLabel) requests.set(requestLabel, { seq, step: newStep })
    }
    const applyStepTransition = (newStep: Step | null, requestLabel?: string) => {
      currentStepRef = newStep
      stepLoadEffect(newStep, requestLabel)
    }
    let currentStepRef: Step | null = null

    for (const event of script) {
      actionLog = []
      let outcome = 'ok'
      const extra: Record<string, unknown> = {}
      switch (event.type) {
        case 'pushStep': {
          const step = stepDescriptorWithLoad(event.step as { id: string; loadable?: boolean })
          dispatch({ type: 'PUSH_STEP', step })
          applyStepTransition(step, event.request as string | undefined)
          outcome = event.request ? 'request-started' : 'step-pushed'
          break
        }
        case 'popStep': {
          dispatch({ type: 'POP_STEP' })
          const newStep = state.stepStack[state.stepStack.length - 1] ?? null
          applyStepTransition(newStep, event.request as string | undefined)
          outcome = 'popped'
          break
        }
        case 'replaceStep': {
          const step = stepDescriptorWithLoad(event.step as { id: string; loadable?: boolean })
          dispatch({
            type: 'REPLACE_STEP',
            step,
            preserveSelection: event.preserveSelection === true,
          })
          applyStepTransition(step, event.request as string | undefined)
          outcome = event.request ? 'request-started' : 'step-replaced'
          break
        }
        case 'setSelection': {
          dispatch({ type: 'SET_SELECTION', index: event.index as number })
          outcome = 'selection-set'
          break
        }
        case 'setItems': {
          dispatch({
            type: 'SET_ITEMS',
            stepId: event.stepId as string,
            items: (event.items as PaletteItem[]).map(it => makeItem(it.id, it.label, it)),
            preserveSelection: event.preserveSelection === true,
          })
          outcome = 'items-set'
          break
        }
        case 'reloadStep': {
          if (!currentStepRef?.load || !event.request) {
            outcome = 'no-loadable-current-step'
            break
          }
          const seq = ++stepLoadSeq
          dispatch({ type: 'SET_LOADING', loading: true })
          requests.set(event.request as string, { seq, step: currentStepRef })
          outcome = 'request-started'
          break
        }
        case 'resolveStep': {
          const req = requests.get(event.request as string)
          if (req && req.seq === stepLoadSeq && currentStepRef === req.step) {
            dispatch({
              type: 'SET_ITEMS',
              stepId: req.step.id,
              items: (event.items as PaletteItem[]).map(it => makeItem(it.id, it.label, it)),
              preserveSelection: true,
            })
            outcome = 'accepted'
          } else {
            outcome = 'ignored-stale'
          }
          requests.delete(event.request as string)
          break
        }
        case 'rejectStep': {
          const req = requests.get(event.request as string)
          if (req && req.seq === stepLoadSeq && currentStepRef === req.step) {
            dispatch({ type: 'SET_ERROR', error: String(event.error) })
            outcome = 'accepted'
          } else {
            outcome = 'ignored-stale'
          }
          requests.delete(event.request as string)
          break
        }
        case 'reset': {
          dispatch({ type: 'RESET' })
          const prevStep = currentStepRef
          const newStep = null
          if (prevStep !== newStep) applyStepTransition(newStep)
          outcome = 'reset'
          break
        }
        default:
          throw new Error(`Unknown step late event ${String(event.type)}`)
      }
      events.push({
        event,
        expected: {
          outcome,
          ...extra,
          actions: actionLog.map(describeAction),
          state: serializeState(state),
        },
      })
    }
    return { id, description, source: 'src/components/Palette.tsx:455-481,683-699', events }
  }

  function runFindLateScenario(id: string, description: string, script: TraceEvent[]) {
    let state = initialState(config)
    let findToken = 0
    let cleanupActive = false
    let timer: { token: number; requestId: string } | null = null
    let lastDeps = { findMode: false, findQuery: '' }
    const requests = new Map<string, { token: number; query: string }>()
    const firedTokens = new Map<string, { token: number; requestId: string }>()
    let actionLog: PaletteAction[] = []
    const events: LateEventRecord[] = []
    const dispatch = (action: PaletteAction) => {
      actionLog.push(action)
      state = reducer(state, action)
    }
    const runFindEffect = () => {
      const at = parseAtQuery(state.query, false)
      const newDeps = { findMode: at.findMode, findQuery: at.findQuery }
      if (newDeps.findMode === lastDeps.findMode && newDeps.findQuery === lastDeps.findQuery) return
      // cleanup previous effect (only returned when findMode && findQuery.trim() was non-empty)
      if (cleanupActive) {
        timer = null
        findToken++
        dispatch({ type: 'SET_LOADING', loading: false })
        cleanupActive = false
      }
      lastDeps = newDeps
      if (!at.findMode) return
      const token = ++findToken
      if (!at.findQuery.trim()) {
        dispatch({ type: 'SET_ITEMS', stepId: '__global__', items: [], preserveSelection: false })
        cleanupActive = false
        return
      }
      dispatch({ type: 'SET_LOADING', loading: true })
      cleanupActive = true
      timer = { token, requestId: '' }
    }
    for (const event of script) {
      actionLog = []
      let outcome = 'ok'
      switch (event.type) {
        case 'typeQuery': {
          dispatch({ type: 'SET_QUERY', query: event.query as string })
          runFindEffect()
          outcome = 'query-typed'
          break
        }
        case 'findTimerFires': {
          if (!timer) {
            outcome = 'no-pending-timer'
            break
          }
          const fired = { token: timer.token, requestId: event.request as string }
          timer = null
          firedTokens.set(event.request as string, fired)
          requests.set(event.request as string, {
            token: fired.token,
            query: parseAtQuery(state.query, false).findQuery,
          })
          outcome = 'request-started'
          break
        }
        case 'resolveFind': {
          const req = requests.get(event.request as string)
          if (req && req.token === findToken) {
            dispatch({
              type: 'SET_ITEMS',
              stepId: '__global__',
              items: (event.items as PaletteItem[]).map(it => makeItem(it.id, it.label, it)),
              preserveSelection: false,
            })
            outcome = 'accepted'
          } else {
            outcome = 'ignored-stale'
          }
          requests.delete(event.request as string)
          firedTokens.delete(event.request as string)
          break
        }
        case 'rejectFind': {
          const req = requests.get(event.request as string)
          if (req && req.token === findToken) {
            dispatch({ type: 'SET_ERROR', error: String(event.error) })
            outcome = 'accepted'
          } else {
            outcome = 'ignored-stale'
          }
          requests.delete(event.request as string)
          firedTokens.delete(event.request as string)
          break
        }
        default:
          throw new Error(`Unknown find late event ${String(event.type)}`)
      }
      events.push({
        event,
        expected: {
          outcome,
          actions: actionLog.map(describeAction),
          state: serializeState(state),
        },
      })
    }
    return { id, description, source: 'src/components/Palette.tsx:384-410', events }
  }

  function runFolderLateScenario(id: string, description: string, script: TraceEvent[]) {
    let state = initialState(config)
    let lastFolderMode = false
    let cleanup: { token: number } | null = null
    const folderLoad = { token: 0, loaded: false, loading: false }
    let autoRequestCounter = 0
    const requests = new Map<string, { token: number }>()
    let actionLog: PaletteAction[] = []
    const events: LateEventRecord[] = []
    const dispatch = (action: PaletteAction) => {
      actionLog.push(action)
      state = reducer(state, action)
    }
    const runFolderEffect = () => {
      const at = parseAtQuery(state.query, false)
      if (at.folderMode === lastFolderMode) return
      if (cleanup) {
        if (folderLoad.token === cleanup.token) {
          folderLoad.token++
          folderLoad.loading = false
          dispatch({ type: 'SET_LOADING', loading: false })
        }
        cleanup = null
      }
      lastFolderMode = at.folderMode
      if (!at.folderMode) return
      if (folderLoad.loaded || folderLoad.loading) return
      folderLoad.loading = true
      const token = ++folderLoad.token
      dispatch({ type: 'SET_LOADING', loading: true })
      cleanup = { token }
      const label = `folder-load-${++autoRequestCounter}`
      requests.set(label, { token })
      // Expose auto-started request label in the expected slice for this event.
      lastStartedRequest = label
    }
    let lastStartedRequest: string | null = null
    for (const event of script) {
      actionLog = []
      lastStartedRequest = null
      let outcome = 'ok'
      switch (event.type) {
        case 'typeQuery': {
          dispatch({ type: 'SET_QUERY', query: event.query as string })
          runFolderEffect()
          outcome = lastStartedRequest ? 'request-started' : 'query-typed'
          break
        }
        case 'focusRefocus': {
          folderLoad.token = folderLoad.token + 1
          folderLoad.loaded = false
          folderLoad.loading = false
          dispatch({ type: 'SET_ITEMS', stepId: '__folder__', items: [], preserveSelection: false })
          dispatch({ type: 'SET_LOADING', loading: false })
          outcome = 'folder-cache-cleared'
          break
        }
        case 'resolveFolder': {
          const req = requests.get(event.request as string)
          if (req && req.token === folderLoad.token) {
            folderLoad.loaded = true
            folderLoad.loading = false
            dispatch({
              type: 'SET_ITEMS',
              stepId: '__folder__',
              items: (event.items as PaletteItem[]).map(it => makeItem(it.id, it.label, it)),
              preserveSelection: false,
            })
            outcome = 'accepted'
          } else {
            outcome = 'ignored-stale'
          }
          requests.delete(event.request as string)
          break
        }
        case 'rejectFolder': {
          const req = requests.get(event.request as string)
          if (req && req.token === folderLoad.token) {
            folderLoad.loading = false
            dispatch({ type: 'SET_ERROR', error: String(event.error) })
            outcome = 'accepted'
          } else {
            outcome = 'ignored-stale'
          }
          requests.delete(event.request as string)
          break
        }
        default:
          throw new Error(`Unknown folder late event ${String(event.type)}`)
      }
      events.push({
        event,
        expected: {
          outcome,
          ...(lastStartedRequest ? { startedRequest: lastStartedRequest } : {}),
          actions: actionLog.map(describeAction),
          state: serializeState(state),
        },
      })
    }
    return { id, description, source: 'src/components/Palette.tsx:349-380,1177-1192', events }
  }

  function runProviderLateScenario(id: string, description: string, script: TraceEvent[]) {
    let state = initialState(config)
    let providerRequestRef = 0
    let timer: { requestId: number; query: string } | null = null
    let providerCommands: Command[] = []
    const requests = new Map<string, { requestId: number; query: string }>()
    let actionLog: PaletteAction[] = []
    const events: LateEventRecord[] = []
    const dispatch = (action: PaletteAction) => {
      actionLog.push(action)
      state = reducer(state, action)
    }
    const runProviderEffect = () => {
      timer = null
      const requestId = ++providerRequestRef
      const at = parseAtQuery(state.query, !!state.stepStack.length)
      if (state.stepStack.length > 0 || at.atRaw !== null || !state.query.trim()) {
        providerCommands = []
        return
      }
      timer = { requestId, query: state.query }
    }
    let providerTimerLabel = ''
    for (const event of script) {
      actionLog = []
      let outcome = 'ok'
      switch (event.type) {
        case 'typeQuery': {
          dispatch({ type: 'SET_QUERY', query: event.query as string })
          runProviderEffect()
          outcome = 'query-typed'
          break
        }
        case 'pushStep': {
          const step = stepDescriptorWithLoad(event.step as { id: string; loadable?: boolean })
          dispatch({ type: 'PUSH_STEP', step })
          runProviderEffect()
          outcome = 'step-pushed'
          break
        }
        case 'providerTimerFires': {
          if (!timer) {
            outcome = 'no-pending-timer'
            break
          }
          const label = event.request as string
          requests.set(label, { ...timer })
          providerTimerLabel = label
          timer = null
          outcome = 'request-started'
          break
        }
        case 'resolveProvider': {
          const req = requests.get(event.request as string)
          if (req && req.requestId === providerRequestRef) {
            providerCommands = event.commands as Command[]
            outcome = 'accepted'
          } else {
            outcome = 'ignored-stale'
          }
          requests.delete(event.request as string)
          break
        }
        case 'rejectProvider': {
          const req = requests.get(event.request as string)
          // The effect catches and console.errors only; no reducer dispatch or provider clear.
          outcome = req && req.requestId === providerRequestRef ? 'current-error-ignored' : 'ignored-stale-error'
          requests.delete(event.request as string)
          break
        }
        default:
          throw new Error(`Unknown provider late event ${String(event.type)}`)
      }
      events.push({
        event,
        expected: {
          outcome,
          actions: actionLog.map(describeAction),
          state: serializeState(state),
          providerCommandIds: providerCommands.map(cmd => cmd.id),
        },
      })
    }
    return { id, description, source: 'src/components/Palette.tsx:412-433', events }
  }

  const lateResultScenarios = [
    runStepLateScenario(
      'step-load-late-response-after-pop-ignored',
      'Push loadable step starts request; popping immediately invalidates it; late response is ignored and does not overwrite root state.',
      [
        { type: 'setItems', stepId: '__root__', items: [item('r0'), item('r1')], preserveSelection: false },
        { type: 'pushStep', step: { id: 'notes', loadable: true }, request: 'notes-1' },
        { type: 'popStep' },
        { type: 'resolveStep', request: 'notes-1', items: [item('late-note')] },
      ],
    ),
    runStepLateScenario(
      'step-replace-same-id-invalidates-old-and-preserves-selection',
      'Same-id replace keeps query/selection (caller opts preserveSelectionOnReplace), starts new load, stale old response ignored, new response applied with preserveSelection.',
      [
        { type: 'pushStep', step: { id: 'notes', loadable: true }, request: 'notes-1' },
        { type: 'resolveStep', request: 'notes-1', items: [item('n0'), item('n1'), item('n2'), item('n3')] },
        { type: 'setSelection', index: 2 },
        { type: 'replaceStep', step: { id: 'notes', loadable: true }, preserveSelection: true, request: 'notes-2' },
        { type: 'resolveStep', request: 'notes-1', items: [item('stale-old')] },
        { type: 'resolveStep', request: 'notes-2', items: [item('n0'), item('n1'), item('n2-new')] },
      ],
    ),
    runStepLateScenario(
      'step-replace-stale-error-ignored',
      'A stale step request rejection after replacement is ignored (no error); replacement request failure applies SET_ERROR and clears loading.',
      [
        { type: 'pushStep', step: { id: 'tools', loadable: true }, request: 'tools-1' },
        { type: 'replaceStep', step: { id: 'tools', loadable: true }, preserveSelection: true, request: 'tools-2' },
        { type: 'rejectStep', request: 'tools-1', error: 'stale failure' },
        { type: 'rejectStep', request: 'tools-2', error: 'current failure' },
      ],
    ),
    runStepLateScenario(
      'step-reload-older-response-ignored-after-newer',
      'Two reloadStep invocations share stepLoadSeq; newest request wins even if older resolves first or late.',
      [
        { type: 'pushStep', step: { id: 'notes', loadable: true }, request: 'notes-1' },
        { type: 'resolveStep', request: 'notes-1', items: [item('n0'), item('n1')] },
        { type: 'setSelection', index: 1 },
        { type: 'reloadStep', request: 'reload-old' },
        { type: 'reloadStep', request: 'reload-new' },
        { type: 'resolveStep', request: 'reload-old', items: [item('old')] },
        { type: 'resolveStep', request: 'reload-new', items: [item('new-0'), item('new-1')] },
      ],
    ),
    runStepLateScenario(
      'step-pop-back-to-loadable-step-restarts-load-and-ignores-old',
      'Popping from child to loadable parent re-runs parent load effect (new request); old parent request token stale; child request stale too.',
      [
        { type: 'pushStep', step: { id: 'parent', loadable: true }, request: 'parent-1' },
        { type: 'resolveStep', request: 'parent-1', items: [item('p0')] },
        { type: 'pushStep', step: { id: 'child', loadable: true }, request: 'child-1' },
        { type: 'popStep', request: 'parent-2' },
        { type: 'resolveStep', request: 'parent-1', items: [item('stale-parent')] },
        { type: 'resolveStep', request: 'child-1', items: [item('stale-child')] },
        { type: 'resolveStep', request: 'parent-2', items: [item('p0-fresh')] },
      ],
    ),
    runFindLateScenario(
      'find-late-result-ignored-after-query-change',
      '@find debounce request per query; newer query invalidates older token and loading resets/re-sets; newer result wins and older late result is ignored.',
      [
        { type: 'typeQuery', query: '@find al' },
        { type: 'findTimerFires', request: 'find-1' },
        { type: 'typeQuery', query: '@find alp' },
        { type: 'findTimerFires', request: 'find-2' },
        { type: 'resolveFind', request: 'find-2', items: [item('file:p2')] },
        { type: 'resolveFind', request: 'find-1', items: [item('file:p1-stale')] },
      ],
    ),
    runFindLateScenario(
      'find-clear-query-invalidates-inflight-and-empties-global-cache',
      'Clearing @find rest invalidates in-flight token, clears loading, then new effect stores empty __global__ items; late response ignored.',
      [
        { type: 'typeQuery', query: '@find al' },
        { type: 'findTimerFires', request: 'find-1' },
        { type: 'typeQuery', query: '@find ' },
        { type: 'resolveFind', request: 'find-1', items: [item('file:late')] },
      ],
    ),
    runFindLateScenario(
      'find-debounce-cancel-and-leave-mode',
      'Typing again before debounce fires cancels the old timer so no old request starts; leaving @find while request in flight invalidates it and ignores late resolve.',
      [
        { type: 'typeQuery', query: '@find a' },
        { type: 'typeQuery', query: '@find ab' },
        { type: 'findTimerFires', request: 'find-new' },
        { type: 'typeQuery', query: '@web hello' },
        { type: 'resolveFind', request: 'find-new', items: [item('file:late')] },
      ],
    ),
    runFolderLateScenario(
      'folder-late-result-after-leave-ignored-and-reentry-cached',
      '@search load starts once per show; leaving invalidates in-flight load; late response ignored. Returning while loaded reuses cached folder items without reload until focus refocus clears cache.',
      [
        { type: 'typeQuery', query: '@search vol' },
        { type: 'typeQuery', query: 'plain-root' },
        { type: 'resolveFolder', request: 'folder-load-1', items: [item('file:stale')] },
        { type: 'typeQuery', query: '@search vo' },
        { type: 'resolveFolder', request: 'folder-load-2', items: [item('file:vol1'), item('file:vol2')] },
        { type: 'typeQuery', query: 'plain-root' },
        { type: 'typeQuery', query: '@search again' },
      ],
    ),
    runFolderLateScenario(
      'folder-focus-clears-cache-and-invalidates-inflight',
      'Focus refocus clears __folder__ items and loading and bumps token; old in-flight response ignored; leaving/re-entering starts fresh request.',
      [
        { type: 'typeQuery', query: '@search vol' },
        { type: 'focusRefocus' },
        { type: 'resolveFolder', request: 'folder-load-1', items: [item('file:stale')] },
        { type: 'typeQuery', query: 'root-again' },
        { type: 'typeQuery', query: '@search fresh' },
        { type: 'resolveFolder', request: 'folder-load-2', items: [item('file:fresh')] },
      ],
    ),
    runFolderLateScenario(
      'folder-late-error-ignored-after-leave',
      'Late @search rejection after leaving folder mode is ignored; no error state is set.',
      [
        { type: 'typeQuery', query: '@search vol' },
        { type: 'typeQuery', query: 'plain' },
        { type: 'rejectFolder', request: 'folder-load-1', error: 'folder stale failure' },
      ],
    ),
    runProviderLateScenario(
      'provider-out-of-order-results-ignored',
      'Provider search request ids increase per query/effect; newest result wins; older late result ignored. Previous provider results are not cleared when typing an ordinary new query.',
      [
        { type: 'typeQuery', query: 'a' },
        { type: 'providerTimerFires', request: 'provider-1' },
        { type: 'typeQuery', query: 'ab' },
        { type: 'providerTimerFires', request: 'provider-2' },
        { type: 'resolveProvider', request: 'provider-2', commands: [makeCommand('provider-2', 'Provider Two')] },
        { type: 'resolveProvider', request: 'provider-1', commands: [makeCommand('provider-1', 'Provider One')] },
      ],
    ),
    runProviderLateScenario(
      'provider-retained-during-debounce-cleared-by-step-and-at-mode',
      'Provider commands stay visible while debouncing a new query; entering a step (or @mode) clears them immediately and invalidates in-flight results.',
      [
        { type: 'typeQuery', query: 'a' },
        { type: 'providerTimerFires', request: 'provider-1' },
        { type: 'resolveProvider', request: 'provider-1', commands: [makeCommand('provider-a', 'Provider A')] },
        { type: 'typeQuery', query: 'ab' },
        { type: 'providerTimerFires', request: 'provider-2' },
        { type: 'typeQuery', query: '@web hello' },
        { type: 'resolveProvider', request: 'provider-2', commands: [makeCommand('provider-late', 'Late')] },
      ],
    ),
    runProviderLateScenario(
      'provider-step-entry-clears-and-invalidates',
      'Pushing a step clears provider commands and invalidates in-flight provider result; late result is ignored.',
      [
        { type: 'typeQuery', query: 'a' },
        { type: 'providerTimerFires', request: 'provider-1' },
        { type: 'pushStep', step: { id: 'tools' } },
        { type: 'resolveProvider', request: 'provider-1', commands: [makeCommand('provider-late', 'Late')] },
      ],
    ),
    runProviderLateScenario(
      'provider-latest-rejection-keeps-previous-results-and-no-error',
      'Provider rejection is console.error only: no reducer action/error and existing provider results remain.',
      [
        { type: 'typeQuery', query: 'a' },
        { type: 'providerTimerFires', request: 'provider-1' },
        { type: 'resolveProvider', request: 'provider-1', commands: [makeCommand('provider-a', 'Provider A')] },
        { type: 'typeQuery', query: 'ab' },
        { type: 'providerTimerFires', request: 'provider-2' },
        { type: 'rejectProvider', request: 'provider-2', error: 'provider failed' },
      ],
    ),
  ]

  const stepResultTraces = await buildStepResultTraces()

  return {
    meta: {
      ...meta('navigation', NAVIGATION_SOURCE_FILES),
      lateResultModelNote:
        'Reducer traces and clamp outputs are produced by the real TypeScript reducer/helpers. lateResultScenarios replay Palette.tsx effect guards + paletteReducer; they are a deterministic model of the effect control flow, not a mounted React component test.',
    },
    reducerTraces,
    clampCases,
    selectionClampTrace,
    stepResultTraces,
    lateResultScenarios,
  }
}

// ---------------------------------------------------------------------------
// Test: generate both fixture files and assert key invariants.
// ---------------------------------------------------------------------------

describe('golden fixture generation', () => {
  it('generates deterministic ranking and navigation fixtures from synthetic data', async () => {
    vi.useFakeTimers()
    vi.setSystemTime(NOW)
    const storage = createMemoryStorage()
    vi.stubGlobal('localStorage', storage)

    // Seed frecency before first frecencyBonus call so the module cache loads it.
    const now = Date.parse(FIXTURE_NOW_ISO)
    const dayMs = 24 * 60 * 60 * 1000
    const seed = {
      'freq-recent': { visitCount: 1, lastVisitedAt: now },
      'freq-frequent': { visitCount: 200, lastVisitedAt: now - 60 * dayMs },
      'freq-none': {},
      'legacy-entry': { weight: 4.2, last: now - 30 * dayMs },
      'very-frequent': { visitCount: 500, lastVisitedAt: now - 1000 * dayMs },
      'cap-over-25': { visitCount: 100000, lastVisitedAt: now },
      'invalid-entry': { visitCount: 'x', lastVisitedAt: now },
    }
    storage.setItem('commandeer:frecency', JSON.stringify(seed))

    const ranking = buildRankingFixture()

    // Exercise recordUse debounce + persistence after rankings used the seeded cache.
    recordUse('recorded-once')
    recordUse('recorded-once')
    vi.advanceTimersByTime(50)
    const persisted = JSON.parse(storage.getItem('commandeer:frecency') ?? '{}')
    ranking.frecency.recordUseSequence = {
      sequence: ['recordUse("recorded-once")', 'recordUse("recorded-once")', 'advanceTimersByTime(50)'],
      expectedStoredEntry: persisted['recorded-once'],
      expectedStoredKeysSorted: Object.keys(persisted).sort(),
    }

    // Build navigation fixture in a dedicated builder to keep this file readable.
    const navigation = await buildNavigationFixture()

    const rankingPath = path.join(FIXTURE_DIR, 'ranking.golden.json')
    const navigationPath = path.join(FIXTURE_DIR, 'navigation.golden.json')
    const prettierConfig = await resolveConfig(rankingPath)
    const writeJson = async (filePath: string, value: unknown) => {
      const formatted = await format(`${JSON.stringify(value)}\n`, {
        ...prettierConfig,
        filepath: filePath,
      })
      writeFileSync(filePath, formatted, 'utf8')
    }
    await writeJson(rankingPath, ranking)
    await writeJson(navigationPath, navigation)

    expect(ranking.meta.referenceCommit).toBe(REFERENCE_COMMIT)
    expect(navigation.meta.referenceCommit).toBe(REFERENCE_COMMIT)
    expect(ranking.frecency.recordUseSequence).not.toBeNull()
    expect(ranking.fuzzyCases.length).toBeGreaterThan(0)
    expect(navigation.lateResultScenarios.length).toBeGreaterThan(0)

    vi.unstubAllGlobals()
    vi.useRealTimers()
  })
})
