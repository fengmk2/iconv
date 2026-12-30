import { isAscii, kStringMaxLength } from 'node:buffer'
import { TextDecoder, TextEncoder } from 'node:util'
import * as native from '../index.js'
import { encodeOwned } from './string-view.js'
import { stableBytes } from './input.js'
import { SHORT_LIMIT, hasWideUnits, isNarrow, encodeInto, encodeShortUtf8 } from './output.js'
import { MIN_PERIODIC_LENGTH, repeatedText, repeatBuffer, repeatString } from './periodic.js'
import type { FastCodec } from './tables.js'

const utf8Writer = { writeTo: native.encodeUtf8To }
const nodeMajor = Number(process.versions.node.split('.')[0])
const nativeDecode = native.hasUtf8Decoder()
const nativeEncoder = native.NATIVE_UTF8_ENCODER && nodeMajor <= 24
const nativeWide = native.NATIVE_UTF8_ENCODER && process.arch === 'arm64'
const textEncoder = new TextEncoder()
const surrogate = /[\ud800-\udfff]/
const threeByte = /[\u0800-\uffff]/
const twoByte = /[\u0080-\u07ff]/
const nonAscii = /[\u0080-\uffff]/

function encode(text: string) {
  const length = text.length
  if (length <= SHORT_LIMIT) return length ? encodeShortUtf8(text) : Buffer.alloc(0)
  if (length >= 2 * MIN_PERIODIC_LENGTH) {
    const width = repeatedText(text)
    if (width) return repeatBuffer(Buffer.from(text.slice(0, width)), length / width)
  }
  if (length >= 8192) return encodeLong(text)
  // A single pass avoids sizing multilingual strings, particularly
  // when supplementary characters occur throughout the message.
  if ((nativeEncoder || nativeWide) && !isNarrow(text)) return encodeInto(utf8Writer, text, 3, 0x3f, false, 8)
  return Buffer.from(text)
}

function encodeLong(text: string) {
  // With the V8 adapter the Rust writer can borrow the complete two-byte
  // string. Check the representation even when a long header is all ASCII.
  if (encodeOwned) {
    if (!isNarrow(text)) return encodeInto(utf8Writer, text, 3, 0x3f, false, 8)
    if (nodeMajor >= 25) return encodeWithTextEncoder(text)
  }
  const prefix = text.slice(0, 256)
  if (nativeEncoder) {
    if (!encodeOwned && hasWideUnits(text)) return encodeInto(utf8Writer, text, 3, 0x3f, false, 8)
    if (!nonAscii.test(prefix)) {
      const bytes = Buffer.from(text, 'latin1')
      if (isAscii(bytes)) return bytes
    }
  } else if (nativeWide && (surrogate.test(prefix) || (threeByte.test(prefix) && !twoByte.test(prefix)))) {
    return encodeInto(utf8Writer, text, 3, 0x3f, false, 8)
  } else if (nodeMajor >= 25 && !nonAscii.test(prefix)) {
    // A message can have an ASCII header and a multilingual body.
    // The sample affects throughput only. Both writers read all input.
    const mid = text.length >>> 1
    if (nativeWide && text.length >= 4096 && surrogate.test(text.slice(mid, mid + 256))) {
      return encodeInto(utf8Writer, text, 3, 0x3f, false, 8)
    }
    return encodeWithTextEncoder(text)
  }
  // Writing once avoids a separate byte-length pass over the whole string.
  const bytes = Buffer.allocUnsafeSlow(text.length * 3)
  const written = bytes.write(text)
  if (written === bytes.length) return bytes
  bytes.fill(0, written)
  return bytes.subarray(0, written)
}

function encodeWithTextEncoder(text: string) {
  const bytes = textEncoder.encode(text)
  return Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength)
}

function asBuffer(bytes: Uint8Array) {
  return Buffer.isBuffer(bytes) ? bytes : Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength)
}

function decode(bytes: Uint8Array) {
  if (bytes.length === 0) return ''
  if (bytes[0] === 0xef) bytes = stableBytes(bytes)
  if (bytes[0] === 0xef && bytes[1] === 0xbb && bytes[2] === 0xbf) bytes = bytes.subarray(3)
  if ((nativeDecode || bytes.length >= 256) && bytes.length <= kStringMaxLength) {
    const result = native.decodeUtf8Lossy(bytes)
    if (typeof result === 'string') return result
    if (result !== null) return repeatString(asBuffer(bytes).toString('utf8', 0, result), bytes.length / result)
  }
  return asBuffer(stableBytes(bytes)).toString()
}

// A truncated scalar can begin at most three bytes before the end. Let
// TextDecoder handle the tail, including any invalid leading byte.
function incompleteTail(input: Uint8Array) {
  const n = input.length
  if (input[n - 1] >= 0xc0) return 1
  if (input[n - 1] < 0x80) return 0
  if (input[n - 2] >= 0xe0) return 2
  return (input[n - 2] & 0xc0) === 0x80 && input[n - 3] >= 0xf0 ? 3 : 0
}

class Utf8Decoder {
  private decoder?: TextDecoder
  private pending = false
  private lead = 0
  private code = 0
  private left = 0

  constructor(private readonly fatal: boolean) {}

  // Keep only an unfinished UTF-8 scalar between small non-fatal writes.
  // The second byte determines overlong encodings, surrogate code points
  // and values above U+10FFFF. Reprocess the byte that broke a sequence.
  #byte(byte: number) {
    let prefix = ''
    if (this.left) {
      const lead = this.lead
      this.lead = 0
      if (
        (byte & 0xc0) === 0x80 &&
        !(lead === 0xe0 && byte < 0xa0) &&
        !(lead === 0xed && byte >= 0xa0) &&
        !(lead === 0xf0 && byte < 0x90) &&
        !(lead === 0xf4 && byte >= 0x90)
      ) {
        this.code = (this.code << 6) | (byte & 63)
        if (--this.left) return ''
        const code = this.code
        this.code = 0
        return String.fromCodePoint(code)
      }
      this.left = this.code = 0
      prefix = '\ufffd'
    }
    if (byte < 0x80) return prefix + String.fromCharCode(byte)
    if (byte < 0xc2 || byte > 0xf4) return prefix + '\ufffd'
    this.lead = byte
    this.left = byte < 0xe0 ? 1 : byte < 0xf0 ? 2 : 3
    this.code = byte & (63 >> this.left)
    return prefix
  }

  write(input: Uint8Array): string {
    if (!input.length) return ''
    // On longer ASCII chunks the native reader wins. A non-ASCII
    // suffix is more likely to require the partial-scalar state.
    if (
      !this.fatal &&
      !this.decoder &&
      (input.length <= 8 || this.left || (input.length <= 16 && input[input.length - 1] >= 0x80))
    ) {
      if (input.length === 1) return this.#byte(input[0])
      // Finish any previous scalar before handing off a larger chunk.
      const tiny = input.length <= 16
      let i = 0,
        text = ''
      while (i < input.length && (tiny || this.left)) text += this.#byte(input[i++])
      return i < input.length ? text + this.write(input.subarray(i)) : text
    }
    if (!this.pending && input.length === 1) {
      const byte = input[0]
      if (byte < 128) return String.fromCharCode(byte)
    }
    if (!this.pending && input.length >= 2 && input.length < 128) {
      const text = native.decodeUtf8(input)
      if (text !== null) return text
    }
    input = stableBytes(input)
    let prefix = ''
    if (input.length >= 128 && input.length <= kStringMaxLength) {
      // A scalar started in an earlier chunk can consume at most three
      // continuation bytes. The next lead cannot belong to that scalar.
      if (this.pending) {
        let end = 0
        while (end < 3 && (input[end] & 0xc0) === 0x80) end++
        prefix = this.decoder!.decode(input.subarray(0, end))
        input = input.subarray(end)
        this.pending = false
      }
      const tail = incompleteTail(input)
      const chunk = tail ? input.subarray(0, -tail) : input
      // StripBOM owns the BOM decision. The native decoder accepts only
      // complete, valid UTF-8 and leaves all malformed cases to TextDecoder.
      const text = native.decodeUtf8(chunk)
      if (text !== null) {
        if (!tail) return prefix + text
        prefix += text
        input = input.subarray(-tail)
      }
    }
    this.pending = input[input.length - 1] >= 128
    this.decoder ??= new TextDecoder('utf-8', { ignoreBOM: true, fatal: this.fatal })
    return prefix + this.decoder.decode(input, { stream: true })
  }

  end() {
    if (this.left) {
      this.left = this.lead = this.code = 0
      return '\ufffd'
    }
    this.pending = false
    return this.decoder?.decode() ?? ''
  }
}

export const utf8: FastCodec = {
  encode,
  decode,
  decoder: nativeDecode ? (options) => new Utf8Decoder(!!options?.fatal) : undefined,
}
