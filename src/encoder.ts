import type { EncoderStream, EncodeOptions } from '../dist/portable/lib/iconv.js'

type Stream = EncoderStream<Buffer, false>

export interface FastEncoder extends Stream {
  // Options already read and validated by the native adapter.
  options?: EncodeOptions
  transfer?(stream: Stream): void
}

// Keep the public encoder's class, own properties and mapping references.
// Ordinary writes only advance the fast encoder. If a caller inspects or
// changes the state, transfer it once and continue on the public object.
export function accelerateEncoder(
  target: Stream,
  fast: FastEncoder,
  inspect: () => void,
  changed: () => boolean,
): Stream {
  let current: Stream = fast
  function transfer() {
    if (current === fast) {
      fast.transfer?.(target)
      current = target
    }
  }
  function observe(key: PropertyKey) {
    transfer()
    if (
      key === 'encodeBuf' ||
      key === 'encodeSimple' ||
      key === 'encodeTable' ||
      key === 'encodeTableSeq' ||
      key === 'seqObj' ||
      key === 'gb18030' ||
      key === 'gb18030EncoderTable'
    )
      inspect()
  }
  function active() {
    if (current === fast && changed()) transfer()
    return current
  }
  function write(text: string) {
    // The public stream classes differ in how they accept boxed strings
    // and reject invalid input. Preserve their errors and pending state.
    if (typeof text !== 'string') transfer()
    return active().write(text)
  }
  function encode(text: string) {
    if (typeof text !== 'string') transfer()
    return active().encode!(text)
  }
  function end() {
    return active().end()
  }

  return new Proxy(target, {
    get(object, key) {
      if (Object.hasOwn(object, key)) observe(key)
      else if (key === 'write') return write
      else if (key === 'end') return end
      else if (key === 'encode' && object.encode) return encode
      const value = Reflect.get(object, key)
      // The ISO-2022-JP helpers access private fields of the real instance.
      if (typeof key === 'string' && key.startsWith('_') && typeof value === 'function') {
        transfer()
        return value.bind(object)
      }
      return value
    },
    getOwnPropertyDescriptor(object, key) {
      if (Object.hasOwn(object, key)) observe(key)
      return Reflect.getOwnPropertyDescriptor(object, key)
    },
    defineProperty(object, key, desc) {
      observe(key)
      return Reflect.defineProperty(object, key, desc)
    },
    deleteProperty(object, key) {
      observe(key)
      return Reflect.deleteProperty(object, key)
    },
  })
}
