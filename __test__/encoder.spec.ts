import assert from 'node:assert/strict'
import { it } from 'vitest'
import reference from 'iconv-lite'
import iconv from '@fengmk2/iconv'

function fresh(lib: typeof iconv): typeof iconv {
  return Reflect.construct(lib.constructor, [lib.backend])
}

it('keeps an incomplete character when the encoder state is inspected', () => {
  const fields = ['state', 'leadSurrogate', 'highSurrogate', 'bits', 'nbits', 'inBase64', 'seqObj']
  for (const label of ['utf8', 'utf32le', 'utf32be', 'utf7imap', 'iso2022jp', 'big5', 'gb18030']) {
    for (const text of ['日本語', '¥', 'ｱ', 'Ê', 'ê\ud826', '日\ud826', '𠕇\ud800']) {
      const run = (lib: typeof iconv) => {
        const encoder = fresh(lib).getEncoder(label, { encodeLegacyChars: true })
        const first = encoder.write(text)
        const state = fields.map((key) => Reflect.get(encoder, key))
        return [first, state, encoder.write('\udd02\u0304日'), encoder.end()]
      }
      assert.deepEqual(run(iconv), run(reference), label + '/' + text)
    }
  }
})

it('applies edits made through public encoder arrays to active streams and new conversions', () => {
  for (const label of ['windows-1251', 'cp936', 'cp949', 'cp950', 'shiftjis', 'big5', 'gbk', 'gb18030', 'iso2022jp']) {
    for (const legacy of [false, true]) {
      const run = (lib: typeof iconv) => {
        const api = fresh(lib)
        const options = { encodeLegacyChars: legacy }
        const single = label === 'windows-1251'
        const key = single ? 'encodeBuf' : label === 'iso2022jp' ? 'encodeTable' : 'encodeSimple'
        const char = single ? 'Я' : '中'
        const code = char.charCodeAt(0)
        const before = api.encode(char, label)
        const first = api.getEncoder(label, options)
        const second = api.getEncoder(label, options)
        const partial = [first.write('\ud826'), second.write('\ud826')]
        const table: Uint16Array = Object.getOwnPropertyDescriptor(first, key)!.value
        const old = table[code]
        try {
          table[code] = table[(single ? 'Д' : '日').charCodeAt(0)]
          const rest = '\udd02' + char
          return {
            before,
            partial,
            active: [first.write(rest), first.end(), second.write(rest), second.end()],
            fresh: [api.encode(char, label), api.encode(char, label, options)],
            sameTable: Reflect.get(api.getEncoder(label, options), key) === table,
          }
        } finally {
          table[code] = old
        }
      }
      assert.deepEqual(run(iconv), run(reference), label)
    }
  }
})

it('exposes the same fields and prototype methods on each built-in encoder', () => {
  for (const label of reference.getEncodings()) {
    const a = fresh(reference)
    const b = fresh(iconv)
    for (const options of [
      undefined,
      { encodeLegacyChars: true },
      { addBOM: true },
      { invalidCharHandler: () => false },
    ]) {
      const shape = (lib: typeof iconv) => {
        const encoder = lib.getEncoder(label, options)
        return [Object.keys(encoder), Object.getOwnPropertyNames(Object.getPrototypeOf(encoder))]
      }
      assert.deepEqual(shape(b), shape(a), label)
    }
  }
})

it('matches direct encoder behavior for non-string writes with a pending character', () => {
  for (const label of [
    'utf8',
    'gbk',
    'windows-1251',
    'big5',
    'utf32le',
    'cesu8',
    'utf7',
    'utf7imap',
    'iso2022jp',
    'eucjp',
  ]) {
    const a = fresh(reference)
    const b = fresh(iconv)
    for (const method of ['write', 'encode'] as const) {
      for (const value of [Object('Hi'), null, undefined, 42, Buffer.from('abc'), {}]) {
        function run(api: typeof iconv) {
          const encoder = api.getEncoder(label)
          const convert = encoder[method]
          if (!convert) return
          const head = encoder.write('A\ud83d')
          let result
          try {
            result = Reflect.apply(convert, encoder, [value])
          } catch (error) {
            assert(error instanceof Error)
            result = [error.name, error.message]
          }
          return [head, result, encoder.write('\ude03Z'), encoder.end()]
        }
        assert.deepEqual(run(b), run(a), label + '/' + method)
      }
    }
  }
})
