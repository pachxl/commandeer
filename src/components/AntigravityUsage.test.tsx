// @vitest-environment jsdom

import { cleanup, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import AntigravityUsage from './AntigravityUsage'

const mocks = vi.hoisted(() => ({
  antigravityUsage: vi.fn(),
}))
const storage = new Map<string, string>()
const localStorageMock = {
  getItem: (key: string) => storage.get(key) ?? null,
  setItem: (key: string, value: string) => storage.set(key, value),
  removeItem: (key: string) => storage.delete(key),
  clear: () => storage.clear(),
  key: (index: number) => [...storage.keys()][index] ?? null,
  get length() {
    return storage.size
  },
} as Storage

vi.mock('../hooks/useWindowFocused', () => ({
  useWindowFocused: () => true,
}))

vi.mock('../lib/tauri', () => ({
  antigravityUsage: mocks.antigravityUsage,
}))

describe('AntigravityUsage', () => {
  beforeEach(() => {
    storage.clear()
    vi.stubGlobal('localStorage', localStorageMock)
    mocks.antigravityUsage.mockReset()
    vi.spyOn(console, 'error').mockImplementation(() => {})
  })

  afterEach(() => {
    cleanup()
    vi.restoreAllMocks()
    vi.unstubAllGlobals()
  })

  it('renders one bar per group and window with short labels', async () => {
    mocks.antigravityUsage.mockResolvedValue({
      groups: [
        {
          name: 'Gemini Models',
          models: 'Gemini 4 Neon',
          limits: [
            { id: 'gemini-5h', window: '5h', percent_used: 4.2, resets_at: '2999-01-01T00:00:00Z' },
            { id: 'gemini-weekly', window: 'weekly', percent_used: 80, resets_at: '2999-01-01T00:00:00Z' },
          ],
        },
        {
          name: 'Claude and GPT models',
          models: 'Claude Opus 5.5',
          limits: [{ id: '3p-5h', window: '5h', percent_used: 0, resets_at: '' }],
        },
      ],
    })

    render(<AntigravityUsage />)

    await waitFor(() => expect(screen.getAllByRole('progressbar')).toHaveLength(3))
    expect(screen.getByText('Gemini · 5-hour limit')).toBeTruthy()
    expect(screen.getByText('Gemini · Weekly limit')).toBeTruthy()
    expect(screen.getByText('Claude & GPT · 5-hour limit')).toBeTruthy()
    expect(screen.getByText('80% used')).toBeTruthy()
  })

  it('keeps setup guidance visible across reopens and retries immediately', async () => {
    mocks.antigravityUsage.mockRejectedValue(
      'Antigravity is signed out. Run agy in a terminal and sign in, then reopen Commandeer.',
    )

    const { unmount } = render(<AntigravityUsage />)
    await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('signed out'))

    unmount()
    render(<AntigravityUsage />)
    expect(screen.getByRole('alert').textContent).toContain('signed out')
    await waitFor(() => expect(mocks.antigravityUsage).toHaveBeenCalledTimes(2))
  })
})
