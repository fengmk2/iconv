// Isolate fresh Buffer construction. The main suite still times complete
// public API calls, including allocation, input inspection and conversion.
const assert = require('node:assert/strict')
const { cpus, loadavg } = require('node:os')
const { performance } = require('node:perf_hooks')
const { markAsUntransferable } = require('node:worker_threads')
const native = require('../index.js')
const { writeShort, writeFast, setSlab, writeView, shortView } = require('../dist/portable/lib/string-view.js')
const reference = require('iconv-lite').default
const iconv = require('../dist/wrapper.js').default
const rotating = require('./rotating.cjs')
const texts = require('./samples.cjs')

const rounds = Number(process.env.ROUNDS || 9)
const sampleMs = Number(process.env.SAMPLE_MS || 75)
const verify = process.argv.includes('--verify')
const View = Buffer[Symbol.species]
const direct = typeof View === 'function' && View !== Buffer && View.prototype === Buffer.prototype
assert(Number.isInteger(rounds) && rounds > 0 && Number.isFinite(sampleMs) && sampleMs > 0)

// Match the output pool's size, alignment and detachment protections.
// All methods get the exact output length in advance. No text is encoded
// during these timings. The byte we read is always written first.
function pooled(useConstructor) {
  let storage = new ArrayBuffer(0)
  let bytes = Buffer.from(storage)
  let offset = 0
  return (length) => {
    if (offset + length > bytes.length) {
      storage = new ArrayBuffer(32768)
      markAsUntransferable(storage)
      bytes = Buffer.from(storage)
      offset = 8
    }
    const start = offset
    offset = (offset + length + 7) & ~7
    return useConstructor ? new View(storage, start, length) : bytes.subarray(start, start + length)
  }
}

const methods = {
  allocUnsafe: (n) => Buffer.allocUnsafe(n),
  subarray: pooled(false),
  ...(direct ? { direct: pooled(true) } : {}),
}
const sizes = Object.entries(texts).map(([name, text]) => [name, reference.encode(text, name).length])
const retained = []
for (const allocate of Object.values(methods)) {
  for (let i = 0; i < 2048; i++) {
    const size = sizes[i % sizes.length][1]
    const bytes = allocate(size)
    assert(Buffer.isBuffer(bytes))
    assert.equal(bytes.length, size)
    bytes.fill(0)
    bytes.writeUInt32LE(retained.length)
    retained.push(bytes)
  }
}
for (const [i, bytes] of retained.entries()) assert.equal(bytes.readUInt32LE(), i)

let checksum = 0
function time(fn, count) {
  fn.prepare?.()
  const start = performance.now()
  let sum = 0
  for (let i = 0; i < count; i++) {
    const value = fn(i)
    sum += typeof value === 'number' ? value : value.length + value[value.length >>> 1]
  }
  const elapsed = performance.now() - start
  checksum ^= sum
  return elapsed
}

function measure(fns) {
  const keys = Object.keys(fns)
  const counts = {}
  const samplesNs = {}
  for (const key of keys) {
    const run = fns[key]
    let n = 256
    while (time(run, n) < 10) n *= 2
    counts[key] = Math.max(1, Math.round((sampleMs * n) / time(run, n)))
    samplesNs[key] = []
  }
  for (let r = 0; r < rounds; r++) {
    for (let i = 0; i < keys.length; i++) {
      const key = keys[(i + r) % keys.length]
      samplesNs[key].push((time(fns[key], counts[key]) * 1e6) / counts[key])
    }
  }
  const medianNs = {}
  for (const key of keys) medianNs[key] = median(samplesNs[key])
  return { counts, samplesNs, medianNs }
}

function median(values) {
  const sorted = values.slice().sort((a, b) => a - b)
  return (sorted[(values.length - 1) >> 1] + sorted[values.length >> 1]) / 2
}

// Isolate the native call and creation of the returned view. The first
// four controls always use Rust, including when the public API can handle
// the same short input entirely in JS. No converted data survives a call.
function writers(label, inputs) {
  const key = label === 'big5' ? 'big5hkscs' : label
  const codec = reference.getCodec(label)
  const id =
    label === 'utf8'
      ? 8
      : codec.encodeBuf
        ? native.singleByteId(codec.encodeBuf, codec.decodeBuf)
        : native.multibyteNames().indexOf(key)
  assert(id >= 0)
  const mask = inputs.length - 1
  assert.equal(inputs.length & mask, 0)
  const width = id === 8 ? 3 : id >= 16 ? 1 : 4
  const fixed = new ArrayBuffer(32768)
  markAsUntransferable(fixed)
  const bytes = Buffer.from(fixed)
  const header = new DataView(fixed)
  // Use the same writer as the public API. Each diagnostic owns its
  // destination, so select it once at the start of a timed block.
  const fast = setSlab || id >= 16 ? writeFast : undefined
  function write(text, storage, view, token) {
    if (fast) {
      const n = fast(text, storage, token)
      if (n === undefined || n === 0xffffffff) throw new Error('Fast writer declined a valid slot')
      return n
    }
    view.setUint32(0, token, true)
    return writeShort(text, storage)
  }
  function fixedSlot(i) {
    const n = write(inputs[i & mask], fixed, header, (8 << 8) | id)
    return n + bytes[8 + (n >>> 1)]
  }
  fixedSlot.prepare = () => setSlab?.(fixed)
  let storage = new ArrayBuffer(0)
  let view = new DataView(storage)
  let offset = 0
  function fresh(i) {
    const text = inputs[i & mask]
    if (offset + text.length * width > storage.byteLength) {
      storage = new ArrayBuffer(32768)
      markAsUntransferable(storage)
      setSlab?.(storage)
      view = new DataView(storage)
      offset = 8
    }
    const start = offset
    const n = write(text, storage, view, (start << 8) | id)
    offset = (start + n + 7) & ~7
    return direct ? new View(storage, start, n) : Buffer.from(storage, start, n)
  }
  fresh.prepare = () => {
    if (storage.byteLength) setSlab?.(storage)
  }
  function api(i) {
    return iconv.encode(inputs[i & mask], label)
  }
  const held = []
  for (const [i, text] of inputs.entries()) {
    const expected = reference.encode(text, label)
    fixedSlot.prepare()
    const token = (8 << 8) | id
    for (const writer of [native.encodeShort, writeShort, null]) {
      // A previous successful write must not mask a missing store.
      for (let j = 0; j < expected.length; j++) bytes[8 + j] = expected[j] ^ 0xff
      if (writer) header.setUint32(0, token, true)
      const n = writer ? writer(text, fixed) : write(text, fixed, header, token)
      assert.equal(n, expected.length)
      assert.deepEqual(bytes.subarray(8, 8 + n), expected)
    }
    fresh.prepare()
    held.push([fresh(i), api(i), expected])
  }
  for (const [wrapped, publicResult, expected] of held) {
    assert.deepEqual(wrapped, expected)
    assert.deepEqual(publicResult, expected)
    wrapped.fill(0)
    publicResult.fill(0)
  }
  return {
    napiSlot(i) {
      header.setUint32(0, (8 << 8) | id, true)
      const n = native.encodeShort(inputs[i & mask], fixed)
      return n + bytes[8 + (n >>> 1)]
    },
    // The regular two-argument adapter also exists on fast builds.
    // Compare the two entry points with the same Rust code and input.
    plainSlot(i) {
      header.setUint32(0, (8 << 8) | id, true)
      const n = writeShort(inputs[i & mask], fixed)
      return n + bytes[8 + (n >>> 1)]
    },
    fixedSlot,
    fresh,
    api,
  }
}

// Measure heap traffic separately from the timer. Compare the public calls
// to a fresh view of known length, including occasional slab refills.
function heapAllocations() {
  const { getHeapStatistics } = require('node:v8')
  const allocated = () => getHeapStatistics().total_allocated_bytes
  assert(Number.isFinite(allocated()), 'Use a Node.js version with total_allocated_bytes, such as Node 26')
  assert(direct, 'A direct Buffer view constructor is required for the allocation control')
  const calls = 1 << 17
  const results = []
  for (const [label, text] of Object.entries(texts)) {
    for (const [workload, inputs] of [
      ['original', [text]],
      ['rotating', rotating(label, 'short')],
      ['shuffled', rotating(label, 'short', true)],
    ]) {
      const lengths = inputs.map((input) => {
        const expected = reference.encode(input, label)
        assert.deepEqual(iconv.encode(input, label), expected)
        return expected.length
      })
      const mask = inputs.length - 1
      assert.equal(inputs.length & mask, 0)
      const runs = {
        view(i) {
          const length = lengths[i & mask]
          const buffer = methods.direct(length)
          buffer[length >>> 1] = 1
          return buffer
        },
        current: (i) => reference.encode(inputs[i & mask], label),
        native: (i) => iconv.encode(inputs[i & mask], label),
      }
      const keys = Object.keys(runs)
      const samples = {}
      for (const key of keys) {
        time(runs[key], calls >>> 2)
        samples[key] = []
      }
      for (let r = 0; r < rounds; r++) {
        for (let i = 0; i < keys.length; i++) {
          const key = keys[(r + i) % keys.length]
          const start = allocated()
          time(runs[key], calls)
          samples[key].push((allocated() - start) / calls)
        }
      }
      const bytes = {}
      for (const key of keys) bytes[key] = median(samples[key])
      results.push({ label, workload, inputs: inputs.length, bytes, samples })
    }
  }
  return { calls, results }
}

function getHost() {
  return {
    node: process.version,
    shortView,
    fastCall: Boolean(writeFast),
    stringView: Boolean(writeView),
    platform: process.platform,
    arch: process.arch,
    cpu: cpus()[0].model,
    load: loadavg()[0],
  }
}

const writerCases = []
for (const [label, text] of Object.entries(texts)) {
  for (const [workload, inputs] of [
    ['original', [text]],
    ['rotating', rotating(label, 'short')],
  ]) {
    writerCases.push({ label, workload, inputs: inputs.length, runs: writers(label, inputs) })
  }
}

if (verify) {
  console.log(
    'Verified',
    retained.length,
    'independent buffers and',
    writerCases.reduce((n, x) => n + x.inputs, 0),
    'short writer inputs',
  )
} else if (process.argv.includes('--heap')) {
  const host = getHost()
  const { calls, results } = heapAllocations()
  if (process.argv.includes('--json')) {
    console.log(JSON.stringify({ host, rounds, calls, results, checksum }, null, 2))
  } else {
    console.log('Median V8 heap bytes allocated per short encode')
    console.table(results.map(({ label, workload, bytes }) => ({ label, workload, ...bytes })))
  }
} else {
  const host = getHost()
  const allocations = sizes.map(([label, length]) => {
    const runs = {}
    for (const [name, allocate] of Object.entries(methods)) {
      runs[name] = () => {
        const bytes = allocate(length)
        bytes[length >>> 1] = 1
        return bytes
      }
    }
    return { label, length, ...measure(runs) }
  })
  // One real napi-rs feature query with no input or output data.
  const call = measure({ hasUtf8Decoder: () => Number(native.hasUtf8Decoder()) })
  const shortWriters = writerCases.map(({ runs, ...row }) => ({ ...row, ...measure(runs) }))
  if (process.argv.includes('--json')) {
    console.log(JSON.stringify({ host, rounds, sampleMs, allocations, call, shortWriters, checksum }, null, 2))
  } else {
    console.log('Fresh Buffer allocation and one byte write, median ns per call')
    console.table(allocations.map(({ label, length, medianNs }) => ({ label, length, ...medianNs })))
    console.log('hasUtf8Decoder() median ns', call.medianNs.hasUtf8Decoder.toFixed(2))
    console.log('Short encoding, median ns per call', { shortView, fastCall: Boolean(writeFast) })
    console.table(
      shortWriters.map(({ label, workload, inputs, medianNs }) => ({ label, workload, inputs, ...medianNs })),
    )
  }
}
