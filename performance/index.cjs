// Original short and long workloads from this package's iconv-lite comparison.
const assert = require('node:assert/strict')
const { cpus, loadavg } = require('node:os')
const { performance } = require('node:perf_hooks')
const lite = require('iconv-lite').default
const legacy = require('iconv-lite-07')
const iconv = require('@fengmk2/iconv').default

const samples = require('./samples.cjs')

// Vary content, order and length independently of the original repeated-string workloads.
function varied(encoding) {
  const words = {
    'windows-1251': ['Новости', 'экономика', 'города', 'человек', 'общество', 'воскресенье', 'культура'],
    gbk: ['商品', '国内运输', '客户地址', '收货', '购买数量', '上海', '可用余额', '深圳', '本月'],
    utf8: ['標題', 'Привет', 'Résumé', '東京', '🌕', '文章', '東京駅', '你好', '👋', '한국어'],
    big5: ['首頁', '最新消息', '高雄市', '日期', '商品', '照片', '訂單', '價格', '本月'],
  }[encoding]
  let seed = 129
  function random(limit) {
    seed = (Math.imul(1664525, seed) + 1013904223) >>> 0
    return seed % limit
  }
  return JSON.stringify(
    Array.from({ length: 700 }, (_, id) => ({
      id,
      title: Array.from({ length: 1 + random(6) }, () => words[random(words.length)]).join(' '),
      amount: random(1e7),
    })),
  )
}

function stream(lib, encoding, pieces, encode) {
  const codec = encode ? lib.getEncoder(encoding) : lib.getDecoder(encoding)
  const result = []
  for (const chunk of pieces) result.push(codec.write(chunk))
  const tail = codec.end()
  if (tail?.length) result.push(tail)
  return encode ? Buffer.concat(result) : result.join('')
}

const rounds = Number(process.env.ROUNDS || 9)
const duration = Number(process.env.SAMPLE_MS || 75)
assert(Number.isInteger(rounds) && rounds > 0, 'ROUNDS must be a positive integer')
assert(Number.isFinite(duration) && duration > 0, 'SAMPLE_MS must be positive')
const upstream = process.argv.includes('--upstream')
const useVaried = process.argv.includes('--varied')
const rotating = process.argv.includes('--rotating')
const shuffled = process.argv.includes('--shuffled')
const verify = process.argv.includes('--verify')
assert([upstream, useVaried, rotating, shuffled].filter(Boolean).length <= 1, 'Choose one set of fixtures per run')
assert(!(verify && process.argv.includes('--check')), 'Checking speed requires timing the fixtures')
const libs = upstream ? [lite, iconv] : [lite, legacy, iconv]
const controls = process.argv.includes('--controls')
const json = process.argv.includes('--json')
const log = json ? () => {} : console.log
const results = []
let checksum = 0

// Read the output inside the loop. Construct and check all inputs before timing.
function measure(run, count) {
  let sum = 0
  const start = performance.now()
  for (let i = 0; i < count; i++) {
    const result = run()
    // Reading the middle also accounts for flattening lazy string concatenations.
    const middle = result.length >>> 1
    sum += result.length + (typeof result === 'string' ? result.charCodeAt(middle) : result[middle])
  }
  const elapsed = performance.now() - start
  checksum = (checksum + sum) >>> 0
  return elapsed
}

function median(values) {
  const sorted = values.slice().sort((a, b) => a - b)
  const mid = sorted.length >>> 1
  return sorted.length % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2
}

// Time a fresh Buffer with no conversion. Initialize the byte observed by
// measure(), and leave every other byte untouched. The buffer stays local.
function allocateOnly(corpus) {
  const lengths = corpus.map((item) => item.length)
  if (lengths.length === 1) {
    const n = lengths[0]
    return () => {
      const bytes = Buffer.allocUnsafe(n)
      bytes[n >>> 1] = 1
      return bytes
    }
  }
  let index = 0
  return () => {
    const n = lengths[index++ % lengths.length]
    const bytes = Buffer.allocUnsafe(n)
    bytes[n >>> 1] = 1
    return bytes
  }
}

function benchmark(name, implementations, expected = implementations[0](), corpus = [expected]) {
  if (controls) {
    // Show the cost of a fresh output when the converted bytes are already
    // available. This diagnostic never contributes to either speedup.
    if (typeof expected === 'string') {
      const format = corpus.some((text) => /[\u0100-\uffff]/.test(text)) ? 'utf16le' : 'latin1'
      const bytes = corpus.map((text) => Buffer.from(text, format))
      let index = 0
      implementations.push(() => bytes[index++ % bytes.length].toString(format))
    } else {
      let index = 0
      implementations.push(() => Buffer.from(corpus[index++ % corpus.length]))
    }
  }
  for (const run of implementations) assert.deepEqual(run(), expected, name)
  if (verify) {
    results.push({ name })
    return
  }
  // The allocation diagnostic returns no converted data, so it is separate
  // from the correctness checks. Neither diagnostic affects the speed ratios.
  if (controls && Buffer.isBuffer(expected)) implementations.push(allocateOnly(corpus))
  const counts = implementations.map((run) => {
    // Always time complete passes so each implementation processes the same mix.
    let count = Math.max(8, corpus.length)
    while (measure(run, count) < 10) count *= 2
    const passes = Math.round((count * duration) / (measure(run, count) * corpus.length))
    return Math.max(1, passes) * corpus.length
  })
  const samples = implementations.map(() => [])
  // Rotate the order to spread startup, GC and thermal effects across implementations.
  for (let round = 0; round < rounds; round++) {
    for (let j = 0; j < implementations.length; j++) {
      const idx = (round + j) % implementations.length
      const time = measure(implementations[idx], counts[idx])
      samples[idx].push((time * 1e6) / counts[idx])
    }
  }
  const times = samples.map(median)
  const current = times[0]
  const native = times[libs.length - 1]
  const copy = times[libs.length]
  const allocate = times[libs.length + 1]
  const row = { name, current, native, copy, allocate, ratio: current / native, inputs: corpus.length }
  if (!upstream) {
    row.previous = times[1]
    row.previousRatio = row.previous / native
  }
  if (json) {
    const labels = upstream
      ? ['current', 'native', 'copy', 'allocate']
      : ['current', 'previous', 'native', 'copy', 'allocate']
    row.iterations = Object.fromEntries(counts.map((count, i) => [labels[i], count]))
    row.samplesNs = Object.fromEntries(samples.map((series, i) => [labels[i], series]))
    row.roundRatios = samples[0].map((time, round) => time / samples[libs.length - 1][round])
  }
  results.push(row)
  log(
    [
      name.padEnd(upstream ? 36 : 28),
      ...times.map((time) => time.toFixed(1).padStart(10)),
      ...(controls && allocate === undefined ? ['         -'] : []),
      ...[row.ratio, row.previousRatio]
        .filter((value) => value !== undefined)
        .map((ratio) => (ratio.toFixed(2) + 'x').padStart(8)),
    ].join(' '),
  )
}

const host = {
  node: process.version,
  platform: process.platform,
  arch: process.arch,
  cpu: cpus()[0].model,
  load: loadavg()[0],
}
if (!verify) {
  log(host.node, host.platform, host.arch, host.cpu, rounds, 'rounds of', duration, 'ms')
  log(
    'Median ns/op'.padEnd(upstream ? 36 : 28),
    '     1.1.0' +
      (upstream ? '' : '      0.7.0') +
      '   @fengmk2' +
      (controls ? '  copy only      alloc' : '') +
      '   vs 1.1' +
      (upstream ? '' : '   vs 0.7'),
  )
}
function runOriginal() {
  for (const [encoding, text] of Object.entries(samples)) {
    const sizes = useVaried ? ['varied', 'stream'] : ['short', 'long']
    for (const size of sizes) {
      const input = size === 'short' ? text : size === 'long' ? text.repeat(1000) : varied(encoding)
      const bytes = lite.encode(input, encoding)
      if (size === 'stream') {
        const split = (value) =>
          Array.from({ length: Math.ceil(value.length / 4096) }, (_, i) => value.slice(i * 4096, i * 4096 + 4096))
        const chars = split(input)
        const chunks = split(bytes)
        benchmark(
          [encoding, 'encode', size].join('/'),
          libs.map((lib) => () => stream(lib, encoding, chars, true)),
        )
        benchmark(
          [encoding, 'decode', size].join('/'),
          libs.map((lib) => () => stream(lib, encoding, chunks, false)),
        )
        continue
      }
      benchmark(
        [encoding, 'encode', size].join('/'),
        libs.map((lib) => () => lib.encode(input, encoding)),
      )
      benchmark(
        [encoding, 'decode', size].join('/'),
        libs.map((lib) => () => lib.decode(bytes, encoding)),
      )
    }
  }
}

function runRotating() {
  const inputs = require('./rotating.cjs')
  for (const encoding of Object.keys(samples)) {
    for (const size of ['short', 'long']) {
      const strings = inputs(encoding, size, shuffled)
      const bytes = strings.map((text) => lite.encode(text, encoding))
      assert.equal(new Set(bytes.map((buffer) => buffer.toString('hex'))).size, strings.length)
      const originalLength = lite.encode(samples[encoding], encoding).length * (size === 'short' ? 1 : 1000)
      for (const item of bytes) {
        if (shuffled) assert.equal(item.length, originalLength)
        assert.equal(item.subarray(1).indexOf(item.subarray(0, 32)), -1)
      }
      for (const lib of libs) {
        for (let i = 0; i < strings.length; i++) {
          assert.deepEqual(lib.encode(strings[i], encoding), bytes[i])
          assert.equal(lib.decode(bytes[i], encoding), strings[i])
        }
      }
      const mask = strings.length - 1
      assert.equal(mask & strings.length, 0)
      for (const op of ['encode', 'decode']) {
        const expected = op === 'encode' ? bytes : strings
        const run = libs.map((lib) => {
          let index = 0
          return op === 'encode'
            ? () => lib.encode(strings[index++ & mask], encoding)
            : () => lib.decode(bytes[index++ & mask], encoding)
        })
        benchmark([encoding, op, size].join('/'), run, expected[0], expected)
      }
    }
  }
}
if (upstream) require('./upstream.cjs')(libs, benchmark)
else if (rotating || shuffled) runRotating()
else runOriginal()
if (verify) {
  assert.equal(results.length, upstream ? 98 : 16)
  console.log('Validated', results.length, 'fixtures')
  return
}
const passed = results.filter((row) => row.ratio > 10).length
log('10x vs 1.1.0:', passed, '/', results.length, 'checksum', checksum)
const suite = upstream ? 'upstream' : shuffled ? 'shuffled' : rotating ? 'rotating' : useVaried ? 'varied' : 'original'
if (json) console.log(JSON.stringify({ host, suite, rounds, sampleMs: duration, passed, results, checksum }, null, 2))
if (process.argv.includes('--check') && passed !== results.length) process.exitCode = 1
