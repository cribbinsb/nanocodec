# SIMD kernels (simd2, 2026-11-08)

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
  (`avx2_paired.rs`); the forward row pass stays 32-bit (inputs exceed i16).
- Jetson timing procedure used for the 2026-11-09 scoreboard rows (all seven
  rows, rate-matched QPs, core 3): `~/nanocodec-data/work/simd2/jtime.py` on the
  Jetson, QPs from `work/simd2/timing/scan.py` (PC); rows in
  `results/jetson-timing.jsonl`.
- Rejected: an in-place coefficient transpose to drop the 0.6% scratch memset
  of `av1_forward_dct_raster` (the tile swaps cost as much; net −0.17%). The
  real fix is a raster-storing forward kernel (generic and NEON drivers).
- Gotchas: `land_guard` flags insertions adjacent to a recent upstream hunk
  (move them, or name `Reverts:` when deliberate); identity bases must be
  rebuilt after every rebase (`work/simd2/mkbase.sh`).

## Next (by value)

- VP9 Jetson perf (b7622be, crowd 720p q230) after quantize: NEON forward DCT
  32/16/8 ~11%, scalar `intra_pred::predict` 2.9%, `inter_pred::predict` 2.4%,
  the rest codec logic (VP9 agent).

- Task list A6 (SIMD128 CDEF direction) already exists: SIMD128 uses the
  generic `direction::find_dir::<I16x8>`.
- Timing on a quiet host was never available; all x86 numbers are callgrind plus
  noisy `--bench`. NEON timings are Jetson core 3.
