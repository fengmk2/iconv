import * as codecs from '../dist/portable/lib/index-codecs.js'
import { gbRanges, jis } from './shared.js'

// A standalone encoder can expose the same arrays as a registry codec.
function observeRanges(codec: typeof codecs.gb18030) {
  const getEncoder: typeof codec.getEncoder = (options) => {
    const encoder = codec.getEncoder(options)
    if ('gb18030' in encoder && encoder.gb18030) gbRanges.exposed = true
    return encoder
  }
  return { ...codec, getEncoder }
}

export const gb18030 = observeRanges(codecs.gb18030)
export const gbk = observeRanges(codecs.gbk)
export const iso2022jp: typeof codecs.iso2022jp = {
  ...codecs.iso2022jp,
  getEncoder(options) {
    const encoder = codecs.iso2022jp.getEncoder(options)
    if ('encodeTable' in encoder) jis.exposed = true
    return encoder
  },
}
export * from '../dist/portable/lib/index-codecs.js'
