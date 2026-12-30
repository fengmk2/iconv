import assert from 'node:assert/strict'
import { it } from 'vitest'
import reference from 'iconv-lite'
import iconv from '@fengmk2/iconv'

const labels = ['gbk', 'gb18030', 'cp936', 'cp949', 'cp950', 'big5hkscs', 'eucjp', 'shiftjis']

it('hands incomplete characters to the stateful decoder without dropping or replaying a prefix', () => {
  for (const label of labels) {
    const input = reference.encode('世界☃｡', label)
    const a = reference.getDecoder(label)
    const b = iconv.getDecoder(label)
    const write = (chunk: Uint8Array) => assert.equal(b.write(chunk), a.write(chunk), label)
    for (const suffix of [input, Buffer.from('8130813081308131', 'hex'), Buffer.from('8fa1a1ff8081', 'hex')]) {
      for (const n of [8, 9, 16, 31, 127, 128, 1023, 1024, 1025]) {
        for (let i = 1; i <= Math.min(n, suffix.length); i++) {
          const buf = Buffer.alloc(n + 4, 65)
          suffix.copy(buf, n + 2 - i, 0, i)
          write(buf.subarray(2, n + 2))
          write(Buffer.alloc(0))
          write(suffix.subarray(i))
          write(Buffer.from('A123'))
          assert.equal(b.end(), a.end(), label)
        }
      }
    }
  }
})

it('preserves malformed sequences, BOM callbacks and partial scalars across UTF-8 chunk sizes', () => {
  const valid = Buffer.from('\ufeffA\u0080\u07ff\u0800\ud7ff\ue000\uffff\u{10000}\u{10ffff}中🍂')
  const invalid = Buffer.from('c080c1bf80e08080eda080edbfbff0808080f4908080f5808080c2c2a1f09f', 'hex')
  const body = Buffer.concat([valid, invalid, Buffer.alloc(128, 65), valid])
  for (const first of [1, 2, 3, 4, 7, 8, 9, 15, 16, 17, 127, 128, 129]) {
    for (const next of [1, 4, 9, 16, 128, body.length]) {
      const [expected, actual] = [reference, iconv].map((lib) => {
        let boms = 0
        const stream = lib.getDecoder('utf8', {
          stripBOM: () => {
            boms++
          },
        })
        const result = []
        for (const bytes of [body, invalid, valid, Buffer.of(0xe2), Buffer.of(0x41)]) {
          for (let i = 0, k = 0; i < bytes.length; k++) {
            const length = k % 2 ? next : first
            result.push(stream.write(bytes.subarray(i, i + length)), stream.write(Buffer.alloc(0)))
            i += length
          }
          result.push(stream.end())
        }
        return { boms, result }
      })
      assert.deepEqual(actual, expected, first + '/' + next)
    }
  }
})

it('preserves scalars and replacement characters across large UTF-8 segment boundaries', () => {
  const cases = ['c2a9', 'e29880', 'f09f9880', 'f48fbfbf', '80808080', 'c080', 'eda080', 'f0808080', 'f4908080', 'f09f']
  for (const length of [49151, 49152, 49153, 65537, 98307]) {
    const bytes = Buffer.alloc(length + 11, 65).subarray(9, length + 9)
    bytes.write('ø🚄X')
    bytes[length - 1] = 33
    for (const hex of cases) {
      const scalar = Buffer.from(hex, 'hex')
      for (let shift = 0; shift < scalar.length; shift++) {
        const offsets = [28, 54, 78].map((percent) => Math.floor((length * percent) / 100) - shift)
        for (const at of offsets) scalar.copy(bytes, at)
        const expected = reference.decode(bytes, 'utf8')
        for (let i = 0; i < 3; i++) assert.equal(iconv.decode(bytes, 'utf8'), expected)
        for (const at of offsets) bytes.fill(65, at, at + scalar.length)
      }
    }
    bytes[length - 1] = 0xf0
    const stream = iconv.getDecoder('utf8')
    assert.equal(stream.write(bytes), bytes.subarray(0, -1).toString())
    assert.equal(stream.write(Buffer.of(0x90, 0x80, 0x80)), '\u{10000}')
    assert.equal(stream.end(), '')
  }
})
