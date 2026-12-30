import { backendModified, restorePending } from './backend.js'
import { shortView, setSlab } from './string-view.js'
import { isAscii } from 'node:buffer'
import type { FastEncoder } from './encoder.js'
import { jis, gbRanges, type SharedMapping } from './shared.js'
import {
  SHORT_LIMIT,
  isNarrow,
  hasWideSampleAfterFirst,
  JS_TABLE_LIMIT,
  tryAscii,
  encodeTable,
  encodeInto,
  encodeSingleMapped,
  encodeShortMultibyte,
  encodeShortSingle,
} from './output.js'
import { MIN_PERIODIC_LENGTH, repeatedText, repeatBuffer, repeatString } from './periodic.js'
import * as native from '../index.js'
import { reusableDecoder, stableBytes } from './input.js'
import { getDefaultCharByte } from '../dist/portable/lib/encoding-handler.js'
import { getDefaultCharUnicode } from '../dist/portable/lib/decoding.js'
import type { DecodeOptions, EncodeOptions, DecoderStream, EncoderStream } from '../dist/portable/lib/iconv.js'
import type { _sbcs } from '../dist/portable/encodings/sbcs-codec.js'

type SingleByte = InstanceType<typeof _sbcs>
const names = native.multibyteNames()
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
// Node 22's built-in writer is particularly fast for short ASCII strings.
const probeSingleAscii = !shortView || process.versions.modules === '127'
const shortTables: Uint16Array[] = []
const jsMultibyteLimit = setSlab ? 12 : JS_TABLE_LIMIT
const jsSingleLimit = shortView ? 16 : process.arch === 'arm64' ? JS_TABLE_LIMIT : 32
const fastByteLength = Number(process.versions.node.split('.')[0]) >= 25

export interface FastCodec {
  readonly shared?: SharedMapping
  encode?(text: string): Buffer
  decode?(bytes: Uint8Array): string
  encoder?(options?: EncodeOptions): FastEncoder
  decoder?(options?: DecodeOptions): DecoderStream
}

export class TableCodec implements FastCodec {
  readonly id: number
  readonly name: string
  readonly #reader?: typeof native.decodeGbk
  readonly single?: SingleByte
  readonly ascii: boolean
  readonly jsLimit: number
  // Each registry has its own mutable codec. Only the private unmodified
  // tables above are shared between registries.
  readonly shared?: SharedMapping
  // Back off briefly after a block required the native state machine.
  retryNative = 0
  exposed = false
  loadFactories?: () => void
  factories?: {
    encoder(options: EncodeOptions): EncoderStream<Buffer, false>
    decoder(options: DecodeOptions): DecoderStream
  }
  get mutable() {
    if (!this.exposed && !this.shared?.exposed && !backendModified) return
    if (!this.factories) this.loadFactories?.()
    return this.factories
  }
  readonly #defaultDecoder?: ReturnType<typeof reusableDecoder>

  constructor(name: string, single?: SingleByte) {
    if (name === 'eucjp') this.shared = jis
    if (name === 'gbk' || name === 'gb18030') this.shared = gbRanges
    this.id = single ? native.singleByteId(single.encodeBuf, single.decodeBuf) : names.indexOf(name)
    this.#reader = single ? (this.id < 0 ? undefined : native.mappedReader(this.id)) : readers[this.id]
    this.name = name
    this.single = single
    this.ascii = single?.asciiCompatible ?? true
    // Default one-shot calls can go straight to the shared writer when
    // the adapter handles both string widths and no JIS setup is due.
    const direct = this.id >= 0 && this.shared !== jis && (single ? setSlab !== undefined : shortView)
    this.jsLimit = direct ? (single ? jsSingleLimit : jsMultibyteLimit) : SHORT_LIMIT
    if (!single) this.#defaultDecoder = reusableDecoder(this.id, name === 'gb18030' || name === 'gbk')
  }

  // EUC-JP's portable encoder snapshots JIS X 0208 on first use. Keep
  // that snapshot for callbacks and public mappings accessed later.
  #prepareJisEncoder() {
    if (!jis.encoderReady) {
      this.factories!.encoder({})
      jis.encoderReady = true
    }
  }

  encode(text: string, fallback = 0x3f, legacy = false): Buffer {
    if (this.shared === jis) this.#prepareJisEncoder()
    const length = text.length
    if (length > 0 && length <= SHORT_LIMIT) {
      if (this.single) {
        if (probeSingleAscii && length > JS_TABLE_LIMIT && this.ascii && text.charCodeAt(0) < 128) {
          const bytes = tryAscii(text)
          if (bytes) return bytes
        }
        if (length > jsSingleLimit && this.id >= 0 && fallback === 0x3f)
          return encodeSingleMapped(text, this.id, length)
        if (length <= 32) return encodeShortSingle(text, this.single.encodeBuf, fallback)
      } else if (!legacy && fallback === 0x3f) {
        if (length <= jsMultibyteLimit) {
          const table = (shortTables[this.id] ??= native.multibyteEncodeTable(this.id))
          const bytes = encodeShortMultibyte(text, table, this.name)
          if (bytes) return bytes
        }
        return encodeTable(text, this.id)
      }
    }
    return this.#encodeRemaining(text, fallback, legacy)
  }

  // Keep the common short call small enough for V8 to inline.
  #encodeRemaining(text: string, fallback: number, legacy: boolean): Buffer {
    const length = text.length
    if (length > SHORT_LIMIT && this.ascii && isNarrow(text)) {
      const simple = !legacy && this.id >= 0 && fallback === 0x3f
      const maybeAscii = (text.charCodeAt(0) | text.charCodeAt(length - 1)) < 128 && !hasWideSampleAfterFirst(text)
      if (fastByteLength && maybeAscii && Buffer.byteLength(text) === length) return Buffer.from(text, 'latin1')
      if ((this.single && simple) || (!fastByteLength && maybeAscii)) {
        const bytes = Buffer.from(text, 'latin1')
        if (!fastByteLength && maybeAscii && isAscii(bytes)) return bytes
        // For these single-byte tables each Latin-1 unit emits one byte.
        // This call owns the new view. Rewrite only its contents in place.
        if (this.single && simple) {
          native.remapNarrow(bytes, this.id)
          return bytes
        }
      }
      if (simple) {
        const storage = new ArrayBuffer(this.name === 'gb18030' ? length * 4 : length * 2)
        const written = native.encodeNarrow(text, this.id, storage)
        return Buffer.from(storage, 0, written)
      }
    }
    if (text.length >= MIN_PERIODIC_LENGTH && !legacy) {
      const width = repeatedText(text)
      if (width) return repeatBuffer(this.encode(text.slice(0, width), fallback), text.length / width)
    }
    let width = this.single ? 1 : 2
    if (this.name === 'gb18030' || (legacy && this.name === 'gbk')) width = 4
    if (legacy && this.name === 'eucjp') width = 3
    return encodeInto(this, text, width, fallback, legacy, !legacy && fallback === 0x3f ? this.id : -1)
  }

  writeTo(text: string, out: Buffer, offset: number, fallback: number, legacy: boolean) {
    if (!this.single) return native.encodeMultibyte(text, this.id, out, offset, fallback, legacy)
    const table = this.single.encodeBuf
    return native.encodeSingleByte(text, table, out, offset, fallback, this.id)
  }

  decode(bytes: Uint8Array): string {
    if (!this.#reader) return native.decodeSingleByte(stableBytes(bytes), this.single!.decodeBuf)
    // Rust declines shared memory. Retry with a private snapshot if a worker can modify the input.
    const result = this.#reader(bytes)
    if (typeof result === 'string') return result
    if (result === null) return this.decode(new Uint8Array(bytes))
    // A numeric result is a verified complete record shorter than the probe window.
    const unit = new Uint8Array(bytes.buffer, bytes.byteOffset, result)
    return repeatString(this.decode(unit), bytes.length / result)
  }

  encoder(options?: EncodeOptions): FastEncoder {
    const fallback = getDefaultCharByte(options)
    const legacy = !this.single && !!options?.encodeLegacyChars
    const sequences = legacy && this.name === 'big5hkscs'
    let pending = ''
    const encode = (text: string) => {
      const complete = pending + text
      pending = ''
      return this.encode(complete, fallback, legacy)
    }
    // The public encoder created alongside this one snapshots the JIS table.
    if (this.shared === jis) jis.encoderReady = true
    return {
      options: { defaultCharByte: fallback, encodeLegacyChars: legacy },
      write: (text) => {
        if (pending) text = pending + text
        let end = text.length
        if ((text.charCodeAt(end - 1) & 0xfc00) === 0xd800) end--
        // A combining mark in the next chunk may complete this Big5 character.
        if (sequences && (text[end - 1] === 'Ê' || text[end - 1] === 'ê')) end--
        pending = text.slice(end)
        return this.encode(text.slice(0, end), fallback, legacy)
      },
      encode: this.single ? encode : undefined,
      end: () => (pending ? encode('') : undefined),
      transfer(original) {
        if (pending) restorePending(original, pending)
      },
    }
  }

  decoder(options?: DecodeOptions): DecoderStream {
    const replacement = getDefaultCharUnicode(options)
    const fatal = !!options?.fatal
    let portable: DecoderStream | undefined
    const switchDecoder = () => (portable ??= this.mutable!.decoder({ defaultCharUnicode: replacement, fatal }))
    if (this.single) {
      return {
        write: (bytes) => {
          if (portable || this.mutable) return switchDecoder().write(bytes)
          const text = this.decode(bytes)
          if (fatal && text.includes('\ufffd')) throw new TypeError('Invalid byte in ' + this.name)
          return replacement === '\ufffd' ? text : text.replace(/\ufffd/g, () => replacement)
        },
        end: () => undefined,
      }
    }
    const simple = !fatal && replacement === '\ufffd' ? this.#defaultDecoder?.() : undefined
    const decoder = simple ?? new native.MultibyteDecoder(this.id, replacement, fatal)
    const transfer = () => {
      // Switch at a character boundary, including when the previous
      // write left the first one to three bytes of a character in Rust.
      const pending = decoder.pendingBytes()
      const next = switchDecoder()
      if (pending?.length) restorePending(next, pending)
      return next
    }
    return {
      write: (bytes) => {
        if (portable) return portable.write(bytes)
        if (this.mutable) return transfer().write(bytes)
        return simple ? simple.write(bytes) : checked(decoder.write(stableBytes(bytes)))
      },
      end: () => {
        if (portable) return portable.end()
        if (this.mutable) return transfer().end()
        const result = decoder.end()
        return result === undefined ? undefined : checked(result)
      },
    }
  }
}

function checked(result: string | null) {
  if (result === null) throw new TypeError('Invalid multibyte sequence')
  return result
}

export function multibyte(name: string) {
  return names.includes(name) ? new TableCodec(name) : undefined
}
