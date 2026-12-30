// One conversion per fresh process. Include loading the package as a separate
// measurement so initial table construction can be compared with import time.
const assert = require('node:assert/strict')
const { execFileSync } = require('node:child_process')
const samples = require('./samples.cjs')

if (process.argv[2] === '--worker') {
  const [, , , moduleName, label] = process.argv
  const before = process.hrtime.bigint()
  const iconv = require(moduleName).default
  const loaded = process.hrtime.bigint()
  const bytes = iconv.encode(samples[label], label)
  const end = process.hrtime.bigint()
  console.log(
    JSON.stringify({
      load: Number(loaded - before) / 1e6,
      encode: Number(end - loaded) / 1e6,
      total: Number(end - before) / 1e6,
      bytes: bytes.toString('hex'),
    }),
  )
} else {
  const runs = Number(process.env.ROUNDS || 9)
  assert(Number.isInteger(runs) && runs > 0)
  const libs = ['iconv-lite', '@fengmk2/iconv']
  console.log(process.version, process.platform, process.arch, runs, 'processes per case')
  console.log('Median ms'.padEnd(32), '  require     encode       total')
  for (const label of Object.keys(samples)) {
    const results = libs.map(() => [])
    for (let round = 0; round < runs; round++) {
      for (let i = 0; i < libs.length; i++) {
        const index = (i + round) % libs.length
        const row = execFileSync(process.execPath, [__filename, '--worker', libs[index], label], { encoding: 'utf8' })
        results[index].push(JSON.parse(row))
      }
    }
    for (let i = 0; i < libs.length; i++) {
      for (const row of results[i]) assert.equal(row.bytes, results[0][0].bytes)
      const values = ['load', 'encode', 'total'].map((key) => {
        const sorted = results[i].map((row) => row[key]).sort((a, b) => a - b)
        const mid = runs >>> 1
        const median = runs % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2
        return median.toFixed(3).padStart(10)
      })
      console.log((label + '/' + libs[i]).padEnd(32), ...values)
    }
  }
}
