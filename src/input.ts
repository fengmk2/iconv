import { isSharedArrayBuffer } from 'node:util/types'
import * as native from '../index.js'

// Read the actual backing store even if a typed array shadows .buffer.
const getBacking = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(Uint8Array.prototype), 'buffer')!.get!

// A Rust slice must stay immutable for the entire native call. Other workers
// can change a SharedArrayBuffer between a size check and a table lookup.
export function stableBytes(bytes: Uint8Array) {
  return isSharedArrayBuffer(getBacking.call(bytes)) ? new Uint8Array(bytes) : bytes
}

const decodeTables: Uint16Array[] = []

// Low 16 bits are a UTF-16 unit. Bits 27..30 count input bytes.
// A four-byte scalar is validated in full before returning its high
// surrogate. Keep the last ten bits for the low surrogate on the next
// step. Count three bytes now and the last byte on that step.
const PENDING_LOW = 1 << 26
const COUNT_SHIFT = 27

function readUnit(bytes: Uint8Array, i: number, previous: number) {
  if (previous & PENDING_LOW) {
    return (1 << COUNT_SHIFT) | 0xdc00 | ((previous >>> 16) & 1023)
  }
  return scalar(bytes, i)
}

function scalar(bytes: Uint8Array, i: number) {
  const a = bytes[i]
  if (a < 128) return (1 << COUNT_SHIFT) | a
  const b = bytes[i + 1]
  // An absent continuation byte also fails this check. The unsigned
  // shift of -1 moves the cursor beyond the eight-byte limit.
  if (a < 0xc2 || (b & 0xc0) !== 0x80) return -1
  if (a < 0xe0) return (2 << COUNT_SHIFT) | ((a & 31) << 6) | (b & 63)
  const c = bytes[i + 2]
  if ((c & 0xc0) !== 0x80) return -1
  if (a < 0xf0) {
    if ((a === 0xe0 && b < 0xa0) || (a === 0xed && b >= 0xa0)) return -1
    return (3 << COUNT_SHIFT) | ((a & 15) << 12) | ((b & 63) << 6) | (c & 63)
  }
  const d = bytes[i + 3]
  if (a > 0xf4 || (d & 0xc0) !== 0x80) return -1
  const value = (((a & 7) << 18) | ((b & 63) << 12) | ((c & 63) << 6) | (d & 63)) - 0x10000
  if (value < 0 || value >= 0x100000) return -1
  return (3 << COUNT_SHIFT) | PENDING_LOW | ((value & 1023) << 16) | 0xd800 | (value >>> 10)
}

// String.fromCharCode ignores all the bookkeeping above bit 15.
export function tinyUtf8Read(bytes: Uint8Array) {
  const n = bytes.length
  if (n > 8) return
  if (!n) return ''
  let i = 0
  const a = readUnit(bytes, i, 0)
  i += a >>> COUNT_SHIFT
  if (i >= n) return i === n ? String.fromCharCode(a) : undefined
  const b = readUnit(bytes, i, a)
  i += b >>> COUNT_SHIFT
  if (i >= n) return i === n ? String.fromCharCode(a, b) : undefined
  const c = readUnit(bytes, i, b)
  i += c >>> COUNT_SHIFT
  if (i >= n) return i === n ? String.fromCharCode(a, b, c) : undefined
  const d = readUnit(bytes, i, c)
  i += d >>> COUNT_SHIFT
  if (i >= n) return i === n ? String.fromCharCode(a, b, c, d) : undefined
  const e = readUnit(bytes, i, d)
  i += e >>> COUNT_SHIFT
  if (i >= n) return i === n ? String.fromCharCode(a, b, c, d, e) : undefined
  const f = readUnit(bytes, i, e)
  i += f >>> COUNT_SHIFT
  if (i >= n) return i === n ? String.fromCharCode(a, b, c, d, e, f) : undefined
  const g = readUnit(bytes, i, f)
  i += g >>> COUNT_SHIFT
  if (i >= n) return i === n ? String.fromCharCode(a, b, c, d, e, f, g) : undefined
  const h = readUnit(bytes, i, g)
  i += h >>> COUNT_SHIFT
  if (i >= n) return i === n ? String.fromCharCode(a, b, c, d, e, f, g, h) : undefined
}

// Page zero holds ASCII. Pages 1..128 hold pairs with a lead of
// 0x80..0xff. Both use the last byte consumed as the index in the page.
const pages = Uint16Array.from({ length: 256 }, (_, b) => Math.max(0, b - 127) << 8)

export function shortTableRead(bytes: Uint8Array, id: number) {
  const n = bytes.length
  if (n === 0) return ''
  if (n <= 16 && (bytes[0] | bytes[n - 1] | bytes[n >>> 1]) < 128) {
    const result = smallAscii(bytes)
    if (result !== undefined) return result
  }
  return readPairs(bytes, id)
}

// At most 16 bytes. Validate all bytes before creating one JS string.
export function smallAscii(bytes: Uint8Array) {
  const n = bytes.length
  if (!n) return ''
  const a = bytes[0]
  if (n === 1) return a < 128 ? String.fromCharCode(a) : undefined
  const b = bytes[1]
  if (n === 2) return (a | b) < 128 ? String.fromCharCode(a, b) : undefined
  const c = bytes[2]
  if (n === 3) return (a | b | c) < 128 ? String.fromCharCode(a, b, c) : undefined
  const d = bytes[3]
  if (n === 4) return (a | b | c | d) < 128 ? String.fromCharCode(a, b, c, d) : undefined
  const e = bytes[4]
  if (n === 5) return (a | b | c | d | e) < 128 ? String.fromCharCode(a, b, c, d, e) : undefined
  const f = bytes[5]
  if (n === 6) return (a | b | c | d | e | f) < 128 ? String.fromCharCode(a, b, c, d, e, f) : undefined
  const g = bytes[6]
  if (n === 7) return (a | b | c | d | e | f | g) < 128 ? String.fromCharCode(a, b, c, d, e, f, g) : undefined
  const h = bytes[7]
  if (n === 8) return (a | b | c | d | e | f | g | h) < 128 ? String.fromCharCode(a, b, c, d, e, f, g, h) : undefined
  const j = bytes[8]
  if (n === 9)
    return (a | b | c | d | e | f | g | h | j) < 128 ? String.fromCharCode(a, b, c, d, e, f, g, h, j) : undefined
  const k = bytes[9]
  if (n === 10)
    return (a | b | c | d | e | f | g | h | j | k) < 128 ? String.fromCharCode(a, b, c, d, e, f, g, h, j, k) : undefined
  const l = bytes[10]
  if (n === 11)
    return (a | b | c | d | e | f | g | h | j | k | l) < 128
      ? String.fromCharCode(a, b, c, d, e, f, g, h, j, k, l)
      : undefined
  const m = bytes[11]
  if (n === 12)
    return (a | b | c | d | e | f | g | h | j | k | l | m) < 128
      ? String.fromCharCode(a, b, c, d, e, f, g, h, j, k, l, m)
      : undefined
  const o = bytes[12]
  if (n === 13)
    return (a | b | c | d | e | f | g | h | j | k | l | m | o) < 128
      ? String.fromCharCode(a, b, c, d, e, f, g, h, j, k, l, m, o)
      : undefined
  const p = bytes[13]
  if (n === 14)
    return (a | b | c | d | e | f | g | h | j | k | l | m | o | p) < 128
      ? String.fromCharCode(a, b, c, d, e, f, g, h, j, k, l, m, o, p)
      : undefined
  const q = bytes[14]
  if (n === 15)
    return (a | b | c | d | e | f | g | h | j | k | l | m | o | p | q) < 128
      ? String.fromCharCode(a, b, c, d, e, f, g, h, j, k, l, m, o, p, q)
      : undefined
  const r = bytes[15]
  return (a | b | c | d | e | f | g | h | j | k | l | m | o | p | q | r) < 128
    ? String.fromCharCode(a, b, c, d, e, f, g, h, j, k, l, m, o, p, q, r)
    : undefined
}

// Treat high bytes as tentative leads. Reject zero entries, Big5
// expansions and missing trails. A truncated pair has an undefined
// last byte and thus no mapping. Fall back from the beginning without
// keeping any prefix. Advance the index independently of the lookup.
function readPairs(bytes: Uint8Array, id: number) {
  const length = bytes.length
  const table = (decodeTables[id] ??= native.multibyteDecodeTable(id))
  let i = 0
  let lead = bytes[i]
  i += 1 + (lead >>> 7)
  const a = table[pages[lead] + bytes[i - 1]]
  if (!a || (a & 0xf800) === 0xd800) return
  if (i === length) return String.fromCharCode(a)
  lead = bytes[i]
  i += 1 + (lead >>> 7)
  const b = table[pages[lead] + bytes[i - 1]]
  if (!b || (b & 0xf800) === 0xd800) return
  if (i === length) return String.fromCharCode(a, b)
  lead = bytes[i]
  i += 1 + (lead >>> 7)
  const c = table[pages[lead] + bytes[i - 1]]
  if (!c || (c & 0xf800) === 0xd800) return
  if (i === length) return String.fromCharCode(a, b, c)
  lead = bytes[i]
  i += 1 + (lead >>> 7)
  const d = table[pages[lead] + bytes[i - 1]]
  if (!d || (d & 0xf800) === 0xd800) return
  if (i === length) return String.fromCharCode(a, b, c, d)
  lead = bytes[i]
  i += 1 + (lead >>> 7)
  const e = table[pages[lead] + bytes[i - 1]]
  if (!e || (e & 0xf800) === 0xd800) return
  if (i === length) return String.fromCharCode(a, b, c, d, e)
  lead = bytes[i]
  i += 1 + (lead >>> 7)
  const f = table[pages[lead] + bytes[i - 1]]
  if (!f || (f & 0xf800) === 0xd800) return
  if (i === length) return String.fromCharCode(a, b, c, d, e, f)
  lead = bytes[i]
  i += 1 + (lead >>> 7)
  const g = table[pages[lead] + bytes[i - 1]]
  if (!g || (g & 0xf800) === 0xd800) return
  if (i === length) return String.fromCharCode(a, b, c, d, e, f, g)
  lead = bytes[i]
  i += 1 + (lead >>> 7)
  const h = table[pages[lead] + bytes[i - 1]]
  if (!h || (h & 0xf800) === 0xd800) return
  if (i === length) return String.fromCharCode(a, b, c, d, e, f, g, h)
  lead = bytes[i]
  i += 1 + (lead >>> 7)
  const j = table[pages[lead] + bytes[i - 1]]
  if (!j || (j & 0xf800) === 0xd800) return
  if (i === length) return String.fromCharCode(a, b, c, d, e, f, g, h, j)
  lead = bytes[i]
  i += 1 + (lead >>> 7)
  const k = table[pages[lead] + bytes[i - 1]]
  if (!k || (k & 0xf800) === 0xd800) return
  if (i === length) return String.fromCharCode(a, b, c, d, e, f, g, h, j, k)
  lead = bytes[i]
  i += 1 + (lead >>> 7)
  const l = table[pages[lead] + bytes[i - 1]]
  if (!l || (l & 0xf800) === 0xd800) return
  if (i === length) return String.fromCharCode(a, b, c, d, e, f, g, h, j, k, l)
  lead = bytes[i]
  i += 1 + (lead >>> 7)
  const m = table[pages[lead] + bytes[i - 1]]
  if (!m || (m & 0xf800) === 0xd800) return
  if (i === length) return String.fromCharCode(a, b, c, d, e, f, g, h, j, k, l, m)
  lead = bytes[i]
  i += 1 + (lead >>> 7)
  const o = table[pages[lead] + bytes[i - 1]]
  if (!o || (o & 0xf800) === 0xd800) return
  if (i === length) return String.fromCharCode(a, b, c, d, e, f, g, h, j, k, l, m, o)
  lead = bytes[i]
  i += 1 + (lead >>> 7)
  const p = table[pages[lead] + bytes[i - 1]]
  if (!p || (p & 0xf800) === 0xd800) return
  if (i === length) return String.fromCharCode(a, b, c, d, e, f, g, h, j, k, l, m, o, p)
  lead = bytes[i]
  i += 1 + (lead >>> 7)
  const q = table[pages[lead] + bytes[i - 1]]
  if (!q || (q & 0xf800) === 0xd800) return
  if (i === length) return String.fromCharCode(a, b, c, d, e, f, g, h, j, k, l, m, o, p, q)
  lead = bytes[i]
  i += 1 + (lead >>> 7)
  const r = table[pages[lead] + bytes[i - 1]]
  if (!r || (r & 0xf800) === 0xd800) return
  if (i === length) return String.fromCharCode(a, b, c, d, e, f, g, h, j, k, l, m, o, p, q, r)
}
// Keep at most one reset native decoder per codec. Only a stream with the
// default replacement character and no fatal errors can take this path.
export function reusableDecoder(id: number, gbRanges: boolean) {
  let idle: native.MultibyteDecoder | undefined
  return () => {
    let active: native.MultibyteDecoder | undefined
    // Store at most three bytes, with the earliest byte at the high end.
    let lead = 0

    function pending() {
      if (lead > 0xffff) return Uint8Array.of(lead >>> 16, lead >>> 8, lead)
      if (lead > 0xff) return Uint8Array.of(lead >>> 8, lead)
      return Uint8Array.of(lead)
    }

    function acquire() {
      if (!active) {
        active = idle ?? new native.MultibyteDecoder(id, '\ufffd', false)
        idle = undefined
        if (lead > 0xff) active.write(pending())
        else if (lead) active.writeByte(lead)
        lead = 0
      }
      return active
    }

    return {
      pendingBytes: () => (lead ? pending() : active?.pendingBytes()),
      write(bytes: Uint8Array): string {
        if (!bytes.length) return ''
        if (!active && bytes.length <= 8) {
          let result = ''
          for (let i = 0; i < bytes.length; i++) {
            const byte = bytes[i]
            if (!lead && byte < 128) {
              result += String.fromCharCode(byte)
              continue
            }
            const table = (decodeTables[id] ??= native.multibyteDecodeTable(id))
            if (!lead) {
              const unit = table[byte]
              if (unit === 0xffff) lead = byte
              else result += unit === 0xfffe ? '\ufffd' : String.fromCharCode(unit)
            } else {
              const unit = lead <= 255 ? table[((lead - 127) << 8) + byte] : 0
              // Longer sequences and invalid pairs need the full state machine.
              // Replay only the unfinished character.
              if (!unit) {
                if (gbRanges) {
                  if (lead <= 0xff && byte >= 0x30 && byte <= 0x39) {
                    lead = (lead << 8) | byte
                    continue
                  }
                  if (lead > 0xff && lead <= 0xffff && byte >= 0x81 && byte <= 0xfe) {
                    lead = (lead << 8) | byte
                    continue
                  }
                  if (lead > 0xffff && byte >= 0x30 && byte <= 0x39) {
                    const pointer =
                      ((lead >>> 16) - 0x81) * 12600 +
                      (((lead >>> 8) & 255) - 0x30) * 1260 +
                      ((lead & 255) - 0x81) * 10 +
                      byte -
                      0x30
                    result += String.fromCodePoint(native.gb18030Scalar(pointer))
                    lead = 0
                    continue
                  }
                }
                const decoder = acquire()
                result += decoder.writeByte(byte)!
                if (i + 1 < bytes.length) result += decoder.write(stableBytes(bytes.subarray(i + 1)))!
                return result
              }
              lead = 0
              if ((unit & 0xf800) === 0xd800) {
                // Two-unit Big5 mappings follow the 129 pages of singles and pairs.
                const offset = 129 * 256 + (unit - 0xd800) * 2
                result += String.fromCharCode(table[offset], table[offset + 1])
              } else {
                result += String.fromCharCode(unit)
              }
            }
          }
          return result
        }
        if (bytes.length === 1) return acquire().writeByte(bytes[0])!
        // The common case is a complete message. Bound the cost of replay
        // when a character crosses a chunk boundary. Once acquired, the
        // stream owns all subsequent chunks until end().
        if (!active && !lead && bytes.length <= 1024) {
          const text = native.decodeCompleteChunk(bytes, id)
          if (text !== null) return text
        }
        return acquire().write(stableBytes(bytes))!
      },
      end() {
        if (!active) {
          const result = lead ? '\ufffd' : ''
          lead = 0
          return result
        }
        const result = active.end()
        idle = active
        active = undefined
        return result ?? undefined
      },
    }
  }
}

// Select the exact arity for up to 16 bytes. A single string allocation
// avoids both a temporary array and the concatenation of several substrings.
export function shortSingleRead(bytes: Uint8Array, table: Uint16Array) {
  const length = bytes.length
  if (!length) return ''
  const a = table[bytes[0]]
  if (length === 1) return String.fromCharCode(a)
  const b = table[bytes[1]]
  if (length === 2) return String.fromCharCode(a, b)
  const c = table[bytes[2]]
  if (length === 3) return String.fromCharCode(a, b, c)
  const d = table[bytes[3]]
  if (length === 4) return String.fromCharCode(a, b, c, d)
  const e = table[bytes[4]]
  if (length === 5) return String.fromCharCode(a, b, c, d, e)
  const f = table[bytes[5]]
  if (length === 6) return String.fromCharCode(a, b, c, d, e, f)
  const g = table[bytes[6]]
  if (length === 7) return String.fromCharCode(a, b, c, d, e, f, g)
  const h = table[bytes[7]]
  if (length === 8) return String.fromCharCode(a, b, c, d, e, f, g, h)
  const i = table[bytes[8]]
  if (length === 9) return String.fromCharCode(a, b, c, d, e, f, g, h, i)
  const j = table[bytes[9]]
  if (length === 10) return String.fromCharCode(a, b, c, d, e, f, g, h, i, j)
  const k = table[bytes[10]]
  if (length === 11) return String.fromCharCode(a, b, c, d, e, f, g, h, i, j, k)
  const l = table[bytes[11]]
  if (length === 12) return String.fromCharCode(a, b, c, d, e, f, g, h, i, j, k, l)
  const m = table[bytes[12]]
  if (length === 13) return String.fromCharCode(a, b, c, d, e, f, g, h, i, j, k, l, m)
  const n = table[bytes[13]]
  if (length === 14) return String.fromCharCode(a, b, c, d, e, f, g, h, i, j, k, l, m, n)
  const o = table[bytes[14]]
  if (length === 15) return String.fromCharCode(a, b, c, d, e, f, g, h, i, j, k, l, m, n, o)
  const p = table[bytes[15]]
  return String.fromCharCode(a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p)
}
