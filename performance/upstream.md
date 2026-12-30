# Upstream benchmark cases

On Apple M4 Max with Node.js v26.15.1 (darwin arm64), **12 of 98 cases** exceeded 10× against iconv-lite 1.1.0. All 98 medians were faster than the reference. The initial one-minute system load average was 3.7.

The [driver](upstream.cjs) runs the [Node fixtures from iconv-lite 1.1.0](https://github.com/pillarjs/iconv-lite/blob/v1.1.0/performance/fixtures.ts) with the [same timing method](README.md#method) as the repository benchmarks. Small inputs use each string once. Large inputs repeat it 100 times. Three additional samples exercise decode-only behavior. Four cases feed a decoder one byte per write.

Run the following commands in the repository root after installing the dependencies.

```sh
yarn build
node scripts/build-view.mjs --fast-api --required
ROUNDS=9 SAMPLE_MS=75 node performance/index.cjs --upstream --check
```

Each time is the median in nanoseconds per call, or per complete stream in the byte-chunk cases. The last column counts rounds above 10×. The check uses the ratio of the two medians before rounding. Every measurement includes reading the result.

| Encoding                | Operation | Input       |  1.1.0 ns | This build ns | vs 1.1.0 | Rounds >10× |
| ----------------------- | --------- | ----------- | --------: | ------------: | -------: | ----------: |
| Windows-1251            | encode    | small       |     95.03 |         44.24 |    2.15× |         0/9 |
| Windows-1251            | decode    | small       |    148.27 |         41.03 |    3.61× |         0/9 |
| Windows-1251            | encode    | large       |    281.04 |        224.00 |    1.25× |         0/9 |
| Windows-1251            | decode    | large       |    185.51 |        128.95 |    1.44× |         0/9 |
| x-user-defined          | encode    | small       |     77.65 |         52.16 |    1.49× |         0/9 |
| x-user-defined          | decode    | small       |    101.38 |         31.78 |    3.19× |         0/9 |
| x-user-defined          | encode    | large       |  1,945.69 |        253.98 |    7.66× |         0/9 |
| x-user-defined          | decode    | large       |    788.17 |        194.05 |    4.06× |         0/9 |
| GBK                     | encode    | small       |    120.64 |         48.05 |    2.51× |         0/9 |
| GBK                     | decode    | small       |    169.09 |         42.20 |    4.01× |         0/9 |
| GBK                     | encode    | large       |  2,273.10 |        289.09 |    7.86× |         0/9 |
| GBK                     | decode    | large       |  1,872.76 |        242.95 |    7.71× |         0/9 |
| gbk-ascii               | encode    | small       |    219.30 |         46.43 |    4.72× |         0/9 |
| gbk-ascii               | decode    | small       |    180.77 |         46.68 |    3.87× |         0/9 |
| gbk-ascii               | encode    | large       |    323.38 |        221.42 |    1.46× |         0/9 |
| gbk-ascii               | decode    | large       |    183.29 |        126.51 |    1.45× |         0/9 |
| gb18030                 | encode    | small       |    145.33 |         61.41 |    2.37× |         0/9 |
| gb18030                 | decode    | small       |    190.87 |         73.23 |    2.61× |         0/9 |
| gb18030                 | encode    | large       |  4,132.24 |        335.23 |   12.33× |         9/9 |
| gb18030                 | decode    | large       |  3,225.54 |        249.30 |   12.94× |         9/9 |
| gb18030-bmp4            | encode    | small       |    128.53 |         55.52 |    2.32× |         0/9 |
| gb18030-bmp4            | decode    | small       |    191.12 |         66.60 |    2.87× |         0/9 |
| gb18030-bmp4            | encode    | large       |  8,769.37 |        441.05 |   19.88× |         9/9 |
| gb18030-bmp4            | decode    | large       |  5,520.60 |        246.77 |   22.37× |         9/9 |
| gb18030-supplementary   | encode    | small       |    214.83 |         69.89 |    3.07× |         0/9 |
| gb18030-supplementary   | decode    | small       |    167.57 |         65.19 |    2.57× |         0/9 |
| gb18030-supplementary   | encode    | large       |  9,633.87 |        487.39 |   19.77× |         9/9 |
| gb18030-supplementary   | decode    | large       |  3,677.50 |        148.89 |   24.70× |         9/9 |
| big5hkscs               | encode    | small       |    223.64 |         86.45 |    2.59× |         0/9 |
| big5hkscs               | decode    | small       |    156.29 |         66.62 |    2.35× |         0/9 |
| big5hkscs               | encode    | large       |  6,457.86 |        297.70 |   21.69× |         9/9 |
| big5hkscs               | decode    | large       |  1,797.96 |        186.33 |    9.65× |         3/9 |
| shift_jis               | encode    | small       |    204.35 |         48.89 |    4.18× |         0/9 |
| shift_jis               | decode    | small       |    166.46 |         41.44 |    4.02× |         0/9 |
| shift_jis               | encode    | large       |  2,307.40 |        304.63 |    7.57× |         0/9 |
| shift_jis               | decode    | large       |  1,794.48 |        232.59 |    7.72× |         0/9 |
| eucjp                   | encode    | small       |    120.43 |         54.36 |    2.22× |         0/9 |
| eucjp                   | decode    | small       |    155.17 |         42.65 |    3.64× |         0/9 |
| eucjp                   | encode    | large       |  3,089.54 |        305.12 |   10.13× |         4/9 |
| eucjp                   | decode    | large       |  2,295.05 |        231.79 |    9.90× |         3/9 |
| eucjp-ascii             | encode    | small       |    200.65 |         53.28 |    3.77× |         0/9 |
| eucjp-ascii             | decode    | small       |    170.65 |         45.19 |    3.78× |         0/9 |
| eucjp-ascii             | encode    | large       |    305.28 |        226.27 |    1.35× |         0/9 |
| eucjp-ascii             | decode    | large       |    174.87 |        131.94 |    1.33× |         0/9 |
| eucjp-katakana          | encode    | small       |     89.28 |         51.25 |    1.74× |         0/9 |
| eucjp-katakana          | decode    | small       |    137.94 |         33.64 |    4.10× |         0/9 |
| eucjp-katakana          | encode    | large       |  2,460.22 |        268.58 |    9.16× |         0/9 |
| eucjp-katakana          | decode    | large       |  1,538.09 |        179.77 |    8.56× |         0/9 |
| eucjp-jis0208           | encode    | small       |     91.02 |         51.43 |    1.77× |         0/9 |
| eucjp-jis0208           | decode    | small       |    140.99 |         33.63 |    4.19× |         0/9 |
| eucjp-jis0208           | encode    | large       |  2,452.05 |        265.27 |    9.24× |         0/9 |
| eucjp-jis0208           | decode    | large       |  1,680.78 |        180.73 |    9.30× |         0/9 |
| iso-2022-jp             | encode    | small       |    231.49 |        127.15 |    1.82× |         0/9 |
| iso-2022-jp             | decode    | small       |    174.72 |        113.84 |    1.53× |         0/9 |
| iso-2022-jp             | encode    | large       |  5,542.33 |        974.80 |    5.69× |         0/9 |
| iso-2022-jp             | decode    | large       |  3,954.16 |        303.20 |   13.04× |         9/9 |
| iso-2022-jp-ascii       | encode    | small       |    244.70 |        131.75 |    1.86× |         0/9 |
| iso-2022-jp-ascii       | decode    | small       |    168.01 |        138.80 |    1.21× |         0/9 |
| iso-2022-jp-ascii       | encode    | large       |  7,784.31 |        456.19 |   17.06× |         9/9 |
| iso-2022-jp-ascii       | decode    | large       |    633.62 |        422.96 |    1.50× |         0/9 |
| iso-2022-jp-transitions | encode    | small       |    389.22 |        151.43 |    2.57× |         0/9 |
| iso-2022-jp-transitions | decode    | small       |    286.06 |        212.18 |    1.35× |         0/9 |
| iso-2022-jp-transitions | encode    | large       | 13,931.22 |      4,067.05 |    3.43× |         0/9 |
| iso-2022-jp-transitions | decode    | large       | 11,460.25 |     10,442.91 |    1.10× |         0/9 |
| cp949                   | encode    | small       |    215.61 |         49.01 |    4.40× |         0/9 |
| cp949                   | decode    | small       |    181.25 |         40.00 |    4.53× |         0/9 |
| cp949                   | encode    | large       |  2,006.24 |        298.32 |    6.73× |         0/9 |
| cp949                   | decode    | large       |  1,645.05 |        215.50 |    7.63× |         1/9 |
| UTF-8                   | encode    | small       |     99.06 |         52.58 |    1.88× |         0/9 |
| UTF-8                   | decode    | small       |    191.58 |         51.83 |    3.70× |         0/9 |
| UTF-8                   | encode    | large       |    762.11 |        560.48 |    1.36× |         0/9 |
| UTF-8                   | decode    | large       |  2,116.73 |        852.66 |    2.48× |         0/9 |
| utf-16le                | encode    | small       |     98.72 |         76.82 |    1.29× |         0/9 |
| utf-16le                | decode    | small       |    106.04 |         79.78 |    1.33× |         0/9 |
| utf-16le                | encode    | large       |    553.73 |        499.35 |    1.11× |         0/9 |
| utf-16le                | decode    | large       |    375.12 |        342.97 |    1.09× |         0/9 |
| utf-16be                | encode    | small       |    120.19 |        101.22 |    1.19× |         0/9 |
| utf-16be                | decode    | small       |    156.93 |         75.41 |    2.08× |         0/9 |
| utf-16be                | encode    | large       |  1,813.89 |        682.71 |    2.66× |         0/9 |
| utf-16be                | decode    | large       |  1,904.61 |        419.95 |    4.54× |         0/9 |
| utf-7                   | encode    | small       |    260.79 |        183.95 |    1.42× |         0/9 |
| utf-7                   | decode    | small       |    400.88 |        164.93 |    2.43× |         0/9 |
| utf-7                   | encode    | large       | 16,304.05 |      1,510.22 |   10.80× |         9/9 |
| utf-7                   | decode    | large       | 22,144.78 |        979.60 |   22.61× |         9/9 |
| utf-32                  | encode    | small       |    255.66 |        131.56 |    1.94× |         0/9 |
| utf-32                  | decode    | small       |    317.87 |        217.57 |    1.46× |         0/9 |
| utf-32                  | encode    | large       |  5,126.40 |      1,669.94 |    3.07× |         0/9 |
| utf-32                  | decode    | large       |  5,575.20 |      3,547.79 |    1.57× |         0/9 |
| gb18030-gap             | decode    | small       |    139.41 |         76.68 |    1.82× |         0/9 |
| gb18030-gap             | decode    | large       |  1,028.45 |        818.13 |    1.26× |         0/9 |
| gb18030-out-of-range    | decode    | small       |    140.79 |         77.45 |    1.82× |         0/9 |
| gb18030-out-of-range    | decode    | large       |  1,028.59 |        816.01 |    1.26× |         0/9 |
| eucjp-jis0212           | decode    | small       |    125.52 |         83.20 |    1.51× |         0/9 |
| eucjp-jis0212           | decode    | large       |    957.69 |        137.69 |    6.96× |         0/9 |
| big5hkscs               | decode    | byte-chunks |  1,711.61 |        613.55 |    2.79× |         0/9 |
| gb18030                 | decode    | byte-chunks |  2,868.23 |      1,188.00 |    2.41× |         0/9 |
| iso-2022-jp             | decode    | byte-chunks |  2,817.38 |      1,563.78 |    1.80× |         0/9 |
| eucjp                   | decode    | byte-chunks |  2,057.04 |      1,166.27 |    1.76× |         0/9 |
