# Preset toolsets: what SVT-AV1 / x264 / x265 switch per preset, mapped onto nanocodec

Research for the Default/Fast separation (PROCEDURES "Preset roles",
[presets.md](presets.md)): Default must cost >= 1.5x Fast and buy real quality
for it. Today AV1 is 1.30-1.375x and HEVC 1.24-1.27x. The Pareto search found
a Fast CPU floor near 0.70x Default because CDEF / loop-filter apply, coded
transforms, entropy coding and the analysis base do not scale with our
levers, and Default has few quality arms that pay.

Sources and licence: SVT-AV1 v4.3.0 source (BSD; `~/nanocodec-data/work/svt-src`,
`enc_mode_config.c` = EMC, `enc_handle.c` = EH, line numbers cited). x264
0.165 and x265 4.2: help output, the option strings each binary writes into
its stream, the x265 docs and published papers only (GPL: no source read).
Our side: `nanocodec params --codec X` at 14d913eb, `presets/*.toml`, the
handoff docs. Measurements: section 5.

Constraints that filter everything below: forward prediction only, no
lookahead, no B-frames, one slice, strictly standard bitstreams. B-frame and
lookahead tools (x264 b-adapt/b-pyramid/mbtree/weightb, x265 cutree/b-intra,
SVT TPL / temporal filtering) are out of scope and omitted.

## 0. Summary

- **Our Fast already runs a toolset at or below SVT M12.** One reference,
  square blocks >= 16x16 in P frames, DCT only, largest transform, DC-only P
  intra (AV1), no OBMC/warp/compound/palette/restoration, regular filter,
  deblocking off (AV1 Fast). SVT gets from M10 to M12/M13 by switching tools
  off that we never had. The tool switches that remain are *approximations
  of the non-scaling stages*, and that is exactly where our floor is:
  - entropy: SVT M11+ stops CDF adaptation on 7 of 8 P frames
    (`disable_cdf_update`) and prices coefficients with an EOB-linear model
    (`rate_est_level 0`);
  - CDEF: M12 level 9 searches luma primaries only, takes UV from Y, and
    *reuses the reference frame's strengths without search* on non-base frames;
  - transforms: light-PD1 skips the transform on low ME variance/distortion
    blocks, partial-frequency transforms, "bypass TX" shortcuts;
  - analysis: no 8x8 ME at M9+, pre-HME off at M11+, HME level 1 off at M13,
    whole-frame P intra skip when ME distortion is low (M9+);
  - effort cadence: in flat IPP every 4th frame is "base" and gets a lighter
    light-PD1 level and the CDEF search; the other three reuse.
- **The quality side is where the presets really differ**, and it is
  where Default has most room. Measured here (section 5, 2 clips, 150
  frames): SVT M10 is -21.8% PSNR-YUV / -12.0% VMAF v1 vs M12 for 1.95x the
  instructions, and our Default sits near M12 on BD. The external tools
  that pay are RD mode decision over several candidates (x264 subme >= 6,
  x265 rd 3, SVT NIC/MDS3), trellis / RDOQ (x264 trellis 1 in
  medium..faster; SVT RDOQ on key frames to M10; x265 rdoq 2 at slow),
  wider motion search (SVT M8-M10 24x16-32x16 window + pre-HME strips vs
  M11+ 8x1), and to a lesser extent more references (x264 ref 3: only
  -0.6% / -1.3%), transform type search (SVT M8-M11) and the full key-frame
  intra set (SVT M8-M9). psy-rd costs both metrics.
- **Ranked recommendations are in section 4.** Top Fast levers: a
  base/non-base effort cadence, CDEF strength reuse on non-base frames, AV1
  CDF adaptation off on non-base frames, HEVC P-frame intra gating, and an
  approximate coefficient rate in mode decision. Top Default arms: trellis /
  RDOQ on the winner (x264 trellis -5.6% / -8.3% for 1.11x), RD decision
  over the top 2-3 candidates (x264 subme 7 without psy -17.8% / -14.6%
  for 2.3x), SVT M10's wider motion search, a cheap second (golden)
  reference, and the full AV1 key-frame intra set.

## 1. SVT-AV1 `--rtc`, flat IPP, 720p: feature switches M8 -> M13

Setup facts: `--rtc` accepts M7-M13 (EH:4561, 4434); it always uses the
`*_rtc` derivations. Flat IPP needs `--hierarchical-levels 0` (AUTO gives 3
layers under LD+CBR, EH:4570). In flat IPP every 4th frame is "base"
(GF_UPDATE, pd_process.c:4620), so "base" below means 1 frame in 4. Under
CBR many thresholds use a synthetic QP from bits/pixel (EH:4007: 720p30 at
1 Mb/s -> qp 45). Content gates: picture variance < 1000 / < 350 (EMC:17).

**Constant M8-M13 (and so never a preset lever in rtc):** SB 64; no 4x4;
NSQ geometry H/V only at >= 8 (no H4/V4/HA/HB), and the NSQ search is *off*
for synthetic qp <= 48 (EMC:8496), i.e. at most of our rates; depth
refinement = PD0 prediction only; warped, global motion, inter-inter
compound, filter intra, palette/IntraBC (screen only), MFMV and loop
restoration all off; high-precision MV off at 720p (only <= 480p); OBMC is
nominally on at M8 but QP banding turns it off under CBR (EMC:8985), so
effectively off everywhere; RDOQ never on P frames; coefficient shaving on.

| area | feature (control) | M8 | M9 | M10 | M11 | M12 | M13 | what the step switches |
|---|---|---|---|---|---|---|---|---|
| partition | `pic_pd0_lvl` (EMC:8882) | base 3 / 5 | base 5 / 7 | 7 | 7 | 7 | 7 | light PD0 -> VLPD0 (no transform, no coefficient rate), per-SB fallback |
| partition | PD0 split bias (EMC:9846) | 0 | 0 | 0 | 0 | 0 | 600 | M13 biases parents by the ME 64/8 distortion ratio |
| partition | depth removal (EMC:10001) | 0 | 4 | 5 | 6 | 6 / 7 (var >= 350) | 7 | drop depths < 16 / < 32 by ME-cost deviation; 7 = QP-scaled x2 |
| partition | `disallow_8x8` (EMC:8365) | no | no | **yes** | yes | yes | yes | no 8x8 blocks (frame edges excepted) |
| partition | max block size (EMC:7159) | 64 | cap | cap | cap | cap | cap | 64x64 not tested where 8x8 ME cost spread > 50000 |
| partition / MD | light-PD1 level (EMC:10034) | 2 | 2 | base 0; else 3/4 | base 2; else 3/5 | base 4; else 5 / **8** | base 4/6; else 5/6/**8** | how much of PD1 is skipped; 8 = VLPD1 (DC-only intra, minimal candidates, tx-skip, no sub-pel on static SBs) |
| intra | intra level (EMC:5494) | I all / P DC,V,H,SMOOTH | same | I DC..SMOOTH_H, no deltas / P same | **DC only** (I and P) | DC | DC | key and P intra sets |
| intra | P-frame intra skip (EMC:9799) | off | on | on | on | on | on | no intra search in a P frame whose normalised ME distortion <= 5000 |
| intra | CfL (EMC:9872) | I only | I | I | I | I | **off** | |
| intra | chroma mode search (EMC:8733) | independent UV search | same | same | **UV follows luma** | same | same | |
| inter | references (EH:3600) | **3 (LAST, LAST2, LAST3)** + MD ref pruning | **1** | 1 | 1 | 1 | 1 | the M8 -> M9 step |
| inter | inter-intra (EMC:8973) | fade frames | off | off | off | off | off | |
| inter | interpolation filter search (EMC:9853) | at MDS3, base frames | same | same | **off (regular)** | off | off | |
| ME | 8x8 ME (EMC:146) | on | **off** | off | off | off | off | 8x8 inherits 16x16 vectors |
| ME | HME L0 area (EMC:246) | 16 -> 192 | 8 -> 96 | 8 -> 96 | 8 -> 96 | 8 -> 96 | 8 -> 96 | min -> max (QP scaled) |
| ME | pre-HME strips (EMC:733) | level 2 | 4 | 4 | **off** | off | off | long vertical/horizontal strip search for fast motion |
| ME | HME level 1 (EMC:2266) | on | on | on | on | var < 1000 | **off** | |
| ME | full-pel ME area (EMC:288) | 24x16 -> 32x16 | same | same | **8x1** | 8x1 | 8x1 | (QP-scaled; M11+ clamps to ~8x3) |
| ME | sub-pel (EMC:9965) | 4 (pruned tree, 2 iter) | 4 | 6 (1 iter, no diag) | 6 | 6 | **9** (fixed stage, skip if pred var < 100) | |
| ME | MV rate (EMC:9793) | full | approximate | approx | approx | approx | approx | MV cost without MV CDFs |
| tx/quant | RDOQ (EMC:9716) | I on / P off | same | same | **off** | off | off | |
| tx/quant | transform types (EMC:9827) | base 7 / 9 | 9 | 9 | 9 | **DCT only** | DCT | inter type groups with SATD early exits |
| tx/quant | transform size search (EMC:9929) | I depth 1 / P off | same | same | same | **off (TX_MODE_LARGEST)** | off | |
| tx/quant | TX shortcuts (EMC:9836) | I 0 / P 3 | same | 3 | 3 | 3 | 3 | bypass, partial-frequency, MDS3 shortcut, chroma detector |
| entropy | coefficient rate estimate (EMC:9738) | full | full | full | **EOB-linear** | same | same | no context updates in MD |
| entropy | frame CDF adaptation (EMC:9657) | on | on | on | **off 7 of 8 frames** (after 30 frames) | same | same | `disable_cdf_update` |
| entropy | SB λ modulation (EH:4323) | on | on | on | **off** | off | off | lower λ on SBs whose ME-based qindex is below the frame's |
| filters | deblocking (EMC:1526) | 6 | 6 | 7 | **off** | off | off | 6/7 = pick from Q, zero on low ME SAD SBs |
| filters | CDEF on P (EMC:2349) | 6 | 6 | 7 | 7 | 7 / **9** (var >= 350) | 9 | 6: 2 luma primaries + secondaries, every 4th row; 7: leaf frames reuse ref strengths, UV from QP; 9: primary only, UV from Y, non-base frames reuse ref strengths (no search) |
| pruning | NIC (EMC:4631) | 9 | 10 | 11 | 11 | 11 | 11 | full-RD candidates per class (9: more) |

Key frames: M8-M9 all intra modes with angle deltas, transform type and size
search, RDOQ, CfL; M10 no Paeth / no deltas; M11 DC only, no RDOQ; M12 DCT
only, largest transform; M13 no CfL. CDEF on key frames stays level 5.

Documented numbers: SVT's Docs give no per-feature BD or speed figures for
rtc. CHANGELOG: rtc "~5-10% BD-rate at similar complexity" for M7-M10
(!2452); 4.3.0 "~5-8% cycle efficiency" (all presets).
`Docs/Appendix-Dynamic-Mini-GoP.md:60`: ME is "~25% of the total encoding
time" in fast modes. Our measured preset steps are in section 5.

## 2. x264 and x265 presets (zerolatency, no B-frames, no lookahead)

Effective settings as each binary reports them (`--tune zerolatency
--bframes 0 --rc-lookahead 0 --no-scenecut`, single thread). Only rows that
differ are shown.

### x264 0.165

| option | medium | fast | faster | veryfast | superfast | ultrafast | what it does |
|---|---|---|---|---|---|---|---|
| ref | 3 | 2 | 2 | 1 | 1 | 1 | reference frames searched |
| mixed-refs | 1 | 1 | 0 | 0 | 0 | 0 | reference per 8x8 partition |
| subme | 7 | 6 | 4 | 2 | 1 | 0 | sub-pel depth; >= 6 = RD mode decision; 7 adds RD on qpel |
| psy-rd | 1.0 (active) | 1.0 (active) | inactive | inactive | inactive | inactive | needs subme >= 6 |
| chroma QP offset | -2 | -2 | 0 | 0 | 0 | 0 | applied with psy-rd |
| trellis | 1 | 1 | 1 | 0 | 0 | 0 | trellis quantisation on the final MB encode |
| weightp | 2 | 1 | 1 | 1 | 1 | 0 | weighted P prediction (2 adds duplicate refs for fades) |
| me | hex | hex | hex | hex | dia | dia | integer search pattern (merange 16 everywhere) |
| partitions | P8x8 + i4/i8 | same | same | same | i4/i8 only | none | sub-MB inter shapes, intra 4x4/8x8 |
| 8x8dct | 1 | 1 | 1 | 1 | 1 | 0 | adaptive 4x4/8x8 transform (and I8x8) |
| aq-mode | 1 | 1 | 1 | 1 | 1 | 0 | variance AQ (no lookahead needed) |
| deblock | on | on | on | on | on | off | |
| cabac | 1 | 1 | 1 | 1 | 1 | 0 | CAVLC at ultrafast |

Same everywhere: fast-pskip, dct-decimate, chroma ME, deadzone 21/11, merange 16.

### x265 4.2 (slow shown for reference)

| option | slow | medium | fast | faster | veryfast | superfast | ultrafast | what it does |
|---|---|---|---|---|---|---|---|---|
| ctu / min-cu | 64/8 | 64/8 | 64/8 | 64/8 | 64/8 | 32/8 | 32/16 | CU size range |
| rd | 4 | 3 | 2 | 2 | 2 | 2 | 2 | RDO depth in mode decision |
| rdoq-level | 2 | 0 | 0 | 0 | 0 | 0 | 0 | RD-optimised quantisation |
| psy-rd / psy-rdoq | 2.0 / 1.0 | 2.0 (active) / 0 | inactive | inactive | inactive | inactive | inactive | psy-rd needs rd >= 3 |
| me / subme | star / 3 | hex / 2 | hex / 2 | hex / 2 | hex / 1 | hex / 1 | dia / 0 | integer pattern / sub-pel steps (merange 57) |
| ref / limit-refs | 4 / 3 | 3 / 1 | 3 / 3 | 2 / 3 | 2 / 3 | 1 / 0 | 1 / 0 | references, pruned from parent/2Nx2N results |
| max-merge | 3 | 3 | 2 | 2 | 2 | 2 | 2 | merge candidates |
| early-skip | off | on | off | on | on | on | on | 2Nx2N merge first; no residual -> stop |
| fast-intra | off | off | on | on | on | on | on | 10 angular modes instead of 33 |
| rect / limit-modes | on / on | off | off | off | off | off | off | 2NxN, Nx2N |
| weightp | on | on | on | on | on | off | off | |
| sao | on | on | on | on | on | off | off | |
| signhide | on | on | on | on | on | on | off | |
| aq-mode | 2 | 2 | 2 | 2 | 2 | 0 | 0 | auto-variance AQ |

Same everywhere: rskip 1, tu-intra/inter-depth 1, max-tu 32, AMP off,
transform skip off, TMVP on, deblock 0:0.

### Published numbers (none for zero-latency P-only)

- x265 per preset, EUSIPCO 2017 (10 JCT-VC 1080p clips, default GOP with B):
  ultrafast 2764 kB/s / 37.8 dB ... fast 2111 / 37.4, medium 2059 / 37.5;
  the big steps are faster -> fast (about -14% rate for -19% fps) and
  fast -> medium (-2.5% for -33% fps).
- x265 time vs ultrafast (arXiv 2207.02676): medium ~2.5x, slow ~8.5x.
- x264 (Ozer, SLC/NAB 2023): bitrate to match the best quality ultrafast
  195%, medium 111%, slow 107%; veryslow vs medium -9.3% BD for ~4x time.
- x265 release notes: `limit-tu` "20% speed at iso-quality" (slow presets);
  `limit-sao` "10% speed at faster presets".
- Per-feature x264 numbers are anecdotal (trellis ~+0.16 dB). Our measured
  preset steps (section 5) are the better guide here.

## 3. Feature map onto nanocodec

Key: **have** = registered param (Default / Fast value; AV1 Fast =
`presets/av1/fast.toml`, HEVC Fast = `presets/hevc/fast.toml`; H.264, VP9 and
AV2 have no Fast preset yet), **part** = partially, **miss** = missing. "NS"
marks a lever on a non-scaling stage (entropy, filter apply, coded transform,
analysis base). Value/effort for missing items are estimates (section 4 has
the reasoning); "tried" points to section 6.

### 3a. Speed side (what SVT M11-M13 / x264 superfast-ultrafast / x265 superfast-ultrafast switch off)

| feature (who uses it) | H.264 | HEVC | AV1 | VP9 / AV2 | NS | note |
|---|---|---|---|---|---|---|
| single reference (SVT M9+, x26x superfast) | have (always) | have | have | have | | we never had more |
| no 8x8 inter blocks (SVT M10+, x265 ultrafast min-cu 16) | n/a (MB) | have `planner.inter_min_log2` 4 | same | same | | |
| 64x64 cap by 8x8 cost spread (SVT M9+) | | have `planner.high_8x8_cost_variance` 50000 | same | same | | |
| depth removal by ME cost (SVT 4-7) | | have `planner.depth_removal_*`; min-Q D 0.86 / F 0 | have; D 0.8 / F 0 | have (0) | | |
| VLPD0 planner (SVT M9+) | | have (engine) | have | have | | |
| no 8x8 ME (SVT M9+) | miss | miss | miss | miss | NS | the full-pel grid computes 85 blocks/position (64+4x32+16x16+64x8); 21 would do for >= 16x16 leaves |
| full-pel window 8x1 (SVT M11+) | have `analysis.window_half_width/height` 3,1 | 4,1 | 4,1 | 4,1 | NS | already SVT M11-size |
| pre-HME off (SVT M11+) | have (we have none) | | | | | |
| HME level 1 off (SVT M12 var >= 1000, M13) | have `analysis.hme_level1`, `hme_level1_max_variance` (0) | same | same | same | NS | |
| zz static gates (SVT) | have `analysis.static/one_position/skip_hme_sad_per_pixel` 1 / 1.33 / 2 | same | same | same | NS | 2/3/4 tried: +1% for -1.1% |
| P-frame intra skip for whole frame (SVT M9+) | part: per-block `decision.intra_gate_variance` 50 | part: gate **0** (intra on every inter block) + `hevc.coarse_inter_intra` 1 | part: gate 64, DC only | part | | HEVC `choose_intra_mode` is 5.5% of Jetson HEVC Fast cycles |
| P intra DC only (SVT M11+) | n/a | part: coarse set | have (DC only) | VP9 all 10 modes; AV2 have `p_intra_modes` 0 | | VP9 `vp9.intra_mode_search` 0/1 |
| chroma mode follows luma (SVT M11+) | | have (DM only) | have | AV2 `p_intra_chroma_candidates` 7 | | |
| fixed regular interpolation filter (SVT M11+) | n/a | n/a | have (always) | VP9 **switchable** `vp9.interp_filter` 3; AV2 fixed | | VP9 Fast lever |
| sub-pel skip / fixed stage (SVT M13 level 9) | have `h264.subpel_skip_variance` | have `decision.codec_subpel_seed_lambdas` D 0.05 / F 0.05, `subpel_quarter_needs_half_move` | D 0.03 / F 0.1, `subpel_walk` F 2 | have | | |
| no sub-pel on static SBs (SVT LPD1 8) | part (`skip_no_refine_lambdas`) | part | part | part | | |
| approximate MV rate (SVT M9+) | part `decision.new_rate_scale` | same | same | same | | 0.5 tried: +0.24% |
| exact-cost candidate pruning | | `decision.exact_rank_margin` D 0 (F could take 1.1) | D 1.1 / F 1.1 | VP9 1.1 / AV2 0 | | HEVC: J -2.0% at k 0.6 (Fast candidate) |
| fewer cheap vectors | | `decision.max_cheap_vectors` 16 | 16 | 16 | | not screened: -5% (2) / -10% (1) CPU |
| early merge / skip (x265 early-skip) | have `h264.static_skip` | have `hevc.early_merge_lambdas` D 0 / F 0.03 | part (pre-tx skip) | | NS | |
| transform skip on low ME var (SVT light-PD1 tx-skip) | have `h264.inter_zero_*`, eliminate_* | have `hevc.pre_transform_zero_scale` 2 | have `av1.pre_tx_skip*` (D model 1 / F model 0, energy 15/30, rd 50/100) | AV2 `pre_tx_skip` 0 | NS | |
| partial-frequency forward transforms (SVT TX shortcut 3) | miss | have `hevc.fast_forward16/32` 1 | part (worktree `av1-forward64-low32`) | miss | NS | |
| DCT only, largest TX (SVT M12) | have | have (inter); TU16 heuristic | have (`av1.inter_tx_split` 0) | VP9 tx depth 2 (`vp9.inter_tx_depth`); AV2 `tx_split` 1 | NS | VP9/AV2 Fast lever |
| no RDOQ / trellis (all fast presets) | have (none) | have | have | VP9 none; AV2 `coeff_trim` 3 | | |
| EOB-linear coefficient rate in MD (SVT M11+) | n/a (CABAC tables) | part | **miss** (live-CDF `CoeffCdfs::cost`, 1.6-5.4% Jetson) | AV2 miss | NS | |
| CDF adaptation off on most frames (SVT M11+) | n/a | n/a | **miss** (`disable_cdf_update` 0 always) | AV2 have `av2.cdf_adaptation` 1 (frame-wide only); VP9 n/a | NS | encoder and decoder both skip the per-symbol CDF update |
| deblocking off (SVT M11+, x264 ultrafast) | miss (always on) | have `hevc.deblock_inter` 1 | have `av1.loop_filter` D 1 / F 0 | AV2 `av2.deblock` 1; VP9 `filter_level_scale` | NS | |
| CDEF primary-only, UV from Y (SVT level 9) | | | part: per-SB local search (`av1.cdef_*`) | AV2 `cdef_max_sets` | NS | |
| CDEF strengths reused without search on non-base frames (SVT levels 7/9) | | | part: `av1.cdef_local_search_period` (Fast 1; 4 cost -1.9% BD for -1.2..1.6% CPU) | AV2 miss | NS | reuse is per period, not per base/non-base |
| SAO off (x265 superfast) | | have `hevc.sao_luma/sao_chroma` 1 (chroma off: J -0.2%, -1.6..3.2% CPU); `sao_stats_row_step` 4 | | | NS | luma off J +4.4% (keep) |
| base / non-base effort cadence (SVT flat IPP: base = 1 frame in 4) | part: `decision.base_period/base_lambda_scale`, `rate.cadence_*` | part | part: `av1.base_period`, `pre_tx_skip_score_nonbase`, `skip_bias_pct_base` | | NS | no general "cheap on non-base" overlay |
| sign data hiding off (x265 ultrafast) | | have (always on) | | | | not a lever (cheap) |
| CAVLC (x264 ultrafast) | miss | | | | NS | not worth it (quality) |
| CfL off on keys (SVT M13) | | | have `av1.keyframe_cfl` 0 | | | |
| SB λ modulation off (SVT M11+) | have (none) | | | | | |

### 3b. Quality side (what SVT M8-M10 / x264 medium-fast / x265 medium-slow add)

| feature (who uses it) | H.264 | HEVC | AV1 | VP9 / AV2 | NS | est. value / CPU / effort |
|---|---|---|---|---|---|---|
| more references: 2-3 past refs, ref pruning (SVT M8 3 refs; x264 medium 3 + mixed-refs; x265 medium 3) | **miss** (1) | **miss** | **miss** (LAST only) | **miss** | | -1..-3% BD (measured: x264 ref 3 -0.6/-1.3% at 1.31x, x265 ref 3 +0.2/-1.5%; more on occlusion; the last base frame is 3 QP finer under our cadence); +10-25% CPU with pruning; large (engine multi-ref search + each backend's ref syntax/contexts). Never tried. |
| RD mode decision over top-N candidates (x264 subme >= 6, x265 rd 3, SVT NIC 9 vs 11) | part: exact ranking on prediction cost | part | part (transform RD only on the winner's residual) | part | NS | -2..-5% (measured: x264 subme 7 no-psy -17.8/-14.6% at 2.3x, x265 rd 3 -3.4/-0.9% at 1.05x); +20-50%; medium (engine: code top 2-3 candidates through the backend's real rate). |
| trellis / RDOQ (x264 trellis 1 medium-faster; SVT key-frame RDOQ to M10; x265 slow) | **miss** (dead zone + JM elimination) | **miss** (dead zone 128/512, `shave_gap` 8, sign hiding) | **miss** (rounding 48, shaving) | VP9 greedy RDO **tried, rejected**; AV2 `coeff_trim` 3 adopted (J -2.7%) | NS | -2..-5% (measured: x264 trellis -5.6/-8.3% at 1.11x; x265 rdoq -2.5/-5.6%); +5-15% (winner only); medium per codec. |
| psy-rd (x264 fast+, x265 medium+) | have `decision.psy_strength` 0.25 | have 0 (0.25 **tried, rejected**) | have 0 (untested) | 0 | | AV1/VP9: low effort screen (param exists) |
| wider full-pel window + pre-HME strips (SVT M8-M10: 24x16-32x16, prehme) | have params 3,1 | 4,1 | 4,1 | 4,1 | NS | -0.5..-2% on pan/bodycam; +3-8%; params exist (window); pre-HME strips missing. HEVC HME y +-32 tried: mixed. |
| 8x8 ME / 8x8 inter blocks (SVT M8-M9) | n/a | `inter_min_log2` 3 **tried, rejected** (+8-10%) | not tried | | | do not retry blindly |
| transform type search (SVT txt 7/9 at M8-M11) | n/a | n/a (DST 4x4 intra only) | **miss** (DCT_DCT only, `reduced_tx_set` 0) | AV2 `inter_tx_types` **tried** (-0.7% at +7-13%, off); VP9 implicit | NS | AV1 inter ~-1%, +8-15%; medium. Expect J ~0 at k 0.2 (AV2 precedent). |
| transform size search (SVT txs I only; x265 tu-inter-depth 1) | n/a | `hevc.inter_tu_split` **tried, rejected** (J +0.8%) | `av1.inter_tx_split` **tried, off** (J ~0) | VP9 have depth 2; AV2 have | NS | already Pareto seeds |
| rectangular / NSQ partitions (SVT H/V >= 8 but NSQ search off at qp <= 48; x265 rect only at slow) | have 16x8/8x16/8x8 | **miss** (2NxN/Nx2N/AMP) | **miss** (HORZ/VERT) | miss | | small at our rates (SVT itself skips it); large effort (square-only engine). Low priority. |
| OBMC / warped / global motion (SVT: off or banded off in rtc) | n/a | n/a | miss | miss | | not used by SVT rtc either; skip |
| inter-intra (SVT M8 fade frames) | n/a | n/a | miss | miss | | small; skip |
| interpolation filter search (SVT M8-M10 IFS at MDS3) | n/a | n/a | miss (regular only) | VP9 have (switchable); AV2 **tried** (J +0.4..0.9%) | | do not retry blindly for AV1 |
| independent chroma mode search (SVT M8-M10) | have (4 modes) | DM only | P: DC only | AV2 have | | P-intra is rare; low |
| P-frame intra modes beyond DC (SVT M8-M10 DC/V/H/SMOOTH) | have | have (coarse) | **tried, rejected** (+0.05% / J worse) | AV2 0 | | do not retry |
| full key-frame intra set (SVT M8-M9: all modes + angle deltas, CfL, tx type/size search, RDOQ; x264 I8x8) | part: I16 + I4x4, **no I8x8** | have (35 modes, NxN, TU depth 2) | part: `av1.keyframe_intra_modes` 2 (DC/smooth/Paeth/V/H); **Default since 2026-11-09:** `keyframe_directional` 1, `keyframe_angle_deltas` 1, `keyframe_filter_intra` 1 (key BD −2.6% PSNR-YUV / −4.3% NEG; TRAIN J_real −0.3 at k 0.1; key/P 10-13x Jetson, 13-21x x86 under the Default's ~15x guard; Fast off; see av1.md); `keyframe_cfl` mixed | AV2 have full set (key bytes -8..-26%) | | AV1: -0.5..-1.5% overall (key quality carries into P frames), CPU only on keys; low-medium. H.264 I8x8: similar, medium. |
| weighted prediction (x264/x265 weightp) | miss | miss | n/a (no WP in AV1) | n/a | | fades / auto-exposure only; DC-aware intra already covers flashes; low |
| variance AQ (x264 aq 1, x265 aq 2) | have `rate.aq_strength` 0 (**tried, rejected**: +3.7% J at 1.0) | miss (no cu_qp_delta) | miss | | | metrics penalise AQ; do not retry under PSNR/VMAF |
| more merge candidates (x265 medium max-merge 3; HM 5) | n/a | part (2) | `av1.near_count` 3 (max) | | | HEVC: -0.3..-1%, +2-5%; low |
| SB λ modulation from ME (SVT M8-M10) | miss | miss | miss | miss | | AQ-like; risky under our metrics (see AQ) |
| deblocking in quality point (SVT M8-M10 dlf 6/7) | have | have | have `av1.loop_filter` D 1 (adopted, J -3.6%) | have | | done |
| richer CDEF search (SVT level 6) | | | have (per-SB strong search richer than M8) | AV2 `cdef_max_sets` 4 | | done |
| 1/8-pel MVs | n/a | n/a | off (SVT off at 720p too) | VP9 **tried** (mixed, +30-70% time) | | skip |
| SAO band offset, finer SAO stats | | have row step 4 (row 1 -0.72% at +8%, not landed) | | | | parked |

## 4. Recommendations

The ratio target needs both sides. A Fast about 15-20% cheaper (from the
non-scaling stages, which is where SVT M11-M13 cut too) plus a Default
15-30% dearer that pays in quality would take AV1 from 1.30x and HEVC from
1.25x to above 1.5x. CPU and BD numbers below are estimates. Each is
grounded in our stage profile (engine-cpu.md: AV1 P frame = residual/tx
coding 34%, mode decision ~25%, CDEF 15%, analysis 10%, planner 10%; HEVC:
residual 26%, mode decision ~18%, filters ~13%, planner 12%, analysis 11%)
and in the external preset steps (section 5). Every item must still pass
the normal screen (J_real, class guards, long GOP, homes390).

### 4a. New Fast speed levers (ranked)

| # | lever | codecs | est. dCPU (P instr.) | est. BD | effort | evidence |
|---|---|---|---|---|---|---|
| 1 | **Base / non-base effort cadence:** a per-frame param overlay that runs the cheap settings on the 3 non-base frames of each 4 and Default-like settings on the base frame (the one the QP cadence already makes 3 QP finer and the others refer to). It covers CDEF search, probe/refinement, seed gates, pre-tx skip and transform shortcuts. | all (engine) | -8..-15% | +1..+3% | medium: `decision.base_period` already copies params per frame; extend it to backend params | SVT flat IPP: light-PD1 base 4 vs non-base 8 at M12, CDEF searched only on base frames; our `pre_tx_skip_score_nonbase` / `skip_bias_pct_base` are one-offs of this |
| 2 | **AV1 CDEF reuse on non-base frames:** no strength search, reuse the reference's per-SB choice, luma primary only, UV from Y. AV2 has the same lever. | AV1, AV2 | -5..-8% (`cdef::filter_plane` 10.7% of Jetson Fast cycles, mostly search) | +0.5..+1.5% | low-medium; `av1.cdef_local_search_period` is the period-based version | SVT CDEF levels 7/9 (EMC:2349). Period 4 -> 1 earlier cost +1.2..1.6% CPU for -1.9% BD, so a pure period is the weak form; tie it to base frames (lever 1) |
| 3 | **AV1 frame CDF adaptation off on non-base frames** (`disable_cdf_update = 1`). AV2: screen `av2.cdf_adaptation` 0 per frame. | AV1, AV2 | -2..-4% (symbol writer and rate-table refresh; decoder faster too) | +0.3..+1% | low-medium (frame header flag, writer skips updates, rate tables static for the frame) | SVT M11+ disables it on 7 of 8 frames after 30 frames (EMC:9657) |
| 4 | **HEVC P-frame intra gating:** `decision.intra_gate_variance` 0 -> ~64 in Fast (intra is now tried on every inter block), plus a whole-frame intra skip when normalised ME distortion is low | HEVC (H.264 the frame gate) | -3..-5% (`choose_intra_mode` 5.5% of Jetson HEVC Fast) | +0.2..+1% | low (param) + small (frame gate) | SVT `skip_intra` M9+ (EMC:9799); x265 fast-intra. Keep `intra_test_dc` 1: the DC-aware test fixed the antare outlier |
| 5 | **Approximate coefficient rate in mode decision** (EOB-linear / per-size tables instead of live-CDF costing) | AV1, AV2 (HEVC/H.264 CABAC tables are already cheap) | -2..-4% (`CoeffCdfs::cost` 1.6-5.4% incl., `quantized_eob` 2.3%) | +0.3..+0.8% | medium | SVT `rate_est_level` 0 at M11+ (EMC:9738); `av1.transform_rd_skip 2` already uses SVT's EOB proxy in one decision |
| 6 | **Existing params not yet on the HEVC Fast point:** `decision.exact_rank_margin` 1.1, `hevc.sao_chroma` 0, `decision.max_cheap_vectors` 2 | HEVC | -3.8% / -1.6..-3.2% / -1.7% | J -2.0% at k 0.6 / J -0.2% / unscreened | none: put them in the next study's space (some are in `hevc_space4.json`) | engine-cpu.md, hevc.md |
| 7 | **Drop the 8x8 level from the full-pel grid** (21 blocks per position instead of 85) when no 8x8 leaf can be chosen; derive the planner's size cap from the 16x16 spread | all | -1..-2% | ~0..+0.3% (the cap signal changes) | medium (an nc-dsp kernel variant plus the planner's cap input) | SVT `enable_me_8x8` 0 at M9+ (EMC:146) |
| 8 | **Fast presets for VP9 / AV2:** VP9 regular filter (`vp9.interp_filter` 1), `vp9.inter_tx_depth` 1, `vp9.intra_mode_search` 1; AV2 `tx_split` 0, `cdef` 1, `cdf_adaptation` 0 | VP9, AV2 | -5..-15% each | +1..+4% | low (params only; run the study) | SVT M11-M12 IFS off, TX_MODE_LARGEST |

Not recommended for Fast: H.264 CAVLC (x264 ultrafast; large quality loss),
luma SAO off (J +4.4%), seed .5 / 32x32 minimum blocks (presets.md: worst
single levers), zz gates 2/3/4 (+1% for -1.1%).

### 4b. New Default quality arms (ranked)

| # | arm | codecs | est. BD | est. dCPU | effort | evidence / caution |
|---|---|---|---|---|---|---|
| 1 | **Trellis / RDOQ on the winner's coefficients**, with context-accurate rates | H.264, HEVC, AV1 (AV2 has `coeff_trim`) | -2..-5% PSNR (VMAF similar or better) | +5..+15% | medium per codec | **measured:** x264 veryfast + trellis 1 **-5.6% / -8.3% at 1.11x Ir** (the best ratio measured); x265 rdoq 2 (psy-rdoq off) -2.5% / -5.6% at 1.34x; AV2 `coeff_trim` J -2.7%. **Caution:** VP9 "greedy level RDO" was rejected (J +1.8%, VMAF +14.8%): use a real trellis over the codec's context model, keep the dead zone, guard texture |
| 2 | **RD decision over the top 2-3 candidates:** code them through the backend's real rate and reconstruction distortion (skip vs coded vs intra) instead of picking on prediction variance + λ·bits | all (engine) | -2..-5% | +20..+50% (coded-transform stage: makes Default heavier without touching Fast) | medium | **measured:** x264 veryfast + subme 7 (RD mode decision + RD qpel, psy off) **-17.8% / -14.6% at 2.32x Ir** (part of it is x264's sub-pel depth, which we already have); x265 veryfast + rd 3 (psy off) -3.4% / -0.9% at 1.05x; SVT NIC 9 at M8 vs 11. Today only the winner is coded |
| 3 | **SVT M10's motion search in Default:** `analysis.window_half_width/height` 4,1 -> 8,3..16,8 (M10: 24x16-32x16 before QP scaling), HME level 1 always, and pre-HME strips for fast pans | all | -1..-3% (pan, bodycam, crowd) | +3..+8% (analysis is ~8.5% of a P frame) | low (window: params exist) / medium (strips) | **measured:** SVT M10 -> M11 costs +19.8% / +9.5%, of which deblocking is only +1.5% / +0.7% (M10 with `--enable-dlf 0`); the window/pre-HME cut is one of the remaining M11 switches (with DC-only intra, filter search, rate approximation, CDF adaptation, chroma search). **Caution:** HEVC HME vertical range +-32 was mixed (bdd -2.5%, antare +2.1%) |
| 4 | **A second reference: the last base frame** (golden-like; it is 3 QP finer under `rate.cadence_base_boost`), searched with pruning: zero / NEAREST / HME-seeded vector only, where LAST's best cost exceeds a gate | all (engine multi-ref search + each backend's reference syntax: AV1/VP9 GOLDEN slot, HEVC/H.264 `num_ref_idx` 2) | -1..-3% (more on occlusion, static-with-motion; also the basis of IDEAS #9's background reference) | +10..+25% | large | **measured:** x264 veryfast + ref 3 + mixed-refs only **-0.6% / -1.3% at 1.31x** on crowd/pan; x265 + ref 3 +0.2% / -1.5%; x264 ref 3 costs 1.31x; SVT M8 -> M9 (3 refs -> 1 plus no 8x8 ME) ~4 / ~6 points. Worth it mainly as a cheap golden reference, not as a full multi-ref search. **Never tried here** |
| 5 | **Full AV1 key-frame intra set:** all directionals with angle deltas, `av1.keyframe_cfl` 1, optionally filter intra; for H.264 add I8x8 | AV1, H.264 | -0.5..-1.5% (key quality carries forward: 78-93% of P-frame area is skipped) | key frames only (small overall at a 10 s GOP) | low-medium (AV1 syntax and CDFs exist in the decoder) | SVT M8-M9 key frames; x264 8x8dct + I8x8; AV2's full set cut key bytes 8-26% |
| 6 | **Psy term for AV1 / VP9 Default** (`decision.psy_strength`) | AV1, VP9 | -0.5..-1.5% (H.264: -1.1%) | +2..+3% | none (param exists) | x264/x265 psy-rd from fast/medium. **Measured caution:** x264 subme 7 with psy-rd on loses 8 PSNR / 6 VMAF points of the gain against psy off. **Caution:** HEVC 0.25 was rejected (crowd guard) |
| 7 | **More HEVC merge candidates** (`MaxNumMergeCand` 2 -> 3..5) | HEVC | -0.3..-1% | +2..+5% | low | x265 medium max-merge 3, HM 5 |
| 8 | **AV1 inter transform types** (reduced set: DCT/ADST/FLIPADST/IDTX) | AV1 | -0.5..-1.5% | +8..+15% | medium | SVT txt 7/9 to M11. **Caution:** AV2 inter types gave -0.7% at +7..13% and stayed off; expect J ~0 at k 0.2 |

Not recommended for Default without new evidence: variance AQ (H.264 J
+3.7%; our metrics penalise it), 8x8 inter blocks (HEVC +8..10%), inter
transform splits (AV1 J ~0, HEVC J +0.8%: they are already Pareto seeds),
switchable interpolation filters (AV2 J +0.4..0.9%), P-frame intra modes
beyond DC in AV1 (+0.05%, J worse), rectangular partitions and OBMC/warp
(SVT rtc itself leaves them off at our rates; large effort), 1/8-pel
(VP9: mixed, +30-70% time).

## 5. Measured preset steps (this survey)

Setup: the harness's fixed-QP sweep (`nceval.sweep` engine, own results DB
`~/nanocodec-data/work/toolsets/results.sqlite`, full conformance gate),
crowd_mot17_09 + pan_jaad_0117 (720p), 150 frames, 10 s key period, 5 points
per curve, the registered anchor command lines (`--rtc 1 --hierarchical-levels
0` for SVT; `--tune zerolatency --bframes 0 --rc-lookahead 0`, fixed QP so no
AQ, for x264/x265). Single-feature variants add one flag to the veryfast
preset. BD is PSNR-YUV / VMAF v1, mean of the 2 clips (2 clips: read
differences under ~2 points as noise). CPU is callgrind instructions, 30
frames of crowd_mot17_09, one fixed QP per encoder family (load-independent;
the machine was at load ~30). Scripts: `work/toolsets/{presweep.py,bd.py,run.sh,chain.sh,cg.sh}`.

**Preset ladders (BD vs the family's reference preset; negative = fewer bits):**

| preset | crowd | pan | mean PSNR-YUV / VMAF v1 | Ir, M (x ref), 30 f |
|---|---|---|---|---|
| SVT M8 | -30.8 / -20.1 | -28.6 / -19.5 | **-29.7 / -19.8** | 8,424 (4.73x) |
| SVT M9 | -25.6 / -14.7 | -25.6 / -13.3 | -25.6 / -14.0 | 4,615 (2.59x) |
| SVT M10 | -21.2 / -14.3 | -22.3 / -9.7 | **-21.8 / -12.0** | 3,477 (1.95x) |
| SVT M11 | -5.0 / -2.4 | -6.6 / -4.7 | -5.8 / -3.5 | 2,079 (1.17x) |
| SVT M12 (ref) | 0 | 0 | 0 | 1,780 (1.00x) |
| SVT M13 | +5.1 / +4.0 | +2.6 / +2.4 | +3.8 / +3.2 | 1,579 (0.89x) |
| x264 medium | -10.8 / -12.8 | -25.4 / -26.6 | -18.1 / -19.7 | 6,551 (3.38x) |
| x264 faster | -9.2 / -8.2 | -25.7 / -23.5 | **-17.4 / -15.8** | 3,153 (1.63x) |
| x264 veryfast (ref) | 0 | 0 | 0 | 1,938 (1.00x) |
| x264 superfast | +5.1 / +4.4 | -3.2 / +2.6 | +0.9 / +3.5 | 1,115 (0.58x) |
| x264 ultrafast | +74.8 / +44.2 | +68.7 / +36.5 | +71.7 / +40.4 | 587 (0.30x) |
| x265 medium | +2.1 / +0.3 | +0.1 / -2.1 | +1.1 / -0.9 | 17,972 (1.24x) |
| x265 fast | -1.8 / -1.8 | -4.2 / +4.5 | -3.0 / +1.4 | 18,338 (1.27x) |
| x265 faster | +0.3 / -0.1 | 0.0 / -0.6 | +0.1 / -0.3 | 14,502 (1.00x) |
| x265 veryfast (ref) | 0 | 0 | 0 | 14,448 (1.00x) |
| x265 superfast | +2.3 / -2.5 | +23.5 / +14.8 | +12.9 / +6.2 | 12,523 (0.87x) |
| x265 ultrafast | +13.9 / +7.9 | +31.2 / +21.9 | +22.5 / +14.9 | 7,270 (0.50x) |

**Single features (one flag added to the reference preset):**

| variant | crowd | pan | mean PSNR-YUV / VMAF v1 | Ir x ref |
|---|---|---|---|---|
| SVT M10 `--enable-dlf 0` vs M10 | +1.0 / -0.4 | +2.1 / +1.7 | +1.5 / +0.7 | 0.99x |
| SVT M11 vs M10 | +20.1 / +13.7 | +19.6 / +5.4 | +19.8 / +9.5 | 0.60x |
| x264 veryfast + `--ref 3 --mixed-refs` | -0.8 / -0.9 | -0.4 / -1.7 | -0.6 / -1.3 | 1.31x |
| x264 veryfast + `--trellis 1` | -2.6 / -5.7 | -8.6 / -10.9 | **-5.6 / -8.3** | **1.11x** |
| x264 veryfast + `--subme 7 --no-psy` (RD mode decision + RD qpel) | -13.7 / -10.0 | -21.9 / -19.2 | **-17.8 / -14.6** | 2.32x |
| x264 veryfast + `--subme 7` (psy-rd on) | -5.8 / -3.3 | -13.9 / -13.8 | -9.8 / -8.5 | 2.43x |
| x265 veryfast + `--ref 3` (limit-refs 3) | +0.1 / -1.8 | +0.3 / -1.1 | +0.2 / -1.5 | 1.04x |
| x265 veryfast + `--rd 3 --psy-rd 0` | -2.0 / -1.2 | -4.7 / -0.7 | -3.4 / -0.9 | 1.05x |
| x265 veryfast + `--rdoq-level 2 --psy-rdoq 0` | -0.6 / -5.1 | -4.5 / -6.2 | -2.5 / -5.6 | 1.34x |


What the ladders say:

- **CPU vs quality per step:** SVT M10 costs 1.95x M12's instructions for
  -21.8% / -12.0%; M11 1.17x for -5.8% / -3.5%; M8 4.7x for -29.7% / -19.8%.
  x264 faster is 1.63x veryfast for -17.4% / -15.8%. So a quality point at
  1.5-2x the speed point buying 10-20% is what the external encoders show
  is available at this low-delay operating point.

- **SVT M10 -> M11 is SVT's one big step: about 16 points PSNR / 9 VMAF**
  (M10 vs M11 directly: +19.8% / +9.5%). M11 switches off deblocking,
  reduces intra to DC only, shrinks the full-pel window to 8x1 and drops
  pre-HME, fixes the interpolation filter, approximates coefficient rates,
  stops CDF adaptation on 7 of 8 frames, drops independent chroma search and
  SB λ modulation. Deblocking is only +1.5 / +0.7 of it (M10 with
  `--enable-dlf 0`, 1% of M10's instructions); the rest is the other
  switches, which the CLI cannot isolate. M8 -> M9 (3 refs -> 1, no 8x8 ME) is the next
  step (~4 / ~6 points), then M9 -> M10 (no 8x8 blocks, lighter key intra,
  ~4 / ~2). M12 -> M13 costs ~4 / ~3.
- **Our Default sits near SVT M12 on BD** (TRAIN PSNR -2.6% / V1 -0.15%,
  STATUS), so an M10-class toolset is worth on the order of 15-20% BD to
  us. That is the headroom Default lacks today. Most of the M10 set is
  missing (multiple refs aside, every M10 item is in table 3b), and our
  Default already has deblocking.
- **x264 veryfast -> faster is x264's big step (-17% / -16%):** subme 2 -> 4,
  ref 1 -> 2 and trellis 0 -> 1. faster -> medium adds little in this
  low-delay, fixed-QP setup (-1 / -4: ref 3, mixed refs, subme 7 RD, psy-rd,
  which costs PSNR).
- **x265 medium ~ veryfast here (+1.1 / -0.9):** with zerolatency and
  no AQ, rd 3 and psy-rd 2.0 buy nothing measurable on PSNR/VMAF; the cliff
  is at superfast (+13 / +6: ref 1, CTU 32, no SAO, no weightp), mostly on pan.

## 6. Tried before: do not retry blindly

Condensed from the handoffs (h264.md, hevc.md, av1.md, av1-fast.md, vp9.md,
av2.md, presets.md, engine-cpu.md). J = J_real class-balanced; negative is
better.

| codec | item | result | status |
|---|---|---|---|
| H.264 | variance AQ `rate.aq_strength` 1.0 / 0.5 | PSNR +7.0%, VMAF +13%; J +3.7% / +1.5% | rejected; block QP never ported |
| H.264 | luma residual RD `h264.residual_rd_lambda` | quality -0.2/-0.4%, +3.9% instr., J +2.0% | off |
| H.264 | 4x4 vs 8x8 transform per MB | -8.0% vs always-8x8 -8.1% | always 8x8 |
| H.264 | half-pel only; sub-pel skip 20/40 | +24.8%; +1.33% / +5.7% | rejected |
| H.264 | psy 0.25 | quality -1.1%, +2.7% instr. | adopted |
| HEVC | inter TU split | quality -1.1/-0.8%, +10.2/+7.8% P instr., J +0.8% at k 0.2 | rejected (Pareto arm) |
| HEVC | 8x8 inter CUs | +8..+10% | rejected |
| HEVC | seed gate 0 / SAO stats row 1 | -0.93% at +4.8% / -0.72% at +8% | not landed |
| HEVC | 7-arm quality bundle | -1.1% at +36% | not landed |
| HEVC | psy 0.25 | +1.3% (crowd guard) | rejected |
| HEVC | luma SAO off / chroma SAO off | J +4.4% / J -0.2% at -1.6..-3.2% CPU | luma kept; chroma a Fast candidate |
| HEVC | HME vertical +-32 | bdd -2.5%, antare +2.1% | rejected |
| HEVC | skip-first CU decision | +6.4..+31.6% | rejected |
| HEVC | max TU 16 | -10..-20% CPU, +4.9% BD | opt only |
| AV1 | inter tx split (energy 0.25), fixed | -1.38/-0.90%, +10.3/+5.0% P instr., J ~+0.9/-0.1 at k 0.2 | off; Pareto seed |
| AV1 | P-frame intra modes + CfL | +0.05%; with DC test J worse | rejected |
| AV1 | joint UV/luma CDEF | VAL PSNR +11.5%, homes390 +108% | not promoted |
| AV1 | planner leaf bits; default-CDF partition pricing | J +1.5%; +0.15/+1.24% | rejected |
| AV1 | `new_rate_scale` 0.5; exact 8-tap refinement | +0.24%; +30% CPU | rejected |
| AV1 | zz gates 2/3/4 | +1% for -1.1% CPU | rejected |
| AV1 | deblocking (Default) | J -3.6% at k 0.2, +7.5% instr. | adopted in Default; Fast off |
| VP9 | greedy level RDO (cheap trellis) | J +1.8% (PSNR +8.5%, VMAF +14.8%) | rejected |
| VP9 | 1/8-pel MVs | mixed, +30-70% time | off |
| VP9 | `inter_tx_depth` 0 | +6.7% | rejected |
| AV2 | inter tx types / IDTX only | -0.7% at +7..13% / +0.3% | off |
| AV2 | switchable interpolation filters | J +0.4..+0.9% | off |
| AV2 | intra ADST_ADST | -0.45% at +9% | adopted |
| AV2 | `coeff_trim` on P frames | J -2.7% | adopted |

Never tried in any codec: more than one active reference, RD over several
candidates, RDOQ/trellis in H.264/HEVC/AV1, rectangular partitions (beyond
H.264's), OBMC, warped / global motion, compound, palette / IntraBC, AV1
filter intra and angle deltas, loop restoration, HEVC AMP / transform skip,
H.264 I8x8 and weighted prediction.

## 7. Next steps and caveats

- The section 5 numbers are 2 clips (crowd, pan), 150 frames, fixed QP: good
  for ranking, not for adoption. Static and low-light clips are missing, and
  they are where references, CDEF and skip behave differently. Each arm
  needs our own screen (J_real, class guards, long GOP, homes390).
- The SVT M10 -> M11 step (+19.8% / +9.5%) is only 1.5 / 0.7 points
  deblocking. The rest (DC-only intra, 8x1 window and no pre-HME, fixed
  filter, approximate rates, CDF adaptation off, no chroma search, no SB λ
  modulation) cannot be split from the CLI. Splitting it would mean a
  patched SVT build (BSD, allowed), which is the cheapest way to rank Fast
  levers 3/5 and Default arm 3 before building them.
- Cheapest first moves: Fast levers 4, 6 and 8 and Default arm 6 are params
  only (add them to the next `nceval.tune` spaces). Default arm 3 is params
  only for the window part.
- Data: `~/nanocodec-data/work/toolsets/` (results.sqlite, sweep logs,
  `cg/ir.txt`, run.sh / chain.sh / cg.sh, `presweep.py` = the sweep driver
  with the in-process anchor variants, `bd.py` = the BD tables). Not
  checked in: they are one-off research scripts.
