import v8 from 'node:v8'
import { writeShort as writeSlot, writeFast, setSlab, writeView, shortView, encodeOwned } from './string-view.js'
import * as native from '../index.js'
import { markAsUntransferable } from 'node:worker_threads'

// On Node, the typed array species is the constructor Buffer.subarray
// uses. We already know the absolute offsets, so no normalization is needed.
// Keep the public subarray path on runtimes with a different species.
type ViewConstructor = new (buffer: ArrayBuffer, start: number, length: number) => Buffer
const species: ViewConstructor | undefined = Reflect.get(Buffer, Symbol.species)
const BufferView =
  typeof species === 'function' && species !== Buffer && species.prototype === Buffer.prototype ? species : undefined

// Reserve fresh, non-overlapping space like Node's pool for small Buffers.
// Never recycle a returned view or let a transfer detach the active slab.
let storage = new ArrayBuffer(0)
let slab = Buffer.from(storage)
let cursor = 0
let view = new DataView(storage)

const nonLatin1 = /[\u0100-\uffff]/

// Older Node writers need a full Latin-1 check before copying directly.
// Probe a few bounded windows first so that a long ASCII header followed
// by wide text does not have to be scanned twice. Negative probes always
// fall through to an exact check.
export function hasWideUnits(text: string) {
  const n = text.length
  if (n >= 4096) {
    const mid = n >>> 1
    const late = n - (n >>> 4)
    if (
      nonLatin1.test(text.slice(0, 128)) ||
      nonLatin1.test(text.slice(-256)) ||
      nonLatin1.test(text.slice(mid, mid + 128)) ||
      nonLatin1.test(text.slice(late, late + 128))
    )
      return true
  }
  return nonLatin1.test(text)
}

// Earlier Node releases can prove this only by inspecting the units.
export const isNarrow = v8.isStringOneByteRepresentation ?? ((text: string) => !hasWideUnits(text))

interface Writer {
  writeTo(text: string, out: Buffer, offset: number, fallback: number, legacy: boolean): number
}

// Use the same writer as Buffer.write when Node exposes it. Other
// runtimes take the public path with the same offset and capacity.
type Utf8Write = (this: Buffer, text: string, offset: number, length: number) => number
function writeUtf8(text: string, start: number, length: number) {
  const buffer = slab as Buffer & { utf8Write?: Utf8Write }
  return typeof buffer.utf8Write === 'function'
    ? buffer.utf8Write(text, start, length)
    : buffer.write(text, start, length)
}

function refill() {
  storage = new ArrayBuffer(32768)
  markAsUntransferable(storage)
  setSlab?.(storage)
  slab = Buffer.from(storage)
  view = new DataView(storage)
  // Leave the first aligned word free for the native writer.
  cursor = 8
}

// Pass the offset and codec ID together. The optional fast call takes
// the integer directly. Other writers consume and clear the slab header.
function writeShort(text: string, id: number) {
  const token = (cursor << 8) | id
  if (setSlab && writeFast) {
    const length = writeFast(text, storage, token)
    if (length !== undefined && length !== 0xffffffff) return length
  }
  view.setUint32(0, token, true)
  const n = writeSlot(text, storage)
  if (n !== undefined) return n
  view.setUint32(0, token, true)
  return native.encodeShort(text, storage)
}

// The optional adapter can read both string representations in a single
// call. The portable Node-API path uses the ASCII probes below.
export function encodeMapped(text: string, id: number, maximum: number) {
  if (cursor + maximum > slab.length) refill()
  const length = writeShort(text, id)
  return finish(cursor + length)
}

// On older V8 the fast call borrows a Latin-1 string. Let multibyte
// encoders keep their normal two-argument path on those runtimes.
const singleFast = setSlab ? undefined : writeFast
export const encodeSingleMapped = singleFast
  ? (text: string, id: number, maximum: number) => {
      reserve(maximum)
      const n = singleFast(text, storage, (cursor << 8) | id)
      return finish(cursor + (n !== undefined && n !== 0xffffffff ? n : writeShort(text, id)))
    }
  : encodeMapped

function reserve(maximum: number) {
  if (cursor + maximum > slab.length) refill()
}

function finish(end: number) {
  const start = cursor
  cursor = (end + 7) & ~7
  return BufferView ? new BufferView(storage, start, end - start) : slab.subarray(start, end)
}

export const SHORT_LIMIT = 192
// A pooled write uses at most a quarter of a slab.
const POOLED_LIMIT = 8192

// A sample only selects a writer. Both writers process the entire
// string, even when non-ASCII units fall outside these positions.
export function hasWideSampleAfterFirst(text: string) {
  const n = text.length
  if ((text.charCodeAt(n - 1) | text.charCodeAt(n >>> 1)) >= 128) return true

  return (
    (text.charCodeAt(n >>> 2) |
      text.charCodeAt((3 * n) >>> 2) |
      text.charCodeAt(n >>> 3) |
      text.charCodeAt((3 * n) >>> 3) |
      text.charCodeAt((5 * n) >>> 3) |
      text.charCodeAt((7 * n) >>> 3)) >=
    128
  )
}

// Bound sampling on runs of similar inputs. Positive UTF-8 counts mean
// the last writes expanded, negative counts mean they were ASCII. Table
// encoders also count successful ASCII probes. These counters only pick
// a writer. No string, bytes or result length survive the call.
const WIDE_RUN = 3
const ASCII_RUN = 32
let utf8Run = 0
let tableWide = 0
let asciiRun = 0

// Groups of 64 BMP code points share a UTF-8 prefix. The high byte
// supplies the shift for the low six bits. A negative word marks a
// surrogate, handled below with the adjacent code unit if present.
const headers = (() => {
  const table = new Uint32Array(1024)
  table[1] = 64
  for (let hi = 2; hi < 32; hi++) table[hi] = 0x080080c0 | hi
  for (let hi = 32; hi < 1024; hi++) table[hi] = 0x108080e0 | (hi >>> 6) | ((hi & 63) << 8)
  table.fill(0x80000000, 0xd800 >>> 6, 0xe000 >>> 6)
  return table
})()

function utf8Word(unit: number) {
  const head = headers[unit >>> 6]
  return head | ((unit & 63) << (head >>> 24))
}

// The last four-byte store can extend one zero byte past the largest
// possible output. It always fits in reserved space and outside prior views.
function encodeTinyUtf8(text: string) {
  const n = text.length
  reserve(n * 3 + 1)
  let pos = cursor
  let i = 0
  for (; i + 4 <= n; i += 4) {
    const w = text.charCodeAt(i)
    const x = text.charCodeAt(i + 1)
    const y = text.charCodeAt(i + 2)
    const z = text.charCodeAt(i + 3)
    if ((w | x | y | z) < 128) {
      view.setUint32(pos, w | (x << 8) | (y << 16) | (z << 24), true)
      pos += 4
      continue
    }
    const a = utf8Word(w)
    const b = utf8Word(x)
    const c = utf8Word(y)
    const d = utf8Word(z)
    if ((a | b | c | d) < 0) break
    // The shift divided by eight is the number of continuation bytes.
    view.setUint32(pos, a & 0xffffff, true)
    pos += 1 + (a >>> 27)
    view.setUint32(pos, b & 0xffffff, true)
    pos += 1 + (b >>> 27)
    view.setUint32(pos, c & 0xffffff, true)
    pos += 1 + (c >>> 27)
    view.setUint32(pos, d & 0xffffff, true)
    pos += 1 + (d >>> 27)
  }
  if (i === n) return finish(pos)
  return finishUtf8(text, i, pos)
}

// Complete a partial group and any groups containing surrogates.
function finishUtf8(text: string, i: number, pos: number) {
  const n = text.length
  for (; i < n; i++) {
    const word = utf8Word(text.charCodeAt(i))
    if (word >= 0) {
      view.setUint32(pos, word & 0xffffff, true)
      pos += 1 + (word >>> 27)
    } else {
      // On Node 24 x64, optimized codePointAt can pair a trailing high
      // surrogate with a low surrogate beyond the end of a sliced string.
      const cp = i + 1 < n ? text.codePointAt(i)! : 0xfffd
      if (cp <= 0xffff) {
        view.setUint32(pos, 0xbdbfef, true) // U+FFFD for a lone surrogate
        pos += 3
      } else {
        i++
        const bytes =
          0x808080f0 | (cp >>> 18) | (((cp >>> 12) & 63) << 8) | (((cp >>> 6) & 63) << 16) | ((cp & 63) << 24)
        view.setUint32(pos, bytes, true)
        pos += 4
      }
    }
  }
  return finish(pos)
}

// The ARM64 writer can finish a partial vector without a scalar loop.
const JS_UTF8_LIMIT = process.arch === 'arm64' ? 12 : 20
export function encodeShortUtf8(text: string) {
  if (text.length <= JS_UTF8_LIMIT) return encodeTinyUtf8(text)
  if (shortView) return encodeMapped(text, 8, text.length * 3)
  const maximum = text.length * 3
  reserve(maximum)
  const n =
    native.NATIVE_UTF8_ENCODER &&
    (utf8Run >= WIDE_RUN || text.charCodeAt(0) >= 128 || (utf8Run > -ASCII_RUN && hasWideSampleAfterFirst(text)))
      ? writeShort(text, 8)
      : writeUtf8(text, cursor, maximum)
  if (n === text.length) {
    if (utf8Run > -ASCII_RUN) utf8Run = utf8Run > 0 ? -1 : utf8Run - 1
  } else if (utf8Run < WIDE_RUN) utf8Run = utf8Run < 0 ? 1 : utf8Run + 1
  return finish(cursor + n)
}

// ASCII maps identically in the calling codecs. Only ASCII produces exactly
// one UTF-8 byte per UTF-16 unit. A longer output is discarded before any
// view escapes. Leave the cursor in place for the correct encoder.
export function tryAscii(text: string) {
  // After sustained ASCII, skip the samples but still check the total
  // length written. The first non-ASCII result resets this path.
  if (asciiRun < ASCII_RUN) {
    if (hasWideSampleAfterFirst(text)) {
      asciiRun = 0
      return
    }
    asciiRun++
  }
  const maximum = text.length * 3
  reserve(maximum)
  const n = writeUtf8(text, cursor, maximum)
  if (n === text.length) return finish(cursor + n)
  asciiRun = 0
  // A failed probe may include characters the target cannot represent.
  // Do not leave their UTF-8 bytes in the unused part of a returned view.
  slab.fill(0, cursor, cursor + n)
}

export const JS_TABLE_LIMIT = 20
export function encodeTable(text: string, id: number) {
  if (shortView) return encodeMapped(text, id, text.length * 4)

  if (text.length > JS_TABLE_LIMIT && tableWide < WIDE_RUN && text.charCodeAt(0) < 128) {
    const bytes = tryAscii(text)
    if (bytes) {
      tableWide = 0
      return bytes
    }
  }
  reserve(text.length * 4)
  const n = writeShort(text, id)
  tableWide = n === text.length ? 0 : Math.min(tableWide + 1, WIDE_RUN)
  return finish(cursor + n)
}

// Codes above 255 denote unrepresentable characters. A high surrogate
// in a pair consumes its following low surrogate before substitution.
export function encodeShortSingle(text: string, table: Uint16Array, fallback: number) {
  reserve(text.length)
  let pos = cursor
  let i = 0
  // Validate eight mappings before writing two little-endian words.
  for (; i + 8 <= text.length; i += 8) {
    const a = table[text.charCodeAt(i)]
    const b = table[text.charCodeAt(i + 1)]
    const c = table[text.charCodeAt(i + 2)]
    const d = table[text.charCodeAt(i + 3)]
    const e = table[text.charCodeAt(i + 4)]
    const f = table[text.charCodeAt(i + 5)]
    const g = table[text.charCodeAt(i + 6)]
    const h = table[text.charCodeAt(i + 7)]
    if ((a | b | c | d | e | f | g | h) > 255) break
    view.setUint32(pos, a | (b << 8) | (c << 16) | (d << 24), true)
    pos += 4
    view.setUint32(pos, e | (f << 8) | (g << 16) | (h << 24), true)
    pos += 4
  }
  for (; i < text.length; i++) {
    const value = table[text.charCodeAt(i)]
    if (value < 256) {
      slab[pos++] = value
    } else {
      if (value >= 512 && (text.charCodeAt(i + 1) & 0xfc00) === 0xdc00) i++
      slab[pos++] = fallback
    }
  }
  return finish(pos)
}

// The short writer receives each code in output order, least significant
// byte first. Valid double-byte codes always have a nonzero second byte.
// Pack two adjacent codes into one unaligned store. Unused high bytes
// are zero, and the next store can overwrite them.
export function encodeShortMultibyte(text: string, table: Uint16Array, name: string) {
  // A one-byte entry plus this offset is below 0x20000 and a two-byte
  // entry reaches it. The high 16 bits therefore hold the byte count.
  const WIDTH_OFFSET = 0x20000 - 0x100

  reserve(text.length * 2)
  let pos = cursor
  let i = 0
  for (; i + 8 <= text.length; i += 8) {
    const a = table[text.charCodeAt(i)]
    const b = table[text.charCodeAt(i + 1)]
    const c = table[text.charCodeAt(i + 2)]
    const d = table[text.charCodeAt(i + 3)]
    const e = table[text.charCodeAt(i + 4)]
    const f = table[text.charCodeAt(i + 5)]
    const g = table[text.charCodeAt(i + 6)]
    const h = table[text.charCodeAt(i + 7)]
    // Only a zero entry becomes negative. Resume at the first unit of
    // this group so that a surrogate pair can straddle the boundary.
    if (((a - 1) | (b - 1) | (c - 1) | (d - 1) | (e - 1) | (f - 1) | (g - 1) | (h - 1)) < 0) break
    const widthA = (a + WIDTH_OFFSET) >>> 16
    view.setUint32(pos, a | (b << (widthA << 3)), true)
    pos += widthA + ((b + WIDTH_OFFSET) >>> 16)
    const widthC = (c + WIDTH_OFFSET) >>> 16
    view.setUint32(pos, c | (d << (widthC << 3)), true)
    pos += widthC + ((d + WIDTH_OFFSET) >>> 16)
    const widthE = (e + WIDTH_OFFSET) >>> 16
    view.setUint32(pos, e | (f << (widthE << 3)), true)
    pos += widthE + ((f + WIDTH_OFFSET) >>> 16)
    const widthG = (g + WIDTH_OFFSET) >>> 16
    view.setUint32(pos, g | (h << (widthG << 3)), true)
    pos += widthG + ((h + WIDTH_OFFSET) >>> 16)
  }

  for (; i < text.length; i++) {
    const unit = text.charCodeAt(i)
    let last = table[unit]
    if (!last && unit !== 0) {
      // GB18030 ranges and supplementary Big5 characters require
      // the full writer. Other pairs emit one replacement per scalar.
      if ((unit & 0xfc00) !== 0xd800) return
      if ((text.charCodeAt(i + 1) & 0xfc00) === 0xdc00) {
        if (name === 'big5hkscs' || name === 'gb18030') return
        i++
      }
      last = 0x3f
    }
    view.setUint16(pos, last, true)
    pos += (last + WIDTH_OFFSET) >>> 16
  }
  return finish(pos)
}

export function encodeInto(
  codec: Writer,
  text: string,
  width: number,
  fallback = 0x3f,
  legacy = false,
  id = -1,
): Buffer {
  const maximum = text.length * width
  if (maximum === 0) return Buffer.alloc(0)
  if (maximum <= POOLED_LIMIT) {
    reserve(maximum)
    const n =
      writeView && id >= 0 && text.length > SHORT_LIMIT ? writeView(text, storage, (cursor << 8) | id) : undefined
    const length = n ?? codec.writeTo(text, slab, cursor, fallback, legacy)
    return finish(cursor + length)
  }

  // On supported runtimes, Rust can initialize a fresh allocation and
  // Node can take ownership of exactly the written bytes. GB18030 can
  // produce four bytes per unit, so it uses the general writer below.
  if (encodeOwned && id >= 0 && id <= 8 && id !== 1) {
    const bytes = encodeOwned(text, id)
    if (bytes) return bytes
  }
  // Keep the entire backing store under our control. A runtime pool can
  // contain unrelated bytes past the end of this allocation.
  const out = Buffer.allocUnsafeSlow(maximum)
  const n = writeView && id >= 0 ? writeView(text, out.buffer as ArrayBuffer, id) : undefined
  const length = n ?? codec.writeTo(text, out, 0, fallback, legacy)
  if (length === maximum) return out
  // Clear any unused bytes in our allocation before exposing the backing store.
  out.fill(0, length)
  return BufferView ? new BufferView(out.buffer as ArrayBuffer, out.byteOffset, length) : out.subarray(0, length)
}
