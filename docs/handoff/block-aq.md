# Block AQ: per-block QP and the persistence term

State (2026-11-10, periodic-key): H.264, AV1, HEVC, VP9 and AV2 code block
quantizer offsets; VVC codes one QP per frame. The variance and persistence
terms are off by default; the reuse term (`persist.reuse`, below) is on.

## Pieces

- `nc-encoder/src/aq.rs` (`BlockAq`): a per-8x8-cell offset field, the sum of
  the variance term (`rate.aq_strength`), the persistence term
  (`persist.strength`) and the reuse term (`persist.reuse`), pooled per
  square of the codec's quantizer granularity (`CodecBackend::BLOCK_QP_LOG2`:
  H.264 macroblock, AV1 64x64 superblock). The two heuristic terms are
  clamped to `rate.aq_max_offset`; the reuse term follows from λ and is not.
  Rate control budgets the offsets as before (`effective_block_offset`).
- `nc-encoder/src/persistence.rs`: per cell, a moving average
  (`persist.memory`) of the motion-search error per sample; offset
  `persist.strength * (log2 error - frame mean)`. Past frames only; key
  frames keep the history.
- `nc-encoder/src/reuse.rs`: the reuse term (on). The encoder tracks the
  reconstruction MSE of the 8x8 cells: a key measures every cell; the
  engine marks every inter block it coded *dirty* unless it was a copy of
  the frame before at the zero vector (a static skip, or a block the
  backend reports as one: `CodecBackend::copied_reference`, H.264 only so
  far); each inter frame then tracks one row of cells in four
  (`MEASURE_PERIOD`): a cell that moved forgets its history, a still cell
  that is dirty, unknown or moved since its measurement is measured
  (`Dsp::sse_8x8_row`), a clean copy keeps its error; refined cells are
  measured in the frame that refines them. The planner looks at the rows
  just tracked (all rows after a key) through an f32 bound per cell. A still cell is *degraded* when a coding made
  its error jump beyond the 3-sigma spread of a 64-sample MSE plus its
  source's own frame-to-frame change (`π/2·(SAD/64)²`, the noise no copy
  removes); it is then owed its earlier error until restored or its source
  moves by more than that error. A degraded cell (or one worse than its
  last coding would be at the inter level: a starved key) is refined at its
  price, `-3·log2(1+R)` QP units (λ/(1+R); R = its still run, capped at the
  next scheduled key; never below its noise step), once per doubling of R
  and only where that step can lower its error. Only degraded cells get an
  offset; block AQ averages offsets over the codec's quantizer square. Keys
  give every still cell the step that keeps its current error, within its
  price; codecs without block QP (VVC) give a key the cells' mean offset.
  Frames with no offset skip block AQ entirely (`BlockAq::active`); frames
  with only reuse offsets pool and weigh just the offset squares, take the
  frame's total bit weight from rate control's complexity pass, and rate
  control sums only the blocks coded off the frame quantizer
  (`RateController::effective_block_offset(total, offsets)`). The
  static skip is not taken on a block coded finer than the frame (it proves
  a zero residual only at the frame quantizer). `persist.still_boost` (a
  hand-set still offset) is gone. Regression test:
  `crates/nc-cli/tests/static_recovery.rs`. History and numbers:
  `rate-control.md`, "Periodic-key collapse of static regions".
- AV1 (`nc-av1/src/backend/delta_q.rs`): `delta_q_present` (only on frames
  whose blocks may carry offsets, `FramePlan::block_qp`), `delta_q_res` 0,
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

## Screens and checks (2026-11-10, AV1, persist 2 + still 3)

- J_real staged screen, k 0.1 (`work/persist-aq/screen_av1_p2s3.log`), proxy-4:
  WORSE. J_real +3.8% (full +2.3%, low +5.2%); native VMAF v1 BD +6.2%
  (pan +13.5%), PSNR +5.1%, NEG +4.5%, MS-SSIM -2.7% (better); guards pan
  and crowd quality, worst-1%. dFlicker +0.00 dB. Stopped after proxy-4
  (one free slot: proxy-6 alone would have taken over 45 min).
- Long GOP, single key, static_otw_homes390 300 f, CBR: 150 kbps VMAF v1
  thirds 82.2/84.2/85.9 -> 82.0/83.9/85.8, PSNR-YUV -0.4..-0.7 dB; 350 kbps
  VMAF +0.7..+1.2 per third, PSNR flat; flicker lower (0.094 -> 0.066,
  0.207 -> 0.170 dB). No drift.
- **The default buffer change (dd7f537f, 500 -> 1000 ms) already fixes the
  waterfall vegetation**: with it the frame-QP base left strip is PSNR 29.7 /
  VMAF 75.2 (was 25.4 / 54.7 at 500 ms), and persist adds only +0.2 dB /
  +1.2 VMAF there for -2.2 whole-frame VMAF (crops:
  `work/persist-aq/png/av1_newbase_waterfall_f60.png`). The starved region
  was starved by the key frame's budget, not by the single frame QP.
- A co-located-difference signal (`persist.signal`, branch
  `persist-aq-signal`, not landed) is no better on waterfall, pan or crowd.

Verdict: keep the persistence term off; the block-QP plumbing stays.

## Re-screen under the corrected score (2026-11-11)

J_real = PSNR-YUV, VMAF v1, MS-SSIM in thirds, every frame. `--clips adopt`,
Default, k 0.1. Every arm was WORSE at proxy-6 and stopped early, nearly
always on `bodycam_antare_0815` (the first clip measured), so the figures
are one or two clips, not class-balanced:

| lever | AV1 | H.264 |
|---|---|---|
| `rate.aq_strength` 0.25 / 0.5 | +8.5% / +11.4% | +5.0% / +5.8% |
| `persist.strength` 1 / 2 | +7.7% / +3.8% | +6.1% / +4.7% |
| aq 0.25 + persist 1 | +10.5% | +9.1% |
| variance boost 0.5 / 1 / 2 (threshold 64) | +9.5% / +13.2% / +17.8% | +13.0% / +22.5% / +31.1% |
| variance boost 1, threshold 16 | +10.9% | +17.6% |
| reuse forecast 1 / 2 | +6.6% / +6.7% | +6.2% / +4.2% |

`static_cam22` is the only clip that gains (persist 2: AV1 -3.8%, H.264
-2.2%; forecast 2, H.264: -1.9%); bodycam loses 5-15% on every lever. The
plumbing is not the cost: `aq_strength` 0.01 is +0.2% on bodycam. Probe
(AV1, bodycam, 400 kbps): aq 0.25 is -0.17 dB PSNR-Y at equal rate; boost
0.5 raises the key qindex 67 -> 82 to pay for the flat cells it refines,
-0.09 dB. Variance-led reallocation moves bits away from what PSNR, VMAF
v1 and MS-SSIM reward on this content.

- **Variance boost** (`rate.aq_boost`, one-sided, SVT-style: finer by
  `strength · (log2 threshold - log2 variance)` below
  `rate.aq_boost_variance`, never coarser): branch `aq-rescreen`, not
  landed.
- **Reuse forecast** (`persist.forecast`, `reuse_forecast.rs` on branch
  `aq-rescreen`, not landed): measured reuse is mbtree's one-step
  propagation (each cell of frame t sends `intra · (1 - inter/intra)` back
  along its vector, by area); history is its motion-compensated moving
  average (0.75); the forecast is linear in the history and its 3x3 mean
  and max (motion, motion change, variance and the persistence signal fit
  to negligible weights); offset `strength · log2(1 - f)`, f <= 0.9. Fit on
  TRAIN, 60 frames per clip (`tools/dev/reuse_forecast_fit.py` on that
  branch, source-domain motion): VAL pooled correlation with measured reuse
  0.49, history alone 0.43, the persistence signal 0.25 (per clip 0.19 to
  0.65; bodycam lowest). A better predictor of reuse, but the J_real
  result is no better than persistence: the bodycam loss does not come from
  a poor reuse signal.

Mechanism check (bodycam_antare_0815, 400 kbps CBR, 150 f, boost 0.5 vs
off; no bug found). Rate control hits the target in both arms (AV1
426.6/426.7 kbps, H.264 421.7/422.0), so the frame quantizer rises because
the bits are really spent: AV1 P qindex 163 -> 174.5, H.264 P QP 38.4 ->
41.0. At threshold 64, 86-89% of the 8x8 cells count as flat (mean planned
offset -2.2 QP, bit-weighted -1.0 to -1.4), so the boost is close to a
uniform shift that coarsens the detailed blocks carrying the bits; the
mean coded MB QP (ffmpeg) ends 0.8 coarser at equal rate. AV1 delta-q
signalling (aom-inspect "other") grows 118 -> 862 bits per P frame, 4.6%
of the frame (`delta_q_res` 0 and a distinct pooled offset per
superblock); a coarser offset grid would recover part of that, not the
+9.5%. No tool is switched off: AV1 skip area 0.45 -> 0.40 and H.264 skip
MBs 63.4% -> 63.7% (intra 16.5% -> 17.8%), frame types and cadence
unchanged.

Verdict: all variance and temporal AQ terms stay off for every codec (no
cross-codec port: none wins on AV1 or H.264).

## VP9: segment quantizers

`nc-encoder/src/segment_quantizers.rs` (shared with AV1; formerly `nc-vp9/src/block_qp.rs`): no per-block delta exists, so offsets ride on
segmentation (`SEG_LVL_ALT_Q`). Segment 0 is the frame quantizer; the others
go in coding order to the first distinct offsets of the frame, then an offset
takes the nearest in use. The engine asks the backend which offset it codes
(`CodecBackend::block_qp_offset`, identity elsewhere) before deciding each
block, so λ, coding and rate control see the coded value. One offset per
64x64 superblock; explicit ids (no temporal prediction), coded with the
frame's own tree probabilities (the tile recorder counts the ids and the
header sends the probabilities, so a frame refining a few blocks pays
almost nothing for the rest). Segmentation is on only on frames whose
blocks may carry offsets (`FramePlan::block_qp`: block AQ active, or the
stress test); other frames leave it to `vp9.skip_filter_off`. With the
reuse term on, segment ids on every block of every frame cost TRAIN
proxy-4 J_real +2.9% (`static_cam22` 60 f: the first key alone 48.7 KB
against 46.0 KB); on active frames only, with the last segmented frame's
probabilities, still +1.7%. Verified ours = vpxdec = ffmpeg per frame
(AQ 1-3, qindex 8-250, CBR, forced layers, random seeds); AQ off
byte-identical. Waterfall 360p15 300 kbps (whole PSNR / VMAF 0.6.1, left
strip PSNR / VMAF): frame QP 23.74 / 51.66, 29.26 / 73.37; variance AQ 1
23.53 / 49.23, 29.17 / 72.88; persist 2 + still 3 23.59 / 49.22, 29.19 /
73.67 (the same pattern as AV1 and HEVC on the 1000 ms buffer base).

Possible refinements, unmeasured: temporal segment-id prediction for static
content; a finer `BLOCK_QP_LOG2` (VP9 codes ids per block anyway).

## Next

Block QP for AV2.
