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
stress test); other frames code none (`vp9.skip_filter_off`, which used it
for a filter-off skip segment, removed 2026-12-02, param purge round 2). With the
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

## Layer propagation retry (2026-11-18, branch `causal-tpl`)

Prompt (Mark's codec-expert friend): VoD encoders drive AQ by MB-tree/TPL along motion
trajectories rather than statically scaling layers. The retry differs from the reuse forecast
above in four ways, each tested:

1. **Within a temporal-layer period only** (fixed or gated L1T3/L1T2): on a T0 frame, each
   block's offset modulates the static layer ladder by how much the previous period's T1/T2 frames
   and the next T0 predicted from the previous T0's block there (mbtree's propagation over that
   period, from the motion field the analysis already has, carried to the current T0 along its
   vectors). Referenced blocks keep T0 quality; unreferenced ones go towards the top layer's
   quantizer. One-sided: nothing gets finer than the ladder.
2. **Signal cost:** offsets rounded to a coarse grid (`layers.propagation_grid`, QP units) after
   pooling to the codec's quantizer square, so neighbouring superblocks share a delta.
3. **Content gating:** the forecast checks itself: each period's forecast offsets are compared
   with the offsets the measured propagation implies; a moving average of the error closes the
   gate (`layers.propagation_gate`), so content whose reuse is not predictable (shaking cameras)
   falls back to the static ladder. The gated presets also keep shaking cameras flat already.
4. SVT-AV1 `--rtc` / libaom RT: what they do, from source (below).

Stage plan (wall time; each run ≤ 30 min, whole task ≤ 3 h):

| stage | what | est. wall | parallel with |
|---|---|---|---|
| 0 | read prior work; SVT/libaom source check (subagent) | 20 min | 1 |
| 1 | `layer_propagation.rs` + params (off by default) + wiring; gate build on nc-remote; identity of the off path (AV1/AV2 presets) | 40 min | 0 |
| 2 | probe: AV1 Faster + AV2 Fast, 4 clips (static, crowd, bodycam, pan), CBR 2 rungs, 150 f, arms off / 0.5 / 1 / 1+grid / 1+gate; per-frame PSNR-Y, window flicker, rate, delta-q bits on one stream. Kill if bodycam loses and nothing gains | 20 min | - |
| 3 | survivors: fixed-QP lens (AV1 Faster) + CBR pool L1 (AV1 Faster, AV2 Fast) with `nceval.levels final-check` started alongside; L2/L3 only if L1 passes | 30 min (+30 L2/L3) | each other |
| 4 | ledger, this section, commit (land off-by-default code only if a survivor needs it) | 15 min | - |

### What SVT-AV1 `--rtc` and libaom RT do (from source)

Neither runs TPL or any MB-tree-style propagation in real-time mode.

- **SVT-AV1 v4.3.0:**
  - `--rtc` forces low delay (`Globals/enc_handle.c:4397-4399`).
  - `get_tpl()` returns 0 for `aq_mode` 0 and for `LOW_DELAY` (`:3695-3700`), and low delay sets
    `lad_mg = tpl_lad_mg = 0` (`:4074-4075`).
  - Per-SB TPL QP needs `aq_mode == 2 && tpl_ctrls.enable` (`Codec/rc_aq.c:624-626`).
  - `delta_q_present` is reset to 0 (`rc_aq.c:599`). Nothing re-enables it there: TPL, variance
    boost and cyclic refresh are all off.
  - The only causal, propagation-like piece is `non_base_boost` (`Codec/rc_crf_cqp.c:371-385`,
    applied `:438-444`). It is frame-level, for non-base layers under low delay: QP drops by
    (intra-coded SB share of the L0 reference) / 4 %. It reacts to how well the reference predicted,
    not to how much it was used.
  - Hierarchical layer offsets are fixed per layer (`:423-436`).
  - Cyclic refresh runs in CBR on the base layer only (`Codec/rc_rtc_cbr.c:305-328`).
- **libaom v3.15.3:**
  - TPL needs `lag_in_frames > 1 && enable_tpl_model` (`av1/encoder/encode_strategy.c:877-878`), so
    lag 0 never runs it.
  - A realtime-only build forces lag 0 and `enable_tpl_model = 0` (`av1_cx_iface.c:1437-1439`,
    `:427`).
  - The causal per-block piece is cyclic refresh's persistent map: blocks are classified after
    coding (`aq_cyclicrefresh.c:50-75`, `:228-244`) and selected from it plus the per-64x64 source
    SAD (`:339-370`). That is history, not backward propagation.
  - RT defaults: `CYCLIC_REFRESH_AQ`, `NO_DELTA_Q` (`av1_cx_iface.c:463-464`); `delta_q_res` 0 under
    cyclic refresh (`encodeframe.c:2315-2321`).

The literature the coordinator passed on (low-delay HEVC propagation-length QP, hierarchical
temporal-dependent RDO, distortion-propagation λ) reports 3-5.5 % against HM's static QP cascade.
That is a weaker base than our tuned ladder.

### Results (2026-11-18)

Mechanism: `crates/nc-encoder/src/layer_propagation.rs`, inside `BlockAq`. Parameters:
`layers.propagation`, `layers.propagation_memory`, `layers.propagation_grid`,
`layers.propagation_gate`. Off by default. The off path is byte-identical to its base (951c4fec0):
`preset_identity`, 306/306 streams.

One fix came out of the probe. Residual is counted only above each frame's temporal-noise floor (the
25th-percentile 8x8 SAD), so flat, noisy still cells count as copied. It did not change the bodycam
result below.

**Probe** (`~/nanocodec-data/work/causal-tpl/`, `probe.py` + `summ.py`; quick clips, 150 f, CBR
300 / 800 kbps, PSNR-Y at equal rate from the off arm's log-rate slope):

- **Gated presets (AV1 Faster, AV2 Fast).** Static and bodycam stay flat, so the term never
  engages there and streams are identical.
  - Crowd: +0.02..+0.10 dB.
  - Pan: AV1 +0.23 dB at 300 kbps; AV2 -0.06 dB at 800 kbps.
  - Frame-to-frame flicker falls about 10 % on crowd (layer pumping). The 8-frame window flicker
    rises +0.03..+0.05 dB.
- **AV1 Veryfast (fixed L1T3, the term engages everywhere).**
  - `bodycam_airport`, strength 1, grid 1: -1.5 dB, with -4 dB windows. Rate control is not the
    cause: the T0 level ends finer and the blocks coarser.
  - Grid 3 or the forecast-error gate (1.5 QP) remove that loss.
  - Static chirla loses -0.1..-0.4 dB in every arm.
- **Variants:**
  - λ-only (`propagation_lambda`): about 0 everywhere, removed again (reverts on the branch).
  - The gate (1.5): keeps about a third of the gains.
  - Grid 3: best overall.
- **Signal cost** (aom-inspect, AV1 Faster crowd 300 kbps, T0 frames): headers grow 990 -> 1054
  bits/frame at grid 1 and 1050 at grid 3, out of about 16 kbit. This is not the 118 -> 862 of the
  earlier attempt, because the offsets are one-sided and limited to T0 frames.

**Screens** (candidate: AV1 Faster / AV2 Fast + `layers.propagation` 1, `propagation_grid` 3; draw
2026-11-18, same binary d2824d446):

| | L1 | L2 | L3 | final-check (600 f, 10 s keys, ladder) |
|---|---|---|---|---|
| AV1 Faster | -0.96 % [-1.84, -0.11] | -0.71 % [-1.24, -0.14] | **-1.32 % [-1.93, -0.77] BETTER** | -0.88 % [-1.00, +0.15], **WORSE on guard**: long key pulse +0.40 dB (worst clip +1.15) |
| AV2 Fast | -0.30 % [-0.84, +0.13] | - | - | - |

- AV1 final-check, per metric (class-balanced BD):
  - PSNR-YUV +1.0 %, VMAF v1 -0.6 %, MS-SSIM -2.8 %; pan -3.0 % J, lowlight +0.7 %.
  - dFlicker (window) +0.00 dB; frame-to-frame flicker -0.05 dB.
  - Short key pulse +0.13 dB. Buffer compliance unchanged.
- Fixed-QP lens, AV1 Faster on the box, paired against its own base: Weighted -0.0, J +0.6
  (PSNR +0.4, VMAF +0.0, MS-SSIM +0.5): neutral.
- CPU: not measured. The term is a few passes over the 8x8 cells on T0 frames, analysis only.

**Decision.** Not adopted, and the code is not landed (branch `causal-tpl`, head after the reverts;
candidate presets on `causal-tpl-cand`).

AV1 Faster is a real lead: L3 BETTER, -1.3 %. It is concentrated on pan and crowd and comes through
VMAF and MS-SSIM. Two things stop it:

- the long-window periodic-key pulse guard;
- PSNR-YUV BD worse by 1 %.

Coarser unreferenced T0 blocks lower the P frames before each key in PSNR. That would explain the
pulse, but it is not verified: the absolute key against the pre-key P frames has not been compared
yet.

Next step, if retried:

1. Compare the worst pulse clip's key and pre-key P frames with the anchor (the pulse rule allows a
   pulse that comes from better P frames).
2. Pair the term with a pre-key fade, as `rate.prekey_quiet` does for the cadence.
3. Re-run the AV1 final-check.

AV2 Fast gains too little to pursue. A fixed-layer preset (AV1 Veryfast) loses on static content,
so the term would need a static gate there.

Bodycam no longer loses, but for a structural reason: the gated presets keep it flat, and grid 3 or
the gate neutralise the term when it does engage.

### Follow-up: stop before keys, adopted in AV1 Faster (2026-11-18)

**Cause of the pulse**, checked on the final check's worst clip (`pool_pan_jaad_video_0199`,
600 f, keys every 300 frames, PSNR-Y of the frame-300 key and the median of the 8 P frames before
it):

| | 300 kbps: key / P before / pulse | 600 kbps: key / P before / pulse |
|---|---|---|
| off | 25.72 / 23.50 / 2.22 | 28.13 / 25.36 / 2.77 |
| term on | 26.94 / 23.41 / 3.53 | 29.09 / 25.08 / 4.01 |

The P frames before the key barely move (-0.1 to -0.3 dB). The key itself is coded 1.0-1.2 dB finer
and is paid for after it (frames 301-330: -0.15 dB). Coarser T0 blocks lower the inter level that
rate control plans the key from.

**Fix:** `layers.propagation_prekey` 1 plans no offsets in the last `rate.prekey_quiet` seconds
before a scheduled key (the same window the cadence's quiet run-up uses). The worst clip's pulse
goes back to 2.34 / 2.77 dB.

**Final-check again** (AV1 Faster, draw 2026-11-18, 600 f, keys every 10 s, ladder):

- J **-0.88 % [-0.99, +0.21], BETTER, no guard**;
- PSNR-YUV +0.9 %, VMAF v1 -0.7 %, MS-SSIM -2.6 %;
- pan -3.1 %, crowd -0.4 %, static -0.4 %, lowlight +0.7 %;
- dKeyN -0.00 dB, window flicker +0.00 dB, frame-to-frame flicker -0.05 dB;
- buffer compliance unchanged.

**Adopted in AV1 Faster** (`layers.propagation` 1, `propagation_grid` 3, `propagation_prekey`
1). It stays off everywhere else: AV2 Fast L1 was -0.30 % [-0.84, +0.13], and fixed-layer presets
lose on static content.
