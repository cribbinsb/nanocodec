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

## Fused trial and vector reduction

Fused N4 (`386a6fd5`) regressed 3.28% uniform / 18.26% skew despite fewer instructions; rejected. N5–N8-only `ac633ace` restores N4; N3 remains original. N8 generated `ADDV → FMOV → DUP → TBL`, putting a scalar round trip on the lookup dependency chain. Pairwise intrinsics `cd97f35f` and one vector-returning ADDV asm instruction `7bfac73d` remove it.

| N8 CDF | Original cycles | Fused intrinsics | Best pairwise intrinsics | ADDV asm | dav1d |
|---|---:|---:|---:|---:|---:|
| Uniform | 45.070 | 42.229 | 41.814 | 38.739 | 34.811 |
| Squared uniform | 44.896 | 42.043 | 41.653 | 38.585 | 34.763 |

Seven rotating interleaved rounds with the baseline protocol. Asm is about 7.4% faster than best intrinsics and 14% faster than original **per call**, still 1.11× dav1d. Decisions use paired runs: initial isolated N4 baseline 34.56/30.54 drifted to 31.20/27.20 in the first candidate screen. No causal explanation of that drift or small unchanged-path cycle movement is claimed.

Each reduction variant passes 3,276,800 full-reader comparisons (including N5/N6/N7 storage capacities) and 220,000 scalar-step cases covering random/zero CDFs, window bits and adaptation disabled/rates4–7. Final asm passes 764,000 focused production NEON symbol checkasm cases (seed 1592594996, 2000 iterations), both native reader tests, 220,000 scalar fallback comparisons against the existing SSE2 search/adaptation, and strict all-target lint for nc-dsp/nc-av1/nc-checkasm. The focused checkasm wrapper changes only the production module import prefix and uses its production RNG; this is not the full unrelated checkasm suite. The one-instruction asm helper was reviewed for complete vector initialization and clobbers. Reports/raw counts/source hashes: `work/astra-msac-probe/{CANDIDATE,REDUCTION}.md`, `variants-{raw,summary}.json`, `focused/`; native review/logs: `work/astra-msac-native/`.

## Remaining primitive baseline

| Operation | Uniform ours / dav1d cycles | Ratio | Skewed ours / dav1d cycles | Ratio |
|---|---:|---:|---:|---:|
| Adaptive boolean | 22.027 / 20.932 | 1.052 | 21.342 / 20.485 | 1.042 |
| Fixed boolean | 14.504 / 15.399 | 0.942 | 14.273 / 15.203 | 0.939 |
| Literal bit / equi boolean | 13.746 / 12.907 | 1.065 | — | — |
| Complete BR high token | 51.551 / 46.303 | 1.113 | 35.789 / 35.123 | 1.019 |

Five alternating rounds, 327,680 exact symbol/CDF/state comparisons, identical non-exhausted arithmetic inputs. BR is base 3 plus up to four adaptive 4-symbol reads, compared per complete token with `decode_hi_tok`. These fixtures show no additional >1.2× gap; no trial for these paths. They establish neither real-stream frequencies nor parity for all distributions. Protocol/provenance: `work/astra-msac-probe/PRIMITIVES.md`.

## Whole-decoder decision: retain intrinsics, reject asm

Seven interleaved rounds per complete 150-frame stream, release fat-LTO native Jetson builds, core 3 and the exclusive timing lock. Load1 was 0.96–1.00. All three builds produce the same streamed I420 hash as dav1d on each input.

| Stream | Original M cycles/frame | Intrinsics M cycles/frame | Intrinsics minimum change | Intrinsics paired median change | Asm minimum change vs original |
|---|---:|---:|---:|---:|---:|
| crowd720.ivf | 10.534450 | 10.488368 | -0.437% | -0.523% | -0.358% |
| crowd1080.3000k.ours.av1.ivf | 28.005675 | 27.830108 | -0.627% | -0.539% | -0.273% |
| crowd720_svt_m12rtc_1000k.ivf | 7.282092 | 7.247920 | -0.469% | -0.664% | -0.193% |

Adopt the pairwise-intrinsics candidate `cd97f35f`: all three minimum and paired-median comparisons improve. Reject the one-instruction asm candidate `7bfac73d`: it is 0.080%, 0.356%, and 0.277% slower than the best intrinsics in whole-decoder minimum cycles, despite its per-call advantage. No asm is needed or adopted. The N8 per-call parity target is **not reached** (retained candidate about 1.20× dav1d); these three streams support a modest whole-decoder gain, not general parity. Remaining primitive gaps are recorded above; this bounded trial closes before encoder entropy item 1b.

The retained intrinsics version independently passes the same 764,000 focused NEON checkasm cases (`focused-pairwise.log`, binary SHA256 `576370613c764b698717c54ccd9fb2567024ec7f9456a45ffec50217833ea1d0`). Its non-aarch64 code is identical to the natively validated asm trial because their difference is confined to the cfg-gated NEON module. Only AV1 aarch64 reader call sites use the new step; other codecs and encoder paths do not use it.

Whole artifacts: `work/astra-msac/whole-gate.{json,log}`, frozen binaries in the same Jetson folder's `bins/`, and three build logs. Versions and SHA256s are in the JSON. Source baselines are `3916a6618` (same runtime as `7f1ecc82`), `cd97f35f`, and `7bfac73d`. Archive timestamps initially caused an asm build to reuse objects; it was stopped before timing. The measured asm build freshly recompiled DSP and all callers, with all 984 crate files verified against the candidate. Final runtime source matches `cd97f35f` exactly. No quality or cross-codec speed claim follows from this decoder-only change.
