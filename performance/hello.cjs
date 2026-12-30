const assert = require('node:assert/strict')
const iconv = require('@fengmk2/iconv')
const text = '你好世界Hello World'
const encoded = iconv.encode(text, 'GBK')
assert(Buffer.isBuffer(encoded))
assert.equal(iconv.decode(encoded, 'GBK'), text)
console.log('CommonJS GBK round trip passed')
