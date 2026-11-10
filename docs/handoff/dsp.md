# Handoff: nc-dsp (SIMD kernels) and loop filters

## Adopted narrow SAD accumulators, reduce once per block (2026-11-10)

Every SAD-type kernel sums in 16-bit lanes across rows and widens once per block, where
that measured faster (exact: checkasm on AVX2, NEON on the Jetson, SIMD128 and relaxed;
x86 streams of all six codecs identical). Overflow bounds are in the kernels' comments.

- NEON widths 4/8: `uabal` into u16x8, one `uaddlv` (was `uabd` + `uaddlp` + `uadalp` per
  load). Dotprod: four-candidate SAD 16..64 wide on `udot`; one-candidate stays `uadalp`
  (`udot` within noise there; `uabal`/`uabal2` for the wide widths was far slower).
  NEON SATD 8x8 sums the last stage in u16.
- SIMD128 `sad`/`sad_x4`: u16 accumulators (one widen, two for 64x64); SATD last stage
  as a pair maximum in u16. V8 code per row in [wasm-perf.md](wasm-perf.md).
- AVX2 `sad_quads_8x8_row`: one `pmaddwd` per four rows (callgrind 211 -> 199 instr per
  call); `psadbw` kernels already reduce once per block.
- Generic `residual_sad` (all ISAs): |residual| in i16 lanes per span (callgrind x86
  -4 to -8%).

Jetson (Cortex-A78AE, core 3, quiet, best of 8 interleaved rounds, ns, base -> new):

| kernel | 4x4 | 8x8 | 8x16 | 8x32 | 16x8 | 16x16 | 32x32 | 64x64 |
|---|---|---|---|---|---|---|---|---|
| sad | 5.64 -> 5.50 | 9.02 -> 7.68 | 17.3 -> 13.9 | 34.1 -> 26.1 | = | = | = | = |
| sad_x4 | 24.0 -> 22.6 | 42.0 -> 29.9 | 72.0 -> 48.6 | 132 -> 86 | 38.1 -> 35.7 | 60.1 -> 56.0 | 185 -> 181 | 724 -> 639 |
| satd (8x8 tiles) | | 26.2 -> 24.7 | 51.3 -> 48.4 | 101 -> 96 | 51.3 -> 48.1 | 102 -> 96 | 402 -> 381 | 1603 -> 1523 |
| residual_sad | = | 20.2 -> 19.8 | | | | 42.8 -> 36.5 | 148 -> 118 | 578 -> 465 |

## Adopted guarded 16-bit NEON AV1 inverse 32/64 (2026-11-08)

`txfm/neon_inverse.rs` replaces the 4-lane `generic::<I32x4>` inverse
32x32/64x64, full and EOB-sparse (low8/16/32), on NEON. Both passes run on
eight i16 lanes: wrapping adds, `vqrdmulh` for single and equal weights, and
widening `vmull`/`vmlal` with a rounding narrow otherwise. Each 8-transform
batch sums its input L1 norm while loading; at most 23000 runs narrow, and
anything above falls back to the exact clamped 32-bit graph.
`range_probe.rs` proves every node and pre-add fits i16 up to L1
23135–23185 (idct32/64 and the low8/16/32 graphs). The inverse graphs in
`dct.rs` are now generic over `InverseLanes` (the generator emits
`V::mul_round`); the x86 and WASM streams are unchanged.

Jetson core3 bench (`nc-checkasm --bench`, ns, before → after):
inverse 32x32 6572 → 2799 (2.35x); 64x64 15965 → 7843 (2.04x); sparse 32
low8 2634 → 1044, low16 4089 → 1437; sparse 64 low8 10967 → 4599, low16
14893 → 6409. The bench's low32 rows use ±2048 on every coefficient, which
exceeds the guard: they measure the fallback, about 3–8% slower than before.
Real encodes never fall back: AV1 Default city/crowd/bodycam 150f at
q195/228/229 ran 100% of 104K–187K batches narrow (temporary counter, not
committed). Streams and reconstructions are byte-identical on the Jetson
(3 clips × 150f) and the PC (4 points). AV1 Default encode on the Jetson,
3 rounds: CPU −1.51% city, −1.61% crowd, −2.05% bodycam.

Gotcha: the blanket `InverseLanes` forwards for `I32Lanes` are plain
`#[inline]` on purpose. With `inline(always)`, debug builds give each
wrapper level its own stack slots at every butterfly site (the scalar
64-point frame grew from 12 to 45 KiB), and an nc-av1 debug test that
already needs just under 2 MiB of stack overflowed.

## Adopted pairwise-byte NEON SAO statistics, now also for chroma (2026-11-08)

`sao/neon.rs` `byte_stats` accumulates, per edge category, the masked
source and reconstruction bytes with `vpadal` (u8 → u16 pairwise) and
takes `sum(src − rec)` as their difference at each flush. That is 6 ops per
category instead of 8, with no widening subtracts. A u16 lane gains at most
510 per step, so the 128-step flush keeps it below 65535. Orin core 3
(`compare_byte_stats_with_generic_kernel`): 64-wide rows go from 0.87× to
0.62× the 8-lane kernel's time; 32-wide rows, which regressed with the old
byte path, now take 0.61–0.67×. So the gate is now width ≥ 32 and a multiple
of 16, which covers chroma. HEVC streams are identical on the Jetson (4
points, including QP 22). Shapes that aren't a multiple of 16 keep the
generic kernel.

## Adopted NEON HEVC dequantise (2026-11-08)

`codec_txfm/neon.rs` replaces the generic 4-lane HEVC scaling. The generic
loop on A78 was ALU-throughput-bound (9 ops per 4 levels), not
latency-bound: unrolling alone gained nothing. The kernel now does 16 levels
per step in 7 ops per vector. A saturating left shift (`sqshl`) replaces the
product clamp, which is exact because any product past `2^(16+bdShift) >>
per` still shifts to at least `2^16` in magnitude, which the final clamp
maps to the same ±32767/−32768. `sqxtn` + `sxtl` does the 16-bit clamp. A
unit test sweeps ±40 levels around the threshold at every QP and size, plus
ragged lengths and i32 extremes. HEVC streams are identical on the Jetson
(4 points, including QP 22). Bench: 4x4 17.9 → 13.2 ns, 8x8 61.8 → 51.3,
16x16 237 → 204, 32x32 937 → 816. x86 and WASM keep the generic kernel.
HEVC Default encode on the Jetson, 3 rounds: neutral (+0.23% city, −0.02%
crowd, −0.14% bodycam).

## Adopted 8-lane NEON AV1 quantise (2026-11-08)

`txfm/neon.rs` quantises 8 AC coefficients per step (then 4, then the
scalar tail). The all-below-divisor skip tests both vectors with one
horizontal max. The reciprocal division takes the high halves of both
64-bit products with one `vuzp2`, then shifts right by `shift - 32`, which
equals `>> shift`. The nonzero count is kept in a vector and reduced once.
Exact; streams identical on the Jetson. Jetson bench: 4x4 36.1 → 32.0 ns,
8x8 117 → 100, 16x16 436–440 → 373, 32x32 1683–1703 → 1463–1484.

Rejected: a dedicated 8-lane dequantiser with an all-zero-octet skip and a
`vqmovn` clamp was 7–16% slower on the bench's dense levels (8x8 66 → 73,
32x32 840 → 977), so dequantise stays on `generic::<I32x4>`. nc-checkasm now
benches `av1_dequantize` too. Real levels are sparser; a skip could still
win in encodes, but it was not timed.

## Adopted NEON forward 16x16 on 16-bit lanes, cheaper 32/64 rounding (2026-11-08)

`neon_forward.rs` now drives 16x16 as well as 32x32 and 64x64 through one
16-bit driver (`forward_narrow_rows::<N>`; the per-size shifts and cosine
bits are matched on `N`). The 16-point columns need no guard: 8-bit
residuals shifted by 2 fit every node (amplitude limit 2047 ≥ 1020, an L∞
bound added to `range_probe`). The 16-point rows use the existing 32000 L1
row guard (proved limit 32765). `half_btf` rounds with one immediate
`vrshrn` per half at cos bits 10/12/13, and the row guard sums in
saturating u16. All exact; streams are identical on the Jetson.

Jetson bench: forward 16x16 562 → 403 ns, 32x32 2286 → 2186–2200,
64x64 7076 → 6843–6871. AV1 Default encode, 3 rounds (32/64 change only):
CPU −2.10% city, −1.70% crowd, −1.52% bodycam.

## Adopted guarded eight-lane AV1 rows (2026-11-07)

Integrated `0c261f7` (clean source `fe6d3c1`) installs exact guarded NEON
forward32/64 rows directly in normal DSP dispatch. There is no new encoder
setting or public DSP API. The compact i16 interpass buffer and eight-lane row
graph retain a wide fallback when input L1 exceeds32000. The guard is fused
with required row loads. A stateless outward-rounded Q40 interval test proves
all butterfly and equal-weight pre-add stages fit i16 at that safety limit;
the measured safe minima are32762/32754 for32/64. This is not a quality heuristic.

Frozen prototype91bba7f, same-binary off/on, three paired150f AV1 Fast runs on
Jetson core3 fixed1.728GHz: CPU−.86892%bodyBC1,−.74432%crowd09,−1.61853%static22.
All nine pairs improve, with identical rate, packets and reconstruction. Six
warmups match prior standard-decoder certificates plus fresh native own decode;
all18 timed packets match. No quality metrics were repeated for exact output.
Full-transform microbench gains are7.85–13.35% on tested32/64 amplitudes;
those are not whole-encoder savings. The production cleanup was not retimed.

Final production native suite43passed/3ignored; the new kernel benchmark ran
separately. Actual DSP dispatch equals the measured prototype and full scalar
on dense fallback, low-energy, unaligned and stride cases. Host35DSP tests,
strict host/ARM/WASM SIMD128 all-target DSP lint pass. Evidence
`work/overnight/av1-narrow-rows/` (`results.json`, `native-manifest.json`,
`kernel-summary.json`, `production-dsp-tests.log`, `wasm-check.log`).
The source91 measurement binary remains frozen; production contains no
prototype parameter/API. x86 and WASM arithmetic are unchanged.

## Adopted whole-pel NEON dot-product variance (2026-11-07)

Integrated `b241a80` (agent source `94c3975`) dispatches widths 16/32/64 to
existing exact 16-byte UDOT accumulation on supporting ARM CPUs. Both input
windows are checked without requiring subpixel filter borders; narrower widths
and CPUs without dotprod retain generic NEON. No thresholds or output change.

Three alternating 150-frame AV1 Fast pairs on Jetson core 3 at 1.728 GHz:
bodycamBC1 Q241 CPU −3.6251%, crowd09 Q228 −3.0322%, staticcam22 Q229 −3.1097%.
All nine pairs improve. All six warmups match certified standard-decoder streams
and reconstruction, plus fresh native own decode; all 18 timed streams match.
Quality metrics therefore remain unchanged for these streams. Isolated square
kernel savings are 48.75%, 54.21%, and 56.57% at widths 16, 32, and 64; these
are not whole-encoder savings. HEVC impact is being measured separately.

Native DSP suite: 41 passed, 2 ignored benchmarks; the new benchmark was run
separately. Tight/unaligned/unequal-stride windows, zero height, signed sums,
extremes and scalar equality are covered. Host 34 DSP tests, host/ARM/WASM
strict all-target DSP lint, and formatting checks pass. Evidence:
`work/overnight/ordinary-variance-dotprod/` (manifest, results, native test log).
Frozen native candidate SHA256:
`0723af511d47932df398d39c24192ecdf050fd8d5815294906103ef2cbb169af`.
Browser/WASM and x86 code paths are unchanged.

## Adopted guarded NEON SAO statistics (2026-11-07)

Only widths>=64 divisible by16 use byte-wide edge classification;32-pixel
chroma and partial rows retain the generic8-lane kernel. This is exact: bounded
signed sums and byte counts flush before overflow. Final04aa86c passed40
native DSP tests (1 ignored microbenchmark), covering scalar comparisons at
odd widths, extremes, flush boundaries and sampled rows. Strict ARM all-target
lint passes. Encoder conformance uses exact saved standard stream/reconstruction
certificates plus fresh own decode; every timed stream also matches.

Native fixed1.728GHz core3, three paired150frame encode-only runs against75adc95:
bodycamAntare960x720/Q38 CPU median−.4691% (all three faster), crowd1280x720/Q40
−.0376% (neutral; one pair+.0455%). No new quality metrics were needed for
identical output. This is a small exact bodycam gain, not an11% encoder gain.
Evidence `work/overnight/sao-neon16/wide/{results.json,final-tests.log}`; source
04aa86c and both binary hashes are recorded there. Initial96356bd remains
frozen privately and rejected: its whole-encoder CPU regressed+.735%/+.420%.

The shape benchmark explains the guard: width31 was~60% slower, width63~28%
slower, width32 was3–11% slower, while full64 rows were10–11% faster. Evidence
`work/overnight/sao-neon16/shapes-bench.log`. Host/WASM kernels are unchanged.


## Kernels and SIMD status

Every kernel has a scalar reference and AVX2 (x86-64), NEON (AArch64) and
SIMD128 (wasm32) versions, checked bit-exact by `nc-checkasm` on all three
ISAs (`cargo run --release -p nc-checkasm`; NEON on the Jetson, SIMD128
under node via `tools/ci/wasi-run.mjs`). There is no AVX-512 path.

| Module | Kernels | Notes |
|---|---|---|
| `pixel/` | SAD (+4-candidate), SATD (4x4/8x8 Hadamard tiles), ME grid / scan kernels | wasm32 4x4 SAD deliberately uses scalar (faster) |
| `sample/` | 8x8 moments, 2x downscale, 8x8-quadrant SADs | pre-analysis |
| `mc/` | prediction: AV1 regular 8/4-tap, HEVC luma 8-tap / chroma 4-tap, H.264 6-tap + quarter averages / bilinear chroma | `Dsp::predict(Filter, …)` |
| `diff/` | residual, add-residual, variance, sub-pixel variance (libaom `svf`) | |
| `txfm/` | AV1 DCT_DCT 4–64 forward, inverse + add (64x64 keeps/takes the top-left 32x32), quantise, dequantise | 64x64: AVX2 4.7× scalar forward |
| `codec_txfm/` | HEVC DCT 4–32 + DST 4x4, HM quantiser, scaling; H.264 4x4/8x8, Intra16x16 DC Hadamard, quantise/scale | |
| `cdef/` | AV1 CDEF block filter (8x8 / 4x4), direction search (`cdef_find_dir`) | `CdefSource`: padded 16-bit plane |
| `sao/` | HEVC SAO edge-offset statistics and apply | |
| `deblock/` | H.264 luma/chroma edges; HEVC luma/chroma edges | one lane per line; decisions as 0/1 masks |

## Measured numbers

**Kernels vs SVT-AV1's own code** (`tools/bench-svt/run.sh`, `ASM.md`; ratio > 1 means we are slower):

| Kernel | x86 | Orin |
|---|---|---|
| SAD 16x16 / 64x64 | 1.03× / 1.27× | 0.98× / 0.99× |
| AV1 8-tap 2-D 16x16 / 64x64 | 1.22× / 1.42× | 1.48× / 1.40× |
| forward DCT 8x8 / 32x32 | **0.52×** / 2.03× | 1.15× / 1.07× |
| inverse DCT + add 8x8 / 32x32 | 1.01× / 2.42× | 1.61× / 2.53× |
| quantise 32x32 | 1.31× | 1.07× |
| sub-pixel variance 16x16 | 1.24× | 2.86× |

**Loop filters**, callgrind instructions per inter frame (crowd 720p, intra period 300; AV1 q180, HEVC/H.264 QP36). The budget for SVT-class speed is ≤ 10M per codec:

| Codec / filter | Scalar original | After `c8a2cf5` / `4aa46d8` / `ca4e168` | After `5c2927a` |
|---|---|---|---|
| AV1 CDEF | ~362M | ~52M | **18.5M** |
| HEVC deblock + SAO | ~160M | ~36.5M | **20.8M** |
| H.264 deblocking | ~44M | ~9.4M | ~9.4M (within budget) |

All of these changes were byte-identical, verified by stream compare and the conformance matrix.

## Known gaps / next steps (in value order)

1. **AV1 CDEF (18.5M) and HEVC deblock + SAO (20.8M) are still about 2× over the 10M budget.** Re-profile at HEAD for the split before choosing what to attack.
2. **32-point transforms are about 2–2.5× slower than SVT** on x86, and the inverse 32x32 on the Orin too. dav1d uses 16-bit intermediates where the range allows.
3. **NEON prediction is about 1.4–1.5× slower than SVT.** SVT uses a NEON dot-product path on the Orin (`neon_dotprod`).
4. **NEON sub-pixel variance is 2.9× slower.** NEON inverse 8x8 is 1.6×.
5. ~~AV1 64-point DCT~~: done, `Dsp::av1_forward_dct_64` / `av1_inverse_dct_add_64` (lane-generic, all ISAs).
6. **Kernel timings in `ASM.md` predate the HEVC odd-part (`9704b76`) and loop-filter round 2 (`5c2927a`) changes.** Re-run `tools/bench-svt/run.sh` on a quiet machine.

## Gotchas

- **Closures inside `#[target_feature]` kernels lose the target feature** (`array::map`, `bool::then`, `array::from_fn`). Use `#[inline(always)]` helper functions instead.
- **Branch-free lane decisions:** with only lane-wise arithmetic, a compare is `min(max(b − a, 0), 1)` and a select is `old + mask·(new − old)`.
- **Bounds checks per tap dominated the first SIMD CDEF.** Slice one window per block and index it with constants.
- **Each backend's scalar code is the semantic reference.** Prove byte-identity on real streams (5 quick clips, several QPs and intra periods) and with `tools/ci/nanocodec_conformance.sh`, not just with checkasm.

## Where things are

- **Build dir:** `~/nanocodec-data/targets/filters` (my builds; safe to delete).
- **Worktree:** none left. Create `~/nanocodec-data/worktrees/dsp` for new work.
- **Jetson:** the copies used for NEON checks and timing were removed. Recreate them under `/home/mark/nanocodec-tools/src/<name>`.
