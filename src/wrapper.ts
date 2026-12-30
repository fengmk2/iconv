import { readView } from './string-view.js'
import { encodeMapped, SHORT_LIMIT } from './output.js'
import { defaultEncoder, defaultDecoder, encodeOnce, decodeOnce } from './direct.js'
import { isDeepStrictEqual } from 'node:util'
import { accelerateEncoder } from './encoder.js'
import { utf8 } from './utf8.js'
import * as native from '../index.js'
import { shortSingleRead, stableBytes, tinyUtf8Read, shortTableRead, smallAscii } from './input.js'
import NodeIconv, { type Iconv } from '../dist/portable/lib/iconv-node.js'
import { node, backendModified, streamOwner, eucOwner } from './backend.js'
import registry from '../dist/portable/encodings/index.js'
import { _sbcs } from '../dist/portable/encodings/sbcs-codec.js'
import { InputDecoder } from '../dist/portable/lib/decoder-input.js'
import { canonicalizeEncoding } from '../dist/portable/lib/utils.js'
import type {
  AddEncodingOptions,
  Codec,
  FactoryCodec,
  EncodingDefinitions,
} from '../dist/portable/lib/encoding-registry.js'
import type { Backend, DecodeOptions, EncodeOptions, EncoderStream, Encoding } from '../dist/portable/lib/iconv.js'
import { iso2022jp } from '../dist/portable/encodings/iso2022jp.js'
import { japanese, stateful } from './stateful.js'
import { unicode } from './unicode.js'
import { gbRanges, jis, dbcsDefaults, defaultRanges } from './shared.js'
import { type FastCodec, multibyte, TableCodec } from './tables.js'

export type * from '../dist/portable/lib/index-node.js'

const definitions = registry<Buffer>()

// Compare once on codec creation. Editing a public definition in place
// preserves its identity but invalidates the compiled Rust table.
function unchangedTable(def: object) {
  const saved = dbcsDefaults.get(def)
  if (!saved || !isDeepStrictEqual(def, saved)) return false
  const ranges = saved.gb18030 ?? saved.gb18030Decode
  if (ranges && !gbRanges.exposed && !isDeepStrictEqual(ranges(), defaultRanges)) gbRanges.exposed = true
  return true
}
type Route = {
  path: FastCodec
  unchanged?: () => boolean
  restore?: () => void
}

type LabelEntry = { key: string; route?: Route }

const installed = new WeakMap<Codec, Route>()
const deferred = new WeakSet<() => Codec>()

function remember(path: FastCodec, codec: FactoryCodec<Buffer>) {
  let { createEncoder, createDecoder } = codec
  const { bomAware } = codec
  const table = path instanceof TableCodec ? path : undefined
  const route: Route = {
    path,
    // The original methods live on the prototype. Remove only our own
    // overrides before a caller can inspect or edit the codec itself.
    restore() {
      route.restore = undefined
      if (path.encoder && codec.createEncoder === createEncoder && Reflect.deleteProperty(codec, 'createEncoder')) {
        createEncoder = codec.createEncoder
      }
      if (path.decoder && codec.createDecoder === createDecoder && Reflect.deleteProperty(codec, 'createDecoder')) {
        createDecoder = codec.createDecoder
      }
    },
    unchanged: () =>
      !table?.mutable &&
      codec.createEncoder === createEncoder &&
      codec.createDecoder === createDecoder &&
      codec.bomAware === bomAware,
  }
  installed.set(codec, route)
}

function attachFactories(table: TableCodec, codec: FactoryCodec<Buffer>, api: NodeIconv) {
  const { createEncoder, createDecoder } = codec
  table.loadFactories = undefined
  table.factories = {
    encoder: (options) => createEncoder.call(codec, options, api) as EncoderStream<Buffer, false>,
    decoder: (options) => createDecoder.call(codec, options, table.shared === jis ? eucOwner : streamOwner),
  }
}

// Install native factories only on the unmodified built-ins. A custom codec,
// registry replacement or backend keeps control of allocation and callbacks.
function install(
  name: string,
  defs: EncodingDefinitions<Buffer>,
  codec: Codec,
  api: NodeIconv,
  inspect: (codec: Codec) => void,
  compiled?: TableCodec,
) {
  if (installed.has(codec) || !('createEncoder' in codec)) return
  if (Object.hasOwn(codec, 'createEncoder') || Object.hasOwn(codec, 'createDecoder')) return
  const def = defs[name]
  if (!compiled) {
    if (def !== definitions[name] || (typeof def === 'object' && defs[def.type] !== definitions[def.type])) return
    if (typeof def === 'object' && def.type === '_dbcs' && !unchangedTable(def)) return
  }
  const factory = typeof def === 'object' ? defs[def.type] : def
  if (typeof factory !== 'function' || !(codec instanceof factory)) return
  // An automatic codec delegates to the selected byte-order codec. Let
  // the registry do that if the application changed either definition.
  if (name === 'utf16' && defs.utf16le !== definitions.utf16le) return
  if (name === 'utf32' && (defs.utf32le !== definitions.utf32le || defs.utf32be !== definitions.utf32be)) return
  if (name === 'binary' || name === 'hex' || name === 'base64') {
    // All three use Buffer's native codecs. The stateless complete-input
    // encoder also validates malformed input and gives the exact index.
    const encoder = codec.createEncoder(undefined, api)
    remember(
      {
        encode: (text) => (encoder.encode ? encoder.encode(text)! : encoder.write(text)!),
        decode: (bytes) => node.decodeBytes(bytes, name),
      },
      codec,
    )
    return
  }
  const path: FastCodec | undefined =
    compiled ??
    (codec instanceof _sbcs
      ? new TableCodec(name, codec)
      : name === 'utf8'
        ? utf8
        : codec instanceof iso2022jp
          ? japanese(codec)
          : (multibyte(name) ?? unicode(name, api, codec) ?? stateful(name, codec)))
  if (!path) return
  const table = path instanceof TableCodec ? path : undefined
  if (table) attachFactories(table, codec, api)
  if (path.encoder) {
    const original = codec.createEncoder
    const createEncoder: typeof original = (options, owner) => {
      if (
        owner?.backend !== node ||
        backendModified ||
        options?.invalidCharHandler ||
        table?.mutable ||
        path.shared?.exposed
      )
        return original.call(codec, options, owner)
      const fast = path.encoder!(options)
      const target = original.call(codec, fast.options, table?.shared === jis ? eucOwner : owner) as EncoderStream<
        Buffer,
        false
      >
      return accelerateEncoder(
        target,
        fast,
        () => inspect(codec),
        () => backendModified || !!table?.mutable || !!path.shared?.exposed,
      )
    }
    Object.defineProperty(codec, 'createEncoder', { value: createEncoder, configurable: true, writable: true })
  }
  if (path.decoder) {
    const original = codec.createDecoder
    const createDecoder: typeof original = (options, owner) => {
      if (owner?.backend !== node || backendModified || table?.mutable || path.shared?.exposed)
        return original.call(codec, options, owner)
      return path.decoder!(options)
    }
    Object.defineProperty(codec, 'createDecoder', { value: createDecoder, configurable: true, writable: true })
  }
  remember(path, codec)
}

class NativeIconv extends NodeIconv {
  static readonly #resolver = NativeIconv.prototype.resolveCodec

  // Keep direct dispatch bounded like the registry's own label cache. Both
  // addEncoding() and setBackend() replace the cache when definitions change.
  #cache?: Record<string, Codec>
  #raw = this._codecDataCache
  #observed = false
  #customCache = false
  #internal = false
  #native = false
  #labels = new Map<string, LabelEntry>()
  #registry = this.encodings
  // Callers can replace the public bound methods or supply a subclass.
  readonly #boundCodec = Object.getPrototypeOf(this) === NativeIconv.prototype ? this.getCodec : undefined
  readonly #boundEncoder = this.getEncoder
  #lastLabel?: string
  #lastPath?: Route
  readonly #createRegistry: () => EncodingDefinitions<Buffer>

  constructor(backend?: Backend<Buffer>, createRegistry = registry<Buffer>) {
    super(undefined, createRegistry)
    this.#createRegistry = createRegistry
    if (backend !== undefined) this.setBackend(backend)
  }

  override get backend() {
    return super.backend
  }

  override set backend(value: Backend<Buffer>) {
    super.backend = value
    this.#native = value === node
  }

  override setBackend(value: Backend<Buffer>) {
    super.setBackend(value)
    this.#watchCache()
    this.#native = value === node
  }

  #invalidate(key?: PropertyKey) {
    this.#lastLabel = undefined
    this.#lastPath = undefined
    // Keep the resolved names across codec-cache edits, as the upstream
    // label cache does. The codec itself must be read again.
    for (const entry of this.#labels.values()) {
      if (key === undefined || entry.key === key) entry.route = undefined
    }
  }

  // A codec handed to an application exposes writable mapping arrays. Use
  // its own factories from then on, including for aliases. An internal
  // lookup by a converter does not give the caller access to those arrays.
  #expose = (codec: Codec) => {
    if (this.#internal) return
    this.#observed = true
    if (codec instanceof iso2022jp) jis.exposed = true
    const route = installed.get(codec)
    route?.restore?.()
    const path = route?.path
    if (path?.shared === gbRanges) gbRanges.exposed = true
    if (path instanceof TableCodec) path.exposed = true
  }

  #usingCodec<T>(operation: () => T): T {
    const previous = this.#internal
    this.#internal =
      this.#boundCodec !== undefined && Object.getOwnPropertyDescriptor(this, 'getCodec')?.value === this.#boundCodec
    try {
      return operation()
    } finally {
      this.#internal = previous
    }
  }

  override getCodec(label: Encoding) {
    try {
      return this.#lookup(label, false)
    } finally {
      // Callback code can make additional public lookups during conversion.
      this.#internal = false
    }
  }

  override encodingExists(label: string | number): label is Encoding {
    try {
      this.#defaultCodec(label, this.getCodec)
      return true
    } catch {
      return false
    }
  }

  // A caller may replace a cached object or edit factories returned by
  // getCodec(). Observe public reads and invalidate aliases on mutation.
  // The normal resolver uses the same entries without exposing them.
  #watchCache() {
    this.#invalidate()
    this.#raw = this._codecDataCache
    this.#observed = false
    this.#customCache = false
    this.#cache = this._codecDataCache = new Proxy(this.#raw, {
      get: (target, name, receiver) => {
        const value = Reflect.get(target, name, receiver)
        if (value) this.#expose(value)
        return value
      },
      getOwnPropertyDescriptor: (target, name) => {
        let descriptor = Reflect.getOwnPropertyDescriptor(target, name)
        if (descriptor?.get && deferred.has(descriptor.get)) {
          descriptor.get()
          descriptor = Reflect.getOwnPropertyDescriptor(target, name)
        }
        if (descriptor && 'value' in descriptor) this.#expose(descriptor.value)
        return descriptor
      },
      defineProperty: (target, name, property) => {
        if ('value' in property) this.#observed = true
        // An application-defined accessor may return a different codec
        // each time. A direct call must not bypass or repeat that read.
        if (property.get && !deferred.has(property.get)) this.#customCache = true
        if (Object.hasOwn(target, name)) this.#invalidate(name)
        return Reflect.defineProperty(target, name, property)
      },
      deleteProperty: (target, name) => {
        this.#invalidate(name)
        return Reflect.deleteProperty(target, name)
      },
    })
  }

  override addEncoding(definitions: EncodingDefinitions<Buffer>, options?: AddEncodingOptions) {
    const previous = this._codecDataCache
    super.addEncoding(definitions, options)
    if (previous !== this._codecDataCache) this.#watchCache()
  }

  #path(label: string, lookup: NodeIconv['getCodec']) {
    if (backendModified || this._codecDataCache !== this.#cache || this.#customCache || lookup !== this.#boundCodec)
      return
    const sameRegistry = this.#registry === this.encodings
    let route = this.#lastPath
    if (label !== this.#lastLabel || !sameRegistry) route = this.#resolvePath(label, sameRegistry)
    if ((jis.exposed || gbRanges.exposed) && route?.path.shared?.exposed) return
    if (this.#observed && route?.unchanged && !route.unchanged()) return
    return route?.path
  }

  #resolvePath(label: string, sameRegistry: boolean) {
    // Switching between existing labels needs only one registry lookup.
    // A new label can be uncached when the bounded map is already full.
    const entry = sameRegistry ? this.#labels.get(label) : undefined
    const known = entry?.route
    const route = known ?? this.#lookup(label, true, entry)
    if (route && (known || this.#labels.has(label))) {
      this.#lastLabel = label
      this.#lastPath = route
    }

    return route
  }

  // Both kinds of lookup must see the same resolved aliases. Replacing
  // the registry changes their meaning, editing it in place preserves
  // entries already resolved by this instance.
  #lookup(label: string, direct: true, entry: LabelEntry | undefined): Route | undefined
  #lookup(label: Encoding, direct: false): Codec
  #lookup(label: Encoding, direct: boolean, entry?: LabelEntry): Codec | Route | undefined {
    // Internal factory lookups cannot expose a codec to the caller.
    // Skip the observation proxy only for the original data properties.
    const cache =
      direct || (this.#internal && !this.#customCache && this._codecDataCache === this.#cache)
        ? this.#raw
        : this._codecDataCache
    if (!direct && typeof label === 'string' && this.#registry === this.encodings) entry = this.#labels.get(label)
    if (entry) {
      const codec = cache[entry.key]
      if (codec) {
        if (!direct) return codec
        return (entry.route = installed.get(codec))
      }
    }

    const defs = (this.encodings ??= this.#createRegistry())
    // Upstream reads resolveCodec only on a miss. A getter can switch
    // implementations between calls, and custom resolvers see the public cache.
    const resolve = this.resolveCodec
    const builtin = resolve === NativeIconv.#resolver
    const target = builtin ? cache : this._codecDataCache
    const compiled = direct && builtin && typeof label === 'string' ? this.#compiledTable(label, defs) : undefined
    const key = compiled?.key ?? Reflect.apply(resolve, this, [defs, target, label])
    const codec = compiled ? undefined : target[key]
    const route = direct ? (compiled?.route ?? (codec && installed.get(codec))) : undefined
    if (typeof label === 'string') {
      if (this.#registry !== this.encodings) {
        this.#labels.clear()
        this.#lastLabel = undefined
        this.#lastPath = undefined
        this.#registry = this.encodings
      }
      if (this.#labels.size < 256) this.#labels.set(label, { key, route })
    }
    return direct ? route : codec
  }

  // Built-in conversions can use the precompiled table without constructing the
  // mutable JS trie. Explicit getCodec() calls still return the original class
  // instance with all of its fields, methods and alias identity intact.
  #compiledTable(label: string, defs: EncodingDefinitions<Buffer>): LabelEntry | undefined {
    if (defs._dbcs !== definitions._dbcs) return
    const name = canonicalizeEncoding(label)
    const target = typeof defs[name] === 'string' ? defs[name] : name
    const def = defs[target]
    if (def && typeof def === 'object' && def.type === '_dbcs' && def === definitions[target]) {
      const cache = this._codecDataCache
      const raw = this.#raw
      if (Object.hasOwn(raw, name) || Object.hasOwn(raw, target) || !unchangedTable(def)) return
      const path = multibyte(target)
      if (path) {
        // Expose the same canonical cache key as getCodec(), delaying the
        // large JS table until an extension or callback needs it.
        const materialize = () => {
          // A cache hit retains the definition used at first conversion, even
          // if the registry changed before the codec itself was inspected.
          const initial =
            defs[target] === def && defs._dbcs === definitions._dbcs && unchangedTable(def)
              ? defs
              : { [target]: { ...dbcsDefaults.get(def)! }, _dbcs: definitions._dbcs }
          // Preserve the original property order when the table is first
          // inspected, even after other codecs have been initialized.
          const fresh: Record<string, Codec> = Object.create(null)
          const key = super.resolveCodec(initial, fresh, target)
          Object.defineProperty(raw, target, {
            value: fresh[key],
            configurable: true,
            enumerable: true,
            writable: true,
          })
          this.#invalidate(target)
          if (this.#native) install(key, initial, raw[key], this, this.#expose, path)
          return raw[key]
        }
        deferred.add(materialize)
        Object.defineProperty(cache, target, {
          enumerable: true,
          configurable: true,
          get: materialize,
          set: (value: Codec) => {
            Object.defineProperty(cache, target, { value, configurable: true, enumerable: true, writable: true })
          },
        })
        // A shared mapping or the backend can change during a stream.
        // Delay the JS trie until we need to hand off pending bytes.
        path.loadFactories = () => {
          // Access the original lazy entry if it still belongs to us.
          if (Object.getOwnPropertyDescriptor(raw, target)?.get === materialize) materialize()
          if (!path.factories) {
            // Existing streams outlive a deleted or replaced cache entry.
            const api = new NodeIconv(node)
            attachFactories(path, api.getCodec(target) as FactoryCodec<Buffer>, api)
          }
        }
        return { key: target, route: { path } }
      }
    }
  }

  protected override resolveCodec(defs: EncodingDefinitions<Buffer>, cache: Record<string, Codec>, label: Encoding) {
    const key = super.resolveCodec(defs, cache, label)
    if (this.#native && !this.#customCache && this._codecDataCache === this.#cache) {
      install(key, defs, cache[key], this, this.#expose)
    }
    return key
  }

  override getEncoder(
    label: Encoding,
    options?: EncodeOptions & { invalidCharHandler?: undefined },
  ): EncoderStream<Buffer, false>
  override getEncoder(label: Encoding, options?: EncodeOptions): EncoderStream<Buffer>
  override getEncoder(label: Encoding, options?: EncodeOptions) {
    if (options === undefined && this.#native) {
      return defaultEncoder(this, this.#defaultCodec(label, this.getCodec))
    }
    return this.#usingCodec(() => super.getEncoder(label, options))
  }

  #defaultCodec(label: Encoding, lookup: NodeIconv['getCodec']) {
    // getCodec clears the internal flag before the factory can run.
    if (lookup && lookup === this.#boundCodec) {
      this.#internal = true
      return lookup(label)
    }
    return Reflect.apply(lookup, this, [label])
  }

  override getDecoder(label: Encoding, options?: DecodeOptions) {
    if (options === undefined && typeof label === 'string' && this.#native) {
      const lookup = this.getCodec
      const path = this.#path(label, lookup)
      if (path instanceof TableCodec || path?.shared) return new InputDecoder(path.decoder!())
      return new InputDecoder(defaultDecoder(this, this.#defaultCodec(label, lookup)))
    }
    return this.#usingCodec(() => super.getDecoder(label, options))
  }

  override encode(text: string, label: Encoding, options?: EncodeOptions & { invalidCharHandler?: undefined }): Buffer
  override encode(text: string, label: Encoding, options?: EncodeOptions): Buffer | null
  override encode(text: string, label: Encoding, options?: EncodeOptions) {
    if (
      options === undefined &&
      typeof text === 'string' &&
      typeof label === 'string' &&
      this.#native &&
      this.#boundCodec !== undefined
    ) {
      const create = this.getEncoder
      if (create !== this.#boundEncoder) return encodeOnce(this, Reflect.apply(create, this, [label, undefined]), text)
      const lookup = this.getCodec
      const path = this.#path(label, lookup)
      // Keep the common call sites monomorphic when labels alternate.
      if (path === utf8) return utf8.encode!(text)
      if (path instanceof TableCodec) {
        if (text.length > path.jsLimit && text.length <= SHORT_LIMIT)
          return encodeMapped(text, path.id, text.length * 4)
        return path.encode(text)
      }
      if (path?.encode) return path.encode(text)
      return encodeOnce(this, defaultEncoder(this, this.#defaultCodec(label, lookup)), text)
    }
    return super.encode(text, label, options)
  }

  override decode(input: ArrayBufferLike | ArrayBufferView, label: Encoding, options?: DecodeOptions) {
    if (options === undefined && input instanceof Uint8Array && typeof label === 'string' && this.#native) {
      const lookup = this.getCodec
      const path = this.#path(label, lookup)
      if (path?.decode) {
        // A short table read handles up to 16 characters. If a longer
        // mixed message does not fit, send the next 31 inputs of that
        // size range directly to the native reader. Retain no input or output.
        if (input.length <= 32) {
          if (path === utf8 && input.length <= 16 && input[0] !== 0xef) {
            if ((input[0] | input[input.length - 1] | input[input.length >>> 1]) < 128) {
              const ascii = smallAscii(input)
              if (ascii !== undefined) return ascii
            }
            const text = tinyUtf8Read(input)
            if (text !== undefined) return text
          } else if (path instanceof TableCodec) {
            if (path.single)
              return input.length <= 16 ? shortSingleRead(input, path.single.decodeBuf) : path.decode(input)
            if (input.length > 16 && path.retryNative > 0) {
              path.retryNative--
            } else {
              const text = shortTableRead(input, path.id)
              if (text !== undefined) return text
              if (input.length > 16) path.retryNative = 31
            }
          }
        }
        // Leave BOM handling and exceptional byte sequences to the full reader.
        if (readView && input.length > 16 && input.length <= 128) {
          if (path === utf8 && input[0] !== 0xef) {
            const text = readView(input, 8)
            if (text !== undefined) return text
          } else if (input.length > 32 && path instanceof TableCodec && !path.single) {
            const text = readView(input, path.id)
            if (text !== undefined) return text
          }
        }
        if (path === utf8 || path instanceof TableCodec) return path.decode(input)
        return path.decode(stableBytes(input))
      }
      return decodeOnce(defaultDecoder(this, this.#defaultCodec(label, lookup)), input)
    }
    return this.#usingCodec(() => super.decode(input, label, options))
  }
}

Object.defineProperty(NativeIconv, 'name', { value: NodeIconv.name })
const iconv: Iconv = new NativeIconv(node)
export default iconv
export const {
  encode,
  decode,
  encodingExists,
  getEncodings,
  addEncoding,
  getCodec,
  getEncoder,
  getDecoder,
  encodeStream,
  decodeStream,
  encodeWebStream,
  decodeWebStream,
  setBackend,
} = iconv

// Keep the original strict encoding_rs API available to existing callers.
export const encodeNative = native.encode
export const decodeNative = native.decode
export const encodeWithBuffer = native.encodeWithBuffer
export const encodeWithBufferNative = native.encodeWithBuffer
