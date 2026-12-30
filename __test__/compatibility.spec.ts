import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import { once } from 'node:events'
import { Readable } from 'node:stream'
import { describe, it } from 'vitest'
import reference from 'iconv-lite'
import referenceWeb from 'iconv-lite/web'
import * as referenceCodecs from 'iconv-lite/codecs'
import * as api from '@fengmk2/iconv'
import iconv from '@fengmk2/iconv'
import web from '@fengmk2/iconv/web'
import * as codecs from '@fengmk2/iconv/codecs'

const builtins = reference.getEncodings()
const multibyte = ['gbk', 'gb18030', 'cp936', 'cp949', 'cp950', 'big5', 'shiftjis', 'eucjp']
const sample = 'A\0αЁ汉字日本語한글💡\ud800!\udc01ê\u0304€\u0081中\ufffd'
function textFor(label: string) {
  return label === 'hex' ? '0011FFaa' : label === 'base64' ? 'AAEC/w==' : label === 'binary' ? 'ABÿ' : sample
}

describe('iconv-lite compatibility', () => {
  it('supports default, named, CommonJS, web and per-codec exports', async () => {
    const required = createRequire(import.meta.url)('@fengmk2/iconv')
    for (const name of Object.keys(await import('iconv-lite'))) {
      assert(name in api, name)
      if (name !== 'default') {
        assert.equal(Reflect.get(api, name), Reflect.get(iconv, name))
        assert.equal(required[name], required.default[name])
      }
    }
    assert.equal(required.decode(required.encode('你好', 'gbk'), 'gbk'), '你好')
    assert.equal(web.encode('test', 'utf8').constructor, Uint8Array)
    assert(!('encodeStream' in web))
    assert.deepEqual(Object.keys(codecs).sort(), Object.keys(referenceCodecs).sort())
    for (const [name, codec] of Object.entries(codecs)) {
      const text = textFor(name)
      const bytes = codec.encode(text)
      assert.equal(bytes.constructor, Uint8Array)
      assert.deepEqual(bytes, web.encode(text, name))
      assert.equal(codec.decode(bytes), web.decode(bytes, name))
    }
  })

  it('matches the current runtime for wide characters in hex input on each backend', () => {
    function output(run: () => Uint8Array) {
      try {
        return Array.from(run())
      } catch (error) {
        return [(error as Error).name, (error as Error).message]
      }
    }
    for (const length of [127, 128, 1023, 1024]) {
      const text = 'A'.repeat(length) + '\u0141AAAA'
      assert.deepEqual(
        output(() => iconv.encode(text, 'hex')),
        output(() => reference.encode(text, 'hex')),
      )
      assert.deepEqual(
        output(() => web.encode(text, 'hex')),
        output(() => referenceWeb.encode(text, 'hex')),
      )
    }
  })

  it('recognizes the full registry and rejects invalid labels', () => {
    assert.deepEqual(iconv.getEncodings(), builtins)
    for (const label of [...Object.keys(reference.encodings!), 'unknown', '__proto__', 'constructor', 'UTF-8\0', '']) {
      assert.equal(iconv.encodingExists(label), reference.encodingExists(label), label)
      if (!reference.encodingExists(label)) continue
      const text = textFor(builtins.find((name) => reference.getCodec(name) === reference.getCodec(label))!)
      const encoded = reference.encode(text, label)
      assert.deepEqual(iconv.encode(text, label), encoded, label)
      assert.equal(iconv.decode(encoded, label), reference.decode(encoded, label), label)
    }
  })

  it('preserves codec fields, alias identity and the public codec cache', () => {
    const instance = Reflect.construct(iconv.constructor, [iconv.backend]) as typeof iconv
    for (const label of builtins) {
      const a = reference.getCodec(label)
      const b = instance.getCodec(label)
      assert.deepEqual(Object.keys(b), Object.keys(a), label)
      assert.deepEqual(Reflect.ownKeys(b), Reflect.ownKeys(a), label)
      assert.equal(instance._codecDataCache[label], b, label)
      for (const factory of ['createEncoder', 'createDecoder']) {
        assert.equal(Reflect.get(b, factory), Reflect.get(Object.getPrototypeOf(b), factory), label)
        const make = (codec: object, lib: typeof iconv) => Reflect.get(codec, factory).call(codec, undefined, lib)
        const original = make(a, reference)
        const native = make(b, instance)
        assert.deepEqual(Reflect.ownKeys(native), Reflect.ownKeys(original), label)
        assert.equal(native.constructor.name, original.constructor.name, label)
      }
      assert.equal(instance.getCodec(' ' + label.toUpperCase() + ' '), b, label)
      for (const key of ['createEncoder', 'createDecoder', 'encoder', 'decoder', 'bomAware']) {
        assert.equal(typeof Reflect.get(b, key), typeof Reflect.get(a, key), label)
      }
    }
  })

  it('keeps alias resolution consistent across public lookups and registry replacement', () => {
    for (const label of ['utf8', 'windows1251', 'gbk', 'big5']) {
      for (const replace of [false, true]) {
        for (const first of ['encode', 'getCodec']) {
          const [expected, actual] = [reference, iconv].map((lib) => {
            const instance = Reflect.construct(lib.constructor, [lib.backend]) as typeof iconv
            instance.addEncoding({ example: label })
            if (first === 'encode') instance.encode('A', 'example')
            else instance.getCodec('example')
            if (replace) instance.encodings = { ...instance.encodings! }
            instance.encodings!.example = 'utf16le'
            return [
              instance.encode('A', 'example'),
              instance.decode(Buffer.from([0x41, 0]), 'example'),
              instance.getCodec('example') === instance.getCodec(label),
              Object.keys(instance._codecDataCache),
            ]
          })
          assert.deepEqual(actual, expected, label)
        }
      }
    }
  })

  it('reuses resolved labels up to the registry limit and invalidates them on edits', () => {
    const labels = Array.from({ length: 270 }, (_, i) => 'samplealias' + i)
    const target = ['windows1251', 'gbk', 'utf8', 'big5']
    const [expected, actual] = [reference, iconv].map((lib) => {
      const instance = Reflect.construct(lib.constructor, [lib.backend]) as typeof iconv
      instance.addEncoding(Object.fromEntries(labels.map((name, i) => [name, target[i % target.length]])))
      const text = '資料 Москва ☀'
      const results: (string | Buffer)[] = []
      function round(keys: string[]) {
        for (const key of keys) {
          const bytes = instance.encode(text, key)
          results.push(bytes, instance.decode(bytes, key))
        }
      }
      round(labels)
      for (const name of labels) instance.encodings![name] = 'utf16le'
      round(labels.slice().reverse())
      delete instance._codecDataCache.gbk
      round(labels)
      instance.encodings = { ...instance.encodings! }
      round(labels)
      return results
    })
    assert.deepEqual(actual, expected)
  })

  it('uses public getEncoder and getCodec overrides after a direct conversion', () => {
    for (const label of ['utf8', 'gbk', 'windows1251']) {
      const [expected, actual] = [reference, iconv].map((lib) => {
        const instance = Reflect.construct(lib.constructor, [lib.backend]) as typeof iconv
        const before = instance.encode('A', label)
        const { getEncoder, getCodec } = instance
        const called: string[] = []
        instance.getEncoder = () => {
          called.push('encoder')
          return getEncoder('utf16le')
        }
        const encoded = instance.encode('A', label)
        instance.getEncoder = getEncoder
        instance.getCodec = () => {
          called.push('codec')
          return getCodec('utf16le')
        }
        const bytes = Buffer.from('AB', 'utf16le')
        const results = [
          instance.encode('A', label),
          instance.decode(bytes, label),
          instance.getDecoder(label).write(bytes),
        ]
        instance.getCodec = getCodec
        return { before, encoded, called, results, after: instance.encode('A', label) }
      })
      assert.deepEqual(actual, expected, label)
    }
  })

  it('reads resolveCodec once for a new label and skips it on cache hits', () => {
    for (const label of ['gbk', 'big5', 'utf8', 'windows1251']) {
      for (const custom of [false, true]) {
        const [expected, actual] = [reference, iconv].map((lib) => {
          const instance = Reflect.construct(lib.constructor, [lib.backend]) as typeof iconv
          const resolve = Reflect.get(instance, 'resolveCodec')
          const calls: unknown[] = []
          let reads = 0
          Object.defineProperty(instance, 'resolveCodec', {
            get() {
              reads++
              if (!custom) return resolve
              return function (this: typeof iconv, definitions: unknown, cache: unknown, key: string) {
                calls.push([this === instance, definitions === this.encodings, cache === this._codecDataCache, key])
                return Reflect.apply(resolve, this, [definitions, cache, 'utf16le'])
              }
            },
          })
          const encoded = instance.encode('Hi', label)
          const decoded = instance.decode(encoded, label)
          const stream = instance.getDecoder(label).write(encoded)
          const exists = instance.encodingExists(label)
          return { encoded, decoded, stream, exists, reads, calls }
        })
        assert.deepEqual(actual, expected, label)
      }
    }
  })

  it('presents the original codec descriptors without changing cache order', () => {
    const [expected, actual] = [reference, iconv].map((lib) => {
      const instance = Reflect.construct(lib.constructor, [lib.backend]) as typeof iconv
      for (const label of ['gbk', 'utf8', 'big5']) instance.encode('A', label)
      const cache = instance._codecDataCache
      const descriptor = Object.getOwnPropertyDescriptor(cache, 'gbk')!
      const same = descriptor.value === instance.getCodec('gbk')
      return [
        Reflect.ownKeys(descriptor),
        descriptor.enumerable,
        descriptor.configurable,
        descriptor.writable,
        same,
        Object.keys(cache),
      ]
    })
    assert.deepEqual(actual, expected)
  })

  it('uses a temporary cache only while it is installed', () => {
    for (const label of ['utf8', 'gbk', 'windows1251', 'big5hkscs']) {
      for (const warm of [false, true]) {
        const [expected, actual] = [reference, iconv].map((lib) => {
          const instance = Reflect.construct(lib.constructor, [lib.backend]) as typeof iconv
          if (warm) instance.encode('A', label)
          const original = instance._codecDataCache
          const read = () => [instance.encode('A', label), instance.decode(Buffer.from('AB'), label)]
          instance._codecDataCache = { [label]: instance.getCodec('utf16le') }
          const temporary = read()
          instance._codecDataCache = original
          return { temporary, restored: read() }
        })
        assert.deepEqual(actual, expected, label)
      }
    }
  })

  it('observes changing accessors on the cache and the conversion methods', () => {
    for (const label of ['utf8', 'gbk', 'windows1251']) {
      for (const warm of [false, true]) {
        for (const target of ['cache', 'getCodec', 'getEncoder']) {
          const [expected, actual] = [reference, iconv].map((lib) => {
            const instance = Reflect.construct(lib.constructor, [lib.backend]) as typeof iconv
            const other = Reflect.construct(lib.constructor, [lib.backend]) as typeof iconv
            const a = other.getCodec('utf16le')
            const b = other.getCodec('utf8')
            if (warm) instance.encode('A', label)
            const { getEncoder, getCodec } = instance
            let reads = 0
            if (target === 'cache') {
              Object.defineProperty(instance._codecDataCache, label, { get: () => (++reads % 2 ? a : b) })
            } else if (target === 'getCodec') {
              Object.defineProperty(instance, target, { get: () => (++reads % 2 ? () => a : getCodec) })
            } else {
              Object.defineProperty(instance, target, {
                get: () => (++reads % 2 ? () => getEncoder('utf16le') : getEncoder),
              })
            }
            const input = Buffer.from('AB')
            const read = () => [
              instance.encode('A', label),
              reads,
              instance.decode(input, label),
              reads,
              instance.getDecoder(label).write(input),
              reads,
              instance.getEncoder(label).write('B'),
              reads,
            ]
            return [read(), read()]
          })
          assert.deepEqual(actual, expected, label + ' ' + target)
        }
      }
    }
  })

  it('populates canonical cache entries for direct and streaming conversions', () => {
    for (const label of builtins) {
      for (const operation of ['encode', 'decode', 'getEncoder', 'getDecoder']) {
        const [expected, actual] = [reference, iconv].map((lib) => {
          const instance = Reflect.construct(lib.constructor, [lib.backend]) as typeof iconv
          if (operation === 'encode') instance.encode('abcd', label)
          else if (operation === 'decode') instance.decode(Buffer.from('abcd'), label)
          else if (operation === 'getEncoder') instance.getEncoder(label)
          else instance.getDecoder(label)
          return instance
        })
        assert.deepEqual(Object.keys(actual._codecDataCache), Object.keys(expected._codecDataCache), label)
        assert.equal(actual._codecDataCache[label], actual.getCodec(label), label)
        assert.deepEqual(Object.keys(actual.getCodec(label)), Object.keys(expected.getCodec(label)), label)
      }
    }
  })

  it('uses in-place changes to a definition only for codecs initialized after the edit', () => {
    for (const label of ['cp936', 'cp949', 'cp950', 'shiftjis', 'big5hkscs', 'gbk', 'gb18030']) {
      const run = (lib: typeof iconv) => {
        const fresh = () => Reflect.construct(lib.constructor, [lib.backend]) as typeof iconv
        const first = fresh()
        const char = '\u0378'
        const initial = first.encode(char, label)
        const definition = first.encodings![label] as object
        const old = Object.getOwnPropertyDescriptor(definition, 'encodeAdd')
        try {
          Object.defineProperty(definition, 'encodeAdd', {
            configurable: true,
            enumerable: true,
            value: { ...Reflect.get(definition, 'encodeAdd'), [char]: 0x4142 },
          })
          const second = fresh()
          return {
            initial,
            cached: [first.encode(char, label), first.getEncoder(label).write(char), first.encode(char, label)],
            changed: [second.encode(char, label), second.getEncoder(label).write(char), second.encode(char, label)],
          }
        } finally {
          if (old) Object.defineProperty(definition, 'encodeAdd', old)
          else Reflect.deleteProperty(definition, 'encodeAdd')
        }
      }
      const expected = run(reference)
      assert.deepEqual(expected.changed[0], Buffer.from('AB'), label)
      assert.deepEqual(run(iconv), expected, label)
    }
  })

  it('honors cache entries and factory changes before and after a direct lookup', () => {
    for (const name of ['utf8', 'gbk', 'big5hkscs', 'windows1251', 'base64']) {
      for (const step of ['before', 'after', 'factory']) {
        const instance = Reflect.construct(iconv.constructor, [iconv.backend]) as typeof iconv
        instance.addEncoding({ customAlias: name })
        const label = 'customAlias'
        const data = Buffer.from('abcd')
        if (step !== 'before') {
          instance.encode('abcd', label)
          instance.decode(data, name)
        }
        const custom = {
          createEncoder: () => ({ write: () => Buffer.from('changed'), end: () => undefined }),
          createDecoder: () => ({ write: () => 'custom', end: () => undefined }),
        }
        if (step === 'factory') Object.assign(instance.getCodec(name), custom)
        else instance._codecDataCache[name] = custom
        for (const alias of [name, label]) {
          assert.deepEqual(instance.encode('abcd', alias), Buffer.from('changed'), name)
          assert.equal(instance.decode(data, alias), 'custom', name)
          assert.deepEqual(instance.getEncoder(alias).write('abcd'), Buffer.from('changed'), name)
          assert.equal(instance.getDecoder(alias).write(data), 'custom', name)
        }
        delete instance._codecDataCache[name]
        assert.deepEqual(instance.encode('abcd', label), reference.encode('abcd', name))
        assert.equal(instance.decode(data, name), reference.decode(data, name))
      }
    }
  })

  it('honors edits to exposed mapping arrays in new and active conversions', () => {
    for (const name of ['gbk', 'big5hkscs', 'cp949', 'cp950', 'cp936', 'shiftjis', 'gb18030', 'windows1251']) {
      for (const source of ['getCodec', 'cache']) {
        for (const options of [undefined, { fatal: true }]) {
          const convert = (lib: typeof iconv) => {
            const instance = Reflect.construct(lib.constructor, [lib.backend]) as typeof iconv
            instance.addEncoding({ testAlias: name })
            const char = name === 'windows1251' ? 'A' : '中'
            const bytes = instance.encode(char, 'testAlias')
            const encoder = instance.getEncoder('testAlias')
            const decoder = instance.getDecoder('testAlias', options)
            const prefix = encoder.write('A\ud800')
            const start = decoder.write(bytes.subarray(0, -1))
            const codec = source === 'getCodec' ? instance.getCodec('testAlias') : instance._codecDataCache[name]
            if (name === 'windows1251') {
              Reflect.get(codec, 'encodeBuf')[65] = 66
              Reflect.get(codec, 'decodeBuf')[65] = 67
            } else {
              Reflect.get(codec, 'encodeSimple')[char.charCodeAt(0)] = 66
              const table = Reflect.get(codec, 'decodeTable')
              // The first entry names the 256-byte page containing the trail.
              const page = -1000 - table[bytes[0]]
              table[page * 256 + bytes[1]] = 67
            }
            const tail = encoder.write('\udc00' + char)
            const end = decoder.write(bytes.subarray(-1))
            const result = [
              prefix,
              start,
              tail,
              end,
              encoder.end(),
              decoder.end(),
              instance.encode(char, 'testAlias'),
              instance.decode(bytes, name),
              instance.getEncoder(name).write(char),
              instance.getDecoder('testAlias').write(bytes),
            ]
            // Replacing the registry must not carry these edits to the new codecs.
            instance.setBackend(lib.backend)
            assert.deepEqual(instance.encode(char, name), bytes)
            assert.equal(instance.decode(bytes, name), char)
            return result
          }
          const expected = convert(reference)
          assert.equal(expected[3], 'C', name)
          assert.deepEqual(convert(iconv), expected, name + '/' + source)
        }
      }
    }
  })

  it('uses the reference resolution order before a backend is set', () => {
    const a = Reflect.construct(reference.constructor, []) as typeof reference
    const b = Reflect.construct(iconv.constructor, []) as typeof iconv
    const check = (lib: typeof iconv, label: string) => {
      try {
        return lib.decode(Buffer.from('abc'), label)
      } catch (error) {
        return String(error)
      }
    }
    for (const name of [...builtins, 'invalid-encoding']) {
      assert.equal(b.encodingExists(name), a.encodingExists(name), name)
      assert.equal(check(b, name), check(a, name), name)
    }
    b.backend = iconv.backend
    assert.deepEqual(b.encode('🍃', 'utf8'), Buffer.from('🍃'))
    b.backend = web.backend as typeof iconv.backend
    assert.equal(b.encode('🍃', 'utf8').constructor, Uint8Array)
  })

  it('detects UTF-32 byte order through the first 100 values and gives the BOM priority', () => {
    for (const label of ['utf32be', 'utf32le']) {
      for (const offset of [0, 1, 32, 98, 99, 100, 101]) {
        const text = '\0'.repeat(offset) + '标题📺'
        for (const addBOM of [true, false]) {
          const bytes = reference.encode(text, label, { addBOM })
          const before = Buffer.from(bytes)
          assert.equal(iconv.decode(bytes, 'utf32'), reference.decode(bytes, 'utf32'))
          assert.deepEqual(bytes, before)
        }
      }
    }
    const instance = Reflect.construct(iconv.constructor, [iconv.backend]) as typeof iconv
    instance.encode('test', 'utf32')
    instance.addEncoding({ utf32le: 'utf8', utf16le: 'utf8' }, { replace: true })
    for (const label of ['utf16', 'utf32']) {
      assert.deepEqual(instance.encode('abc', label), Buffer.from('\ufeffabc'))
      assert.equal(instance.decode(Buffer.from('ABC'), label), 'ABC')
    }
  })

  it('matches byte output, replacement and stream boundaries for every codec', () => {
    for (const label of builtins) {
      const text = textFor(label)
      const encoded = reference.encode(text, label)
      assert.deepEqual(iconv.encode(text, label), encoded, label)
      assert.equal(iconv.decode(encoded, label), reference.decode(encoded, label), label)
      const a = reference.getEncoder(label)
      const b = iconv.getEncoder(label)
      for (const piece of text.split('')) assert.deepEqual(b.write(piece), a.write(piece), label)
      assert.deepEqual(b.end(), a.end(), label)
      const c = reference.getDecoder(label)
      const d = iconv.getDecoder(label)
      for (const byte of encoded) assert.equal(d.write(Uint8Array.of(byte)), c.write(Uint8Array.of(byte)), label)
      assert.equal(d.end(), c.end(), label)
    }
  })

  it('matches UTF-8 stream writes across partial characters and invalid tails', () => {
    function observe(run: () => unknown) {
      try {
        return run()
      } catch (err) {
        const error = err as Error
        return [error.name, error.message]
      }
    }
    const middle = Buffer.from('\ufeffa🌍東京Мирé'.repeat(32))
    const tails = ['c2', 'e0', 'e19f', 'e080', 'edb0', 'f0', 'f092', 'f09f8c', 'f490', 'c0', 'ff', '90']
    const starts = ['80', '9080', '808080', '80808080', '41', 'efbbbf', 'f48fbfbf']
    for (const fatal of [false, true]) {
      for (const tail of tails) {
        for (const start of starts) {
          const a = reference.getDecoder('utf-8', { fatal })
          const b = iconv.getDecoder('utf-8', { fatal })
          for (const part of [
            Buffer.concat([middle, Buffer.from(tail, 'hex')]),
            Buffer.alloc(0),
            Buffer.concat([Buffer.from(start, 'hex'), middle]),
            Buffer.from('a'),
            Buffer.from(tail, 'hex'),
            Buffer.from(start, 'hex'),
            middle,
            Buffer.from(tail, 'hex'),
          ]) {
            assert.deepEqual(
              observe(() => b.write(part)),
              observe(() => a.write(part)),
              tail + '/' + start,
            )
          }
          assert.deepEqual(
            observe(() => b.end()),
            observe(() => a.end()),
          )
          assert.equal(b.write(middle), a.write(middle))
          assert.equal(b.end(), a.end())
        }
      }
    }
  })

  it('supports UTF-8 fast paths with split surrogates, malformed strings and shared input', () => {
    const a = reference.getEncoder('utf8', { addBOM: true })
    const b = iconv.getEncoder('utf8', { addBOM: true })
    let text = ''
    for (let i = 0; i < 150; i++) text += i + '👋💡啊世界é\u0000\ud801x\udf00'
    for (const n of [0, 1, 7, 8, 9, 31, 32, 63, 64, 127, 128, 129, 191, 192, 255, 256, 1023, 1024, 1025, 2048]) {
      const value = text.slice(0, n)
      assert.deepEqual(iconv.encode(value, 'utf8'), reference.encode(value, 'utf8'))
      for (const part of [value + '\ud800', '', '\udc00' + value, '\udbff']) {
        assert.deepEqual(b.write(part), a.write(part))
      }
      assert.deepEqual(b.end(), a.end())
    }
    // An ASCII prefix must never force a lossy conversion of the suffix.
    const late = 'x'.repeat(2048) + text
    const bytes = reference.encode(late, 'utf8')
    assert.deepEqual(iconv.encode(late, 'utf8'), bytes)
    const input = new Uint8Array(new SharedArrayBuffer(bytes.length + 4), 2, bytes.length)
    input.set(bytes)
    const first = reference.getDecoder('utf8')
    const second = iconv.getDecoder('utf8')
    for (const chunk of [input.subarray(0, 2051), input.subarray(2051), input]) {
      assert.equal(second.write(chunk), first.write(chunk))
    }
    assert.equal(second.end(), first.end())
  })

  it('decodes offset UTF-8 views, leading BOMs and malformed sequences across fallback boundaries', () => {
    const body = Buffer.from(Array.from({ length: 160 }, (_, i) => i + ' / 台北 / 📦 / café / Москва\n').join(''))
    const cases = ['80', 'c0af', 'c280', 'e09f80', 'edbfbd', 'f0808080', 'f09f8c8f', 'f4908080', 'f5808080', 'f09fab']
    for (const offsets of [[0], [255], [254, 511], [256, 1022], [2047, 2048, 2049], [body.length - 1]]) {
      for (const hex of cases) {
        for (const prefix of ['', '\ufeff', '\ufeff\ufeff']) {
          const value = Buffer.from(body)
          for (const at of offsets) Buffer.from(hex, 'hex').copy(value, at)
          const source = Buffer.concat([Buffer.from('!!' + prefix), value, Buffer.from('!!')])
          const view = new Uint8Array(source.buffer, source.byteOffset + 2, source.length - 4)
          assert.equal(iconv.decode(view, 'utf8'), reference.decode(view, 'utf8'))
        }
      }
    }
    const run = Buffer.concat([body.subarray(0, 254), Buffer.alloc(4096, 0x80), body])
    assert.equal(iconv.decode(run, 'utf8'), reference.decode(run, 'utf8'))
  })

  it('handles every offset in mixed single- and double-byte blocks', () => {
    for (const name of ['windows1251', 'pt154', 'rk1048', ...multibyte]) {
      if (!reference.encodingExists(name)) continue
      const seed = name === 'big5' ? '訂單資料 ABCd 123' : '你好ꞏПривет~鷗日本語한글'
      const record = Array.from({ length: 12 }, (_, i) => i + seed).join('')
      for (let pos = 0; pos < 64; pos++) {
        const text = 'A'.repeat(pos) + record + '\0\ud812\udc88 \ud800!ё' + pos
        const bytes = reference.encode(text, name)
        assert.deepEqual(iconv.encode(text, name), bytes)
        const mixed = Buffer.concat([
          bytes.subarray(0, pos),
          Buffer.from([0x88, 0x62, 0x81, 0x30, 0x81, 0x30, 0xff, 0, 0x81]),
          bytes,
        ])
        assert.equal(iconv.decode(mixed, name), reference.decode(mixed, name))
        const a = reference.getDecoder(name)
        const b = iconv.getDecoder(name)
        for (const chunk of [mixed.subarray(0, 64 + pos), mixed.subarray(64 + pos), bytes]) {
          assert.equal(b.write(chunk), a.write(chunk))
        }
        assert.equal(b.end(), a.end())
      }
    }
  })

  it('throws on each truncated multibyte tail in fatal mode and resets after end', () => {
    for (const label of multibyte) {
      const bytes = reference.encode('中', label)
      const samples = label === 'gb18030' || label === 'gbk' ? [bytes, reference.encode('🌍', 'gb18030')] : [bytes]
      for (const sample of samples) {
        for (let cut = 1; cut < sample.length; ++cut) {
          const decoder = iconv.getDecoder(label, { fatal: true })
          assert.equal(decoder.write(sample.subarray(0, cut)), '', label)
          assert.throws(() => decoder.end(), { name: 'TypeError', message: 'Invalid multibyte sequence' }, label)
          assert.equal(decoder.write(bytes), '中', label)
          assert.equal(decoder.end(), '', label)
        }
      }
    }
  })

  it('handles invalid pairs, custom replacements and retries after fatal errors', () => {
    const bytes = Buffer.from('413080a0817f81803081308130feff80308130ff4281', 'hex')
    for (const label of [...multibyte, 'windows1253', 'cesu8', 'utf32le']) {
      for (const defaultCharUnicode of ['', '$&', '🙂', '\ufeff']) {
        const options = { defaultCharUnicode }
        for (let cut = 0; cut <= bytes.length; ++cut) {
          const a = reference.getDecoder(label, options)
          const b = iconv.getDecoder(label, options)
          const first = Buffer.from(bytes.subarray(0, cut))
          assert.equal(b.write(first), a.write(first), label)
          first.fill(0)
          assert.equal(b.write(bytes.subarray(cut)), a.write(bytes.subarray(cut)), label)
          assert.equal(b.end(), a.end(), label)
        }
      }
      const fatal = iconv.getDecoder(label, { fatal: true })
      assert.throws(
        () => {
          fatal.write(bytes)
          fatal.end()
        },
        TypeError,
        label,
      )
      assert.equal(fatal.write(iconv.encode('OK', label)), 'OK', label)
    }
  })

  it('switches between shared single bytes, whole chunks and empty views without losing state', () => {
    const shared = new Uint8Array(new SharedArrayBuffer(1))
    for (const label of [...multibyte, 'iso2022jp']) {
      const data = Buffer.concat([
        reference.encode('中文日😱', label),
        Buffer.from('818030813081301b244221ff8fa2af81', 'hex'),
        reference.encode('A語𠕇', label),
      ])
      for (const step of [1, 2, 3, 4, 8]) {
        const expected = reference.getDecoder(label)
        const actual = iconv.getDecoder(label)
        for (let index = 0; index < data.length; ) {
          shared[0] = data[index++]
          assert.equal(actual.write(shared), expected.write(shared), label)
          shared[0] = 0
          const chunk = data.subarray(index, index + step - 1)
          assert.equal(actual.write(chunk), expected.write(chunk), label)
          index += chunk.length
        }
        assert.equal(actual.end(), expected.end(), label)
      }
    }
  })

  it('isolates interleaved decoders across flushes and repeated use', () => {
    for (const label of [...multibyte, 'iso-2022-jp']) {
      const text = label === 'iso-2022-jp' ? '日本' : '中'
      const encoded = reference.encode(text, label)
      const first = encoded.subarray(0, 1)
      const rest = encoded.subarray(1)
      const a = iconv.getDecoder(label)
      const b = iconv.getDecoder(label)
      const c = iconv.getDecoder(label)
      assert.equal(a.write(first), '', label)
      assert.equal(b.write(first), '', label)
      assert.equal(a.end(), '\ufffd', label)
      assert.equal(c.write(first), '', label)
      assert.equal(a.write(Buffer.from('a')), 'a', label)
      assert.equal(b.write(rest), text, label)
      assert.equal(c.write(rest), text, label)
      for (const decoder of [b, a, c, a]) {
        assert.equal(decoder.end(), reference.getDecoder(label).end(), label)
        assert.equal(decoder.write(encoded), text, label)
      }
    }
  })

  it('preserves Big5 sequences, surrogate pairs and callback cancellation', () => {
    for (const label of [...multibyte, 'cp1251', 'utf8', 'utf32be']) {
      const options = { encodeLegacyChars: true, defaultCharByte: 0 }
      const expected = reference.getEncoder(label, options)
      const actual = iconv.getEncoder(label, options)
      for (const part of ['Ê', '\u0304', 'ê\ud800', '', '中\ud83d', '\udca1', 'Ê', 'ê\u030c', '\ud800']) {
        assert.deepEqual(actual.write(part), expected.write(part), label)
      }
      assert.deepEqual(actual.end(), expected.end(), label)
    }
    const seen: [string, number][] = []
    const result = iconv.encode('A🙂B😐', 'gbk', {
      invalidCharHandler(char, index) {
        seen.push([char, index])
        return index === 1 ? '!' : true
      },
    })
    assert.equal(result, null)
    assert.deepEqual(seen, [
      ['🙂', 1],
      ['😐', 3],
    ])
  })

  it('uses only the supplied view and never reuses a mutable result', () => {
    for (const label of ['utf8', 'gb18030', 'gbk', 'big5', 'win1251']) {
      const input = iconv.encode(sample, label)
      const copy = Buffer.from(input)
      input.fill(0)
      assert.deepEqual(iconv.encode(sample, label), copy)
      const shared = new SharedArrayBuffer(copy.length + 8)
      const view = new Uint8Array(shared, 4, copy.length)
      view.set(copy)
      const expected = reference.decode(copy, label)
      assert.equal(iconv.decode(view, label), expected)
      assert.equal(iconv.decode(new DataView(shared, 4, view.length), label), expected)
      assert.equal(iconv.decode(view.slice().buffer, label), expected)
      view.fill(0)
      assert.equal(iconv.decode(view, label), reference.decode(view, label))
    }
  })

  it('initializes unused capacity behind a shortened output view', () => {
    const text = 'a🌍你'.repeat(3000) + 'b'
    for (const label of ['windows1251', 'gb18030', 'big5', 'utf32le', 'utf32be', 'cesu8', 'utf8']) {
      const bytes = iconv.encode(text, label)
      assert.deepEqual(bytes, reference.encode(text, label))
      const unused = new Uint8Array(bytes.buffer, bytes.byteOffset + bytes.length)
      assert(
        unused.every((value) => value === 0),
        label,
      )
    }
  })

  it('preserves mappings, exceptions and fallbacks at the short-string cutoff', () => {
    for (const label of [...multibyte, 'windows1251', 'cp864', 'viscii', 'ascii']) {
      for (const length of [1, 2, 3, 4, 8, 15, 16, 17, 23, 24, 27, 28, 31, 32, 33]) {
        const base = '文A語1??Ё丙'.repeat(5).slice(0, length)
        for (const word of ['文', '€', '\u0000', '¥', 'ｱ', 'д', '\ud800', '\udfff', '𠂊', '💡', 'Ê\u0304']) {
          for (const pos of [0, length >>> 1, Math.max(0, length - word.length)]) {
            const text = base.slice(0, pos) + word + base.slice(pos + word.length)
            for (const options of [
              undefined,
              { defaultCharByte: 0 },
              { defaultCharByte: 255, encodeLegacyChars: true },
            ]) {
              assert.deepEqual(iconv.encode(text, label, options), reference.encode(text, label, options), label)
            }
          }
        }
      }
    }
  })

  it('keeps small pooled results independent across offsets, slabs and stack boundaries', () => {
    const retained: [Buffer, Buffer][] = []
    for (const label of [...multibyte, 'windows-1251', 'latin1', 'utf7', 'utf7imap', 'iso2022jp']) {
      for (const length of [0, 1, 7, 8, 9, 16, 63, 64, 65, 127, 128, 129, 255, 256, 257, 511, 512, 513, 4096]) {
        const text = 'A你\u0000💡Ê\u0304日💚'.repeat(Math.ceil(length / 8)).slice(0, length)
        for (const options of [undefined, { encodeLegacyChars: true }]) {
          const bytes = iconv.encode(text, label, options)
          retained.push([bytes, reference.encode(text, label, options)])
          iconv.encode(text, label, options).fill(0)
        }
      }
    }
    for (const [bytes, expected] of retained) assert.deepEqual(bytes, expected)
  })

  it('matches stream methods and their argument counts for all built-ins', () => {
    const methods = ['write', 'end', 'encode', 'decode', 'writeWithBOM', 'findIdx']
    const shape = (value: object) =>
      methods.map((key) => {
        const member = Reflect.get(value, key)
        return typeof member === 'function' ? member.length : undefined
      })
    for (const label of builtins) {
      for (const options of [
        undefined,
        {},
        { addBOM: true, encodeLegacyChars: true },
        { fatal: true, stripBOM: false },
        { invalidCharHandler: () => false },
      ]) {
        const [expected, actual] = [reference, iconv].map((lib) => {
          const codec = lib.getCodec(label)
          assert('createEncoder' in codec)
          return [
            lib.getEncoder(label, options),
            lib.getDecoder(label, options),
            lib.encodeStream(label, options),
            lib.decodeStream(label, options),
            codec.createEncoder(options, lib),
            codec.createDecoder(options, lib),
          ].map(shape)
        })
        assert.deepEqual(actual, expected, label)
      }
    }
  })

  it('preserves the optional one-shot method on low-level encoders', () => {
    for (const label of builtins) {
      const a = reference.getEncoder(label)
      const b = iconv.getEncoder(label)
      assert.equal(typeof b.encode, typeof a.encode, label)
      if (a.encode && b.encode) assert.deepEqual(b.encode(textFor(label)), a.encode(textFor(label)), label)
    }
  })

  it('validates options and exposes the same error type and message', () => {
    function errorOf(fn: () => unknown) {
      try {
        fn()
      } catch (error) {
        return [(error as Error).name, (error as Error).message]
      }
    }
    for (const label of builtins) {
      for (const options of [
        { defaultCharByte: -1 },
        { defaultCharByte: 256 },
        { defaultCharByte: 0.5 },
        { defaultCharByte: 27 },
      ]) {
        assert.deepEqual(
          errorOf(() => iconv.getEncoder(label, options)),
          errorOf(() => reference.getEncoder(label, options)),
          label,
        )
      }
      const invalid = { defaultCharUnicode: 3 as unknown as string }
      assert.deepEqual(
        errorOf(() => iconv.getDecoder(label, invalid)),
        errorOf(() => reference.getDecoder(label, invalid)),
        label,
      )
    }
  })

  it('matches detached input behavior for each decoder', () => {
    const detached = new Uint8Array(4)
    structuredClone(detached.buffer, { transfer: [detached.buffer] })
    function result(call: () => string) {
      try {
        return call()
      } catch (error) {
        return (error as Error).name
      }
    }
    for (const label of builtins) {
      assert.equal(
        result(() => iconv.decode(detached, label)),
        result(() => reference.decode(detached, label)),
        label,
      )
      assert.equal(
        result(() => iconv.getDecoder(label).write(detached)),
        result(() => reference.getDecoder(label).write(detached)),
        label,
      )
    }
  })

  it('keeps state across repeated escape sequences, shifts and incomplete input', () => {
    for (const label of ['utf7', 'utf7imap', 'iso-2022-jp']) {
      for (const unit of ['a日本語', '日本語a', '£+💡', '¥あ¥', '\ufeffAB', '\udc00a\ud800', '字&+~']) {
        const input = unit.repeat(1200)
        const bytes = reference.encode(input, label)
        assert.deepEqual(iconv.encode(input, label), bytes, label)
        assert.equal(iconv.decode(bytes, label), reference.decode(bytes, label), label)
      }
      for (const hex of ['1b2842', '1b244221', '24241b', '1b28491b2842', '2b4141', '262b', '410e0f']) {
        const input = Buffer.from(hex.repeat(1200), 'hex')
        assert.equal(iconv.decode(input, label), reference.decode(input, label), label)
      }
      for (const tail of ['+/v8', '+/v8-', '&,v8', '&,v8-', '+/v8AQQ', '&,v8AQQ']) {
        const input = Buffer.from(tail)
        assert.equal(iconv.decode(input, label), reference.decode(input, label), label)
      }
    }
  })

  it('checks every byte and character boundary before repeating a block', () => {
    for (const label of [...multibyte, 'utf8', 'windows1251']) {
      for (const unit of ['A中B', 'Ω'.repeat(9) + '語', '\udc00\ud800', '\ufeffab', 'A\0€B\udfff']) {
        const text = unit.repeat(4096)
        const bytes = reference.encode(text, label)
        assert.deepEqual(iconv.encode(text, label), bytes)
        assert.equal(iconv.decode(bytes, label), reference.decode(bytes, label))
        bytes[bytes.length - 2] ^= 0x5a
        assert.equal(iconv.decode(bytes, label), reference.decode(bytes, label))
        const changed = text.slice(0, -2) + 'XY'
        assert.deepEqual(iconv.encode(changed, label), reference.encode(changed, label))
      }
      for (const hex of ['818181', '3081', '30813081', '7f81', '81', '8090ef', 'bbbfef']) {
        const bytes = Buffer.alloc(49152).fill(Buffer.from(hex, 'hex'))
        assert.equal(iconv.decode(bytes, label), reference.decode(bytes, label), label)
      }
    }
  })

  it('uses the selected backend and honors registered overrides after a cache hit', () => {
    const saved = iconv.encodings
    const backend = iconv.backend
    try {
      iconv.encode('Ж', 'gbk')
      iconv.addEncoding({ custom: 'gbk' })
      assert.deepEqual(iconv.encode('Ж', 'custom'), reference.encode('Ж', 'gbk'))
      assert.equal(iconv.decode(Buffer.from('Ж'), 'custom'), reference.decode(Buffer.from('Ж'), 'gbk'))
      assert.equal(iconv.getCodec('custom'), iconv.getCodec('gbk'))
      iconv.addEncoding({ gbk: 'utf8' }, { replace: true })
      assert.deepEqual(iconv.encode('Ж', 'custom'), Buffer.from('Ж'))
      assert.equal(iconv.decode(Buffer.from('Ж'), 'custom'), 'Ж')
      iconv.setBackend(web.backend as typeof backend)
      assert.equal(iconv.encode('Ж', 'win1251').constructor, Uint8Array)
      assert.equal(iconv.decode(web.encode('中文', 'big5'), 'big5'), '中文')
    } finally {
      iconv.encodings = saved
      iconv.setBackend(backend)
    }
  })

  it('supports Node collect, Web Streams and split BOM callbacks', async () => {
    const output = Readable.from(['A', '中', '\ud83d', '\ude00']).pipe(iconv.encodeStream('gb18030'))
    const bytes = await new Promise<Buffer>((resolve, reject) => {
      output.collect((error, value) => (error ? reject(error) : resolve(value!)))
    })
    assert.deepEqual(bytes, reference.encode('A中😀', 'gb18030'))
    const stream = iconv.decodeStream('gb18030')
    let text = ''
    stream.on('data', (chunk) => {
      text += chunk
    })
    const end = once(stream, 'end')
    for (const byte of bytes) stream.write(Buffer.of(byte))
    stream.end()
    await end
    assert.equal(text, 'A中😀')
    let count = 0
    const decoder = iconv.decodeWebStream('utf8', { stripBOM: () => count++ })
    const reader = new ReadableStream({
      start(controller) {
        controller.enqueue(Uint8Array.of(0xef))
        controller.enqueue(Uint8Array.of(0xbb, 0xbf, 0x61))
        controller.close()
      },
    })
      .pipeThrough(decoder)
      .getReader()
    assert.equal((await reader.read()).value, 'a')
    assert.equal((await reader.read()).done, true)
    assert.equal(count, 1)
  })

  it('shares portable codec classes and JIS data with the web and per-codec entries', () => {
    assert(iconv instanceof web.constructor)
    for (const label of builtins) {
      assert.equal(iconv.getCodec(label).constructor, web.getCodec(label).constructor, label)
    }
    const iso = 'iso2022jp'
    const codec = web.getCodec(iso)
    const bytes = web.encode('中', iso)
    const toText: Uint16Array = Reflect.get(codec, 'decodeTable')
    const offset = Reflect.get(codec, 'encodeTable')['中'.charCodeAt(0)] - 1
    const saved = toText[offset]
    try {
      toText[offset] = 67
      assert.equal(iconv.decode(bytes, iso), 'C')
      assert.equal(codecs.iso2022jp.decode(bytes), 'C')
    } finally {
      toText[offset] = saved
    }
  })
})
