# Conversion benchmarks

On Apple M4 Max with Node.js v26.15.1 (macOS ARM64), the replacement beat [iconv-lite 1.1.0](https://github.com/pillarjs/iconv-lite/tree/v1.1.0) in **64 of 64 cases**. The 10× target applies to every combination of encoding, direction and input size. **17 cases exceeded 10×**, including 4 of the 16 original cases. [A second run](#repeat-measurements) confirmed 14 of those results. The build fell short of the target.

| Inputs           |       Short |         Long | Faster | Short >10× | Long >10× | Total >10× |
| ---------------- | ----------: | -----------: | -----: | ---------: | --------: | ---------: |
| Original         | 1.66×–3.85× | 1.06×–14.07× |  16/16 |        0/8 |       4/8 |       4/16 |
| Changing records | 1.87×–3.61× | 5.34×–22.86× |  16/16 |        0/8 |       3/8 |       3/16 |
| Shuffled         | 2.11×–3.68× | 1.06×–22.35× |  16/16 |        0/8 |       4/8 |       4/16 |
| Single pass      | 1.68×–4.48× | 6.81×–18.61× |  16/16 |        0/8 |       6/8 |       6/16 |

Speedups on short inputs spanned 1.66×–4.48×. **0 of 32 short cases** exceeded 10×. For each case above the threshold, the counts below show how many individual rounds also exceeded 10×.

- **Original** — GBK long encode (15/15 rounds), GBK long decode (15/15 rounds), Big5 long encode (15/15 rounds), Big5 long decode (15/15 rounds).
- **Changing records** — Windows-1251 long encode (15/15 rounds), Big5 long encode (15/15 rounds), Big5 long decode (13/15 rounds).
- **Shuffled** — GBK long encode (15/15 rounds), GBK long decode (15/15 rounds), Big5 long encode (15/15 rounds), Big5 long decode (15/15 rounds).
- **Single pass** — Windows-1251 long encode (9/9 rounds), GBK long decode (7/9 rounds), UTF-8 long encode (9/9 rounds), UTF-8 long decode (6/9 rounds), Big5 long encode (9/9 rounds), Big5 long decode (9/9 rounds).

## All four encodings

Each cell divides the reference median time by this build’s median time. The first three columns of ratios use 15 rounds. The single-pass column uses nine. A value above 1× is faster. The [driver](index.cjs) uses the unrounded ratio and a strict greater-than comparison. No average or best-case ratio contributes to the result.

| Encoding     | Operation | Input | Original | Changing records | Shuffled | Single pass |
| ------------ | --------- | ----- | -------: | ---------------: | -------: | ----------: |
| Windows-1251 | encode    | short |    2.17× |            2.03× |    2.11× |       1.68× |
| Windows-1251 | decode    | short |    3.67× |            3.25× |    3.50× |       3.33× |
| Windows-1251 | encode    | long  |    2.38× |           22.86× |    2.20× |      13.07× |
| Windows-1251 | decode    | long  |    1.06× |            8.04× |    1.06× |       6.81× |
| GBK          | encode    | short |    2.53× |            2.35× |    2.76× |       2.51× |
| GBK          | decode    | short |    3.85× |            3.41× |    3.68× |       3.85× |
| GBK          | encode    | long  |   12.02× |            8.21× |   13.23× |       9.87× |
| GBK          | decode    | long  |   12.81× |            8.63× |   16.11× |      10.47× |
| UTF-8        | encode    | short |    1.66× |            1.87× |    2.16× |       2.88× |
| UTF-8        | decode    | short |    3.62× |            2.94× |    3.43× |       4.48× |
| UTF-8        | encode    | long  |    2.68× |            5.34× |    3.85× |      15.45× |
| UTF-8        | decode    | long  |    4.38× |            6.47× |    9.44× |      10.14× |
| Big5         | encode    | short |    3.14× |            3.29× |    3.17× |       3.13× |
| Big5         | decode    | short |    3.27× |            3.61× |    3.11× |       4.06× |
| Big5         | encode    | long  |   14.07× |           11.26× |   14.48× |      14.81× |
| Big5         | decode    | long  |   12.24× |           10.90× |   22.35× |      18.61× |

- The [four **original strings**](samples.cjs) contain 32, 16, 48 and 48 UTF-16 code units respectively. The Windows-1251 sample is all ASCII. Each long sample repeats its short text 1,000 times.
- For **changing records**, the [generator](rotating.cjs) creates 256 short texts and 16 long texts per encoding. Each call advances to the next input. The texts use Cyrillic travel information, simplified Chinese order details, multilingual JSON with emoji and traditional Chinese HTML. They preserve the UTF-16 lengths of the original workloads. Encoded byte counts can change.
- The **shuffled** suite uses a deterministic Fisher–Yates shuffle to redistribute the original characters throughout each input. It preserves both character frequencies and encoded byte counts. It uses the same counts of short and long texts as the changing records.
- In the **single-pass** suite, each call receives a different message. The driver retains and compares all output after timing.

For the rotating and shuffled suites the driver verifies that all strings and byte sequences in a set are distinct and that the long inputs never repeat their first 32 code units or bytes. No conversion output is cached between calls. The periodic-data optimization requires a full match within the current input.

On ARM64, the GBK and Big5 encoders process mixed-width blocks and resume vector processing after unmapped characters or emoji. The decoders inspect the next block while converting ASCII and byte pairs. The ARM64 decoder widens ASCII groups directly, skipping any trail byte already consumed by the previous group. They check each mapping and return to the state machine for incomplete input. Windows-1251 handles runs of Cyrillic letters with exceptions such as Ё and ё. On Node 24 and 26 with the ARM64 adapter, a long UTF-8 encode can read the complete UTF-16 string directly, even when the message starts with a long ASCII header. The vector encoder resumes after malformed input. These decisions can affect throughput but never skip input validation.

For short messages, the encoder writes directly into a disjoint region of a 32 KiB slab. The native writer receives the string and the backing store. It takes the codec ID and offset in one integer. The regular writer reads this word from the slab. A V8 fast callback takes it as an argument. On Node 24 and 26 the adapter checks the registered slab and its backing pointer on every call. On Node 20 and 22 a short single-byte encode can borrow a flat Latin-1 string. The ARM64 Rust tables can map Latin-1 input directly. For very small inputs the JavaScript writer avoids a native call. It maps up to eight characters in a loop iteration. The two-byte tables store bytes in output order, so the writer can pack adjacent characters in one store. For the default multibyte encoders, the table handles ordinary substitutions. The short writer also handles NUL and unpaired surrogates. GB18030 ranges and supplementary Big5 characters go through the full encoder. The encoder returns a new Buffer view of the exact length.

## Single-pass messages

The [single-pass benchmark](unique.cjs) gives each implementation a new input on every timed call. The [generator](messages.cjs) combines a unique five-digit base-36 identifier with different characters from each encoding’s alphabet. It keeps the original lengths. Each long message has an independently generated body. Each implementation receives the same flat strings and byte sequences.

After a disjoint warmup, each round processes 65,536 short messages and 256 long messages per encoding. The nine timed rounds cover **2,359,296 short and 9,216 long messages**. The harness alternates which implementation goes first in each batch, reads every result, retains both sets of outputs and compares all bytes and strings after timing. Input generation, flattening, and comparisons are outside the timed loop. This exercise includes the memory cost of keeping results live. The check runs this suite after the three fixed-corpus suites, even if a previous suite misses the target.

This build exceeded 10× in 6 of 16 cases and was faster in 16. Times are medians in nanoseconds per message.

| Encoding     | Operation | Input |   1.1.0 ns | This build ns | vs 1.1.0 | Rounds >10× |
| ------------ | --------- | ----- | ---------: | ------------: | -------: | ----------: |
| Windows-1251 | encode    | short |     112.16 |         66.84 |    1.68× |         0/9 |
| Windows-1251 | decode    | short |     160.64 |         48.31 |    3.33× |         0/9 |
| Windows-1251 | encode    | long  |  39,072.43 |      2,990.40 |   13.07× |         9/9 |
| Windows-1251 | decode    | long  |  20,249.68 |      2,975.42 |    6.81× |         0/9 |
| GBK          | encode    | short |     144.03 |         57.28 |    2.51× |         0/9 |
| GBK          | decode    | short |     201.75 |         52.46 |    3.85× |         0/9 |
| GBK          | encode    | long  |  34,057.12 |      3,451.01 |    9.87× |         3/9 |
| GBK          | decode    | long  |  46,804.37 |      4,471.02 |   10.47× |         7/9 |
| UTF-8        | encode    | short |     269.23 |         93.34 |    2.88× |         0/9 |
| UTF-8        | decode    | short |     341.49 |         76.24 |    4.48× |         0/9 |
| UTF-8        | encode    | long  | 152,255.69 |      9,852.55 |   15.45× |         9/9 |
| UTF-8        | decode    | long  |  95,891.29 |      9,458.99 |   10.14× |         6/9 |
| Big5         | encode    | short |     239.47 |         76.43 |    3.13× |         0/9 |
| Big5         | decode    | short |     284.73 |         70.20 |    4.06× |         0/9 |
| Big5         | encode    | long  | 105,259.29 |      7,108.24 |   14.81× |         9/9 |
| Big5         | decode    | long  | 148,276.85 |      7,969.72 |   18.61× |         9/9 |

## Cost of returning a result

For short UTF-8 encoding, the reference took 92.37 ns. Beating it by more than 10× requires less than 9.24 ns per call. A fresh `Buffer.allocUnsafe` and a one-byte write took 27.90 ns. The faster [direct view](#short-buffer-allocations) took 19.43 ns in a separate run. Both controls know the output length and skip conversion.

The original long Windows-1251 decode converts 32,000 ASCII bytes to a string. Its 10× budget was 107.31 ns. Creating a string directly from the same bytes as Latin-1 took 818.23 ns.

These controls are diagnostics on this machine. They establish the cost of specific operations in this harness, without proving a universal lower bound. The public API must return real buffers that can be retained and modified independently.

| Encoding     | Operation | Input | 10× budget ns | This build ns | Copy only ns | Allocate ns |
| ------------ | --------- | ----- | ------------: | ------------: | -----------: | ----------: |
| Windows-1251 | encode    | short |          9.87 |         45.43 |        38.00 |       26.31 |
| Windows-1251 | decode    | short |         15.31 |         41.69 |        37.75 |           – |
| Windows-1251 | encode    | long  |        232.94 |        977.10 |       745.63 |      545.13 |
| Windows-1251 | decode    | long  |        107.31 |      1,011.77 |       818.23 |           – |
| GBK          | encode    | short |         12.99 |         51.35 |        40.34 |       28.17 |
| GBK          | decode    | short |         17.06 |         44.35 |        40.66 |           – |
| GBK          | encode    | long  |      2,131.59 |      1,773.38 |       682.96 |      532.07 |
| GBK          | decode    | long  |      2,091.50 |      1,632.08 |       754.10 |           – |
| UTF-8        | encode    | short |          9.24 |         55.76 |        40.38 |       27.90 |
| UTF-8        | decode    | short |         19.81 |         54.64 |        42.88 |           – |
| UTF-8        | encode    | long  |      1,162.72 |      4,342.96 |     1,278.13 |    1,106.46 |
| UTF-8        | decode    | long  |      2,022.98 |      4,618.91 |     1,948.04 |           – |
| Big5         | encode    | short |         17.17 |         54.67 |        41.81 |       28.22 |
| Big5         | decode    | short |         17.62 |         53.92 |        42.17 |           – |
| Big5         | encode    | long  |      5,516.93 |      3,920.74 |     1,086.85 |      955.42 |
| Big5         | decode    | long  |      4,955.46 |      4,048.61 |     1,895.71 |           – |

The copy control starts with the correct output already available. For encoding it copies the bytes into a new Buffer. For decoding it creates a string from Latin-1 or UTF-16LE bytes. The allocation control calls `Buffer.allocUnsafe` for the output length and initializes only the observed byte. It runs only for encoding. Both diagnostics use the same timing loop and are excluded from speedups.

### Short Buffer allocations

The [allocation benchmark](allocations.cjs) gives each allocator the final length in advance. Each call returns a fresh Buffer and initializes the observed byte. The two pooled paths use a 32 KiB backing store with eight-byte alignment and reserve the first eight bytes. One calls `subarray`. The other uses the typed array constructor exposed by `Buffer[Symbol.species]` when it creates genuine Buffers. The production code falls back to `subarray` when that constructor is unavailable. The benchmark also retains and checks 6,144 independent views before timing.

| Encoding     | Bytes | 10× budget ns | allocUnsafe ns | subarray ns | Direct view ns |
| ------------ | ----: | ------------: | -------------: | ----------: | -------------: |
| Windows-1251 |    32 |          9.87 |          26.80 |       26.86 |          19.34 |
| GBK          |    28 |         12.99 |          26.46 |       26.36 |          18.81 |
| UTF-8        |    72 |          9.24 |          26.51 |       26.98 |          19.43 |
| Big5         |    60 |         17.17 |          26.67 |       26.83 |          19.36 |

The direct view took 71.1% to 73.3% of the time measured for `Buffer.allocUnsafe`. Constructing that view and writing a byte exceeded the 10× time budget in 4 of 4 short encodes. For context, a call to the native feature query `hasUtf8Decoder()` took 10.79 ns with no text or output Buffer. These numbers come from a separate 15-round run. The complete conversions above include allocation and all dispatch work.

### V8 heap allocation per short encode

The public API allocated 26.8% to 71.5% fewer V8 heap bytes per call than 1.1.0. In all 12 cases, its median was within 3.1% of the cost of creating a fresh Buffer view and writing one byte. The view control receives the output length in advance.

| Encoding     | Inputs   | View only B | 1.1.0 B | This build B |
| ------------ | -------- | ----------: | ------: | -----------: |
| Windows-1251 | original |      109.69 |  191.62 |       109.18 |
| Windows-1251 | rotating |      110.54 |  192.95 |       110.02 |
| Windows-1251 | shuffled |      107.19 |  188.30 |       107.08 |
| GBK          | original |      105.65 |  370.19 |       106.08 |
| GBK          | rotating |      105.07 |  370.08 |       105.61 |
| GBK          | shuffled |      105.34 |  370.53 |       105.55 |
| UTF-8        | original |      110.01 |  146.64 |       106.67 |
| UTF-8        | rotating |      109.03 |  149.75 |       109.56 |
| UTF-8        | shuffled |      108.10 |  148.86 |       107.75 |
| Big5         | original |      106.93 |  373.04 |       107.08 |
| Big5         | rotating |      106.32 |  370.41 |       106.26 |
| Big5         | shuffled |      105.60 |  369.59 |       106.20 |

The [heap check](allocations.cjs) samples the [V8 allocation counter](https://nodejs.org/api/v8.html#v8getheapstatistics) before and after 131,072 calls. It divides the difference by the number of calls and takes the median of nine rounds. This includes V8 allocations by the harness and runtime. External backing memory, Rust allocations and retained memory require separate measurements. Small differences from the view control can vary by run.

### Short calls into Rust

| Encoding     | Inputs   | Node-API ns | Regular V8 ns | Fast V8 ns | Fast V8 + Buffer ns | Public API ns |
| ------------ | -------- | ----------: | ------------: | ---------: | ------------------: | ------------: |
| Windows-1251 | original |       36.26 |         21.74 |      17.05 |               37.47 |         40.95 |
| Windows-1251 | rotating |       28.52 |         24.57 |      21.19 |               40.30 |         43.66 |
| GBK          | original |       28.80 |         24.11 |      20.63 |               40.11 |         43.95 |
| GBK          | rotating |       28.82 |         24.11 |      20.59 |               40.20 |         43.66 |
| UTF-8        | original |       29.44 |         25.44 |      22.31 |               42.56 |         47.85 |
| UTF-8        | rotating |       36.45 |         32.38 |      29.19 |               47.93 |         54.13 |
| Big5         | original |       32.08 |         27.32 |      23.97 |               44.13 |         48.01 |
| Big5         | rotating |       32.91 |         28.26 |      24.68 |               43.67 |         48.36 |

The first three timing columns use the same Rust writer and fixed destination. They include the call, conversion and a read of one output byte. The regular V8 callback reads the control word from the slab, as does Node-API. The fast V8 entry point takes that word as an argument. This path took 78.4% to 90.1% of the regular V8 time and 47.0% to 80.1% of the Node-API time. These diagnostics omit the fresh Buffer required by the public API.

The fourth timing includes the fast adapter and a new Buffer in a disjoint slot. The last column uses the public API and includes dispatch. For very small inputs the public API can run entirely in JavaScript. The controls check 1,028 writer inputs and verify that mutating returned buffers leaves the others unchanged.

### Public short calls with and without the adapter

The [adapter comparison](bridge.cjs) uses identical JavaScript and the same loaded Rust library in one process. A second copy of the JavaScript package omits the V8 adapter. Each ratio divides the public API time with the Node-API fallback by the public API time with the adapter available. Values above 1× favor the adapter. Both paths may choose the same JavaScript code for small inputs. Neither timing uses a fixed output slot.

| Encoding     | Operation | Corpus   | Node 20 | Node 22 | Node 24 | Node 26 |
| ------------ | --------- | -------- | ------: | ------: | ------: | ------: |
| Windows-1251 | encode    | Original |   1.82× |   1.05× |   1.12× |   1.18× |
| Windows-1251 | encode    | Changing |   1.20× |   1.13× |   1.27× |   1.23× |
| Windows-1251 | encode    | Shuffled |   1.74× |   1.01× |   1.12× |   1.12× |
| Windows-1251 | decode    | Original |   0.91× |   0.90× |   1.01× |   0.98× |
| Windows-1251 | decode    | Changing |   1.02× |   1.00× |   1.00× |   1.01× |
| Windows-1251 | decode    | Shuffled |   1.02× |   0.99× |   1.00× |   1.02× |
| GBK          | encode    | Original |   1.01× |   1.05× |   1.15× |   1.09× |
| GBK          | encode    | Changing |   1.03× |   1.05× |   1.13× |   1.10× |
| GBK          | encode    | Shuffled |   1.03× |   1.06× |   1.11× |   1.09× |
| GBK          | decode    | Original |   1.01× |   0.99× |   1.01× |   0.98× |
| GBK          | decode    | Changing |   1.02× |   0.99× |   0.98× |   0.97× |
| GBK          | decode    | Shuffled |   1.02× |   0.99× |   1.03× |   0.99× |
| UTF-8        | encode    | Original |   1.12× |   1.11× |   1.14× |   1.12× |
| UTF-8        | encode    | Changing |   1.10× |   1.09× |   1.13× |   1.12× |
| UTF-8        | encode    | Shuffled |   1.11× |   1.11× |   1.15× |   1.08× |
| UTF-8        | decode    | Original |   1.06× |   1.10× |   1.06× |   1.07× |
| UTF-8        | decode    | Changing |   1.07× |   1.06× |   1.03× |   1.05× |
| UTF-8        | decode    | Shuffled |   1.08× |   1.07× |   1.02× |   1.06× |
| Big5         | encode    | Original |   1.19× |   1.18× |   1.31× |   1.21× |
| Big5         | encode    | Changing |   1.19× |   1.18× |   1.34× |   1.25× |
| Big5         | encode    | Shuffled |   1.17× |   1.16× |   1.30× |   1.23× |
| Big5         | decode    | Original |   1.27× |   1.12× |   1.14× |   1.09× |
| Big5         | decode    | Changing |   1.26× |   1.14× |   1.12× |   1.09× |
| Big5         | decode    | Shuffled |   1.24× |   1.15× |   1.13× |   1.06× |

The adapter configuration had the lower short-input median in 23, 18, 22 and 20 of 24 cases on Node 20, 22, 24 and 26 respectively. These numbers include any differences in dispatch as well as conversion. Small changes near 1× can vary between runs.

### Public long calls with and without the adapter

On Node 24 and 26 the adapter can also borrow a two-byte string during encoding. For large outputs on ARM64 it can transfer a newly allocated buffer directly to Node. Long decodes serve as a control, since they do not use the adapter.

| Encoding     | Operation | Corpus   | Node 24 | Node 26 |
| ------------ | --------- | -------- | ------: | ------: |
| Windows-1251 | encode    | Original |   0.99× |   0.99× |
| Windows-1251 | encode    | Changing |   1.81× |   2.13× |
| Windows-1251 | encode    | Shuffled |   1.03× |   1.00× |
| Windows-1251 | decode    | Original |   1.01× |   1.00× |
| Windows-1251 | decode    | Changing |   1.01× |   1.00× |
| Windows-1251 | decode    | Shuffled |   1.01× |   1.00× |
| GBK          | encode    | Original |   0.97× |   0.99× |
| GBK          | encode    | Changing |   1.42× |   1.50× |
| GBK          | encode    | Shuffled |   1.40× |   1.50× |
| GBK          | decode    | Original |   1.01× |   1.00× |
| GBK          | decode    | Changing |   0.96× |   1.02× |
| GBK          | decode    | Shuffled |   1.00× |   0.99× |
| UTF-8        | encode    | Original |   1.01× |   0.99× |
| UTF-8        | encode    | Changing |   2.27× |   2.19× |
| UTF-8        | encode    | Shuffled |   1.98× |   2.18× |
| UTF-8        | decode    | Original |   1.00× |   1.00× |
| UTF-8        | decode    | Changing |   1.00× |   1.00× |
| UTF-8        | decode    | Shuffled |   1.01× |   0.99× |
| Big5         | encode    | Original |   1.00× |   1.00× |
| Big5         | encode    | Changing |   1.86× |   1.92× |
| Big5         | encode    | Shuffled |   1.83× |   1.87× |
| Big5         | decode    | Original |   1.00× |   1.00× |
| Big5         | decode    | Changing |   1.00× |   1.00× |
| Big5         | decode    | Shuffled |   1.00× |   1.00× |

Both comparisons use the same number of calls on each path. Each test runs nine rounds, alternating order and targeting 75 ms per round for the faster path. The driver checks inputs against 1.1.0 and compares output checksums for every timed pair. The adapter comparisons are independent of the 10× goal.

## Change from the preceding build

This is a separate experiment with the preceding local napi-rs build saved before this optimization pass (wrapper SHA-256 prefix `e29d4443ffb2`). Each value divides its median time by the new build’s median time. Values below 1× indicate a regression relative to that snapshot. The first three columns used nine rounds of 75 ms. The last column used the same single-pass driver with nine rounds and identical message counts, substituting the preceding build for the reference. In every comparison both builds ran in the same process with the same input order. The speed target above always uses iconv-lite 1.1.0.

| Encoding     | Operation | Input | Original | Changing records | Shuffled | Single pass |
| ------------ | --------- | ----- | -------: | ---------------: | -------: | ----------: |
| Windows-1251 | encode    | short |    1.16× |            1.25× |    1.16× |       1.25× |
| Windows-1251 | decode    | short |    1.06× |            1.16× |    1.05× |       1.44× |
| Windows-1251 | encode    | long  |    0.99× |            2.18× |    1.02× |       1.89× |
| Windows-1251 | decode    | long  |    1.00× |            0.99× |    1.00× |       1.21× |
| GBK          | encode    | short |    1.04× |            1.05× |    1.04× |       1.01× |
| GBK          | decode    | short |    1.37× |            1.27× |    1.30× |       1.36× |
| GBK          | encode    | long  |    0.99× |            1.62× |    1.60× |       1.30× |
| GBK          | decode    | long  |    1.01× |            1.46× |    1.60× |       1.01× |
| UTF-8        | encode    | short |    1.30× |            1.22× |    1.28× |       1.10× |
| UTF-8        | decode    | short |    1.19× |            1.17× |    1.21× |       1.20× |
| UTF-8        | encode    | long  |    1.01× |            2.32× |    2.22× |       1.56× |
| UTF-8        | decode    | long  |    1.02× |            2.02× |    1.68× |       1.98× |
| Big5         | encode    | short |    1.40× |            1.42× |    1.36× |       1.28× |
| Big5         | decode    | short |    1.30× |            1.31× |    1.27× |       1.32× |
| Big5         | encode    | long  |    1.01× |            1.94× |    2.01× |       1.61× |
| Big5         | decode    | long  |    1.00× |            1.94× |    1.89× |       1.73× |

The new build was faster in 14 original, 15 changing and 15 shuffled cases out of 16 in each group. Among the rotating and shuffled suites, 16 of 16 short cases and 14 of 16 long cases improved. Across those three suites the largest gain was changing records UTF-8 encode long at 2.32×. The lowest ratio was original GBK encode long at 0.99×. Ratios near 1× are sensitive to run-to-run variation.

With a new message on every call, 8 of 8 short cases and 8 of 8 long cases improved. The ratios for long messages spanned 1.01×–1.98×. The largest change was in UTF-8 decoding, from 17.76 µs to 8.98 µs per call. This comparison and the single-pass results against 1.1.0 use the same inputs in separate runs.

## CPU cost of large messages

The Apple Silicon build can process sustained, large UTF-8 and double-byte conversions on multiple cores. A caller can use one helper to encode a long two-byte string and up to three to decode bytes. A single request starts on the serial path. A second large conversion within 500 µs can use the helpers when available. Calls remain synchronous and finish all writes before returning.

| Encoding     | Direction | 1.1.0 wall µs | 1.1.0 CPU µs | Prior wall µs | Prior CPU µs | This wall µs | This CPU µs |
| ------------ | --------- | ------------: | -----------: | ------------: | -----------: | -----------: | ----------: |
| Windows-1251 | encode    |         46.50 |        48.92 |          5.84 |         8.27 |         3.19 |        5.51 |
| Windows-1251 | decode    |         19.13 |        19.87 |          3.72 |         3.74 |         3.09 |        3.11 |
| GBK          | encode    |         37.61 |        43.81 |          4.67 |         7.05 |         3.47 |        8.13 |
| GBK          | decode    |         50.04 |        52.79 |          4.61 |         4.66 |         4.03 |       14.56 |
| UTF-8        | encode    |        153.06 |       159.17 |         15.95 |        22.05 |         8.82 |       21.15 |
| UTF-8        | decode    |         93.26 |        93.38 |         17.19 |        17.33 |         7.43 |       28.51 |
| Big5         | encode    |        110.74 |       126.63 |         11.39 |        16.19 |         7.57 |       19.45 |
| Big5         | decode    |        154.73 |       173.39 |         13.60 |        13.71 |         7.98 |       30.61 |

These are medians of nine rounds. Each round processes 256 different multilingual messages eight times, using the same generator and lengths as the single-pass suite. The [CPU benchmark](cpu.cjs) rotates the order of all three implementations. The prior build is the same snapshot as above. Wall time measures caller latency. CPU time sums user and system time across the process, including helpers and garbage collection. Lower latency can come with higher CPU use. These diagnostics do not contribute to the 10× counts. The results archive includes `cpu.cjs` and the individual timings in `cpu.json`.

## Timings on Node 26

Times are median nanoseconds per call across 15 rounds of approximately 100 ms per implementation. The rounds column counts individual rounds above 10× against 1.1.0. The last column compares with 0.7.0, the earlier baseline in this package. Against that version, 6 of the 16 original cases exceeded 10×.

### Original

| Encoding     | Operation | Input |  1.1.0 ns | This build ns | vs 1.1.0 | Rounds >10× | vs 0.7.0 |
| ------------ | --------- | ----- | --------: | ------------: | -------: | ----------: | -------: |
| Windows-1251 | encode    | short |     98.68 |         45.43 |    2.17× |        0/15 |    2.86× |
| Windows-1251 | decode    | short |    153.13 |         41.69 |    3.67× |        0/15 |    6.07× |
| Windows-1251 | encode    | long  |  2,329.40 |        977.10 |    2.38× |        0/15 |   52.65× |
| Windows-1251 | decode    | long  |  1,073.12 |      1,011.77 |    1.06× |        0/15 |   45.70× |
| GBK          | encode    | short |    129.86 |         51.35 |    2.53× |        0/15 |    4.51× |
| GBK          | decode    | short |    170.55 |         44.35 |    3.85× |        0/15 |    7.65× |
| GBK          | encode    | long  | 21,315.94 |      1,773.38 |   12.02× |       15/15 |   37.00× |
| GBK          | decode    | long  | 20,915.04 |      1,632.08 |   12.81× |       15/15 |   40.67× |
| UTF-8        | encode    | short |     92.37 |         55.76 |    1.66× |        0/15 |    1.99× |
| UTF-8        | decode    | short |    198.08 |         54.64 |    3.62× |        0/15 |    4.47× |
| UTF-8        | encode    | long  | 11,627.18 |      4,342.96 |    2.68× |        0/15 |    2.70× |
| UTF-8        | decode    | long  | 20,229.84 |      4,618.91 |    4.38× |        0/15 |    4.39× |
| Big5         | encode    | short |    171.73 |         54.67 |    3.14× |        0/15 |    6.49× |
| Big5         | decode    | short |    176.21 |         53.92 |    3.27× |        0/15 |    8.29× |
| Big5         | encode    | long  | 55,169.27 |      3,920.74 |   14.07× |       15/15 |   49.14× |
| Big5         | decode    | long  | 49,554.63 |      4,048.61 |   12.24× |       15/15 |   35.29× |

### Changing records

| Encoding     | Operation | Input |  1.1.0 ns | This build ns | vs 1.1.0 | Rounds >10× | vs 0.7.0 |
| ------------ | --------- | ----- | --------: | ------------: | -------: | ----------: | -------: |
| Windows-1251 | encode    | short |    100.31 |         49.38 |    2.03× |        0/15 |    2.61× |
| Windows-1251 | decode    | short |    148.71 |         45.79 |    3.25× |        0/15 |    5.45× |
| Windows-1251 | encode    | long  | 40,360.17 |      1,765.65 |   22.86× |       15/15 |   19.25× |
| Windows-1251 | decode    | long  | 17,662.26 |      2,196.47 |    8.04× |        0/15 |   14.68× |
| GBK          | encode    | short |    117.79 |         50.03 |    2.35× |        0/15 |    3.92× |
| GBK          | decode    | short |    166.77 |         48.94 |    3.41× |        0/15 |    6.51× |
| GBK          | encode    | long  | 20,030.54 |      2,438.81 |    8.21× |        0/15 |   24.29× |
| GBK          | decode    | long  | 22,949.90 |      2,659.68 |    8.63× |        0/15 |   22.06× |
| UTF-8        | encode    | short |    111.50 |         59.59 |    1.87× |        0/15 |    2.20× |
| UTF-8        | decode    | short |    204.26 |         69.47 |    2.94× |        0/15 |    3.50× |
| UTF-8        | encode    | long  | 28,368.79 |      5,315.90 |    5.34× |        0/15 |    5.26× |
| UTF-8        | decode    | long  | 32,417.87 |      5,012.40 |    6.47× |        0/15 |    6.53× |
| Big5         | encode    | short |    177.39 |         53.90 |    3.29× |        0/15 |    6.10× |
| Big5         | decode    | short |    198.14 |         54.87 |    3.61× |        0/15 |    7.54× |
| Big5         | encode    | long  | 53,913.83 |      4,790.04 |   11.26× |       15/15 |   34.30× |
| Big5         | decode    | long  | 52,241.07 |      4,794.52 |   10.90× |       13/15 |   26.88× |

### Shuffled

| Encoding     | Operation | Input |   1.1.0 ns | This build ns | vs 1.1.0 | Rounds >10× | vs 0.7.0 |
| ------------ | --------- | ----- | ---------: | ------------: | -------: | ----------: | -------: |
| Windows-1251 | encode    | short |      98.51 |         46.62 |    2.11× |        0/15 |    2.73× |
| Windows-1251 | decode    | short |     141.55 |         40.45 |    3.50× |        0/15 |    5.78× |
| Windows-1251 | encode    | long  |   2,194.52 |        997.54 |    2.20× |        0/15 |   33.37× |
| Windows-1251 | decode    | long  |   1,040.96 |        986.09 |    1.06× |        0/15 |   40.63× |
| GBK          | encode    | short |     136.89 |         49.68 |    2.76× |        0/15 |    4.39× |
| GBK          | decode    | short |     185.54 |         50.45 |    3.68× |        0/15 |    7.02× |
| GBK          | encode    | long  |  30,574.19 |      2,311.83 |   13.23× |       15/15 |   43.20× |
| GBK          | decode    | long  |  40,907.99 |      2,539.29 |   16.11× |       15/15 |   38.65× |
| UTF-8        | encode    | short |     119.63 |         55.35 |    2.16× |        0/15 |    2.46× |
| UTF-8        | decode    | short |     238.07 |         69.31 |    3.43× |        0/15 |    3.93× |
| UTF-8        | encode    | long  |  18,577.98 |      4,831.19 |    3.85× |        0/15 |    3.82× |
| UTF-8        | decode    | long  |  46,027.45 |      4,873.92 |    9.44× |        0/15 |    9.43× |
| Big5         | encode    | short |     188.00 |         59.25 |    3.17× |        0/15 |    6.62× |
| Big5         | decode    | short |     217.34 |         69.79 |    3.11× |        0/15 |    6.58× |
| Big5         | encode    | long  |  75,442.42 |      5,210.64 |   14.48× |       15/15 |   48.92× |
| Big5         | decode    | long  | 114,136.72 |      5,107.74 |   22.35× |       15/15 |   43.68× |

## Varied JSON and streaming

A separate deterministic generator creates 700 JSON records per encoding. The stream cases use `getEncoder` or `getDecoder`, chunks of up to 4,096 UTF-16 code units or bytes, and include finalization and output assembly. Each time is the median for the entire input over nine rounds of approximately 100 ms. 5 of the 16 medians exceeded 10×.

| Encoding     | Operation | Input  |  1.1.0 ns | This build ns | vs 1.1.0 | Rounds >10× | vs 0.7.0 |
| ------------ | --------- | ------ | --------: | ------------: | -------: | ----------: | -------: |
| Windows-1251 | encode    | varied | 62,147.45 |      2,269.91 |   27.38× |         9/9 |   23.45× |
| Windows-1251 | decode    | varied | 26,604.87 |      3,914.32 |    6.80× |         0/9 |   12.17× |
| Windows-1251 | encode    | stream | 66,334.47 |      6,815.21 |    9.73× |         1/9 |   12.18× |
| Windows-1251 | decode    | stream | 30,163.58 |      8,535.51 |    3.53× |         0/9 |    6.39× |
| GBK          | encode    | varied | 46,001.17 |      3,087.78 |   14.90× |         9/9 |   44.40× |
| GBK          | decode    | varied | 50,708.03 |      3,483.88 |   14.56× |         9/9 |   34.92× |
| GBK          | encode    | stream | 56,816.00 |      9,269.98 |    6.13× |         0/9 |   18.22× |
| GBK          | decode    | stream | 51,117.58 |     10,684.26 |    4.78× |         0/9 |   12.09× |
| UTF-8        | encode    | varied | 15,691.51 |      3,808.41 |    4.12× |         0/9 |    4.14× |
| UTF-8        | decode    | varied | 18,368.54 |      6,827.25 |    2.69× |         0/9 |    2.72× |
| UTF-8        | encode    | stream | 14,823.07 |     11,632.70 |    1.27× |         0/9 |    1.28× |
| UTF-8        | decode    | stream | 24,197.22 |     12,044.46 |    2.01× |         0/9 |    1.93× |
| Big5         | encode    | varied | 48,112.48 |      2,980.03 |   16.14× |         9/9 |   44.35× |
| Big5         | decode    | varied | 41,764.01 |      3,266.44 |   12.79× |         9/9 |   31.63× |
| Big5         | encode    | stream | 55,018.61 |      8,205.96 |    6.70× |         0/9 |   19.64× |
| Big5         | decode    | stream | 47,128.12 |     10,574.83 |    4.46× |         0/9 |   11.52× |

Every median in this group was faster than the reference.

The [98 additional workloads from iconv-lite](upstream.md) cover more encodings, invalid input and single-byte writes. 12 exceeded 10× and 98 were faster than the reference.

## Node 20 and 22 on macOS

Each runtime ran nine rounds of 75 ms on the M4 Max. On Node.js v20.20.2, this build exceeded 10× in 12 of 48 cases and was faster than 1.1.0 in 48. On Node.js v22.24.0, it exceeded 10× in 12 of 48 cases and was faster in 48.

| Encoding     | Operation | Input | 20 original | 22 original | 20 changing | 22 changing | 20 shuffled | 22 shuffled |
| ------------ | --------- | ----- | ----------: | ----------: | ----------: | ----------: | ----------: | ----------: |
| Windows-1251 | encode    | short |       2.56× |       2.33× |       1.89× |       1.70× |       2.67× |       2.30× |
| Windows-1251 | decode    | short |       5.31× |       3.11× |       4.99× |       2.89× |       5.12× |       3.07× |
| Windows-1251 | encode    | long  |       1.93× |       2.36× |       7.59× |       5.99× |       1.90× |       1.96× |
| Windows-1251 | decode    | long  |       1.16× |       1.13× |      24.95× |      11.35× |       1.07× |       1.06× |
| GBK          | encode    | short |       2.61× |       2.35× |       2.76× |       2.30× |       3.19× |       2.51× |
| GBK          | decode    | short |       3.74× |       3.30× |       3.68× |       3.13× |       3.73× |       3.40× |
| GBK          | encode    | long  |      13.92× |      11.74× |       6.14× |       5.13× |       7.50× |       7.01× |
| GBK          | decode    | long  |      20.77× |      14.10× |      11.84× |       7.62× |      18.96× |      15.53× |
| UTF-8        | encode    | short |       1.75× |       1.79× |       1.86× |       1.88× |       2.00× |       2.01× |
| UTF-8        | decode    | short |       7.18× |       5.55× |       5.81× |       4.50× |       5.71× |       4.34× |
| UTF-8        | encode    | long  |       9.76× |      10.80× |       4.23× |       4.83× |       8.46× |      10.33× |
| UTF-8        | decode    | long  |      12.83× |      12.49× |      10.09× |       9.91× |      22.24× |      22.35× |
| Big5         | encode    | short |       3.31× |       2.94× |       3.35× |       3.13× |       3.23× |       3.01× |
| Big5         | decode    | short |       4.47× |       3.37× |       4.72× |       3.65× |       4.07× |       3.44× |
| Big5         | encode    | long  |      13.79× |      14.05× |       6.30× |       5.26× |       8.64× |       6.73× |
| Big5         | decode    | long  |      22.72× |      14.05× |      16.09× |      10.63× |      29.21× |      23.63× |

## Repeat on Node 22

In the first run, the host's one-minute load averages at the start of the three suites were 3.7, 3.2, 3.7. For the shuffled ASCII input, the Windows-1251 decoder took 1,168.79 ns against 1,235.14 ns in 1.1.0 (1.06×). A second run used the same binary, inputs and timing settings for all 48 cases. The load averages were 10.7, 10.5, 10.2 for this run. The same decode took 1,318.78 ns against 1,388.99 ns (1.05×). The repeat had 48 faster cases and 10 above 10×. Both runs are retained.

| Encoding     | Operation | Input | Original | Changing | Shuffled |
| ------------ | --------- | ----- | -------: | -------: | -------: |
| Windows-1251 | encode    | short |    2.33× |    1.73× |    2.34× |
| Windows-1251 | decode    | short |    3.18× |    3.02× |    3.07× |
| Windows-1251 | encode    | long  |    2.26× |    7.06× |    1.96× |
| Windows-1251 | decode    | long  |    1.14× |   11.13× |    1.05× |
| GBK          | encode    | short |    2.33× |    2.34× |    2.64× |
| GBK          | decode    | short |    3.33× |    3.02× |    3.49× |
| GBK          | encode    | long  |   10.87× |    5.01× |    8.13× |
| GBK          | decode    | long  |   15.34× |    6.41× |   10.06× |
| UTF-8        | encode    | short |    1.79× |    1.71× |    2.05× |
| UTF-8        | decode    | short |    5.70× |    4.58× |    4.86× |
| UTF-8        | encode    | long  |   10.03× |    4.05× |    8.21× |
| UTF-8        | decode    | long  |   12.04× |    2.98× |    6.77× |
| Big5         | encode    | short |    2.95× |    3.16× |    3.36× |
| Big5         | decode    | short |    3.50× |    3.58× |    3.54× |
| Big5         | encode    | long  |   13.79× |    5.26× |    7.21× |
| Big5         | decode    | long  |   14.94× |   10.54× |   21.58× |

### Windows-1251 ASCII controls on Node 22

Each call receives 32,000 ASCII bytes. The first pair of rows times the two public decoders. The middle rows isolate alternatives on ASCII input. A full implementation would still have to handle non-ASCII. The last row measures the cost of creating a string from known Latin-1 bytes. Medians use 15 rounds of 70 ms. The results archive includes `ascii-compare.cjs` to repeat this test with the project root as its argument.

| Operation                                 | Shuffled ns | Original ns | Repeat shuffled ns | Repeat original ns |
| ----------------------------------------- | ----------: | ----------: | -----------------: | -----------------: |
| iconv-lite 1.1.0                          |    1,347.78 |    1,212.84 |           1,310.96 |           1,178.52 |
| This build                                |    1,253.99 |    1,048.60 |           1,245.51 |           1,034.94 |
| Rust Windows-1251 reader                  |    1,263.31 |    1,038.65 |           1,218.23 |           1,021.79 |
| isAscii and Latin-1                       |    1,269.42 |    1,138.01 |           1,243.88 |           1,124.69 |
| isAscii and latin1Slice                   |    1,302.36 |    1,140.22 |           1,243.24 |           1,097.91 |
| isAscii and UTF-8                         |    2,524.72 |    2,334.63 |           2,441.34 |           2,261.01 |
| isAscii and TextDecoder                   |    2,486.78 |    2,333.88 |           2,441.14 |           2,251.24 |
| UTF-8, length and replacement check       |    2,085.32 |    2,035.67 |           2,046.40 |           2,008.04 |
| TextDecoder, length and replacement check |    2,085.67 |    2,040.79 |           2,050.30 |           1,979.21 |
| Latin-1 copy without validation           |      867.54 |      837.44 |             852.25 |             810.32 |

The two focused measurements on shuffled ASCII gave 1.07× and 1.05×. Their initial one-minute load averages were 13.8 and 12.8. In the second measurement, the CPU counters in `os.cpus()` showed an average of 31.2% idle time during the shuffled test and 32.4% during the original. Treat measurements close to parity as sensitive to machine load.

## Node 24 on macOS and Linux

Each column compares both implementations within one environment running Node.js v24.24.0 for nine rounds of 75 ms. The Linux ARM64 guests used two virtual CPUs, 1.5 GiB of RAM and QEMU with hardware virtualization on the same Mac. Each guest used the private tarball. Only package imports changed in the benchmark driver. Virtualization, runtime versions and CPU scheduling affect results.

Across all 48 cases, 15 cleared 10× on macOS, 7 on Linux with glibc and 6 on Linux with musl.

| Encoding     | Operation | Input | Mac original | glibc original | musl original | Mac changing | glibc changing | musl changing | Mac shuffled | glibc shuffled | musl shuffled |
| ------------ | --------- | ----- | -----------: | -------------: | ------------: | -----------: | -------------: | ------------: | -----------: | -------------: | ------------: |
| Windows-1251 | encode    | short |        2.40× |          2.01× |         1.65× |        2.09× |          1.73× |         1.62× |        2.26× |          1.87× |         1.87× |
| Windows-1251 | decode    | short |        3.07× |          2.60× |         2.62× |        2.87× |          2.40× |         2.10× |        3.11× |          3.03× |         2.56× |
| Windows-1251 | encode    | long  |        4.58× |          1.89× |         1.76× |       13.96× |          8.14× |         4.99× |        4.19× |          1.90× |         1.59× |
| Windows-1251 | decode    | long  |        1.10× |          1.04× |         1.05× |       11.80× |         10.78× |        17.91× |        1.06× |          1.05× |         1.05× |
| GBK          | encode    | short |        2.57× |          2.08× |         2.06× |        2.57× |          2.02× |         2.38× |        2.94× |          2.23× |         2.32× |
| GBK          | decode    | short |        3.61× |          2.68× |         4.10× |        3.35× |          3.58× |         2.84× |        3.57× |          4.01× |         3.87× |
| GBK          | encode    | long  |       10.24× |          6.07× |         3.86× |        8.78× |          4.26× |         4.24× |       12.88× |          6.64× |         5.99× |
| GBK          | decode    | long  |       17.01× |         14.21× |        22.97× |        7.84× |          5.45× |         7.96× |       15.41× |          9.37× |        14.09× |
| UTF-8        | encode    | short |        2.66× |          2.31× |         1.70× |        2.63× |          2.39× |         1.97× |        2.91× |          2.48× |         1.88× |
| UTF-8        | decode    | short |        3.34× |          2.85× |         2.95× |        2.87× |          2.86× |         2.83× |        3.01× |          2.98× |         2.84× |
| UTF-8        | encode    | long  |       18.27× |         12.98× |         4.22× |       16.85× |         12.28× |         3.07× |       26.93× |         24.33× |         5.93× |
| UTF-8        | decode    | long  |        5.43× |          5.09× |        11.18× |        6.47× |          3.47× |         4.42× |        9.50× |          5.22× |         3.53× |
| Big5         | encode    | short |        3.14× |          2.66× |         2.49× |        3.42× |          2.84× |         2.53× |        3.34× |          2.82× |         2.54× |
| Big5         | decode    | short |        3.45× |          2.38× |         2.55× |        3.57× |          2.85× |         2.76× |        3.26× |          2.68× |         2.59× |
| Big5         | encode    | long  |       13.41× |          7.80× |         4.27× |       10.90× |          5.08× |         2.30× |       14.54× |          7.14× |         2.98× |
| Big5         | decode    | long  |       14.63× |         13.85× |        21.16× |       10.88× |          5.32× |         8.31× |       23.71× |         12.64× |        15.59× |

## First use

Each measurement starts a fresh Node.js process and starts the clock immediately before requiring the package. Total time includes import and the first short encode. The table reports separate medians of nine measurements, so the first two columns may not add to the total.

| Encoding     | Package        | Import ms | First encode ms | Total ms |
| ------------ | -------------- | --------: | --------------: | -------: |
| Windows-1251 | iconv-lite     |     7.507 |           0.441 |    7.946 |
| Windows-1251 | @fengmk2/iconv |    10.094 |           0.580 |   10.674 |
| GBK          | iconv-lite     |     7.220 |           5.952 |   13.124 |
| GBK          | @fengmk2/iconv |     9.646 |           0.652 |   10.302 |
| UTF-8        | iconv-lite     |     7.178 |           0.267 |    7.445 |
| UTF-8        | @fengmk2/iconv |     9.628 |           0.453 |   10.055 |
| Big5         | iconv-lite     |     7.164 |           4.176 |   11.410 |
| Big5         | @fengmk2/iconv |     9.583 |           0.615 |   10.184 |

Import cost and initial codec setup both matter for a one-off conversion. The steady-state measurements above perform warmup separately.

## Repeat measurements

A separate run repeated all 64 cases with the same input generators and without allocation or copy controls. The first three suites used nine 75 ms rounds. The single-pass suite used the same nine rounds and number of messages as before. Load is the one-minute system load at each run’s start. The last column counts cases that exceeded 10× in both runs.

| Inputs           | First load | Repeat load | First >10× | Repeat >10× | Both >10× |
| ---------------- | ---------: | ----------: | ---------: | ----------: | --------: |
| Original         |      13.72 |       10.74 |       4/16 |        4/16 |      4/16 |
| Changing records |      12.45 |        8.47 |       3/16 |        2/16 |      2/16 |
| Shuffled         |       5.36 |        8.86 |       4/16 |        4/16 |      4/16 |
| Single pass      |      14.56 |       10.45 |       6/16 |        4/16 |      4/16 |

Long GBK encoding with a new input on every call measured 9.87× in the first run and 8.65× in the repeat. The main tables keep the first measurements. The strict check fails if any case is at or below 10×.

## Method

The driver prepares input outside the timed loop, checks the output for every fixture against the reference, warms each implementation and calibrates its call count. Each changing-input sample contains complete passes over the same corpus. The order of implementations rotates between rounds. The timed loop reads the length and middle byte or UTF-16 code unit of every result. This accounts for flattening lazily concatenated strings. No baseline includes the time to prepare its decode input.

The single-pass, original, changing and shuffled suites ran sequentially. Initial one-minute load averages were 14.6, 13.7, 12.4 and 5.4, respectively. CPU, Node version, garbage collection and other processes affect timings. Use the deployment machine to check application workloads.

## Reproduce

After `yarn install --immutable`, `yarn build` and `node scripts/build-view.mjs --fast-api --required`, run the following commands from the repository root. The check command runs all four suites and returns a nonzero status when any of the 64 ratios fails the threshold. The single-pass suite uses a fixed number of messages and ignores `SAMPLE_MS`.

```sh
ROUNDS=9 SAMPLE_MS=75 yarn bench:check
ROUNDS=15 SAMPLE_MS=100 node performance/index.cjs --controls --json
ROUNDS=15 SAMPLE_MS=100 node performance/index.cjs --rotating --controls --json
ROUNDS=15 SAMPLE_MS=100 node performance/index.cjs --shuffled --controls --json
ROUNDS=15 SAMPLE_MS=100 yarn bench:allocations --json
ROUNDS=9 yarn bench:allocations --heap --json
ROUNDS=9 yarn bench:unique --check --json
ROUNDS=9 SAMPLE_MS=100 yarn bench:varied
ROUNDS=9 SAMPLE_MS=75 yarn bench:upstream
ROUNDS=9 yarn bench:first
ROUNDS=9 SAMPLE_MS=75 node performance/bridge.cjs
ROUNDS=9 PASSES=8 node performance/cpu.cjs
```

Use Node 20, 22 or 24 with `ROUNDS=9 SAMPLE_MS=75 yarn bench`, `ROUNDS=9 SAMPLE_MS=75 yarn bench:rotating` and `ROUNDS=9 SAMPLE_MS=75 yarn bench:shuffled` for the platform comparisons. Use `yarn test:fixtures` for the correctness checks without timing.

To audit the saved data, extract the separate `iconv-benchmark-results.tgz` archive and run `node verify.cjs` inside it. This recalculates the medians and speedups in the report from the raw timings. To check that an installed copy of the supplied tarball has the same six napi-rs libraries, 24 optional V8 adapters and JavaScript files as this run, pass its directory to `node verify.cjs /path/to/node_modules/iconv-lite`.

The adapter comparison requires a matching V8 adapter for each Node executable. The driver removes its temporary copy when it exits. From the extracted results, run `node bridge.cjs /path/to/checkout`.

For the CPU comparison, the project root defaults to the working directory. From the extracted results, run `node cpu.cjs /path/to/checkout`. A second argument can specify the preceding built checkout. In `cpu.json`, `previous` identifies that build.

In the main driver's JSON, `current` is the 1.1.0 baseline, `previous` is 0.7.0 and `native` is this build. `samplesNs` contains every round in ns per operation. `iterations` records the number of calls per round, `inputs` the corpus size and `roundRatios` the paired ratios. The three fixed-corpus `side-` files replace 0.7.0 with the preceding build. The two-way `side-unique.json` uses `current` for the preceding build and `native` for this build. The primary single-pass and upstream suites compare 1.1.0 and this build directly.
