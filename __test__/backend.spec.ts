import assert from 'node:assert/strict'
import { it } from 'vitest'
import reference from 'iconv-lite'
import iconv from '@fengmk2/iconv'

function fresh(lib: typeof iconv): typeof iconv {
  return Reflect.construct(lib.constructor, [lib.backend])
}

it('uses public backend hooks on warm conversions and preserves their receiver', () => {
  for (const name of ['utf8', 'windows-1251', 'gbk', 'big5', 'utf32le', 'utf7', 'iso2022jp']) {
    function run(lib: typeof iconv) {
      const api = fresh(lib)
      const backend = api.backend
      const before = api.encode('ABC', name)
      api.decode(before, name)
      const { bytesToResult, encodeString, rawCharsToResult, decodeBytes } = backend
      const calls: string[] = []
      try {
        backend.bytesToResult = backend.encodeString = function () {
          assert.equal(this, backend)
          calls.push('encode')
          return Buffer.from('custom')
        }
        backend.rawCharsToResult = backend.decodeBytes = function () {
          assert.equal(this, backend)
          calls.push('decode')
          return 'custom'
        }
        return { calls, encoded: api.encode('ABC', name), decoded: api.decode(before, name) }
      } finally {
        Object.assign(backend, { bytesToResult, encodeString, rawCharsToResult, decodeBytes })
        assert.deepEqual(api.encode('ABC', name), before)
      }
    }
    assert.deepEqual(run(iconv), run(reference), name)
  }
})

it('reads backend accessors only at the original call sites, including optional allocators', () => {
  function run(lib: typeof iconv) {
    const api = fresh(lib)
    const backend = api.backend
    const descriptor = Object.getOwnPropertyDescriptor(backend, 'allocScratch')
    const calls: (number | string)[] = []
    api.encode('中', 'gbk')
    try {
      Object.defineProperty(backend, 'allocScratch', {
        get() {
          calls.push('read')
          return (length: number) => {
            calls.push(length)
            return Buffer.alloc(length)
          }
        },
        configurable: true,
      })
      const bytes = api.encode('日本', 'gbk')
      return { calls, bytes }
    } finally {
      if (descriptor) Object.defineProperty(backend, 'allocScratch', descriptor)
      else Reflect.deleteProperty(backend, 'allocScratch')
    }
  }
  assert.deepEqual(run(iconv), run(reference))
})

it('keeps pending state across backend edits without replaying old data through new hooks', () => {
  const text = 'prefix of 20 bytes. 日本語+&💡🚀😃ЁÊ\u0304A'
  for (const name of ['utf8', 'utf32be', 'cesu8', 'utf7', 'utf7imap', 'iso2022jp', 'gbk', 'big5', 'eucjp', 'cp1251']) {
    const input = reference.encode(text, name)
    function run(lib: typeof iconv) {
      const api = fresh(lib)
      const backend = api.backend
      const original = { ...backend }
      const results = []
      for (const encoding of [false, true]) {
        const source = encoding ? text : input
        for (let i = 0; i <= source.length; i++) {
          const calls: string[] = []
          const encoder = api.getEncoder(name, { encodeLegacyChars: true })
          const decoder = api.getDecoder(name, { fatal: true })
          function write(start: number, end?: number) {
            return encoding ? encoder.write(text.slice(start, end)) : decoder.write(input.subarray(start, end))
          }
          const head = write(0, i)
          let mid
          try {
            for (const key of Object.keys(original)) {
              const method = Reflect.get(original, key)
              Reflect.set(backend, key, function (this: unknown, ...args: unknown[]) {
                assert.equal(this, backend)
                calls.push(key)
                return Reflect.apply(method, this, args)
              })
            }
            mid = write(i, i + 1)
          } finally {
            Object.assign(backend, original)
          }
          results.push([head, mid, write(i + 1), encoding ? encoder.end() : decoder.end(), calls])
        }
      }
      return results
    }
    assert.deepEqual(run(iconv), run(reference), name)
  }
})
