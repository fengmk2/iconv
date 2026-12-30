// No-options conversions can encounter application-defined getters. Use
// the method obtained during dispatch exactly once, with the same owner,
// factory arguments and completion hooks as the portable converter.
import { StripBOM } from '../dist/portable/lib/bom-handling.js'
import type NodeIconv from '../dist/portable/lib/iconv-node.js'
import type { Codec, ConstructorCodec } from '../dist/portable/lib/encoding-registry.js'
import type { DecoderStream, EncoderStream } from '../dist/portable/lib/iconv.js'

export function defaultEncoder(api: NodeIconv, codec: Codec) {
  const ctor = codec as ConstructorCodec<Buffer>
  const encoder =
    'createEncoder' in codec && codec.createEncoder
      ? codec.createEncoder(undefined, api)
      : new ctor.encoder(undefined, ctor, api.backend)
  // The portable converter reads this flag before checking addBOM, even
  // without options. Custom codecs can implement it as a getter.
  void codec.bomAware
  return encoder
}

export function encodeOnce(api: NodeIconv, encoder: EncoderStream<Buffer>, text: string) {
  if (encoder.encode) return encoder.encode(text)
  const bytes = encoder.write(text)
  if (bytes === null) return null
  const rest = encoder.end()
  if (rest === null) return null
  return rest && rest.length > 0 ? api.backend.concatByteResults([bytes, rest]) : bytes
}

export function defaultDecoder(api: NodeIconv, codec: Codec): DecoderStream {
  const ctor = codec as ConstructorCodec<Buffer>
  const decoder =
    'createDecoder' in codec && codec.createDecoder
      ? codec.createDecoder(undefined, api)
      : new ctor.decoder(undefined, ctor, api.backend)
  return codec.bomAware ? new StripBOM(decoder) : decoder
}

export function decodeOnce(decoder: DecoderStream, bytes: Uint8Array) {
  if (decoder.decode) return decoder.decode(bytes)
  const text = decoder.write(bytes)
  const rest = decoder.end()
  return rest ? text + rest : text
}
