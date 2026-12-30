import { isAscii } from 'node:buffer'
import * as native from '../index.js'
import { jis } from './shared.js'
import { encodeInto } from './output.js'
import { stableBytes } from './input.js'
import { getDefaultCharByte } from '../dist/portable/lib/encoding-handler.js'
import { getDefaultCharUnicode } from '../dist/portable/lib/decoding.js'
import type { iso2022jp } from '../dist/portable/encodings/iso2022jp.js'
import type { FactoryCodec } from '../dist/portable/lib/encoding-registry.js'
import NodeIconv from '../dist/portable/lib/iconv-node.js'
import original from '../dist/portable/backends/node.js'
import { node, backendModified, streamOwner, restorePending } from './backend.js'
import type { FastEncoder } from './encoder.js'
import type { DecoderStream, DecodeOptions } from '../dist/portable/lib/iconv.js'
import type { FastCodec } from './tables.js'

const empty = new Uint8Array(0)

// The portable UTF-7 decoder reads a byte view even when empty.
function checkView(bytes: Uint8Array) {
  if (bytes.length === 0 && !Buffer.isBuffer(bytes)) Buffer.from(bytes.buffer, bytes.byteOffset, 0)
}

function utf7(imap: boolean, codec: FactoryCodec<Buffer>): FastCodec {
  const { createDecoder } = codec
  const writer = {
    writeTo: (text: string, out: Buffer, offset: number) => native.encodeUtf7To(text, out, offset, imap),
  }
  return {
    // A single shifted UTF-16 unit takes up to 3 Base64 characters and two delimiters.
    encode: (text) => (text.length <= 128 ? encodeInto(writer, text, 5) : native.encodeUtf7(text, imap)),
    decode(bytes) {
      checkView(bytes)
      return native.decodeUtf7(bytes, imap)
    },
    encoder() {
      const state = new native.Utf7Encoder(imap)
      const encoder: FastEncoder = {
        write: (text) => state.write(text, false),
        end() {
          if (!imap) return undefined
          const result = state.write('', true)
          return result.length ? result : undefined
        },
      }
      if (imap) {
        encoder.encode = (text) => state.write(text, true)
        encoder.transfer = (target) => {
          Object.assign(target, { inBase64: state.inBase64, bits: state.bits, nbits: state.nbits })
        }
      }
      return encoder
    },
    decoder(options?: DecodeOptions) {
      const fatal = !!options?.fatal
      const state = new native.Utf7Decoder(imap, fatal)
      let portable: DecoderStream | undefined
      function convert(bytes: Uint8Array, finish: boolean) {
        if (!finish) checkView(bytes)
        const result = state.write(bytes, finish)
        if (result === null) throw new TypeError('Invalid UTF-7 sequence')
        return result
      }
      return {
        write(bytes) {
          if (portable) return portable.write(bytes)
          if (!backendModified) return convert(stableBytes(bytes), false)
          portable = createDecoder.call(codec, { fatal }, streamOwner)
          const pending = state.pendingBytes()
          if (pending.length) restorePending(portable, pending)
          return portable.write(bytes)
        },
        end: () => (portable ? portable.end() : convert(empty, true) || undefined),
      }
    },
  }
}

function plainJp(bytes: Uint8Array) {
  return isAscii(bytes) && !bytes.includes(0x1b) && !bytes.includes(0x0e) && !bytes.includes(0x0f)
}

const jpWriter = { writeTo: native.encodeJpTo }

type JisCodec = FactoryCodec<Buffer> & Pick<InstanceType<typeof iso2022jp>, 'encodeTable' | 'decodeTable'>

// A one-byte ISO-2022-JP write normally emits zero or one code unit.
// Give the portable state machine reusable storage for these short writes.
// Only the default synchronous decoder uses it, so it cannot call out to
// replacement handlers while the scratch space is in use.
let shortJpApi: NodeIconv | undefined
function shortJpBackend() {
  if (shortJpApi) return shortJpApi
  const units = new Uint16Array(32)
  return (shortJpApi = new NodeIconv({
    ...original,
    allocRawChars(length) {
      return length <= units.length ? units : new Uint16Array(length)
    },
    rawCharsToResult(chars, length) {
      if (!length) return ''
      if (length === 1) return String.fromCharCode(chars[0])
      if (length === 2) return String.fromCharCode(chars[0], chars[1])
      return original.rawCharsToResult(chars, length)
    },
  }))
}

export function japanese(codec: JisCodec): FastCodec {
  const { encodeTable, decodeTable, createDecoder } = codec
  let idle: native.JpDecoder | undefined
  return {
    shared: jis,
    encode(text) {
      if (!/[\u0100-\uffff]/.test(text)) {
        const bytes = Buffer.from(text, 'latin1')
        if (plainJp(bytes)) return bytes
      }
      // Allow the character, a change of character set and a final return to ASCII.
      return text.length <= 128 ? encodeInto(jpWriter, text, 8) : native.encodeJp(text)
    },
    decode(bytes) {
      if (bytes.length && bytes[0] < 128 && bytes[0] !== 0x1b && plainJp(bytes)) {
        const input = Buffer.isBuffer(bytes) ? bytes : Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength)
        return input.toString('latin1')
      }
      return native.decodeJp(bytes)
    },
    encoder(options) {
      const byte = getDefaultCharByte(options)
      if (byte >= 128 || byte === 14 || byte === 15 || byte === 27) {
        throw new TypeError('ISO-2022-JP defaultCharByte must be an ASCII byte other than ESC, SO or SI')
      }
      const legacy = !!options?.encodeLegacyChars
      const encoder = new native.JpEncoder(byte, legacy)
      return {
        options: { defaultCharByte: byte, encodeLegacyChars: legacy },
        transfer(target) {
          Object.assign(target, { state: encoder.state, leadSurrogate: encoder.leadSurrogate })
        },
        write: (text) => encoder.write(text, false, encodeTable),
        end() {
          const tail = encoder.write('', true, encodeTable)
          return tail.length ? tail : undefined
        },
      }
    },
    decoder(options) {
      const replacement = getDefaultCharUnicode(options)
      const fatal = !!options?.fatal
      const simple = !fatal && replacement === '\ufffd'
      let decoder: native.JpDecoder | undefined
      let small: DecoderStream | undefined
      function transfer() {
        if (small) {
          Reflect.set(small, 'backend', node)
        } else {
          small = createDecoder.call(codec, { defaultCharUnicode: replacement, fatal }, streamOwner)
          if (decoder) {
            Object.assign(small, decoder.snapshot(), { decodeTable })
            decoder = undefined
          }
        }
      }
      function check<T>(value: T | null) {
        if (value === null) throw new TypeError('Invalid ISO-2022-JP sequence')
        return value
      }
      return {
        write(bytes) {
          if (backendModified) transfer()
          if (small) return small.write(bytes)
          if (!decoder) {
            if (!bytes.length) return ''
            // Keep the state on one side of the native boundary for each stream.
            if (simple && bytes.length <= 16 && codec.decodeTable === decodeTable) {
              small = createDecoder.call(codec, undefined, shortJpBackend())
              return small.write(bytes)
            }
            if (simple && idle) {
              decoder = idle
              idle = undefined
            } else {
              decoder = new native.JpDecoder(replacement, fatal)
            }
          }
          return check(decoder.write(stableBytes(bytes), decodeTable))
        },
        end() {
          if (backendModified) transfer()
          if (small) {
            const next = small
            small = undefined
            return next.end()
          }
          if (!decoder) return
          const result = decoder.end()
          if (simple) idle = decoder
          decoder = undefined
          return check(result)
        },
      }
    },
  }
}

export function stateful(name: string, codec: FactoryCodec<Buffer>) {
  if (name === 'utf7' || name === 'utf7imap') return utf7(name === 'utf7imap', codec)
}
