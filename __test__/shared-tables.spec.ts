import assert from 'node:assert/strict'
import { it } from 'vitest'
import reference from 'iconv-lite'
import iconv from '@fengmk2/iconv'

// The JIS X 0208 table is shared across registries. Run this case in a fresh
// module so every stream below starts before the first public table access.
it('observes ISO-2022-JP table edits across JIS streams and registries', () => {
  function run(lib: typeof iconv) {
    const a = Reflect.construct(lib.constructor, [lib.backend]) as typeof iconv
    const b = Reflect.construct(lib.constructor, [lib.backend]) as typeof iconv
    const iso = 'iso2022jp'
    const bytes = a.encode('中', iso)
    const euc = b.encode('中', 'eucjp')
    const enc = a.getEncoder(iso)
    const decoders = [
      a.getDecoder(iso),
      a.getDecoder(iso, { fatal: true }),
      a.getDecoder(iso),
      b.getDecoder('eucjp'),
      b.getDecoder('eucjp', { fatal: true }),
    ]
    const prefix = bytes.subarray(0, 4)
    const fullPrefix = Buffer.concat([Buffer.alloc(32, 65), prefix])
    const start = [
      enc.write('日'),
      ...decoders.map((decoder, i) => decoder.write(i >= 3 ? euc.subarray(0, 1) : i === 2 ? fullPrefix : prefix)),
    ]
    const codec = a.getCodec('csiso2022jp')
    const toBytes: Uint16Array = Reflect.get(codec, 'encodeTable')
    const toText: Uint16Array = Reflect.get(codec, 'decodeTable')
    const code = '中'.charCodeAt(0)
    const index = toBytes[code] - 1
    const old = toText[index]
    try {
      toText[index] = 67
      toBytes[code] = toBytes['日'.charCodeAt(0)]
      return {
        start,
        next: decoders.map((decoder, i) => decoder.write(i >= 3 ? euc.subarray(1) : bytes.subarray(4))),
        end: decoders.map((decoder) => decoder.end()),
        encode: [enc.write('中'), enc.end(), a.encode('中', iso)],
        decode: [
          a.decode(bytes, iso),
          a.decode(euc, 'eucjp'),
          b.decode(bytes, iso),
          b.decode(euc, 'eucjp'),
          a.getDecoder(iso).write(bytes),
        ],
        // EUC-JP derives its encoder table on first use and keeps it even if
        // the source decoding table changes later.
        euc: [euc, a.encode('中', 'eucjp'), b.encode('中', 'eucjp')],
      }
    } finally {
      toText[index] = old
      toBytes[code] = index + 1
    }
  }
  const expected = run(reference)
  assert.deepEqual(expected.next, ['C', 'C', 'C', 'C', 'C'])
  assert.deepEqual(expected.euc[0], expected.euc[1])
  assert.deepEqual(run(iconv), expected)
})

it('applies GB18030 range changes across registries and incomplete GBK characters', () => {
  function run(lib: typeof iconv) {
    const create = () => Reflect.construct(lib.constructor, [lib.backend]) as typeof iconv
    const owner = create()
    const second = create()
    const dropped = create()
    const encoder = owner.getEncoder('gb18030')
    const decoders = [
      second.getDecoder('gbk'),
      second.getDecoder('gb18030', { fatal: true }),
      dropped.getDecoder('gbk'),
    ]
    const bytes = Buffer.from('81308130', 'hex')
    const before = decoders.map((decoder, i) => decoder.write(bytes.subarray(0, i + 1)))
    delete dropped._codecDataCache.gbk
    const ranges = Reflect.get(encoder, 'gb18030')
    const start = ranges.uChars[0]
    try {
      ranges.uChars[0] = 129
      const char = '\u0081'
      return {
        before,
        after: decoders.map((decoder, i) => decoder.write(bytes.subarray(i + 1))),
        end: decoders.map((decoder) => decoder.end()),
        fresh: [owner.decode(bytes, 'gb18030'), second.decode(bytes, 'gbk'), create().decode(bytes, 'gb18030')],
        encoded: [encoder.write(char), owner.encode(char, 'gb18030'), second.encode(char, 'gb18030')],
        removed: !Object.hasOwn(dropped._codecDataCache, 'gbk'),
      }
    } finally {
      ranges.uChars[0] = start
    }
  }
  const expected = run(reference)
  assert.deepEqual(expected.after, ['\u0081', '\u0081', '\u0081'])
  assert.deepEqual(run(iconv), expected)
})
