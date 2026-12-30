// Run from the project root or supply paths to the current and preceding built checkouts.
// The reference and current package both come from the first checkout.
const { createRequire } = require('node:module')
const { join, resolve } = require('node:path')
const { cpus, loadavg } = require('node:os')
const { performance } = require('node:perf_hooks')
const assert = require('node:assert/strict')
const samples = require('./samples.cjs')
const { message } = require('./messages.cjs')
const load = createRequire(resolve(process.argv[2] || '.', 'package.json'))
const current = load('iconv-lite').default
const previous = process.argv[3] && require(join(resolve(process.argv[3]), 'dist/wrapper.js')).default
const native = load('@fengmk2/iconv').default
const labels = Object.keys(samples)
const libs = { current, ...(previous ? { previous } : {}), native }
const keys = Object.keys(libs)
const rounds = Number(process.env.ROUNDS || 9)
const passes = Number(process.env.PASSES || 8)
const inputs = 256
const host = {
  node: process.version,
  platform: process.platform,
  arch: process.arch,
  cpu: cpus()[0].model,
  load: loadavg()[0],
}
assert(Number.isInteger(rounds) && rounds >= 1 && rounds % 2 === 1)
assert(Number.isInteger(passes) && passes >= 1)
function median(values) {
  return values.slice().sort((a, b) => a - b)[rounds >>> 1]
}
function measure(run, n) {
  let sum = 0
  const cpu = process.cpuUsage()
  const start = performance.now()
  for (let i = 0; i < n; i++) {
    const value = run(i & (inputs - 1))
    const j = value.length >>> 1
    sum += value.length + (typeof value === 'string' ? value.charCodeAt(j) : value[j])
  }
  const elapsed = performance.now() - start
  const usage = process.cpuUsage(cpu)
  return { elapsedNs: (elapsed * 1e6) / n, cpuNs: ((usage.user + usage.system) * 1000) / n, sum }
}
const results = []
for (const label of labels) {
  const texts = Array.from({ length: inputs }, (_, i) => message(label, samples[label].length * 1000, i))
  const encoded = texts.map((s) => current.encode(s, label))
  const decoded = encoded.map((b) => current.decode(b, label))
  for (const op of ['encode', 'decode']) {
    const expected = op === 'encode' ? encoded : decoded
    const input = op === 'encode' ? texts : encoded
    const runs = {}
    const timings = {}
    for (const [name, lib] of Object.entries(libs)) {
      const run = (i) => lib[op](input[i], label)
      runs[name] = run
      timings[name] = { samples: [] }
      for (let i = 0; i < inputs; i++) assert.deepEqual(run(i), expected[i])
      measure(run, inputs * 2)
    }
    let checksum
    for (let round = 0; round < rounds; round++) {
      for (let i = 0; i < keys.length; i++) {
        const name = keys[(i + round) % keys.length]
        const stats = measure(runs[name], passes * inputs)
        checksum ??= stats.sum
        assert.equal(stats.sum, checksum)
        timings[name].samples.push(stats)
      }
    }
    for (const values of Object.values(timings)) {
      values.elapsedNs = median(values.samples.map((s) => s.elapsedNs))
      values.cpuNs = median(values.samples.map((s) => s.cpuNs))
    }
    results.push({ name: label + '/' + op + '/long', timings })
  }
}
console.log(JSON.stringify({ host, rounds, inputs, passes, results }, null, 2))
