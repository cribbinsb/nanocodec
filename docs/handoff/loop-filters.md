# Loop filters (CDEF, HEVC deblocking + SAO, H.264 deblocking)

## State (3f07573)

Callgrind instructions per inter frame, crowd_mot17_09 720p, intra period
300 (AV1 q180, HEVC/H.264 QP36); target 10M per codec:

| Codec | Before (c60b990) | Now | Largest remaining parts |
|---|---|---|---|
| AV1 CDEF | 52.1M | 15.9M | block8 5.6M, block4 3.9M, direction search 2.8M (all SIMD), per-unit glue ~3M |
| HEVC deblock + SAO | 36.5M | 20.8M | SAO stats 11.3M (search frames: 4 classes), luma deblock kernel 3.5M, bS 1.2M, SAO apply 2.5M |
| H.264 deblock | 9.9M | 9.9M (untouched) | luma 3.7M, chroma 2.1M, edge loop |

All changes byte-identical (5 quick clips, two quantisers, intra periods
1/5/60/300) and conformance-clean.

## Next steps (estimates)

- SAO stats in 8-bit lanes (32 per AVX2 step; sums via `psadbw` /
  `vpadalq_u8` / `extadd_pairwise`): a new u8 lane trait for all three
  ISAs, about -5M on HEVC. A combined 4-class pass doesn't pay off on
  AVX2 (32 accumulators spill).
- CDEF 4x4 on AVX2 with all four rows in one I16x16 (a quarter-row load):
  about -1M. A batched `Dsp` call per plane instead of one per 8x8 unit,
  and a cheaper skip test than `ModeInfoGrid::at` per 4x4: about -2M.
- choose_luma filters every row but measures every 4th; a kernel variant
  that writes only the measured rows would halve the trial filter.

## Gotchas

- Build the baseline in a separate CARGO_TARGET_DIR: two worktrees sharing
  one target dir gave a stale "up to date" binary.
- CDEF padding is `i16::MIN` (see `nc-dsp/src/cdef/mod.rs` docs); the
  scalar reference skips it explicitly in the clipping range.
