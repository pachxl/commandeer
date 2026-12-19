// @vitest-environment jsdom
// Run separately with npm run bench:palette. No personal data or native commands.
import { createHash } from 'node:crypto'
import { createElement } from 'react'
import { render, act } from '@testing-library/react'
import { it, expect, vi } from 'vitest'
import { fixture, queries } from './fixture'
import { searchAllProviders } from '../src/providers'
import { appEvents } from '../src/lib/appEvents'
import type { Command } from '../src/types'
import App from '../src/App'

const stub = vi.hoisted(() => ({
  focus: undefined as undefined | ((event: { payload: boolean }) => void),
  change: undefined as undefined | ((source: string) => void),
  title: 'Guide',
  watch: true,
  noteReads: 0,
  scriptReads: 0,
  bookmarkReads: 0,
  published: new Set<Command[]>(),
}))
vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => ({
    hide: async () => {},
    isFocused: async () => false,
    onFocusChanged: async fn => {
      stub.focus = fn
      return () => {}
    },
  }),
}))
vi.mock('../src/components/Palette', () => ({
  default: ({ commands }) => {
    stub.published.add(commands)
    return null
  },
}))
vi.mock('../src/lib/themes', () => ({ applyThemeByName: async () => {} }))
vi.mock('../src/lib/styles', () => ({ applyStyle: async () => {} }))
vi.mock('../src/lib/tauri', async importOriginal => ({
  ...(await importOriginal()),
  onCommandHotkey: async () => () => {},
  onCommandDeepLink: async () => () => {},
  onCommandSourcesChanged: async fn => {
    stub.change = fn
    return () => {}
  },
  watchCommandSources: async () => stub.watch,
  readConfig: async () => ({ scripts_dir: 'synthetic' }),
  setGameMode: async () => {},
  getRates: async () => ({}),
  listApps: async () => [{ name: 'App', path: 'app' }],
  runningAppPaths: async () => [],
  cachedMonitorInputs: async () => [],
  readNotes: async () => {
    stub.noteReads++
    return []
  },
  readQuicklinks: async () => [],
  listScripts: async () => {
    stub.scriptReads++
    return []
  },
  listBookmarks: async () => {
    stub.bookmarkReads++
    return Array.from({ length: 500 }, (_, i) => ({
      name: stub.title + ' ' + i,
      url: 'https://example.test/' + i,
      browser: 'Firefox',
    }))
  },
}))

it('measures warm root matching and counts focus and query work', async () => {
  const benchmark = import.meta.env.MODE === 'benchmark'
  vi.stubGlobal('localStorage', { getItem: () => null, setItem: () => {} })
  const view = render(createElement(App))
  await act(async () => {})
  expect(stub.focus).toBeDefined()
  const initial = stub.published.size
  stub.scriptReads = stub.bookmarkReads = 0
  for (let i = 0; i < 10; i++)
    await act(async () => {
      stub.focus!({ payload: true })
    })
  const focus = {
    scripts: stub.scriptReads,
    bookmarks: stub.bookmarkReads,
    commandsPublished: stub.published.size - initial,
  }
  stub.bookmarkReads = 0
  for (const q of queries) await searchAllProviders(q, { scripts_dir: 'synthetic' })
  if (!benchmark) {
    expect(focus).toEqual({ scripts: 0, bookmarks: 0, commandsPublished: 0 })
    expect(stub.bookmarkReads).toBe(0)
    // Two events for one atomic replacement, with no effective change.
    vi.useFakeTimers()
    try {
      const notify = async () => {
        stub.change!('bookmarks')
        stub.change!('bookmarks')
        await act(async () => {
          await vi.advanceTimersByTimeAsync(210)
        })
      }
      await notify()
      expect(stub.bookmarkReads).toBe(1)
      expect(stub.published.size).toBe(initial)
      stub.title = 'Updated'
      await notify()
      expect(stub.published.size).toBe(initial + 1)
      const last = [...stub.published].at(-1)!
      expect(last.some(c => c.label === 'Updated 0')).toBe(true)
      const notes = stub.noteReads
      await act(async () => {
        appEvents.refreshCommands?.('notes')
      })
      expect(stub.noteReads).toBe(notes + 1)
      expect(stub.scriptReads).toBe(0)
      expect(stub.bookmarkReads).toBe(2)
      stub.focus!({ payload: false })
      await notify()
      expect(stub.bookmarkReads).toBe(2)
      await act(async () => {
        stub.focus!({ payload: true })
      })
      expect(stub.bookmarkReads).toBe(3)
      stub.watch = false
      await act(async () => {
        await vi.advanceTimersByTimeAsync(61000)
        stub.focus!({ payload: true })
      })
      expect(stub.scriptReads).toBe(1)
      await act(async () => {
        stub.focus!({ payload: true })
      })
      expect(stub.scriptReads).toBe(2)
      expect(stub.published.size).toBe(initial + 1)
    } finally {
      vi.useRealTimers()
      view.unmount()
      vi.unstubAllGlobals()
    }
    return
  }
  process.stdout.write('WORK ' + JSON.stringify({ focus, queryBookmarkReads: stub.bookmarkReads }) + '\n')
  view.unmount()
  for (const count of [500, 2000, 5000]) {
    const run = fixture(count)
    const hash = createHash('sha256')
    for (const q of queries) hash.update(JSON.stringify(run(q).map(row => row.id)))
    const times: number[] = []
    for (let i = 0; i < 5; i++)
      for (const q of queries) {
        const start = performance.now()
        run(q)
        times.push(performance.now() - start)
      }
    times.sort((a, b) => a - b)
    process.stdout.write(
      'MATCH ' +
        JSON.stringify({ count, median: (times[49] + times[50]) / 2, p95: times[94], order: hash.digest('hex') }) +
        '\n',
    )
  }
}, 60000)
