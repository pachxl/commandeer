// Development only. Run from a trusted Commandeer checkout with the baseline in
// Git history. No working tree switches, live app or persistent history needed.
import { execFileSync } from 'node:child_process'
import { createRequire } from 'node:module'
import { resolve } from 'node:path'
import { readFileSync } from 'node:fs'
import { strict as assert } from 'node:assert'
import { pathToFileURL } from 'node:url'
const require = createRequire(resolve('package.json'))
const ts = require('typescript')
const { Fzf, basicMatch } = await import(pathToFileURL(resolve(require.resolve('fzf'), '..', 'fzf.es.js')))
// Compile both revisions with the same TypeScript and Fzf. Only provide the
// dependencies of ordinary root queries. Unexpected imports fail immediately.
function compile(src, deps) {
  const out = ts.transpileModule(src, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
  }).outputText
  const exports = {}
  new Function('require', 'exports', 'localStorage', out)(
    k => {
      assert(Object.hasOwn(deps, k), k)
      return deps[k]
    },
    exports,
    { getItem: () => null },
  )
  return exports
}
function load(base) {
  const read = file =>
    base
      ? execFileSync('git', ['show', base + ':src/lib/' + file + '.ts'], { encoding: 'utf8' })
      : readFileSync('src/lib/' + file + '.ts', 'utf8')
  const deps = {
    fzf: { Fzf, basicMatch },
    './tauri': { IS_MAC: false, IS_LINUX: false },
    '../providers/calculator': {},
    './timezones': {},
  }
  if (!base) deps['./performance'] = compile(read('performance'), deps)
  for (const file of ['fuzzy', 'frecency', 'paletteItems', 'paletteRanking', 'paletteModes']) {
    deps['./' + file] = compile(read(file), deps)
  }
  return { ...deps['./paletteModes'], ...deps['./paletteItems'] }
}
const source = readFileSync('bench/fixture.ts', 'utf8')
const make = deps => compile(source, { '../src/lib/paletteItems': deps, '../src/lib/paletteModes': deps })
const baseline = 'abe3d5d1a2c5dc503139e4e06deb67a00a33a76f'
const old = make(load(baseline)),
  now = make(load())
console.log('Root matching in ms. First entry is', baseline, 'second is the working tree.')
for (const count of [500, 2000, 5000]) {
  const runs = [old.fixture(count), now.fixture(count)]
  const times = [[], []]
  // Warm up, then alternate which revision goes first each pass.
  for (let i = -1; i < 6; i++) {
    for (const q of now.queries) {
      const ids = []
      for (const k of i % 2 ? [1, 0] : [0, 1]) {
        const t = performance.now()
        const rows = runs[k](q)
        const elapsed = performance.now() - t
        if (i >= 0) times[k].push(elapsed)
        ids[k] = rows.map(r => r.id)
      }
      assert.deepEqual(ids[0], ids[1])
    }
  }
  console.log(
    JSON.stringify({
      count,
      samples: times[0].length,
      runs: times.map(a => {
        a.sort((a, b) => a - b)
        const n = a.length
        return { median: (a[n / 2 - 1] + a[n / 2]) / 2, p95: a[Math.ceil(n * 0.95) - 1] }
      }),
    }),
  )
}
