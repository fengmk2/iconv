import { NATIVE_TEXT_COMPARISON, hasTextPeriod } from '../index.js'

// Repeated records and padding can be converted once. Bound the search on
// ordinary text, then verify the entire input. Never retain the caller's data.
const PROBE = 16
const WINDOW = 128
export const MIN_PERIODIC_LENGTH = 1024

export function repeatedText(text: string): number {
  const end = Math.min(WINDOW, text.length >>> 3)
  // For medium messages a one-unit probe costs less. It can suggest
  // an earlier match, so check the last unit before comparing both slices.
  const width =
    text.length >= 8192 ? text.slice(0, end).indexOf(text.slice(0, PROBE), 1) : text.slice(0, end).indexOf(text[0], 1)
  if (width < 1 || text.length % width !== 0) return 0
  // A surrogate pair straddling the boundary needs a single conversion.
  const last = text.charCodeAt(width - 1)
  if ((last & 0xfc00) === 0xd800 || last !== text.charCodeAt(text.length - 1)) return 0
  // V8 can compare Latin-1 strings directly. Some system libraries use
  // a slower bytewise comparison for the two-byte string representation.
  const matches =
    NATIVE_TEXT_COMPARISON && /[\u0100-\uffff]/.test(text.slice(0, width))
      ? hasTextPeriod(text, width)
      : text.slice(width) === text.slice(0, -width)
  return matches ? width : 0
}

export function repeatBuffer(unit: Buffer, count: number) {
  return Buffer.allocUnsafe(unit.length * count).fill(unit)
}

// Build equal blocks of up to 4K code units. This limits the work of
// flattening a long string built from thousands of very short records.
export function repeatString(unit: string, count: number) {
  const length = unit.length * count
  if (length >= 32768) {
    const start = Math.ceil(length / 4096)
    for (let blocks = start; blocks < start + 16 && blocks < count; blocks++) {
      if (count % blocks === 0) return unit.repeat(count / blocks).repeat(blocks)
    }
  }
  return unit.repeat(count)
}
