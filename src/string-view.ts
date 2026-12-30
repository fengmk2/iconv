import { createRequire } from 'node:module'
import * as native from '../index.js'

type WriteResult = number | undefined
type StringView = {
  encode?(text: string, id: number): Buffer | undefined
  writeShort(text: string, storage: ArrayBuffer): WriteResult
  writeFast?(text: string, storage: ArrayBuffer, token: number): WriteResult
  setSlab?(storage: ArrayBuffer): boolean | undefined
  write?(text: string, storage: ArrayBuffer, token: number): WriteResult
  read(input: Uint8Array, id: number): string | undefined
}

// The main addon is ABI-stable. The optional V8 adapter is loaded only
// for the matching Node ABI and architecture, alongside that same addon.
function load(): StringView | undefined {
  const { platform, arch, versions } = process
  if ((platform !== 'darwin' && platform !== 'linux') || (arch !== 'arm64' && arch !== 'x64')) return
  if (
    versions.modules !== '115' &&
    versions.modules !== '127' &&
    versions.modules !== '137' &&
    versions.modules !== '147'
  )
    return
  const flags = process.config.variables as Record<string, unknown>
  if (flags.v8_enable_pointer_compression || flags.v8_enable_sandbox || flags.v8_enable_v8_checks) return
  if (versions.electron || versions.bun || process.env.NAPI_RS_NATIVE_LIBRARY_PATH) return
  const libc = platform === 'linux' ? (native.NATIVE_TEXT_COMPARISON ? '-musl' : '-gnu') : ''
  const name = 'iconv-v8-' + versions.modules + '.' + platform + '-' + arch + libc + '.node'
  try {
    // This module is bundled under dist/portable/lib.
    const require = createRequire(import.meta.url)
    return require('../../../' + name)
  } catch {
    return
  }
}

const adapter = load()
export const writeShort = adapter?.writeShort ?? native.encodeShort
export const writeFast = adapter?.writeFast
export const setSlab = adapter?.setSlab
export const writeView = adapter?.write
export const readView = adapter?.read
export const encodeOwned = adapter?.encode
export const shortView = Boolean(adapter?.writeShort)
