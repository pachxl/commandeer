// Generates tests/fixtures/tools.golden.json from the live reference
// TypeScript modules at reference commit 91a4244d12e8d848e37d8a95c43da8074b35bc8a.
//
// Run from the repository root (Node 22+ with type stripping):
//   node native/crates/tools/tests/reference/generate_tools_golden.mjs
//
// The generator pins Date to a synthetic clock and drives the local zone via
// TZ, then executes the real src/lib/math.ts and src/lib/timezones.ts modules.
// No reference source is modified and no production profile is read.

import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { format, resolveConfig } from 'prettier'

const REFERENCE_COMMIT = '91a4244d12e8d848e37d8a95c43da8074b35bc8a'
const HERE = path.dirname(fileURLToPath(import.meta.url))
const REPO_ROOT = path.resolve(HERE, '../../../../..')
const FIXTURE_PATH = path.resolve(HERE, '../fixtures/tools.golden.json')

const RealDate = Date
let fakeNow = RealDate.parse('2026-12-19T12:00:00.000Z')

class FakeDate extends RealDate {
  constructor(...args) {
    if (args.length === 0) {
      super(fakeNow)
    } else {
      super(...args)
    }
  }

  static now() {
    return fakeNow
  }
}

globalThis.Date = FakeDate

const math = await import(pathToFileURL(path.join(REPO_ROOT, 'src/lib/math.ts')).href)
const timezones = await import(pathToFileURL(path.join(REPO_ROOT, 'src/lib/timezones.ts')).href)

const sourceText = readFileSync(path.join(REPO_ROOT, 'src/lib/timezones.ts'), 'utf8')
const aliases = [...sourceText.matchAll(/^\s{2}([a-z0-9]+): '([^']+)',$/gm)].map(match => ({
  alias: match[1],
  zone: match[2],
}))

const ratesFixtures = {
  'usd-2026-08-07': {
    base: 'USD',
    date: '2026-08-07',
    rates: { USD: 1, EUR: 0.92, GBP: 0.79, JPY: 150.5, CNY: 7.2, CAD: 1.36 },
  },
  'usd-no-date': {
    base: 'USD',
    date: '',
    rates: { USD: 1, EUR: 0.92 },
  },
}

function context(localZone, nowIso) {
  process.env.TZ = localZone
  fakeNow = RealDate.parse(nowIso)
  const resolvedZone = new Intl.DateTimeFormat().resolvedOptions().timeZone
  const locale = new Intl.DateTimeFormat().resolvedOptions().locale
  if (resolvedZone !== localZone) {
    throw new Error(`TZ ${localZone} resolved to ${resolvedZone}`)
  }
  return {
    nowMs: fakeNow,
    nowUtc: new RealDate(fakeNow).toISOString(),
    localZone,
    locale,
  }
}

function useContext(ctx) {
  process.env.TZ = ctx.localZone
  fakeNow = ctx.nowMs
}

const mainCtx = context('America/New_York', '2026-12-19T12:00:00.000Z')
const springCtx = context('America/New_York', '2026-03-08T12:00:00.000Z')
const fallCtx = context('America/New_York', '2026-11-01T12:00:00.000Z')
const londonCtx = context('Europe/London', '2026-12-19T12:00:00.000Z')
const tokyoCtx = context('Asia/Tokyo', '2026-07-15T00:00:00.000Z')

const mathInputs = [
  // Arithmetic precedence / tokenizer
  '1+2*3',
  '(1+2)*3',
  '10/4',
  '7%3',
  '2^3^2',
  '2^-2',
  '2*3+4*5',
  ' 1\t+\n2 ',
  '-5+2',
  '+5',
  '--5',
  '-(3+4)',
  '0.1+0.2',
  '1/3',
  '2/3',
  '2.5*4',
  '1.23456789',
  '1000000.1234567',
  '999999.9999999',
  '10^6',
  '10^-7',
  '10^-6',
  '123456789012345678901',
  '-0',
  '1.',
  '.5',
  '.5 + .25',
  '1..2',
  // Percent behavior
  '50%',
  '80 + 10%',
  '80 - 10%',
  '15% of 80',
  '200 * 10%',
  '80 + (10%)',
  '10% + 20%',
  '50% of 200',
  '100 / 50%',
  '80 + 10% + 10%',
  '10%%',
  '100% of 50%',
  '15% OF 80',
  // Functions / constants
  'abs(-3)',
  'round(2.5)',
  'round(-2.5)',
  'round(-0.5)',
  'round(0.49999999999999994)',
  'ceil(1.2)',
  'floor(-1.2)',
  'trunc(-1.8)',
  'sign(-5)',
  'sign(0)',
  'sign(-0)',
  'sqrt(9)',
  'sin(0)',
  'cos(0)',
  'cos(pi)',
  'log(1)',
  'log10(100)',
  'log2(8)',
  'exp(0)',
  'acos(1)',
  'asin(0)',
  'atan(1)',
  'tan(0)',
  'pi',
  'PI*2',
  'e',
  'sqrt(abs(-9))',
  'ABS(-2)',
  'foo(1)',
  // Base literals
  '0xff',
  '0xFF + 1',
  '0b1010',
  '0o17',
  '-0x10',
  '0x10 * 2',
  '0xff / 2',
  '0xff - 300',
  '0x20000000000000',
  '0x',
  '0x1g',
  '0x1.5',
  // Invalid / empty
  '',
  '   ',
  'abc',
  '1+',
  '(',
  '()',
  '2(3)',
  '2**3',
  '1,2',
  '1=2',
  'round(-1.5)',
  '(-2)^3',
  '2^0.5',
  '0^0',
  'sign(-0.5)',
  '1.2345675',
  '0.0000005',
  '-0.0000005',
  '1234567890123456789',
  '1/0',
]

const unitInputs = [
  '5 km in mi',
  '10 KM to MILES',
  '1 m in cm',
  '12 in to ft',
  '1 mile as km',
  '5 miles in km',
  '5 feet to cm',
  '1 foot in inches',
  '1 yard to m',
  '2 hours in minutes',
  '1 day to hours',
  '1 year in days',
  '1 gb to mb',
  '1 gib to mib',
  '1 tb in gib',
  '1 kg to lbs',
  '1 oz to g',
  '1 tonne in kg',
  '0 c to f',
  '100 c in f',
  '32 f to c',
  '273.15 k to c',
  '1.5 c to k',
  '5km in mi',
  '5 km as mi',
  '1 KM TO MILES',
  '1 km in kg',
  '5 metres in km',
  '5 km to',
  'km in mi',
  '2 * 3 km in mi',
  '1 kb to b',
  '5\nkm in mi',
]

const currencyInputs = [
  '100 usd in eur',
  '100 USD to EUR',
  '$100 to gbp',
  '€50 to usd',
  '£10 as usd',
  '¥1000 in usd',
  '100 eur to $',
  '$100 usd to eur',
  '10 * 2 eur as usd',
  '2.5*4 usd to gbp',
  '0.001 usd in eur',
  '0.00001 usd in jpy',
  '-10 usd in eur',
  '1/3 usd in eur',
  '0 usd in eur',
  '-0 usd in usd',
  '100usd to eur',
  '100 usd in xyz',
  '100 usd to eur as gbp',
  '100 dollars to eur',
  'abc usd to eur',
  '100 usd to eur',
  '100 usd to eur',
]

const mathCases = []
function addMath(id, input, ratesKey = null) {
  useContext(mainCtx)
  const rates = ratesKey ? ratesFixtures[ratesKey] : undefined
  const expected = math.evaluateSmart(input, rates)
  mathCases.push({
    id,
    input,
    ratesKey,
    expected: expected ?? null,
  })
}

for (const input of mathInputs) {
  addMath(`math:${input}`, input)
}
for (const input of unitInputs) {
  addMath(`unit:${input}`, input)
}
for (const input of currencyInputs) {
  addMath(`currency:${input}`, input, 'usd-2026-08-07')
}
addMath('currency-no-date:100 usd to eur', '100 usd to eur', 'usd-no-date')
addMath('currency-no-rates:100 usd in eur', '100 usd in eur')

function buildContextCases(inputs, ctx) {
  useContext(ctx)
  return inputs.map(input => {
    const expected = math.evaluateSmart(input)
    return { id: `date:${input}`, input, expected: expected ?? null }
  })
}

const dateInputsMain = [
  'days until dec 25',
  'day until dec 25',
  'days until dec 1',
  'days until dec 19',
  'days until tomorrow',
  'days until 2026-12-25',
  'days until 12/25/2026',
  'days until dec 25 2025',
  'now + 2 days',
  'today - 1 week',
  'tomorrow + 3 hours',
  'now + 1.5 hours',
  'today + 2 months',
  'now - 1 month',
  'today + 1 year',
  'tomorrow - 30 minutes',
  'TOMORROW + 2 DAYS',
  'today + 36 hours',
  'now + 30 minutes',
  'now + 2 weeks',
  'today + 1.5 months',
  'today + 1.5 years',
  'today + 0 minutes',
  'today + 2 days 3 hours',
  'days until 25 Dec 2026',
  'days until December 25, 2026',
  'days until dec 25, 2026',
  'today + 0.5 days',
  'tomorrow + 0.5 days',
  'now - 0.5 hours',
  'now - 2 years',
  'today + 1 month',
]

const dateInputsSpring = [
  'today + 1 day',
  'tomorrow + 1 hour',
  'now + 24 hours',
  'now + 3 hours',
  'today + 1 month',
  'days until mar 9',
]

const dateInputsFall = ['today + 1 day', 'tomorrow + 1 hour', 'now + 24 hours', 'now + 3 hours', 'today + 1 month']

const timezoneInputsMain = [
  '4pm bst to est',
  '16:30 to tokyo',
  'pst to gmt',
  '4 pm bst to est',
  '4:30pm bst to est',
  '12am utc to est',
  '12pm utc to est',
  'midnight utc to tokyo',
  'noon utc to tokyo',
  '4pm bst to new york',
  '4pm bst to new york city',
  'to tokyo',
  'utc to est',
  'pst to tokyo',
  '11pm pst to tokyo',
  '11pm pst to utc',
  '1am utc to pst',
  '4pm america/new_york to asia/tokyo',
  '16:30 to america/new york',
  '4PM BST TO EST',
  '4pm utc to +05:30',
  '4pm utc to',
  '4pm bst to nowhere',
  '25:00 utc to est',
  '4:60 utc to est',
  '13pm utc to est',
  '4pm foo/bar to utc',
  'abc',
  '4pm to',
  '4pm utc to mars',
  '16:30 to asia/kolkata',
  '16:30 to pacific/chatham',
  '16:30 to america/st_johns',
  '16:30 to australia/adelaide',
  '12:00 to utc',
  '0:05 to utc',
  '12:05am to utc',
  '12:05pm to utc',
  '4pm us/eastern to utc',
  '4pm asia/calcutta to utc',
  '4pm etc/gmt+5 to utc',
  '4pm utc to etc/gmt+5',
  '4pm america/coral_harbour to utc',
  '4pm america/atikokan to utc',
  '4pm vancouver to utc',
  '4pm america/adan to utc',
  '4pm pacific/honolulu to utc',
  '4pm america/daq to utc',
  '4pm america/toronto to utc',
  '4pm europe/dublin to utc',
  '4pm atlantic/azores to utc',
  '4pm atlantic/canary to utc',
  '4pm asia/tokyo to utc',
]

const timezoneInputsSpring = [
  '1:30am est to utc',
  '3:30am edt to utc',
  '2:30am est to utc',
  '2:30am utc to est',
  'now to utc',
  '1:30am to utc',
  '3:30am to utc',
]

const timezoneInputsFall = ['1:30am est to utc', '1:30am edt to utc', '1:30am to utc', 'now to utc']

const timezoneInputsLondon = ['16:30 to tokyo', '16:30 to new york', '4pm bst to est']
const timezoneInputsTokyo = ['now to utc', '4pm tokyo to london', '12:00 to utc']

function buildTimezoneCases(inputs, ctx, prefix = 'time') {
  useContext(ctx)
  return inputs.map(input => {
    const expected = timezones.tryTimeConversion(input)
    return {
      id: `${prefix}:${input}`,
      input,
      expected: expected ? { label: expected.label, sublabel: expected.sublabel, copy: expected.copy } : null,
    }
  })
}

// Every alias/city from ZONES converted at the main instant verifies the table.
useContext(mainCtx)
const aliasCases = aliases.map(({ alias, zone }) => {
  const input = `${alias} to utc`
  const expected = timezones.tryTimeConversion(input)
  return {
    id: `alias:${alias}`,
    alias,
    zone,
    input,
    expected: expected ? { label: expected.label, sublabel: expected.sublabel, copy: expected.copy } : null,
  }
})

// All IANA zones at a winter/summer instant verify Intl short names and
// abbreviations against the reference runtime.
const supportedZones = Intl.supportedValuesOf('timeZone')
const zoneShortCases = []
for (const [label, iso] of [
  ['winter', '2026-01-15T12:00:00.000Z'],
  ['summer', '2026-07-15T12:00:00.000Z'],
]) {
  useContext({ ...mainCtx, localZone: 'UTC', nowMs: RealDate.parse(iso) })
  process.env.TZ = 'UTC'
  for (const zone of supportedZones) {
    const input = `${zone} to utc`
    const expected = timezones.tryTimeConversion(input)
    zoneShortCases.push({
      id: `zone-short:${label}:${zone}`,
      input,
      expected: expected ? { label: expected.label, sublabel: expected.sublabel, copy: expected.copy } : null,
    })
  }
}

// Restore main context for metadata.
useContext(mainCtx)

const fixture = {
  meta: {
    referenceCommit: REFERENCE_COMMIT,
    referenceBranch: 'codex/gpui-migration',
    generatedBy: 'native/crates/tools/tests/reference/generate_tools_golden.mjs',
    referenceSources: ['src/lib/math.ts', 'src/lib/timezones.ts', 'src/lib/paletteModes.ts'],
    note: 'Generated with the real reference TypeScript modules using a fixed synthetic clock; no production profile, clipboard or network state is read.',
  },
  ratesFixtures,
  contexts: {
    main: mainCtx,
    spring: springCtx,
    fall: fallCtx,
    london: londonCtx,
    tokyo: tokyoCtx,
  },
  mathCases,
  dateCases: [
    ...buildContextCases(dateInputsMain, mainCtx).map(entry => ({ ...entry, context: 'main' })),
    ...buildContextCases(dateInputsSpring, springCtx).map(entry => ({ ...entry, context: 'spring' })),
    ...buildContextCases(dateInputsFall, fallCtx).map(entry => ({ ...entry, context: 'fall' })),
  ],
  timezoneCases: [
    ...buildTimezoneCases(timezoneInputsMain, mainCtx, 'main').map(entry => ({ ...entry, context: 'main' })),
    ...buildTimezoneCases(timezoneInputsSpring, springCtx, 'spring').map(entry => ({ ...entry, context: 'spring' })),
    ...buildTimezoneCases(timezoneInputsFall, fallCtx, 'fall').map(entry => ({ ...entry, context: 'fall' })),
    ...buildTimezoneCases(timezoneInputsLondon, londonCtx, 'london').map(entry => ({ ...entry, context: 'london' })),
    ...buildTimezoneCases(timezoneInputsTokyo, tokyoCtx, 'tokyo').map(entry => ({ ...entry, context: 'tokyo' })),
  ],
  aliasCases,
  zoneShortCases,
}

const prettierConfig = await resolveConfig(path.join(REPO_ROOT, '.prettierrc.json'))
const formatted = await format(JSON.stringify(fixture), { ...prettierConfig, parser: 'json' })
mkdirSync(path.dirname(FIXTURE_PATH), { recursive: true })
writeFileSync(FIXTURE_PATH, formatted)
console.log(
  `wrote ${FIXTURE_PATH}: ${mathCases.length} math, ${fixture.dateCases.length} date, ${fixture.timezoneCases.length} timezone, ${aliasCases.length} alias, ${zoneShortCases.length} zone-short cases`,
)
