import { useEffect, useRef, useState } from 'react'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { scriptsToCommands, webSearchCommand } from './commands'
import { settingsCommand } from './commands/settings'
import { startTiming, finishTiming } from './lib/performance'
import { createProviderLoader } from './providers'
import { killProcessCommand } from './providers/processes'
import { appEvents, type RefreshSource } from './lib/appEvents'
import { applyThemeByName } from './lib/themes'
import { applyStyle } from './lib/styles'
import {
  listScripts,
  watchCommandSources,
  onCommandSourcesChanged,
  onCommandDeepLink,
  onCommandHotkey,
  readConfig,
  setGameMode,
  setWindowTransparency,
  type ScriptInfo,
} from './lib/tauri'
import type { AppConfig, Command } from './types'
import Palette, { type InlineScript } from './components/Palette'

// Fallback used only until the real config (with a platform-appropriate
// scripts_dir) is loaded from the backend.
const EMPTY_CONFIG: AppConfig = { scripts_dir: '' }
const GAME_MODE_KEY = 'commandeer:gamemode'
const CLAUDE_USAGE_KEY = 'commandeer:claude-usage-visible'
const CODEX_USAGE_KEY = 'commandeer:codex-usage-visible'
const ANTIGRAVITY_USAGE_KEY = 'commandeer:antigravity-usage-visible'
const WEB_SEARCH_KEY = 'commandeer:web-search-visible'
const SYSTEM_STATS_KEY = 'commandeer:system-stats-visible'
const SCRIPTS_CACHE_KEY = 'commandeer:scripts'

// Read directly from localStorage (not React state) so refresh() always sees
// the current value without stale-closure issues. Defaults to visible.
const isWebSearchVisible = () => localStorage.getItem(WEB_SEARCH_KEY) !== 'false'

function loadCachedScripts(): ScriptInfo[] {
  try {
    const raw = localStorage.getItem(SCRIPTS_CACHE_KEY)
    return raw ? (JSON.parse(raw) as ScriptInfo[]) : []
  } catch {
    return []
  }
}

export default function App() {
  const [config, setConfig] = useState<AppConfig>(EMPTY_CONFIG)
  // Single mutable config object shared with settings steps: they update it
  // in place (Object.assign) so writes stay visible without re-creating commands.
  const configRef = useRef<AppConfig>({ ...EMPTY_CONFIG })
  const [commands, setCommands] = useState<Command[]>(() => [
    ...scriptsToCommands(loadCachedScripts()),
    ...(isWebSearchVisible() ? [webSearchCommand] : []),
    killProcessCommand,
    settingsCommand(configRef.current),
  ])
  const [gameModeEnabled, setGameModeEnabled] = useState(() => localStorage.getItem(GAME_MODE_KEY) === 'true')
  const [claudeUsageVisible, setClaudeUsageVisible] = useState(() => localStorage.getItem(CLAUDE_USAGE_KEY) === 'true')
  const [codexUsageVisible, setCodexUsageVisible] = useState(() => localStorage.getItem(CODEX_USAGE_KEY) === 'true')
  const [antigravityUsageVisible, setAntigravityUsageVisible] = useState(
    () => localStorage.getItem(ANTIGRAVITY_USAGE_KEY) === 'true',
  )
  const [systemStatsVisible, setSystemStatsVisible] = useState(() => localStorage.getItem(SYSTEM_STATS_KEY) !== 'false')
  // Palette scale factor (CSS zoom). Seeded from config once it loads; 1.0 =
  // default size. Held in React state so the scale slider updates the palette live.
  const [paletteScale, setPaletteScale] = useState(1)
  // Inline scripts (@vicinae.mode inline + refreshTime) the palette polls for
  // live stdout. Computed from the loaded scripts in refresh().
  const [inlineScripts, setInlineScripts] = useState<InlineScript[]>([])
  const resetRef = useRef<(() => void) | null>(null)
  // Palette registers separate handlers for trusted per-command shortcuts and
  // untrusted external URI navigation.
  const commandHotkeyRef = useRef<((commandId: string) => void) | null>(null)
  const commandDeepLinkRef = useRef<((commandId: string) => void) | null>(null)
  const [loadProviders] = useState(() => createProviderLoader())
  const pending = useRef(new Set<RefreshSource>())
  const inFlight = useRef<Promise<void> | null>(null)
  const published = useRef<{
    scripts: Command[]
    serialized: string
    providers: Command[]
    web: boolean
  }>()
  const lastReconcile = useRef(0)
  const watching = useRef(false)

  // Keep requests serialized. A late event invalidates the in-flight snapshot;
  // carry its requested sources forward so an unrelated update never gets lost.
  function refresh(...sources: RefreshSource[]): Promise<void> {
    for (const source of sources) pending.current.add(source)
    if (inFlight.current) return inFlight.current

    const drain = async () => {
      const started = startTiming()
      try {
        while (pending.current.size) {
          const requested = pending.current
          pending.current = new Set()
          const previous = published.current
          const full = !previous || requested.has('all')
          const config = { ...configRef.current, search_paths: configRef.current.search_paths?.slice() }
          const web = isWebSearchVisible()
          try {
            if (full || requested.has('scripts')) {
              watching.current = await watchCommandSources().catch(() => false)
            }
            const [records, providers] = await Promise.all([
              full || requested.has('scripts')
                ? listScripts(config.scripts_dir).catch(err => {
                    // Wait for providers even on failure: never overlap loader runs.
                    watching.current = false
                    console.error(err)
                    return undefined
                  })
                : undefined,
              loadProviders(config, requested),
            ])
            if (pending.current.size) {
              for (const id of requested) pending.current.add(id)
              continue
            }

            if (!records && !previous) continue
            if (full) lastReconcile.current = Date.now()
            let scripts = previous?.scripts ?? []
            let serialized = previous?.serialized ?? ''
            if (records) {
              const next = JSON.stringify(records)
              if (next !== serialized) {
                serialized = next
                scripts = scriptsToCommands(records)
                try {
                  localStorage.setItem(SCRIPTS_CACHE_KEY, serialized)
                } catch (err) {
                  console.error(err)
                }
                setInlineScripts(
                  records
                    .filter(s => !s.is_folder && s.metadata?.mode === 'inline' && s.metadata.refresh_seconds != null)
                    .map(s => ({ path: s.path, refreshSeconds: s.metadata!.refresh_seconds! })),
                )
              }
            }
            if (previous && previous.scripts === scripts && previous.providers === providers && previous.web === web)
              continue
            published.current = { scripts, serialized, providers, web }
            setCommands([
              ...scripts,
              ...(web ? [webSearchCommand] : []),
              ...providers,
              settingsCommand(configRef.current),
            ])
          } catch (err) {
            watching.current = false
            console.error(err)
          }
        }
      } finally {
        inFlight.current = null
        finishTiming('refresh', started)
      }
    }
    inFlight.current = Promise.resolve().then(drain)
    return inFlight.current
  }

  useEffect(() => {
    let disposed = false
    let unlisten: (() => void) | undefined
    let unlistenHotkey: (() => void) | undefined
    let unlistenDeepLink: (() => void) | undefined
    let unlistenSources: (() => void) | undefined
    const dirty = new Set<RefreshSource>()
    let focused = false
    let focusChanged = false
    let timer: number | undefined
    const flush = (...extra: RefreshSource[]) => {
      window.clearTimeout(timer)
      const sources = [...dirty, ...extra]
      dirty.clear()
      void refresh(...sources)
    }
    let removeDismissListeners: (() => void) | undefined

    ;(async () => {
      try {
        const cfg = await readConfig()
        if (disposed) return
        // Merge into the shared mutable object so settings steps and the
        // Palette always see the same, current config.
        Object.assign(configRef.current, cfg)
        setConfig(configRef.current)
        // Apply theme first, then the UI style so structural/material variables
        // win. Onix owns its neutral glass palette but keeps the theme accent.
        applyThemeByName(cfg.theme)
          .then(() => applyStyle(cfg.ui_style))
          .catch(console.error)
        if (cfg.transparency !== undefined) {
          setWindowTransparency(cfg.transparency).catch(console.error)
        }
        if (cfg.palette_scale !== undefined) {
          setPaletteScale(cfg.palette_scale)
        }
      } catch (err) {
        console.error(err)
      }

      if (disposed) return
      try {
        unlistenSources = await onCommandSourcesChanged(source => {
          if (disposed) return
          dirty.add(source)
          if (focused) {
            window.clearTimeout(timer)
            timer = window.setTimeout(flush, 200)
          }
        })
      } catch (err) {
        console.error(err)
      }
      if (disposed) {
        unlistenSources?.()
        return
      }

      await refresh('all')
      if (disposed) return
      setGameMode(gameModeEnabled).catch(console.error)

      unlistenHotkey = await onCommandHotkey(id => commandHotkeyRef.current?.(id))
      if (disposed) {
        unlistenHotkey()
        return
      }
      unlistenDeepLink = await onCommandDeepLink(id => commandDeepLinkRef.current?.(id))

      if (disposed) {
        unlistenDeepLink()
        return
      }
      const win = getCurrentWindow()
      // Palette owns Escape while one of its navigation/confirmation states is
      // active. This window-level bubble listener is only a fallback for an
      // event React did not handle; blur remains the focus-loss fallback.
      const dismiss = () => {
        resetRef.current?.()
        void win.hide()
      }
      const onEscape = (event: KeyboardEvent) => {
        if (event.key !== 'Escape' || event.defaultPrevented) return
        event.preventDefault()
        dismiss()
      }
      window.addEventListener('keydown', onEscape)
      window.addEventListener('blur', dismiss)
      removeDismissListeners = () => {
        window.removeEventListener('keydown', onEscape)
        window.removeEventListener('blur', dismiss)
      }

      unlisten = await win.onFocusChanged(({ payload }) => {
        focusChanged = true
        focused = payload
        if (focused) {
          // Monitor capabilities and app running flags have their own caches.
          // Reconcile occasionally for missed events and newly created profiles.
          if (!unlistenSources || !watching.current || Date.now() - lastReconcile.current >= 60_000) flush('all')
          else flush('apps', 'monitor-input')
          // Re-assert the saved transparency every time the launcher is shown.
          // The window is reused across hide/show, but layered-window alpha can
          // be dropped by the OS (and a value set while hidden at startup never
          // sticks), so reapply to keep every open consistent.
          const transparency = configRef.current.transparency
          if (transparency !== undefined) {
            setWindowTransparency(transparency).catch(console.error)
          }
        } else {
          window.clearTimeout(timer)
          dismiss()
        }
      })
      if (disposed) unlisten()
      else if ((await win.isFocused().catch(() => false)) && !disposed && !focusChanged) {
        // A shortcut may have opened the window during the initial scan.
        focused = true
        if (dirty.size) flush()
      }
    })()

    return () => {
      disposed = true
      window.clearTimeout(timer)
      unlistenSources?.()
      unlisten?.()
      unlistenHotkey?.()
      unlistenDeepLink?.()
      removeDismissListeners?.()
    }
  }, []) // eslint-disable-line react-hooks/exhaustive-deps

  async function toggleGameMode() {
    const next = !gameModeEnabled
    setGameModeEnabled(next)
    localStorage.setItem(GAME_MODE_KEY, String(next))
    await setGameMode(next)
  }

  function toggleClaudeUsage() {
    const next = !claudeUsageVisible
    setClaudeUsageVisible(next)
    localStorage.setItem(CLAUDE_USAGE_KEY, String(next))
  }

  function toggleCodexUsage() {
    const next = !codexUsageVisible
    setCodexUsageVisible(next)
    localStorage.setItem(CODEX_USAGE_KEY, String(next))
  }

  function toggleAntigravityUsage() {
    const next = !antigravityUsageVisible
    setAntigravityUsageVisible(next)
    localStorage.setItem(ANTIGRAVITY_USAGE_KEY, String(next))
  }

  function toggleWebSearch() {
    localStorage.setItem(WEB_SEARCH_KEY, String(!isWebSearchVisible()))
    void refresh('web')
  }

  function toggleSystemStats() {
    const next = !systemStatsVisible
    setSystemStatsVisible(next)
    localStorage.setItem(SYSTEM_STATS_KEY, String(next))
  }

  // Keep the bridge fresh each render so settings commands see current state
  appEvents.toggleGameMode = () => {
    void toggleGameMode()
  }
  appEvents.toggleClaudeUsage = toggleClaudeUsage
  appEvents.toggleCodexUsage = toggleCodexUsage
  appEvents.toggleAntigravityUsage = toggleAntigravityUsage
  appEvents.toggleWebSearch = toggleWebSearch
  appEvents.toggleSystemStats = toggleSystemStats
  appEvents.isGameMode = () => gameModeEnabled
  appEvents.isClaudeUsageVisible = () => claudeUsageVisible
  appEvents.isCodexUsageVisible = () => codexUsageVisible
  appEvents.isAntigravityUsageVisible = () => antigravityUsageVisible
  appEvents.isWebSearchVisible = isWebSearchVisible
  appEvents.isSystemStatsVisible = () => systemStatsVisible
  appEvents.getScale = () => paletteScale
  appEvents.setScale = setPaletteScale
  appEvents.refreshCommands = (source = 'all') => {
    void refresh(source)
  }

  return (
    <Palette
      config={config}
      commands={commands}
      scale={paletteScale}
      inlineScripts={inlineScripts}
      onConfigChange={() => {}}
      resetRef={resetRef}
      commandHotkeyRef={commandHotkeyRef}
      commandDeepLinkRef={commandDeepLinkRef}
      onToggleGameMode={toggleGameMode}
      gameModeEnabled={gameModeEnabled}
      claudeUsageVisible={claudeUsageVisible}
      codexUsageVisible={codexUsageVisible}
      antigravityUsageVisible={antigravityUsageVisible}
      systemStatsVisible={systemStatsVisible}
    />
  )
}
