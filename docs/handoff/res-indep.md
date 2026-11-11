# Resolution independence (720p vs 360p upscaled at the same bitrate)

Branch `res-indep` (worktree `~/nanocodec-data/worktrees/res-indep`, target
`~/nanocodec-data/targets/res-indep`). Experiment-only hooks (not for
landing) live in the detached worktree `~/nanocodec-data/worktrees/res-indep-exp`,
binary `~/nanocodec-data/targets/res-indep-exp`. Scripts and results:
`~/nanocodec-data/work/res-indep/` (streams, JSON rows and PNGs only).

Goal (Mark, 2026-11-10): at the same bitrate 720p must not look worse than
360p encoded and upscaled. Only two format reasons are genuine: about one
more bit per MV component, and the upscaler's free smoothing across block
edges at extreme starvation. Superres or resolution switching is not the fix.

## Protocol

Protocol of `docs/analysis/av1-low-bitrate-resolution-and-deblocking.md`
(vvc-dec-conformance branch): FoodMarket, ParkJoy, CrowdRun; 300 frames at
30 fps; one keyframe; 1 s buffer; peak 2x the target; bilinear 640x360 down and
up, left-sited chroma. Everything is scored at 720p against the 720p source.

- `pt.py BIN clip kbps res label [--codec C] [--std] [param=..]`: encode
  (gated: own decoder, `--std` adds the standard decoders) and score PSNR,
  MS-SSIM and VMAF v1. Writes the AV1 bit accounting (`nceval.streamstats`),
  the experiment binary's leaf-size areas (`NC_EXP_STATS`), and the seam_trace
  texture measures (`detail.py`: detail kept, cells smoothed, mixed
  neighbours) on frames 60/150/240.
- `compare.py`: captioned side-by-side crops. `perframe.sh`: per-frame PSNR-Y.
- `dump360.py` with the experiment binary's `NC_EXP_MVS` / `NC_EXP_MODE`
  (`part`, `mv`, both): replays the 360p stream's partitions and/or
  vectors x2 at 720p (the "360p-equivalent" oracle).

## Findings (FoodMarket 100 kbps, AV1, per-frame mean PSNR-Y)

360p 26.99; 720p today 26.24; 720p with 360p partitions mirrored 26.93.

1. **Partitions, a bug, about 0.7 dB.** 720p put 78% of its area in 32x32
   blocks, which is 360p's 16x16. The cause is the planner's leaf cost, SVT's
   mean-removed variance. At the median the four children had the same
   squared error as the parent (same vectors), yet 12% less variance because
   each child removes its own mean, which is never coded at these rates. The
   fix is `planner.dc_bits` (4, in planner λ), plus a λ-aware size cap and
   bias past the quantiser ceiling. Neither the 32x32 cap (it fires on 9% of
   superblocks) nor the adapted partition CDF caused it: the CDF does lock in,
   NONE at 64 costs 10 bits, but bounding it did not help.
2. **The quantiser ceiling, partly genuine.** With mirrored partitions, 720p
   equals 360p in every segment except where 360p's qindex rises above about
   220. There the equivalent 720p step (2x) exceeds AV1's largest (1828), and
   720p loses 0.5–0.7 dB in those segments. ParkJoy and CrowdRun at 100 kbps,
   and CrowdRun even at 300 kbps, sit deep past the ceiling (720p rate-control
   index 270–285). The skip-everything RD check and the dead zone past the
   ceiling are worth only +0.07 dB if disabled. A standard tool that raises the
   high-frequency step past the ceiling is quantisation matrices (AV1
   `using_qmatrix`, HEVC/VVC scaling lists); they are not implemented on the
   encoder side.
3. **MV bits, genuine:** +37 bits/frame (1%) with identical vectors.
4. **Our own full-resolution vectors are better than the 360p ones** once
   partitions match. Key frames are not a cause: equal PSNR at 24.3 vs 26.9
   kbit.
5. **Upscaler smoothing:** routing our 720p output through 360p and back
   loses 0.1–0.15 dB, so the gain is not in PSNR. Visually, 720p keeps more
   detail (detail kept 0.30 vs 0.19) but has 2–3x the mixed-neighbour
   patchwork (2.2% vs 0.8%). Those seams are mostly copied forward by skipped
   blocks, where AV1 deblocking cannot reach (see `blocky-seams.md`). The
   encoder tool that addresses them is OBMC (AV1/AV2), which the encoder does
   not implement.

ParkJoy and CrowdRun (AV1, PSNR-Y and MS-SSIM; 360p, 720p today, this fix,
mirrored 360p partitions): PJ 100k 19.98/.617, 19.70/.592, 19.76/.600,
19.81/.616; PJ 300k 21.05/.723, 21.17/.724, 21.20/.727; CR 100k
20.60/.639, 19.87/.566, 20.00/.584, 19.98/.596; CR 300k 22.07/.754,
21.79/.743, 21.82/.746. At 720p all of these except PJ 300k are past AV1's
largest quantizer: the rate-control index averages 251–286, against 203–249 at
360p. At CR 100k, 720p looks far worse by eye: stale 32/64-sample patches
where 360p is a smooth blur. That is the ceiling regime: λ is about 8x past
qindex 255, 85% of blocks are skipped (73% at 360p), and each coded block is
dearer because AV1 cannot quantise coarser. Without the dead zone past the
ceiling it is worse (−0.5 dB). The sub-pixel seed gate is not the reason
720p's NEWMV vectors are almost all whole-sample there: disabling it changes
nothing.

Other codecs (FoodMarket 100 kbps, 360p / 720p / 720p dc_bits=4, PSNR-Y and
MS-SSIM): HEVC 27.00/.781, 26.48/.754, 26.60/.762; VVC 27.26/.794,
27.07/.781, 27.11/.783 (not at its ceiling); VP9 27.09/.786, 26.79/.767,
26.80/.768 (already 81% 64x64, at the ceiling); AV2 27.32/.792,
27.20/.775, 27.24/.776; H.264 25.00/.679, 22.15/.540 (16x16 macroblocks, a
genuine limit). At 300 kbps 720p matches or beats 360p in PSNR for every
large-block codec. MS-SSIM is within 0.01.

## Landed

- `nc-encoder` planner: `planner.dc_bits` = 4 and λ-aware cap and bias past the
  ceiling. Real-use screen at k 0.1, proxy-6: AV1 J_real −1.5%, HEVC −0.6%,
  no guards tripped. H.264 is byte-identical: it has nothing to plan.

- AV1 `planner_leaf_bits` (the cheapest inter leaf at its cheapest contexts;
  AV1 returned 0, so a split paid only partition symbols). After the planner
  fix, 720p still split for whole-sample variance gains worth 0.2–0.6 λ
  (median) against 3 extra leaves. 720p AV1 PSNR-Y / MS-SSIM: FoodMarket
  100k 26.76/.766 → 26.83/.769, 300k 29.92/.876 → 30.01/.879, ParkJoy 300k
  .727 → .731, CrowdRun 100k unchanged. Screen at k 0.1: proxy-6 `J_real`
  −0.8%, no guards. Averaging over contexts (VP9's estimate) merged more but
  tripped the crowd guard (+4.5%, `J_real` +1.8%). A fixed 3 bits: +0.5%. A
  fixed 1 bit: −0.9%, a little more merging than this estimate.

- AV1 `av1.ceiling_tx_split` (2): a 64x64 inter block uses four TX_32X32
  from twice the λ at qindex 255. AV1's TX_64X64 dequantiser divides by 4
  (§7.12.3), so at qindex 255 one level adds 1828/512 = 3.6 sample values of
  basis amplitude. 180p and 360p CrowdRun at 100 kbps quantise at about 6.3
  (TX_16X16 at qindex 212); TX_32X32 gives 7.1. 720p AV1 100 kbps, PSNR-Y /
  MS-SSIM: CrowdRun 20.00/.584 → 20.21/.605 (visibly fewer checkerboard
  patches), ParkJoy 19.75/.600 → 19.78/.603, FoodMarket unchanged. Splitting
  from just past the ceiling cost FoodMarket VMAF −1.6.

The 180p check (Mark's challenge). At 720p a 64x64 block covers the same
picture as a 180p macroblock (225 of each per frame). FoodMarket 100 kbps:
720p with 64x64 blocks and TX_64X64 scores 26.92/.780, against 180p AV1
26.67/.782 and 180p H.264 26.48/.772. So at FoodMarket's rate the format is
not the limit: the qindex 255 step (3.6 per level) is coarser than what 360p
(3.25 at q214) or 180p (2.9 at q171) actually use. At CrowdRun 100 kbps
TX_64X64 is 1.75x too fine (AC) and 1.4x (DC). The TX_32X32 split above is
the in-format answer.

Audit: motion range is not binding (720p ParkJoy horizontal vectors p99 66,
max 75 px, the same as 360p in 720p units; seeds reach past the HME ±64).
The noise, still and static thresholds are per sample or per 8x8 block.
OBMC cannot remove the dominant seams: they are inherited (copied by
skipped blocks from the reference, `blocky-seams.md`), and OBMC only blends
neighbouring vectors' predictions at block edges.

## VVC 64-point transform with the planner (2026-11-11)

**Update 03:00: `vvc.tx64` reverted to 0 in Default** (leaf cost kept). VAL
`bodycam_airport` (k 0.1, 150 f): tx64 on +14.5% `J_real`, three guards
(class quality +15.3, quality-low +13.8, worst-1% NEG +3.1). Not the
ceiling case: airport codes at QP 25–32, PSNR-Y 47–51 dB, and the
approximate 64-point forward (2x2 mean then 32-point DCT) loses 0.4–0.6 dB
there (direct encodes, 150 and 400 kbps). Fix needed: an exact 64-point
forward, at least at fine quantisers. The leaf cost alone on airport:
−2.4% BETTER, no guards.


`vvc.tx64` (850f8b9f) turned on in Default together with a VVC
`planner_leaf_bits` (cheapest skipped CU: skip flag at its cheapest context
plus `merge_idx` bin 0). With tx64 alone the planner's 64x64 share did not
grow (no per-leaf cost; 720p FoodMarket 100k 51% 64x64); the leaf cost takes
it to about 78%. Merging harder (bias 800 / 900) loses. 720p VVC, PSNR-Y /
MS-SSIM, standard-decoder gated:

| | head | tx64 | leaf | tx64 + leaf |
|---|---|---|---|---|
| bodycam 100k | 26.33/.742 | 26.42/.743 | 26.38/.744 | 26.45/.743 |
| bodycam 300k | 29.07/.844 | 29.07/.844 | 29.15/.846 | 29.16/.846 |
| FoodMarket 100k | 27.13/.783 | 27.17/.782 | 27.17/.787 | 27.23/.786 |
| FoodMarket 300k | 30.17/.886 | 30.18/.886 | 30.20/.887 | 30.23/.887 |

Real-use screen at k 0.1: leaf alone proxy-6 `J_real` −0.1%; tx64 + leaf
TRAIN BETTER −0.9% (full −0.7%, low −1.2%), no guards. Fast keeps tx64 off
(CPU not measured against its bars).

## Key-frame partitions (2026-11-11)

Encoder-side CU dump (experiment tree, `NC_EXP_CUDUMP`) against VVenC's
all-intra partitions (vvc-fable `st/vi_*.cu`, 4 TRAIN clips, QP 32/42):
we under-split 17–31% of the area (mostly 64x64 where VVenC has 32x32) and
over-split 10–21% (8x8 where VVenC has 16x16). Scripts:
`~/nanocodec-data/work/res-indep/intra/{cmp,ai,bd}.py`.

Landed: `planner.intra_bias` 1000 → 1050 (all-intra YUV BD −1.1 to −1.9% in
every planning codec; screen VVC −0.6%, AV1 −0.4%). Tried in the experiment
tree (VVC `intra::leaf_cost`, env-gated), all-intra BD vs base, Y / YUV:

| leaf cost | Y | YUV |
|---|---:|---:|
| best of planar/DC/H/V | −1.5% | +2.4% |
| + reference-noise term 0.1 · step²/12 per copied sample | −1.7% | +0.2% |
| + noise 0.25 | −0.8% | −0.1% |
| + noise ≥ 0.5 (directions never pay; same as DC) | 0.0% | 0.0% |
| + chroma DC term | −1.8% | +0.5% |
| bias 1050 alone | −2.6% | −1.1% |

Directions help luma but the extra splits cost chroma that a DC chroma term
does not capture; the VVenC replay's 5% needs a cost that models chroma
signalling per CU (mode, CBFs) as well.

## Morning table (2026-11-11, head 1896ee97)

720p against 360p encoded and bilinear-upscaled, every large-block codec,
Default preset, protocol above (300 frames, 1 s buffer, one key). Scored at
720p. Detail = seam_trace detail kept (frames 60/150/240, higher keeps more
texture); patchwork = mixed-neighbour pairs % (lower is less blocky). Every
stream passed the standard decoders and our own bit-exactly.

| Clip | kbps | Codec | 360p up: PSNR-Y / MS-SSIM / detail / patchwork% | 720p: PSNR-Y / MS-SSIM / detail / patchwork% | 720p − 360p (dB / MS-SSIM) |
|---|---:|---|---|---|---|
| food-market | 100 | AV1 | 27.12 / 0.783 / 0.19 / 0.84 | 26.87 / 0.773 / 0.30 / 2.48 | -0.25 / -0.011 |
| food-market | 100 | HEVC | 27.02 / 0.781 / 0.19 / 0.93 | 26.62 / 0.764 / 0.26 / 1.64 | -0.40 / -0.017 |
| food-market | 100 | VVC | 27.25 / 0.792 / 0.20 / 0.99 | 27.13 / 0.783 / 0.31 / 1.63 | -0.13 / -0.009 |
| food-market | 100 | VP9 | 27.07 / 0.785 / 0.18 / 0.69 | 26.72 / 0.765 / 0.35 / 1.93 | -0.35 / -0.020 |
| food-market | 100 | AV2 | 27.35 / 0.793 / 0.20 / 0.68 | 27.38 / 0.787 / 0.34 / 1.75 | +0.03 / -0.007 |
| food-market | 300 | AV1 | 29.60 / 0.882 / 0.24 / 0.66 | 30.00 / 0.879 / 0.39 / 1.07 | +0.40 / -0.004 |
| food-market | 300 | HEVC | 29.57 / 0.881 / 0.24 / 0.59 | 29.70 / 0.875 / 0.41 / 1.24 | +0.12 / -0.007 |
| food-market | 300 | VVC | 29.68 / 0.885 / 0.24 / 0.80 | 30.18 / 0.886 / 0.44 / 0.89 | +0.49 / +0.001 |
| food-market | 300 | VP9 | 29.35 / 0.877 / 0.23 / 0.72 | 29.92 / 0.878 / 0.33 / 0.67 | +0.57 / +0.001 |
| food-market | 300 | AV2 | 29.49 / 0.880 / 0.23 / 0.45 | 30.37 / 0.888 / 0.43 / 0.84 | +0.89 / +0.008 |
| park-joy | 100 | AV1 | 20.00 / 0.619 / 0.07 / 0.23 | 19.86 / 0.610 / 0.11 / 1.19 | -0.14 / -0.009 |
| park-joy | 100 | HEVC | 19.89 / 0.608 / 0.07 / 0.35 | 19.77 / 0.601 / 0.09 / 0.88 | -0.12 / -0.007 |
| park-joy | 100 | VVC | 20.06 / 0.629 / 0.08 / 0.34 | 19.98 / 0.628 / 0.12 / 1.21 | -0.07 / -0.001 |
| park-joy | 100 | VP9 | 20.02 / 0.626 / 0.07 / 0.35 | 19.85 / 0.615 / 0.12 / 1.31 | -0.18 / -0.010 |
| park-joy | 100 | AV2 | 20.09 / 0.632 / 0.08 / 0.20 | 20.02 / 0.622 / 0.12 / 1.27 | -0.07 / -0.011 |
| park-joy | 300 | AV1 | 21.05 / 0.724 / 0.10 / 0.31 | 21.24 / 0.735 / 0.18 / 1.48 | +0.19 / +0.011 |
| park-joy | 300 | HEVC | 21.01 / 0.723 / 0.11 / 0.48 | 21.03 / 0.724 / 0.19 / 1.34 | +0.02 / +0.001 |
| park-joy | 300 | VVC | 21.14 / 0.737 / 0.11 / 0.40 | 21.26 / 0.745 / 0.20 / 1.46 | +0.12 / +0.008 |
| park-joy | 300 | VP9 | 21.07 / 0.731 / 0.09 / 0.36 | 21.27 / 0.738 / 0.17 / 1.24 | +0.20 / +0.007 |
| park-joy | 300 | AV2 | 21.10 / 0.735 / 0.10 / 0.27 | 21.35 / 0.742 / 0.19 / 1.51 | +0.25 / +0.007 |
| crowd-run | 100 | AV1 | 20.59 / 0.640 / 0.10 / 0.87 | 20.38 / 0.617 / 0.15 / 2.26 | -0.22 / -0.023 |
| crowd-run | 100 | HEVC | 20.43 / 0.621 / 0.11 / 1.31 | 20.14 / 0.601 / 0.15 / 2.35 | -0.29 / -0.020 |
| crowd-run | 100 | VVC | 20.64 / 0.640 / 0.10 / 0.94 | 20.56 / 0.631 / 0.16 / 1.83 | -0.08 / -0.009 |
| crowd-run | 100 | VP9 | 20.62 / 0.636 / 0.09 / 0.71 | 20.03 / 0.596 / 0.17 / 2.13 | -0.59 / -0.041 |
| crowd-run | 100 | AV2 | 20.75 / 0.652 / 0.10 / 0.64 | 20.45 / 0.623 / 0.17 / 1.81 | -0.30 / -0.029 |
| crowd-run | 300 | AV1 | 22.07 / 0.754 / 0.12 / 0.67 | 21.82 / 0.747 / 0.25 / 2.62 | -0.25 / -0.007 |
| crowd-run | 300 | HEVC | 21.94 / 0.744 / 0.15 / 1.32 | 21.66 / 0.734 / 0.22 / 3.11 | -0.28 / -0.010 |
| crowd-run | 300 | VVC | 22.11 / 0.758 / 0.14 / 1.02 | 22.02 / 0.754 / 0.21 / 1.72 | -0.09 / -0.004 |
| crowd-run | 300 | VP9 | 22.03 / 0.753 / 0.11 / 0.63 | 21.86 / 0.747 / 0.19 / 1.63 | -0.17 / -0.006 |
| crowd-run | 300 | AV2 | 22.12 / 0.764 / 0.12 / 0.67 | 22.08 / 0.760 / 0.22 / 1.80 | -0.05 / -0.005 |

Reading:
- **300 kbps:** 720p matches or beats 360p upscaled on FoodMarket and ParkJoy
  in every codec. CrowdRun is still 0.05–0.3 dB behind, with MS-SSIM within
  0.01.
- **100 kbps:** 720p is still behind (−0.1 to −0.6 dB, MS-SSIM −0.01 to
  −0.04). The worst cases are CrowdRun on VP9 and AV2, and FoodMarket on
  HEVC and VP9. AV2 FoodMarket is at parity.
- **720p always keeps more texture** (detail 0.26–0.35 against 0.18–0.20 at
  FoodMarket 100k) and always shows 2–3x the patchwork. That patchwork is the
  visible gap: inherited seams in skipped blocks (see "Parked").

Crop sheets, frame 150 at 100 kbps (source, then 360p up and 720p per codec):
`~/nanocodec-data/work/res-indep/cmp/morning-{food-market,park-joy,crowd-run}-100.png`.
Rows: `~/nanocodec-data/work/res-indep/exp/<clip>-<kbps>-[<codec>-]H{360,720}/row.json`.

## Conclusion: seam refresh, low-frequency correction and OBMC (closed 2026-11-11)

Tried at head 902ba871 on 720p AV1, 100 kbps, CrowdRun and FoodMarket. All
streams decode bit-exactly in dav1d, aomdec and our decoder.

- **Zero-coefficient seam refresh** (seam-all): smoother, but every metric is
  lower (CrowdRun 20.37/.614 → 20.28/.603 PSNR-Y/MS-SSIM; FoodMarket VMAF v1
  22.9 → 17.4). It costs +37% instructions on crowd and +45% on static,
  because its detector runs on every skipped block.
- **RD-priced low-frequency correction** (lfs-w1): at head it almost never
  pays, so the output is unchanged.
- **Search-free OBMC** (32x32 and larger, neighbour vectors 1–16 px apart):
  every metric lower (FoodMarket 26.95 → 26.70 dB, VMAF −4.6). The k 0.1
  screen gave `J_real` +2.8% with three guards tripped. It costs +5.2%
  instructions where it fires and +1.0% where it rarely does.

Mark's verdict on the labelled sheets: all variants are quite blocky, none
is obviously better than the baseline, and 360p upscaled is still the
best-looking at 100 kbps. The line is closed.

Kept in `~/nanocodec-data/work/res-indep/`:
- `obmc-search-free.patch`
- `exp-hooks6.patch` (seam hooks)
- `cmp/sheet-{crowd-run,food-market}-100.png` and their `.key.txt` files

## Parked for Mark's eye: inherited-seam experiments (not landed)

Experiment tree `~/nanocodec-data/worktrees/res-indep-exp` (env-gated in
`nc-av1/src/backend.rs`, `seam_worth` / `seam_correction` / `seam_energy`).
Both produce conformant streams (dav1d, aomdec and our decoder agree).

- **Zero-coefficient refresh** (`NC_EXP_SEAMMODE=zero`, `NC_EXP_SEAMT`): a
  skipped inter block of 32x32 or larger whose prediction steps at an
  internal 8-aligned line where the source does not is coded non-skip with a
  two-level transform split and all-zero coefficients, so deblocking reaches
  the stale seams. 720p 100k, PSNR-Y/MS-SSIM/VMAF, mixed%: CrowdRun
  20.21/.605 → 20.14/.590, mixed 2.61 → 2.03; FoodMarket 26.83/.769/21.6 →
  26.68/.760/16.2. Visibly closer to 360p's smooth picture on CrowdRun, with
  less detail. Crops: `work/res-indep/cmp/cr100-seam.png`,
  `work/res-indep/cmp/fm100-seamlf.png`.
- **RD-priced low-frequency correction** (`NC_EXP_SEAMMODE=lf`, `NC_EXP_SEAMK`
  coefficients per 16x16 leaf, `NC_EXP_SEAMW` weight on the drop in
  excess-step energy along internal lines). It rarely pays: on CrowdRun
  never (λ is about 8x past the ceiling), on FoodMarket with weight 1 mixed
  2.35 → 2.07 at equal metrics. Higher seam weights trigger it less, because
  DC corrections per 16x16 leaf create new steps at the leaf edges (the seam
  term is mostly negative). Low-frequency coefficients do not remove a step;
  only filtering (or the upscaler) does.

## Next

- Patchwork: OBMC in the AV1/AV2 encoders (the decoders support it), or a
  seam-aware decision (code a DC correction where neighbouring skipped
  blocks disagree).
- Past the ceiling: quantisation matrices (AV1/VP9 qm, HEVC/VVC scaling
  lists).
- VVC at 100 kbps is behind without being at its ceiling: 720p still has 52%
  32x32 after the fix. Study that case first.
- Not yet audited for resolution: HME range (±64x±16 luma, half of 360p's
  reach in picture terms), and the noise and still thresholds.
