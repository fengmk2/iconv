// The optional adapter uses only V8 string access and the C ABI of the
// already built napi-rs addon. No compiler or headers are needed at runtime.
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { tmpdir } from 'node:os'
import {
  copyFileSync,
  existsSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import { basename, dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = fileURLToPath(new URL('..', import.meta.url))
const { platform, arch, versions } = process
const modules = versions.modules
const args = process.argv.slice(2)
const option = args.findIndex((arg) => arg === '--target' || arg === '-t')
const target = option < 0 ? args.find((arg) => arg.startsWith('--target='))?.slice(9) : args[option + 1]
const header = resolve(dirname(process.execPath), '../include/node')
const config = process.config.variables
const disabled = config.v8_enable_pointer_compression || config.v8_enable_sandbox || config.v8_enable_v8_checks
const suffixes = {
  'x86_64-apple-darwin': 'darwin-x64',
  'aarch64-apple-darwin': 'darwin-arm64',
  'x86_64-unknown-linux-gnu': 'linux-x64-gnu',
  'aarch64-unknown-linux-gnu': 'linux-arm64-gnu',
  'x86_64-unknown-linux-musl': 'linux-x64-musl',
  'aarch64-unknown-linux-musl': 'linux-arm64-musl',
}

function host() {
  const libc = platform === 'linux' ? (process.report.getReport().header.glibcVersionRuntime ? '-gnu' : '-musl') : ''
  return platform + '-' + arch + libc
}

// The napi-rs CLI collects the main libraries. Its artifact filter
// ignores other binary names, so collect their optional siblings here.
function collect() {
  const dir = join(root, 'artifacts')
  const seen = new Set()
  for (const relative of readdirSync(dir, { recursive: true })) {
    const name = basename(relative)
    const platform = /^iconv-v8-(?:115|127|137|147)\.(.+)\.node$/.exec(name)?.[1]
    if (!Object.values(suffixes).includes(platform)) continue
    const addon = 'iconv.' + platform + '.node'
    if (!existsSync(join(root, addon))) throw new Error('Missing companion library ' + addon)
    if (seen.has(name)) throw new Error('Duplicate adapter ' + name)
    seen.add(name)
    copyFileSync(join(dir, relative), join(root, name))
    console.log('Collected', name)
  }
}

// Node's binary distributions omit this V8 header. Only the explicit
// --fast-api build fetches it. Pin the source and verify it before use.
const fastHeaders = {
  115: ['20.0.0', '9fb8eacf2e97ffe89c99e6d711632cd287fff55bd999fc5ac99a78f282e7504b'],
  127: ['22.0.0', 'f76b4fa7d7af6968f9a3bee4e947cb4d181a7d1b6a116c21b11e5cb54c66ec6c'],
  137: ['24.0.0', 'c6c8b22ebf8014ef5b1cb04bec2af7549754cede52b745474aae1762e060b842'],
  147: ['26.0.0', '507a4e27c3e20e02f21f9155dfa0c808c5af1dc08fcf83039735b05b4e34a1a5'],
}

async function installHeader(dir) {
  const [version, hash] = fastHeaders[modules]
  const name = 'v8-fast-api-calls.h'
  const local = process.env.ICONV_V8_HEADER
  let data
  if (local) data = readFileSync(local)
  else {
    const url = `https://raw.githubusercontent.com/nodejs/node/v${version}/deps/v8/include/${name}`
    const response = await fetch(url, { signal: AbortSignal.timeout(30000) })
    if (!response.ok) throw new Error(`Cannot load ${url} (HTTP ${response.status})`)
    data = new Uint8Array(await response.arrayBuffer())
  }
  if (createHash('sha256').update(data).digest('hex') !== hash)
    throw new Error(`Unexpected ${name} for Node.js v${version}`)
  writeFileSync(join(dir, name), data)
}

async function build() {
  if (disabled || !['115', '127', '137', '147'].includes(modules) || !['darwin', 'linux'].includes(platform)) return
  const name = target ? suffixes[target] : host()
  if (!name || !Object.values(suffixes).includes(name)) return
  const zig = args.includes('--zig') && name.startsWith('linux-')
  const mac = !zig && platform === 'darwin'
  // Apple Clang also builds the other Mac architecture from the same SDK.
  if (!zig && (mac ? !name.startsWith('darwin-') : name !== host())) return
  const addon = 'iconv.' + name + '.node'
  const output = 'iconv-v8-' + modules + '.' + name + '.node'
  const pending = output + '.' + process.pid
  if (!existsSync(join(root, addon))) return
  if (!existsSync(join(header, 'node.h'))) return
  const version = readFileSync(join(header, 'node_version.h'), 'utf8')
  if (!version.match(new RegExp('^#\\s*define NODE_MODULE_VERSION\\s+' + modules + '\\b', 'm'))) return
  const flags = [
    '-std=c++20',
    '-O3',
    '-fPIC',
    '-fno-rtti',
    '-fno-exceptions',
    '-fvisibility=hidden',
    '-isystem',
    header,
    'src/string_view.cc',
  ]
  const run = (program, argv) => execFileSync(program, argv, { cwd: root, encoding: 'utf8' })
  const fast = args.includes('--fast-api') ? mkdtempSync(join(tmpdir(), 'iconv-v8-')) : undefined
  try {
    if (fast) {
      await installHeader(fast)
      flags.unshift('-DICONV_FAST_API', '-I', fast)
    }
    if (zig) {
      // Use the target headers to compile and link by basename. Passing
      // a .node file to the Zig compiler driver can drop the dependency.
      const arm = name.startsWith('linux-arm64-')
      const target = (arm ? 'aarch64' : 'x86_64') + '-linux-' + (name.endsWith('-musl') ? 'musl' : 'gnu.2.17')
      const object = pending + '.o'
      try {
        run('zig', ['c++', '-target', target, '-c', ...flags, '-o', object])
        run('zig', [
          'ld.lld',
          '-m',
          arm ? 'aarch64linux' : 'elf_x86_64',
          '-shared',
          '--strip-all',
          '-rpath',
          '$ORIGIN',
          '-L.',
          object,
          '-l:' + addon,
          '-o',
          pending,
        ])
      } finally {
        rmSync(join(root, object), { force: true })
      }
    } else if (mac) {
      flags.push(
        '-arch',
        name.endsWith('arm64') ? 'arm64' : 'x86_64',
        '-bundle',
        '-undefined',
        'dynamic_lookup',
        '-Wl,-headerpad_max_install_names',
        addon,
      )
    } else {
      // The Rust file has no SONAME. Link by basename so the package
      // can move as a unit with no reference to the build directory.
      flags.push('-shared', '-Wl,-rpath,$ORIGIN', '-L.', '-l:' + addon)
    }
    if (!zig) run(process.env.CXX || 'c++', [...flags, '-o', pending])
    if (mac) {
      const id = run('otool', ['-D', addon]).trim().split('\n').at(-1)
      run('install_name_tool', ['-change', id, '@loader_path/' + addon, pending])
      run('codesign', ['--force', '--sign', '-', pending])
    }
    renameSync(join(root, pending), join(root, output))
    console.log('Built', output)
    return true
  } finally {
    if (fast) rmSync(fast, { recursive: true, force: true })
    rmSync(join(root, pending), { force: true })
  }
}

if (args.includes('--collect')) {
  collect()
} else {
  try {
    const enabled = await build()
    if (!enabled && args.includes('--required')) throw new Error('No matching target, addon or Node headers')
  } catch (error) {
    if (args.includes('--required')) throw error
    console.warn('Optional string adapter skipped. Using the Node-API writers.', error.message)
  }
}
