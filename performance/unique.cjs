// Each input is converted once per implementation, including warmup.
// Time complete public API calls. Retain both results for comparison.
const assert = require('node:assert/strict')
const { cpus, loadavg } = require('node:os')
const { performance } = require('node:perf_hooks')
const current = require('iconv-lite').default
const native = require('@fengmk2/iconv').default
const samples = require('./samples.cjs')
const { message } = require('./messages.cjs')

const verify = process.argv.includes('--verify')
const rounds = verify ? 1 : Number(process.env.ROUNDS || 9)
const batches = verify ? 1 : 16
assert(Number.isSafeInteger(rounds) && rounds > 0)
assert(!(verify && process.argv.includes('--check')), 'Checking speed requires timing the inputs')
const host = {
  node: process.version,
  platform: process.platform,
  arch: process.arch,
  cpu: cpus()[0].model,
  load: loadavg()[0],
}
let serial = 0,
  checksum = 0
const results = []

function time(fn, label, input, output) {
  let sum = 0
  const start = performance.now()
  for (let i = 0; i < input.length; i++) {
    const value = fn(input[i], label)
    output[i] = value
    const mid = value.length >>> 1
    sum += value.length + (typeof value === 'string' ? value.charCodeAt(mid) : value[mid])
  }
  const ns = (performance.now() - start) * 1e6
  checksum = (checksum + sum) >>> 0
  return ns
}

function compare(op, label, input, first, totals) {
  const a = Array.from({ length: input.length })
  const b = Array.from({ length: input.length })
  if (first) {
    totals.current += time(current[op], label, input, a)
    totals.native += time(native[op], label, input, b)
  } else {
    totals.native += time(native[op], label, input, b)
    totals.current += time(current[op], label, input, a)
  }
  for (let i = 0; i < input.length; i++) {
    if (op === 'encode') assert(Buffer.isBuffer(b[i]) && a[i].equals(b[i]), label + ' encode')
    else assert.equal(b[i], a[i], label + ' decode')
  }
  return a
}

function median(series) {
  const sorted = series.slice().sort((a, b) => a - b)
  return (sorted[(rounds - 1) >> 1] + sorted[rounds >> 1]) / 2
}

function bench(label, size, n) {
  const length = samples[label].length * (size === 'short' ? 1 : 1000)
  const inputs = batches * n
  const values = { encode: { current: [], native: [] }, decode: { current: [], native: [] } }
  for (let round = verify ? 0 : -1; round < rounds; round++) {
    const elapsed = { encode: { current: 0, native: 0 }, decode: { current: 0, native: 0 } }
    for (let batch = 0; batch < batches; batch++) {
      // Flatten both string widths before timing. The two implementations
      // see the same inputs in the same order and alternate going first.
      assert(serial + n <= 36 ** 5, 'Message IDs exceed the five-digit prefix')
      const texts = Array.from({ length: n }, () =>
        Buffer.from(message(label, length, serial++), 'utf16le').toString('utf16le'),
      )
      const first = (round + batch) % 2 === 0
      const bytes = compare('encode', label, texts, first, elapsed.encode)
      compare('decode', label, bytes, !first, elapsed.decode)
    }
    if (round >= 0)
      for (const op of ['encode', 'decode']) {
        values[op].current.push(elapsed[op].current / inputs)
        values[op].native.push(elapsed[op].native / inputs)
      }
  }
  for (const op of ['encode', 'decode']) {
    const samplesNs = values[op]
    const name = [label, op, size].join('/')
    const baseline = median(samplesNs.current),
      actual = median(samplesNs.native)
    results.push({
      name,
      inputs,
      current: baseline,
      native: actual,
      ratio: baseline / actual,
      samplesNs,
      iterations: { current: inputs, native: inputs },
      roundRatios: samplesNs.current.map((x, i) => x / samplesNs.native[i]),
    })
  }
}

for (const label of Object.keys(samples)) {
  bench(label, 'short', verify ? 128 : 4096)
  bench(label, 'long', verify ? 8 : 16)
}
const passed = results.filter((row) => row.ratio > 10).length
if (verify) console.log('Validated', results.length, 'single-pass cases with', serial, 'different messages')
else if (process.argv.includes('--json'))
  console.log(JSON.stringify({ suite: 'unique', host, rounds, batches, passed, results, checksum }, null, 2))
else {
  console.table(
    results.map(({ name, inputs, current, native, ratio }) => ({
      name,
      inputs,
      '1.1.0 ns': current.toFixed(2),
      'this build ns': native.toFixed(2),
      speedup: ratio.toFixed(2) + '×',
    })),
  )
  console.log(passed + '/' + results.length, 'above 10×')
}
if (process.argv.includes('--check') && passed !== results.length) process.exitCode = 1
