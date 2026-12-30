// Exhaustive, deterministic checks against the pinned npm distribution.
import assert from 'node:assert/strict'
import lite from 'iconv-lite'
import iconv from '@fengmk2/iconv'

function compare(label, expected, actual) {
  if (expected === actual || (Buffer.isBuffer(expected) && expected.equals(actual))) return
  let index = 0
  while (index < expected.length && expected[index] === actual[index]) index++
  const slice = (value) => value.slice(Math.max(0, index - 6), index + 10)
  assert.deepEqual(slice(actual), slice(expected), label + ' near output offset ' + index)
  assert.fail(label + ' output length differs')
}

const all = lite.getEncodings()
assert.deepEqual(iconv.getEncodings(), all)
const multibyte = ['gbk', 'gb18030', 'cp936', 'cp949', 'cp950', 'shiftjis', 'big5hkscs', 'eucjp']
const single = all.filter((label) => lite.encodings[label]?.type === '_sbcs')
const bytes = Buffer.from(Array.from({ length: 256 }, (_, i) => i))
for (const label of single) {
  compare(label, lite.decode(bytes, label), iconv.decode(bytes, label))
  for (let size = 1; size <= 33; size++) {
    for (let i = 0; i < bytes.length; i += size) {
      const part = bytes.subarray(i, i + size)
      compare(label, lite.decode(part, label), iconv.decode(part, label))
    }
  }
}
console.log(single.length, 'single-byte codecs × all 256 bytes')

// Every single-byte codec must replace a valid pair once, including
// where it crosses a vector, retry window or streaming boundary.
for (const label of single) {
  for (const length of [63, 64, 65, 319, 320, 321, 511, 512, 513, 1025]) {
    const context = lite.decode(bytes, label).repeat(5).slice(0, length)
    for (let start = 0; start < 32; start++) {
      const offset = length - (start + 2)
      const text = context.slice(0, offset) + '🎾A\udfffB\ud800C' + context.slice(offset)
      const options = start % 2 ? { defaultCharByte: start * 8 + 7 } : undefined
      const expected = lite.encode(text, label, options)
      compare(label, expected, iconv.encode(text, label, options))
      const encoder = iconv.getEncoder(label, options)
      const left = encoder.write(text.slice(0, offset + 1))
      const right = encoder.write(text.slice(offset + 1))
      compare(label, expected, Buffer.concat([left, right, encoder.end() ?? Buffer.alloc(0)]))
    }
  }
}
console.log(single.length, 'single-byte codecs with split surrogate pairs and custom replacements')

for (const label of multibyte) {
  // Delimit pairs with NUL, then repeat without delimiters to exercise reprocessing.
  for (const width of [2, 3]) {
    const input = Buffer.alloc(65536 * width)
    for (let pair = 0; pair < 65536; pair++) input.writeUInt16BE(pair, pair * width)
    for (const options of [undefined, { defaultCharUnicode: '<err>' }]) {
      compare(label, lite.decode(input, label, options), iconv.decode(input, label, options))
    }
  }
}
console.log(multibyte.length, 'multibyte codecs × all 65,536 byte pairs')

// Keep each pair in its own call. This exercises the tiny reader with a
// nonzero view offset, with and without an ASCII prefix and suffix. Mutate
// the same views so every call has to inspect the current bytes.
const tiny = Buffer.alloc(12, 0x61)
const pairOnly = tiny.subarray(5, 7)
const surrounded = tiny.subarray(2, 10)
for (const label of [...multibyte, 'utf8']) {
  for (let pair = 0; pair < 65536; pair++) {
    tiny.writeUInt16BE(pair, 5)
    compare(label, lite.decode(pairOnly, label), iconv.decode(pairOnly, label))
    compare(label, lite.decode(surrounded, label), iconv.decode(surrounded, label))
  }
}
console.log(multibyte.length + 1, 'codecs × all 65,536 pairs as short messages')

// Try every lead and trail inside a longer view. The pair moves across
// vector boundaries, including both ends of an otherwise ASCII record.
const record = Buffer.alloc(72, 0x61).subarray(3, 68)
for (const label of [...multibyte, 'utf8']) {
  for (let pair = 0; pair < 65536; pair++) {
    const at = (pair ^ (pair >>> 8)) & 63
    record.writeUInt16BE(pair, at)
    compare(label, lite.decode(record, label), iconv.decode(record, label))
    record.writeUInt16BE(0x6161, at)
  }
}
console.log(multibyte.length + 1, 'codecs × all 65,536 pairs inside 65-byte views')

// Every pattern of ASCII bytes and valid double-byte characters in the
// short reader. Write into a reused, offset view to exercise exact bounds.
{
  const storage = Buffer.alloc(35, 0xff)
  for (const label of multibyte) {
    const pair = lite.encode('中', label)
    assert.equal(pair.length, 2)
    for (let mask = 0; mask < 65536; mask++) {
      let end = 1
      for (let bit = 0; bit < 16; bit++) {
        if (mask & (1 << bit)) {
          storage[end++] = pair[0]
          storage[end++] = pair[1]
        } else storage[end++] = 65 + bit
      }
      const view = storage.subarray(1, end)
      compare(label, lite.decode(view, label), iconv.decode(view, label))
    }
  }
}
console.log(multibyte.length, 'multibyte codecs × all 65,536 short character-width patterns')

// Check the boundary between single-byte table steps and the native state
// machine. A decoder must also reset after flushing an incomplete character.
const oneByte = Array.from(bytes, (b) => Uint8Array.of(b))
for (const label of multibyte) {
  const reference = lite.getDecoder(label)
  const stream = iconv.getDecoder(label)
  for (const first of oneByte) {
    for (const last of oneByte) {
      compare(label, reference.write(first), stream.write(first))
      compare(label, reference.write(last), stream.write(last))
      assert.equal(stream.end(), reference.end(), label)
    }
  }
}
console.log(multibyte.length, 'multibyte codecs × all 65,536 pairs in separate writes')

// Every scalar, one byte per write. Exercise incomplete sequences and
// decoder reuse separately, including invalid second-byte ranges.
{
  const label = 'utf8'
  const reference = lite.getDecoder(label)
  const stream = iconv.getDecoder(label)
  function check(input) {
    for (const byte of input) compare(label, reference.write(oneByte[byte]), stream.write(oneByte[byte]))
    assert.equal(stream.end(), reference.end(), label)
  }
  const short = Buffer.alloc(10, 0x78)
  const middle = short.subarray(1, 9)
  for (let cp = 0; cp <= 0x10ffff; cp++) {
    // Put each scalar (or a lone surrogate) in a short mixed string,
    // rotating its position within the four-unit UTF-8 writer.
    const scalar = String.fromCodePoint(cp)
    const text = 'ab界'.slice(0, cp & 3) + scalar + 'é東京Z'
    compare(label, lite.encode(text, label), iconv.encode(text, label))
    if (cp >= 0xd800 && cp < 0xe000) continue
    const input = Buffer.from(scalar)
    check(input)
    compare(label, lite.decode(input, label), iconv.decode(input, label))
    if (cp >= 0x10000) {
      // Exercise both surrogate positions, including after three ASCII
      // units and at the end of a view with a nonzero byte offset.
      middle.fill(0x78)
      middle.set(input, cp % 5)
      compare(label, lite.decode(middle, label), iconv.decode(middle, label))
      middle.set(input, 0)
      middle.set(input, 4)
      compare(label, lite.decode(middle, label), iconv.decode(middle, label))
    }
  }
  for (const a of bytes) for (const b of bytes) check([a, b])
  const boundaries = [0, 0x7f, 0x80, 0x8f, 0x90, 0x9f, 0xa0, 0xbf, 0xc0, 0xc2, 0xed, 0xf4, 0xff]
  for (const a of [0xc0, 0xc2, 0xdf, 0xe0, 0xe1, 0xed, 0xef, 0xf0, 0xf1, 0xf4, 0xf5]) {
    for (const b of boundaries)
      for (const c of boundaries)
        for (const d of boundaries) {
          const input = Buffer.from([a, b, c, d])
          check(input)
          compare(label, lite.decode(input, label), iconv.decode(input, label))
        }
  }
}
console.log('All UTF-8 scalars, all byte pairs and malformed boundary cases in one-shot and separate writes')

// Cross the boundary between dense pairs, short ASCII separators and
// irregular text. Each chunk can split a character or a vector block.
for (const label of multibyte) {
  const alphabet = Array.from('日月人山水天文字世界金火木花鳥東西南北中大海雨').filter((ch) => {
    const bytes = lite.encode(ch, label)
    return bytes.length === 2 && lite.decode(bytes, label) === ch
  })
  assert(alphabet.length >= 8)
  const runs = [65, 8, 15, 16, 17, 31, 32, 33, 7, 128]
  const body = runs.map((n, index) =>
    Array.from({ length: n }, (_, i) => alphabet[(i * 7 + index) % alphabet.length]).join(''),
  )
  for (const length of [0, 1, 7, 15, 16, 17, 32]) {
    const text = '#'.repeat(length) + body.join(' / ') + ' 1234'
    const input = lite.encode(text, label)
    compare(label, text, iconv.decode(input, label))
    for (const size of [15, 16, 31, 32, 33, 64, 127, 256]) {
      const stream = iconv.getDecoder(label)
      let decoded = ''
      for (let pos = 0; pos < input.length; pos += size) decoded += stream.write(input.subarray(pos, pos + size))
      compare(label, text, decoded + (stream.end() ?? ''))
    }
  }
}
console.log(multibyte.length, 'multibyte codecs with alternating dense and mixed runs')

// Exercise the optimized comparisons on either side of each vector block,
// the short-string threshold, and the limit on retained scratch storage.
for (const label of ['gbk', 'big5', 'utf8', 'windows1251']) {
  for (const length of [1024, 8192, 32768, 65536, 65568]) {
    const text = 'A中ab'.repeat(length / 4)
    const bytes = lite.encode(text, label)
    compare(label, bytes, iconv.encode(text, label))
    compare(label, lite.decode(bytes, label), iconv.decode(bytes, label))
    for (const offset of [1, 127, 128, 129, 255, 256, 257, length / 2, length - 1]) {
      const changed = text.slice(0, offset) + 'Q' + text.slice(offset + 1)
      compare(label, lite.encode(changed, label), iconv.encode(changed, label))
      const mutated = Buffer.from(bytes)
      mutated[offset] ^= 0x40
      compare(label, lite.decode(mutated, label), iconv.decode(mutated, label))
    }
  }
}
console.log('Repeated and near-repeated inputs across block and allocation boundaries')

const bmp = []
for (let first = 0; first < 65536; first += 4096) {
  bmp.push(String.fromCharCode(...Array.from({ length: 4096 }, (_, i) => first + i)))
}
const text = bmp.join('')
for (const label of [
  ...single,
  ...multibyte,
  'cesu8',
  'iso2022jp',
  'utf8',
  'utf16le',
  'utf16be',
  'utf32le',
  'utf32be',
  'utf7',
  'utf7imap',
]) {
  for (const options of [undefined, { defaultCharByte: 33, encodeLegacyChars: true }]) {
    compare(label, lite.encode(text, label, options), iconv.encode(text, label, options))
  }
}
console.log('All BMP code units, with and without encodeLegacyChars')

// Exercise the short writers separately. A missing BMP mapping must enter the
// same fallback as the native loop, even if the previous bytes were written.
for (const label of [...single, ...multibyte]) {
  for (let i = 0; i < 65536; i += 16) {
    const part = text.slice(i, i + 16)
    compare(label, lite.encode(part, label), iconv.encode(part, label))
  }
}
for (const label of multibyte) {
  for (let i = 0; i < 65536; ++i) {
    const part = 'A' + text[i] + 'B'
    compare(label, lite.encode(part, label), iconv.encode(part, label))
  }
}
console.log('All BMP code units through short single-byte and multibyte writers')

for (let start = 0x10000; start <= 0x10ffff; start += 4096) {
  const text = String.fromCodePoint(...Array.from({ length: 4096 }, (_, i) => start + i))
  for (const label of ['gb18030', 'gbk', 'big5hkscs']) {
    for (const options of [undefined, { encodeLegacyChars: true }]) {
      const expected = lite.encode(text, label, options)
      compare(label + ' U+' + start.toString(16), expected, iconv.encode(text, label, options))
      compare(label, lite.decode(expected, label), iconv.decode(expected, label))
    }
  }
}
console.log('All supplementary code points for GB18030, GBK and Big5-HKSCS')

// Every syntactically valid four-byte pointer, including the two unassigned ranges.
for (let lead = 0x81; lead <= 0xfe; lead++) {
  const buf = Buffer.alloc(12600 * 4)
  let offset = 0
  for (let b = 0x30; b <= 0x39; b++) {
    for (let c = 0x81; c <= 0xfe; c++) {
      for (let d = 0x30; d <= 0x39; d++) {
        buf[offset++] = lead
        buf[offset++] = b
        buf[offset++] = c
        buf[offset++] = d
      }
    }
  }
  for (const label of ['gb18030', 'gbk']) {
    const expected = lite.decode(buf, label)
    compare(label, expected, iconv.decode(buf, label))
    const stream = iconv.getDecoder(label)
    // An odd chunk size tests each of the four possible split positions.
    const chunks = []
    for (let i = 0; i < buf.length; i += 7) chunks.push(stream.write(buf.subarray(i, i + 7)))
    chunks.push(stream.end())
    compare(label, expected, chunks.join(''))
  }
}
console.log('All 1,587,600 four-byte pointers for GB18030 and GBK, whole and in chunks')
