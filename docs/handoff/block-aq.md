# Block AQ: per-block QP and the persistence term

State (2026-11-10): AV1 and H.264 code block quantizer offsets; HEVC, VVC,
VP9 and AV2 still code one QP per frame (`SUPPORTS_BLOCK_QP` false). Both AQ
terms are off by default.

## Pieces

- `nc-encoder/src/aq.rs` (`BlockAq`): a per-8x8-cell offset field, the sum of
  the variance term (`rate.aq_strength`) and the persistence term
  (`persist.*`), pooled per square of the codec's quantizer granularity
  (`CodecBackend::BLOCK_QP_LOG2`: H.264 macroblock, AV1 64x64 superblock),
  clamped to `rate.aq_max_offset`. Rate control budgets the offsets as before
  (`effective_block_offset`).
- `nc-encoder/src/persistence.rs`: per cell, a moving average
  (`persist.memory`) of the motion-search error per sample; offset
  `persist.strength * (log2 error - frame mean)`, minus `persist.still_boost`
  where the stillness detector marks the cell still. Past frames only; key
  frames keep the history.
- AV1 (`nc-av1/src/backend/delta_q.rs`): `delta_q_present`, `delta_q_res` 0,
  no `delta_lf` (AV1 §5.9.17/18), `delta_qindex` at the first block of each
  superblock (§5.11.12). Enabled only when AQ or the stress test is on, so
  AQ-off streams are byte-identical. Verified: ours = dav1d = aomdec per-frame
  hashes over AQ 1–3, qindex 8–250, CBR, cdf_update 0, 3 layers, 9 random seeds.

## Probe (360p15, 300 kbps CBR, AV1, 75–90 frames)

Waterfall, whole frame PSNR-Y / VMAF 0.6.1 / MS-SSIM, then left vegetation
strip (x 0..95) PSNR-Y / VMAF:

| | whole | left strip |
|---|---|---|
| frame QP | 23.60 / 52.89 / 0.9017 | 25.44 / 54.66 |
| variance AQ 1 | 23.48 / 52.22 / 0.9040 | 25.48 / 54.21 |
| persist 2 + still 3 | 23.61 / 51.23 / 0.8996 | 26.69 / 62.74 |
| persist 3 | 23.56 / 49.46 / 0.8967 | 27.60 / 66.47 |

Visually (crops in `~/nanocodec-data/work/persist-aq/png/`) persist restores
the static vegetation's leaf structure; the waterfall, already mush, looks
about the same. persist 2 + still 3 whole-frame VMAF: midnight_sun 58.2 ->
59.6, pan_jaad 66.7 -> 68.3, static chirla neutral. Variance AQ moves bits
away from textured vegetation: the wrong signal for this content.

AV1 texture smoothing on these clips comes mostly from large key-frame intra
blocks, not from CDEF, deblocking, trellis, skip or λ (each toggled: no
visible change). `planner.intra_bias=1200` restores key-frame texture
(waterfall strip +1.1 dB, +5 VMAF) but costs ~1 VMAF on midnight_sun; left
as a parameter.

## Next

Flicker and long-GOP checks, the k 0.1 screen (AV1, persist 2 + still 3),
then block QP for HEVC (cu_qp_delta), VVC, VP9 (segmentation), AV2.
