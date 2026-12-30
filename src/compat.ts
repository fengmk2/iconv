// The local drop-in exposes only iconv-lite's public names. The scoped package
// also exports the original strict encoding_rs helpers.
export {
  default,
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
} from './wrapper.js'
export type * from '../dist/portable/lib/index-node.js'
