# @fengmk2/iconv

Character encoding conversion for Node.js with [napi-rs](https://napi.rs/). The compatibility target is the public API of [iconv-lite 1.1.0](https://github.com/pillarjs/iconv-lite/tree/v1.1.0), including its 104 built-in codecs, 362 aliases, options and streams.

On Node 26.15.1 and Apple M4 Max, this build was faster in **64/64 cases** against iconv-lite 1.1.0. It exceeded 10× in **4/16 original cases** and **17/64 overall**. A repeat confirmed 14 cases above 10×. Short inputs ranged from 1.66× to 4.48×, all below the target. See the [individual measurements, allocation costs and methodology](performance/README.md).

## Build and try the replacement

Use Node.js 20.19 or later, stable Rust and Yarn 4. The repository pins Yarn in `.yarn/releases`. Install the development dependencies before running Cargo, because the Rust build reads encoding data from the pinned npm package.

```sh
yarn install --immutable
yarn build
node scripts/build-view.mjs --fast-api --required
yarn pack:compat
```

The main converter is an ABI-stable napi-rs addon. On macOS and Linux for x64 and ARM64, `yarn build` also tries to compile a V8 adapter for the current Node.js ABI. This needs a C++20 compiler and matching Node.js headers. If the adapter is missing, the package uses Node-API. Specifying a custom addon through `NAPI_RS_NATIVE_LIBRARY_PATH` also selects Node-API so the process uses only the requested native library.

The optional `--fast-api` step above rebuilds that adapter with [V8 fast callbacks](https://github.com/nodejs/node/blob/v26.0.0/deps/v8/include/v8-fast-api-calls.h). Run it with each desired Node.js 20, 22, 24 or 26 executable before packing. It downloads one header from the corresponding Node.js release and checks the SHA-256 digest pinned in [the build script](scripts/build-view.mjs). To build offline, set `ICONV_V8_HEADER` to the path of a matching `v8-fast-api-calls.h` or omit the optional step. The ordinary build uses only the installed headers.

`yarn pack:compat` writes a private local tarball named `iconv-lite-1.1.0-napi.0.0.6.tgz` in this checkout. Install it in an application with the path printed by the command.

```sh
npm install /path/to/iconv-lite-1.1.0-napi.0.0.6.tgz
```

This keeps existing `iconv-lite` imports and the package name. The version suffix identifies the local build. The tarball contains the native libraries built in this checkout. Build for the operating system, CPU and libc used by the application. It does not download a binary or run a build during installation.

The private tarball accepts Node.js 20 and later, matching the upstream package. Use ESM imports on Node 20.0.0 and 22.0.0. Both the replacement and the original return `ERR_REQUIRE_ESM` for `require('iconv-lite')` on those versions. CommonJS works on Node 20.19.0 and the tested recent releases of Node 22, 24 and 26.

To use the scoped package, run `npm pack --ignore-scripts` after building and install the resulting `fengmk2-iconv-0.0.6.tgz`. Import it as `@fengmk2/iconv`. The local artifacts are independent of published versions.

## Usage

```js
import iconv, { decode, encode } from 'iconv-lite'

const bytes = encode('中文', 'GBK')
console.log(bytes.toString('hex')) // d6d0cec4
console.log(decode(bytes, 936)) // 中文

const decoder = iconv.getDecoder('gbk', { fatal: true })
const part1 = decoder.write(bytes.subarray(0, 1))
const part2 = decoder.write(bytes.subarray(1))
console.log(part1 + part2 + (decoder.end() ?? '')) // 中文
```

CommonJS callers can use the named exports directly.

```js
const { encode, decode } = require('iconv-lite')
const encoded = encode('你好🌍', 'gb18030')
console.log(decode(encoded, 'gb18030')) // 你好🌍
```

### Streams

```js
import { createReadStream, createWriteStream } from 'node:fs'
import { pipeline } from 'node:stream/promises'
import { decodeStream, encodeStream } from 'iconv-lite'

await pipeline(
  createReadStream('input.gbk'),
  decodeStream('gbk', { fatal: true }),
  encodeStream('utf8'),
  createWriteStream('output.txt'),
)
```

### API and behavior

| API                                          | Behavior                                                                                                                                 |
| -------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------- |
| `encode`, `decode`                           | Convert strings and byte sources. Node encoders return a fresh `Buffer`. An encoding callback can cancel a conversion and return `null`. |
| `getEncoder`, `getDecoder`                   | Convert chunks with `write()` and flush pending input with `end()`.                                                                      |
| `encodeStream`, `decodeStream`               | Node transforms with `collect()`.                                                                                                        |
| `encodeWebStream`, `decodeWebStream`         | WHATWG transforms.                                                                                                                       |
| `encodingExists`, `getEncodings`, `getCodec` | Query canonical names, numeric labels, aliases and codec factories.                                                                      |
| `addEncoding`, `setBackend`                  | Register aliases and custom codecs or change the byte backend.                                                                           |
| `iconv-lite/web`                             | Portable API returning `Uint8Array`, also selected by the browser export condition.                                                      |
| `iconv-lite/codecs`                          | Individual portable codecs, for example `import { gbk } from 'iconv-lite/codecs'`.                                                       |

Options include `addBOM`, `stripBOM`, `defaultEncoding`, `defaultCharByte`, `defaultCharUnicode`, `encodeLegacyChars`, `invalidCharHandler` and `fatal`. Their meanings depend on the codec. The TypeScript declarations describe the available overloads and option types.

The scoped entry point also retains `encodeNative`, `decodeNative`, `encodeWithBuffer` and `encodeWithBufferNative` from this package. Those functions keep their existing `encoding_rs` behavior. The public `encode` and `decode` functions now follow the 1.1.0 API, including replacement behavior, type errors and unknown-label errors. Applications using iconv-lite 0.x should check the [upstream changes](https://github.com/pillarjs/iconv-lite/blob/v1.1.0/Changelog.md) before migrating.

## Implementation

Rust converts the single-byte encodings, GBK, GB18030, CP936, CP949, CP950, Big5-HKSCS, Shift_JIS, EUC-JP, ISO-2022-JP, UTF-7, IMAP UTF-7, CESU-8 and both UTF-32 byte orders. It also swaps UTF-16BE bytes and detects the byte order of UTF-32. The encoders read JavaScript UTF-16 code units or, when possible, the one-byte representation.

On ARM64 and x64, the native code uses vector instructions for UTF-8, Cyrillic and mixed ASCII and double-byte data. It checks for CPU support where required and has scalar or Node fallbacks. UTF-8 also uses Node’s text codecs when faster, depending on the runtime, input length and character mix. Node handles UTF-16LE, Base64 and hex.

Short strings can use the same mappings in JavaScript to avoid an extra native call. Each multibyte codec can keep a 128 KiB encoding table and a 64.5 KiB decoding table (71.2 KiB for Big5-HKSCS) for small stream chunks. The module creates each table on first use. The default short writer handles NUL, unpaired surrogates and substitutions locally. It calls the native encoder for GB18030 ranges and supplementary Big5 characters.

For strings of at most 192 UTF-16 units, the native writer takes one destination and returns the byte count. The [V8 adapter](src/string_view.cc) and Node-API share the same Rust converters. The default writer gets the encoding ID and output offset from the first word of the slab. A fast callback takes both in one integer. On Node 20 and 22 it can borrow a flat one-byte string for single-byte encoding. On Node 24 and 26 the adapter registers each fixed-size slab once, checks its identity and detachment on each fast call and copies the text to the stack with [V8's string writers](https://github.com/nodejs/node/blob/v26.15.1/deps/v8/src/api/api.cc#L5361-L5381).

A short decode can write UTF-16 directly to stack storage. On Node 24 and 26 the adapter can also borrow a long two-byte string for the duration of the call. On ARM64 it can transfer a fresh large output allocation to Node.

On Apple Silicon with at least six available processors, sustained large conversions can use [helper threads](src/parallel.rs). A second large call within 500 microseconds can start one helper for encoding at least 12,288 UTF-16 units or up to three for decoding at least 48 KiB of UTF-8 or 24 KiB of double-byte input. This reduces latency at the cost of additional CPU time. The calling thread can finish unclaimed work if a helper is slow to start. Concurrent callers use the serial path if the pool is busy. All work on the input and output ends before the call returns.

The build includes the MIT-licensed registry, stream adapters, callback handling, browser implementation, types and mapping data from iconv-lite 1.1.0. Neither tarball requires the original package at runtime. Custom backends and callback-based encoders use the portable implementation. If an application changes a method on the active byte backend during a stream, the stream hands pending input to the portable implementation.

An application can edit a codec's mapping arrays through `getCodec()`, `_codecDataCache` or an encoder. After those arrays become accessible, the registry uses the mutable tables for that codec and its aliases. The GB18030 ranges and JIS mappings are shared across registries and entry points. A stream can switch to the portable implementation mid-character, including when an application inspects pending encoder state. Use `encodingExists()` to check support without obtaining a mutable codec.

### Input and output ownership

- Each call reads its input. The converter never caches previous strings, input buffers or converted results. For periodic data it verifies every byte or code unit and the character boundary before expanding one converted record. Stateful codecs also check the shift state.
- Each successful Node encode returns a fresh `Buffer`. Small outputs use disjoint, eight-byte-aligned regions of a 32 KiB slab. The first eight bytes are reserved. The runtime marks the slab as untransferable to other workers. A new slab replaces it when it fills up or a caller detaches it. Shared byte input is copied before Rust borrows it.
- Short UTF-8 writes track the current partial scalar. The default multibyte decoder can process a complete chunk without allocating a native stream. If a chunk ends mid-character, the stateful decoder consumes that chunk and handles subsequent writes through `end()`.
- Native one-shot decoding can retain up to 128 KiB of temporary UTF-16 storage per thread. On musl, encoding uses the same storage. A stream can reuse its own storage across writes. Only an idle decoder that has completed and reset can serve another stream.

## Verification

```sh
yarn test
yarn test:compat
yarn test:package
yarn test:fixtures
yarn lint
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

`yarn test:compat` compares output against the pinned reference over byte tables, Unicode code points, GB18030 pointers and randomized inputs. To repeat or expand a particular run, set `SEED` and `ITERATIONS`. The latter is per codec.

The [retention test](scripts/retained.mjs) uses 262,144 distinct short messages and 2,048 distinct long messages. It switches encodings between messages, overwrites the input after decoding and modifies half the returned buffers in each batch. It then checks all the retained results against the reference.

`yarn test:package` installs both local tarballs offline in temporary directories, runs ESM, CommonJS, Web, stream and worker-thread checks, and type-checks a consumer. Where a matching V8 adapter is present, it checks three configurations with the same inputs. These use the adapter, a custom Node-API library path, and the bundled Node-API library with the adapter removed. Pass additional Node executable paths to test several versions in one run.

`yarn test:fixtures` checks 178 workloads. These include the original 16 cases, 16 with changing records, 16 with shuffled characters, 16 with unique messages, 16 with varied JSON and streams, and 98 from the upstream Node benchmark. It also checks 6,144 independent Buffers and 1,028 inputs to the short writers.

`yarn bench:check` times all 64 original, changing, shuffled and single-pass cases. It runs all four suites and exits with a nonzero status if any speedup against 1.1.0 is 10× or less. See the [benchmark report](performance/README.md) for the individual commands and measurements.

Use `yarn bench:unique --check` to give each implementation a new input on every call. The check compares every retained output after timing. Use `yarn bench:allocations` to compare the cost of a fresh Buffer with writing into a fixed slot. With `--fast-api` enabled, the same benchmark times the Node-API, regular V8 and optimized V8 entry points to Rust. On Node 26, `yarn bench:allocations --heap` compares the V8 heap bytes allocated by each encoder with the cost of creating a fresh Buffer view.

Run `node performance/bridge.cjs` with a matching V8 adapter to compare full API calls with and without it. Run `node performance/cpu.cjs` to measure both elapsed time and total process CPU time on long messages. Both commands print JSON with per-round timings.

### Upstream tests

Use a checkout of [iconv-lite v1.1.0](https://github.com/pillarjs/iconv-lite/tree/v1.1.0) with its development dependencies installed. For the Web Platform Tests, run `node test/wpt/checkout.ts` in that checkout first. Use Node 24 for the full suite.

```sh
yarn test:upstream /path/to/iconv-lite --wpt
WPT_BACKEND=web yarn test:upstream /path/to/iconv-lite --wpt
yarn test:upstream /path/to/iconv-lite --browser
```

The runner copies test files into a temporary directory, installs the private tarball offline and maps the upstream source imports to compiled modules. The test assertions are unchanged. The optional `ICONV_TEST_MODULES` and `ICONV_WPT` environment variables select existing dependency and WPT directories. The browser suite needs Playwright and Chromium. Set `CHROME_BIN` to select an installed Chromium executable.

### Tested configurations

The private tarball passed conversion tests on macOS ARM64, macOS x64 under Rosetta, and Linux ARM64 and x64 with glibc and musl under QEMU. All six platforms ran Node.js 20, 22, 24 and 26. The Linux runs also checked the Node-API fallback in a separate process after removing the adapter. The x64 Windows build was compile-checked only and is outside this tarball. A separate build from a source-only copy passed the local tests and offline installation checks. On Node 20.0.0 and 22.0.0 the ESM entry passed the table checks and 20,800 randomized comparisons per version.

Node.js 21.7.3, 23.11.1 and 25.0.0 on macOS ARM64 used the Node-API path. Each passed the table and retention tests, 31,200 randomized comparisons and the installation checks for both packages. All 58 ARM64 Rust tests also passed under AddressSanitizer and in a separate ThreadSanitizer run with an instrumented Rust standard library. Separate instrumented builds passed the full table comparisons with and without the V8 adapter. Those addon builds used stack and heap checks, with Rust global-variable instrumentation disabled because it interfered with the macOS module initializers.

| Upstream test run                                           | Passed | Skipped | Failed |
| ----------------------------------------------------------- | -----: | ------: | -----: |
| Node 20.20.2, 22.24.0 and 24.24.0, each                     |  3,862 |      16 |      0 |
| Node 26.15.1, both the replacement and the original package |  3,860 |      16 |      2 |
| Chromium                                                    |  1,761 |       8 |      0 |

The upstream Web Platform Test runner reported zero failures on Node 24 for both the Node and Web backends. On macOS ARM64 the local tests passed on all four Node versions in the table. The Node 26 differential run matched the reference for 520,000 randomized cases across 104 codecs and another 2,560 long mixed inputs, including streaming and error handling (`SEED=238423 ITERATIONS=5000`). The Rust tests covered every Unicode scalar in the native UTF-8 decoder and all pairs of eight-byte classification masks in the mixed multibyte decoder. They also checked invalid and expanding Big5 pairs at every character position in runs separated by ASCII.

The two failures on Node 26.15.1 also occur in unmodified 1.1.0. For the hex input `'A'.repeat(127) + 'ŁAAAA'`, the Web backend uses `Uint8Array.fromHex` and returns 66 bytes. The lower-level Node backend uses `Buffer.from` and returns 63. The upstream suite compares the two results. The public Node `encode` function throws a `TypeError` at index 127. The replacement and the original agree on all three behaviors.

## License

[MIT](LICENSE). The distribution includes the [iconv-lite license](https://github.com/pillarjs/iconv-lite/blob/v1.1.0/LICENSE) in `dist/portable/LICENSE`. The [license file](LICENSE) also contains the V8 notice for the optional adapter.
