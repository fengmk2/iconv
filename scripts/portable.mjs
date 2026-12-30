// Share the MIT-licensed registry, platform adapters, callback implementations,
// type declarations and browser build. The Node entry point lives in src/wrapper.ts.
import { build } from 'esbuild'
import { cpSync, copyFileSync, mkdirSync, readdirSync, unlinkSync, writeFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'

const require = createRequire(import.meta.url)
const source = dirname(require.resolve('iconv-lite/package.json'))
const target = fileURLToPath(new URL('../dist/portable/', import.meta.url))
mkdirSync(target, { recursive: true })

cpSync(join(source, 'dist'), target, {
  recursive: true,
  filter: (file) => file !== join(source, 'dist/lib/index-node.js'),
})
copyFileSync(join(source, 'LICENSE'), join(target, 'LICENSE'))

// Bundle shared classes once. Keep platform backends and mapping data as
// separate modules so their identity and lazy loading match the originals.
const root = fileURLToPath(new URL('..', import.meta.url))
for (const file of readdirSync(join(target, 'lib'))) {
  if (/^shared-[A-Z0-9]+\.js$/.test(file)) unlinkSync(join(target, 'lib', file))
}
await build({
  absWorkingDir: root,
  entryPoints: {
    wrapper: 'src/wrapper.ts',
    'string-view': 'src/string-view.ts',
    compat: 'src/compat.ts',
    'index-web': 'src/web.ts',
    'index-codecs': 'src/codecs.ts',
  },
  splitting: true,
  chunkNames: 'shared-[hash]',
  // These are freshly copied outputs in dist/portable, never source files.
  allowOverwrite: true,
  bundle: true,
  platform: 'node',
  format: 'esm',
  target: 'node20',
  charset: 'utf8',
  external: [
    join(root, 'index.js'),
    './wrapper.js',
    join(target, 'backends/*'),
    join(target, 'encodings/dbcs-data.js'),
    join(target, 'encodings/tables/*'),
  ],
  outdir: join(target, 'lib'),
})
// Public Node entries live next to the declarations emitted by tsc.
for (const entry of ['wrapper', 'compat']) {
  const path = './portable/lib/' + entry + '.js'
  writeFileSync(join(root, 'dist', entry + '.js'), `export { default } from '${path}'\nexport * from '${path}'\n`)
}
