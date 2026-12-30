import NodeIconv from '../dist/portable/lib/iconv-node.js'
import original from '../dist/portable/backends/node.js'
import type { Backend } from '../dist/portable/lib/iconv.js'
import { utf8 } from './utf8.js'

// Keep the original UTF-8 stream encoder and its pending surrogate. It
// already delegates the byte conversion to this backend on every write.
const methods: Backend<Buffer> = {
  ...original,
  encodeString(text, encoding) {
    if (encoding === 'utf8' && typeof text === 'string') return utf8.encode!(text)
    return original.encodeString(text, encoding)
  },
}

export let backendModified = false

// The default backend is public. Observe method replacement (including
// optional methods such as allocScratch) without calling accessors or
// checking every method on each conversion. Restore acceleration when
// the application puts the original functions back.
function update(target: Backend<Buffer>) {
  backendModified =
    Object.getPrototypeOf(target) !== Object.getPrototypeOf(methods) ||
    Reflect.ownKeys(target).length !== Reflect.ownKeys(methods).length ||
    Object.keys(methods).some(
      (key) => Reflect.getOwnPropertyDescriptor(target, key)?.value !== Reflect.get(methods, key),
    )
}

export const node = new Proxy(
  { ...methods },
  {
    defineProperty(target, key, descriptor) {
      const ok = Reflect.defineProperty(target, key, descriptor)
      if (ok) update(target)
      return ok
    },
    deleteProperty(target, key) {
      const ok = Reflect.deleteProperty(target, key)
      if (ok) update(target)
      return ok
    },
    setPrototypeOf(target, prototype) {
      const ok = Reflect.setPrototypeOf(target, prototype)
      if (ok) update(target)
      return ok
    },
  },
)

// Existing streams retain the backend they started with, even if the
// application subsequently selects a different one with setBackend().
export const streamOwner = new NodeIconv(node)

// EUC-JP keeps its backend in a private field. Give those two factories
// an adapter that can replay the pending fragment without exposing an
// extra public property on the stream.
let replaying = false
export const eucOwner = new NodeIconv(
  new Proxy(original, {
    get(target, key) {
      if (replaying || !backendModified) return Reflect.get(target, key)
      const method = Reflect.get(node, key)
      return typeof method === 'function' ? method.bind(node) : method
    },
  }),
)

// Only the pending fragment is replayed. It was consumed before the
// application installed its hooks, so it must not trigger them again.
export function restorePending<T, R>(stream: { write(chunk: T): R }, pending: T) {
  const visible = Object.hasOwn(stream, 'backend')
  if (visible) Reflect.set(stream, 'backend', original)
  else replaying = true
  try {
    return stream.write(pending)
  } finally {
    if (visible) Reflect.set(stream, 'backend', node)
    else replaying = false
  }
}
