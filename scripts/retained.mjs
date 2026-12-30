// Keep results across many conversions, with a new input on every call.
// Alternating labels also exercises the cache used for encoding names.
import assert from 'node:assert/strict'
import iconv from '@fengmk2/iconv'
import lite from 'iconv-lite'
import inputs from '../performance/messages.cjs'
import samples from '../performance/samples.cjs'

const { message, random } = inputs
const labels = Object.keys(samples)

function convert(label, length, id) {
  const text = message(label, length, id)
  const expected = lite.encode(text, label)
  const actual = iconv.encode(text, label)
  assert(Buffer.isBuffer(actual))
  assert(actual.equals(expected), label + ' encode ' + id)

  const offset = random(73)
  const slab = Buffer.alloc(expected.length + offset + random(55), 0x2f)
  expected.copy(slab, offset)
  const decoded = iconv.decode(slab.subarray(offset, offset + expected.length), label)
  slab.fill(0)
  const original = lite.decode(expected, label)
  assert.equal(decoded, original, label + ' decode ' + id)
  return { actual, expected, decoded, original }
}

function checkRetained(rows) {
  assert.equal(new Set(rows.map(({ actual }) => actual)).size, rows.length)
  // If two results overlap, modifying one will corrupt another live result.
  for (let i = 0; i < rows.length; i += 2) {
    const { actual, expected } = rows[i]
    assert(actual.equals(expected))
    actual.fill(i & 255)
    expected.fill(i & 255)
  }
  for (const { actual, expected, decoded, original } of rows) {
    assert(actual.equals(expected))
    assert.equal(decoded, original)
  }
}

let serial = 0
for (const [scale, count] of [
  [1, 4096],
  [1000, 32],
]) {
  const start = serial
  for (let batch = 0; batch < 16; batch++) {
    const rows = []
    for (let i = 0; i < count; i++) {
      for (let j = 0; j < labels.length; j++) {
        const label = labels[(j + i + batch) % labels.length]
        rows.push(convert(label, samples[label].length * scale, serial++))
      }
    }
    checkRetained(rows)
  }
  console.log(
    serial - start,
    scale === 1 ? 'unique short messages' : 'unique long messages',
    'passed retention and mutation checks',
  )
}
