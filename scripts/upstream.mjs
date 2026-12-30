// Run the pinned upstream tests in isolation, with the installed private tarball.
// The upstream checkout and test assertions stay unmodified.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import {
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { basename, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

if (!process.argv[2])
  throw new Error('Pass a path to the iconv-lite 1.1.0 checkout with its dev dependencies installed')
const source = resolve(process.argv[2])
const modules = process.env.ICONV_TEST_MODULES ?? join(source, 'node_modules')
const wpt = process.env.ICONV_WPT ?? join(source, 'test/external/wpt')
const root = fileURLToPath(new URL('..', import.meta.url))
const manifest = JSON.parse(readFileSync(join(source, 'package.json'), 'utf8'))
assert.equal(manifest.name, 'iconv-lite')
assert.equal(manifest.version, '1.1.0')
assert(existsSync(join(modules, 'vitest/vitest.mjs')), 'Install the upstream dev dependencies first')

const cwd = mkdtempSync(join(tmpdir(), 'iconv-upstream-'))
const link = (from, to) => symlinkSync(from, join(cwd, to))
const run = (...args) => execFileSync(process.execPath, args, { cwd, stdio: 'inherit' })
try {
  const pack = execFileSync(process.execPath, [join(root, 'scripts/pack-compat.mjs')], { cwd, encoding: 'utf8' }).trim()
  writeFileSync(
    join(cwd, 'package.json'),
    JSON.stringify({
      type: 'module',
      private: true,
      dependencies: { 'iconv-lite': 'file:./' + basename(pack) },
    }),
  )
  execFileSync('npm', ['install', '--offline', '--no-fund', '--no-audit', '--ignore-scripts'], {
    cwd,
    stdio: 'inherit',
    shell: process.platform === 'win32',
  })
  for (const name of readdirSync(modules)) {
    if (name.startsWith('.') || name === 'iconv-lite') continue
    link(join(modules, name), 'node_modules/' + name)
  }
  const installed = join(cwd, 'node_modules/iconv-lite')
  const dist = join(installed, 'dist/portable')
  for (const name of readdirSync(installed)) {
    // The upstream Vite test evaluates a bundle via stdin from cwd.
    if (name.endsWith('.node')) link(join(installed, name), name)
  }
  link(dist, 'dist')
  for (const dir of ['encodings', 'backends']) link(join(dist, dir), dir)
  mkdirSync(join(cwd, 'lib'))
  for (const name of readdirSync(join(dist, 'lib'))) {
    if (name.endsWith('.js')) link(join(dist, 'lib', name), 'lib/' + name)
  }
  link(join(installed, 'dist/compat.js'), 'lib/index-node.js')
  // Tests use relative source paths as well as package exports. Point those
  // paths at the compiled modules and preserve upstream's two backend projects.
  for (const name of ['test', 'generation', 'tsconfig.json']) {
    cpSync(join(source, name), join(cwd, name), {
      recursive: true,
      filter: (file) => file !== join(source, 'test/external/wpt'),
    })
  }
  const browser = process.argv.includes('--browser')
  const config = readFileSync(join(source, browser ? 'vitest.browser.config.ts' : 'vitest.config.ts'), 'utf8')
  writeFileSync(join(cwd, 'vitest.config.ts'), config.replace(/(index-(node|web|codecs))\.ts/g, '$1.js'))
  const utils = join(cwd, 'generation/utils.ts')
  writeFileSync(utils, readFileSync(utils, 'utf8').replace('vlq-runs.ts', 'vlq-runs.js'))
  run(join(modules, 'vitest/vitest.mjs'), 'run')
  if (process.argv.includes('--wpt')) {
    assert(existsSync(join(wpt, 'encoding')), 'Run node test/wpt/checkout.ts in the upstream checkout first')
    mkdirSync(join(cwd, 'test/external'), { recursive: true })
    link(wpt, 'test/external/wpt')
    run('test/wpt/run.ts', '', '--strict')
  }
} finally {
  rmSync(cwd, { recursive: true, force: true })
}
