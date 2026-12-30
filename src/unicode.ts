import * as native from '../index.js'
import node from '../dist/portable/backends/node.js'
import { stableBytes } from './input.js'
import { encodeInto } from './output.js'
import { BOM_BYTES } from '../dist/portable/lib/bom-handling.js'
import { getDefaultCharUnicode } from '../dist/portable/lib/decoding.js'
import type NodeIconv from '../dist/portable/lib/iconv-node.js'
import { backendModified, streamOwner, restorePending } from './backend.js'
import type { FactoryCodec } from '../dist/portable/lib/encoding-registry.js'
import type { DecodeOptions, DecoderStream } from '../dist/portable/lib/iconv.js'
import type { FastEncoder } from './encoder.js'
import type { FastCodec } from './tables.js'

// Retain only a possible prefix of a two- or three-byte sequence.
function cesuTail(bytes: Uint8Array) {
  if (!bytes.length) return 0
  const last = bytes[bytes.length - 1]
  if (last >= 0xc0 && last < 0xf0) return 1
  const before = bytes[bytes.length - 2]
  return (last & 0xc0) === 0x80 && (before & 0xf0) === 0xe0 ? 2 : 0
}

class UnicodeCodec implements FastCodec {
  constructor(
    private readonly cesu: boolean,
    private readonly big: boolean,
    private readonly createDecoder: FactoryCodec<Buffer>['createDecoder'],
  ) {}

  encode(text: string) {
    return encodeInto(this, text, this.cesu ? 3 : 4)
  }

  writeTo(text: string, bytes: Buffer, offset: number) {
    return this.cesu ? native.encodeCesu8(text, bytes, offset) : native.encodeUtf32(text, this.big, bytes, offset)
  }

  private read(bytes: Uint8Array, replacement: string, fatal: boolean) {
    const text = this.cesu
      ? native.decodeCesu8(bytes, replacement, fatal)
      : native.decodeUtf32(bytes, this.big, replacement, fatal)
    if (text === null) throw new TypeError('Invalid CESU-8 sequence')
    if (typeof text === 'number') throw new TypeError('Invalid UTF-32 code unit: 0x' + text.toString(16))
    return text
  }

  decode(bytes: Uint8Array) {
    let text = this.read(bytes, '\ufffd', false)
    if (!this.cesu && bytes.length % 4 !== 0) text += '\ufffd'
    return text.charCodeAt(0) === 0xfeff ? text.slice(1) : text
  }

  encoder(): FastEncoder {
    let pending = ''
    return {
      transfer(target) {
        if (pending) Reflect.set(target, 'highSurrogate', pending.charCodeAt(0))
      },
      write: (text: string) => {
        if (this.cesu) return this.encode(text)
        text = pending + text
        pending = ''
        if ((text.charCodeAt(text.length - 1) & 0xfc00) === 0xd800) {
          pending = text.slice(-1)
          text = text.slice(0, -1)
        }
        return this.encode(text)
      },
      end: () => {
        if (!pending) return undefined
        pending = ''
        return this.encode('\ufffd')
      },
    }
  }

  decoder(options?: DecodeOptions) {
    const replacement = getDefaultCharUnicode(options)
    const fatal = !!options?.fatal
    let pending: Uint8Array | undefined
    let portable: DecoderStream | undefined
    return {
      [BOM_BYTES]: this.cesu ? [0xef, 0xbb, 0xbf] : this.big ? [0, 0, 0xfe, 0xff] : [0xff, 0xfe, 0, 0],
      write: (bytes: Uint8Array) => {
        if (portable) return portable.write(bytes)
        if (backendModified && !this.cesu) {
          portable = this.createDecoder({ defaultCharUnicode: replacement, fatal }, streamOwner)
          if (pending) restorePending(portable, pending)
          pending = undefined
          return portable.write(bytes)
        }
        bytes = pending ? Buffer.concat([pending, bytes]) : stableBytes(bytes)
        const count = this.cesu ? cesuTail(bytes) : bytes.length % 4
        pending = count ? Uint8Array.from(bytes.subarray(-count)) : undefined
        return this.read(count ? bytes.subarray(0, -count) : bytes, replacement, fatal)
      },
      end: () => {
        if (portable) return portable.end()
        if (!pending) return undefined
        pending = undefined
        if (fatal)
          throw new TypeError(this.cesu ? 'Invalid CESU-8 sequence' : 'Truncated UTF-32 code unit at end of input')
        return replacement
      },
    }
  }
}

function utf16(bigEndian: boolean) {
  return {
    encode(text: string) {
      text = text.toWellFormed()
      if (!bigEndian || text.length < 64) return node.encodeUtf16(text, bigEndian)
      const bytes = Buffer.allocUnsafe(text.length * 2)
      native.encodeUtf16Be(text, bytes)
      return bytes
    },
    decode(bytes: Uint8Array) {
      if (bytes.length % 2) {
        // A dangling byte following a high surrogate can be part of the
        // same replacement character. Let TextDecoder finish both together.
        return new TextDecoder(bigEndian ? 'utf-16be' : 'utf-16le').decode(bytes)
      }
      const text = (
        bigEndian && bytes.length ? native.decodeUtf16Be(bytes) : node.decodeUtf16(bytes, bigEndian)
      ).toWellFormed()
      return text.charCodeAt(0) === 0xfeff ? text.slice(1) : text
    },
  }
}

export function unicode(name: string, api: NodeIconv, codec: FactoryCodec<Buffer>): FastCodec | undefined {
  if (name === 'utf16' || name === 'utf32') {
    // Automatic byte order writes little endian by default and adds one BOM.
    // Keep the registry's streaming detection and option handling intact.
    const defaultLabel = name + 'le'
    return {
      encode: (text) => api.encode('\ufeff' + text, defaultLabel),
      decode: (bytes) =>
        api.decode(bytes, name === 'utf32' && native.utf32IsBigEndian(bytes) ? 'utf32be' : defaultLabel),
    }
  }
  if (name === 'utf16le' || name === 'utf16be') return utf16(name === 'utf16be')
  if (name === 'cesu8' || name === 'utf32le' || name === 'utf32be') {
    return new UnicodeCodec(name === 'cesu8', name === 'utf32be', codec.createDecoder.bind(codec))
  }
}
