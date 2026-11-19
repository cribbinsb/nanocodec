# Porting HEVC's VC-1K wins to the other codecs (2026-11-19)

HEVC landed three changes on 2026-11-19 ([hevc.md](../handoff/hevc.md), the VC-1K sections): the
TU16 chroma heuristic off, deblocking offsets +2 / +2, and whole-CU pricing of close-call intra
leaves (`decision.cu_price_intra_lambdas`, engine `cu_pricing.rs`). This note records where the
same pattern exists in H.264, VVC, AV1, VP9 and AV2, what was built, and what it measured.
Branch `port-hevc-wins`; scratch, logs and sets in `~/nanocodec-data/work/port-hevc-wins/`.

Ranking: `nceval.fixedqp ab --clipset` on each codec's six worst VC-1K clips
(`work/vc1k-harvest/vc1k-worst6-<codec>.json`, H.264 `work/rd-depth/vc1k-worst6.json`), matched
QP, J % against the same build's Default, 90 % interval. These rank ideas only; adoption is the
pool screen.

## 1. Stronger deblocking

New parameters (all default 0, so streams are unchanged until a preset sets them):
- `h264.deblock_alpha_offset`, `h264.deblock_beta_offset`: `slice_alpha_c0_offset_div2` /
  `slice_beta_offset_div2` (§7.4.3); the slice header and the shared filter already carried them.
- `vvc.deblock_beta_offset`, `vvc.deblock_tc_offset`: `pps_luma_beta_offset_div2` /
  `pps_luma_tc_offset_div2` (§7.4.3.5; chroma inferred equal). The encoder's filter
  (`filter.rs` `Offsets`) indexes β and tC at the offset QP; our own fast decoder now reads the
  two varying PPS fields (block QP, offsets) and requires the rest to be the PPS our encoder writes.
- `av2.deblock_delta`: the frame header's two-bit per-channel deltas (−2..1, units of
  `DF_DELTA_SCALE` 8 qindex) on every filtered channel.
- AV1 and VP9 already had a level multiplier (`av1.loop_filter_level_scale`,
  `vp9.filter_level_scale`).

Conformance (`tools/ci/landing_conformance.py --param ...`): VVC β +2 / tC −3 21/21, H.264
α +2 / β −3 33/33, AV2 delta +1 23/23 bit-exact in every decoder.

| codec | candidate | worst six J [90 %] | PSNR | VMAF | MS-SSIM |
|---|---|---:|---:|---:|---:|
| H.264 | α/β +1 / +1 | +0.1 [-0.1, +0.4] | -0.3 | +0.4 | +0.1 |
| H.264 | α/β +2 / +2 | +0.2 [-0.1, +0.5] | -0.4 | +0.9 | -0.1 |
| VVC | β/tC +1 / +1 | -0.9 [-1.3, -0.5] | -1.3 | -1.2 | -0.3 |
| VVC | β/tC +2 / +2 | -1.7 [-2.2, -1.2] | -2.8 | -0.6 | -1.3 |
| AV1 | level × 1.25 | -0.4 [-0.7, -0.1] | -0.6 | -0.1 | -0.4 |
| AV1 | level × 1.5 | -0.7 [-1.1, -0.3] | -1.3 | -0.1 | -0.6 |
| AV1 | level × 2 | -0.7 [-1.3, +0.0] | -1.6 | +0.1 | -0.7 |
| AV1 | × 1.5, sharpness 2 | +0.4 [+0.2, +0.8] | +0.5 | +0.5 | +0.1 |
| VP9 | level × 1.25 | -1.6 [-2.1, -1.1] | -1.6 | -1.5 | -1.5 |
| VP9 | level × 1.5 | -1.3 [-2.0, -0.7] | -1.5 | -1.0 | -1.5 |
| AV2 | delta +1 | -0.5 [-1.0, +0.1] | -0.9 | +0.1 | -0.9 |

Pool (CBR, k 0.1, draw 2026-11-19, same binary with the parameter against without):
- VP9 level × 1.25: L1 +0.57 % [-0.27, +1.50], L2 +0.45 % [+0.19, +0.71]: worse; rejected.
- VVC +2 / +2: L1 -0.08 % [-0.83, +0.67], L2 +0.22 % [-0.04, +0.47]; stopped before L3 once HEVC's
  +2 / +2 had failed its final-check and was reverted (784ba2ade); rejected.
- H.264 (no gain on the six clips) rejected; AV1 × 1.5 and AV2 +1 held, not screened.

Every parameter stays at 0 / 1 in every preset: the VC-1K gains did not carry to the pool.

## 2. Transform-size caps and biases

HEVC's lesson: a heuristic that forced 16x16 inter transforms where an RD tree would keep 32x32
cost J on flat phone video. Where each codec stands:
- H.264: inter macroblocks with luma always take the 8x8 transform (the larger); 4x4 only by RD
  (`h264.transform_size_rd`, Slow). Nothing biases smaller.
- VVC: a CU is one transform unit (implicit split only past `MaxTbSizeY`); no inter transform
  tree, so no split heuristic. The one cap is `vvc.tx64` 0 (64x64 CUs as four 32x32).
- AV1: the inter split is an RD trial (`av1.inter_tx_split`, energy gate 0.25 λ, biasing to the
  larger size); `av1.ceiling_tx_split` splits 64x64 only past qindex 255 (λ scale ≥ 2), never at
  fixed QP; `av1.inter_tx_split_concentration` is off.
- AV2: RD split with a minimum-levels gate (`av2.inter_split_min_nonzero` 4, biasing larger).
- VP9: Default searches up to 32x32 by RD; Veryfast's inter cap was lifted on 2026-11-18.

## 3. Whole-CU pricing for VVC

`CodecBackend::begin_cu_trial` / `cu_trial_cost` / `undo_cu_trial` / `end_cu_trial` for VVC
(`crates/nc-vvc/src/backend/cu_trial.rs`). A trial notes the CU's reconstruction (three planes),
its motion-grid cells, the HMVP history list and affine models (`MotionGrid::save_cu` /
`restore_cu`), the item list, the quantization group, the cached predictors and the P-picture
intra count; the cached luma prediction is dropped at begin and undo. The price is the three
planes' squared error (chroma weighted by λ / λ_chroma) plus λ times the CU's bits, priced by
the slice writer's own syntax walk: `syntax::block` is now generic over `coeff::Bins`, so the
same walk writes (CABAC) or prices (`BitCost`, at the slice's initial contexts). Only square CUs
are tried (rectangular ones come only from `vvc.mtt`, off). `vvc.trial_full_intra` 1 gives intra
CUs coded in a trial the key pictures' direction search (HEVC's `hevc.trial_full_intra`).

Conformance with `decision.cu_price_intra_lambdas` 0.1 (and with `vvc.trial_full_intra` 1):
21/21 bit-exact. Instructions (gate build, 30 frames, QP 36; Johnny / KristenAndSara /
WestWindEasy 720p): +0.00 / +0.06 / +1.16 %.

| candidate | worst six J [90 %] | PSNR | VMAF | MS-SSIM |
|---|---:|---:|---:|---:|
| intra leaves 0.05 | -0.3 [-0.5, -0.0] | -0.0 | -0.4 | +0.0 |
| intra leaves 0.1 | -0.2 [-0.4, +0.1] | +0.0 | -0.6 | +0.1 |
| intra leaves 0.2 | -0.4 [-0.7, -0.1] | -0.1 | -0.9 | -0.1 |

AV1 was not built: its encoder writes each block's symbols into the range coder as it codes and
adapts the CDFs at once, so a trial must snapshot and restore the writer, the whole CDF context,
the mode-info, CDEF-map, coefficient and transform-size context grids, the segment, delta-q and
CDEF-index state. Left in the ideas ledger.
