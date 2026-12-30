// Reproduce a failing run with SEED=<seed> ITERATIONS=<count>.
import assert from 'node:assert/strict'
import iconv from '@fengmk2/iconv'
import lite from 'iconv-lite'

let seed = Number(process.env.SEED ?? 0x1327ac5) >>> 0
const iterations = Number(process.env.ITERATIONS ?? 100)
const labels = lite.getEncodings()
console.log('seed', seed, 'iterations', iterations, 'codecs', labels.length)

function random(n) {
  seed ^= seed << 13
  seed ^= seed >>> 17
  seed ^= seed << 5
  return (seed >>> 0) % n
}

function choose(list) {
  return list[random(list.length)]
}

function result(call) {
  try {
    return call()
  } catch (err) {
    return { name: err.name, message: err.message }
  }
}

function compare(a, b, method, data, context, offset = 0) {
  const expected = result(() => a[method](...data))
  const actual = result(() => b[method](...data))
  if (expected === actual) return
  try {
    assert.deepEqual(actual, expected)
  } catch (error) {
    const sample = data[0]?.slice(0, 100)
    console.error({ ...context, method, offset, length: data[0]?.length, sample })
    throw error
  }
}

function check(text, input, context, maxChunk) {
  const { label, enc, dec } = context
  compare(lite, iconv, 'encode', [text, label, enc], context)
  compare(lite, iconv, 'decode', [input, label, dec], context)
  const encoder = lite.getEncoder(label, enc)
  const candidateEncoder = iconv.getEncoder(label, enc)
  const decoder = lite.getDecoder(label, dec)
  const candidateDecoder = iconv.getDecoder(label, dec)
  for (let i = 0; i < text.length; ) {
    const next = i + 1 + random(maxChunk)
    compare(encoder, candidateEncoder, 'write', [text.slice(i, next)], context, i)
    i = next
  }
  for (let i = 0; i < input.length; ) {
    const next = i + 1 + random(maxChunk)
    const chunk = input.subarray(i, next)
    compare(decoder, candidateDecoder, 'write', [chunk], context, i)
    if (context.stride && random(4) === 0)
      compare(decoder, candidateDecoder, 'write', [chunk.subarray(0, 0)], context, i)
    i = next
  }
  compare(encoder, candidateEncoder, 'end', [], context)
  compare(decoder, candidateDecoder, 'end', [], context)
}

const alphabet = [...'ABCDE12\0\r\n+-~\\你人丂Êê\u0304\u030cﾊｶﾞ漢字日本語𠂊😀💚\ufeff\ud800\ud801!\udfff\udc00\ufffd']
const bytes = [0x1b, 0x0e, 0x0f, 0x24, 0x28, 0x42, 0x2b, 0x26, 0x2d, 0x41, 0x7e, 0x81, 0x30, 0x8f, 0xa1, 0xfc, 0xff]
for (const label of labels) {
  for (let iteration = 0; iteration < iterations; iteration++) {
    const length = random(130)
    const input = Buffer.from(Array.from({ length }, () => (random(2) ? choose(bytes) : random(256))))
    const text =
      ['binary', 'base64', 'hex'].includes(label) && iteration % 2 === 0
        ? input.toString(label)
        : Array.from({ length }, () => (random(3) ? choose(alphabet) : String.fromCharCode(random(65536)))).join('')
    const enc =
      iteration % 3 === 0
        ? undefined
        : {
            addBOM: !!random(2),
            defaultCharByte: label === 'iso2022jp' ? 0x3f : random(256),
            encodeLegacyChars: !!random(2),
          }
    const dec =
      iteration % 3 === 0
        ? undefined
        : {
            fatal: !!random(2),
            stripBOM: !!random(2),
            defaultCharUnicode: choose(['', '\ufffd', '$&', '\ufeff', '😀', '\ud800']),
          }
    check(text, input, { label, iteration, enc, dec }, 16)
  }
}

// Long, mostly valid runs reach the vector loops and their scalar fallbacks.
// Short random bytes alone tend to leave a vector loop at its first block.
const scripts = {
  windows1251: 'Проверка текста в дороге Москва Киев Одесса',
  gbk: '发货时间中文测试单号邮政编码',
  gb18030: '中文长文本日本語',
  cp936: '北京上海商品价格',
  cp949: '한국어 문자 최근 시간',
  cp950: '測試資料臺北漢字',
  big5hkscs: '香港繁體文字新聞',
  shiftjis: '日本語の文字列テスト',
  eucjp: '日本語漢字東京',
  utf8: '東京Привет💡한국어漢字',
}
const anomalies = [...'—ЁёЇ№！€𠕇🌟ｶﾅê\u0304\u0000\ud812!\udfff\ufeff']
const blocks = Math.min(iterations, 256)
for (const [label, words] of Object.entries(scripts)) {
  for (let iteration = 0; iteration < blocks; iteration++) {
    const parts = []
    const alphabet = [...words, ...' /0123456789:._']
    const length = 120 + random(8000)
    const stride = choose([1, 7, 8, 16, 31, 64, 127, 256, 1024, length + 1])
    for (let i = 0; i < length; ++i) parts.push((i + 1) % stride ? choose(alphabet) : choose(anomalies))
    const text = parts.join('')
    const enc = iteration % 2 ? { defaultCharByte: random(256), encodeLegacyChars: !!random(2) } : undefined
    const dec =
      iteration % 2
        ? { fatal: !!random(2), stripBOM: !!random(2), defaultCharUnicode: choose(['', '?', '😀']) }
        : undefined
    const context = { label, iteration, enc, dec, stride }
    const input = lite.encode(text, label, enc)
    if (iteration % 3) {
      for (let i = 0; i < 4; ++i) input[random(input.length)] = random(256)
    }
    check(text, input, context, 2048)
  }
}
console.log(blocks * Object.keys(scripts).length, 'long mixed cases')
console.log('All randomized conversions and streaming results matched.')
