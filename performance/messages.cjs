// Deterministic high-entropy inputs shared by retention and single-pass
// benchmarks. The identifier remains unique in both strings and encoded bytes.
const alphabets = {
  'windows-1251': [...'Регистрация Москва Одесса расписание пассажирский поезд № табло 1 23/ - 37. руб'],
  gbk: [...'正在配送订单查询工具收货人下单时间货运信息海运大件配送北京市广东省 - 10.40 3#'],
  utf8: [...'東京 수하물 新聞 München 💼 é 🌏 上海 セールス 移動 Москва 中国 🇨🇳 3.56 0%'],
  big5: [...'查詢航班班次天氣臺北每日票價資訊列車時間旅客香港香港島高雄基隆商店 - $32.50  1%'],
}
let seed = 0x56e4a0fd
function random(n) {
  seed ^= seed << 13
  seed ^= seed >>> 17
  seed ^= seed << 5
  return (seed >>> 0) % n
}

function message(label, length, id) {
  // All four encodings preserve these ASCII identifiers verbatim.
  const prefix = id.toString(36).padStart(5, '0') + '|'
  const alphabet = alphabets[label]
  const chars = []
  for (let i = 0; i < length; i++) chars.push(alphabet[random(alphabet.length)])
  const text = (prefix + chars.join('')).slice(0, length).toWellFormed()
  // Vary the V8 string representation, including slices with nonzero offsets.
  if (id % 3 === 0) return text.slice(0, length >>> 1) + text.slice(length >>> 1)
  if (id % 3 === 1) return ('_' + text + '___').slice(1, length + 1)
  return text
}

module.exports = { random, message }
