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
