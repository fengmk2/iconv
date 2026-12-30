// Make a local, private replacement for consumers that inspect the package name.
// The scoped package and its release metadata remain unchanged.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { cpSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = fileURLToPath(new URL('..', import.meta.url))
const source = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8'))
const reference = createRequire(import.meta.url)('iconv-lite/package.json')
const target = reference.version
assert.equal(target, source.devDependencies['iconv-lite'])
const manifest = {
  name: 'iconv-lite',
  version: target + '-napi.' + source.version,
  private: true,
  description: 'Local napi-rs build of ' + source.name + ' for the iconv-lite ' + target + ' API',
  repository: source.repository,
  license: source.license,
  engines: reference.engines,
  type: source.type,
  sideEffects: source.sideEffects,
  main: './dist/compat.js',
  types: './dist/compat.d.ts',
  typings: './dist/compat.d.ts',
  browser: source.browser,
  exports: source.exports,
}
manifest.exports['.'].node = { types: manifest.types, default: manifest.main }
const cwd = mkdtempSync(join(tmpdir(), 'iconv-local-'))
try {
  const files = readdirSync(root)
  const binaries = files.filter((name) => name.startsWith('iconv.') && name.endsWith('.node'))
  assert(binaries.length, 'Run yarn build before packaging')
  for (const file of files) {
    const suffix = /^iconv-v8-\d+\.(.+\.node)$/.exec(file)?.[1]
    if (suffix && binaries.includes('iconv.' + suffix)) binaries.push(file)
  }
  for (const name of [
    'LICENSE',
    'index.js',
    'index.d.ts',
    'dist/portable',
    'dist/compat.js',
    'dist/compat.d.ts',
    'dist/wrapper.js',
    'dist/wrapper.d.ts',
    ...binaries,
  ]) {
    cpSync(join(root, name), join(cwd, name), { recursive: true })
  }
  writeFileSync(join(cwd, 'package.json'), JSON.stringify(manifest, null, 2) + '\n')
  writeFileSync(
    join(cwd, 'README.md'),
    '# Local ' +
      source.name +
      ' build\n\n' +
      manifest.description +
      '. This private tarball includes ' +
      binaries.join(', ') +
      '. See the repository for benchmark and compatibility details.\n',
  )
  const [pack] = JSON.parse(
    execFileSync('npm', ['pack', '--json', '--ignore-scripts'], {
      cwd,
      encoding: 'utf8',
      shell: process.platform === 'win32',
    }),
  )
  const destination = join(process.cwd(), pack.filename)
  cpSync(join(cwd, pack.filename), destination)
  console.log(destination)
} finally {
  rmSync(cwd, { recursive: true, force: true })
}
