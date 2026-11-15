# SIMD kernels (simd2, 2026-11-09)

Worktree `~/nanocodec-data/worktrees/simd2`, target `~/nanocodec-data/targets/simd2`,
evidence `~/nanocodec-data/work/simd2` (identity script `identity.sh`: 5 codecs ×
2 clips × 2 QPs, 30 frames, bitstream hashes only; `cg.sh`: 20-frame callgrind).

## Landed

| Commit | Kernel | ISA | Effect (callgrind, crowd 360p 20 f) |
|---|---|---|---|
| 67b4eeb | `vp9_filter_edge` | AVX2 | filter 310.7M → 47.1M Ir; VP9 encode −7.3% |
| c2af04f | `vp9_convolve`, all four filters | AVX2 new; NEON/SIMD128 rewritten | convolve 210.6M → 18.5M; VP9 −6.7% |
| fbada9b | `vp9_inverse_transform` | AVX2 | inverse 394.2M → 49.7M; VP9 −11.2% |
| b1c71c6 | `block8/4_interior` (8-bit CDEF) | AVX2 | interior CDEF 64.4M → 42.1M; AV1 −1.3% |
| 2ff69c9 | `transpose_coefficients`, `av1_forward_dct_raster` | all | VP9 −3.4% once nc-vp9 uses it (it does) |
| ad81d52 | AV2 DCTs: 16-bit-pair `vpmaddwd` odd halves | AVX2 | AV2 transforms −23%, encode −1.1% |
| beb6e5c | typed AV2 transforms (ADST/flip/identity) | all | AV2 −4.1% (key frames heavier) |
| c49cfe0 | `vp9_quantize` (`Vp9QuantStep`) | all | VP9 −6.1% (wired in af767fa); Jetson −5.5% CPU |
| fd0d0c8 | AV1 deblocking (`deblock/av1_packed.rs`, shared `lpf_bytes`) | all | `av1.loop_filter=1` overhead crowd +17.1% → +4.9%, bodycam +33.6% → +11.1% |
| 4a5e295 | AV2 deblock decisions batched, one lane per segment | all | `filter_picture` 27.7M → 19.3M Ir |
| f3acd77 | AV2 typed transforms (scalar) monomorphized per side; inverse skips zero rows | scalar | 720p key frame 2519M → 2222M Ir, P frame 217M → 203M |
| 16ee850 | AV1 loop-filter edge walk (`for_each_run`, control code in nc-av1) | scalar | bodycam `loopfilter::apply` 11.5M → 6.1M; overhead +11.3% → +9.4% |
| 2bc95a5 | `vp9_intra_predict` (border-and-rows form) | all | VP9 −0.5% Ir; Jetson 27.01 → 26.75 ms/f (−1.0%) |
| 6e04923 | NEON forward DCT 8/16/32 storing raster order | NEON | VP9 Jetson −2.1% CPU |
| 217647c | AV2 deblock edge steps from the decide kernel | all | 150.0M → 147.2M Ir per 720p P frame (−1.8%) |
| 1a38054 | AV2 deblock ramps applied per decided chunk | all | 147.5M → 147.0M Ir per P frame (−0.4%) |
| 5fde251 | AVX2/SIMD128 forward DCT 8/16/32 storing raster order | AVX2, SIMD128 | VP9 2273.4M → 2236.1M Ir (−1.6%) |
| e515963 | H.264 deblock decisions as lane masks; strong filter only on bS 4 edges | all | Jetson H.264 −0.6%; PC −1.2% |
| 14d913e | HEVC luma deblock: lane masks, strong filter only when chosen | all | Jetson HEVC Fast −0.2%; PC −0.23% |
| 68c26a3 | HEVC/H.264 quantizers count zero levels per lane, reduce once | all | Jetson H.264 −1.2%, HEVC −0.1%; PC −0.6% / −0.35% |
| 27ceaae | H.264 8x8 forward: row pass in 16-bit lanes | NEON | Jetson H.264 −1.4%; x86 unchanged |
| 7c0c80b | HEVC SAO from a per-CTB-row band, no plane copy (nc-hevc) | — | Jetson HEVC Fast −0.8%; PC −0.17% |
| 700642e | `hevc_intra` planar + angular kernels (nc-hevc calls them) | all | Jetson HEVC Fast −2.8%; PC −0.67% |
| cc5edee | H.264 V/H intra row copies, vectorisable plane (nc-h264) | — | Jetson H.264 −0.2%; PC −1.46% |
| 999658a | HEVC 8/16/32 inverses skip trailing zero coefficients | all | Jetson HEVC Fast −1.1%; PC −0.26% |
| 83b22ef | AV1 low-frequency forward DCT (`av1_forward_dct_low`, NEON) behind `av1.partial_forward` (0 off, 1 RD trials, 2 also coding) | NEON | lever, default off; preset screen: value 2 fails the worst-1% guard |
| c0cdd23 | out-of-place AV1 quantiser `av1_quantize_from` for RD paths | all | removes RD-path coefficient copies (identical streams) |
| 900b78e | `Dsp::prediction_variance_x4` (reference entry: four checked calls) | scalar | slot only; a shared-load kernel caps near 0.5% |
| a4ec252 | AVX2/SIMD128 low-frequency forward drivers (16/32-point, both layouts) | AVX2, SIMD128 | x86 AV1 Fast `partial_forward=2` −0.37%, `=1` −0.12%; VP9 Fast −0.05% |
| 5ae6b42 | exact proven-zero bounded AV1/VP9 raster forward `av1_forward_dct_raster_unless_zero` (16/32) | all | row output ≤ line L1 + rounding (3/7, `range_probe` test); for VP9 to wire with its deadzone |
| f8aba61 | AV1 directional zone 2: above part one interpolation run per row | scalar | Jetson 16x16 729 → 475 ns, 32x32 2733 → 1391, 64x64 10681 → 4650; exact |
| av1-angle-simd | AV1 directional `Dsp::av1_intra_predict_angle`, all zones: byte 2-tap runs, zone-2/3 column runs + 8x8 register transposes | all | Jetson NEON vs old scalar, ns, 8/16/32/64: z1 92/185/340/874 → 66/100/199/699, z2 189/477/1396/4654 → 170/299/707/2305, z3 185/526/1730/5930 → 61/118/357/1398 (4x4 ≈ unchanged); AV1 airport key −21.5% Ir |
| av1-angle-simd | AV1 smooth (per-ISA u16 lanes) and Paeth (generic `I16FilterLanes`), `Dsp::av1_intra_predict` | all | Jetson NEON vs scalar, ns, 8/16/32/64: smooth 86/196/697/2768 → 41/119/390/1396, Paeth 86/206/734/2744 → 51/136/487/1842; airport key −8.1% Ir |
| 376d1c4 | NEON H.264 forward 4x4 in 16-bit lanes (two blocks per vector); 8x8 column pass widens after its first butterfly | NEON | 4x4 x16 247 → 144 ns; H.264 Fast (then trellis-only) crowd QP 39 Jetson −0.60% instr / −0.75% cycles (jperf), identical |
| 27af47d | AV1 filter intra patch kernel, `Dsp::av1_intra_predict_filter` | all | NEON 1.4× (4x4) to 2.1× (16x16) over scalar |
| 92614e1 | nc-av1 filter intra through the Dsp entry (encoder and decoder) | — | identical streams with the key-intra tools on |
| c871d18 | AV2 directional runs as NEON byte kernels (u16 2-tap; 4-tap as split-sign u16 sums) | NEON | old generic NEON runs were 0.3–0.9x scalar; now luma 1.3–2.3x; Jetson AV2 −1.1% |
| 3a44e9c | HEVC forward skips proven-zero 8-column groups (`hevc.forward_zero_columns`, default on since fccf21f) | all | Jetson HEVC Fast −0.9 to −1.8%; byte-identical in 48/48 checks |
| 2ff9a2c | AV1 trellis reuses trial coefficients (no second forward transform) | — | Jetson AV1 Default −0.4/−0.7% (q180/q120); x86 −0.5% |
| 0ba91c5 | H.264 trellis nearest level in integers (no libm `round`) | — | x86 H.264 Default −1.9%; Jetson −0.4% |
| f20282f | branch-free `Candidates::around` (shared trellis) | — | Jetson Default H.264 −1.0%, AV1 −0.7%; x86 +0.27/+0.09% Ir (fewer mispredicts) |

The AVX2 deblock, inverse and CDEF kernels are Astra's archived drafts, reviewed and
registered (inverse: single-weight products moved from `vpmulld` to `pmaddwd`).
The archived-AVX2 notes in `astra-vp9-*.md` / `astra-a7.md` are superseded.

## VP9 interpolation: one exact scheme for every table

`vp9_mc_simd/driver.rs` dispatches on a per-table tap-sign layout (`layout::ALTERNATING`
for regular/sharp, `OUTER` for smooth, `BILINEAR`); unit tests check every phase
against its layout. Accumulation no longer depends on tap order:
- NEON/SIMD128: positive and negative magnitude products in separate u16 sums,
  saturating difference (= clip at 0), round/shift/saturating narrow.
- AVX2: `pmaddubsw` pair sums added modulo 2^16 with an offset (16384) that maps
  every table's sum window into u16; shift, saturating offset removal, pack.
  Tests: `pairs_fit_i16`, `offset_window_holds_every_sum`.
A new table only needs a layout entry (and must pass those tests). One out-of-line
body per layout (`by_width`) keeps 4x4 NEON calls as fast as the old inlined code.

## Notes on the later kernels

- `lpf_bytes` holds the packed-byte loop-filter lanes (traits, ISA impls, masks'
  building blocks, tile load/store, the libvpx/libaom narrow filter) shared by
  VP9 (`vp9_loop_filter/packed.rs`) and AV1 (`deblock/av1_packed.rs`). AV1's
  6/8/14-tap smoothing is a clamped sliding box plus a centre box; 4-line
  remainders run on a padded copy; tiles leaving the plane or `blimit > 254`
  take the scalar (batched) kernel. `check_av1_deblock` is the checkasm test.
- `vp9_quantize`: the existing H.264/HEVC/AV1 quantizers cannot express VP9's
  deadzone exactly (module docs). NEON uses `sqdmulh` with a 31-bit
  multiplier; the exhaustive unit test proves both reciprocals exact.
- AV2 typed transforms: `av2_txfm/typed_lanes.rs` mirrors `typed.rs` (the
  reference) with dense matrix products on lanes; `check_av2_typed` covers all
  52 (size, type) pairs. The DCT AVX2 path pairs odd-half products
  (`paired.rs`, also the SIMD128 inverse via `i32x4.dot_i16x8_s`); the
  forward row pass stays 32-bit (inputs exceed i16). Every AV2 inverse
  (2026-11-14) takes `i16` coefficients and stores its transposed input, row
  output and residual as `i16` (`I32Lanes::store_sat16` /
  `store_transposed_sat16`); only products and sums are 32-bit.
- Jetson timing procedure used for the 2026-11-09 scoreboard rows (all seven
  rows, rate-matched QPs, core 3): `~/nanocodec-data/work/simd2/jtime.py` on the
  Jetson, QPs from `work/simd2/timing/scan.py` (PC); rows in
  `results/jetson-timing.jsonl`. A/B of two binaries: `work/simd2/ab.py`.
- **Jetson lock (all agents):** `~/nanocodec-data/jetson.lock`, two modes
  (`--help` of either script prints the rules):
  - timing and perf recording take it EXCLUSIVELY through
    `~/nanocodec-data/jetson-timed.sh <cmd>`, which also refuses to start
    when the 1-minute load is above 1.5, warns on stderr when a held run
    passes 10 minutes and prints the held time;
  - builds (and other heavy non-timing jobs) take it SHARED through
    `~/nanocodec-data/jetson-build.sh nice -n 19 cargo build -j3 ...`: builds
    overlap each other but never a timing run, and a timing run waits for
    running builds (builds on other cores still contaminate timings through
    the shared L3 and DRAM bandwidth);
  - post-processing (`perf report` / `annotate`, `addr2line`, result
    scripts) takes no lock and runs under `nice -n 19`.
  Hold the exclusive lock only while recording or timing (one wait reached
  14 min). Timings taken without it are re-run (VP9 and AV2 rows at 5fde251
  were re-run under it and agreed).
- Jetson AV2 gap (2.1× AV1 there vs 1.43× in PC instructions): NEON AV2
  transforms are ~13.6% of Jetson time, but three exact rewrites (lane MLA,
  four accumulators, a 16-bit 8-lane column pass with a guarded narrow row
  pass) each moved encode time by ≤ 1% (column pass −0.6%, guarded row pass
  worse), so they were not landed. The kernels are not the main cause.
- Jetson memcpy/memset (glibc's `__memcpy_generic`): call sites are thin
  (AV2: engine frame copies ~2%, `CdefSource::fill_from` 0.4%, block paths
  ~1.1%; VP9: `predict_inter`, `write_block`, `choose_intra`,
  `extend_borders`). No dispatched copy kernel; `nc_common::copy_row` stays
  the one helper for 4–64-byte rows (8497d16 timed +0.7% on the Jetson, i.e.
  no gain, streams identical).
- Fast-preset push (2026-11-09, profiles in `docs/handoff/engine-cpu.md`):
  rejected a NEON 16-bit HEVC inverse (16x16 −5%, 32x32 +3.6% in the
  bench; `smlal` pairs did not beat the generic `mla` code) and per-MB H.264
  deblock table kernels over 171fe1a (no gain: +0.13% PC instructions, the
  H.264 agent's per-MB tables already removed the dispatch overhead; parked
  in `work/simd2/mbdb-v2.patch`). The half-pel batching idea for
  `Measurer` went to the low-level agent.
- Rejected: an in-place coefficient transpose to drop the 0.6% scratch memset
  of `av1_forward_dct_raster` (the tile swaps cost as much; net −0.17%). The
  real fix is a raster-storing forward kernel (generic and NEON drivers).
- Rejected 2026-11-09 (later batch):
  - HEVC staged rows' ×181 scaling in 16 bits (`2x + sqrdmulh(x, 53/64 Q15)`):
    exact (same output), but Jetson HEVC Fast +0.1% / +0.8% (QP 36 / 47).
    Not a lever: there is no approximation to screen.
  - Folding the HEVC staged16 zero-bound column sums into the row pass:
    +0.7% Jetson HEVC Fast (extra accumulators cost more than the pass saved).
  - Gradient gate in front of coding `partial_forward`: +5% instructions.
  - AVX2/SIMD128 16-bit H.264 8x8 forward rows: slower than the 32-bit code.
  - AV1 directional through AV2's 2-tap run kernels (`av2_intra` run2):
    0.3–0.9× the auto-vectorised scalar runs on NEON, no consistent AVX2
    gain. AV1 directional stays scalar (`nc_dsp::av1_intra` docs).
- Trellis profile (2026-11-09, Jetson Default crowd 720p, trellis on): the
  trellis's own code is ~11.5% (AV1) / ~12.8% (H.264) of P time; the rest of
  its overhead is downstream coding of the new levels. Kernel-shaped is only
  candidate building (~2% / ~4.4%: scan gathers, nearest level, distortions);
  the DP and `level_rates` (context-dependent CDF pricing) are not. Both
  codecs already run it on the coded block only. A SIMD candidate kernel was
  skipped: exact f32 needs f64 squares (2 NEON lanes) and blocks are 16–64
  coefficients, so ≤ ~0.5% left after the three scalar landings above.
  Profiling scripts: Jetson `work/simd2/trelprof.sh`; source-line
  attribution via `perf annotate` + one batched `addr2line -a -i` call.
- Gotchas: `land_guard` flags insertions adjacent to a recent upstream hunk
  (move them, or name `Reverts:` when deliberate); identity bases must be
  rebuilt after every rebase (`work/simd2/mkbase.sh`).

## Next (by value)

- VP9 and AV2 Jetson profiles are now dominated by codec logic (handed to the
  VP9 and AV2 agents); the remaining kernel-side candidate is VP9 NEON
  quantize, which is load-stall bound (see 33fc7bc).

- Task list A6 (SIMD128 CDEF direction) already exists: SIMD128 uses the
  generic `direction::find_dir::<I16x8>`.
- Timing on a quiet host was never available; all x86 numbers are callgrind plus
  noisy `--bench`. NEON timings are Jetson core 3.

## AV1 directional prediction (av1-angle-simd, 2026-11-09)

The zones are written once in `intra_prediction/directional.rs`, generic over
`DirectionalKernels` (`run`: one-weight 2-tap run; `store_transposed`: column
tile to rows); each ISA in `av1_intra/{avx2,neon,simd128}.rs` instantiates
`predict_angle_with` under its target feature, so the whole chain inlines.
Per zone on the Jetson (core 3, ns, NEON vs the auto-vectorised scalar of the
same code): zone 1 runs equal scalar except 32x32 (996 vs 199: scalar
vectorises badly at that length), zone 3 1.5–2.3x (the register transpose),
zone 2 1.0–1.9x. The hand runs take their tail as one overlapping 8-sample
step rather than scalar samples; zone-2 column runs start at a multiple of 8
rows (the edge line has a 7-sample lead) so they are whole steps. Zone 2 at
8x8 takes the column path (NEON 210 → 170 ns at 129 degrees, 247 → 129 at
157); 4x4 stays per sample (runs under a vector step). 4x4 is ~equal to the
old scalar (zone 2 102 vs 94 ns, zones 1 and 3 faster).

## AV1 smooth and Paeth (av1-angle-simd, 2026-11-09)

`Dsp::av1_intra_predict` takes every square AV1 mode: smooth and Paeth go to
`av1_intra::smooth_paeth`, oblique directions to the directional kernel, DC/V/H
stay scalar. A first smooth over the generic 32-bit accumulators measured
0.6–0.9x of the (restructured, auto-vectorised) scalar on the Jetson, so smooth
is per ISA in unsigned 16-bit lanes: `v = wy·top + (256−wy)·bottom` and
`h = wx·left + (256−wx)·right` each fit u16, and smooth's `(v+h+256)>>9` is
`(⌊(v+h)/2⌋+128)>>8` (NEON `vhaddq_u16` + `vrshrn`; AVX2/SIMD128 rounding
average minus the carried bit). Now 1.5–2.8x scalar from 8x8; 4x4 smooth stays
scalar (equal). Paeth is generic on `I16FilterLanes` (masks and blends), 4x4
two rows per vector: 1.5–1.7x.

## H.264 encoder kernels on the Jetson (av1-angle-simd, 2026-11-09)

H.264 Fast (then the Default without trellis) self profile (Jetson perf, crowd QP 39, 150 f, head 3d2bd6f1):
`decide_inter_leaf` 6.3%, `subpel<16>` 4.3%, CABAC `write_residual` 3.9%,
`code_macroblock` 3.7%, `variance<16>` 3.5%, `sad_grid_best_64x64` 3.3%,
`sad_4x4_macroblock` 3.2%, `h264_forward_8x8` 3.1%, `h264_forward_quantize_mb`
2.9%, deblock luma 2.7% / chroma 1.6%, `sad_scan_16x16_even_rows` 2.4%, memcpy
2.2%, `h264_luma` MC 1.7%. No hot kernel is scalar: SAD/SATD/variance/sub-pel
(dotprod)/MC/residual are 4-25x scalar. Weak NEON kernels by checkasm ratio:
`h264_quantize_4x4` / `_8x8` (1.0x: 32-bit products on `i32` buffers; a
16-bit form would need `i16` coefficient storage through nc-h264, and the
shared quantiser also serves HEVC with unbounded inputs), `h264_inverse_4x4`
(1.3x), `h264_forward_4x4` (1.3x, fixed in 376d1c4).

Tried and dropped (exact, identical streams, judged by `tools/dev/jperf.py`
instructions and cycles, H.264 Fast (then trellis-only) QP 39, crowd + bodycam_bc1, 60 f):
- quantising the 8x8 macroblock forward straight from the column-pass
  registers (no coefficient store/reload): +0.13% instructions, cycles worse
  (register pressure; the quantiser loads its factor table either way);
- a whole-macroblock vertical-edge luma deblock kernel (three 8x8 tiles
  transposed once for all four edges instead of each edge's own tile): bench
  613 → 571 ns per fully filtered macroblock, but encode +0.8% instructions;
  gated to macroblocks with 3+ filtered vertical edges it was instruction-flat
  and +0.9% cycles. Most filtered macroblocks have one or two vertical edges.
  `h264_deblock_mb_luma` / `_intra` stay in the checkasm bench for the next try.
What is left in kernels is small (each candidate under ~0.5%); the large
H.264 shares are decision and control code (h264-exact agent).

## VVC ALF kernels (vvc-alf-simd, 2026-11-10)

Worktree `~/nanocodec-data/worktrees/vvc-alf-simd`, target
`~/nanocodec-data/targets/vvc-alf-simd`, evidence `~/nanocodec-data/work/vvc-alf-simd`:
`identity.sh BASE CAND` (4 quick clips x QP 30/42 x {alf 0, alf 1, alf 1 + CTU 32},
30 frames: stream hashes and our decoder's output hash), `cost.py BIN:ALF ...`
(`tune.instruction_cost`), `hot.py CG FN` (per-instruction self cost of one
function from a `--dump-instr=yes` callgrind file). Jetson copies under the same
path (`bins/`, `jperf13-*.txt`, `jdec.txt`, `bodycam13.perf`).

`nc-dsp/src/vvc_alf/` (scalar reference in `mod.rs`; `avx2.rs`, `neon.rs`,
`simd128.rs`; checkasm `check_vvc_alf.rs`; benches in `bench_filters.rs`):

| Kernel (`Dsp::`) | What | SIMD scheme |
|---|---|---|
| `vvc_alf_filter_row` | one row of the 7x7 diamond, coefficients per 4x4 block, shift 7 or 10 | AVX2: tap pairs interleaved for `vpmaddwd`, a block's coefficient pair broadcast per 128-bit half; NEON: `smlal` by lane per block, `vaddl` for a + b; SIMD128: `dot_i16x8` |
| `vvc_alf_laplacians` | §8.8.5.3 subsampled Laplacians of a grid row, as 4-column group sums | rows picked per lane (checkerboard), abs, horizontal adds; NEON `st4` |
| `vvc_alf_classify` | class + transpose index of a row of 4x4 blocks from group sums | 32-bit lanes, tables by byte shuffle; NEON `ld4` |
| `vvc_alf_samples` | 16 statistics samples (every 4th column): tap sums in coefficient order + error | `ld4` / shuffle deinterleave, 8x8 transposes, per-sample byte shuffle by transpose index |
| `vvc_alf_gram` | packed upper triangle of a class's 13x13 Gram matrix | AVX2 `vpmaddwd` on sample pairs; NEON `smlal` by constant lane; SIMD128 `dot_i16x8` on pairs |
| `vvc_alf_dot` | 96-term i32 x i32 -> i64 (the decision) | `vpmuldq`, `smlal` s32, `extmul` |

Clipping: the fixed sets use clipping index 0, the identity for 8 bit, so the
filter takes unclipped sums. Signalled (APS) filters with clipping need a
clipped variant of `filter_row` (and chroma 5x5 when chroma ALF exists).

nc-vvc `alf.rs`: the set decision is exact integers (the old f64 code only ever
summed integers below 2^53, so streams are byte-identical); each class
evaluates its distinct filters once (`FilterPlan`); statistics samples are
counted per class, then written once into per-class runs; per-set
coefficient tables; our decoder classifies only runs of enabled CTBs
(`Analysis::new(.., Some(decisions))`).

Results (streams byte-identical with `vvc.alf` 0 and 1, CTU 64 and 32, x86 and
Jetson; our decoder's output identical):

| | old scalar ALF | now |
|---|---|---|
| host P instructions, COST_CLIPS (alf=0: 166.1M / 165.1M at HEAD) | 388.3M (+133.8%) | 204.0M (+23.6%) |
| host key instructions | +14.0% | +2.6% |
| Jetson cycles, 30 f encode, crowd 720p QP 36 (vs alf=0) | +62% | +22.2% |
| Jetson cycles, 30 f encode, bodycam_airport | +144% | +50.7% |
| Jetson decode cycles, ALF stream vs alf=0 stream, crowd / bodycam | +125% / +264% | +36.6% / +67% |
| host decode instructions, crowd 10 f | 2413M | 1006M (alf=0 stream 895M) |

Where the rest goes (Jetson bodycam, cycles): Gram 11.2% (37 `smlal` per
sample: the quad-granular upper triangle), filter row 8.4%, ALF scalar code in
`code_picture` ~5%, samples 3.9%, Laplacians 1.9%, classify 1.1%, dot 1.1%,
apply 0.9%, plus the padded picture copy. Host crowd per frame: filter 8.3M +
3.4M row overhead, Analysis::new 6.0M, Gram 5.8M, samples 5.3M, dot 4.1M,
decide scalar ~10M.

Next (by value):
- Not exact, for the VVC quality agent: statistics sampling (`STATS_ROW_STEP`
  2 -> 4 halves Gram + samples + decide, ~half the encoder ALF cost on the
  Jetson); a gate skipping statistics and filtering on all-skip CTBs (static
  scenes alternate ALF on/off per frame because the reference is already
  filtered: static_chirla 170/204 CTBs on, then 78, 183, 75, ...).
- NEON Gram column-major (8 samples per vector, exact upper triangle: ~23
  `smlal` per sample instead of 37) after an in-kernel 16x8 transpose.
- A 4-row filter kernel (block row): coefficient vectors and the per-call
  checks once per 4 rows (~1-2M per 720p frame on the host).
- Decoder: filter only, so the padded copy could cover only enabled CTB rows.

## H.264 Fast kernels on the Jetson (h264-simd2, 2026-11-10)

Worktree `~/nanocodec-data/worktrees/h264-simd2`, target `~/nanocodec-data/targets/h264-simd2`,
evidence `~/nanocodec-data/work/h264-simd2` (host `ident.sh A B`: 96 streams, six codecs,
Default + Fast presets; `ship.sh NAME [REV]` builds nanocodec + nc-checkasm on the Jetson into
`work/h264-simd2/bin/NAME{,-ca}`; Jetson `jp.sh BIN...` (jperf, H.264 Fast crowd QP 39 /
bodycam QP 45, 150 f), `jt.py` (time vs openh264), `jprof.sh` + `report.sh` (perf self time),
`ident.sh` (same 96 streams on NEON, run under `jetson-build.sh`)).

All exact (checkasm NEON/AVX2/SIMD128, identity 96/96 on host and Jetson). Jetson cycles,
H.264 Fast, jperf min of 5 rounds, crowd / bodycam:

| commit | change | cycles |
|---|---|---|
| f4656c16 | H.264 deblock on 16 byte lanes (`deblock/h264_bytes`): a whole luma edge per pass, both chroma planes per pass (`chroma_pair`); exact byte forms for decisions, weak p1/q1 and bS 4 non-strong p0; delta and strong sums widened in the lane trait. NEON, SSE4.1, SIMD128. Fully filtered luma MB 613 → 342 ns | −2.2 / −3.4% |
| a94f4e1c | NEON dotprod `variance_energy` (16x16 1.19x `variance`, was ~2.8x); SATD last Hadamard stage as one pairwise max (`|x+y|+|x−y| = 2 max(|x|,|y|)`) | −0.2 / −0.7% |
| a94f4e1c | NEON dotprod `sad_scan_16x16_even_rows` (4 positions per batch, two udot chains each; x33 225 → 179 ns) and `sad_grid_best_64x64` (udot, one pairwise add per block row; 250 → 224, even 168 → 157) | −1.4 / −1.7% |
| d2b9634f | `Dsp::block_sums` (own sum + sum of squares; NEON 2 udot / 16 samples); `psy::ac_energy` uses it instead of variance against zeros | −0.4 / −0.8% |
| total | | ≈ −4.1 / −6.2% |

Why udot helps: on the A78 `uadalp` issues on one vector pipe, `udot` on both; abd + udot
is the same op count but balanced, and the 4-byte groups match the 8x8 halves, so result
extraction is one `addp`.

Tried and dropped: udot 4x4 quadrant SADs (`sad_quads_8x8_row` / `sad_4x4_macroblock`):
bench 60 → 66 ns for the macroblock form (whole-vector stores feeding scalar reads), encode
worse than without it. x86 SATD keeps `phaddw` (the max trick saves little there).

Grid kernel annotate (before): time is in the SAD loop's loads (reference misses on the first
positions of each SB), not the epilogue; the remaining lever there is prefetching the next
SB's window (control code in `nc_analysis::motion`, not a kernel).

Next: fused whole-sample measure + psy energy (`variance_energy` is now cheap; engine agent's
call site in `decision.rs`); SATD 8x8 for x86 with the max trick through `pmaxsw` on shifted
pairs; deblock decisions could skip the transpose back when only p0/q0 change (vertical
luma normal filter writes p1..q1 only).

## Shared search, AV2 decode and browser input (astra-kernels, 2026-11-11)

Baseline `dae8974b`; worktree `~/nanocodec-data/worktrees/astra-kernels`, evidence
`~/nanocodec-data/work/astra-kernels`. Builds use separate targets and at most
four jobs. The Jetson source/targets are `astra-kernels-base` and
`astra-kernels-candidate`. Timing runs use the machine's shared lock.

Implementation:

- `Dsp::sad_grid_best_x4_at` evaluates four complete 85-block hierarchy grids.
  NEON dotprod shares each source load across the four positions; the other
  ISA tables fall back to their existing single-candidate kernel four times.
  Both exact and even-row SADs retain candidate order, including ties. The
  shared `nc-analysis` window groups candidates without reordering, finishes
  leftovers singly, and retains its centre-first early exit before batching.
  The NEON accumulation loop has no register spills.
- NEON's 16x16 even-row scan processes eight candidates with one accumulator
  each, replacing four candidates with two accumulators each. Checkasm covers
  batch boundaries and short tails as well as the 33-position window.
- AV2 reconstructs prediction plus i16 residual directly into the destination
  plane through the shared `Dsp::reconstruct_i16`, removing an intermediate
  reconstructed block and its copy. Scalar, AVX2, NEON and SIMD128 kernels
  handle spatially constant DC and sampled residuals, including extreme i16
  values. Its deblocking width tables use register lookups instead of nine
  compare/select steps per table; the relaxed-SIMD lookup is exact because
  every index is in 0..=15 (AV2 uses 0..=8).
- RGBA input conversion has native AVX2 and NEON kernels using bounded unsigned
  16-bit arithmetic. SIMD128 retains its dot products but uses eight pixels
  per batch instead of sixteen to reduce live channel vectors. Browser source
  pictures no longer allocate or extend borders: the shared analyzer copies
  their visible samples and extends its own pictures. Plane copies already
  use bulk row copies; no additional copy kernel was needed.

These are shared DSP/analysis improvements, available to all six codecs.
The AV2 copy elimination applies to its separate prediction/reconstruction
staging buffers. H.264/VVC already use shared residual operations, AV1 has
fused inverse-add, and VP9 adds its residual in place, so these decoders have
no matching intermediate reconstruction copy to remove. VP9's scalar in-place
addition would need a distinct in-place kernel, not a copy into this API.
No presets or coding decisions change. SATD was inspected: NEON already uses
its last-stage absolute-maximum identity; this patch leaves it unchanged.

Measured kernel costs (720p conversion; paired runs):

| Kernel | Baseline | Candidate | Reduction |
|---|---:|---:|---:|
| NEON hierarchy, four even-row candidates | 711 ns | 615 ns | 13.5% |
| NEON hierarchy, four exact candidates | 1063 ns | 897 ns | 15.6% |
| NEON even-row scan, 33 positions | 186 ns | 176 ns | 5.5% |
| NEON RGBA conversion, 500 frames | 959.9 ms | 629.7 ms | 34.4% |
| SIMD128 RGBA conversion, 500 frames, V8 median | 178.0 ms | 145.0 ms | 18.5% |
| AVX2 RGBA conversion, callgrind, 100 frames | 1.925G instructions | 0.321G instructions | 83.3% |

The x86 conversion baseline is the scalar dispatch entry used before this
change, measured against the new AVX2 entry in the same binary. Reproduce
kernel probes with `nc-checkasm`'s `input_cost` example; modes are `rgba`,
`grid`, `grid-all`, `scan`, `satd`, `sad` and `sad_x4`. A third argument
`scalar` selects scalar dispatch. `nc-checkasm --bench` also includes both
four-candidate hierarchy modes.

Whole-command Jetson counters, 30 frames of crowd_mot17_09, minimum of five
interleaved rounds (HEVC QP 32, AV1/AV2 QP 140):

| Command | Instructions | Cycles |
|---|---:|---:|
| HEVC Fast encode | -0.093% | -0.85% |
| HEVC Faster encode | -0.117% | -0.39% |
| AV1 Fast encode | -0.075% | -0.18% |
| AV2 Fast encode | -0.137% | -0.61% |
| AV2 decode | -0.253% | -0.60% |

These are small whole-codec gains, not the kernel percentages above. On x86,
callgrind finds no encoder regression for HEVC Fast/Faster and AV1 Fast
(-0.008% to -0.030%). AV2 decode instructions fall 0.51–0.55% across crowd
and bodycam, Default/Fast. The browser's borrowed-output AV2 decode API under
WASI/V8 takes 8055 -> 7924 ms median for 900 decoded frames (-1.6%, five
paired runs); run variation is material, so this is evidence for this clip,
not a broad decoder throughput claim. The `nc-av2` example `decode_cost`
reads IVF on stdin and reports timing without writing decoded video.

Exactness evidence: 24 native bitstream/reconstruction comparisons (six
codecs, Default/Fast, crowd/bodycam, eight input frames), four 30-frame
NEON bitstreams (the encode rows above), native AV2 decoder outputs against
encoder hashes, and all 30 NEON AV2 output frames against baseline. The
browser-input regression compares borderless and extended-border input
packets for all six codecs. Checkasm includes deliberate constant-block
hierarchy ties across and within batches, duplicate positions, masks,
strides, residual extremes and untouched output padding. Exact changes
need identity/counter evidence, not quality screens.

Checkasm passes 1,220,084 cases each on AVX2, NEON, SIMD128 and
SIMD128 with relaxed SIMD. The relaxed lookup's in-range precondition is
covered by the AV2 scalar comparisons. Full standard-decoder conformance
and the native/browser gates run through `tools/dev/land.sh` when landing.

## Follow-up kernel audit (astra-kernels-next, 2026-11-11)

The retained changes use the shared DSP and existing codec entry points:

- VVC's in-place luma filter now accepts four-line segments, narrow reaches
  1/2, and affine reach 5, as well as the existing eight-line 3/7-reach edges.
  Four-line access reuses HEVC's partial-line sample helpers. Separate dispatch
  entries keep the common eight-line kernel specialised, with its original
  full-width access. The filter equations remain shared across AVX2, NEON
  and SIMD128, with the gathered scalar implementation as the reference.
- The general VVC decoder calls the in-place luma/chroma kernels for interior
  segments. The clamped gather fallback remains for narrow ISP edges and
  partial segments whose full tap window extends outside the visible picture.
- Shared HEVC/VVC sample addressing was independently improved upstream in
  `d399843d` while this work was measured. The landing preserves that upstream
  implementation (one range check per edge) in full, superseding this branch
  originally changing only the signed index arithmetic.
  Public entry points reject overflowing coordinates before calculating offsets;
  a release-profile regression test checks rejection without modifying pixels.
- NEON dot-product variance walks rows once, with independent accumulators
  for each 16-byte column. Its integer sums and outputs are unchanged.
- The shared AV1/VP9 32-point low-frequency transform explicitly prunes the
  graph to its 16 retained outputs on AVX2 and SIMD128. Both 16- and 32-point
  low-frequency drivers zero only discarded coefficients. The scalar oracle
  still computes the full transform and masks its outputs. The generator
  supports both 32- and 64-point pruning and reproduces `dct.rs` exactly from
  the pinned libaom source. NEON retains its existing narrow graph: explicitly
  pruning it was 2.6% slower in the probe and was rejected.

### Measurements

Baseline: `1a7b9b9c`. Five alternating, locked Jetson runs of the profiling
build's `nc-checkasm --example kernel_cost`, 100,000 calls per run, pinned to
core 2. Medians below are per-call nanoseconds, including the probe's small
plane reset for edge filters. These are kernel measurements, not whole-codec
speed claims.

| Probe | Baseline ns | Candidate ns | Change |
| --- | ---: | ---: | ---: |
| VVC four-line vertical, long filter | 861.663 | 219.438 | -74.53% |
| VVC four-line horizontal, long filter | 897.790 | 233.793 | -73.96% |
| VVC eight-line vertical, long filter | 214.462 | 215.354 | +0.42% |
| VVC eight-line horizontal, long filter | 198.883 | 198.973 | +0.05% |
| Variance, 64x32 | 164.523 | 157.808 | -4.08% |
| HEVC luma deblock, vertical | 136.499 | 126.638 | -7.22% |
| HEVC luma deblock, horizontal | 136.960 | 130.167 | -4.96% |

The first VVC prototype regressed eight-line filtering; partial-line access
and extended-reach handling are now specialised separately. The final kernel
measurements above are in `jetson-final.log`, from the final source including
coordinate guards and with the full-transform experiment removed, before
rebasing onto the upstream sample-access improvement. The HEVC deblock row
therefore describes the original experiment, not an additional gain attributable
to this landing beyond `d399843d`. The combined VVC helper is rechecked on NEON
and WASM after resolving that overlap.
`jetson-probe.log` and `jetson-v2.log` record the rejected stages.

### Other requested areas

- Full HEVC/VVC 16/32-point transforms: grouped by-element multiply-accumulates
  gave small, mixed results (roughly -1% to +0.5% Jetson time; x86 instruction
  changes -0.7% to +1.4%). Reverted. A worthwhile next experiment would use
  packed input/butterfly storage, with explicit range proofs; replacing the
  already-vectorised multiply loop alone did not deliver a clear gain.
- `sad_quads_8x8_row`: deliberately left to the pre-analysis owner. SATD
  already uses the last-stage absolute-max shortcut; no new SATD change here.
- HEVC motion compensation already has horizontal dot products and a sliding
  vertical window. No additional MC implementation was adopted in this pass.
- HEVC quantisation already fuses its nonzero count. Its public contract permits
  signed-16-bit inputs, despite i32 storage, but products and output storage
  remain 32-bit; packing/widening has to earn its cost. Sign hiding also needs
  scan-dependent information. No quantisation change was adopted.
- H.264, HEVC, AV1, VP9, AV2 and VVC's normal subset decoder already recycle
  released pictures through the shared `PictureRecycler`. VVC's general
  conformance path still allocates in `decoder_blocks/reconstruct.rs` and
  drops released pictures in `decoder_dpb.rs`. That remaining path needs a
  stale-sample audit (partial trees, monochrome and padding) before recycling.

Evidence and bounded probes live under
`~/nanocodec-data/work/astra-kernels-next`. Worktrees and target directories
use the same name, with `-base` for the baseline. The probe accepts `tx16`,
`tx32`, `tx16rows`, `tx32rows`, `low32`, `variance`, `edge4v`, `edge4h`,
`edge8v`, `edge8h`, `hevcv` and `hevch`, followed by a round count.

### Exactness checks

- AVX2, native Jetson NEON, SIMD128 and relaxed SIMD128 each passed
  1,263,284 scalar-comparison cases. Extended VVC cases include both orientations,
  four/eight lines, every legal reach combination, and untouched plane padding.
- Official VVC Main 8-bit conformance remains 9/9 (313 pictures).
- Host, AArch64 and WASM all-target clippy passed; the coordinate-overflow
  regression passed with release overflow checks disabled.
- All 24 paired encode checks (six codecs, Default/Fast, two clips, eight
  720p frames) matched bitstream SHA and every reconstruction frame hash.
  Four existing VVC streams also matched decoded bytes exactly.
- Final x86 profiling-build callgrind: low32 instructions fell 19.11%;
  four-line VVC vertical/horizontal fell 47.69%/46.40%. Eight-line vertical
  rose 8.96%, while horizontal fell 0.24%. On two existing eight-frame crowd
  VVC streams, whole-decode gate-build instructions rose 0.42% (Default)
  and 0.61% (Fast). This is a small retained common-path cost, not a whole-codec
  speedup; the large gain targets the general decoder's four-line segments.
  Evidence: `counts.json`, `identity.json`, `decode-counts.json`.

After rebasing onto `9ae86a7e` and retaining upstream `d399843d` sample access,
native NEON, SIMD128 and relaxed SIMD128 again passed 1,263,284 cases each.
The locked `jetson-rebase.log` probe versus the same original baseline measured
four-line VVC vertical/horizontal at 196.894/192.907 ns (-77.19%/-78.56%);
eight-line at 214.834/198.704 ns (-0.15%/-0.25%); variance at 158.384 ns
(-4.26%). These combined results include upstream work. HEVC deblock measured
-4.48%/-3.11%; its helper change belongs to the upstream commit, not this patch.
