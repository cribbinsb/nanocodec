# Handoff: NEON kernels (Jetson Orin, 2026-11-08)

Goal: bring HEVC/AV1 encode CPU on the Jetson closer to SVT-AV1 M12 `--rtc`.
Every change below is exact: streams and reconstructions are byte-identical
on the Jetson (and on the PC where shared code changed), nc-checkasm passes
on the Jetson, and each change has a scalar-equality unit test. Per-kernel
detail is in [dsp.md](dsp.md).

## What landed

| Commit | Change | Jetson bench (ns, before → after) | Whole encode, 3 rounds vs parent |
|---|---|---|---|
| 3d35cd0 | AV1 inverse 32/64, full and sparse, on 16-bit lanes (`txfm/neon_inverse.rs`) | 32x32 6572 → 2799; 64x64 15965 → 7843; sparse low8/16 2.3–2.9x | AV1 −1.51 / −1.61 / −2.05% |
| fb965c5 | Forward 32/64: immediate rounding narrows, u16 row L1 guard | 32x32 2286 → 2186; 64x64 7076 → 6843 | AV1 −2.10 / −1.70 / −1.52% |
| e4d5ec0 | Forward 16x16 on the 16-bit forward driver | 562 → 403 | AV1 −0.27 / −0.57 / −0.36% |
| f3aba27 | AV1 quantise, 8 lanes (one `vuzp2` for both reciprocal products) | 32x32 1693 → 1474 | AV1 −0.62 / −0.37 / −0.10% |
| dad6b38 | HEVC dequantise, 7 ops per vector (saturating shift replaces the product clamp) | 32x32 937 → 816 | HEVC neutral (+0.23 / −0.02 / −0.14%) |
| 4cc75ce | SAO stats: pairwise byte sums (`vpadal`), byte path also for 32-wide chroma | 64-wide 0.87x → 0.62x of the 8-lane kernel's time; 32-wide 0.63x | HEVC −1.06 / −0.50 / −0.36% |

Encode columns are city / crowd / bodycam. Timing method: Jetson core 3 at
1.728 GHz, 150 frames, native15 QPs (AV1 q195/228/229, HEVC QP 42/47/47,
SVT QP 47/56/56), 3 rotated encode-only rounds of before, after and SVT, with
stream hashes checked on every run. The script is
`~/nanocodec-data/work/neon-tx-timing.py` on the Jetson
(`BEFORE AFTER OUT [av1|hevc]`); rows are in `results/jetson-timing.jsonl`.
Always time against the landed commit's own parent: other agents' default
changes land in between (f959d09 changed AV1 streams mid-series, and the
first quantise timing was confounded by it).

Ratios vs SVT: AV1 Default geomean 1.491 → 1.439 (city 1.734, crowd 1.364,
bodycam 1.259). HEVC Default geomean 1.203 after 4cc75ce (city 1.376, crowd
1.126, bodycam 1.125); that figure includes other agents' HEVC default
changes.

## Range proofs and guards

The 16-bit graphs are exact only within a proved input envelope.
`txfm/range_probe.rs` runs the generated `dct.rs` graphs on outward-rounded
Q40 coefficient intervals. For every node and every equal-weight pre-add it
gives the largest input L1 norm (and, for guard-free paths, the largest
input amplitude) that stays in `i16`.

- Inverse 32/64 (all low8/16/32 graphs): proved L1 limit 23135–23185, guard
  `NARROW_INVERSE_L1_LIMIT = 23000`. It is checked per 8-transform batch
  while loading, in both passes. Above the limit, the exact clamped 32-bit
  graph runs. Real encodes never fall back (0 of 104K–187K batches per clip);
  the bench's synthetic low32 inputs always do.
- Forward rows 16/32/64: proved 32765 / 32762 / 32754, guard 32000.
- Forward 16 columns need no guard: amplitude limit 2047 ≥ 1020 (8-bit
  residual << 2).
- The inverse graphs are generic over `InverseLanes` (the generator emits
  `V::mul_round`). Its blanket impl for `I32Lanes` is plain `#[inline]` on
  purpose: with `inline(always)`, debug builds bloated the scalar 64-point
  frame from 12 to 45 KiB and overflowed an nc-av1 debug test that already
  needs nearly 2 MiB of stack.

## Finding: the remaining gap is hardware width

The NEON transforms are now 16-bit end to end, yet they still bench 2–5x
slower than AVX2 on the 5950X. The Cortex-A78 has two 128-bit SIMD pipes,
against Zen 3's four 256-bit pipes. Several kernels proved throughput-bound
rather than latency-bound: unrolling the HEVC dequantiser 4x gained nothing,
and only removing instructions helped. Further kernel work gives diminishing
returns; remaining savings must come from doing less work (pruned or
skipped transforms, fewer RD evaluations).

## Leftover candidates (not done)

- AV1 `inverse_16` and `forward_8`/`inverse_8` are still `generic::<I32x4>`:
  about 0.7% each of the AV1 profile. Skipped by agreement.
- AV1 dequantise with an all-zero-octet skip: 7–16% slower on the bench's
  dense levels; real levels are sparser, so only whole-encode timing can
  judge it. Not landed.
- SAO stats for widths that aren't a multiple of 16 (partial CTBs) still use
  the 8-lane kernel.

## Where things are

- Worktree `~/nanocodec-data/worktrees/neon-tx` (branch `neon-tx`, landed);
  build dir `~/nanocodec-data/targets/neon-tx`.
- Jetson: source `~/nanocodec-tools/src/neon-tx`, builds of each landed
  commit under `~/nanocodec-tools/targets/vi-<commit>`, timing JSON
  `~/nanocodec-data/work/neon-tx-timing-*.json`.
