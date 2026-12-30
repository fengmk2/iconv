// Install the tarball under the old import name, outside this repo. This catches
// missing native libraries, accidental runtime dependencies and broken exports.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { copyFileSync, mkdirSync, mkdtempSync, readdirSync, renameSync, rmSync, writeFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = fileURLToPath(new URL('..', import.meta.url))
const temp = mkdtempSync(join(tmpdir(), 'iconv-package-'))
const expectedExports = Object.keys(await import('iconv-lite')).sort()
const reference = createRequire(import.meta.url).resolve('iconv-lite')
const nodes = process.argv.length > 2 ? process.argv.slice(2) : [process.execPath]
const npm = (dir, ...args) =>
  execFileSync('npm', args, { cwd: dir, encoding: 'utf8', shell: process.platform === 'win32' })

const workerSource = `
import { parentPort, workerData } from 'node:worker_threads'
import iconv from 'iconv-lite'
const bytes = iconv.encode(workerData, 'gb18030')
for (let i = 0; i < 100; i++) {
  if (iconv.decode(bytes, 'gb18030') !== workerData) throw new Error('worker conversion differs')
}
// Exercise concurrent UTF-8 calls and environment cleanup on worker exit.
const body = (workerData + 'À☀️-東京').repeat(4096)
const large = Buffer.from('x' + body)
for (let i = 0; i < 24; i++) {
  large[0] = 65 + i
  const expected = String.fromCharCode(large[0]) + body
  if (!iconv.encode(expected, 'utf8').equals(large)) throw new Error('large UTF-8 encoding differs')
  if (iconv.decode(large, 'utf8') !== expected) throw new Error('large UTF-8 decoding differs')
}
const decoder = iconv.getDecoder('gb18030')
const han = '北京2026年12月'.repeat(4096)
for (let i = 0; i < 24; i++) {
  const input = String.fromCharCode(i + 65) + han
  if (iconv.decode(iconv.encode(input, 'gbk'), 'gbk') !== input) throw new Error('large GBK conversion differs')
}
parentPort.postMessage(decoder.write(bytes.subarray(0, 1)) + decoder.write(bytes.subarray(1)) + decoder.end())
`

// Load the addon only in a worker. Terminating it releases the last
// environment and must let a new worker create a fresh pool.
const recycleWorkers = `
import assert from 'node:assert/strict'
import { once } from 'node:events'
import { Worker } from 'node:worker_threads'
for (const stop of [true, false]) {
  const file = stop ? './busy.mjs' : './worker.mjs'
  const worker = new Worker(file, { execArgv: [], workerData: '汉字' })
  const exit = once(worker, 'exit')
  assert.deepEqual(await once(worker, 'message'), ['汉字'])
  if (stop) await worker.terminate()
  assert.deepEqual(await exit, [stop ? 1 : 0])
}
`
const busy = `
let byte = 0
function next() {
  for (let i = 0; i < 64; i++) {
    large[0] = 65 + (byte++ % 24)
    const text = iconv.decode(large, 'utf8')
    if (!iconv.encode(text, 'utf8').equals(large)) throw new Error('worker round trip differs')
  }
  setImmediate(next)
}
next()
`
const esm = `
import assert from 'node:assert/strict'
import { Readable } from 'node:stream'
import { once } from 'node:events'
import { Worker } from 'node:worker_threads'
import iconv, { encode, decode, getEncoder, getDecoder } from 'iconv-lite'
import * as codecs from 'iconv-lite/codecs'
assert.equal(iconv.encode, encode)
assert.equal(iconv.decode, decode)
assert.equal(iconv.getEncodings().length, 104)
assert.equal(decode(encode('你好🌍', 'gb18030'), 'gb18030'), '你好🌍')
assert.equal(encode('中文', 'gbk').toString('hex'), 'd6d0cec4')
assert.equal(encode('🌍', 'big5', { invalidCharHandler: () => true }), null)
assert.equal(getDecoder('utf8').write(getEncoder('utf8').write('ABC')), 'ABC')
const euc = encode('中', 'eucjp')
const jisBytes = encode('中', 'iso2022jp')
const stream = getDecoder('eucjp')
assert.equal(stream.write(euc.subarray(0,1)), '')
const { default: web } = await import('iconv-lite/web')
assert.equal(web.encode('a', 'utf8').constructor, Uint8Array)
assert(iconv instanceof web.constructor)
const table = web.getCodec('iso2022jp')
const offset = table.encodeTable['中'.charCodeAt(0)] - 1
const saved = table.decodeTable[offset]
try {
  table.decodeTable[offset] = 67
  assert.equal(stream.write(euc.subarray(1)), 'C')
  assert.equal(decode(euc, 'eucjp'), 'C')
  assert.equal(decode(jisBytes, 'iso2022jp'), 'C')
  assert.equal(codecs.iso2022jp.decode(jisBytes), 'C')
  assert.equal(table.decodeTable, iconv.getCodec('iso2022jp').decodeTable)
} finally {
  table.decodeTable[offset] = saved
}
assert.equal(codecs.gbk.decode(codecs.gbk.encode('中文')), '中文')
const transform = Readable.from(['你', '好']).pipe(iconv.encodeStream('gbk'))
const result = await new Promise((resolve, reject) => transform.collect((err, value) => err ? reject(err) : resolve(value)))
assert.equal(decode(result, 'gbk'), '你好')
await Promise.all(['你好', '🌍🚀'].map(async (text) => {
  const worker = new Worker('./worker.mjs', { execArgv: [], workerData: text })
  const exited = once(worker, 'exit')
  assert.deepEqual(await once(worker, 'message'), [text])
  assert.deepEqual(await exited, [0])
}))
`
const cjs = `
const assert = require('node:assert/strict')
const manifest = require('iconv-lite/package.json')
assert.equal(manifest.name, process.argv[1])
if (manifest.name === 'iconv-lite') {
  assert.equal(manifest.typings, manifest.types)
  assert.equal(manifest.engines.node, '>=20')
}
// Early Node 20 and 22 releases cannot require ESM. Compare the same
// runtime's behavior with the pinned upstream entry in the development tree.
let supportsRequire = true
try {
  require(process.argv[2])
} catch (error) {
  if (error.code !== 'ERR_REQUIRE_ESM') throw error
  supportsRequire = false
}
if (supportsRequire) {
  const iconv = require('iconv-lite')
  assert.equal(iconv.default.encode, iconv.encode)
  assert(Buffer.isBuffer(iconv.encode('繁體', 'big5')))
  assert.equal(iconv.decode(iconv.encode('繁體', 'big5'), 'big5'), '繁體')
  console.log('CommonJS')
} else {
  assert.throws(() => require('iconv-lite'), { code: 'ERR_REQUIRE_ESM' })
  console.log('ERR_REQUIRE_ESM parity')
}
`
// Run from the clean installation. Check selection by ABI and then use the
// same inputs again with the optional adapter temporarily absent.
const adapterTest = `
import assert from 'node:assert/strict'
import { existsSync } from 'node:fs'
import { createRequire } from 'node:module'
import { join, dirname, basename } from 'node:path'
import { pathToFileURL } from 'node:url'
import api from 'iconv-lite'
const require = createRequire(join(process.cwd(), 'package.json'))
const ref = (await import(pathToFileURL(process.argv[1]))).default
const root = dirname(require.resolve('iconv-lite/package.json'))
const addon = Object.keys(require.cache).find(file => file.startsWith(join(root, 'iconv.')) && file.endsWith('.node'))
assert(addon)
if (process.argv[2] === 'override') {
  assert.equal(basename(addon), 'iconv.override.node')
  assert(!Object.keys(require.cache).some(file => file.startsWith(join(root, 'iconv-v8-'))))
}
const adapter = join(root, 'iconv-v8-' + process.versions.modules + '.' + addon.slice(join(root, 'iconv.').length))
const active = require.cache[adapter] !== undefined
const expected = process.argv[2] === 'installed' && existsSync(adapter)
assert.equal(active,expected,adapter)
for(const [label,piece] of [['windows-1251','Текст №'],['gbk','表格測試'],['big5','歐洲１２'],['utf8','音樂🎼']]){
  for(const text of [piece.repeat(7),piece.repeat(80),piece.repeat(3000)]){
    const actual=api.encode(text,label)
    const expected=ref.encode(text,label)
    assert.deepEqual(actual,expected)
    assert.equal(api.decode(actual,label),ref.decode(expected,label))
  }
}
if(active)process.stdout.write(basename(adapter))
`

const types = `
import iconv, { type EncodeOptions, type DecodeOptions, type Iconv, encode, decode } from 'iconv-lite'
import web from 'iconv-lite/web'
import { gbk } from 'iconv-lite/codecs'
const api: Iconv = iconv
const options: EncodeOptions = { invalidCharHandler: (ch, index) => index === 0 ? true : '?' }
const fatal: DecodeOptions = { fatal: true }
const data: Buffer = encode('你好', 'gbk')
const cancelled: Buffer | null = encode('a', 'windows-1251', options)
const text: string = decode(data, 936, fatal)
const stream: Buffer = api.getEncoder('gb18030').write(text)
const view: string = api.getDecoder('gb18030').write(new DataView(new ArrayBuffer(2)))
const bytes: Uint8Array = web.encode(text, 'utf8')
const decoded: string = gbk.decode(gbk.encode('你好'))
api.encodeStream('utf8').collect((error, value) => { if (value) value.toString('hex') })
`

function exercise(filename, name) {
  const cwd = join(temp, name)
  mkdirSync(cwd, { recursive: true })
  console.log('Testing', name)
  writeFileSync(
    join(cwd, 'package.json'),
    JSON.stringify({
      private: true,
      type: 'module',
      dependencies: { 'iconv-lite': 'file:' + filename },
    }),
  )
  npm(cwd, 'install', '--ignore-scripts', '--offline', '--no-audit', '--no-fund')
  const adapters = (path) =>
    readdirSync(path)
      .filter((file) => /^iconv-v8-\d+\..+\.node$/.test(file))
      .sort()
  assert.deepEqual(adapters(join(cwd, 'node_modules', 'iconv-lite')), adapters(root))
  writeFileSync(join(cwd, 'worker.mjs'), workerSource)
  writeFileSync(join(cwd, 'busy.mjs'), workerSource + busy)
  for (const node of nodes) {
    const run = (...args) => execFileSync(node, args, { cwd, encoding: 'utf8' })
    const file = run('--input-type=module', '-e', adapterTest, reference, 'installed')
    if (file) {
      assert(adapters(root).includes(file))
      const adapter = join(cwd, 'node_modules', 'iconv-lite', file)
      // A custom Node-API library can have a different ABI from the
      // optional adapter next to the bundled binary.
      const library = join(cwd, 'node_modules', 'iconv-lite', file.replace(/^iconv-v8-\d+/, 'iconv'))
      const override = join(cwd, 'node_modules', 'iconv-lite', 'iconv.override.node')
      copyFileSync(library, override)
      try {
        execFileSync(node, ['--input-type=module', '-e', adapterTest, reference, 'override'], {
          cwd,
          env: { ...process.env, NAPI_RS_NATIVE_LIBRARY_PATH: override },
        })
      } finally {
        rmSync(override)
      }
      const spare = adapter + '.disabled'
      renameSync(adapter, spare)
      try {
        run('--input-type=module', '-e', adapterTest, reference, 'fallback')
      } finally {
        renameSync(spare, adapter)
      }
      console.log('Checked the string adapter, custom library path and Node-API fallback')
    }
    if (process.platform === 'darwin' && process.arch === 'arm64') {
      execFileSync(node, ['--input-type=module', '-e', recycleWorkers], { cwd, timeout: 30000 })
    }
    run('--input-type=module', '-e', esm)
    const cjsResult = run('--input-type=commonjs', '-e', cjs, name, reference).trim()
    if (name === 'iconv-lite') {
      const names = run(
        '--input-type=module',
        '-e',
        "console.log(JSON.stringify(Object.keys(await import('iconv-lite')).sort()))",
      )
      assert.deepEqual(JSON.parse(names), expectedExports)
    }
    run(
      '--conditions=browser',
      '--input-type=module',
      '-e',
      `
      import iconv from 'iconv-lite'
      import web from 'iconv-lite/web'
      if (iconv !== web || iconv.encode('hello', 'gbk').constructor !== Uint8Array) throw new Error('browser condition')
    `,
    )
    console.log(run('--version').trim(), 'ESM, ' + cjsResult + ', streams, workers, browser and subpaths passed')
  }
  writeFileSync(join(cwd, 'index.ts'), types)
  execFileSync(
    process.execPath,
    [
      join(root, 'node_modules/typescript/bin/tsc'),
      '--noEmit',
      '--strict',
      '--module',
      'nodenext',
      '--target',
      'es2023',
      '--typeRoots',
      join(root, 'node_modules/@types'),
      '--types',
      'node',
      'index.ts',
    ],
    { cwd, stdio: 'inherit' },
  )
  console.log('TypeScript declarations passed')
}

try {
  const [pack] = JSON.parse(npm(root, 'pack', '--ignore-scripts', '--json', '--pack-destination', temp))
  assert(
    pack.files.some(({ path }) => path.endsWith('.node')),
    'Run yarn build before testing a local package',
  )
  exercise(join(temp, pack.filename), '@fengmk2/iconv')
  const local = execFileSync(process.execPath, [join(root, 'scripts/pack-compat.mjs')], {
    cwd: temp,
    encoding: 'utf8',
  }).trim()
  exercise(local, 'iconv-lite')
} finally {
  rmSync(temp, { recursive: true, force: true })
}
