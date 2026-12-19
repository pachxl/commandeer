// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest'
import { act, cleanup, fireEvent, render } from '@testing-library/react'
import Palette from './Palette'

vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => ({ hide: async () => {}, isFocused: async () => true, onFocusChanged: async () => () => {} }),
}))
vi.mock('../hooks/usePaletteWindowSize', () => ({
  DEFAULT_PALETTE_WIDTH: 640,
  ONIX_PALETTE_WIDTH: 640,
  usePaletteWindowSize: () => ({ sizeRef: { current: null }, containerRef: { current: null } }),
}))
vi.mock('../lib/tauri', async original => ({
  ...(await original<typeof import('../lib/tauri')>()),
  readOverrides: async () => ({}),
  setPaletteSurface: async () => {},
}))
vi.mock('../providers', () => ({ searchAllProviders: async () => [] }))

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

it('keeps the highlighted bookmark and Enter action together across a live snapshot change', async () => {
  vi.stubGlobal('localStorage', { getItem: () => null, setItem: () => {} })
  const oldAction = vi.fn(),
    newAction = vi.fn()
  const bookmark = (label: string, action: typeof oldAction) => ({
    id: 'bookmark:example',
    label,
    icon: 'bookmark',
    folderName: 'Bookmarks',
    action,
  })
  const props = {
    config: { scripts_dir: '' },
    scale: 1,
    inlineScripts: [],
    onConfigChange: vi.fn(),
    resetRef: { current: null },
    onToggleGameMode: vi.fn(),
    gameModeEnabled: false,
    claudeUsageVisible: false,
    codexUsageVisible: false,
    antigravityUsageVisible: false,
    systemStatsVisible: false,
  }
  const view = render(<Palette {...props} commands={[bookmark('Old Guide', oldAction)]} />)
  await act(async () => {})
  const input = view.container.querySelector('input')!
  fireEvent.change(input, { target: { value: 'guide' } })
  expect(view.container.querySelector('[data-selected]')?.textContent).toContain('Old Guide')
  view.rerender(<Palette {...props} commands={[bookmark('New Guide', newAction)]} />)
  expect(view.container.querySelector('[data-selected]')?.textContent).toContain('New Guide')
  await act(async () => {
    fireEvent.keyDown(input, { key: 'Enter' })
  })
  expect(oldAction).not.toHaveBeenCalled()
  expect(newAction).toHaveBeenCalledOnce()
})
