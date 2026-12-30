import dbcs, { gb18030 } from '../dist/portable/encodings/dbcs-data.js'
import type { DBCSDefinition } from '../dist/portable/encodings/dbcs-codec.js'

// Each registry starts with references to the same definition objects.
// Preserve nested data as well as references to the lazy table functions.
function snapshot<T>(value: T): T {
  if (!value || typeof value !== 'object') return value
  if (Array.isArray(value)) return value.map(snapshot) as T
  return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, snapshot(item)])) as T
}

export const dbcsDefaults = new WeakMap<object, DBCSDefinition>()
for (const def of Object.values(dbcs)) {
  if (typeof def === 'object') dbcsDefaults.set(def, snapshot(def))
}
export const defaultRanges = snapshot(gb18030.gb18030!())

// These portable mappings are shared across registries. Once a caller can
// mutate one, the corresponding codecs must use those same objects.
export const jis = { exposed: false, encoderReady: false }
export const gbRanges = { exposed: false }
export type SharedMapping = typeof gbRanges
