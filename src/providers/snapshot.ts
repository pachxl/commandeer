import type { Command } from '../types'

// Only for plain, JSON-backed records. Compare the input, never commands:
// comparing serialized commands would miss changes captured in closures.
export function commandsFromRecords<T>(build: (records: T[]) => Command[]) {
  let previous: string | undefined
  let result: Command[] = []
  return (records: T[]) => {
    const key = JSON.stringify(records)
    if (key !== previous) {
      result = build(records)
      previous = key
    }
    return result
  }
}
