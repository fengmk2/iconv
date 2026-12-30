// Node workloads adapted from pillarjs/iconv-lite v1.1.0, performance/fixtures.ts.
// Copyright (c) 2011 Alexander Shtuchkin. MIT license in ../LICENSE.
const assert = require('node:assert/strict')
const encodingStrings = {
  'windows-1251': 'This is a test string 32 chars..',
  'x-user-defined': 'ASCII\0\t\n\u007F\uF780\uF781\uF7A0\uF7FE\uF7FF',
  gbk: '这是中文字符测试。。！@￥%12',
  'gbk-ascii': 'This is a test string 32 chars..',
  gb18030: '这是中文字符测试😱𠕇abc12',
  'gb18030-bmp4': '\u0080\u0081\u0082\u0083',
  'gb18030-supplementary': '😱𠕇😀𠀀',
  big5hkscs: '中文測試台𠕇abc12',
  shift_jis: '日本語の文字列テストabc12',
  eucjp: '日本語の文字列テスト漢abc12',
  'eucjp-ascii': 'This is a test string 32 chars..',
  'eucjp-katakana': 'ｱｲｳｴｵｶｷｸｹｺ',
  'eucjp-jis0208': '日本語の文字列テスト',
  'iso-2022-jp': '日本語の文字列テストabc12',
  'iso-2022-jp-ascii': 'This is a test string 32 chars..',
  'iso-2022-jp-transitions': 'a管b理¥x\r\n‾\\~\n日本',
  cp949: '한국어문자열테스트abc12',
  utf8: '这是中文字符测试。。！@￥%12This is a test string 48 chars..',
  'utf-16le': '这是中文字符测试。。！@￥%12This is a test string 48 chars..',
  'utf-16be': '这是中文字符测试。。！@￥%12This is a test string 48 chars..',
  'utf-7': '这是中文字符测试。。！@￥%12This is a test string 48 chars..',
  'utf-32': '这是中文字符测试。。！@￥%12This is a test string 48 chars..',
}
const sizes = { small: 1, large: 100 }

function byteChunks(codec, encoding, bytes) {
  const decoder = codec.getDecoder(encoding)
  let result = ''
  for (let i = 0; i < bytes.length; ++i) result += decoder.write(bytes.subarray(i, i + 1))
  return result + (decoder.end() || '')
}

function encodingFor(label) {
  for (const name of ['gbk', 'gb18030', 'eucjp', 'iso-2022-jp']) {
    if (label.startsWith(name + '-')) return name
  }
  return label
}

module.exports = function runFixtures(libs, benchmark) {
  const [reference] = libs
  for (const [label, base] of Object.entries(encodingStrings)) {
    const encoding = encodingFor(label)
    for (const [size, repeat] of Object.entries(sizes)) {
      const text = base.repeat(repeat)
      const bytes = reference.encode(text, encoding)
      assert(Buffer.isBuffer(bytes))
      benchmark(
        [label, 'encode', size].join('/'),
        libs.map((lib) => () => lib.encode(text, encoding)),
        bytes,
      )
      benchmark(
        [label, 'decode', size].join('/'),
        libs.map((lib) => () => lib.decode(bytes, encoding)),
        text,
      )
    }
  }
  // Invalid GB18030 pointers and decode-only JIS X 0212 characters.
  for (const [label, hex, expected] of [
    ['gb18030-gap', '8431a530', '�'],
    ['gb18030-out-of-range', 'e3329a36', '�'],
    ['eucjp-jis0212', '8fa2af8fb0a18fb0a28fb0a3', '˘丂丄丅'],
  ]) {
    const encoding = encodingFor(label)
    for (const [size, repeat] of Object.entries(sizes)) {
      const bytes = Buffer.from(hex.repeat(repeat), 'hex')
      benchmark(
        [label, 'decode', size].join('/'),
        libs.map((lib) => () => lib.decode(bytes, encoding)),
        expected.repeat(repeat),
      )
    }
  }
  for (const encoding of ['big5hkscs', 'gb18030', 'iso-2022-jp', 'eucjp']) {
    const text = encodingStrings[encoding === 'iso-2022-jp' ? 'iso-2022-jp-transitions' : encoding]
    const bytes = reference.encode(text, encoding)
    benchmark(
      [encoding, 'decode', 'byte-chunks'].join('/'),
      libs.map((lib) => () => byteChunks(lib, encoding, bytes)),
      text,
    )
  }
}
