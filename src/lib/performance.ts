// Opt-in, bounded User Timing entries. Never put user input or paths in a mark.
const enabled = (() => {
  try {
    return localStorage.getItem('commandeer:perf') === 'true'
  } catch {
    return false
  }
})()

export function startTiming() {
  return enabled ? performance.now() : undefined
}

export function finishTiming(event: 'root-match' | 'refresh' | 'input-commit' | 'providers', start?: number) {
  if (start === undefined) return
  const name = 'commandeer:' + event
  if (performance.getEntriesByName(name, 'measure').length >= 200) performance.clearMeasures(name)
  performance.measure(name, { start })
}
