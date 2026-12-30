// Run from the project root or pass the built project directory as an argument.
// Load the same built JS and Rust library twice, with the optional adapter
// present only in the first checkout. The original files remain untouched.
const assert = require('node:assert/strict')
const fs = require('node:fs')
const { cpus, loadavg, tmpdir } = require('node:os')
const { createRequire } = require('node:module')
const { resolve, join } = require('node:path')
const { performance } = require('node:perf_hooks')
const inputs = require('./rotating.cjs')
const samples = require('./samples.cjs')
const root = resolve(process.argv[2] || '.')
const load = createRequire(join(root, 'package.json'))
const lite = load('iconv-lite').default
const rounds = Number(process.env.ROUNDS || 9)
const sampleMs = Number(process.env.SAMPLE_MS || 75)
assert(Number.isInteger(rounds) && rounds > 0 && rounds % 2 === 1)
assert(Number.isFinite(sampleMs) && sampleMs > 0)
const host = {
  node: process.version,
  platform: process.platform,
  arch: process.arch,
  cpu: cpus()[0].model,
  load: loadavg()[0],
}
const results = []
const keys = ['napi', 'adapter']
function measure(run, n) {
  const start = performance.now()
  let sum = 0
  for (let i = 0; i < n; i++) {
    const value = run(i)
    const mid = value.length >>> 1
    sum += value.length + (typeof value === 'string' ? value.charCodeAt(mid) : value[mid])
  }
  return { ms: performance.now() - start, sum }
}
function compare(libs, label, op, size, suite, values, expected) {
  const mask = values.length - 1
  assert.equal(mask & values.length, 0)
  const run = {}
  const times = {}
  let cycles = 0
  for (const key of keys) {
    const lib = libs[key]
    const f = op === 'encode' ? (i) => lib.encode(values[i & mask], label) : (i) => lib.decode(values[i & mask], label)
    run[key] = f
    for (let i = 0; i < values.length; i++) assert.deepEqual(f(i), expected[i])
    let n = Math.max(8, values.length)
    while (measure(f, n).ms < 10) n *= 2
    cycles = Math.max(cycles, Math.round((n * sampleMs) / measure(f, n).ms / values.length))
    times[key] = { samplesNs: [] }
  }
  const count = Math.max(cycles, 1) * values.length
  let checksum
  for (let j = 0; j < rounds; j++) {
    for (let i = 0; i < keys.length; i++) {
      const key = keys[(j + i + results.length) % keys.length]
      const { ms, sum } = measure(run[key], count)
      checksum ??= sum
      assert.equal(sum, checksum)
      times[key].samplesNs.push((ms * 1e6) / count)
    }
  }
  for (const entry of Object.values(times)) entry.ns = entry.samplesNs.slice().sort((a, b) => a - b)[rounds >>> 1]
  results.push({
    name: [label, op, size].join('/'),
    suite,
    inputs: values.length,
    count,
    checksum,
    times,
    ratio: times.napi.ns / times.adapter.ns,
  })
}
const dir = fs.mkdtempSync(join(tmpdir(), 'iconv-napi-bridge-'))
try {
  for (const item of ['index.js', 'package.json', 'dist'])
    fs.cpSync(join(root, item), join(dir, item), { recursive: true })
  for (const file of fs.readdirSync(root))
    if (/^iconv\..*\.node$/.test(file)) fs.symlinkSync(join(root, file), join(dir, file))
  const local = createRequire(join(dir, 'package.json'))
  const adapter = load('./dist/wrapper.js').default
  const napi = local('./dist/wrapper.js').default
  const info = load('./dist/portable/lib/string-view.js')
  const fallback = local('./dist/portable/lib/string-view.js')
  assert(info.shortView && info.readView, 'Missing matching V8 adapter for this Node version')
  assert(!fallback.shortView && !fallback.readView && !fallback.writeView && !fallback.encodeOwned)
  assert.equal(load('./index.js').encodeShort, local('./index.js').encodeShort)
  host.moduleABI = process.versions.modules
  host.shortView = info.shortView
  host.fastCall = Boolean(info.writeFast)
  host.longView = Boolean(info.writeView)
  host.owned = Boolean(info.encodeOwned)
  for (const size of info.writeView ? ['short', 'long'] : ['short']) {
    for (const [label, text] of Object.entries(samples)) {
      for (const suite of ['original', 'rotating', 'shuffled']) {
        const messages =
          suite === 'original' ? [text.repeat(size === 'short' ? 1 : 1000)] : inputs(label, size, suite === 'shuffled')
        const encoded = messages.map((s) => lite.encode(s, label))
        const decoded = encoded.map((b) => lite.decode(b, label))
        compare({ napi, adapter }, label, 'encode', size, suite, messages, encoded)
        compare({ napi, adapter }, label, 'decode', size, suite, encoded, decoded)
      }
    }
  }
  console.log(JSON.stringify({ host, rounds, sampleMs, results }, null, 2))
} finally {
  fs.rmSync(dir, { recursive: true, force: true })
}
