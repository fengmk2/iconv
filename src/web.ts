import web from '../dist/portable/lib/index-web.js'
import { _dbcs } from '../dist/portable/encodings/dbcs-codec.js'
import { iso2022jp } from '../dist/portable/encodings/iso2022jp.js'
import { gbRanges, jis } from './shared.js'

// Web and Node use the same portable classes. Wait until a web codec is
// requested before handing the corresponding Node operations to its tables.
const lookup = web.getCodec
export const getCodec: typeof lookup = (label) => {
  const codec = lookup(label)
  if (codec instanceof iso2022jp) jis.exposed = true
  if (codec instanceof _dbcs && codec.gb18030Decode) gbRanges.exposed = true
  return codec
}
web.getCodec = getCodec

export default web
export * from '../dist/portable/lib/index-web.js'
