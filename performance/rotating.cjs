// Independent inputs of the same UTF-16 lengths as the original benchmark.
// Build the entire corpus outside the timed loop. Never derive text from the implementation.
const assert = require('node:assert/strict')
const samples = require('./samples.cjs')

const fields = {
  'windows-1251': [
    ['Москва', 'Воронеж', 'Одесса', 'Сочи', 'Казань', 'Рига', 'София', 'Киев'],
    ['автобус', 'рейс', 'маршрут', 'экспресс', 'вагон', 'багаж', 'группа'],
    ['мест', 'в пути', 'руб.', 'билета', 'минут', 'часов'],
  ],
  gbk: [
    ['北京', '广州', '苏州', '厦门', '杭州', '西安', '天津', '青岛'],
    ['订单编号', '发货时间', '商品价格', '货运单号', '客户电话', '收件地址'],
    ['联系商家', '申请退货', '查询物流', '详细信息', '点击付款', '待确认'],
  ],
  utf8: [
    ['東京', 'Montréal', 'Zürich', '서울', 'Москва', '杭州', '台北', 'İstanbul'],
    ['Café', '音楽🎵', '🎬 영화', 'Радио', 'Libros', '旅行✈️', '通信', '杂志'],
    ['📌', '保存', 'Добавить', '更新', '📦', '查詢', '進む', 'Préféré'],
  ],
  big5: [
    ['臺南', '臺北', '高雄', '香港', '基隆', '桃園', '新竹', '金門'],
    ['節目時間', '最新消息', '地方新聞', '票價資訊', '天氣預報', '活動介紹'],
    ['立即閱讀', '相關內容', '詳細資訊', '加入收藏', '活動地點', '搜尋結果'],
  ],
}

module.exports = function inputs(encoding, size, shuffle = false) {
  const length = samples[encoding].length * (size === 'short' ? 1 : 1000)
  const count = size === 'short' ? 256 : 16
  let seed = 0x4a5f8a19
  function random(maximum) {
    seed ^= seed << 13
    seed ^= seed >>> 17
    seed ^= seed << 5
    return (seed >>> 0) % maximum
  }
  const choose = (items) => items[random(items.length)]
  function permutation() {
    // Fisher-Yates preserves every character and the encoded byte count.
    const chars = Array.from(samples[encoding].repeat(size === 'short' ? 1 : 1000))
    for (let i = chars.length - 1; i > 0; --i) {
      const j = random(i + 1)
      const value = chars[i]
      chars[i] = chars[j]
      chars[j] = value
    }
    return chars.join('')
  }
  let record = 0
  function next() {
    const [city, title, action] = fields[encoding].map(choose)
    const id = ++record
    const amount = 1 + ((seed >>> 0) % 999)
    switch (encoding) {
      case 'windows-1251':
        return city + ' ' + title + ' ' + id + ': ' + amount + ' ' + action + '\n'
      case 'gbk':
        return city + title + id + '，' + action + '。\n'
      case 'big5':
        return '<a href="/news/' + id + '">' + city + title + '</a> ' + action + ' #' + amount + '\n'
      case 'utf8':
        return '{"id":' + id + ',"tag":"' + city + ' ' + title + '","text":"' + action + ' ' + amount + '"}\n'
    }
  }
  const corpus = Array.from({ length: count }, () => {
    if (shuffle) return permutation()
    let text = ''
    while (text.length < length) text += next()
    // Flatten the string outside the timing loop and avoid partial surrogates.
    return Buffer.from(text.slice(0, length), 'utf16le').toString('utf16le').toWellFormed()
  })
  assert.equal(new Set(corpus).size, count)
  for (const text of corpus) {
    assert.equal(text.length, length)
    assert.equal(text.slice(1).indexOf(text.slice(0, Math.min(text.length, 32))), -1)
  }
  return corpus
}
