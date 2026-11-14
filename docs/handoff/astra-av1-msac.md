# Full AV1 SymbolReader vs dav1d ARM64 MSAC baseline

Source baseline `7f1ecc82`; no runtime changes. Mechanically extracted complete `decoder_range.rs`, exact current `av1_symbol` module, and exact CDF adaptation helpers. Import paths alone adjusted; private harness appended inside the reader module. `extract.py` reproduces it; `source.json` hashes source files. Native AArch64 rustc `-O -C panic=abort -C codegen-units=1`, no custom target CPU. Direct dav1d 1.5.4 ARM64 assembly symbols from pinned static archive, not generic C.

| Alphabet | Initial CDF | Ours cycles/symbol | dav1d cycles/symbol | Ours/dav1d |
|---:|---|---:|---:|---:|
| 3 | uniform | 25.816 | 30.925 | 0.835× |
| 3 | squared uniform | 24.283 | 30.878 | 0.786× |
| 4 | uniform | 34.562 | 31.123 | 1.111× |
| 4 | squared uniform | 30.540 | 31.157 | 0.980× |
| 8 | uniform | 44.906 | 35.039 | 1.282× |
| 8 | squared uniform | 45.074 | 34.822 | 1.294× |
| 16 | uniform | 48.008 | 41.999 | 1.143× |
| 16 | squared uniform | 47.931 | 41.586 | 1.153× |

## Protocol and limits

Each invocation decodes 100 or 200 blocks of 4096 symbols from an identical deterministic 8192-byte xorshift input. Each block starts with the same CDF/count0 and adaptation enabled. Five rounds alternate ours/dav1d process order; each observation subtracts 100-block counters from 200-block counters, dividing by 409600. Table reports medians of those differences. Raw cycles/instructions are retained in `raw.json` and `raw3.json`. Full symbol selection, adaptation, range/window renormalization and refills are timed; block initialization/reset is amortized but included. Startup, byte generation and allocation are canceled by batch subtraction. Current Rust reader is naturally inlined; reference calls exported assembly directly. Timing does not introduce an extra reference wrapper call. Both retain checksum and final CDF through black_box. N3 uses dav1d adapt4, N4 adapt4, N8 adapt8, N16 adapt16.

Exclusive `~/nanocodec-data/jetson-timed.sh`, core3, jperf hardware counters. Build uses shared `jetson-build.sh`; no Cargo/whole-decoder build. Both timing jobs exited0, lock held2s and1s. These are synthetic arithmetic-stream workloads, not real AV1 tile-frequency samples or whole-decoder gains. Random arithmetic bytes are deterministic and non-exhausted, not encoder-produced valid complete AV1 tiles.

## Exactness and representation

Final correctness sweep passed **2,048,000 symbol comparisons**, checking each symbol, all active adapted probabilities, adaptation count, normalized range and top16-bit value. It covers all legal alphabet sizes for adapt4/8/16, N3 separately, initial counts0/15/16/31/32, adaptation enabled/disabled, uniform and squared-uniform initial CDFs, 4096 symbols each. Ours stores the zero final probability and a separate u8 count; dav1d replaces that final slot with its u16 count and receives alphabet−1. Buffers are padded to32u16 for reference vector loads; only active probabilities/count are compared. Prefetch position/lower window bits are not asserted identical; normalized range and top value are compared.

Exhausted-input policy is explicitly outside equivalence: empty-input trial eventually diverged at N4, alphabet2, count0, step63. The top value differed earlier by1. Those exploratory padding assertions were removed rather than presented as valid-stream mismatches. Production Rust overrun detection is unchanged; final probe consumes well below8192 input bytes. No truncated-stream equivalence claim.

## Provenance

Pinned archive SHA256 `ca3b378a6f7e29a6af16a3c9953db6d7f17b0601b49e53c08a3f6eec4ec6be94`; `src/arm/64/msac.S` SHA256 `b080e34f5aaaabd12fa2b0f26d6dbefd1d53995a31118df1facee75b195744c8`. Original4/8/16 probe SHA256 `7a7f533758cb28bf6cb36a71f03c61adb05ed71345704ed7cb1638d07f1010b2`, retained remotely as `baseline-probe-4-8-16`. Expanded N3/exact-shapes probe SHA256 `9bdf06bae0a2a5fb6a2733cee8ab5a9f2fea00d544b21aefe67e12322dab8dff`. Frozen production loop is identical between probes; only diagnostic cases and N3 instantiation changed. `build.log`, `n3.log`, `measure.log`, `reference.txt`, `source.json` retain details.

Adapt8 is the largest measured gap (~1.29×); N3 already beats dav1d and must remain a regression control for any fused small-alphabet candidate. The coordinator inbox records this baseline. Next: compare fused intrinsics search/adaptation against this reader before considering inline assembly. No runtime change is adopted by this report.

Artifacts: `/home/mark/nanocodec-data/work/astra-msac-probe/`. The updated queue adds encoder entropy item 1b after this decoder item; it is not included in these measurements.
