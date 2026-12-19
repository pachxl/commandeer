import type { RefreshSource } from '../lib/appEvents'
import { startTiming, finishTiming } from '../lib/performance'
// Provider registry: each provider contributes static commands to the root
// list (getCommands) and/or per-query inline results (search). The script and
// settings sources still live in App.tsx's command assembly — only the newer
// feature families register here.
import type { AppConfig, Command, CommandProvider } from '../types'
import { appLauncherProvider } from './appLauncher'
import { bookmarksProvider } from './bookmarks'
import { calculatorProvider } from './calculator'
import { clipboardProvider } from './clipboard'
import { monitorInputProvider } from './monitorInput'
import { notesProvider } from './notes'
import { processesProvider } from './processes'
import { quicklinksProvider } from './quicklinks'
import { screenshotProvider } from './screenshot'
import { systemProvider } from './system'
import { toolsProvider } from './tools'
import { volumeProvider } from './volume'

export const providers: CommandProvider[] = [
  appLauncherProvider,
  systemProvider,
  volumeProvider,
  monitorInputProvider,
  clipboardProvider,
  processesProvider,
  toolsProvider,
  screenshotProvider,
  calculatorProvider,
  bookmarksProvider,
  quicklinksProvider,
  notesProvider,
]

const sorted = [...providers].sort((a, b) => b.priority - a.priority)
const searchable = sorted.filter(p => p.search)

// One loader per App. App serializes refreshes and checks generation before
// publishing. Keep the last good result across transient provider failures.
export function createProviderLoader(registry: CommandProvider[] = sorted) {
  const sources = registry.filter(p => p.getCommands)
  const cache = new Map<string, Command[]>()
  const failed = new Set<string>()
  let commands: Command[] = []
  return async (config: AppConfig, requested: ReadonlySet<RefreshSource>) => {
    let changed = false
    await Promise.all(
      sources.map(async provider => {
        const { id } = provider
        const refresh = requested.has('all') ? provider.refreshable : requested.has(id as RefreshSource)
        if (cache.has(id) && !refresh && !failed.has(id)) return
        try {
          const next = await provider.getCommands!(config)
          failed.delete(id)
          if (cache.get(id) !== next) {
            cache.set(id, next)
            changed = true
          }
        } catch (err) {
          failed.add(id)
          console.error('Provider load failed:', id, err)
        }
      }),
    )
    if (changed) commands = sources.flatMap(p => cache.get(p.id) ?? [])
    return commands
  }
}

export async function searchAllProviders(query: string, config: AppConfig): Promise<Command[]> {
  const started = startTiming()
  const results = await Promise.all(
    searchable.map(async p => {
      try {
        return await p.search!(query, config)
      } catch (err) {
        console.error('Provider search failed:', p.id, err)
        return []
      }
    }),
  )
  finishTiming('providers', started)
  return results.flat()
}
