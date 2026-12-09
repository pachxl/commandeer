import { useCallback, useEffect, useRef, useState } from 'react'
import { useWindowFocused } from '../hooks/useWindowFocused'
import { antigravityUsage, type AntigravityGroup, type AntigravityLimit } from '../lib/tauri'

const CACHE_KEY = 'commandeer:antigravity-usage'
const STATE_KEY = 'commandeer:antigravity-poll-state'
const ERROR_KEY = 'commandeer:antigravity-usage-error'
const SAVE_DEBOUNCE_MS = 50

// Each fetch spawns the agy CLI (~3 s: it boots its language server and calls
// Google's quota API), so poll sparingly. Quota windows are 5 h and 7 d; the
// reset countdowns are computed locally every second from `resets_at`.
const BASE_INTERVAL_MS = 5 * 60_000
const JITTER_MS = 15_000

let pendingCache: CachedUsage | null = null
let pendingState: PollState | null = null
let saveTimeout: ReturnType<typeof setTimeout> | null = null

interface CachedUsage {
  groups: AntigravityGroup[]
  fetchedAt: number
}

interface PollState {
  nextAllowedAt: number
}

// Errors the user fixes outside Commandeer (install agy, sign in). Retry them
// on every reopen instead of waiting out a cooldown.
function isSetupError(message: string | null): boolean {
  return !!message && message.startsWith('Antigravity')
}

/** "Gemini Models" → "Gemini", "Claude and GPT models" → "Claude & GPT". */
function groupLabel(name: string): string {
  return name
    .replace(/\s+models?$/i, '')
    .replace(/\s+and\s+/i, ' & ')
    .trim()
}

function windowLabel(window: string): string {
  if (window === '5h') return '5-hour limit'
  if (window === 'weekly') return 'Weekly limit'
  return `${window} limit`
}

// Same fixed traffic-light palette as the Claude and Codex panels.
function barColor(percent: number): string {
  if (percent >= 90) return '#f7484f'
  if (percent >= 75) return '#f5c542'
  return '#4a9eff'
}

function pad(n: number): string {
  return String(n).padStart(2, '0')
}

function formatReset(iso: string, now: number): string {
  if (!iso) return ''
  const d = new Date(iso)
  if (isNaN(d.getTime())) return ''
  const diff = d.getTime() - now
  if (diff <= 0) return 'resets now'

  if (diff < 24 * 60 * 60 * 1000) {
    const totalSeconds = Math.ceil(diff / 1000)
    const h = Math.floor(totalSeconds / 3600)
    const m = Math.floor((totalSeconds % 3600) / 60)
    const s = totalSeconds % 60
    return `resets in ${h}:${pad(m)} (${h}:${pad(m)}:${pad(s)})`
  }

  const text = d.toLocaleDateString(undefined, { weekday: 'short', month: 'short', day: 'numeric' })
  return `resets ${text.toLowerCase()}`
}

function readJson<T>(key: string): Partial<T> | null {
  try {
    const raw = localStorage.getItem(key)
    return raw ? (JSON.parse(raw) as Partial<T>) : null
  } catch {
    return null
  }
}

function loadCached(): CachedUsage | null {
  const parsed = readJson<CachedUsage>(CACHE_KEY)
  return parsed?.groups?.length && parsed.fetchedAt ? { groups: parsed.groups, fetchedAt: parsed.fetchedAt } : null
}

function loadError(): string | null {
  try {
    return localStorage.getItem(ERROR_KEY)
  } catch {
    return null
  }
}

function loadState(): PollState {
  if (isSetupError(loadError())) return { nextAllowedAt: 0 }
  const nextAllowedAt = Number(readJson<PollState>(STATE_KEY)?.nextAllowedAt)
  return { nextAllowedAt: Number.isFinite(nextAllowedAt) ? nextAllowedAt : 0 }
}

function saveError(error: string | null): void {
  try {
    if (error) localStorage.setItem(ERROR_KEY, error)
    else localStorage.removeItem(ERROR_KEY)
  } catch {
    /* ignore quota / private-mode failures */
  }
}

function flushPending(): void {
  try {
    if (pendingCache) localStorage.setItem(CACHE_KEY, JSON.stringify(pendingCache))
    if (pendingState) localStorage.setItem(STATE_KEY, JSON.stringify(pendingState))
  } catch {
    /* ignore quota / private-mode failures */
  }
  pendingCache = null
  pendingState = null
  saveTimeout = null
}

function schedulePersist(cache: CachedUsage | null, state: PollState): void {
  if (cache) pendingCache = cache
  pendingState = state
  if (saveTimeout) clearTimeout(saveTimeout)
  saveTimeout = setTimeout(flushPending, SAVE_DEBOUNCE_MS)
}

export default function AntigravityUsage() {
  const windowFocused = useWindowFocused()
  const cacheRef = useRef<CachedUsage | null>(loadCached())
  const stateRef = useRef<PollState>(loadState())
  // Coalesces concurrent refresh() calls onto one in-flight CLI run.
  const inFlightRef = useRef<Promise<void> | null>(null)

  const [cache, setCache] = useState<CachedUsage | null>(cacheRef.current)
  const [loading, setLoading] = useState(!cacheRef.current && Date.now() >= stateRef.current.nextAllowedAt)
  const [error, setError] = useState<string | null>(loadError())
  const [now, setNow] = useState<number>(Date.now())
  const groups = cache?.groups ?? null

  useEffect(() => {
    if (!windowFocused) return
    setNow(Date.now())
    const id = setInterval(() => setNow(Date.now()), 1000)
    return () => clearInterval(id)
  }, [windowFocused])

  const refresh = useCallback((): Promise<void> => {
    if (inFlightRef.current) return inFlightRef.current
    if (Date.now() < stateRef.current.nextAllowedAt) {
      setLoading(false)
      return Promise.resolve()
    }

    setLoading(true)
    const run = (async () => {
      try {
        const data = await antigravityUsage()
        if (!data.groups?.length) throw new Error('agy usage returned no quota groups')
        const next = { groups: data.groups, fetchedAt: Date.now() }
        cacheRef.current = next
        setCache(next)
        stateRef.current = { nextAllowedAt: Date.now() + BASE_INTERVAL_MS + Math.floor(Math.random() * JITTER_MS) }
        schedulePersist(next, stateRef.current)
        setError(null)
        saveError(null)
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err)
        stateRef.current = { nextAllowedAt: isSetupError(message) ? 0 : Date.now() + BASE_INTERVAL_MS }
        schedulePersist(null, stateRef.current)
        setError(message)
        saveError(message)
        console.error('antigravity usage:', err)
        // Keep showing stale cached data instead of wiping it on error.
      } finally {
        setLoading(false)
        inFlightRef.current = null
      }
    })()

    inFlightRef.current = run
    return run
  }, [])

  useEffect(() => {
    if (windowFocused) void refresh()
  }, [refresh, windowFocused])

  const hasGroups = !!groups && groups.length > 0

  return (
    <div
      data-usage-panel="antigravity"
      role="region"
      aria-label="Antigravity usage"
      style={{
        display: 'flex',
        flexDirection: 'column',
        gap: 8,
        padding: '8px 12px 10px',
        borderTop: '1px solid var(--border)',
        fontFamily: 'var(--font-ui)',
        userSelect: 'none',
      }}
    >
      <div data-usage-header style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between' }}>
        <span
          data-usage-brand
          style={{ display: 'inline-flex', alignItems: 'center', gap: 6, fontSize: 11, fontWeight: 600 }}
        >
          <span style={{ color: 'var(--text)' }}>Antigravity</span>
          <span data-usage-kind style={{ color: 'var(--text-dim)', fontWeight: 500 }}>
            Usage
          </span>
        </span>
        {loading && (
          <svg
            data-usage-spinner
            role="status"
            aria-label="Refreshing Antigravity usage"
            style={{ animation: 'spin 1s linear infinite' }}
            width="12"
            height="12"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
          >
            <path d="M21 12a9 9 0 1 1-6.219-8.56" />
          </svg>
        )}
      </div>

      {hasGroups && (
        <div data-usage-limits style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
          {groups!.flatMap(group =>
            group.limits.map(limit => (
              <LimitRow key={`${group.name}:${limit.id || limit.window}`} group={group} limit={limit} now={now} />
            )),
          )}
        </div>
      )}

      {/* Hard error with nothing cached to fall back on. */}
      {error && !hasGroups && (
        <div
          data-usage-notice
          role="alert"
          style={{ padding: '4px 0', color: '#f7768e', fontSize: 11, lineHeight: 1.4 }}
        >
          {error}
        </div>
      )}
    </div>
  )
}

function LimitRow({ group, limit, now }: { group: AntigravityGroup; limit: AntigravityLimit; now: number }) {
  const pct = Math.min(100, Math.max(0, Math.round(limit.percent_used)))
  const color = barColor(pct)
  const label = `${groupLabel(group.name)} · ${windowLabel(limit.window)}`
  const reset = formatReset(limit.resets_at, now)
  return (
    <div data-usage-limit title={group.models || undefined}>
      <div
        data-usage-limit-header
        style={{ display: 'flex', alignItems: 'baseline', justifyContent: 'space-between', marginBottom: 4 }}
      >
        <span data-usage-label style={{ fontSize: 11, color: 'var(--text)' }}>
          {label}
        </span>
        <span data-usage-metrics style={{ fontSize: 10, color: 'var(--text-dim)', fontVariantNumeric: 'tabular-nums' }}>
          <span style={{ color: pct >= 75 ? color : 'var(--text)' }}>{pct}% used</span>
          {reset && (
            <>
              <span style={{ opacity: 0.5, margin: '0 4px' }}>·</span>
              <span style={{ color: 'var(--text)', opacity: 0.9 }}>{reset}</span>
            </>
          )}
        </span>
      </div>
      <div
        data-usage-track
        role="progressbar"
        aria-label={`${label} usage`}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={pct}
        style={{ height: 4, borderRadius: 2, background: 'rgba(255,255,255,0.06)', overflow: 'hidden' }}
      >
        <div
          data-usage-fill
          style={{
            height: '100%',
            width: `${pct}%`,
            borderRadius: 2,
            background: color,
            transition: 'width 0.4s ease',
          }}
        />
      </div>
    </div>
  )
}
