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

## Next (by value)

- VP9 forward transform: `nc_vp9::transform::forward` + `vp9_txfm::forward_line`
  are ~6% of VP9 x86 instructions and still scalar (not yet a dispatch entry).
- Task list A4 (AV1 deblock explicit kernels): AV1 deblock is off by default and
  absent from the AV1 profile — no value now. A6 (SIMD128 CDEF direction) already
  exists: SIMD128 uses the generic `direction::find_dir::<I16x8>`.
- Timing on a quiet host was never available; all x86 numbers are callgrind plus
  noisy `--bench`. NEON timings are Jetson core 3.
