# Chroma policy (2026-11-10): one luma/chroma balance for every codec

Worktree `~/nanocodec-data/worktrees/chroma-policy`; frozen binary, scripts and logs in
`~/nanocodec-data/work/chroma-policy/` (`bins/pol1`, `policy_chain.sh CODEC...` = staged
TRAIN J_real of `chroma.policy=1` vs Default, `logs/pol-<codec>.{log,json}`; `logs/vvc-c3.*`
is the constant-offset VVC probe).

Mark's decision: chroma vs luma allocation is one engine-level policy across codecs, matching
industry norms. The design decision is in [ARCHITECTURE.md §6.4](../ARCHITECTURE.md#64-quantisation-and-rd);
the code is `nc_encoder::chroma_policy` (registered `chroma.policy`, `chroma.offset`).

## Reference encoders at their real-time defaults (8-bit 4:2:0)

"Finer" = chroma step below luma's, in H.26x QP units (6 = 2x step). [S] read in the source
on disk (`anchors/*/src`, `work/svt-src`, `work/h266/vvenc`); [M] from documentation/memory
(x264, x265, VTM are not on disk; GPL code was not read).

| Encoder | Default chroma offset / map | Chroma RD weight | Chroma at QP 37-45 |
|---|---|---|---|
| x264 veryfast (our context anchor) | `--chroma-qp-offset` 0; psy-rd (subme >= 6, i.e. `fast`/`medium`) moves it to -2 [M]; H.264 Table 8-15 | 1, or 2^((QP-QPc)/3) with psy [M] | 4-8 finer (table alone) |
| x265 superfast | `cbqpoffs`/`crqpoffs` 0, HEVC Table 8-10 [M] | 2^((QP-QPc)/3) [M] | 3-6 finer |
| VVenC (`lowdelay_faster`, simple API) | PPS offsets 0; JVET CTC table `17 22 34 42 -> 17 23 35 39` (`vvencCfg.cpp:457-468`); QPA (on by default) adds a per-picture chroma offset giving back about half (`BitAllocation.cpp:629-656`) [S] | 2^((QPy-QPc)/3) (`EncCu.cpp:264-282`, `RdCost.cpp:290`) [S] | table 1-3 finer; with QPA about 0-2 finer |
| VTM / JVET SDR CTC | same CTC table, `CbQpOffset` = `CrQpOffset` = 0 [M] | 2^((QPy-QPc)/3) [M] | 1-3 finer |
| SVT-AV1 M12 `--rtc` | `delta_q_u/v` 0 (`enc_settings.c:1027-1034`); RTC CBR keeps them (`rc_process.c:858-862`) [S] | none: Y+Cb+Cr SSD summed (`rd_cost.c:1416`); chroma RDOQ rdmult 10/16 inter (`full_loop.c:1010-1013`) [S] | equal |
| libaom rt | `enable_chroma_deltaq` 0 (`av1_cx_iface.c:303`); on it gives +2 (coarser) [S] | plain RDCOST [S] | equal |
| libvpx VP9 rt | uv deltas 0 (`vp9_quantize.c:292-310`), shared tables [S] | plain; trellis chroma rdmult 5/8 inter [S] | equal |
| AVM v1.0 | chroma deltas forced 0 (`av2_quantize.c:525-536`) [S] | plain RDCOST [S] | equal |

## Our codecs before the policy (Default)

| Codec | Chroma quantiser | Chroma in RD | Chroma rounding / trellis |
|---|---|---|---|
| H.264 | `h264.chroma_qp_index_offset` -3 on Table 8-15: 5-8 finer at QP 37-45 | trellis λ x `quant.trellis_chroma` 0.25 x step ratio² | `h264.eliminate_chroma_ac` 3.9, `inter_zero_chroma_scale` 1 |
| HEVC | `pps_cb/cr_qp_offset` -3 (Fast -3) on Table 8-10: 4-8 finer | trellis λ x 0.25 (no step ratio) | `hevc.chroma_inter_rounding` 128/512 (luma's) |
| VVC | SPS table = HEVC Table 8-10 (`vvc.chroma_qp_offset` 0): 3-6 finer | chroma λ / 2^((QPy-QPc)/3) (HM's; intra, SAO, trellis) | trellis / DepQuant chroma 0.25 |
| AV1 | `av1.chroma_delta_q` -32 qindex (Fast -24), faded to 0 by noise sigma 2, re-derived on keys: about 5 finer | trellis λ x 0.25 x step ratio² | `inter_chroma_rounding_q7` 48 |
| VP9 | `vp9.chroma_delta_q` -8 qindex: about 1.5 finer | residual drop weighs chroma SSE x4 (`vp9.chroma_sse_weight`) | `vp9.chroma_rounding` 2 (nearest, 1/2 step; luma 1/4) |
| AV2 | `av2.chroma_delta_q` -16 (about 4 finer), noise-faded, moved up to ±16 by the previous frame's luma-chroma PSNR gap (`chroma_delta_gap_slope` 2, pivot 10 dB) | weight from the previous frame's MSE ratio x 0.67 (`chroma_weight_adapt`), else step ratio² | trellis λ x 0.25 x weight |

Every one of ours codes chroma finer than its codec's reference encoder. Each offset was
tuned by J_real, whose PSNR-YUV term (6:1:1) gives chroma a quarter of a headline metric;
chroma bits are cheap, so it keeps rewarding finer chroma.

## Luma and chroma PSNR against each codec's reference (720p CBR 600, 150 f, one key)

`(PSNR_U + PSNR_V)/2 - PSNR_Y` in dB, three clips (bodycam_bc1 / crowd_mot17_09 /
pan_jaad_0223), full gate; measured with a small script over `nceval.realuse.Runner` (Runner points, no YUVs).

| Codec | ours: C-Y gap (mean) | reference | ref: C-Y gap (mean) | ours Y / ref Y (mean) |
|---|---|---|---|---|
| H.264 | 14.55 / 10.47 / 13.77 (12.93) | x264 veryfast | 14.17 / 10.44 / 13.51 (12.71) | 29.29 / 28.19 |
| HEVC | 13.57 / 9.59 / 12.96 (12.04) | x265 superfast | 12.22 / 8.54 / 12.11 (10.96) | 30.75 / 30.57 |
| AV1 | 14.53 / 10.90 / 14.66 (13.36) | SVT-AV1 M12 rtc | 11.59 / 8.33 / 13.26 (11.06) | 30.84 / 29.83 |
| VP9 | 13.46 / 9.67 / 14.13 (12.42) | libvpx rt cpu7 | 9.56 / 7.17 / 11.41 (9.38) | 30.64 / 29.63 |
| VVC | 12.79 / 9.08 / 12.41 (11.43) | VVenC (Fable, fixed QP 42-52, 90 f) | about 1-1.5 dB below ours at equal QP | |
| AV2 | 14.34 / 8.96 / 14.40 (12.57) | AVM (equal qindex, as SVT/libaom) | not run (AVM has no CBR path in the harness) | |

Against the reference of the same codec ours keeps 0.2 (H.264), 1.1 (HEVC), 2.3 (AV1) and
3.0 dB (VP9) more chroma over luma; VVC about 1-1.5 dB (Fable's fixed-QP probe; `vvc.chroma_qp_offset`
+3 matches VVenC's gap). The colour clips (FoodMarket, Tango, BarScene, 1280x672, CBR 600,
frame 60, H.264 / AV1 / VVC, policy off vs on) show no visible colour loss: saturated reds
and skin keep their hue and edges; the differences are luma texture.

## Screens: the policy vs each Default (staged TRAIN J_real, k 0.1, dCPU 0)

`chroma.policy=1` (and `chroma.offset`), frozen `bins/pol1`, `logs/pol[-1]-<codec>.log`.
Last stage reached; train-stage BD of the J terms where it got there (+ is worse).

| Codec | offset 0 | offset -1 | TRAIN PSNR-YUV / NEG / MS-SSIM (offset -1) |
|---|---|---|---|
| AV1 | TRAIN **-0.3% BETTER**, pulse +0.12 dB | TRAIN **-0.4% BETTER**, pulse +0.11 dB | +2.9 / -2.1 / -1.9 |
| H.264 | TRAIN +0.1%, static guard +3.95 (WORSE) | TRAIN -0.2%, static guard quality_low +3.05 (WORSE) | +4.0 / -2.5 / -2.2 |
| VP9 | TRAIN +0.2% (WORSE) | TRAIN +0.1% (WORSE) | +0.0 / +0.1 / +0.4 |
| VVC | TRAIN +0.3%, pan guard +3.54 (WORSE); `vvc.chroma_qp_offset` 3: +0.2%, pan +3.00 | TRAIN +0.1%, no guard (WORSE) | +3.0 / -1.6 / -1.1 |
| HEVC | proxy-4 +2.3%, pan +8.6 (WORSE) | proxy-4 +1.4%, pan +7.0 (WORSE) | |
| AV2 | proxy-4 +2.7%, pan +5.6 (WORSE) | proxy-6 +2.2%, pan +5.5 (WORSE) | |

At offset 0 the pattern is the same in every codec: PSNR-YUV 4.6-5.8% worse, VMAF NEG
2.2-3.2% and MS-SSIM 2.0-2.8% better, VMAF v1 (which has a chroma feature here) ~5% worse;
J_real lands within ±0.3% for AV1, H.264, VP9 and VVC, and pan/static (clean, saturated
chroma that is cheap to keep) trip the class guards. Offset -1 (chroma 1 QP finer than the
CTC map everywhere) is better than 0 in every codec measured at both.

- **HEVC** loses most because its Default moves furthest: `pps_cb_qp_offset` -3 put chroma
  4-8 QP finer; the policy is 1-4.
- **AV2** loses its adaptive chroma levers under the policy (`chroma_delta_gap_slope`, worth
  -0.7%, and `chroma_weight_adapt`, -0.4%, both on TRAIN), and AV2 also rounds P-frame
  coefficients at 32/128 for every plane where AV1 rounds chroma at 48/128. The AV2 gap agent
  (`work/av2-gap/res/`) finds AV2's PSNR-YUV loss to AV1 is almost all chroma allocation:
  `av2.chroma_delta_q` -16 leaves AV2 chroma 1.0-1.3 dB below AV1 at -32 (step-equivalent
  would be about -28), and `inter_rounding_q7` 48 gives YUV -2.5% / Y +2.0% at fixed QP.
  The policy fixes the first part by construction (AV1 and AV2 both target the same sample
  step through their own tables), not the rounding; AV2 should take AV1's chroma rounding
  before it is screened on the policy again.
- **CPU** (x86 callgrind, crowd 720p CBR 600, 31 f): AV1 Default +1.40% / Fast +0.74% at
  offset 0, +0.84% / +0.43% at -1 (luma takes the bits, more luma levels are coded). The
  policy itself is a per-frame table lookup.

## Adopted

- Engine `chroma.offset` default -1 (applies only where `chroma.policy` is 1).
- **Turned off 2026-11-11 by owner decision** (AV1 Default back to `chroma.policy` 0, its own
  chroma settings): on the new score (PSNR-YUV, VMAF v1, MS-SSIM, equal thirds) it is +1.2% to
  +2.4% worse with a class guard tripped. The record of the earlier adoption follows.
- **AV1 Default** takes the policy (`DEFAULT_PARAMS` `chroma.policy` 1): TRAIN -0.4% BETTER
  (pulse +0.11 dB), VAL (val-proxy-5, full gate) -1.8% BETTER (pulse -0.01 dB), x86
  instructions +0.84% (J about -0.3 at k 0.1). Long GOP (900 f, one key, CBR 300, full
  gate), Y by thirds Default -> policy: chirla 36.81/38.18/37.74 -> 37.02/38.39/37.95
  (U/V 44.94/47.38 -> 43.90/46.46), pan_bdd 33.23/28.18/31.54 -> 33.27/28.20/31.57 (U/V
  45.16/44.60 -> 44.65/44.09): no drift.
  Re-screened after rebasing onto the Default with the P-frame intra search
  (`decision.intra_directional`, `av1.inter_intra_search`; `bins/rebased`, dCPU 0.84):
  TRAIN BETTER -0.0% (quality -0.2% full / -0.1% low, pulse +0.09 dB), VAL val-proxy-5
  BETTER -1.4% (full -2.0% / low -0.9%). The TRAIN margin is thin; VAL carries it.
- **AV1 Fast** keeps `av1.chroma_delta_q` -24 (`presets/av1/fast.toml` pins `chroma.policy`
  0): policy vs Fast TRAIN (k 0.6) +0.3%, WORSE, and +0.43% instructions.
- Every other codec's Default and Fast streams are byte-identical (checked, 15 f crowd CBR
  600, both presets).

## Next

- **J_real's chroma weight is the real decision.** With PSNR-YUV at 6:1:1 as a third of the
  headline, every codec's tuned chroma offset drifted finer than its reference encoder, and
  the policy is J-neutral at best outside AV1. If chroma should match industry norms, either
  accept about +0.1-0.2% J on H.264/VP9/VVC and switch them on (one line in each
  `DEFAULT_PARAMS`), or change the J_real metric mix (e.g. PSNR-Y or a 14:1:1 weighting).
- **H.264** at offset -1: TRAIN -0.2% but static `quality_low` +3.05 (limit 3.00): retry with
  a VAL check before deciding; `logs/pol-1-h264.log`.
- **HEVC** moves furthest (Default `pps_cb_qp_offset` -3 put chroma 4-8 QP finer); try
  offset -2 or -3 for HEVC alone only if a per-codec exception is acceptable.
- **AV2**: give AV2 AV1's chroma rounding (48/128) first (AV2 gap agent), then re-screen the
  policy; the policy already makes AV2's chroma step equal AV1's for the same luma step.
- **VP9**: its Default (-8 qindex) already sits at the policy's step; the policy only changes
  the residual-drop chroma weight (4 -> about 1.5): neutral.
- Visual check (FoodMarket, Tango, BarScene crops, CBR 600): no visible colour loss.
- Off means free (`tools/dev/offpath_ab.sh --jetson` on the mechanism commit, 31 f crowd CBR
  600): every codec's Default and Fast streams SAME; x86 instructions -0.10..+0.06%, Jetson
  instructions -0.01..+0.02%, cycles within spread (-0.5..+0.3%).

## Last round (2026-11-11, `bins/rebased`, current Defaults)

- **AV2, policy + `av2.inter_rounding_q7` 48** (AV1's chroma rounding; AV2 has one rounding
  for all planes, so luma moves too): proxy-4 +3.1%, pan and static guards: WORSE.
- **AV2, `av2.chroma_delta_q` -28** (the AV2 gap agent's step-equivalent of AV1's old -32,
  without the policy): proxy-4 J +0.0% (full +0.2 / low -0.2) but worst-1% Y +3.9% and
  worst-1% NEG +5.4% (limit +2): WORSE. The extra chroma comes out of luma on the worst
  frames. A per-plane rounding (chroma 48, luma 32) is the untested AV2 next step.
- **H.264 policy (offset -1) on VAL**: val-proxy-5 +0.3% (static +3.24), all VAL +0.2%:
  WORSE. H.264 keeps `h264.chroma_qp_offset` -3.
