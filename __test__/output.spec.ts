import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import { it } from 'vitest'
import reference from 'iconv-lite'
import iconv from '@fengmk2/iconv'
import * as native from '../index.js'
import { mappedReader, encodeShort, singleByteId, multibyteNames } from '../index.js'

const adapter: typeof import('../src/string-view.js') = createRequire(import.meta.url)(
  '../dist/portable/lib/string-view.js',
)

it('packs every eight-character width pattern and falls back after a complete group', () => {
  for (const label of multibyteNames()) {
    assert.equal(reference.encode('中', label).length, 2, label)
    const keep = []
    for (let mask = 0; mask < 256; mask++) {
      const group = Array.from({ length: 8 }, (_, i) => (mask & (1 << i) ? '中' : String.fromCharCode(65 + i))).join('')
      const text = group + group + '人MZ'.slice(0, mask & 3)
      const bytes = iconv.encode(text, label)
      keep.push({ bytes, text })
      const at = 8 + (mask & 7)
      const extra = ['\0', '\udfff', '🙂', '€'][(mask >>> 3) & 3]
      const mixed = text.slice(0, at) + extra + text.slice(at + 1)
      assert.deepEqual(iconv.encode(mixed, label), reference.encode(mixed, label), label)
    }
    for (const { bytes, text } of keep) assert.deepEqual(bytes, reference.encode(text, label), label)
  }
})

it('keeps NUL, substitution and supplementary mappings across short writer boundaries', () => {
  const prefix = 'ab中cde中fg中hi'.repeat(2)
  for (const label of multibyteNames()) {
    for (const length of [1, 2, 7, 8, 9, 12, 13, 16, 19, 20, 21]) {
      for (const extra of ['\0', '𠂊', '🙂', '\ud801', '\udfff', '\ud801\ud802\udfff', '☃', '\ufffd']) {
        for (let pos = 0; pos <= length - extra.length; pos++) {
          const text = prefix.slice(0, pos) + extra + prefix.slice(pos + extra.length, length)
          assert.deepEqual(iconv.encode(text, label), reference.encode(text, label), label)
        }
      }
    }
    for (const extra of ['\0', '𠂊', '🙂', '☃', '\ud801', '\udfff', 'Ê\u030c']) {
      const text = 'a中cde中f' + extra + 'Z'
      for (const options of [{ defaultCharByte: 0 }, { defaultCharByte: 0xfe }, { encodeLegacyChars: true }]) {
        assert.deepEqual(iconv.encode(text, label, options), reference.encode(text, label, options), label)
      }
    }
  }
})

it('checks the full string when a non-ASCII character is outside the sample', () => {
  for (const label of ['utf8', 'windows-1251', 'gbk', 'gb18030', 'big5', 'eucjp', 'shiftjis']) {
    for (const n of [15, 16, 19, 20, 21, 31, 32, 33, 63, 64, 65, 127, 128, 129, 191, 192, 193]) {
      const ascii = 'x'.repeat(n)
      for (const value of ['中', '€', 'ё', 'ｱ', '𠂊', '🎾', '\ud800', '\udcff', '\0']) {
        for (const pos of [1, n >>> 1, n - 3]) {
          const text = ascii.slice(0, pos) + value + ascii.slice(pos + value.length)
          const bytes = iconv.encode(text, label)
          assert.deepEqual(bytes, reference.encode(text, label), label)
          assert.equal(Object.getPrototypeOf(bytes), Buffer.prototype)
        }
      }
    }
  }
})

it('preserves wide characters before, inside and outside long ASCII probe windows', () => {
  for (const n of [4095, 4096, 4097, 8191, 8192, 8193, 12288, 48000]) {
    const record = 'Request id 12345, path /users/98765, '
    const ascii = record.repeat(Math.ceil(n / record.length)).slice(0, n)
    const mid = n >>> 1
    for (const offset of [127, 512, mid - 1, mid, mid + 137, n - (n >>> 4), n - 257, n - 16]) {
      for (const value of ['\u0100', '中文ё😀', '\ud800', '€']) {
        const text = ascii.slice(0, offset) + value + ascii.slice(offset + value.length)
        for (const label of ['utf8', 'windows-1251', 'gbk', 'big5', 'gb18030']) {
          assert.deepEqual(iconv.encode(text, label), reference.encode(text, label), `${label}/${n}/${offset}`)
        }
      }
    }
  }
})

it('retains UTF-8 output from sliced strings with long ASCII headers and mixed bodies', () => {
  const held: [Buffer, string][] = []
  for (const size of [8191, 8192, 8193, 12287, 12288, 12289, 37410]) {
    for (const body of ['id=12469\n', 'Montréal', '中文😀,Москва', 'α\ud800Б\udfff🙂']) {
      const header = 'X-Request-ID: ' + 'a'.repeat(521)
      const value = header + body.repeat(Math.ceil(size / body.length))
      const slice = ('skip-' + value + '-skip').slice(5, size + 5)
      const bytes = iconv.encode(slice, 'utf8')
      assert.equal(Object.getPrototypeOf(bytes), Buffer.prototype)
      held.push([bytes, slice])
    }
  }
  for (const [bytes, text] of held) assert.deepEqual(bytes, reference.encode(text, 'utf8'))
})

it('validates every byte after sustained ASCII or wide input', () => {
  for (const label of ['utf8', 'windows-1251', 'gbk', 'big5', 'gb18030']) {
    for (const size of [21, 32, 48, 192]) {
      const run = (unit: string) => {
        for (let i = 0; i < 65; i++) {
          const text = String(i).padStart(size, unit)
          assert.deepEqual(iconv.encode(text, label), reference.encode(text, label), label)
        }
      }
      run('中')
      run('A')
      for (const symbol of ['é', 'Ж', '中', '🌐', '\ud800', '\u0000']) {
        const text = 'A' + symbol + 'b'.repeat(size - 1 - symbol.length)
        assert.deepEqual(iconv.encode(text, label), reference.encode(text, label), label)
        run('C')
      }
    }
  }
})

it('does not expose a discarded UTF-8 probe behind a short result', () => {
  const input = 'A🎾' + 'a'.repeat(45)
  const result = iconv.encode(input, 'windows-1251')
  assert.deepEqual(result, reference.encode(input, 'windows-1251'))
  const n = Buffer.byteLength(input) - result.length
  assert.deepEqual(new Uint8Array(result.buffer, result.byteOffset + result.length, n), new Uint8Array(n))
})

it('preserves earlier buffers through transfer attempts and pool rollover', () => {
  const label = 'gbk'
  const first = iconv.encode('独立的结果', label)
  const expected = Buffer.from(first)
  const second = iconv.encode('正在运输', label)
  const expectedSecond = Buffer.from(second)
  assert.notEqual(first, second)
  try {
    structuredClone(first.buffer, { transfer: [first.buffer] })
  } catch (error) {
    // Older releases clone a non-transferable buffer. Newer ones reject the transfer.
    assert.equal((error as Error).name, 'DataCloneError')
  }
  for (let i = 0; i < 1024; i++) iconv.encode('第' + i + '条消息已送达', label).fill(0)
  assert.deepEqual(first, expected)
  assert.deepEqual(second, expectedSecond)
  first.fill(0)
  assert.deepEqual(second, expectedSecond)
})

it('obtains a fresh slab if the runtime allows a caller to detach a marked ArrayBuffer', () => {
  for (const method of ['transfer', 'transferToFixedLength'] as const) {
    const input = '独立的传输测试消息'.repeat(4)
    const bytes = iconv.encode(input, 'gbk')
    const storage = bytes.buffer as ArrayBuffer
    if (typeof storage[method] !== 'function') continue
    const offset = bytes.byteOffset
    const expected = reference.encode(input, 'gbk')
    try {
      // Node 22 allows direct transfers even after markAsUntransferable.
      const moved = storage[method]()
      assert.deepEqual(Buffer.from(moved, offset, expected.length), expected)
      assert.equal(storage.byteLength, 0)
    } catch (error) {
      // Runtimes can also reject the transfer and keep the original live.
      assert(error instanceof TypeError)
      assert.deepEqual(bytes, expected)
    }
    for (const label of ['gbk', 'utf8', 'windows-1251', 'big5']) {
      const actual = iconv.encode(input, label)
      assert.deepEqual(actual, reference.encode(input, label))
      if (storage.byteLength === 0) assert.notEqual(actual.buffer, storage)
    }
  }
})

it('checks the complete input and the destination before writing past the slab header', () => {
  const labels = multibyteNames()
  const offset = 11
  const storage = new ArrayBuffer(8)
  for (const label of ['utf8', ...labels]) {
    const id = label === 'utf8' ? 8 : labels.indexOf(label)
    const width = label === 'utf8' ? 3 : label === 'gb18030' ? 4 : 2
    for (const n of [0, 1, 16, 48, 128, 129, 191, 192, 193, 194, 255]) {
      const text = '中€A👋あ\0'.repeat(n).slice(0, n)
      const cap = n * width
      const target = new ArrayBuffer(offset + cap + 1)
      const bytes = new Uint8Array(target).fill(0x5a)
      const view = new DataView(target)
      view.setUint32(0, (offset << 8) | id, true)
      if (n > 192) {
        assert.throws(() => encodeShort(text, target), /192 UTF-16 units/)
        assert(bytes.subarray(4).every((b) => b === 0x5a))
      } else {
        const written = encodeShort(text, target)
        assert(written <= cap)
        assert.deepEqual(Buffer.from(target, offset, written), reference.encode(text, label))
        assert.equal(view.getUint32(0, true), 0)
        assert(bytes.subarray(4, offset).every((b) => b === 0x5a))
        assert(bytes.subarray(offset + cap).every((b) => b === 0x5a))
        view.setUint32(0, ((offset + 2) << 8) | id, true)
        assert.throws(() => encodeShort(text, target), /Invalid output size/)
      }
      assert.deepEqual(iconv.encode(text, label), reference.encode(text, label), label)
    }
  }
  for (const pos of [0, 1, 4, 7, 0xffffff]) {
    new DataView(storage).setUint32(0, pos << 8, true)
    assert.throws(() => encodeShort('', storage), /Invalid output size/)
  }
  for (const id of [9, 15, 255]) {
    new DataView(storage).setUint32(0, (8 << 8) | id, true)
    assert.throws(() => encodeShort('', storage), /Invalid codec/)
  }
  for (let i = 0; i < 8; i++) assert.throws(() => encodeShort('', new ArrayBuffer(i)), /Invalid output size/)
  structuredClone(storage, { transfer: [storage] })
  assert.throws(() => encodeShort('a', storage))
  assert.throws(() => encodeShort('a', new SharedArrayBuffer(12) as unknown as ArrayBuffer), /Expected ArrayBuffer/)
})

it('keeps exact and rounded destinations equivalent for every partial vector', () => {
  const multi = multibyteNames()
  for (const label of ['utf8', 'windows-1251', 'windows-1252', 'koi8-r', 'iso-8859-7', ...multi]) {
    const codec = reference.getCodec(label)
    const index = multi.indexOf(label)
    const id =
      index >= 0
        ? index
        : label === 'utf8'
          ? 8
          : singleByteId(Reflect.get(codec, 'encodeBuf'), Reflect.get(codec, 'decodeBuf'))
    const width = label === 'utf8' ? 3 : label === 'gb18030' ? 4 : index >= 0 ? 2 : 1
    const prefix = 'Рейс №35/Ελλάδα é漢字😀\0'.repeat(12)
    for (let n = 1; n <= 192; n++) {
      for (const ending of ['\0', 'é', '\ud800', '\udfff', '\ud83d\ude00']) {
        const text = (prefix.slice(0, n) + ending).slice(-n)
        const expected = reference.encode(text, label)
        assert.deepEqual(iconv.encode(text, label), expected, label)
        const rounded = (n + 15) & ~15
        for (const capacity of [n, rounded]) {
          const offset = 16
          const storage = new ArrayBuffer(offset + capacity * width)
          const bytes = new Uint8Array(storage).fill(0x5a)
          const header = new DataView(storage)
          for (const writer of new Set([encodeShort, adapter.writeShort])) {
            bytes.fill(0x5a)
            header.setUint32(0, (offset << 8) | id, true)
            const length = writer(text, storage)
            assert.equal(length, expected.length)
            assert.deepEqual(Buffer.from(storage, offset, length), expected, label)
            assert.equal(header.getUint32(0, true), 0)
            assert(bytes.subarray(4, offset).every((v) => v === 0x5a))
          }
        }
      }
    }
  }
})

it('uses compiled single-byte tables only on an exact match in both directions', () => {
  const all = Buffer.from(Array.from({ length: 256 }, (_, i) => i))
  const target = new ArrayBuffer(200)
  const slot = new DataView(target)
  let checked = 0
  for (const label of reference.getEncodings()) {
    const codec = reference.getCodec(label)
    const encode: Uint16Array = Reflect.get(codec, 'encodeBuf')
    const decode: Uint16Array = Reflect.get(codec, 'decodeBuf')
    if (!encode || !decode) continue
    const id = singleByteId(encode, decode)
    assert(id >= 16 && id <= 255, label)
    const read = mappedReader(id)
    assert.equal(read(all), reference.decode(all, label), label)
    for (let n = 0; n <= 16; n++) {
      const submitted = all.subarray(173, 173 + n)
      assert.equal(iconv.decode(submitted, label), reference.decode(submitted, label), label)
    }
    for (const start of [0, 64, 127, 128, 169, 193, 224]) {
      const submitted = all.subarray(start, start + 128)
      assert.equal(read(submitted), reference.decode(submitted, label), label)
    }
    const chars = reference.decode(all, label)
    for (const n of [17, 32, 33, 48, 95, 96, 97, 191, 192]) {
      const messages = [chars.slice(0, n), chars.slice(-n), ('\ud800😀\0\udfff中' + chars).slice(0, n)]
      for (const text of messages) {
        slot.setUint32(0, (8 << 8) | id, true)
        const length = encodeShort(text, target)
        const expected = reference.encode(text, label)
        assert.deepEqual(Buffer.from(target, 8, length), expected, label)
        assert.deepEqual(iconv.encode(text, label), expected, label)
        assert.equal(iconv.decode(expected, label), reference.decode(expected, label), label)
      }
    }
    const altered = encode.slice()
    altered[0xffff] ^= 1
    assert.equal(singleByteId(altered, decode), -1)
    const changed = decode.slice()
    changed[0] ^= 1
    assert.equal(singleByteId(encode, changed), -1)
    checked++
  }
  assert.equal(checked, 82)
  assert.throws(() => mappedReader(0), /Invalid codec/)
  assert.throws(() => mappedReader(255), /Invalid codec/)
})

it('clears the reserved prefix while alternating encodings and retaining outputs', () => {
  const held: Array<[Buffer, Buffer]> = []
  const labels = ['gbk', 'utf8', 'windows-1251', 'big5', ...multibyteNames()]
  for (let i = 0; i < 2500; i++) {
    const label = labels[i % labels.length]
    const text = '张' + i + 'Ж😀テスト'.repeat(6 + (i % 24))
    const bytes = iconv.encode(text, label)
    assert.equal(bytes.byteOffset % 8, 0)
    assert(bytes.byteOffset >= 8)
    assert.equal(new DataView(bytes.buffer).getUint32(0, true), 0)
    held.push([bytes, reference.encode(text, label)])
  }
  for (const [actual, expected] of held) {
    assert.deepEqual(actual, expected)
    actual.fill(0)
  }
})

it('reads only the bytes in the supplied view for native one-shot decoders', () => {
  for (const label of ['windows-1251', 'gbk', 'big5', 'utf8', 'eucjp', 'shiftjis', 'gb18030']) {
    for (const text of ['', 'A'.repeat(32), 'Привет 中文🙂', 'Aa你你的é'.repeat(43)]) {
      const bytes = reference.encode(text, label)
      const expected = reference.decode(bytes, label)
      for (const ArrayType of [ArrayBuffer, SharedArrayBuffer]) {
        const storage = new ArrayType(bytes.length + 17)
        new Uint8Array(storage).fill(0xee)
        const view = new Uint8Array(storage, 7, bytes.length)
        view.set(bytes)
        assert.equal(iconv.decode(view, label), expected)
        assert.equal(iconv.decode(Buffer.from(storage, 7, bytes.length), label), expected)
        if (storage instanceof ArrayBuffer) {
          structuredClone(storage, { transfer: [storage] })
          assert.equal(iconv.decode(view, label), reference.decode(view, label))
        }
      }
    }
  }
})

it('checks the real backing store before reading a shared view in native code', () => {
  const single = reference.getCodec('windows-1251')
  const id = singleByteId(Reflect.get(single, 'encodeBuf'), Reflect.get(single, 'decodeBuf'))
  const readers = [
    native.decodeGbk,
    native.decodeGb18030,
    native.decodeCp936,
    native.decodeCp949,
    native.decodeCp950,
    native.decodeShiftjis,
    native.decodeBig5,
    native.decodeEucjp,
  ]
  const names = multibyteNames()
  assert.equal(readers.length, names.length)
  const regular = Buffer.from(Array.from({ length: 117 }, (_, i) => (i * 197 + 163) & 255))
  const store = new SharedArrayBuffer(regular.length + 17)
  for (const bytes of [new Uint8Array(store, 7, regular.length), Buffer.from(store, 7, regular.length)]) {
    // A JS property can be shadowed. It must not change the native memory check.
    Object.defineProperty(bytes, 'buffer', { value: new ArrayBuffer(regular.length) })
    bytes.fill(65)
    for (const read of [mappedReader(id), native.decodeUtf8, native.decodeUtf8Lossy, ...readers]) {
      assert.equal(read(bytes), null)
    }
    assert.equal(native.decodeCompleteChunk(bytes, 0), null)
    bytes.set(regular)
    for (const [i, read] of readers.entries()) {
      assert.equal(read(regular), reference.decode(regular, names[i]), names[i])
    }
    for (const label of [...names, 'utf8', 'windows-1251']) {
      assert.equal(iconv.decode(bytes, label), reference.decode(regular, label), label)
      const a = iconv.getDecoder(label)
      const b = reference.getDecoder(label)
      assert.equal(a.write(bytes), b.write(regular), label)
      assert.equal(a.end(), b.end(), label)
    }
  }
})

it('handles changes to the length of fixed and tracking views between calls', () => {
  const storage = new ArrayBuffer(64, { maxByteLength: 128 })
  if (typeof storage.resize !== 'function') return
  const tracking = new Uint8Array(storage, 4)
  const fixed = new Uint8Array(storage, 4, 32)
  for (const size of [64, 13, 12, 4, 0, 128]) {
    storage.resize(size)
    for (const bytes of [tracking, fixed]) {
      for (let i = 0; i < bytes.length; i++) bytes[i] = i + 128
      for (const label of [...multibyteNames(), 'utf8', 'windows-1251']) {
        assert.equal(iconv.decode(bytes, label), reference.decode(bytes, label), label)
      }
    }
  }
})

it('replays rejected tiny reads from the start, including partial and expanding sequences', () => {
  for (const [label, hex] of [
    ['gb18030', '90308130'],
    ['gbk', '81308130'],
    ['big5', '8862'],
    ['big5', '8745'],
    ['shiftjis', 'a690a2'],
    ['eucjp', '8fa2af'],
    ['utf8', 'efbbbfefbbbf'],
    ['utf8', 'c2a2'],
    ['utf8', 'e282ac'],
    ['utf8', 'f09f9880'],
    ['utf8', 'f0808080'],
    ['utf8', 'edb080'],
    ['utf8', 'f4908080'],
    ['utf8', 'e04180'],
    ['utf8', 'c080'],
  ]) {
    const seq = Buffer.from(hex, 'hex')
    for (let prefix = 0; prefix <= 33; prefix++) {
      for (let end = 1; end <= seq.length; end++) {
        const bytes = Buffer.concat([Buffer.alloc(prefix + 1, 65), seq.subarray(0, end), Buffer.from([66])])
        for (const n of [bytes.length - 1, bytes.length]) {
          const part = bytes.subarray(1, n)
          assert.equal(iconv.decode(part, label), reference.decode(part, label), label + ' ' + part.toString('hex'))
        }
      }
    }
  }
})

it('switches between writers without retaining any converted values', () => {
  for (const label of ['utf8', 'big5', 'windows-1251', 'gbk', 'eucjp', 'gb18030']) {
    const saved: Array<[Buffer, Buffer]> = []
    for (let i = 0; i < 512; i++) {
      const prefix = i.toString().padStart(3, '0')
      const body = ['繁體中文', '中文测试', '漢字', '東京', 'first', 'Aé', 'x', '😀', '\ud800', '\0'][i % 10]
      const text = (prefix + body.padEnd(45, 'x')).slice(0, 48)
      const first = iconv.encode(text, label)
      const expected = reference.encode(text, label)
      assert.deepEqual(first, expected)
      first.fill(0)
      const second = iconv.encode(text, label)
      assert.notEqual(first, second)
      assert.deepEqual(second, expected)
      saved.push([second, expected])
    }
    for (const [actual, expected] of saved) assert.deepEqual(actual, expected)
  }
})

it('encodes UTF-8 boundaries and lone surrogates at every short position', () => {
  const symbols = [
    '\0',
    '\x7f',
    '\x80',
    '\u07ff',
    '\u0800',
    '\ud7ff',
    '\ue000',
    '\uffff',
    '\u{10000}',
    '\u{10ffff}',
    '\ud800',
    '\udfff',
    '\ud800\ud800\udc00',
    '\udfff\ud800',
  ]
  const held: [Buffer, string][] = []
  for (let n = 1; n <= 21; n++) {
    for (let i = 0; i < n; i++) {
      for (const symbol of symbols) {
        const input = ('x'.repeat(i) + symbol + 'y'.repeat(n)).slice(0, n)
        held.push([iconv.encode(input, 'utf8'), input])
      }
    }
  }
  for (const [bytes, input] of held) assert.deepEqual(bytes, reference.encode(input, 'utf8'))
})

it('does not pair a trailing high surrogate with data outside a UTF-16 slice', () => {
  const prefix = 'x'.repeat(11)
  const input = (prefix + '\ud800\ud800\udc00suffix').slice(0, 13)
  const expected = Buffer.from(prefix + '\ufffd\ufffd')
  // Exercise the optimized writer as well as the initial calls.
  for (let i = 0; i < 32768; i++) assert.deepEqual(iconv.encode(input, 'utf8'), expected)
})

it('reserves the final UTF-8 store through a slab rollover', () => {
  const inputs = ['測'.repeat(8), '例'.repeat(12), '例'.repeat(7) + '\ud800', '\udc00測🙂\u07ff\u0080本']
  const held = []
  const slabs = new Set()
  for (let i = 0; i < 4096; i++) {
    const input = inputs[i & 3]
    const bytes = iconv.encode(input, 'utf8')
    slabs.add(bytes.buffer)
    assert.deepEqual(bytes, Buffer.from(input))
    bytes.fill(i & 255)
    held.push(bytes)
  }
  assert(slabs.size > 1)
  for (const [i, bytes] of held.entries()) assert(bytes.every((b) => b === (i & 255)))
})

it('checks the full Unicode value when Cyrillic text switches punctuation ranges', () => {
  const ranges = ['№™', '„“', '«»', '¿¡', 'Ґї', 'ːˑ', '\ufffe\uffff', '\udbff\udfff']
  for (const label of ['windows-1251', 'pt154', 'rk1048']) {
    for (const punctuation of ranges) {
      const blocks = Array.from({ length: 32 }, (_, index) => {
        const current = index < 9 ? punctuation : ranges[index % ranges.length]
        const body = String(index) + ' Ваш поезд в Москву ' + current + ' ёж '
        return body.padEnd(64, 'АБВГД')
      })
      const text = blocks.join('') + '\ud800'
      for (const options of [undefined, { defaultCharByte: 0 }, { defaultCharByte: 0xfe }]) {
        const bytes = reference.encode(text, label, options)
        assert.deepEqual(iconv.encode(text, label, options), bytes, label)
        assert.equal(iconv.decode(bytes, label), reference.decode(bytes, label), label)
      }
    }
  }
})

it('encodes all Latin-1 values including control bytes and mixed-width tails', () => {
  const names = multibyteNames()
  const labels = new Map(names.map((name, id) => [name, id]))
  const sample = Buffer.from(Array.from({ length: 576 }, (_, i) => i & 255))
  for (const label of reference.getEncodings()) {
    const codec = reference.getCodec(label)
    const encode = Reflect.get(codec, 'encodeBuf')
    if (!encode) continue
    const id = singleByteId(encode, Reflect.get(codec, 'decodeBuf'))
    if (Reflect.get(codec, 'asciiCompatible')) labels.set(label, id)
    else assert.throws(() => native.remapNarrow(Buffer.from('ABC'), id), /Invalid codec/)
  }
  for (const [label, id] of labels) {
    const width = label === 'gb18030' ? 4 : id < names.length ? 2 : 1
    for (let i = 0; i < 16; i++) {
      const text = sample.toString('latin1', i, 512 + 2 * i)
      const expected = reference.encode(text, label)
      assert.deepEqual(iconv.encode(text, label), expected, label)
      if (width === 1) {
        const out = Buffer.alloc(text.length + 40, 0x9d)
        const start = i + 1
        const view = out.subarray(start, start + text.length)
        view.write(text, 'latin1')
        native.remapNarrow(view, id)
        assert.deepEqual(view, expected, label)
        assert(out.subarray(0, start).every((v) => v === 0x9d))
        assert(out.subarray(start + text.length).every((v) => v === 0x9d))
      } else {
        const dst = new ArrayBuffer(text.length * width)
        const written = native.encodeNarrow(text, id, dst)
        assert.deepEqual(Buffer.from(dst, 0, written), expected, label)
        assert(new Uint8Array(dst, written).every((byte) => byte === 0))
        assert.throws(() => native.encodeNarrow(text, id, new ArrayBuffer(dst.byteLength - 1)), /Invalid output size/)
      }
    }
    if (width === 1) {
      const bytes = new Uint8Array(new SharedArrayBuffer(47), 3, 31)
      bytes.fill(0xb5)
      Object.defineProperty(bytes, 'buffer', { value: new ArrayBuffer(31) })
      assert.throws(() => native.remapNarrow(bytes, id), /non-shared/)
      assert(bytes.every((v) => v === 0xb5))
    }
    for (const size of [192, 193, 257, 1025, 2048, 2063]) {
      const bytes = Buffer.alloc(size)
      for (let i = 0; i < size; i++) bytes[i] = i * 193
      const text = bytes.toString('latin1')
      for (const options of [undefined, { defaultCharByte: 0x2a }, { encodeLegacyChars: true }]) {
        assert.deepEqual(iconv.encode(text, label, options), reference.encode(text, label, options), label)
      }
      // A two-byte representation can still contain only Latin-1.
      const slice = ('語' + text + 'Ж').slice(1, -1)
      assert.deepEqual(iconv.encode(slice, label), reference.encode(text, label), label)
    }
  }
  for (const id of [-1, 8, 9, 15, 255]) {
    assert.throws(() => native.encodeNarrow('é', id, new ArrayBuffer(8)), /Invalid codec/)
    assert.throws(() => native.remapNarrow(Buffer.alloc(4), id), /Invalid codec/)
  }
  const detached = new ArrayBuffer(8)
  structuredClone(detached, { transfer: [detached] })
  assert.throws(() => native.encodeNarrow('A', 0, detached))
  assert.throws(
    () => native.encodeNarrow('A', 0, new SharedArrayBuffer(8) as unknown as ArrayBuffer),
    /Expected ArrayBuffer/,
  )
})

it('checks narrow string writes and exact capacities for each compiled mapping', () => {
  const ids = new Map([...multibyteNames(), 'utf8'].map((name, id) => [name, id]))
  for (const label of reference.getEncodings()) {
    const codec = reference.getCodec(label)
    const encode = Reflect.get(codec, 'encodeBuf')
    if (encode) ids.set(label, singleByteId(encode, Reflect.get(codec, 'decodeBuf')))
  }
  const sample = Buffer.from(Array.from({ length: 512 }, (_, i) => (87 * i + 19) & 255))
  for (const [label, id] of ids) {
    assert(id >= 0)
    const width = id === 8 ? 3 : id === 1 ? 4 : id >= 16 ? 1 : 2
    for (const n of [1, 7, 8, 12, 13, 16, 17, 20, 21, 31, 32, 63, 80, 191, 192]) {
      for (const offset of [0, 87, 192]) {
        const text = sample.toString('latin1', offset, offset + n)
        const expected = reference.encode(text, label)
        assert.deepEqual(iconv.encode(text, label), expected, label)
        if (!adapter.shortView) continue
        const memory = new ArrayBuffer(11 + width * n)
        const view = new DataView(memory)
        new Uint8Array(memory).fill(0x7a)
        view.setUint32(0, (11 << 8) | id, true)
        assert.equal(adapter.writeShort(text, memory), expected.length)
        assert.equal(view.getUint32(0, true), 0)
        assert.equal(view.getUint8(10), 0x7a)
        assert.deepEqual(Buffer.from(memory, 11, expected.length), expected, label)
        view.setUint32(0, (12 << 8) | id, true)
        assert.equal(adapter.writeShort(text, memory), undefined)
        assert.deepEqual(Buffer.from(memory, 11, expected.length), expected)
      }
    }
  }
})

it('reads only the current byte view, even when a single-byte callback is reused', () => {
  const codec = reference.getCodec('windows-1251')
  const read = mappedReader(singleByteId(Reflect.get(codec, 'encodeBuf'), Reflect.get(codec, 'decodeBuf')))
  const bytes = new Uint8Array(131)
  const part = bytes.subarray(9, 110)
  for (let value = 0; value < 256; value++) {
    bytes.fill(value)
    assert.equal(read(part), reference.decode(part, 'windows-1251'))
  }
  assert.throws(() => Reflect.apply(read, undefined, []))
  assert.throws(() => Reflect.apply(read, undefined, [{}]))
  assert.equal(read(part), reference.decode(part, 'windows-1251'))
})

it('only repeats self-contained UTF-8 units and removes one leading BOM', () => {
  const bom = Buffer.from([0xef, 0xbb, 0xbf])
  for (const unit of [
    Buffer.from('Résumé € 💬'),
    Buffer.from('\ufeff一組測試字元'),
    Buffer.from([0x80, 0x3d, 0xc2]),
    Buffer.from([0x81, 0x82, 0xe1]),
    Buffer.from([0xf0, 0x80, 0xa2, 0x9f]),
  ]) {
    const bytes = Buffer.alloc(unit.length * 512).fill(unit)
    for (const part of [bytes, Buffer.concat([bom, bytes]), Buffer.concat([bom, bom, bytes]), bytes.subarray(1)]) {
      assert.equal(iconv.decode(part, 'utf8'), reference.decode(part, 'utf8'))
    }
  }
})

it('keeps returned bytes independent around pooled and standalone allocation limits', () => {
  const held: Array<[Buffer, Buffer]> = []
  const labels = ['windows-1251', 'gbk', 'gb18030', 'big5', 'utf8']
  const units = ['订单🌍Abcñ東京', 'Рейс №7 — Москва', '測試訂單價格', 'ABC 0123456', 'Ångström ça va']
  for (const n of [
    193, 512, 1023, 1024, 1025, 2047, 2048, 2049, 2730, 2731, 4095, 4096, 4097, 8191, 8192, 8193, 16383, 16384, 16385,
  ]) {
    for (const label of labels) {
      for (const unit of units) {
        const records = unit.repeat(Math.ceil(n / unit.length))
        const text = (held.length.toString(36) + '/' + records).slice(0, n)
        const expected = reference.encode(text, label)
        const bytes = iconv.encode(text, label)
        assert(Buffer.isBuffer(bytes))
        assert.deepEqual(bytes, expected)
        bytes.fill(held.length & 255)
        expected.fill(held.length & 255)
        held.push([bytes, expected])
        assert.deepEqual(iconv.encode(text, label), reference.encode(text, label))
        const repeated = records.slice(0, n)
        assert.deepEqual(iconv.encode(repeated, label), reference.encode(repeated, label))
      }
    }
  }
  for (const [bytes, expected] of held) assert.deepEqual(bytes, expected)
})

it('accepts only private, bounded storage in the optional string adapter', () => {
  const { writeShort, writeView, readView } = adapter
  if (!readView) {
    assert.equal(adapter.shortView, false)
    assert.equal(adapter.writeView, undefined)
    assert.equal(adapter.readView, undefined)
    return
  }
  const text = '測試🎼'.repeat(70)
  const width = text.length * 3
  const output = new ArrayBuffer(width + 24)
  const bytes = new Uint8Array(output).fill(0x3a)
  assert(adapter.shortView)
  if (writeView) {
    const written = writeView(text, output, (24 << 8) | 8)
    assert.equal(written, Buffer.byteLength(text))
    assert.deepEqual(Buffer.from(output, 24, written), Buffer.from(text))
    assert(bytes.subarray(0, 24).every((b) => b === 0x3a))
    assert.equal(writeView(text, output, (25 << 8) | 8), undefined)
    assert.equal(writeView(text, output, 15), undefined)
    assert.equal(writeView(text, output, 255), undefined)
    assert.equal(writeView(text, output, 0xffffffff), undefined)
  }
  assert.equal(writeShort(text, output), undefined)
  assert.equal(writeShort('x', new ArrayBuffer(4)), undefined)
  const visible = new Uint8Array(output, 7, 60)
  visible.fill(0x67)
  assert.equal(readView(visible, 8), 'g'.repeat(60))
  visible[59] = 0xe0
  assert.equal(readView(visible, 8), undefined)
  assert.equal(readView(visible, 9), undefined)
  assert.equal(readView(visible.subarray(45), 8), undefined)
  assert.equal(readView(bytes, 8), undefined)
  structuredClone(output, { transfer: [output] })
  assert.equal(writeView?.(text, output, 8), undefined)
  assert.equal(readView(visible, 8), undefined)
  const shared = new SharedArrayBuffer(width)
  const fake = new Uint8Array(shared, 8, 72)
  Object.defineProperty(fake, 'buffer', { value: new ArrayBuffer(width) })
  assert.equal(readView(fake, 8), undefined)
  assert.equal(writeShort('x', shared as unknown as ArrayBuffer), undefined)
  assert.equal(writeView?.(text, shared as unknown as ArrayBuffer, 8), undefined)
  assert(new Uint8Array(shared).every((b) => b === 0))
})

it('checks the current slab and its bounds after the short writer is optimized', () => {
  const { setSlab, writeFast } = adapter
  if (!writeFast) return
  const size = 32768
  const buffer = new ArrayBuffer(size)
  const bytes = Buffer.from(buffer).fill(0x5a)
  const token = (24 << 8) | 8
  if (setSlab) assert.equal(setSlab(buffer), true)
  const messages = ['short', '配送🛒＆Ä', 'Ł' + 'abc'.repeat(36), 'münchen', '\ud801$\ude00']
  const expected = messages.map((s) => Buffer.from(s))
  function write(text: string, storage: ArrayBuffer, offset: number) {
    return writeFast!(text, storage, offset)
  }
  for (let i = 0; i < 30000; i++) {
    const index = i % messages.length
    const n = write(messages[index], buffer, token)
    assert.equal(n, expected[index].length)
    if (i % 127 === 0) assert.deepEqual(bytes.subarray(24, 24 + n), expected[index])
  }
  assert(bytes.subarray(0, 24).every((b) => b === 0x5a))

  function rejected(storage: ArrayBuffer, key = token) {
    const n = write('0123456789abcdef', storage, key)
    // The fast call returns UINT32_MAX on failure. The regular
    // V8 callback can return undefined to request the same fallback.
    assert(n === undefined || n === 0xffffffff)
  }
  const saved = Buffer.from(bytes)
  rejected(buffer, 8)
  rejected(buffer, ((size - 1) << 8) | 8)
  rejected(buffer, 0xffffffff)
  assert.deepEqual(bytes, saved)
  const shared = new SharedArrayBuffer(size)
  assert.equal(setSlab?.(shared as unknown as ArrayBuffer), undefined)
  rejected(shared as unknown as ArrayBuffer)
  assert(new Uint8Array(shared).every((b) => b === 0))
  if (setSlab) {
    const resizable = new ArrayBuffer(size, { maxByteLength: size * 2 })
    assert.equal(setSlab(resizable), undefined)
    rejected(resizable)
  }
  structuredClone(buffer, { transfer: [buffer] })
  rejected(buffer)

  // Other users of the same addon can replace the active pool.
  const other = new ArrayBuffer(size)
  if (setSlab) assert.equal(setSlab(other), true)
  rejected(buffer)
  assert(new Uint8Array(other).every((b) => b === 0))
  for (const text of messages) assert.deepEqual(iconv.encode(text, 'utf8'), Buffer.from(text))
})

it('keeps supplementary characters intact across large encode boundaries', () => {
  const labels = [...multibyteNames(), 'utf8']
  for (const units of [12287, 12288, 16385, 32767, 48000]) {
    const mid = Math.floor(units / 96) * 48
    const left = '始' + 'A文Ё中語'.repeat(mid).slice(0, mid - 2)
    const right = '€-国.書𠀀'.repeat(units).slice(0, units - mid - 2) + '終'
    for (const boundary of ['𠀀', '🌐', '\ud800\ud800', 'Ê\u0304', '\udfff\udfff', '\ud800A']) {
      const text = left + boundary + right
      assert.equal(text.length, units)
      for (const label of labels) {
        const expected = reference.encode(text, label)
        const first = iconv.encode(text, label)
        const second = iconv.encode(text, label)
        assert.deepEqual(first, expected)
        first.fill(0x72)
        assert.deepEqual(second, expected)
      }
    }
  }
})

it('hands off fresh, transferable buffers without exposing the unused capacity', () => {
  const { encodeOwned } = adapter
  if (!encodeOwned) return
  const labels = [...multibyteNames(), 'utf8']
  const wide = '测试©。EF'.repeat(1024)
  assert.equal(encodeOwned('測'.repeat(192), 8), undefined)
  assert.equal(encodeOwned('a'.repeat(4097), 0), undefined)
  for (const id of [1, 9, 16, 256, 0xffffffff]) assert.equal(encodeOwned(wide, id), undefined)
  for (const [id, label] of labels.entries()) {
    if (id === 1) continue
    for (const tail of ['', '\ud800', '\udfff', '🚴🏻', 'Ê\u0304', '𠀀\u0000']) {
      const text = wide + tail
      const expected = reference.encode(text, label)
      const bytes = encodeOwned(text, id)
      assert(bytes && Buffer.isBuffer(bytes))
      assert.equal(bytes.byteOffset, 0)
      assert.equal(bytes.buffer.byteLength, bytes.length)
      assert.deepEqual(bytes, expected)
      const second = encodeOwned(text, id)!
      bytes.fill(0x7b)
      assert.deepEqual(second, expected)
      const moved = structuredClone(second.buffer, { transfer: [second.buffer] })
      assert.equal(second.byteLength, 0)
      assert.deepEqual(Buffer.from(moved), expected)
      assert(bytes.every((b) => b === 0x7b))
    }
  }
})
