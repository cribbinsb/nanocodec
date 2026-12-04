# Realtime bitrate control

## The realised block offset's denominator (rate-runaway, 2026-12-04; branch `work/rate-runaway`)

**Defect (measured).** AV1 medium `fit_static_otw283`, 500 kbps, 60 f, `decision.early_skip=1`:
73,469 B against 173,450 with it off; from frame 9 the level climbed 5 qindex a frame to 298 with the
buffer empty. Cause: a sparse reuse-only block-AQ plan divided its offset squares' weights
(`1 + sqrt(residual activity)` per 8x8 cell) by rate control's temporal hint, another measure (the
scene's change on the half-resolution level), 4-5x smaller (frame 8: 69,924 against 282,296). Frame
8's +3 QP squares realised +39 QP (`block_ratio` 87.7), its 46,848 bits were learnt at 88x the step,
the base role's model became 2.9e4 against 10-25 for the others, decayed only 0.75 per base frame (no
hint change, so no relearn), and dominated the level solve (goal 300+). With early skip off the same
mismatch made realised offsets 5-35x their squares'.

**Landed on the branch.**
- `a71b6c26d`: the total is every cell's weight (the denominator correction). Unit test
  `realised_block_offset_stays_within_its_blocks_offsets`. otw283 60 f: early skip 1 167,250 B, 0
  164,015 B. `preset_identity` 255/387 identical (H.264 veryfast identical). Fast loops (16 clips,
  local, ranking only): AV1 medium dJ -0.39 %, instr +0.39 %; HEVC medium dJ -0.18 %, instr +0.32 %;
  AV1 medium with early skip on both builds dJ -1.04 %, instr +0.55 %. `static_recovery` passes.
- `65f130301` (review items 6 and 2): `BlockAq::complete_weights` fills every cell's weight and the
  total once (the dense plan's count as done; skipped on held frames whose offsets are ignored), so a
  steered leaf outside the sparse squares reads this frame's weight. Test
  `completed_sparse_weights_are_this_frames_everywhere`. Streams identical to `a71b6c26d` on
  `quick:crowd_mot17_09`; T0 -0.05 % instructions against it.

**Cost still open.** On crowd17 AV1 medium (30 f, callgrind) the full-cell pass costs about 240 K Ir
per T0 frame (0.19 % of 128 M): the gather of 14,400 cells' activity (`Vec::extend`, 146 K) plus
`fill_cell_weights` (27 K) and the cell reads. Not yet cut: the natural home is the pre-analysis
pass that already computes the zero-vector SADs (sum the weights there once, per the one-mechanism
rule), or a cheaper gather.

**Still to do (external review `~/nanocodec-data/work/astra-rate-runaway-review-20261204.md`).**
(3) discarded codings (`frame_plan.rs` overflow re-code `learn`, and the external recode) learn with
the planned block ratio: pass the attempt's realised ratio. (4) all-skip frames still train the
QP-responsive model: the reverse swing (hospital: AV1 veryfast level 9..138, present with early skip
off too; VP9 medium 12..138) is not fixed; trace by slot (underlying level apart from frame qindex,
skip coverage, predicted/actual, ratio), then charge syntax-only frames to the ledgers but omit or
downweight their model update; check the first responsive frame after a long still run. (5)
steering-only area weighting (`rate_plan.rs` realised offset) and `without_offsets` discarding realised
evidence on holds. No empty-buffer veto (the review: it can pin a hard first moving frame).

## Open defect: the bit predictor cannot see reconstruction drift after skips (early-skip-cost, 2026-12-04)

**What.** A frame's predicted bits (`rate_control/frame_plan.rs` `predicted_bits`) are its slot
model times the frame's complexity hint, scaled by the quantizer step. The hint
(`temporal_hint`) is measured source against source. After a run of skips that leave
residual-free blocks stale (the early skip test, `decision.early_skip`, on a near-static clip),
the reconstruction has drifted from the source while the source barely changed, so the hint
does not move and the prediction misses the residual the drift has built up.

**Measured** (H.264 fast, `pool_meva_hospital_g301`, 640x360, 150 frames at the 800 rung (424
kbps), early skip 1 against 0; frame_cost rate logs, `remote-out/hosp/fast-800` in the
early-skip-cost worktree):
- Frame 96: early skip accepts a real change, 854 B where the base codes 9,300 B; luma MSE 4.69
  against 4.01. The undershoot carried (`excess_bits`) reaches -119 K bits against -62 K, the
  buffer reads 0 from frame 98, and the level quantizer runs 2-3 lower.
- Frame 104, a cadence-boost frame (`cadence_offset` -4): `temporal_hint` 4480.7 in both arms;
  predicted 50,065 bits at QP 12, coded 255,640 bits (31,955 B), 5.1x. The base predicted
  51,617 at QP 15 and coded 8,000 (0.15x): the same predictor misses both ways on this clip.
- It stays inside the buffer: with the buffer empty the room before a re-code is the full 283 K
  bits, so the in-frame watch rightly does not re-code. The cost is afterwards: fullness 0.87,
  QP 3-8 higher than the base for 10+ frames.
- With medium's rate and zero-bound values at fast (`rate.cadence_scale` 1.4,
  `rate.first_key_bits_per_pixel` 0, `h264.inter_zero_luma_scale` 1.0) the clip's loss from
  early skip goes (one-clip loop dJ +5.78 % -> -0.84 %), but the predictor's blind spot remains.

**Open.** A complexity measure the predictor can trust after skips is the residual against
the reconstruction the frame predicts from (the analysis on the reconstruction,
`analysis.recon_reference`, already measures it where it is on), or a count of the stale area
carried since its last coded refresh. Not built or measured.

## Periodic keys without the reuse offsets (midstream-key, 2026-11-27)

Owner: periodic keys were 25-30 KB on FourPeople 854x480 at 400 kbps (keys every 150) where x264
medium codes 19.2 KB and x265 medium 20.0 KB. Measured on that clip (per-frame bytes and PSNR-Y):
the key is an intra frame at about the inter level (H.264 q32 flat: 18.5 KB at 36.6 dB, x264's
key 19.2 KB at 36.6 dB) plus 7-10 KB of the reuse term's finer still cells (`persist.reuse_keys`
2). SVT-AV1 M12's 5.2 KB key and libvpx cpu7's 8.0 KB key drop 6.7 and 6.3 dB below the frames
before them and take 30-60 frames to recover.

`persist.reuse_keys` 0 is the Default of H.264, HEVC, AV1 and VP9 since 2026-11-27 (their
`DEFAULT_PARAMS`; every other preset of the four pins 2 until screened; AV2 and VVC keep 2).
Final check, medium, 600 f with keys every 150 and 900 f with keys every 300, draw 2026-11-27,
`--strict-buffer`, no guard on any arm (J %, 90 % interval): H.264 -0.05 [-0.13, +0.02], HEVC
-0.03 [-0.13, +0.06], AV1 +0.07 [-0.05, +0.21], VP9 +0.04 [-0.07, +0.15]; AV2 +0.20 [+0.02,
+0.39] and VVC +0.32 [+0.14, +0.53] (not changed). FourPeople keys (KB) and the PSNR-Y of the
150 frames from the key: H.264 25.3 -> 18.2 (+0.00 dB: the frame after the key restores the
still cells, 8.5 KB), HEVC 26.8 -> 19.4 (-0.33), AV1 30.0 -> 19.9 (-0.54), VP9 26.4 -> 18.0
(-0.29); AV2 28.4 -> 18.7 (-0.50), VVC 26.5 -> 17.9 (-0.39). Not changed by it: a key at a
scene cut (the demo's loop point) is planned at the old scene's inter level and bounded by the
buffer alone (38.8 KB on the looped clip with keys every 300, 15.4 KB for the same picture as
the stream's first key).

## Initial buffer fullness (`--buffer-initial-ms`, BP-2 task T2, 2026-11-23)

`RateControlConfig::buffer_initial_ms` (CLI `--buffer-initial-ms MS`): the decoder buffer's
fullness when the stream starts, as x264 `--vbv-init` and SVT/libvpx/libaom `--buf-initial-sz`
set it. The controller's three buckets (peak `occupancy`, `target_occupancy`, the unclipped
`strict_occupancy`) start at `buffer_ms` less it, so every bound that reads them (the budget's
room, the re-code ceiling, the key reserve) sees the smaller start; the stream's first key is
also planned within it (`key_bits_cap`), so its loan follows the key it can send. Unset, the
buckets start empty (the decoder buffer full), exactly as before: every default stream is
unchanged. BP-2 runs ours with `--strict-buffer --buffer-initial-ms 600` in place of
`rate.key_cap_buffer=0.6`.

Check (quick set, 6 clips x 6 codecs (medium) x 5 rungs 75-1200 kbps at 720p30 scale, 150 f,
one key, peak = target, hold off, start-up lookahead off; replayed through a 1 s bucket drained
at the target, BP-2 section 7): points within one buffer at F = 0.6 s were 26.7-43.3 % with the
key cap 0.6 (before), and are 100 % with `--buffer-initial-ms 600` for every codec but H.264
(96.7 %: `crowd_mot17_09` at 75 kbps, whose key at the top quantizer is 0.62 buffers). At
F = 1.0 s every arm keeps 100 %. No point is over-rate by the BP-2 rule (R x duration + F x R,
+2 %); rate / target medians 0.970-0.985 in every arm.

## In-frame rate control, early re-codes and wind-back (recode-cpu, 2026-11-23)

The wind-back (`rate.in_frame_windback`) and key-frame watching (`rate.in_frame_keys`) were
removed 2026-12-02 (e368a0f4c; rejected in the ledger, off in every preset); the rest of this
section is the record of the measurement.

The hard buffer bound (ceiling 1.15, key cap 0.8) re-codes every frame that would pass its room;
`crates/nc-encoder/src/in_frame_rate.rs` watches the frame superblock by superblock instead. All
of it is off by default; with it off every preset codes as before (`preset_identity` 387/387
against f9534e912).

**Re-code census** (release build, AV1/AV2/H.264/HEVC/VP9/VVC at fast and medium, CBR 300/600,
1/150 and 1/300 shares; the chart's three timing clips plus pool static chad_4_109 and
otw_homes_00004, drone c004, crowd wildtrack_cam1; 12,000 frames per codec x rung; wall-time share
of each frame's encode_us on the build box, so a share, not a timing):

| | re-coded frames | share of encode time in extra codings, fast / medium |
|---|---|---|
| AV1 | 1.4 / 1.3 % | 4.0 / 5.0 % |
| AV2 | 1.5 / 1.7 % | 6.4 / 7.2 % |
| H.264 | 1.5 / 1.9 % | 3.6 / 4.8 % |
| HEVC | 0.8 / 2.0 % | 1.7 / 6.4 % |
| VP9 | 1.0 / 1.5 % | 3.5 / 7.6 % |
| VVC | 1.2 / 1.3 % | 4.2 / 4.5 % |

By class: drone 4-17 %, static 2-11 %, crowd 0-0.4 %, the chart's timing clips 0-1.2 % (the
chart times fixed QP, which never re-codes). 10-25 % of re-coded frames are coded three times;
keys carry 0-37 % of the re-code time.

**Mechanism.** Each frame's bits are predicted per superblock (complexity from the analysis:
motion error on inter frames, spatial detail on keys, blended with the last frame's actual
shares); `CodecBackend::coded_bits` reports the bits so far after each superblock (exact for AV1's
range coder and H.264 CABAC/CAVLC, priced for AV1's deferred log and for HEVC's and VVC's
recorded CUs; AV2 and VP9 do not report yet). Uses:

- `rate.recode_early`: stop a coding that has spent its room (or projects past
  `rate.recode_early_margin` rooms after `rate.recode_early_share` of it) and re-code at once; the
  projection sets the step but teaches no model.
- `rate.in_frame` (+ `rate.in_frame_proactive`): steer the block quantizer; proactive starts the
  frame evenly coarser where the last frame of its kind predicts it past the aim, then corrects by
  at most `rate.in_frame_correct_qp`. Only frames predicted within half the aim of their room are
  steered (AV1 then codes `delta_q`).
- `rate.in_frame_windback` (removed 2026-12-02): undo a superblock that pushed the projection past the threshold
  (node trial) and code it again at the raised offset. Trials open only once the projection
  nears the threshold.
- `rate.in_frame_keys` (removed 2026-12-02): keys too.

**The key failure (diagnosed).** With keys watched the first screens lost 2-6 dB on periodic
keys. Measured on AV1 fast `pool_wildtrack_cam1` 300 kbps: key 0 was byte-identical, yet rate
control learned it with a block ratio of 3.74: AV1 codes `delta_q` only on frames whose
`FramePlan::block_qp` is set, the backend still answered that steered offsets were coded, and
the realised offset fed the key model. The next key was predicted at 297.7 against 169.5 kbit
and coded 42 qindex coarser. Fixed: steered frames set `block_qp`, and AV1 reports offset 0 where
it codes none. With the fix and spatial key weights, proactive steering's periodic keys (keys watched) code
within -0.23..+0.39 dB PSNR-Y of today's on the four clips that lost (8 points, 16 keys).

**Screens** (`nceval.quick`, draw 2026-11-23, k 0 as `front_k.json`'s fixed-QP slopes are refused
for CBR screens; build 8a6bf3d3a; Ak = proactive steering, keys watched, early re-code margin 4;
Bk = wind-back 1.2, keys watched, early re-code; A = proactive without keys; L1 / probe 1/150 ;
1/300, J %): H.264 medium Ak -1.28 [-1.95, -0.45] / -0.29 ; -0.38; HEVC medium Ak -0.40 /
-1.08 ; -0.64, Bk -0.04 / -1.27 ; -1.40; AV1 medium Ak -0.41 [-0.78, -0.08] / -0.49 ; +0.22,
A -0.26 / -0.31 ; -0.12; HEVC fast Ak -0.19 / -0.41 ; +0.14, Bk -0.07 / -0.35 ; -0.78; H.264
fast Ak -0.12 / +0.03 ; -0.12; AV1 fast Ak +0.29 / -0.52 ; -0.23, A -0.01 / -0.70 ; +0.15, Bk
+0.88 [+0.03, +1.72] (texture +6.5) / -0.55 ; -0.25. Periodic-key pulse -0.06..+0.13 dB.

**CPU** (`aws_cpu_ab --key-shares`, its own three long clips, cycles on zen5 / graviton3 /
graviton4, build 620b57ec0): Ak AV1 medium +2.3..+2.8 %, AV1 fast -0.8..+1.4 %, H.264 +1.0..+2.5 %,
HEVC fast +2.4..+4.0 %, HEVC medium -0.5..-1.1 %; Bk AV1 fast -0.9..-1.8 % (1/150), AV1 medium
-0.4..+1.1 %. Callgrind (150 frames of 720p `pool_wildtrack_cam1`, CBR 300, Ak against off):
AV1 medium +1.47 %, H.264 medium +2.79 %, HEVC fast +3.23 % instructions. Of it,
`superblock_weights` took 86 M in every codec (index arithmetic per cell; now one pass over cell
rows), H.264's per-macroblock watch 55 M (now a row at a time), HEVC's item pricing about 90 M
(`estimated_item_bits` and the `BitEstimator` residual walk; not cut), AV1's `coded_bits`
23 M. These account for about 112 of the 118 M added in AV1, 155 of 160 M in H.264 and 184 of
187 M in HEVC: the added CPU is the watch, not changed coding. After the one-pass weights and
row watch for macroblocks (9325b9617): AV1 +0.76 %, H.264 +0.42 %, HEVC +2.25 %. After watching
only frames predicted within half the aim of their room (0c4147be0): AV1 +0.43 %, H.264 +0.39 %,
HEVC +0.65 %. What is left of the watch itself is `superblock_weights` (59 M in AV1 and HEVC, 41 M
in H.264 over the 150 frames: computed for every frame, as the watch decision reads it), HEVC's
item pricing on watched frames (about 28 M) and AV1's `coded_bits` (7 M); the other per-function
changes are the steered streams' own coding. After computing the weights only for watched frames
(the watch decision reads the last watched frame's bits at the planned step) and watching every key
(1465feddf): AV1 medium +0.07 %, H.264 medium +0.03 %, HEVC fast +0.16 %. Not done: keeping the RD
decision's estimated CU bits in HEVC's recorded items (pricing would become a sum).

Re-codes at 1465feddf (release; the census set above for AV1, HEVC, H.264 at fast and medium;
today -> proactive steering with keys and early re-codes; re-coded frames, their time in units of
the median single-coded frame, keys re-coded): AV1 fast 172 -> 132, 956 -> 724, 10 -> 10; AV1 medium
148 -> 109, 1630 -> 1038, 11 -> 2; H.264 fast 180 -> 98, 914 -> 500, 11 -> 2; H.264 medium 222 -> 143,
1230 -> 886, 10 -> 1; HEVC fast 97 -> 70, 452 -> 395, 0 -> 0; HEVC medium 244 -> 155, 2141 -> 1486,
4 -> 0. Bytes within +-0.1 %.

**Prior work.** Row steering at the re-code room was rejected on 2026-11-14
(docs/analysis/within-frame-rate-control-2026-11-14.md section 4.2).

## Key distance (key-share-enc, 2026-11-22)

Owner (2026-11-22): key distance is part of every key cost estimate, screen and decision; at least
150- and 300-frame intervals are considered. One shared feature carries it,
`crates/nc-encoder/src/key_interval.rs`: `ln(N / 300)`. `N` is the key period: since the
schedule fix below every key restarts the schedule, so each key serves a whole period (a later
requested or scene-cut key cannot be foreseen); 10 s of frames with no scheduled key (intra
refresh). Each
setting that should follow it has a weight, default 0, and 0 codes today's streams exactly
(`preset_identity` 387/387 identical against 245937f4b). Positive weights put more into keys of longer intervals; a term
never turns a gate or search on or off.

**Inventory.** "Knows N" means the setting reads the key period or distance today.

Quality (CBR, `crates/nc-encoder/src/rate_control.rs`):

| Decision | Where | Knows N? | Should it? | Term |
|---|---|---|---|---|
| Key step: finer of level step and budget step, floored by the allowance | `key_step` 1482 | through the budget only (below) | yes | via the two rows below |
| Quality requirement: inter level minus `rate.key_level_finer` | `key_quality_step` 1499 | weight only | yes | `rate.key_level_finer_ln_interval` (5e9ba6a5b; never screened, removed 2026-12-03) |
| `rate.key_quality_match` (key at the inter frames' measured PSNR) | `quality_matched_ratio` 1593 | no | no: a calibration of where "equal quality" is, the value judgement is the finer term on top | - |
| `rate.key_level_mean` (layered keys at the mini-GOP mean) | `key_quality_step` | no | no: a reference point, as above | - |
| Key budget: `keyframe_boost` (first key x `rate.first_key_boost_scale` 2.5) over a repay phase of F = min(period, `rate.key_repay_seconds` 5 s) frames, key = b·U·F/(F-1+b) | `key_boost` 1134, `budget_at` 1169, `repay_frames` 1022 | only below 5 s: **every period of 150 frames or more at 30 fps gets the same key budget** | yes | `rate.key_boost_ln_interval` (never screened, removed 2026-12-03) |
| Repay horizon (`rate.key_repay_still_seconds` and the first-key re-plan: removed unscreened 2026-12-03) | `repay_seconds_for_key` 1035 | capped at the period | no further: a repayment schedule, not a value | - |
| `rate.key_cap_buffer` 0.8 buffers, first-key lookahead cap | `key_bits_cap` 1116, `first_key_lookahead` 187 | no | no: the receiver's buffer (delay), which does not depend on N | - |
| `rate.key_cap_gop` (removed 2026-11-30: off everywhere, measured worse 11-09 and 11-16) | - | - | - | - |
| Allowance: peak channel, physical buffer, re-code ceiling 1.15, repayable loan | `key_allowance` 1686, `recode_ceiling` 1369, `repayable_key_bits` 1699 | repayable loan through F | no: physical bounds | - |
| `rate.key_reserve` (room kept before a scheduled key) | `key_reserve_room` 1297 | frames to the key (for draining) | no | - |
| `rate.key_still_boost` (off), `rate.key_hold_still` (off, user latency option) | `key_still_offset` 1616, `holds_still_key` 1668 | no | the still boost is a QP offset beside `key_level_finer`, so the finer term covers it additively | - |
| `rate.key_recode_miss`, `rate.key_plan_first` (removed 2026-11-30: off everywhere, measured worse 11-21) | - | - | - | - |
| Reuse offsets on keys (`persist.reuse_keys` 2) | `reuse.rs` `ReuseTerm::key_cells` | no | not changed: per cell, planned from the cells' last coding | - |
| `rate.prekey_quiet`, `rate.period_key_saving` | P frames before a key | frames to the key | - | - |

Quality (fixed QP):

| Decision | Where | Knows N? | Term |
|---|---|---|---|
| HEVC, VVC key QP offset: 12 (HEVC) at 60 frames, +3 QP per factor 5 of the period, clamped to +-3 | `key_qp.rs` `fixed_qp_key_offset` 31; `nc-hevc/src/backend.rs` 1366, `nc-vvc/src/backend.rs` 1027 | yes, but saturated from 300 frames (150 f: +1.7 QP, 300 f and longer: +3) | `rate.fixed_qp_key_ln_interval` adds on top |
| H.264 `h264.keyframe_qp_offset` 6 | `nc-h264/src/backend.rs` 83, 2808 | no | `rate.fixed_qp_key_ln_interval` |
| AV1, VP9, AV2 `keyframe_step_permille` 240 | `nc-av1/src/backend.rs` 680, 3437; `nc-vp9/src/backend.rs` 181; `nc-av2/src/backend.rs` 79 | no | `rate.fixed_qp_key_ln_interval` |
| `rate.fixed_qp_moving_key` 6 (coarser under camera motion) | `moving_camera.rs` 102 | no | it and the new term are one offset on the engine's key quantizer (`encoder.rs` 865, `fixed_qp_key_finer` 1057) |

The new term applies in the engine to the key quantizer every backend offsets from, so one
weight means the same step change in every codec; HEVC and VVC keep their own period curve under
it. An explicit `--key-qp-offset` holds as given (no term).

Effort (CPU) on keys:

| Decision | Where | Knows N? | Term |
|---|---|---|---|
| `planner.key_rd_split` on/off, `key_rd_deeper` / `shallower` / `shapes`, `key_rd_leaf_first` | `rd_split.rs` `of_key` | no | discrete, a per-rung choice; screened at both shares (below) |
| `planner.key_rd_margin` (`key_rd_merge_margin` removed 2026-12-03) | as above | weight only | `planner.key_rd_margin_ln_interval` (5e9ba6a5b; never screened, removed 2026-12-03) |
| `effort.key_regular_fraction` (share of key superblocks at regular effort) | `effort_class.rs` 285 | no | `effort.key_regular_fraction_ln_interval` (+ w·ln within 0..1; never screened, removed 2026-12-03) |
| `planner.intra_plan` | planner | no | not built: ranking cuts below the leaf search; queued |
| `quant.trellis_key`, `quant.rd_trim_key` | `trellis.rs` 60, `rate_trim.rs` 76 | no | binary, per rung, screened at both shares |
| Codec key tools: H.264 `intra8x8` (1: keys), `intra8x8_rd_candidates`, `trellis_i8x8`; HEVC `key_intra_coarse`; VVC `trellis_key_lambda_scale`, `dep_quant_key_scale`; AV1 `keyframe_*` (tx-type search, intra RD candidates, directional, angle deltas, filter intra, CfL, flat gate, model candidates), `key_rect_partitions`; AV2 `key_rounding_q7`, `key_plan_chroma` | each backend's param group | no | through the shared effort overlay (below); no per-codec term |

**Codec-local key tools follow the distance through the effort overlay.** A key frame's light
superblocks take the `light.*` settings (`effort_class.rs`), and the share of key superblocks kept
regular is `effort.key_regular_fraction` (its distance term
`effort.key_regular_fraction_ln_interval` was removed unscreened, 2026-12-03). Any backend parameter in the codec's
`CodecBackend::SUPERBLOCK_PARAMS` can be given a light value, so its key search is spent on fewer
superblocks of short-GOP keys and more of long-GOP keys with no codec-specific distance code:
AV1 `keyframe_cfl`, `keyframe_intra_modes`, `keyframe_directional`, `keyframe_angle_deltas`,
`keyframe_directions`, `keyframe_intra_rd_candidates`, `keyframe_satd_modes`,
`keyframe_model_candidates`, `keyframe_flat_gate`, `keyframe_flat_gate_size_scale`,
`keyframe_rank_max_log2`; HEVC `intra_nxn`, `quant.trellis`; and the engine's `decision.*` /
`planner.*` key searches in every codec. Not reachable that way (frame-level only, so per-superblock
switching would have to be added in the backend first): H.264 `intra8x8` / `intra8x8_rd_candidates`
/ `trellis_i8x8` (no SUPERBLOCK_PARAMS), HEVC `key_intra_coarse`, VVC `trellis_key_lambda_scale`
/ `dep_quant_key_scale`, AV1 `keyframe_tx_type_search` / `key_rect_partitions` /
`keyframe_mode_tx_type`, VP9 and AV2 (no SUPERBLOCK_PARAMS); `quant.trellis_key` and
`quant.rd_trim_key` are frame-level switches. A tuning space reaches the first group with
`light.<param>` values plus `effort.key_regular_fraction` below 1 and its distance weight.

**Rate control at 150 against 300 frames.** By the code, the key's budget and caps do not
follow the distance past 5 s: the repay phase is F = min(period, `rate.key_repay_seconds`) frames
(`repay_frames`), so at 30 fps a key every 150 frames and one every 300 get the same boost, budget,
repayable loan and caps (0.8 buffers, re-code ceiling 1.15); the key's share of the stream's bits
doubles at 150. The assumption is "one 5 s repayment", not a GOP length; the boost term above
moves keys that sit at their budget, not keys at the 0.8 cap (below). Measured (rc_oracle, medium, 600 f, quick draw `key-share-enc`, 8 clips, 1 s buffer,
build 245937f4b; `~/nanocodec-data/work/key-share-enc/`), BD-J of the hindsight replays that code
every periodic key 2 / 4 QP finer (`keyp_2`, `keyp_4`) against the replayed stream:

| keyp_2 / keyp_4 BD-J % | keys every 150 f (5 s) | keys every 300 f (10 s) |
|---|---|---|
| AV1 medium | -1.82 / -4.80 (static -4.3 / -8.8, drone -4.5 / -13.7, chad -5.1 / -14.1) | -0.70 / -1.97 (static -1.3 / -2.6, drone -2.4 / -6.5, chad -5.1 at keyp_4) |
| HEVC medium | -1.92 / -4.57 (static -4.9 / -9.7, drone -4.6 / -12.5, chad -14.5 at keyp_4) | -0.62 / -2.03 (static -0.9 / -3.3, drone -2.2 / -6.2, chad -1.1 / -5.1) |

Finer periodic keys gain on still, crowd and drone clips at both lengths, about 2.4 times more
with keys every 150 frames than every 300 (lowlight, pan and bodycam lose 0.2-1.4 %). The AV1
10 s and HEVC 5 s cells are re-runs on their own boxes: the first batch ran the four commands on
one box and their rate logs collided (six clips logged no periodic key). Every gain below breaks
the buffer bound.
- `rate.key_level_finer` 2 and 4 as live arms move almost nothing (AV1 at 5 s: +0.01 / -0.01 %,
  HEVC at 10 s: 0.00 / -0.12 %; most clips unchanged) while the replayed finer keys gain. **Why
  (rate logs of the AV1 5 s run):** on the clips that gain (static, crowd incl. chad, drone) every
  periodic key is planned at exactly `rate.key_cap_buffer` x the buffer (predicted bits = 0.80 of
  a 1 s buffer: homes 132 k 105 kbit, chad 150 k 119 kbit, homes 528 k 420 kbit, chad 300 k
  238 kbit) at the inter level's quantizer, well above its budget (homes 132 k: budget 38-45 kbit).
  The key is bounded by its allowance (`key_allowance`: the 0.8 cap), so neither a finer level nor
  a larger budget reaches it. On the clips whose keys are not capped (lowlight, pan, bodycam,
  winter) the key sits at its budget and a finer key loses.
- **The replays break the buffer bound.** Peak buffer of the hindsight replays (1 s buffer,
  ceiling 1.15), per class, replay / keyp_2 / keyp_4: AV1 at 5 s static 1.10 / 1.43 / 1.84 (4 of 4
  points over 1.15 at keyp_2), crowd 1.15 / 1.33 / 1.75 (4 of 8), drone 1.15 / 1.39 / 1.69 (4 of 4);
  AV1 at 10 s static 1.09 / 1.37 / 1.81, crowd 1.12 / 1.24 / 1.65, drone 1.14 / 1.55 / 1.81; HEVC
  at 5 s static 1.15 / 1.47 / 1.97, crowd 1.15 / 1.32 / 1.71, drone 1.15 / 1.30 / 1.65; HEVC at
  10 s static 1.15 / 1.48 / 1.96, crowd 1.13 / 1.22 / 1.76, drone 1.15 / 1.38 / 1.77.
  Lowlight, pan and bodycam stay inside (peaks 0.46-0.98) and lose 0.0-1.4 %. So the replays'
  gain is a key larger than the buffer allows; within the 1.15 ceiling and the 0.8 cap there is
  no finer periodic key for the live controller to deliver on these clips, and none was built.
  What is left inside the bounds is the gap from the 0.8 cap to the ceiling's room (measured flat
  at 150 f with one key: cap 1.0 J +1.52 % against +1.53 % at 0.8, "Buffer as a hard bound").
- **`rate.key_cap_buffer` 1.0 with periodic keys** (live arm against 0.8, AV1 medium, same 8 clips
  and draw; diagnostic, not adoption evidence): J -1.41 % with keys every 150 frames (drone -4.8,
  static -1.9, crowd -1.6, bodycam -0.15, lowlight and pan 0.00), -0.42 % every 300 (drone -2.1,
  crowd -0.6, static +0.25). Peak buffer within the ceiling on every point (static 1.10 -> 1.14,
  drone 1.15 -> 1.15 at 5 s; none of 31 over 1.15 at either length), rate +0.1..-1.2 %. The cap is
  worth about three times more at 1 key in 150 than in 300: a screen candidate at both shares.
- **Adopted as the engine default where it passed** (2026-11-22). `nceval.quick` on all 18
  medium / fast / faster rungs (probe at both shares): every one CONTINUE. `nceval.train` (base
  df1506a5, each rung's front k; L3 150 f one key, final check at 1/150 and 1/300), L3 / final
  check J: passed H.264 medium -0.14 / -0.77 %, fast -0.37 / -0.87, faster -0.25 / -0.93; HEVC
  medium -0.53 / -1.14; VVC medium -0.43 / -0.78, fast -0.07 / -0.97, faster -0.12 / -0.73; AV1
  medium -0.15 / -0.72, fast -0.13 / -0.65; VP9 fast -0.25 / -1.14. Ejected on L3 alone (the
  final check BETTER on each, -0.58..-0.79 %): HEVC fast -0.06 [-1.20, +1.10], faster -0.05
  [-0.19, +0.09]; AV1 faster +0.17 [+0.02, +0.32]; VP9 medium +0.10 [-0.07, +0.26], faster
  +0.23 [-0.02, +0.48]; AV2 medium -0.20 [-1.04, +0.64], fast +0.08, faster +0.18 [-0.00, +0.36].
  L3 is 150 frames with one key, so it sees only the larger first key; the ejected rungs keep 0.8
  (VP9 and AV2 in their `DEFAULT_PARAMS`, the others in their preset files), as do the unscreened
  rungs. A cap for periodic keys only (the first key at 0.8) is the variant for the ejected rungs.
  Long single-key runs (1200 f, 3 long clips x 4 rungs, cap 1.0 against 0.8): AV1 J -1.10 %, H.264
  -1.44 % (static -3.3 / -4.3), peak <= 1.15, no drift over the run.
- **The first key apart** (`rate.key_cap_buffer_first`, 29f3c5a22). The eight rungs ejected on L3
  and H.264 medium (held at 0.8 for `static_recovery`: with cap 1.0 the starved key's static half
  recovered to 43.85 dB against the undisturbed stream's 47.13, 3.3 dB over the 2.5 dB bound,
  through the undisturbed stream's larger first key) take periodic keys at 1.0 and the first key
  at 0.8. One-key streams are then byte-identical, so L3 is neutral (`interval.NEUTRAL`,
  346f03ee6) and the final check decides: `nceval.train` (base 29f3c5a22), J at 1/150 / 1/300,
  BETTER at both on every one: HEVC fast -1.19 / -0.30 %, faster -1.02 / -0.42; AV1 faster
  -0.78 / -0.31; VP9 medium -0.99 / -0.38, faster -1.09 / -0.39; AV2 medium -1.34 / -0.31, fast
  -0.98 / -0.40, faster -1.05 / -0.34; H.264 medium -1.19 / -0.25. `static_recovery` 13/13 with
  H.264 medium so. Every medium / fast / faster rung now codes periodic keys at 1.0; the first
  key is at 1.0 on the ten rungs that passed with it, 0.8 elsewhere.
- **The rest of the ladder** (ladder rule, 2026-11-23): the same split on every slow, slower,
  veryslow and veryfast rung, `nceval.train` (base 764c45048): L3 identical on all 17, final check
  BETTER at both shares on every one (1/150 -0.67..-1.53 %, 1/300 -0.25..-0.97 %; AV1 veryfast
  -1.53 / -0.97, VVC slower -0.67 / -0.34). Landed on 16: AV1 veryfast is held at 0.8, as it
  failed `static_recovery`'s layered AV1 Veryfast check (frame 28: the starved key's static half
  47.65 dB against the undisturbed stream's 51.27, bound 2.5 dB; the requested key's larger cap
  lifts the undisturbed stream, as on H.264 medium's first key). Not screened: the SVC rungs (AV1
  and VP9 `l2-*`, `l3-*`), still 0.8 for both.

**One key schedule (fixed 2026-11-22).** Rate control counted frames to the next key from its
last key (so it restarted at a requested or scene-cut key) while the encoder's schedule did not
(`index % period`, or the timestamp grid from the first frame): after a mid-period forced key the
controller's key reserve, period ledger, still-scene repayment and pre-key quiet planned the next
key `period` frames on, and it came at the old boundary. Now every key that was not scheduled
restarts the schedule (`key_clock.rs`; x264 `keyint`, SVT-AV1 and libaom `kf_max_dist` also count
from the last key; a scheduled key a few frames after a forced one buys nothing), and
`KeyClock` is the one source: the encoder's frame types and run-up, and rate control
(`RateController::set_frames_to_key`, each frame; its own count from the last key only when no
encoder tells it, as in its unit tests and spatial layers). A scheduled key keeps the timestamp
grid, so late captures do not drift it. Streams without requested keys or scene cuts are
unchanged (`preset_identity` 387/387 identical; a 100-frame HEVC stream with keys every 30 and one requested at 40 now keys at 0, 30, 40, 70, before at 0, 30, 40, 60, 90; `static_recovery` 13/13).

**Tuning.** The two-share key studies (`tune search --second-key-share`) take the new weights.
Non-zero defaults land only after `static_recovery`, a long single-key run and a held-out screen
at both key shares at the rung's front k.

## The fast end under the bound (fast-end, 2026-11-22)

The 2026-11-22 history frame had the front 0.5 J behind 0.6.0, with the loss on the fast rungs at
CBR. **Attribution.** Each rung's parameters are applied on both sides (`nceval.screen
--preset` did not apply them before bec772dbd). One binary (6b9a155bb) codes the head against
the head with 0.6.0's rate parameters (`rate.recode_overflow` 1.4, `rate.key_cap_buffer` 0).
L1 quick, draw 2026-11-22, 24 clips, 150 f, k 0. Files are in `~/nanocodec-data/work/fast-end/`.
J %, bound / key cap 0.8 alone / ceiling 1.15 alone:

| rung | bound | cap 0.8 | ceiling 1.15 | classes over the guard |
|---|---|---|---|---|
| HEVC fast | +1.11 | +0.90 | +1.04 | drone +5.5, static +3.1 |
| HEVC faster | +1.12 | +0.84 | +1.13 | drone +7.1 |
| H.264 fast | +1.78 | -0.04 | +0.02 | drone +9.9, static +3.1 |
| H.264 faster | +0.89 | -0.10 | -0.09 | static +4.3 |
| VP9 fast | +0.90 | +0.21 | +0.12 | drone +5.6, static +3.2 |
| VP9 faster | +0.94 | -0.28 | +0.92 | drone +4.4 |

HEVC fast at the head against 0.6.0 (its own binary and presets) measures exactly the bound
row: the anchor streams are identical, so the bound accounts for the whole HEVC fast loss. On
H.264 neither change costs J alone; both together cost it.

- **Drone (keys):** the first key is held at 0.8 buffers. On roundabout c004 (HEVC fast,
  150 kbps) 0.6.0's key is 183 kbit (1.22 buffers) and the head's 113 kbit. Cap 1.0 alone
  gives 156 kbit. This is the cap that key-share-enc screened (e84ef02c7 and after).
- **Static (refinement bursts):** on `fit_static_otw283` (HEVC fast, 600 kbps) the key misses
  its 351 kbit plan and takes 598 kbit, a full buffer. Frame 8's refinement burst is predicted
  at 18 kbit. Under ceiling 1.4 it is coded at QP 28, 362 kbit. Under 1.15 it is re-coded
  twice, to QP 31 and 114 kbit, when about 220 kbit of room was left. Landing the re-code
  nearer its room does not pay: `rate.recode_fill` 0.97, `rate.recode_first_exponent` 4 and
  `rate.recode_max` 3 measure L1 +0.16, probe +0.21 (static +2.7 at 1 key in 300).
  `rate.key_reserve`, `rate.period_ceiling` 0 and the cap leave frame 8 unchanged. The
  static loss is the burst the bound forbids.
- **First-key lookahead cap** (`rate.first_key_full_motion`, `rate.first_key_fixed_camera`,
  2e4779f0e, default off; removed 2026-12-03). This was the continuous form of the 1-sample-per-frame step that
  halved `pp22_dark`'s first key. On HEVC fast (3, 1) it measures L1 +0.06 and probe 0.00:
  few pool clips sit near the threshold.
- **Joint studies.** `tune_spaces/fast-end-bound.txt`: 600 f, both shares, front k. HEVC fast
  ran about 30 trials, H.264 faster and VP9 faster about 17 each. Every point that gained had
  `rate.key_cap_buffer` near 1.0; nothing else in the space moved J beyond noise.
- **Finer periodic keys follow the cap.** `rate.key_level_finer` reaches periodic keys only
  once they are under the cap. Probe means over both shares, J %:
  - With a cap-1.0 base: HEVC fast 2 -0.44 [-0.82, -0.13], HEVC faster 2 -0.23.
  - At the 0.8 pin: HEVC fast -0.02, HEVC faster -0.07.
  - On e84ef02c7, cap 1.0 shipped: VVC fast 3 -0.50 [-0.83, -0.26], AV1 fast 3 -0.24
    [-0.41, -0.16], VVC faster 3 -0.10.
  - At 0.8: AV1 faster -0.10, AV2 fast -0.04.
  - VP9 fast 3 on a cap-1.0 base: +0.08. H.264 medium 3: -0.01.
  - **Landed:** AV1 fast and VVC fast drop their `rate.key_level_finer = 0` pin and take
    medium's 3. The train ran against base 346f03ee6 at the front k: final check (both shares)
    AV1 -0.38 % [-0.44, -0.20] and VVC -0.28 % [-0.35, -0.16], both BETTER. L3 (150 f, one key,
    where the term cannot act) was ±0.00 % [±0.00]: AV1 AMBIGUOUS, VVC "WORSE" on a zero-width
    interval. It was landed on judgement as NEUTRAL, the 346f03ee6 rule for identical streams.
    CPU A/B on graviton3/4 at both shares: cycles within ±0.3 %, instructions -0.05..0.00 %.
    static_recovery 13/13. preset_identity: only AV1 fast and VVC fast change
    (static_otw_homes390 cbr1200/k20).
  - **Landed:** HEVC fast and faster take medium's 2 on 764c45048, with periodic keys at 1.0
    and the first key at 0.8. Train against 3f4f27eba, final check (both shares): fast -0.19 %
    [-0.25, -0.10] and faster -0.13 % [-0.21, -0.08], both BETTER. L3: fast +0.00 % NEUTRAL
    (PASS); faster -0.03 % [-0.03, -0.03] AMBIGUOUS, landed on judgement because it points
    the right way. CPU on graviton3/4: cycles within ±0.25 %, instructions 0.00 %.

## Still scenes refine while their repeats would be held (scene-sanity, 2026-11-22)

`hold.refine_fullness` (default 0.5, every codec, single-layer and spatial SVC; `hold.rs`
"Spare-budget refinement"). Frame hold sends nothing for an exact repeat of the last coded
source. A scene that became exactly still after motion was therefore frozen at its
motion-time quality while the held frames' budget went unspent: the inter level does not
move while nothing is coded, so `hold.refine_octaves` never fired. Now a repeat that would be
held is coded as an ordinary inter frame while the receiver's buffer is below half its
capacity; refinement ends after 8 refinement frames in a row each under 0.1 of an inter
budget at an unchanged inter level, and a frame that is not a repeat re-arms it.

Demo scene `waving-hand` (web/scene.js v2), 854x480, CBR 400 kbps, peak 800, 1 s buffer,
medium, 300 frames, luma PSNR at the end of the 2.5 s hold / at the end of the empty room:

| codec | off | on | rate off -> on |
|---|---|---|---|
| H.264 | 35.1 / 35.7 dB | 42.0 / 40.5 dB | 348 -> 399 kbps |
| HEVC | 36.6 / 36.2 dB | 42.6 / 42.0 dB | 354 -> 396 kbps |
| VVC | 36.0 / 37.0 dB | 43.2 / 41.9 dB | 349 -> 400 kbps |
| AV1 | 34.9 / 35.9 dB | 38.3 / 40.4 dB | 349 -> 379 kbps |

Long single-key runs (`tools/dev/scene_hold_long.sh`): waving-hand 30 s, H.264 and AV1 at
150 and 600 kbps, +1.0 to +2.0 dB luma in every third at 149-151 / 591-597 kbps (never over
the target); `long_static_chirla_s024c2` (1800 frames) codes identically (camera frames are
never exact repeats). Pool quick screen, all six codecs, medium: J 0.000 % on L1 and the long
probe (no pool clip has exact repeats, so the pool streams are unchanged and L3 would be
identical). `static_recovery` passes with it on.

## Starved H.264 freezes in the λ headroom (A6, scene-sanity, 2026-11-22)

Anomaly A6: on the synthetic global-motion scene (720p, 200-400 kbps) H.264 fell to
15-17 dB luma while every other codec held 27-32 dB; on cuts/fades it trailed by 40-75 %.

- **Cause.** Past QP 51 rate control plans the λ headroom (`rate.lambda_headroom_octaves`
  3: λ up to 64x QP 51's, residual zeroed against a step up to 8x). Mode decision then
  takes the free zero-vector P_Skip; H.264 derives it as zero from unavailable or
  zero-vector neighbours (§8.4.1.1), so the zero spreads from the picture edges and the
  picture freezes (P frames: QP 51, 87 % skip, 94.5 % zero vectors; HEVC at the same QP
  and bits 53 % skip, 1.2 % zero vectors). The same λ keeps a white flash on screen after
  it ends (cuts/fades frames 123-125: 7.1 dB, HEVC 39.8). HEVC barely enters the headroom
  on these scenes. Natural pans (jaad 0194/0128, old-town-cross, 150/300 kbps) show no
  collapse: H.264 runs 1.5-3 dB behind HEVC, the usual codec gap.
- **Held / rejected** (ideas ledger): a cap on the decisions' λ multiple
  (`decision-lambda-cap-past-top-quantizer-a6-h-264-freeze`, held: cap 1 gives 22.5-23 dB
  but 2.4x the target; branch `h264-headroom-freeze`); a skip-distortion ceiling on
  headroom frames (`skip-distortion-ceiling-on-headroom-frames-a6-cuts-fades`, rejected:
  the planned step leaves blocks DC-only whatever the decision λ; branch `skip-ceiling`).
  Headroom off fixes the picture (+7..+20 dB on these shots) at +56 % bits over target.
- **Landed.** `decision.rank_dc_weight` (a85fa8717, default 0): the residual DC error in
  the inter vector ranking. Mean-removed variance ranks a zero vector on a moving gradient
  nearly as well as the true motion (H.264 at QP 51: 678 zero-vector inter MBs per picture
  against x264's 13). H.264 at QP 51 on A6: -14 % bits at equal PSNR; quick screens of 1:
  H.264 medium/fast/faster/slow/slower all CONTINUE and queued (mechanism `mv-ranking`),
  HEVC medium KILL (+1.23 %). Scene-cut history per reference distance (05225aed1): a frame
  at a distance without history compares with the cheapest one's (H.264's cadence hid the
  cut after a flash; `scene.detect` is off by default, so streams are unchanged).
- **Open.** (1) H.264 P frames on dense synthetic motion still cost about 40 % more than
  x264 medium at QP 51 (66 against 110 KB on A6, after the DC ranking). (2) A frame-rate
  valve at starved rates instead of a freeze (not started). (3) Scene detection is off by
  default; if it is turned on it needs a flash rule (no key at a flash's start, a key or
  intra at its end).

## Buffer as a hard bound (0.6.1)

Owner decision (2026-11-21): one buffer is a hard bound by default, the rule x264/x265/NVENC (VBV) and
SVT-AV1/libaom/libvpx (1000 ms real-time buffer) hold. How large a key is inside that rule is ours:
the references' small keys are their choice, not copied, and no short-window rule is added.

**Engine defaults (every codec, every preset that does not pin them; none does):**
`rate.recode_overflow` 1.4 -> 1.0, `rate.key_cap_buffer` 0 -> 0.8. AV2's
`rate.recode_overflow_inter` 1.1 pin is removed: under a 1.0 ceiling it let inter frames reach 1.1
buffers. `rate.key_recode_miss` stays 0.

**The key cap (rc_oracle, medium, draw 2026-11-21 quick: 24 clips x 4 rungs, 150 f, one key; J % against
0.6.0, `~/nanocodec-data/work/buffer-061/sweep*.json`):**

| re-code 1.0, key cap | 0.30 | 0.40 | 0.50 | 0.60 | 0.80 | 1.0 | off |
|---|---|---|---|---|---|---|---|
| AV1 | +4.35 | +3.32 | +2.58 | +1.74 | +1.53 | +1.52 | +1.61 |
| HEVC | +5.03 | +3.44 | +2.69 | +1.75 | +1.39 | +1.36 | +1.45 |
| H.264 | +4.71 | +3.43 | +3.02 | +2.17 | +1.90 | +1.92 | +1.93 |
| AV1 with `rate.key_recode_miss` 0.5 | +7.69 | +5.07 | +3.43 | +2.10 | | | |
| HEVC, the same | +5.57 | +4.91 | +4.90 | +3.57 | | | |
| H.264, the same | +7.42 | +5.31 | +4.19 | +2.53 | | | |

- The larger key is better up to 0.8 and flat after it; at 1.0 and off AV1 passes one buffer (1.02).
  0.8 is the largest cap that never passes one buffer (AV1 and HEVC 0 of 94 points, max 1.00).
- The key re-code costs J at every cap: the 1.0 ceiling already bounds the key, and the re-code only
  shrinks keys that overshot a budget inside it.
- Static clips pay most (+8..+9 % at 0.8): their refinement bursts are what the bound forbids.

**The buffer, before / after (same rc_oracle runs, medium, 94 points per codec):**

| | 0.6.0: peak p95 / max / points over 1 buffer | 0.6.1 |
|---|---|---|
| AV1 | 1.37 / 1.40 / 23 | 0.99 / 1.00 / 0 |
| HEVC | 1.36 / 1.40 / 21 | 0.99 / 1.00 / 0 |
| H.264 | 1.39 / 1.44 / 22 | 0.99 / 1.04 / 1 |
| VP9 | 1.36 / 1.40 / 27 | 0.98 / 1.00 / 0 |
| VVC | 1.35 / 1.40 / 20 | 0.97 / 1.00 / 0 |
| AV2 | 1.30 / 1.40 / 21 | 0.99 / 1.00 / 0 |

H.264's one point is `external_antare_refused_bwc_720p` at 66 kbps (10 fps 720p): its inter frames
are planned past QP 51 into the λ headroom and already coded three times, the codec's rate floor (the
references fail on low rungs the same way, docs/analysis/frame-allocation-2026-11-21.md section 5).
VP9/VVC/AV2 J against 0.6.0 in the same protocol: +1.65 / +0.90 / +1.50 %.

**Cost per codec x preset (`nceval.quick` against shipped, build f2f2674e7, draw 2026-11-21; J %, L1 =
24 clips, 150 f, single rung / probe = 6 clips, 600 f, keys every 10 s, two lowest rungs):**

| | medium | fast | faster |
|---|---|---|---|
| AV1 | +0.77 / +2.34 | +0.72 / +2.60 | +0.33 / +2.80 |
| HEVC | +1.23 / +1.29 | +1.38 / +2.68 | +1.34 / +1.91 |
| H.264 | +1.33 / +2.77 | +1.22 / +2.40 | +1.14 / +2.70 |
| VP9 | +1.10 / +2.06 | +0.57 / +2.33 | +1.60 / +2.07 |
| VVC | +0.73 / +3.18 | +0.69 / +2.71 | +0.41 / +3.72 |
| AV2 | +0.96 / +1.79 | +0.80 / +1.19 | +0.45 / +1.00 |

Worst class almost everywhere static (+3..+7.5 % on L1; VVC: crowd +3..+4 %); periodic-key pulse
0.15-0.37 dB. Against the 3-5.5 % that "mid" (cap 0.30) cost in docs/analysis/frame-allocation-2026-11-21.md
section 6, the larger key recovers most of it.

**Long single key (900 f, rc_oracle AV1 and H.264 medium, 4 clips x 4 rungs):** peak <= 1.00 at every
point (shipped 1.15-1.40 where it passed). No drift: the static clip (`pool_chad_4_109`) is 0.1-0.7
dB PSNR-Y lower in every 150-frame segment; crowd and pan are identical, lowlight within +-0.2 dB.

**Key RD search on the new base (landed 3ebca4466, medium).** `planner.key_rd_split` 1 behind the
`planner.key_rd_margin` 1.1 gate, with `rate.key_level_finer` 2 (AV1, VVC 3), in AV1/HEVC/VVC/VP9/AV2
DEFAULT_PARAMS; other rungs pin the search off. nceval.train against 64f412dc5, draw 2026-11-21, k 0.1,
Zen 5 cycles +2.0..+3.9 % charged; L3 / final check: AV1 -0.37 / -0.35, HEVC -0.33 / -0.34, VVC -0.35 /
-0.41, VP9 -0.10 / -0.64, AV2 -0.55 / -0.47 %, no guard.

**Key size after the bundle (rc_oracle, medium, draw 2026-11-22; 150 f 24 clips / 600 f keys every 10 s
6 clips; J % against cap 0.8):**

| | cap 0.6 (150 / 600) | cap 1.0 (150 / 600) |
|---|---|---|
| AV1 | -0.02 / +0.76 | -0.31 / -0.38 |
| HEVC | +0.02 / +0.41 | -0.44 / -1.19 |
| VVC | +0.50 / +1.53 | -0.10 / -0.27 |
| VP9 | +0.13 / +0.35 | +0.10 / -0.03 |
| AV2 | +0.42 / +0.73 | +0.15 / -0.61 |
| H.264 | +0.65 / +1.32 | +0.54 / -0.53 |

- No point passes one buffer at cap 1.0 (VP9 at 0.8: one at 1.02). The re-code ceiling, not the cap,
  holds the bound; before the bundle (draw 2026-11-21) AV1 at 1.0 had one point at 1.02.
- `rate.key_level_finer` 0 / 2 / 4 / 6 is within +-0.1 % at 600 f in every codec, but not inert:
  removing it changes `preset_identity`'s static_otw_homes390 at 1200 kbps with keys every 20 frames
  in all five codecs (a short-GOP high-rate static key sits below the cap), so it stays.
- Cap 1.0 on nceval.quick (L1 / probe, draw 2026-11-22): AV1 -0.06 / -0.85, HEVC -1.23 / -1.35, VVC
  -0.35 / -0.55, VP9 +0.18 / -0.34, AV2 -0.14 / -0.58, H.264 -0.03 / -0.31; pulse -0.17..-0.24 dB.
- Train (draw 2026-11-22, against a6a9688c0): cap 1.0 passes AV1 (L3 -0.07, final check -0.73) and
  VP9 (-0.37 / -0.54); HEVC, VVC, AV2 are ambiguous at L3 (+0.30 / +0.04 / +0.01) with better final
  checks (-0.52 / -0.53 / -0.85); H.264 is worse at L3 (+0.69, drone class +5.2) and better in the final
  check (-0.85). The cap is one engine value without a codec reason to split it: it stays 0.8. The
  larger key gains in long windows; the first key on drone clips pays.

**Key tools adopted on the new base (69b1a05a4, b12904961):** AV1 medium `quant.trellis_key`; AV2
medium key trellis with the 1/1 search at gate 1.2; slow key searches for AV1, AV2 and HEVC; VVC and
AV2 slower with a 2/2 window at gate 1.5. Numbers in the commits; Zen 5 cycles +0.4..+5.4 % charged
at k 0.1 (slower: k 0).

**Streams changed (`preset_identity`, 355/387 identical; the tool's CBR points pass the old ceiling
only on `static_otw_homes390`):** H.264 medium fast faster slow slower veryfast; HEVC medium slower;
VVC medium slow; AV1 medium fast veryfast l2-fast l2-medium l3-fast l3-medium; VP9 medium fast faster
slow slower veryfast l2-fast l2-medium l3-fast l3-medium; AV2 medium fast faster slow slower. By
mechanism every CBR stream of every preset can change wherever a frame passed one buffer or a key
passed 0.8 of it; fixed QP is unchanged.

## Default 1.15 buffers, strict 1.0 as an option (0.6.1, owner 2026-11-22)

Owner: keep strict as an option; for the default, match roughly the best of what the references
do (x265 medium's worst point 1.16, SVT-AV1 M12's 1.17 buffers) and say so, rather than exclude
points from the comparison. `rate.recode_overflow` 1.0 -> 1.15 (key cap stays 0.8);
`RateControlConfig::strict_buffer` (CLI `--strict-buffer`, C API `strict_buffer`) forces the
ceiling to 1.0 for every frame (`rate_control::effective_recode_ceiling`, also on the spatial
layers' combined buffer).

rc_oracle on the landed bundle (21ed52fa, medium, draw 2026-11-22; 150 f: the quick level, 24 clips
x 4 rungs; 600 f: 6 clips, one per class, keys every 10 s), `~/nanocodec-data/work/buffer-061/
ceil*.json`. "strict vs 0.6.0" is the sign-flipped BD of 0.6.0 against strict. Peaks are the
leaky bucket of `cbr_stats.replay_buffer` drained at the target, and drained at the point's
achieved rate (below the target by 1-3 %, more on the 600 f points: the bucket fills higher):

| codec | window | J vs 0.6.0: 1.15 / strict | J 1.15 vs strict | peak at target, p95 / max / points over 1 (0.6.0 ; 1.15 ; strict) | at achieved rate (same) |
|---|---|---|---|---|---|
| av1 | 150 f | +0.94 / +1.92 | -1.08 | 1.38 / 1.40 / 20 ; 1.14 / 1.15 / 19 ; 0.99 / 1.00 / 0 (n 95) | 1.41 / 1.60 / 21 ; 1.16 / 1.31 / 17 ; 1.02 / 1.10 / 11 |
| av1 | 600 f | +1.42 / +1.96 | -0.64 | 1.38 / 1.39 / 7 ; 1.15 / 1.15 / 7 ; 1.00 / 1.00 / 0 (n 22) | 1.65 / 1.67 / 7 ; 1.45 / 1.71 / 7 ; 1.42 / 1.45 / 7 |
| hevc | 150 f | +0.64 / +1.52 | -1.03 | 1.39 / 1.40 / 21 ; 1.13 / 1.15 / 15 ; 0.98 / 1.00 / 0 (n 95) | 1.41 / 1.45 / 20 ; 1.15 / 1.19 / 15 ; 1.02 / 1.11 / 10 |
| hevc | 600 f | +2.24 / +2.71 | -0.61 | 1.38 / 1.40 / 7 ; 1.15 / 1.15 / 7 ; 1.00 / 1.00 / 0 (n 22) | 1.89 / 2.06 / 7 ; 1.67 / 1.87 / 7 ; 1.79 / 2.18 / 7 |
| vvc | 150 f | +0.99 / +1.45 | -0.49 | 1.39 / 1.40 / 19 ; 1.13 / 1.15 / 17 ; 0.99 / 1.00 / 0 (n 95) | 1.42 / 1.45 / 20 ; 1.18 / 1.30 / 17 ; 1.02 / 1.65 / 9 |
| vvc | 600 f | +2.00 / +2.45 | -0.62 | 1.39 / 1.40 / 7 ; 1.14 / 1.15 / 7 ; 1.00 / 1.00 / 0 (n 22) | 1.79 / 1.81 / 7 ; 1.60 / 1.86 / 7 ; 1.69 / 2.11 / 7 |
| vp9 | 150 f | +0.89 / +1.74 | -0.96 | 1.34 / 1.40 / 20 ; 1.11 / 1.15 / 18 ; 0.96 / 1.00 / 0 (n 95) | 1.40 / 1.42 / 20 ; 1.11 / 1.23 / 17 ; 0.98 / 1.10 / 4 |
| vp9 | 600 f | +1.93 / +2.72 | -0.95 | 1.37 / 1.40 / 7 ; 1.16 / 1.17 / 7 ; 1.00 / 1.02 / 1 (n 22) | 1.65 / 1.74 / 7 ; 1.52 / 1.52 / 7 ; 1.47 / 1.47 / 6 |
| av2 | 150 f | +0.49 / +1.84 | -1.39 | 1.27 / 1.37 / 21 ; 1.14 / 1.15 / 18 ; 1.00 / 1.00 / 0 (n 95) | 1.28 / 1.37 / 21 ; 1.14 / 1.37 / 20 ; 1.00 / 1.10 / 4 |
| av2 | 600 f | -0.04 / +1.59 | -1.64 | 1.38 / 1.40 / 7 ; 1.14 / 1.15 / 7 ; 1.00 / 1.00 / 0 (n 22) | 1.54 / 1.72 / 7 ; 1.55 / 1.66 / 7 ; 1.31 / 1.33 / 7 |
| h264 | 150 f | +0.59 / +1.23 | -0.70 | 1.39 / 1.42 / 21 ; 1.14 / 1.15 / 19 ; 0.99 / 1.01 / 1 (n 95) | 1.42 / 1.48 / 21 ; 1.18 / 1.43 / 17 ; 1.05 / 1.31 / 10 |
| h264 | 600 f | +2.05 / +2.17 | -0.26 | 1.40 / 1.40 / 7 ; 1.15 / 1.15 / 7 ; 1.00 / 1.00 / 0 (n 22) | 1.73 / 1.75 / 7 ; 1.60 / 1.68 / 7 ; 1.41 / 1.49 / 7 |

- Ceiling 1.1 / 1.15 / 1.2 against strict at 150 f: AV1 -0.92 / -1.08 / -1.36, HEVC -0.95 / -1.03
  / -0.74, VVC -0.76 / -0.49 / -0.89, VP9 -0.76 / -0.96 / -1.09, AV2 -1.31 / -1.39 / -1.56, H.264
  -0.33 / -0.70 / -0.62 %: flat, so the owner's 1.15 stands.
- nceval.quick 1.15 against strict (L1 / probe): AV1 -0.70 / -1.09, HEVC -0.99 / -0.43, VVC
  -1.73 / -1.03, VP9 -0.17 / -1.49, AV2 -0.99 / -2.92, H.264 -0.41 / -0.43; pulse within +-0.1 dB.
- static_recovery at 1.15: 41/41 with the gain-form premise; the 3 dB premise and the 1.5 dB
  layered bound still fail (control arms 1-3 dB short of steady; AV1 layered 48.9 vs 51.3), so
  both stay relaxed.

## Frame-level allocation, key size and the size model (frame-rc, 2026-11-21)

Full tables: `docs/analysis/frame-allocation-2026-11-21.md`. AV1 medium, HEVC medium and AV1 faster on
24 clips x 150 f; AV1 and HEVC medium on 12 clips x 600 f with 10 s keys; draw key `frame-alloc-diag`.

- **Between P frames there is no prize.** Hindsight reuse-weighted levels: -0.3..+1.1 % J (the
  opposite-sign control -0.4..+0.2 %). Cadence chosen per clip with hindsight: inside the per-clip
  noise of a live arm (SD 1.3-2.2 %). The cadence itself is worth 5-7 % on 600 f.
- **The gap to fixed QP (+15..+32 %) is the key.** Fixed QP's key is 3.4-8 buffers on static and drone
  clips and 93-95 % of its replays break the buffer on the product window. Keys 4 QP finer (AV1
  medium, 600 f): J -6.2 % (static -13.7, drone -12.5, crowd -9.0) at a buffer peak of 1.39 against
  0.93. CBR's static and drone keys sit near the 1.4-buffer ceiling, 1.1-2.2 dB below the P frames
  before them. A larger key on still content is an owner decision on the key second, not built.
- **Conformity is a still-scene problem.** Drone and static: keyless 1 s windows p95 1.36-1.57x target,
  10-45 re-codes per 1000 frames, 41-68 % of cadence base frames mispredicted by 2x or more. Crowd,
  pan and lowlight: p95 at most 1.15x, almost no re-codes.
- **Key size against delay** (analysis section 2; AV1 medium, HEVC medium, AV1 faster, 600 f, 10 s
  keys). A periodic key is bounded by the buffer plus one peak frame (1.07 buffers at 30 fps), not by
  the 1.4 re-code ceiling. `rate.key_hold_still` = N buffers (off everywhere) is the live knob: N = 2
  gives J -2.2 / -2.9 / -1.7 % for 130-180 ms more delay at a constant-rate channel (key second about
  1.7x), N = 3 gives -3.6 / -4.3 / -3.1 % for 200-270 ms; the stream stays under target. Static at N = 3:
  J -7.7 / -9.1 %, key 1.7 buffers, the key from 1.1-2.1 dB below its P frames to 0.6-0.7 dB above. Open
  before a preset takes it: on crowd the held key drops the still boost (worst-1 % -0.2..-0.4 dB), and
  it moves pan clips that code no periodic key. The start-up key has no live knob; by replay, 4 QP
  finer is J -2.5 / -1.8 % at 600 f (-1.6 / -1.4 % on 900 f with one key) for about 300-470 ms more
  start-up delay, and its gain is spent within about 10 s.
- **The size model's content terms** (`rate.hint_exponent`, `rate.reference_step_exponent`; built, measured,
  deleted as a failed lever). At (0.5, 0.5): base-frame error SD -28 %, keyless 1 s window p95 1.22 -> 1.16
  (AV1) and 1.26 -> 1.18 (HEVC), but J +0.9 / +2.0 % at 600 f (static +4.0 / +6.1 %), -0.4 / +0.3 % at
  150 f. Not queued: a conformity gain bought with J.
- **The constant-level oracle's gain on drone and static** is the still-scene burst cycle (the flat
  stream ran at 0.70-0.82 of target), not the post-key dip.
- **Our CBR runs a looser buffer than the references in our charts** (analysis sections 5-7). Stored chart
  points: we pass one buffer on 10-18 % of points (to 1.40), x264 / x265 / SVT-AV1 on 0-3 %; our first key
  is 0.33-0.53 buffers against 0.10-0.17. Held to the buffer rule alone (`rate.recode_overflow` 1.0,
  `rate.key_cap_buffer` 0.3) our CBR costs +2.8..+5.5 % J; with the references' key size (cap 0.15) and
  the 1 s window rule, +9.9..+12.7 %. Key-frame CPU recovers none of it (the slowest rung's intra tools
  make a key 2.5-9 % cheaper); a larger key inside the same rule recovers 3.4-4.4 points.
  `rate.key_hold_still` is held as a user's buffer / latency option, never a preset (owner).
- **The still-scene burst cycle costs nothing at equal rate** (analysis section 8). Held-level replays gain
  10-20 % BD-J on static and drone only by spending 0.58-0.83 of the target at 0.5-1.1 dB less; interpolated
  at CBR's own rate they are within 0.1 dB of it (HEVC drone +0.22 dB) and break the buffer. What a
  settling controller can deliver is the undershoot alone, the `rate.settle_seconds` lever deleted on
  2026-11-15. Bounding the bursts costs J: the 1 s window rule +3.9 / +4.3 % (HEVC / AV1, static
  +6.8 / +5.5), `rate.recode_overflow_inter` 1.1 +2.8 / +2.0 %.
- **Tools** (streams unchanged): `nceval.rc_oracle` variants `reuse1`, `reuse2`,
  `reuse_anti`, `key_finer`, `key_coarser`, `key1_N`, `keyp_N`, `--arm` (with each arm's conformity table), `--preset`, `--rotation`, a conformity table and
  per-frame logs in the report; four hint columns at the end of the rate log; `aws_measure.py` runs
  `nceval.rc_oracle`.

## Reuse offsets on keys: kept unless the buffer bounds the key (rc-key-budget, 2026-11-21)

**Mechanism.** On a key the reuse term (`reuse.rs`) gives every still cell the offset that keeps it
no worse than it is, within its reuse price, planned against the inter level's step; the offsets
apply to the key's own quantizer, and rate control plans that quantizer so the effective step meets
the key's budget (`block_ratio`). Two cases:
- A key planned at its quality (the level path of `key_step`) takes the offsets as extra bits, and
  they go to the still background later frames copy: HEVC Default `external_cevo_outdoor_crowd`
  144 k, keys 84 / 97 kbit 34.16 / 35.79 dB with them, 65 / 65 kbit 33.02 / 33.98 dB without.
- A key bounded by what the buffers allow (`key_allowance`) has its bits fixed: the frame quantizer
  rises to pay for the finer cells and every cell left at the frame's quantizer is coded that much
  coarser. HEVC Slow `static_chirla_seq_024` 93 k: q45 37.96 dB for 89.6 kbit with them, q29
  39.00 dB for 86.4 kbit without, 5-6 dB under the P frames either way.

**Tried (600 f, keys every 10 s, 1 s buffer; `~/nanocodec-data/work/rc-key-budget/`, `qb.py`,
q2-q4.json).**
- No offsets on keys (`persist.reuse_keys` 0): keys +1.01 dB mean on six static clip-rungs at
  H.264 / HEVC / AV1 Default and HEVC Slow, all frames +0.015 dB; but the three crowd clips lose
  0.05-0.17 dB (keys -0.3..-1.8 dB, smaller). Final-check against 3fd9068cb (Defaults, draw
  2026-11-21): J AV2 -0.22 % [-0.46, +0.25], VP9 -0.06, AV1 +0.09, HEVC +0.05 % (static -0.3..-0.7,
  drone -0.5..-1.9, crowd +0.8..+1.2 %), and the periodic-key pulse guard tripped on every codec
  (+1.4..+1.7 dB worst clip, lowlight clips whose keys rose 1.4-1.7 dB above unchanged P frames).
- Offsets planned against the key's own planned step (a rate-control preview of the key before
  offsets): keys 0.4-1.1 dB worse than now (the offsets grow by the key's distance from the level).
- Offsets at the reuse price alone (no keep): keys -0.4 dB mean on static, better on crowd.
- Offsets gated by the frame's still share (>= 0.9): never fired on these clips.

**Landed: mode 2 (cb159aec0 the code, default 1; then the default 2).** `RateController::
key_bound_by_allowance` asks, before the reuse term plans a key, whether that key at one quantizer
would be bounded by its allowance rather than planned at the quality of its inter frames (it shares
`key_quality_step` and `key_allowance_step` with `key_step`); the term plans the key's offsets only
when it is not (`ReuseTerm::key_cells`, `ReuseFrame::key_bound`). On the quick clips mode 2 equals
mode 0 on every static and drone clip and mode 1 exactly on the three crowd clips. Single-key
streams are identical (the first key has no measured cells: 900 f H.264 chirla byte-identical), so
150-frame L3 draws (one key) code identical streams.

Final-check, 600 f ladder, keys every 10 s, draw 2026-11-21, n 34, on rented boxes (CPU scoring):

Against 3fd9068cb for the Defaults (mode 2 binary), against cb159aec0 (default 1) for the other
presets; J with 90 % interval, no guard tripped on any:

| | Default | Fast | Faster | Slow | Veryfast |
|---|---|---|---|---|---|
| H.264 | -0.51 [-0.69, -0.06] | -0.63 [-0.85, -0.20] | -0.46 [-0.62, -0.13] | -0.32 [-0.47, -0.12] | unchanged |
| HEVC | -0.11 [-0.20, +0.02] | +0.06 [-0.04, +0.10] ambiguous | -0.19 [-0.28, -0.07] | -0.46 [-0.65, +0.08] | - |
| VVC | -0.12 [-0.25, -0.01] | -0.24 [-0.34, -0.08] | - | -0.26 [-0.41, -0.05] | - |
| AV1 | -0.15 [-0.24, -0.02] | +0.07 [-0.19, +0.14] ambiguous | -0.11 [-0.25, -0.05] | -0.36 [-0.49, +0.02] | -0.34 [-0.47, -0.11] |
| VP9 | -0.20 [-0.31, -0.10] | -0.57 [-0.75, -0.17] | unchanged | -0.16 [-0.27, -0.05] | unchanged |
| AV2 | -0.45 [-0.64, -0.07] | -0.63 [-0.85, -0.09] | -0.21 [-0.32, -0.06] | -0.10 [-0.23, -0.01] | - |

"unchanged": the mode-0 `preset_identity` listed no stream change there (reuse term off or no
periodic key reaches it). HEVC Fast and AV1 Fast are ambiguous (worst-1 % Y -1.8 % on HEVC Fast)
and take the shared default (CLAUDE.md "Shared first"). AV2 Fast's number is from the box's
log (its result download failed on a shared box's file race). 17 box sessions, about $2.9 in all. `preset_identity` (its 3-clip sample): 304/306 identical, AV1 Faster and AV2 Fast differ; the final-checks above change streams on every preset in the table.

SVC presets (AV1 and VP9 `l2-*`, `l3-*`) pin 1: not screened, and AV1 L3 Medium's starved-key
recovery in `static_recovery` fell 0.2 dB outside its bound under modes 0 and 2 (frame 18 36.26
against 42.43 dB, bound 6.0). `static_recovery` 13/13 with the pins.

## Better P frames, "worse" periodic keys: no key-budget mechanism (rc-key-budget, 2026-11-21)

**Question.** HEVC Slow with `planner.rd_split` (3fd9068cb) and VVC Slow the same (094fead48) trip
the final-check periodic-key pulse guard, and pulse_abs listed keys worse on a few static clip-rungs
(static_chirla_seq_024 -0.30 / -0.39 / -0.11 dB, otw_lots_064 -0.74 at 422 k, otw_homes_00323 -0.53
at 97 k, chad_4_109 -0.57 at 150 k) although key coding is unchanged. Hypothesis: rate control
shrinks the key budget when the P frames before it are cheaper or better. Tools and rate logs:
`~/nanocodec-data/work/rc-key-budget/` (`run.py` one point with its rate log and PSNR-Y per frame,
`batch.py` job lists, `keys.py` later keys of a run, `keydist.py` key deltas over a final-check's
stored points, `guardprop.py` the guard term and the proposal below).

**Not a budget shift: the key quantizer flips by one step either way.**
- Over every 10 s-key clip-rung of the two final-checks whose later key falls on the same frame
  in both arms (the stored points, a66836ad7 -> 238fa9b17 and 0297d7a27 -> 094fead48): HEVC n 90,
  key PSNR-Y mean **+0.09 dB**, median 0.00, 15 worse / 22 better (beyond 0.1 dB), key bits +2.1 %
  mean, median 0.0 %; VVC n 92, **+0.14 dB**, median 0.00, 6 worse / 22 better, bits +2.5 %. The
  changes cluster at +-0.5..0.7 dB with +-11..19 % key bits, one quantizer step (HEVC, VVC: 12 %
  per QP), and change sign between rungs of one clip (otw_homes_00323 -0.53 / +0.58 / 0.00 /
  +0.67; otw_homes_00168 -0.63 / +0.75 / +1.30 / 0.00); most rungs are within 0.01 dB.
- Re-coded with rate logs (600 f, keys every 300, 1 s buffer, HEVC Slow; `--param
  planner.rd_split=0 --param planner.inter_min_log2=4` on the new binary is byte-identical to
  a66836ad7): every worse key is one or a few frame QPs from a state the P frames moved a little.
  otw_homes_00323 97 k: the key follows the last inter level (q41 old, q42 new, 54.3 / 48.2 kbit,
  31.02 / 30.50 dB) while the P frames before it gained +0.95 dB. otw_lots_064 422 k: q26 / q27,
  390 / 362 kbit. static_chirla_seq_024 93 k (key at 317 in both): the key takes what the buffer
  allows (empty before it, 0.90 / 0.79 after), q45 / q41 frame QP with the reuse term's still-cell
  offsets, 89.6 / 79.8 kbit predicted 98.4 / 87.7 (the same 9 % miss in both).
- `rate.key_quality_match` 0 codes identical streams in all three (the match is not what moves the
  key). `persist.reuse` 0 makes the chirla and lots keys identical between the arms (q29 86.4 kbit
  39.00 dB; q25 404 kbit 38.81 dB): there the one-step difference comes through the reuse term's
  key offsets, which are planned from the cells' last coding (so from the P frames). homes still
  differs with the term off (q41 / q40, the new key +0.6 dB).
- So the keys are a discrete function of a state every P-frame change moves; better P frames do
  not shrink the key budget on average (keys slightly better, +2 % bits). No rate-control change
  was made.

**What trips the guard.** `d_periodic_pulse_psnr_y` is the rate-matched change of |later key -
median of the 8 P frames before|: with the key below its P frames (every static clip here), better
P frames widen it with the key unchanged. HEVC chad_4_109 (the worst clip, +0.93 dB): P frames
before the key +1.27 / +1.32 / +0.77 / +0.15 dB at its four rungs, key -0.57 / 0.00 / 0.00 / -0.01;
rate-matched key change -0.13 dB.

**Proposed guard change (not landed; owner decision).** Judge the pulse by what the key itself
loses: per clip, `min(d|pulse|, max(0, -d key))` with `d key` the rate-matched change of the later
keys' own PSNR-Y, against the same 0.50 dB worst-clip and 0.25 dB balanced limits. On the stored
points (`guardprop.py`, 26 clips each): HEVC Slow worst clip +0.93 -> **+0.31** (chirla_seq_024,
key -0.31), VVC Slow +0.79 -> **+0.50** (chirla_seq_024, key -0.51, at the limit); a change that
makes the keys worse still trips it as before. This is the owner's judgement rule written as the
guard ("a pulse that comes from better P frames, with the key at most a few tenths worse at a few
rungs, is not a block"); it gives up only the visible-pulse reading of the term (a wider gap
between unchanged keys and better P frames).

**Side observation, then fixed.** The reuse term's key offsets: next section.

## The still boost on short key periods: the double-paid key (rc-startup, 2026-11-20)

**Symptom.** Every preset with the Defaults' rate set tripped the periodic-key pulse guard on
`external_uvg_volleyball_720p` (60 fps, keys every 2 s, 150 f) and coded it over the target: HEVC
Default 552 kbit/s at 505 (510 with `rate.key_still_boost` 0). Tools and notes:
`~/nanocodec-data/work/rc-startup/` (`run.py` one point with its rate log, `trace.py` the per-frame
controller trace, `summ.py` key sizes and credit, `roll.py` rolling windows, `STATUS.log`).

**Mechanism (per-frame controller state, landed ed66650d2, buffer 1 s).**
- Not start-up: the first key stays near its plan (HEVC 155 kbit against a 144 kbit budget) and
  the first period ends *under* the target line in every codec (-85..-120 kbit at frame 119, 505k).
- The second key is planned from the inter level plus the boost (`key_step`), not its budget:
  HEVC 247.5 kbit against a 72 kbit budget (q38; predicted 348 kbit), and every codec at 505k
  228-340 kbit against 70-77 kbit, 2.3-4.5x the budget and 1.6-2.8x the credit the first period
  left. A boosted key's whole size becomes the next period's loan (`boost_repaying`: HEVC 239
  kbit), repaid over the 2 s period; the 150-frame window ends 30 frames into it (HEVC +154 kbit
  after the key, +117 at frame 150 = 1.093). Achieved / target at 505k, boost on / off: H.264
  1.086 / 1.038, HEVC 1.093 / 1.009, AV1 1.101 / 1.045, VP9 1.130 / 1.061, VVC 1.075 / 1.010,
  AV2 1.106 / 1.046.
- The coarser frames before the key: the key-period ledger charges the next key's expected size,
  (last key - U) x `fixed_camera`, to the period's allowance, and the boosted first key makes it
  larger: HEVC frames 111-119 at 2.5-4.7 kbit budgets, q48-51, 31.2-31.8 dB (boost off 8.3 kbit,
  q43-44, 32.6-33.5 dB); H.264 29.8 against 32.4 dB, VVC 31.7 against 33.3; AV1, AV2 and VP9 are
  not squeezed by it.
- Over 600 f (HEVC) the stream is at 0.968 of the target, each period ending 85-199 kbit under the
  line while the keys grow (247, 326, 260, 306 kbit): rolling windows 1 s 1.44, 2 s 1.09, 3 s 1.16,
  5 s 1.08. The savings before a key and its whole-size loan after it pay for it twice.

**Tried: `rate.key_still_credit` (not landed; patch `work/rc-startup/patch-v1/`).** The still boost of a key after the first
may take the key at most to its budget (which holds the loan its phase plans) plus the credit the
stream holds below the target line, and never makes it coarser than the unboosted plan
(`RateController::affordable_key_bits`). Long key periods bank credit, so their keys keep the
boost; the first key and single-key streams are unchanged. Volleyball 150 f at 505k / 252k:
H.264 1.086 -> 1.045 / 1.090 -> 1.026, HEVC 1.093 -> 1.062 / 1.050 -> 1.025, AV1 1.101 -> 1.048 /
1.123 -> 1.075, VP9 1.130 -> 1.078 / 1.146 -> 1.077, VVC 1.075 -> 1.042 / 1.103 -> 1.050, AV2
1.106 -> 1.054 / 1.164 -> 1.087; 600 f rolling 3 s HEVC 1.16 -> 1.11, AV1 1.24 -> 1.15, VP9 1.21
-> 1.18, H.264 1.17 -> 1.16. What is left over the 2.5 s is the key's planned loan (the boost-off
levels): repaying it inside the window is the faster-repayment trade rejected on 2026-11-10
("Short-clip overspend is the first key's loan").

**Cost.** Bounded keys cost achieved-rate BD at 2 s keys in every codec: `tools/dev/pulsecheck.py`
(600 f, 12 pool clips, the candidate against itself with the bound off), pulse delta / BD
PSNR-YUV / VMAF v1 / worst-1 % PSNR-Y / worst VMAF: HEVC -0.05 dB / +0.29 / +0.53 / -0.08 /
-0.02 %, AV1 -0.18 / +0.53 / +1.03 / +0.62 / +0.67 (meva_school +3.3 / +5.4), H.264 -0.10 / +0.60
/ +1.25 / +0.30 / +1.55, VP9 -0.20 / +1.34 / +1.35 / +2.12 / +0.79, VVC -0.13 / +0.58 / +0.56 /
+0.38 / -0.17, AV2 -0.19 / +1.22 / +1.40 / +1.05 / +0.40.

Final-check (`nceval.levels final-check --estimator single`, ed66650d2 -> the candidate, draw
2026-11-20, 600 f, keys every 10 s, n 33, no guard in any): HEVC +0.01 % [-0.02, +0.03], H.264
+0.04 % [+0.01, +0.10], AV1 +0.06 % [+0.00, +0.15], VP9 +0.06 % [+0.01, +0.12], VVC +0.03 %
[-0.00, +0.08], AV2 +0.06 % [+0.00, +0.15].

**Decision: not landed.** A consistent small loss in every codec (larger at 2 s keys) for a window
the owner's ceiling already exempts (2026-11-13: key seconds exempt, the long term at or under the
target; volleyball's 600 f are at 0.968), and it only halves the 2.5 s overshoot.

**Landed instead: no saving for a key the next period repays (`rate.period_key_saving` 0).**
The ledger no longer charges the next period's key to this period's allowance when the key period
is no longer than the repay horizon (`PeriodLedger::set_loan_spans_period`: the next period repays
that key's whole loan). Volleyball 505k, 150 f: credit before the second key -85..-120 -> -20..-48
kbit, the 8 frames before it +1.5..+2.7 dB (HEVC 31.56 -> 33.04, H.264 29.82 -> 32.54, AV1 30.94 ->
33.14, VVC 31.65 -> 33.43), keys kept (207-323 kbit), key above its run-up HEVC 5.2 -> 3.7 dB, H.264
5.8 -> 4.8, VVC 6.2 -> 5.0. 600 f: whole 0.951-0.973 -> 0.975-0.987 of target at PSNR-Y +0.11..+0.60
dB; rolling 1 s 1.42-1.70 -> 1.33-1.50, 3 s 1.16-1.24 -> 1.12-1.19; 2 s and 5 s mixed (2 s up in
H.264, VP9, AV2); the first 2.5 s and from-start windows are higher (H.264 1.086 -> 1.130, AV1 1.101
-> 1.161, VP9 1.130 -> 1.168, AV2 1.106 -> 1.146; HEVC 1.093 -> 1.079, VVC 1.075 -> 1.077): the
period no longer ends under the line, so the key's loan stands above it for the start of the next.
`pulsecheck.py` (2 s keys, 600 f, 12 pool clips, against the same build with saving 1), pulse dB /
BD PSNR-YUV / VMAF v1 / worst-1 % PSNR-Y / worst VMAF: HEVC +0.03 / -0.28 / -0.56 / -1.02 / -1.78 %,
AV1 -0.01 / -0.97 / -0.95 / -2.58 / -5.93, H.264 +0.06 / -0.57 / -0.39 / -3.26 / -3.83, VP9 +0.01 /
-0.55 / -1.26 / -1.19 / -0.09, VVC -0.01 / -0.56 / -0.80 / -3.20 / -5.76, AV2 -0.03 / -0.76 / -1.26 /
-3.03 / -5.64. Dropping the saving for longer periods too lost the final-check (keys every 10 s,
5 s horizon: H.264 Default J +0.47 % [+0.08, +0.66], VP9 +0.31 % [-0.04, +0.43], HEVC +0.11 %
[+0.03, +0.21]); why the saving pays there is not known yet. With the restriction, 10 s keys are
byte-identical to before and the final-check (single, draw 2026-11-20, n 33) is J 0.00 % for every
preset checked (the six Defaults, H.264 / HEVC / VVC / AV1 Fast), no guard; the 2 s key pass is where it
acts. The other rungs that keep the ledger, by `pulsecheck.py` (same columns): H.264 Fast +0.04 /
-0.53 / -0.04 / -0.56 / -3.88, Faster +0.04 / -0.91 / -0.35 / -2.71 / -5.53, Veryfast +0.05 / -0.41 /
-0.70 / -3.35 / -4.18, Slow +0.03 / -0.69 / -0.42 / -3.06 / -3.98; HEVC Fast +0.07 / -0.76 / +0.03 /
-0.34 / -1.21, Faster +0.04 / -1.29 / -1.02 / -2.76 / -2.00, Slow +0.03 / -0.45 / -0.17 / -0.95 /
+0.24; VVC Fast +0.03 / -0.46 / -0.28 / -3.38 / -5.22, Slow +0.01 / -0.96 / -0.47 / -2.52 / -4.80;
AV1 Fast -0.01 / -0.65 / -1.13 / -4.01 / -6.24, Faster -0.01 / -0.81 / -0.94 / -4.07 / -5.85, Slow
-0.02 / -1.17 / -1.58 / -3.93 / -5.50; VP9 Faster +0.01 / -0.68 / -0.88 / -0.90 / -0.90, Slow +0.02 /
-0.58 / -0.31 / -1.52 / -2.13; AV2 Fast -0.07 / -0.41 / -0.15 / -2.37 / -2.15, Faster -0.00 / -0.65 /
-1.06 / -2.86 / -4.10, Slow -0.05 / -0.63 / -1.00 / -2.35 / -3.96. Not screened, pinned 1: AV1 and VP9 `l2-medium` / `l3-medium`.

Checks on both candidates: `static_recovery` 13/13; HEVC Default `long_static_chirla_s024c2` 1800 f
at 300k, one key and keys every 10 s: byte-identical; `preset_identity` 306/306 identical (its
sample has no still scene at a short key period, so it cannot list the affected presets).

## Keys on still pictures and after starved keys (rc-keys, 2026-11-19)

Three defects, one rate-log study (`~/nanocodec-data/work/rc-keys/`: `run.py` codes one point with
its rate log and per-frame PSNR-Y, `keypert.py` the key perturbation test, `pulsecheck.py` the
targeted key check with an anchor binary, now `tools/dev/pulsecheck.py`; `STATUS.log` the running notes).

- **Starved-key recovery** (`static_recovery`, AV1 Veryfast with ranked keys; per-frame controller
  trace). At the requested key (frame 16, coded at 4 kbps between two `set_rate_control(30 kbps)`)
  the first key's still-scene loan still had 0.79 s of channel (23.6 kbit at 30k) unrepaid. A new
  key scheduled only its own loan and left that remainder as ordinary debt: the excess went from
  -0.66 buffers (the undisturbed stream's credit) to +0.20 after the key and +0.56 after the
  refinement that followed (frame 20, 15-17 kbit), the debt correction and the debit term repaid
  it at once, and the inter level climbed to qindex 126 and was still 66 at frame 39 (undisturbed
  9-19), so the static half was never refined again: 48.69 against 51.24 dB from frame 28. The
  reconfigure's time-scaled debt also multiplied the dip key's loan by 7.5 on the way back up
  (debt 18.4 kbit for 3.9 kbit really above the line). **Fix:** a key's phase carries the earlier
  key's unrepaid loan with its own (`carried_loan_boost`); only keys that come before the last
  phase ends (requested, scene cuts) ever find one. Static half at frame 28: -2.55 dB -> -0.51 dB
  against the undisturbed stream, level 31-41 by frame 39, excess -0.64 buffers (undisturbed
  -0.84). Keeping a rising target's debt in bits instead of time was tried: -1.86 dB alone, -2.62
  dB with the carry (the earlier loan, scaled down for the dip, never comes back), so the time
  view stays. AV1 Veryfast takes the ranked keys again (pin of 5a8d64c20 removed); 13/13 pass.
- **Key budget swings on static clips and the HEVC damping key** were one mechanism. A key's
  quality requirement was the last inter level. On a still picture the inter frames do not code
  most blocks at the level: the picture holds the quality of its last refinement, and the level
  is only where the debt correction stands after the last refinement burst. A near-no-op change
  moves a burst a few kbit and the level at the next key by several QP: HEVC Fast
  `pool_otw_homes_00004` 150 kbps, keys every 2 s, `hevc.tu16_chroma_concentration` 0.5 / 0:
  burst at frame 504 90.7 / 98.7 kbit (re-coded), level at the key 43 / 49 with the inter frames
  at 29.36 / 29.37 dB in both, key 94 / 33 kbit, 26.82 / 24.72 dB. HEVC Default `pool_chad_3_086`
  1200k, keys every 300, `rate.still_level_damping` 0 / 0.5: burst at frame 292 509 / 308 kbit, key
  q41 / q37, 24.67 / 27.48 dB with the inter frames at 32.3 / 32.4 dB in both (on 27cb83a35 the
  damped arm is the better one; on the build of the 11-18 final-check it was the other way:
  which arm wins is the burst's phase, not damping). `rate.key_quality_match` reads the held
  quality but was bounded to move by its gain and only when the inter frames stand above the
  last key, so it could not correct either. **Fix:** the match is taken log-linearly in the
  running unchanged-block share: that share of the key matches the inter frames' quality in full
  (finer or coarser than the last key, never coarser than the level), the rest keeps the bounded
  move (`quality_matched_ratio`). Same runs: homes4 every key identical between the two arms at
  150k and 300k (frame 540: q40 160 kbit 28.35 dB in both; 300k q36 in both), whole clip 150k
  28.28 / 28.34 -> 28.51 / 28.42 dB at 145.6-147.5 kbps; chad key q34 / q33, 30.01 / 30.93 dB,
  whole clip +0.05 / +0.07 dB at no more bits. Single key 1200 f (homes4 HEVC Fast 150k):
  byte-identical.
- **AV2 Faster's cheaper keys (b9c7a6382) failed final-check the same way.** Its key modes changed
  the first key slightly, the refinement burst before the second key came out 150 against 74 kbit
  (`pool_chad_1_093` 298k, keys every 300; the inter frames identical to frame 291), the level at
  the key 182 against 174, key 78 against 108 kbit, 24.98 against 25.68 dB. Presets with
  `rate.prekey_quiet` 0 (H.264 Fast/Faster/Veryfast, HEVC Faster, VP9 Fast/Faster/Veryfast, VVC
  Fast, AV2 Faster, the AV1/VP9 SVC Fast rungs) measured no distortion, so the key match never
  ran there. **Fix:** with `rate.key_quality_match` on, keys and the 16 inter frames before a
  scheduled key are measured where nothing else measures (`wants_distortion`,
  `KEY_RUN_UP_FRAMES`). Same clip: key q158 in both arms, 228 / 232 kbit, 27.29 dB in both;
  `pool_external_otw_natural_noise_720p_540p` 92k: key 34 / 30 kbit 23.39 / 23.28 dB -> 114 / 114
  kbit 25.37 / 25.36 dB, whole clip +0.08 / +0.19 dB.
- **Evidence** (targeted key check `pulsecheck.py` with an anchor binary: keys every 2 s, 6 static +
  6 moving pool clips, two rungs, candidate against 27cb83a35; 600 f, VP9 / VVC / AV2 300 f; the
  machine was at load 30-60, so no final-check yet: owed for every Default). Pulse is the key
  minus the frames before it (dB), BD on PSNR-YUV / VMAF v1 / worst-1 % PSNR-Y / worst-1 % VMAF:

  | preset | pulse | PSNR-YUV | VMAF v1 | worst PSNR-Y | worst VMAF |
  |---|---|---|---|---|---|
  | HEVC Fast | -0.14 | -1.61 % | -1.89 % | -5.62 % | -4.64 % |
  | HEVC Default | -0.11 | -2.32 % | -2.49 % | -9.76 % | -4.48 % |
  | AV1 Default | +0.22 | -1.79 % | -2.80 % | -12.6 % | -10.1 % |
  | H.264 Default | +0.15 | -0.07 % | -0.43 % | -0.61 % | -0.44 % |
  | VP9 Default | +0.10 | -1.72 % | -0.89 % | -2.95 % | +0.53 % |
  | VVC Default | +0.18 | -1.07 % | -0.67 % | -1.67 % | +1.13 % |
  | AV2 Default | +0.10 | -1.44 % | -1.77 % | -3.36 % | -1.06 % |
  | AV2 Faster | -0.32 | -3.24 % | -3.26 % | -5.06 % | -8.08 % |
  | H.264 Fast | -0.28 | -3.18 % | -3.44 % | -9.10 % | -10.2 % |
  | VP9 Fast | -0.45 | -3.27 % | -3.25 % | -2.33 % | -2.45 % |

  Positive pulses come with better P frames (AV1 `pool_meva_school_g336` +0.60 dB at BD -5.1 /
  -8.0 %). The one clip that loses on worst frames in most codecs is
  `pool_external_cevo_outdoor_crowd_720p_540p` (worst-1 % PSNR-Y BD H.264 +20 %, AV1 +13 %, VVC
  +10 %; VP9 worst VMAF +53 %): a fixed camera over a crowd (unchanged share 0.6-0.8), whose
  finer key leaves more debt, so the frames just before the next key run coarser (VP9 150k: worst
  frame 26.91 against 27.39 dB, whole clip +0.06 dB; H.264 200k: key 105 q39 against q41, +1.3
  dB, frames 153-155 q51-58 against q39-57). Kept: a small trade on one clip against gains on
  the rest.
- **Final-check** (`nceval.levels final-check`, binaries 27cb83a35 -> the candidate, draw
  2026-11-19, ladder, 600 f, keys every 10 s, n 36 each; `work/rc-keys/final-*.log`):

  | preset | J (90 % CI) | guard clip (its J) |
  |---|---|---|
  | AV2 Faster | -0.30 % [-0.46, -0.17] | pulse +1.39 cevo (-1.2 %) |
  | H.264 Fast | -0.06 % [-0.09, -0.02] | none |
  | HEVC Default | -0.09 % [-0.14, -0.04] | pulse +0.87 / long +0.89 cevo (-1.0 %) |
  | VP9 Default | -0.24 % [-0.40, -0.09] | pulse +1.12 cevo (-2.8 %), long +1.42 |
  | VP9 Fast | -0.24 % [-0.37, -0.12] | pulse +0.71 cevo (-1.8 %), long +1.02 |
  | HEVC Fast | -0.04 % [-0.07, -0.00] | none |
  | AV1 Default | -0.15 % [-0.26, -0.04] | pulse +1.07 pedestrians (-0.9 %), long +1.67 bdd_night (+0.3 %) |
  | AV1 Veryfast (+ ranked keys) | -0.73 % [-0.97, -0.50] | pulse +0.73 mot17_04 (+0.1 %), pedestrians (+1.8 %) |
  | VVC Default | -0.07 % [-0.12, -0.03] | pulse +0.67 mot17_04 (-0.2 %) |
  | AV2 Default | -0.21 % [-0.30, -0.12] | pulse +1.01 pedestrians (-2.3 %), long +0.73 bdd_night |
  | H.264 Default | -0.01 % [-0.04, +0.02] | pulse +0.61 mot17_04 (-0.8 %) |

  Every guard clip was re-coded at one or two rungs (`work/rc-keys/runs/fc-*`, `keyabs.py`): the
  pulse is the key standing further above its P frames, with the key better in absolute terms
  (e.g. cevo VP9 150k keys 31.90 / 35.48 -> 34.49 / 35.55 dB, 30 frames after 31.51 / 34.25 ->
  32.05 / 34.28). One real loss: `pool_external_bdd_night_new_720p_360p` AV1 Default 200k, key
  41.33 -> 42.79 dB but the 30 frames after 40.72 -> 40.42 dB, whole clip -0.03 dB (J +0.3 %):
  lowlight noise the key codes and the P frames do not keep. Accepted with the coordinator
  (frontier, not no-loss).
- **Re-screens on top of this (post-rc-rescreen, 2026-11-19;** 612fda158's binary, preset-only
  arms, final-check draw 2026-11-19, 600 f, keys every 10 s, ladder, n 36; `work/post-rc-rescreen/`).
  `rate.still_level_damping` 0.5 against the pin: VVC Default J -0.65 % [-0.88, -0.43], no guard
  (drone -4.4 %, static +0.6 %); AV2 Default -0.10 % [-0.39, +0.20], no guard; AV1 Default +0.00 %
  [-0.14, +0.15], no guard (pulse -0.07 dB; +0.50 dB before the fix): all three take the engine
  value, their other presets pin 0. HEVC Default -0.36 % [-0.59, -0.14] but pulse +1.03 dB on
  `pool_meva_hospital_g301` (J +4.1 %), a real loss (re-coded, 360p: 75 kbps key 32.70 -> 31.77 dB,
  the 30 frames after 33.55 -> 32.13, whole clip -0.19 dB; 300 kbps whole -0.31 dB): stays pinned.
  HEVC deblocking offsets +2/+2 (reverted 784ba2ade over a key): J +0.31 % [+0.13, +0.50], worst-1 %
  PSNR-Y guard, no pulse guard: still worse, not the key budget. `rate.key_still_boost` 6 against
  4 (6 tripped the pulse guard before the fix): AV2 Default J -0.14 % [-0.36, +0.09], no guard: taken
  (Fast and Slow pin 4); HEVC Default -0.29 % [-0.46, -0.12] but pulse +0.72 / long +0.66 dB on
  `pool_external_meva_bus_detail_720p_540p`, whose later key is coarser in absolute terms
  (re-coded: 300 kbps key q37 against q36, 26.95 against 27.81 dB, the 8 frames before it -0.71
  dB; 100 kbps key -0.45 dB at 16 % more bits): stays 4. The AV2 Faster cheap-key change (b9c7a6382, reverted) passed
  again on top of this and is re-landed (docs/handoff/vp9-av2.md).

## Still-picture chaos: `rate.still_level_damping` (rc-still, 2026-11-18)

**Symptom.** On still cameras, near-no-op changes moved a clip's CBR bytes by several per cent:
H.264 Default `fit_static_otw283` 150 kbps, `decision.winner_walk_min_lambdas` 0.25 -> 0.26: -6.7 %
bytes at -0.02 dB. Per-clip screen results on still clips were noise for any change.

**Mechanism (rate logs, `--rate-log`; tools in `~/nanocodec-data/work/rc-still/`: `run.py` codes one
point with its rate log and per-frame PSNR-Y, `cmp.py` diffs two logs frame by frame, `pert.py` is
the perturbation test, `bd.py` / `stats.py` summarise).**
- On a still picture an inter frame's bits respond to its quantizer only once the frame is finer
  than the quality the picture holds: otw283 150 kbps, P frames at QP 41-65 cost 35-100 bytes
  (budget ~550), then a frame a few QP finer re-codes the picture: 12-26 kB (frames 56, 70, 124,
  128). The per-role models predict 0.04-0.5x of those frames.
- The level is solved from a budget the cheap frames cannot spend (excess down to -75 kbit, half a
  buffer), so it descends at its full step limit (H.264 2 QP per frame, AV1 10 qindex) until a
  frame crosses the cliff. How far past the cliff that frame lands is set by where the last
  step happened to fall, so the refinement's size jumps (1.2 kB vs 16.6 kB on the same frame of
  two runs). The debt it leaves raises the level to QP 60+ for 20+ frames (budget at its
  floor, PSNR-Y decays 1.5 dB over them), and the next crossing comes at a different frame.
- First divergence, base vs walk 0.26: frame 25 (+1 byte); frame 40's refinement 5.7 vs 7.2 kB at
  the same QP (the decision change acts on every block of a refining frame); from there the level
  differs by 1-2 QP, frame 70 crosses in one run (12.0 kB) and not in the other (2.1 kB), and the
  bursts are out of phase to the end. The 150-frame total is set by whether the last burst falls
  inside the window. `rate.period_ceiling` is not involved (single key: `rate.period_ceiling=0`
  codes the same streams).

**Cost, not only divergence.** Perturbation test: 8 clips (otw283, meva_admin, chirla seq024,
london_bus, meva_school330, otw_homes_00004 and two VC-1K dev slow-motion clips) x 3 rates, 150 f,
single key, 5 near-no-op perturbations each (H.264: walk 0.24 / 0.26, gate 0.03 / 0.06; RC-only:
`rate.debit_margin` +-0.0001 / 0.0002). Damping the descent on still pictures gives a better curve
at the same settings, so the chaotic trajectory was costing quality:

| | byte spread (still clips) | PSNR-Y spread | PSNR-Y BD-rate | mean abs level step |
|---|---|---|---|---|
| H.264, decision perturbations | 5.96 -> 3.09 % | 0.076 -> 0.105 dB | -2.3 % | 1.43 -> 0.86 QP |
| H.264, RC-only perturbations | 1.83 -> 1.02 % | 0.036 -> 0.018 dB | -2.8 % | |
| AV1, RC-only perturbations | 2.03 -> 1.42 % (all 8) | 0.047 -> 0.010 dB | -2.6 % | 7.7 -> 4.7 qindex |

Per clip (H.264): otw283 -7.1 %, meva_admin -5.9 %, homes4 -3.6 %, london -3.5 %, school -2.4 %,
chirla +4.1 % (its first refinements come later: frame 16 instead of 8); VC-1K clips byte-identical
(their unchanged share stays low enough that the H.264 limit rounds to 2). The refinement bursts
themselves stay (largest P frame ~33x the mean in both): they are the efficient way to code a
still picture; what changes is how deep each crossing goes. Long single key (1200 f, H.264 /
AV1, PSNR-Y by thirds, base -> damped): chirla 120k H.264 44.27/45.14/45.16 -> 44.04/45.01/44.93
(rate 0.993 both), AV1 44.71/45.43/45.52 -> 44.88/45.54/45.45 (rate 1.015 -> 1.025); meva_admin
200k H.264 39.77/41.27/41.51 -> 39.68/41.30/41.53, AV1 39.99/41.14/41.00 -> 39.95/41.04/41.14; no
drift; re-codes 11 -> 7 (H.264 meva), 19 -> 6 (AV1 meva).

**The change.** The per-frame limit on inter-level moves (`level_step`) is scaled by
`1 - rate.still_level_damping x` the running unchanged-block share (`still_share`, averaged over
`STILL_AVERAGE_SECONDS`). 0.5: on a still picture H.264 moves 1 QP per frame instead of 2, AV1 5
qindex instead of 10; moving content keeps the full limit (`rate.level_step_scale` 0.25 for all
content was worse on the CBR flicker set, AV1 J_real +1.1 %). `static_recovery` and
`rate_control_cli` pass.

**Adoption (H.264 Default only).** Pool levels, draw 2026-11-18, `--param` on one build: L1 J -0.47 %
[-1.76, +0.60] (n 24), L2 -0.30 % [-0.76, +0.31] (n 48). The screen's L3 was stopped when the
coordinator capped workers at 4; final-check (the same L3 draw, ladder, 600 f, keys every 10 s,
n 33) against 58ee4154d: J -0.24 % [-0.37, +0.08] BETTER, no guard. Static class mixed per clip
(chirla seq024 -1.4 %, meva_school330 -1.5 %, meva_admin -1.2 %, long chirla -1.1 %;
meva_bus_g506 +3.2 %, meva_hospital +1.9 %, london_bus +1.4 %), frame-to-frame flicker down on
nearly every static clip (dFlk -0.01..-0.07 dB). Every other preset of every codec pins it at 0
(the H.264 tomls; the other codecs' `DEFAULT_PARAMS`), because only H.264 Default was screened:
AV1's screen was stopped in L1 by the worker cap. After landing (891c3f8a0): screen L3 on the same draw (150 f, single point, n 108) J -0.12 % [-0.56,
+0.31], AMBIGUOUS, no guard: kept. **AV1 Default** final-check (unpinned build, same draw): J +0.07 %
[-0.08, +0.30], periodic-key pulse guard +0.50 dB on meva_admin (J +3.1 %), static class +0.5 %:
not adopted, AV1 stays pinned at 0 (its 150-frame perturbation BD -2.6 % does not carry to 600 f
with keys every 10 s and AV1 Default's `rate.period_ceiling`). **HEVC Default** final-check (same
draw): J -0.52 % [-0.76, -0.13] but periodic-key pulse guard +1.08 dB on `pool_chad_3_086`
(meva_admin +0.56). Probe (HEVC, 600 f from frame 0, keys every 300, second key): at 1200k the
damped run codes the key at QP 37 against 31, 27.48 against 32.78 dB, and frames 301-330 30.55
against 32.03 dB (whole-clip 32.12 against 32.37 at -0.7 % bytes); at 300k both keys are QP 38,
26.62 dB. A real loss, so HEVC stays pinned at 0. Why the key lands 6 QP coarser was not measured.
VP9, VVC and AV2 were not screened. With AV1 and HEVC not passing, the engine default stays 0.5
only for H.264 Default. Earlier plan: final-check the other Defaults (AV1's
perturbation test above is favourable) and unpin where it passes; and `rate.refine_cost` 0.5,
which on otw283 / meva_admin gave PSNR-Y BD -3.5 % but left the spread (7.7 -> 5.4 %), on top.

## Target as a long-term ceiling (2026-11-13, rate-ceiling agent)

### The guarantee (default since this change)

In plain words: **from the 5 s horizon on, the stream so far is at or under
the target bitrate on average, and stays there** (aiming 1% under). A key frame may borrow bits (it is
not capped at one buffer: its size is set as before, within the 1.4-buffer
re-code ceiling) and that loan is repaid within 5 s
(`rate.key_repay_seconds`). Any other spend above the target line (static
refinement bursts, scene cuts, re-code misses, a key that took more than
its plan) is repaid too, by the debit term. Undershoot is allowed and
stays undershoot: at most one buffer of it is kept as credit for later
frames. Single frames and single seconds may still exceed the target (key
seconds up to about 2x, static refinement bursts up to about 2x); the
strict-CBR buffer is bounded only by the existing re-code ceiling (1.4
buffers). Sliding windows that start mid-stream are not bounded by the
average: on static content a window ending just after a refinement burst
holds it. Measured worst sliding windows (single key, full clip, AV1
`long_static_chirla_s024c2` 308/880 kbps; H.264 `long_crowd_mot20_02` 523
kbps), before -> after:

| Window | static | crowd |
|---|---|---|
| 1 s | 2.07 / 1.76 -> 2.06 / 1.82 | 1.16 -> 1.17 |
| 5 s | 1.22 / 1.20 -> 1.20 / 1.16 | 1.03 -> 1.02 |
| 10 s | 1.08 / 1.07 -> 1.08 / 1.08 | 1.01 -> 1.00 |
| 20 s | 1.03 / 1.03 -> 1.02 / 1.01 | 1.00 -> 0.99 |
| 30 s | 1.01 / 1.00 -> 1.01 / 0.99 | 1.00 -> 0.99 |
| whole run | 1.002 / 1.001 -> 0.991 / 0.987 | 1.002 -> 0.991 |

So the stream as a whole and windows of 30 s or more are at or under the
target; 5-10 s windows on static scenes still carry a burst (+8..+20%), as
before. Bounding those is the short-window option below, which removes the
refinement those bursts buy.

Owner's acceptance (2026-11-13): "if the 1 second window is accurate to a
few percent and in the longer term we don't exceed, that is ok"; on the 1 s
rule and key seconds: "anything reasonable is ok here". Key seconds are
exempt, and the 1 s rule is off by default (see below for the measured 1 s
distribution and the option).

### Why the stream used to land above the target

The controller already steered the cumulative line, not the buffer level:
`fullness` is Σ(bits - uniform budget), and the frame budget is scaled by
`1 - excess / buffer` (excess = debt beyond the scheduled key loan). That
is a proportional-only correction (time constant about 1 s), and it has
two biases:
- the first key's loan was repaid over 10 s, so any window shorter than
  that ended with part of it unpaid (150 frames: +3-5%);
- on content whose bits arrive in one-sided bursts (static scenes: base
  frames that refine 0.5-1.1 buffers' worth every 1-3 s, each repaid over
  about 1 s) the excess is a positive sawtooth that never settles at zero:
  `long_static_chirla_s024c2` AV1 400 kbps averaged +0.4 buffer above the
  loan line over 30 s, so whatever the window, it ended above the target.
  Motion content (`long_crowd_mot20_02`) tracked the line within ±0.05
  buffer.

### The change (`rate_control.rs`)

- **Debit term** (`rate.debit` = 1): the excess is integrated over the
  horizon (`rate.key_repay_seconds`, now 5 s; one horizon for the key loan
  and the debit) and added to the excess the correction sees, so a lasting
  excess is repaid (PI instead of P). The integral is never negative
  (undershoot is not credit) and at most 0.25 buffer (`DEBIT_MAX_BUFFERS`:
  unbounded, the start-up excess wound it up and static content then ran 6%
  under the target for 15 s).
- **Credit limit** (`rate.debit_credit` = 1 buffer): the debt keeps at most
  one buffer of undershoot. 0.25 failed `static_recovery` (a starved
  key's static half recovers on the undershoot it banks).
- **Aim** (`rate.debit_margin` = 0.01): the line the debt is measured
  against is 1% under the target, the slack for the burst a run ends on.
  Strict-CBR buffer drains still use the target. 2% cost AV1 static J
  +4.5% at 600 frames (overall +1.5%) and was rejected.
- `rate.debit` = 0 restores the proportional controller exactly (streams
  byte-identical to before with `rate.debit=0 rate.key_repay_seconds=10`).
- Optional short-window bound (`rate_window.rs`, off by default):
  `rate.window_seconds` (e.g. 1), `rate.window_tolerance` (share over the
  target a window may hold), `rate.window_keys` (1 also bounds keys). Inter
  frames are planned within and re-coded into the window's room. Not
  screened for quality; it removes static refinement bursts by design.
- **Strict buffer mode** (for transports that need it, unchanged
  parameters): `rate.recode_overflow=1 rate.key_cap_buffer=1` keeps every
  frame, keys included, inside a one-buffer strict-CBR receiver (tuner
  grid: peak ≤ 1.0 everywhere). It costs static scenes their key quality
  (tuner, 600 frames: static J +3.5..+18.9%).

### Compliance (achieved ÷ target; `scratchpad/rc/grid.py`, 1 s buffer)

Before (variance-integration ae0f69db Default) -> after (this change,
Default). "over" = points whose whole run is above the target. 1 s windows:
every 1 s sliding window not holding a key frame, pooled over the points;
key s = the worst 1 s window holding a key.

150 frames, 11 VAL chart clips x ladder (50 points), single key:

| Codec | over | median | worst | 1 s median / p95 / worst | key s |
|---|---|---|---|---|---|
| H.264 | 50 -> 3 | 1.031 -> 0.981 | 1.151 -> 1.135 | 0.94/1.13/1.60 -> 0.90/1.06/2.04 | 1.72 -> 1.63 |
| HEVC | 50 -> 12 | 1.036 -> 0.979 | 1.161 -> 1.132 | 0.94/1.15/1.89 -> 0.89/1.07/1.92 | 1.66 -> 1.62 |
| AV1 | 50 -> 6 | 1.040 -> 0.985 | 1.185 -> 1.138 | 0.94/1.19/1.79 -> 0.90/1.08/1.69 | 1.78 -> 1.67 |
| VP9 | 50 -> 9 | 1.041 -> 0.984 | 1.182 -> 1.119 | 0.94/1.13/1.98 -> 0.89/1.04/1.82 | 1.81 -> 1.65 |
| AV2 | 50 -> 8 | 1.047 -> 0.986 | 1.151 -> 1.103 | 0.94/1.13/1.80 -> 0.88/1.06/1.74 | 1.85 -> 1.83 |
| VVC | 50 -> 6 | 1.035 -> 0.978 | 1.147 -> 1.037 | 0.94/1.11/1.85 -> 0.89/1.04/1.54 | 1.64 -> 1.57 |

The 150-frame points still over are a burst in the last second of a 5 s
run (`static_london_bus`, `static_otw_homes390`), inside the horizon.

600 frames, 5 long clips x ladder (20 points), default 10 s key period
(keys at 0 and 300; the 29.97 fps clips get a third key at frame 598,
whose loan is unpaid at the end: "loan-adj" subtracts it, as nceval does):

| Codec | over | median | worst | over / worst loan-adj | 1 s p95 / worst |
|---|---|---|---|---|---|
| H.264 | 19 -> 8 | 1.009 -> 0.999 | 1.035 -> 1.014 | | 1.27/1.99 -> 1.24/2.02 |
| HEVC | 20 -> 10 | 1.011 -> 1.000 | 1.023 -> 1.021 | | 1.27/1.98 -> 1.26/2.05 |
| AV1 | 20 -> 9 | 1.013 -> 1.000 | 1.034 -> 1.009 | | 1.28/2.04 -> 1.22/2.00 |
| VP9 | 19 -> 9 | 1.013 -> 1.000 | 1.037 -> 1.003 | 16 / 1.037 -> 1 / 1.002 | 1.21/1.92 -> 1.26/2.08 |
| AV2 | 20 -> 10 | 1.013 -> 1.000 | 1.038 -> 1.022 | 17 / 1.038 -> 2 / 1.022 | 1.22/1.72 -> 1.21/1.85 |
| VVC | 19 -> 9 | 1.011 -> 1.000 | 1.024 -> 1.002 | 7 / 1.024 -> 1 / 1.001 | 1.23/1.96 -> 1.24/1.89 |

Full length, single key (the 5 long clips at 720-1800 frames, 20 points):
over 3-11 -> **0 for every codec**; after: median 0.985-0.992, worst
0.996-0.999 (before: median 0.995-1.004, worst 1.008). The static clip's 1 s
p95 is about 1.5 before and after (refinement bursts); the others 1.05-1.09.

Strict-CBR buffer peaks (not a requirement in this mode): unchanged, at
most 1.40 buffers (the 1.4 re-code ceiling).

### Cost

J (realuse.compare, paired, achieved-rate curves; own reconstruction) of
this change against the current Default on the 5 long clips, keys every
10 s (`scratchpad/rc/window_cost.py`), mean [interval], static clip
(`long_static_chirla_s024c2`) beside it:

| Codec | 600 f J | 600 f static | 150 f J | 150 f static | rate/target 600 f |
|---|---|---|---|---|---|
| H.264 | -0.22% [-0.34, -0.05] | -0.65% | -0.92% [-1.57, +0.33] | -4.19% | 1.006 -> 0.992 |
| HEVC | +0.14% [-0.16, +0.46] | +1.89% | -0.30% [-1.15, +0.73] | -0.15% | 1.003 -> 0.990 |
| AV1 | +0.12% [-0.05, +0.24] | -0.05% | -1.17% [-1.88, +0.35] | -4.54% | 1.004 -> 0.990 |
| VP9 | +0.46% [+0.15, +0.68] | +1.84% | -0.28% [-0.72, +0.30] | -2.16% | 1.004 -> 0.990 |
| AV2 | -0.64% [-1.05, -0.01] | -0.96% | -0.04% [-0.30, +0.12] | +0.71% | 1.003 -> 0.992 |
| VVC | +0.99% [+0.13, +1.41] | +3.10% | -0.07% [-0.67, +0.61] | -0.71% | 1.002 -> 0.989 |

The first key is unchanged (no cap), so start-up quality is unchanged; the
150-frame J improves because the old Default's 150-frame points spent 6-7%
over the target. The static clip keeps its key and its refinement bursts;
the 1% aim costs it up to +3.1% (VVC) at 600 frames. AV1 600 f was measured
with the same defaults passed as parameters (build d3). Pool levels (L1-L3)
were not run: this is a correctness change requested by the owner.

### Checks

- `static_recovery` passes (it failed with a 0.25-buffer credit limit,
  hence 1 buffer); `rate_control_cli` and the nc-encoder unit tests pass
  (new: the debit term repays a lasting 10% overshoot that the
  proportional correction leaves at +0.05 buffer and more; the credit
  limit; the short-window room).
- Long single key, full clip, PSNR-Y by thirds / rate by thirds, before ->
  after (no drift; the after rows run about 1% leaner):
  - static chirla H.264 308 kbps: 38.26/38.65/38.37 -> 38.14/38.63/38.35;
    rate 1.019/0.994/0.984 -> 0.997/0.982/0.988
  - static chirla AV1 308 kbps: 37.64/38.01/37.77 -> 37.51/37.93/37.78;
    rate 1.019/0.987/0.998 -> 1.002/0.973/0.996
  - crowd H.264 523 kbps: 32.40/32.65/30.63 -> 32.35/32.61/30.59;
    rate 1.002/1.004/1.000 -> 0.989/0.994/0.991
  - pan HEVC 600 kbps: 34.25/31.96/33.15 -> 34.21/31.92/33.12;
    rate 0.996/0.998/1.003 -> 0.986/0.988/0.993
- SVC (240 f, 400 and 1000 kbps; crowd, pan, static): AV1 L2 rate
  1.000-1.010 -> 0.981-0.990, AV1 L3 1.001-1.007 -> 0.976-0.988, VP9 L2
  1.002-1.013 -> 0.983-0.992; layer byte shares unchanged (AV1 L2 and VP9
  0.19-0.21 / 0.79-0.81, AV1 L3 0.05 / 0.20-0.21 / 0.73-0.75); peak
  temporal unit within ±0.1 buffer. Each layer's controller runs the
  debit term on its own share; the combined buffer is unchanged.
- `rate.debit=0 rate.key_repay_seconds=10` gives byte-identical streams to
  before (H.264, AV1, `static_london_bus`).
- Tools (session scratchpad `rc/`): `grid.py` (compliance), `trace.py`
  (debt over time), `windows.py` (worst sliding windows),
  `window_cost.py` (J at 150/600 frames), `trend.py`, `svc.py`.


## Rate-control agent, 2026-11-08: protocol, diagnosis, candidates

### Measurement protocol (`eval/nceval/cbr.py`)

`python3 -m nceval.cbr run --binary BIN [--label L --baseline-binary BASE]`
(from `eval/`, inside `systemd-run --user --scope -p MemoryMax=8G
-p MemorySwapMax=0 nice -n 10`, ≤ 4 workers). Each clip is coded at targets
200/350/600/1000/1500 kbps (720p30, scaled by pixel rate^0.75, capped at 50%
of the source rate), 150 frames, GOP 300, 1000 ms buffer. The achieved rate
is the x axis; sequence PSNR-YUV, VMAF v1, worst-1% frame PSNR-YUV and
worst-1% VMAF are the y axes for BD-rate. It reports BD-rate against our own
fixed-QP curve (four QPs spanning the CBR curve) and against SVT-AV1 M12
`--rtc` CBR (AV1) and openh264 bitrate mode (H.264). Per point it also
reports the rate error, strict-CBR leaky-bucket overruns (drain = target),
the worst 1-s window and the flicker (mean |ΔPSNR-Y|, |ΔVMAF| frame to frame).
Points more than 10% over target are "unreachable" (the encoder ran out of
QP range) and are excluded from BD.
Every stream passes the two-standard-decoder gate plus our own
reconstruction. Point JSONs are cached by binary hash and settings under
`work/ratecontrol/cbr/`; VMAF display copies go on disk (never /dev/shm) and
are deleted per run. With `--baseline-binary`, a candidate is coded in CBR
only and judged against the baseline build's cached curves.

The openh264 anchor uses `tools/openh264-harness --bitrate` (built against
pinned v2.7.0 into `work/ratecontrol/bin/`). Gotcha: a zero `iMinQp`/`iMaxQp`
makes openh264 silently replace the range with 12..42 (`MAX_LOW_BR_QP`), which
capped its rate control. The harness uses 1..51. openh264 cannot go below
its QP-51 rate either (pan: 399 kbps at fixed QP 51).

Screening (`FASTBD`-style, not acceptance): own-recon PSNR-YUV BD of a
candidate's CBR curve against the base at the same four targets, 5 TRAIN clips
(crowd_mot17_09, pan_jaad_0117, static_meva_hospital, lowlight_city_night,
handheld_mot17_11), 150 frames.

### Diagnosis (base 679530a/972f14d controller)

- Overruns happen only at unreachable targets: at 200 kbps on crowd,
  handheld and pan, every H.264 P frame is already at QP 51 (rate +42% to
  +107%). Below the maximum QP there are no overruns, and the rate error is
  +1% to +8% (part of the excess is the GOP-300 key loan not repaid in 150
  frames). Frame dropping, like SVT's skip credits, is future work.
- Controller cost against our own CQP (PSNR BD, screen): mixed/motion clips
  −3% to +6%; lowlight +31% (H.264) / +112% (AV1). Cause: **key sizing**. The
  key's fixed budget (8× an inter frame) leaves it coarser than the following
  P frames on cheap static content (AV1 lowlight key qindex 224, P frames
  ~195), and every later frame inherits the poor key.
- Flicker: period-2 QP oscillation on static content (frame sizes alternate
  ~5×), because frame N's bits depend on frame N−1's reconstruction. Damping
  alone (`--max-qp-step 2`) lowers flicker 0.32 → 0.23 dB but costs +1.8%
  PSNR BD: the oscillation acts as an accidental base-frame cadence.

### Gated baseline (protocol run, 2026-11-08, base 679530a-equivalent controller)

Achieved-rate BD-rate (PSNR-YUV / VMAF v1 / worst-1% PSNR), unreachable
points excluded. Report: `work/ratecontrol/cbr/f150-ip300/report.json`.

| Comparison | PSNR | VMAF | worst-1% |
|---|---:|---:|---:|
| AV1 CBR vs own CQP | +32.2% | +17.2% | +38.5% |
| H.264 CBR vs own CQP | +10.8% | +7.0% | +23.1% |
| HEVC CBR vs own CQP | +9.9% | +6.1% | +20.0% |
| AV1 CBR vs SVT M12 rtc CBR | +1.2% | −1.7% | −10.8% |
| H.264 CBR vs openh264 CBR | −8.8% | −20.5% | −18.0% |

Per clip, the cost against our own CQP is on lowlight (AV1 +112% PSNR) and
static; pan and handheld are within ±4%. Mean |rate error| at reachable
points: ours 1.6–3.0%, SVT 1.0%. VMAF flicker: ours 1.2–1.5, SVT 1.7.
openh264's extra overshoot above its floor comes from its rate-control IDR
(49.6 KB vs 6.3 KB at QP 51 on pan); its P frames sit at the QP-51 floor.

Long-GOP arm (long TRAIN clips, 1200 frames, one key): no drift or QP
creep. The first key is the worst frame (static chirla H.264: QP 45 against
a P level of about 31). A one-shot startup-refresh P frame was screened and
rejected (H.264 0, AV1 −1.2% but static +2%); the patch is kept at
`work/ratecontrol/startup-refresh.patch`.

### keycad adopted as the default (c17aaa2)

Rate-control defaults since c17aaa2: `rate.key_level_offset=6`,
`key_level_static_scaling=1`, cadence 4 / base −3 / leaf +1 /
`cadence_static_scaling=1`. Fixed QP stays byte-identical
(`rate.cadence_fixed_qp=0`). Gated confirmation (streamed, native VMAF v1
for base and candidate, CBR, GOP 300, 150 frames, 5 TRAIN clips; BD vs
previous CBR):

| Codec | PSNR-YUV | VMAF | worst-1% PSNR | worst-1% VMAF |
|---|---:|---:|---:|---:|
| H.264 | −5.7% | −4.9% | −1.1% | −0.5% |
| HEVC | −1.7% | −2.2% | +0.9% | −2.1% |
| AV1 | −5.3% | −5.3% | −0.3% | −0.8% |

Lowlight carries most of the gain (H.264 −13%, AV1 −19%); motion clips are
within ±1.5%. VAL confirmation follows. A first attempt mixed the 1080p display
VMAF protocol (cached base) with the native protocol (candidate) and showed
a spurious −35…−47% VMAF; `cbr.py` now keys scored points on the
measurement fingerprint. Variance AQ (strength 1) loses on both metrics
(PSNR +7.0%, VMAF +13.0%) and is rejected.

### After keycad (2026-11-08 afternoon)

- keycad VAL (CBR, full gate, 5 VAL clips, 4 targets): H.264 −1.05% / −1.18%
  (PSNR/VMAF, confirms), HEVC −1.33% / +0.31% (neutral; kept), AV1
  +0.94% / −0.02% (neutral). lowlight_bdd_00ce95b0 is the one consistent
  VAL loser (HEVC VMAF +2.1%, AV1 PSNR +4.6%).
- Overshoot on static content fixed (a17aad0, `rate.scene_hint_ratio`): a
  large prediction miss restarted the rate model on every alternating static
  frame (QP banging between step limits; homes390 +16..+23% over target).
  A restart now also needs a 1.5x hint change. homes390 600 kbps H.264
  +11.1% → +1.9%. Staged screen quality-neutral (|BD| ≤ 0.5%).
- Drift refinement on block QP, trigger = no coded residual
  (`coded_residual`) and error above its activity class's level: staged
  proxy-4 WORSE (H.264 PSNR +7.0%, VMAF +8.5%). london_bus's late decline
  is content, not refinement-fixable drift; quarter-pel refiltering needs a
  vector-decision fix. Patches: `work/ratecontrol/refinement-patches/`.
- Noise-faded boosts (`boost_noise_sigma` 3 on key floor + cadence): neutral
  to worse on six TRAIN lowlight/static clips (H.264 +0.21% / +0.15%, AV1
  +0.22% / +0.31%; noisiest clip lowlight_pp22_004 +1.0..+1.5%). Rejected;
  patch `work/ratecontrol/noise-fade.patch`. The lowlight_bdd VAL loss is
  therefore not explained by noise alone.
- Block-QP conclusion: both levers (variance AQ, drift refinement) lose on
  H.264 under CBR, so block QP is not ported to HEVC/AV1. H.264
  `mb_qp_delta` stays landed, default off, exact.
- `cbr.py`: streamed points, gate policy, metric-protocol cache key,
  `--staged`, `--targets`, `--baseline-param`, `--no-cqp`. All runs sized
  under 30 min.

### Landed since keycad (2026-11-08 evening)

- `rate.first_key_boost_scale` 2.5 (single-key 240 f, PSNR/VMAF BD: H.264
  −4.4/−2.6%, HEVC −5.7/−4.1%, AV1 −10.5/−5.8%; this supersedes the 1.75
  trade-off note below, which was measured at GOP 300).
- `layers.cbr_base_step_ratio` 0.35 (CBR L1T3, separate from the fixed-QP
  0.40; numbers in the params.rs comment). Middle stays at 0.70.
- Block-QP accounting hook (8c641f5): the frame quantizer is solved so that
  the *effective* step, i.e. the frame step times the block offsets weighted by
  expected bits, meets the budget; feedback uses the realised offset. Per-block
  λ (1fd7e4e): mode ranking uses the block's own λ (squared step ratio).
  Both are byte-identical without offsets. Intra refresh (realuse2) builds its
  column offset on them.
- Variance AQ finally rejected: ±4 clamp (`rate.aq_max_offset`) + per-block λ,
  proxy-4 H.264 PSNR +10.6% / VMAF +15.2%.
- Loan-aware rate error: `RateControlStats::key_loan_bits` is the
  `key_loan_bits` column of `--rate-log`. `nceval.cbr` stores `key_loan_bits` and
  `loan_adjusted_rate_error` for our CBR points (d7d1cc0). Short runs end
  with part of the key loan unpaid, by design: static_cam22 60 f shows raw
  +23.2% and adjusted +0.8%. The sanity check uses the adjusted value for our
  families.
- Intra refresh under CBR: the refresh column costs about 17% of each
  frame's bits. That is a structural gap, not a budgeting bug.

### Periodic-key collapse of static regions (2026-11-10, periodic-key agent)

Bug (browser demo): after a periodic key, static regions dropped and never
recovered. Repro: waterfall 360p15, 10 s excerpt looped, CBR 300 kbps, 1 s
buffer. Left strip (x 0-63) AV1 30.1 dB before a periodic key, 25.2 dB after
it, for good; H.264 the same.

Cause, two parts:
- Key sizing. The first key gets the 2.5x first-key boost (q120, 48.8 KB).
  A periodic key reset the boost to 1x and was floored only at the inter
  level minus `rate.key_level_offset` x static share: at q215 P frames,
  q166 (19.4 KB, 0.38 buffer). A *requested* key kept whatever boost was in
  force (the first key's 2.5x until the first periodic key) and got no
  amortized loan: why "Request keyframe" did not collapse in the demo.
- No recovery. P frames at q215 cannot see the strip's error (a copy's
  residual sits under their quantizer's dead zone), so skip copied the poor
  key forever. `persist.still_boost` (at most 8 QP) was far too weak.

Fix (branch `periodic-key`, landed 2026-11-10 on 7c2c1627):
- One key path (`RateController::key_step`): every key after the first
  takes the finer of its budget and the inter level (times a frame reuse
  offset for codecs without block QP), within the physical buffer, the
  re-code ceiling, `key_bits_cap` and the loan its phase can repay. Every
  key borrows its planned budget and is amortized (requested keys too).
  Removed: `rate.key_level_offset`, `rate.key_level_static_scaling`,
  `rate.periodic_key_boost_scale` (VVC's 0.7, AV2's offset 3), `GopKey`,
  `schedule_key`. With `persist.reuse=0`, single-key streams are
  byte-identical to before.
- Reuse term (`nc-encoder/src/reuse.rs`, `persist.reuse` on, details in
  `block-aq.md`): still blocks a coding made markedly worse are refined
  back at their reuse-weighted step; keys keep still blocks no worse than
  they are.
- Regression test `crates/nc-cli/tests/static_recovery.rs`.

Results (left strip PSNR-Y, waterfall demo case; base -> new):
- key at frame 375 (25 s, off the loop seam): AV1 30.2 -> 25.2 for good
  -> 27.3 at the key, 31.0 the next frame, ~30.3 after; H.264 30.0 -> 26.0
  -> 34.7 at the key, ~32.0 after.
- key at frame 450 (30 s, on the loop seam, as in the demo): AV1 30.1 ->
  25.2 -> 26.1 at the key, 29.8 the next frame, settling at 29.1; H.264
  29.95 -> 25.4 -> 28.6 the next frame, 28.5 after. The seam restarts the
  stillness runs, so the key cannot keep the strip, and a slow drift after
  the recovery is not restored (by design: see below).

What made the first general version cost +3-5% on every class (a bug, not
a trade-off): a degraded 8x8 cell spread its refinement to every still cell
of its quantizer square (10-25x as many AV1 cells refined as degraded), and
a cell stayed owed until restored, so cells a P decision keeps degrading
were refined every frame (`crowd_pp22_027` H.264: a sixth of its still
cells per frame). Now only degraded cells get an offset (block AQ averages
them), a cell is refined once per doubling of its reuse, and only where the
price step can lower its error. Refined cells per frame (of 14400, 720p):
pan AV1 1629 -> 1, H.264 451 -> 5; crowd_pp22 AV1 3952 -> 28; static_cam22
AV1 6022 -> 19. Scheduling a key's *actual* size as its loan cost a further
+0.8% AV1 / +0.3% H.264 (an undershooting first key no longer hands its
unspent budget on) and was reverted.

VP9 codes block offsets through segmentation (`block-aq.md`), and the reuse
term turned block QP on for every frame: segment ids on every block of every
frame cost TRAIN proxy-4 J_real +2.9% (guards tripped). Now segmentation is
on only on frames whose blocks may carry offsets (`FramePlan::block_qp`),
and ids are coded with the frame's own tree probabilities (+1.7% with the
last segmented frame's). With `persist.reuse=0` VP9 is byte-identical to
before, and so is its demo case: VP9's recovery comes from the reuse term
alone. AV1 likewise now sets `delta_q_present` only on such frames (it
coded a zero delta per superblock on every frame; TRAIN proxy-4 +0.1%
against 7c2c1627 afterwards, aomdec = dav1d = ffmpeg = ours on the demo and
two 720p CBR streams).

VVC with temporal layers codes no block QP: its layered SPS goes to our
decoder's general path, which rejects `cu_qp_delta`
(`decoder_blocks::validate_tools`; upstream, VVC layers + any block AQ was
already undecodable by our decoder, and the reuse term made block QP the
default). Single-layer VVC is unchanged. Layered VVC therefore gets no reuse
refinement (and rate control still budgets the offsets it does not code)
until the general decoder parses `cu_qp_delta`.

Waterfall demo, left strip PSNR-Y at landing (rebased build vs
`variance-integration` 7c2c1627; 30 frames before the key / at the key /
next frame / frames +30..+120):

| Codec | key 375 base | key 375 new | key 450 base | key 450 new |
|---|---|---|---|---|
| AV1 | 30.4 / 26.2 / 26.1 / 26.0 | 30.5 / 28.2 / 29.7 / 29.6 | 30.2 / 26.2 / 26.2 / 26.0 | 30.3 / 27.0 / 29.1 / 28.6 |
| H.264 | 30.9 / 26.8 / 26.6 / 26.5 | 30.9 / 35.0 / 33.5 / 32.6 | 30.3 / 26.8 / 26.8 / 26.5 | 30.3 / 28.8 / 29.4 / 29.2 |
| VP9 | 29.8 / 26.9 / 26.7 / 26.5 | 29.8 / 35.5 / 33.2 / 31.9 | 29.6 / 26.9 / 26.8 / 26.5 | 29.7 / 29.5 / 29.3 / 28.7 |

Screens (J_real, k 0.6 default, real-use CBR ladder, 150 f single key: they
cannot see the fix, only its cost). AV1, H.264, HEVC against d06055f7;
VP9, VVC rebased against 7c2c1627:

| Codec | proxy-4 | proxy-6 | TRAIN 18 | guards |
|---|---:|---:|---:|---|
| AV1 | +0.3% | +0.2% | +0.3% | none |
| H.264 | +0.3% | +0.6% | +0.4% | none |
| HEVC | -0.1% | +0.2% | +0.2% | none |
| VP9 | +0.4% | +0.9% | +0.9% | none (proxy-6: worst-1% NEG +2.6, one bodycam clip) |
| VVC | +0.1% | +0.2% | +0.2% | none |
| AV2 | -0.0% | | | none (earlier session) |

Periodic-key pulse pass (2 s keys, one TRAIN clip per class, key PSNR-Y
minus the median of the 8 P frames before; candidate minus anchor,
class-balanced): AV1 -0.40 dB, H.264 -0.24 dB, VP9 -0.16 dB (static and
crowd -0.5..-1.1 dB: the keys stand out less). Conformance: 24/24 CBR streams
of the earlier session; VP9 after the segment change, demo key 450 (900 f),
`static_cam22` and `crowd_pp22_027` (150 f, keys every 60): recon = vpxdec =
ffmpeg = ours per frame; `syntax_stress --quick --codecs vp9` 64/64.

CPU (callgrind, `pan_jaad_0117` 720p 31 f): H.264 +6.8%, AV1 +1.8%, mostly
the per-cell error measurement. Halved since: see "Cheaper reuse term"
below. VP9 still pays more than AV1 for the same
refinements (proxy-6 +0.9% against +0.2%; at equal bytes on `pan_jaad_0117`
400 kbps PSNR-Y -0.025 dB against -0.004): each active frame sends ~12 bytes
of segmentation header, which explains part of it; not yet understood.

For whoever lands next: `rate.periodic_key_boost_scale`,
`rate.key_level_offset` and `rate.key_level_static_scaling` no longer exist,
and an unknown parameter is an error. The `h264-faster3` branch's candidate
preset (`presets/h264/faster.toml`) sets `rate.periodic_key_boost_scale =
0.75`: drop that line and re-measure its periodic-key pulse (every key now
takes the finer of its budget and the inter level).

Demo test inputs: `fps=15,scale=640:360` of
`clips/svt/excerpts/waterfall.mkv` (10 s), looped 6x (900 f); keys every 450
(seam) and 375 (off seam), CBR 300 kbps, 1 s buffer; left strip x 0-63.

### Cheaper reuse term (2026-11-11, reuse-cheap agent)

The reuse term measured every 8x8 cell of every row holding a still cell
on every frame (a full-frame SSE pass), planned over every cell, and
pooled block-AQ offsets over the whole frame whenever it refined a cell
(~75% of frames, 4-12 cells each): H.264 Faster +11..18% x86 instructions
against `persist.reuse=0`, Jetson 125 -> 113 fps.

Now (`reuse.rs`, `block-aq.md`): an inter frame forgets cells
pre-analysis saw move, keeps the error of cells whose reconstruction
equals the previous frame's (copies: one XOR pass, only when the frame
predicts from the frame before) and measures only the rest (~1-2k of
14400 cells at 720p); the planner prefilters still cells on a per-cell
f32 bound and keeps sparse offsets; block AQ pools only bands holding an
offset and takes reuse-only offsets directly (exact). Not exact: copies
no longer re-measure source noise, and moved cells lose their history;
streams change.

Results against `variance-integration` bfe460c2 (x86 callgrind, CBR 600,
20 f; chart clips = `h264-speed/cg.sh`): H.264 Default / fast / faster
-2.0 / -3.1 / -4.0% (chart geomean); per clip -2.4..-8.4% H.264, -0.6..-3.7%
HEVC, -0.6..-3.5% AV1, -0.5..-2.6% VP9, -0.3..-1.3% VVC, -0.3..-0.7% AV2.
What remains against `persist.reuse=0` (H.264 Faster crowd +5.6%, static
+8.4%) is: the XOR + per-cell pass (~30 instructions per cell), measuring
the re-coded still cells (~1-2k per frame through `Dsp::variance`, 128
instructions per 8x8 plus checks), and block AQ on frames with a few
refined cells (bit weights, pooling, per-leaf offsets: ~0.5M per frame).
Jetson (jfps: CBR 600, 150 f, chart clips, 5 rounds, one session; jperf:
`crowd_mot17_09`, min of 3):

| | base fps | new fps | reuse off fps | jperf instr new/base | cycles new/base | cycles off/base |
|---|---:|---:|---:|---:|---:|---:|
| H.264 Fast | 98.6 | 100.9 (+2.3%) | 108.2 | -6.7% | -3.4% | -11.6% |
| H.264 Faster | 117.6 | 120.8 (+2.7%) | 131.1 | -7.6% | -3.7% | -13.8% |

So on the Jetson the term still costs ~8% (fast) / ~9% (faster) against
`persist.reuse=0`. perf (cycles, three chart clips, against reuse off):
`ReuseTerm::observe` 3.0% (the XOR pass streams two luma planes: memory
bound), `plan` 0.9%, measuring 0.8%, block AQ on refining frames ~2%
(`BlockAq::plan`, pooling, per-leaf offsets and weights), the rest the
refined blocks' own coding.

Tried and dropped: measuring each coded leaf's still cells inside the
coding loop while they are in cache (no frame pass; copies skipped by the
engine's static-skip report and a SAD = 0 test): more x86 instructions
(per-leaf bookkeeping, ~250 per macroblock) and no Jetson gain (H.264 Faster
118.8 fps against 120.8). A scalar 8x8 SSE instead of the dispatched kernel:
slower. Next: an SSE-only 8x8 kernel (nc-dsp), and a sparse block-AQ path
for reuse-only frames (rate control's leaf-order sums keep it from being
exact).

Behaviour: `static_recovery.rs` passes; waterfall demo left strip (30 f
before / key / next / +30..+120), base -> new: H.264 key 375 30.9 / 35.0 /
33.5 / 32.6 -> 30.8 / 35.3 / 33.9 / 32.7, key 450 30.3 / 28.8 / 29.4 / 29.1
-> 30.4 / 28.9 / 29.5 / 29.2; AV1 key 375 30.2 / 28.2 / 28.5 / 28.4 -> 30.4 /
27.5 / 29.7 / 29.5, key 450 30.1 / 26.9 / 29.1 / 28.5 -> 30.2 / 27.0 / 29.0 /
28.5. Screens (`nceval.screen`, k 0.1, staged real mode, against bfe460c2;
the screened build's streams are identical to the landed build's on 22
codec / preset / clip checks): H.264 J_real -0.1% (TRAIN 18, no guard, periodic-key pulse
-0.03 dB: BETTER); AV1 -0.2% (no guard, pulse -0.07 dB: BETTER); HEVC
-0.0% (pulse -0.01 dB: BETTER); VP9 -0.2% (pulse -0.09 dB: BETTER).

Round 2 (2026-11-11): the Jetson still paid ~8% (H.264 Faster) against
`persist.reuse=0`. Changes, in order of what they bought:
- **Engine copy reports instead of the XOR pass.** The engine marks every
  inter block it codes dirty unless it is a copy of the frame before at
  the zero vector: a static skip, or a block the backend reports as one
  (`CodecBackend::copied_reference`; H.264: an inter macroblock with zero
  vectors, reference 0 and no luma residual). No pass reads the pictures
  to find copies.
- **Rows in turn, still cells only.** Each inter frame tracks one row of
  cells in four (`MEASURE_PERIOD`): resets moved cells, measures still
  cells that are dirty, unknown or moved since their measurement (the
  frame of each cell's last measurement against `StillMap::static_runs`).
  Refined cells are measured in the frame that refines them; the plan
  looks at the rows just tracked, and at all rows after a key (so a
  starved key is still refined the frame after it). Measuring every
  static cell each frame (crowd: ~2.4k cells per quarter of the rows,
  most of them unknown after flickering stillness) was the largest cost
  left.
- **SSE kernel** `Dsp::sse_8x8_row` (scalar, AVX2 four cells per row
  load, NEON two, SIMD128; checkasm): ~25 instructions per cell against
  `Dsp::variance`'s 128 plus checks.
- **Sparse block AQ** for reuse-only frames: only offset squares are
  pooled and weighted; the frame's total bit weight comes from rate
  control's complexity pass (the same sum); rate control's realised
  offset sums only the leaves coded off the frame quantizer
  (`effective_block_offset(total, offsets)`); a leaf inside one quantizer
  square reads its square's offset. Not exact (summation order).
- A `MEASURE_PERIOD` of 8 instead of 4 bought only 1.1% Jetson cycles more
  (kept at 4: half the delay).

Jetson (jfps, 3 chart clips, CBR 600, 150 f, 5 rounds, one session):

| | landed round 1 | round 2 | reuse off | round 2 vs off |
|---|---:|---:|---:|---:|
| H.264 Fast | 100.3 fps | 104.9 | 108.0 | +2.9% time |
| H.264 Faster | 120.2 fps | 126.4 | 130.5 | +3.3% time |

jperf `crowd_mot17_09` H.264 Faster: cycles -6.7% against round 1, +4.5%
against off (the same binary with `persist.reuse=0`). perf against off:
measurement and planning ~1.5% (`Dsp::sse_8x8_row` on cold cells 0.7%,
tracking and plan 1.2%, block AQ 0.3%), the refined blocks' own coding
~1.5%. x86 callgrind (20 f) H.264 Faster: crowd +2.2%, static +3.2%
against off (+11.1 / +18.3% before round 1).

Behaviour: `static_recovery.rs` passes; waterfall demo left strip, round 1
-> round 2: H.264 key 375 30.8 / 35.3 / 33.9 / 32.7 -> 30.9 / 35.3 / 33.5 /
32.7, key 450 30.4 / 28.9 / 29.5 / 29.2 -> 30.4 / 28.9 / 29.4 / 28.9; AV1
key 375 unchanged (29.5 after), key 450 28.5 -> 28.6 after. Screens (k 0.1, staged real mode, against round 1 at
the same upstream): H.264 J_real -0.0% (TRAIN 18, no guard, pulse -0.04 dB:
BETTER); AV1 -0.6% (TRAIN 18, no guard, pulse -0.06 dB: BETTER); VP9
-0.4% (no guard, pulse -0.04 dB: BETTER); HEVC +0.1% without CPU credit
(WORSE, no guard; pan +0.4%), -0.1% with its x86 dCPU -1.8% (BETTER, pulse
-0.01 dB). `Dsp::sse_8x8_row` passes checkasm on AVX2, NEON (Jetson) and
SIMD128 under node (plain and relaxed SIMD, 1,187,420 cases each).

Copy reports for AV1 (`CodecBackend::copied_reference`): it records the
last block coded at zero motion with no luma residual and no transform
tree. Streams change a little (TRAIN J_real +0.0%, no guard; -0.0% with
its x86 dCPU -0.13%: BETTER, pulse +0.01 dB); x86 -0.04..-0.28%, Jetson
AV1 Fast `crowd_mot17_09` instructions -0.14%, cycles -0.48%. The same
report for HEVC (from its deblocking grid) left every stream identical and
gained nothing (Jetson +0.04% instructions), so HEVC keeps the default.
VP9 (high-precision vector refinement after the decision), AV2 (its own
block coder) and VVC (no block quantizers; ALF changes every block) also
keep the default, which only costs their measurements.
 x86 callgrind round 2 vs round 1:
H.264 -1.9..-4.8%, HEVC -1.3..-2.3%, VP9 -1.0..-1.3%, AV2 -0.7..-1.0%,
AV1 -0.9..-1.6%, VVC -0.5..-1.1% (VVC streams identical: no block QP).

### Start-up lookahead sizes the first key (2026-11-09, landed)

The first key's 2.5x boost pays where the picture persists (crowd, static)
and loses where the camera moves (a blanket cap of 0.2-0.3 buffers: pan
-12..-15%, crowd +2..+11%). Frame 0 alone cannot tell these apart, so the
caller may hand frame 1 over first (`Encoder::look_ahead`; the CLI reads it
through a second file handle when `Encoder::wants_look_ahead`). A throwaway
analyzer measures the global-motion model's peak displacement at the
picture corners (`GlobalMotion::peak_displacement`); at >= 1 sample/frame
(`STARTUP_CAMERA_MOTION`; frame 1 of TRAIN+VAL: still cameras <= 0.5,
moving 1.3-12) the first GOP's key is capped at `rate.first_key_lookahead`
buffers via `key_bits_cap`. Backend defaults (`RateModel::first_key_lookahead`,
0 = backend's, `rate.first_key_lookahead_off=1` forces off): H.264 0.3,
AV1 0.3, HEVC 0.5, VP9 0.3, AV2 0.5 (fewer losing clips than 0.3, as for
HEVC).

J_real TRAIN (18 clips, 150 f) vs off; crowd and static byte-identical,
no guard tripped anywhere:

| Codec, cap | J_real | pan | bodycam | lowlight | texture | worst-1% Y |
|---|---:|---:|---:|---:|---:|---:|
| H.264 0.3 | -0.7% | -2.2% | -1.1% | -0.8% | -0.1% | -2.1% |
| AV1 0.3 | -0.5% | -1.9% | -0.9% | -0.8% | +0.5% | -1.2% |
| HEVC 0.3 | -0.1% | -0.4% | -0.2% | -0.7% | +0.2% | -1.3% (5/18 worse at low rate) |
| HEVC 0.5 | -0.1% | -0.6% | -0.1% | -0.2% | 0.0% | -0.5% (0/18 worse) |
| VP9 0.3 | -0.2% | -0.9% | -0.5% | -0.9% | +0.3% | -1.2% (2/18 worse) |
| AV2 0.3 | -0.1% | -0.7% | -0.2% | -0.8% | +0.5% | -1.1% (5/18 worse at low rate; VMAF v1 +3% on the capped pans) |
| AV2 0.5 | -0.2% | -0.6% | -0.2% | -0.2% | 0.0% | -0.6% (0/18 worse) |

The first-key pulse drops ~3.7 dB on every clip it fires on (H.264/AV1).
H.264 vs x264-veryfast on VAL bodycam+pan (airport, handheld_mot17_10,
pan_bdd_00cef86b, pan_jaad_0101), J full: off +0.8% (bodycam +3.2%, pan
-1.6%) -> on -3.2% (bodycam -1.0%, pan -5.3%); bodycam worst-1% Y +7.4% ->
+5.4%; first-key pulse vs x264 on pan +5.25 -> +1.57 dB. Long GOP
(long_pan_bdd_00c12bd0, 1206 f, one key, 300/600 kbps, all three codecs):
per-third VMAF within 0.3 of off, per-third rate identical; VP9 and AV2
(0.5) within 0.4.

Cost: one extra source analysis once per stream (callgrind, H.264 720p
2-frame encode: +6.4 M instructions, ~10% of one P frame) and one frame of
start-up latency in the caller. Limits: clips whose frame 1 repeats frame 0
(bodycam_bc1, bodycam_antare_0815: frame-rate-converted sources) read as
still and keep the boost. Product paths: the C API has
`nc_encoder_wants_look_ahead` / `nc_encoder_look_ahead` (the example and
`capi_check.sh` use them, byte-identical with the CLI); the WASM
`BrowserEncoder` has `wants_look_ahead` / `look_ahead(rgba)`, and the demo
worker holds frame 0 and returns it with frame 1 (`previous`), checked by
`web/tests/browser-product-smoke.py`.

Landed: f5f97b2e (mechanism, H.264/AV1/HEVC), f1063f0c (C API, WASM,
demo), aa548993 (VP9), b00557f8 (AV2).

**VP9 first key vs HEVC (checked, no change).** The VP9 agent saw VP9's
first key ~30% above HEVC's on crowd/lowlight (single key, 300 kb/s). The
lookahead does not fire there (still camera). crowd_pp22_027 frame 0:
HEVC 15.9 kB (QP 35, buffer 0.68), VP9 21.2 kB (qindex 147, 0.96), AV1
20.9 kB (147, 0.95). The key budget is codec-independent; VP9 and AV1 land
on it and HEVC's bootstrap undershoots it, so VP9's key is not oversized.
Shrinking crowd keys lost before (blanket cap +2..+11%, VP9 bootstrap 0.04
+4%); the VP9-vs-HEVC crowd gap is more likely in the inter frames.

### Short-clip overspend is the first key's loan (2026-11-10, rc-startup, no RC change)

Observation: 5 s at 360p15 300 kbps (target 187.5 KB) codes 206-212 KB with
all six codecs; SVT-AV1 rtc (`--buf-sz 1000 --buf-initial-sz 600`) 188-191 KB.
Per-second bytes (waterfall, 75 f, H.264; AV1/VVC alike):
77 / 31 / 33 / 33 / 33 KB against 37.5. The first key is 49.8 KB (398 kbit,
1.33 buffers: the plan was the 320 kbit physical room, the overshoot is the
first frame's model guess, accepted under `rate.recode_overflow` 1.4), and
the first-GOP boost (8 x 2.5) is a loan repaid over `rate.key_repay_seconds`
(10 s): 34 kbit/s of repayment, so after 5 s about 168 kbit (21 KB) is
still owed. That residue is the whole overspend. Steady state has no bias
(seconds 2-5 sit exactly at uniform minus the repayment) and the start QP
is not the cause. 720p30 600 kbps 150 f: crowd_mot17_09 +3.4% (H.264) /
+5.5% (AV1), static_meva_hospital +5.0/+5.3%, pan_jaad_0117 +1.3/+2.2%
(the motion lookahead already caps its key).

Remedies, AV1 real-use staged screen at k 0.1 (anchor = current default):

| candidate | 5 s spend (waterfall, 6 codecs) | screen |
|---|---|---|
| receiver preload 0.6 (SVT's 600/1000): buckets start 0.4 full, first key <= 0.6 buffers | +4.6..+5.4% | proxy-4 J_real +4.9%, static +10.9%: WORSE |
| `rate.key_repay_seconds` 3 | -0.7..+0.4% | proxy-6 J_real +2.2%, static +5.8%, worst-1% +4.6%: WORSE |
| `rate.key_repay_seconds` 5 | -1.0..0% | proxy-6 J_real +1.2%, 6/6 clips worse: stopped |
| preload 0.6 + repay 3 | -0.7..+0.4% | not screened (both parts lose) |
| keys re-code at 1.0 buffer (`recode_overflow` 1.0, inter 1.4) | unchanged +10..+13% | stopped: the key shrinks to 262 kbit but the P frames refill the strict bucket to the same 1.33 peak |

Every way of spending less in the first seconds costs achieved-rate BD,
monotonically in how fast the loan is repaid: the first key's bits keep
paying for the whole window (the 2.5x first-key boost was adopted for
that). The preload code is kept as
`work/ratecontrol/rc-startup/initial-buffer-preload-wip.patch`. Long GOP
(static chirla, 1800 f, H.264 600 kbps, single key): repay 3 s gives the
same rate (+0.0 vs +0.3%), PSNR-Y -0.34 dB over the first 10 s, -0.03 dB
after.

Not fixed and open: the strict (target-drained) 1 s bucket peaks at 1.33
buffers in the first second at 360p15 300 kbps (`nceval` overrun frames:
anchor 9 on proxy-4/6, 0 with repay 3, 2 with repay 5). The physical
constraint the controller enforces is the peak-drained bucket (2x target)
plus the 1.4 re-code tolerance, not the strict 1 s buffer. Holding that
strictly means budgeting inter frames against the strict bucket after a
key, which is the same trade as faster repayment. The decision needed is
whether short-window spend (the browser demo) outranks achieved-rate BD;
with this data the default stays.

The CLI and C API default buffer was 500 ms (no recorded reason) while the
browser, README and harness use 1000 ms; now 1000 ms. AV2 at 600 kbps on
`crowd_mot20_02` (150 f): 17 inter re-codes at 500 ms, 0 at 1000 ms;
repay 3 s also removes all 17 at 500 ms (the post-key P frames plan
smaller), but it is the rejected trade above.

### Quality ceiling: targets are ceilings (2026-11-08)

Policy (Mark): the CBR target is a ceiling; bits that stop buying quality are
not spent. Implemented:
- `refinement_gain.rs`: luma MSE of each inter frame (8x8 `dsp.variance`, only
  when on) and a 32-frame regression of PSNR on QP units; the QP cadence gives
  the spread. Below `rate.min_refinement_gain` dB per finer QP (default 0.1),
  `RateController::hold_exhausted_refinement` stops the level getting finer and
  climbs 1 QP every 8 frames; the hold ends when the gain returns.
- Capped frames' underspend is banked only to the correction's full response
  (one buffer); no catch-up burst.
- `quality_cap.rs`: `rate.max_quality_qp` (absolute floor, default off). The temporal-noise
  diagnostic (`residual_sigma`, a `--rate-log` column) is removed 2026-12-04 (source-history removal step 2, `docs/handoff/source-history-removal.md`).
- `nceval.cbr`: only overshoot counts (`over`, `maxover`).
Results (CBR 240 f single key, PSNR-YUV/VMAF BD, g=0.1): static set H.264
−5.3/−2.8%, HEVC −16.1/−11.9%, AV1 −11.1/−7.1%; TRAIN proxy-6 neutral.
VAL (11 clips, full gate): H.264 −10.1/−8.4%, HEVC −9.5/−9.2%, AV1 −5.6/−6.6%
(homes390 −31..−42%, london_bus −21..−27%, no clip worse). **Long-GOP check
failed, default reverted to 0:** long_static_chirla_s024c2 (1800 f, single key)
at 150 kbps codes 20-23 kbps at VMAF 66-71 against 92 off (all codecs);
homes390 300 f H.264 400 kbps: 55 kbps, VMAF 87 -> 81. Inter frames that
inherit the key read as a flat in-stream slope at any QP, so the unbounded
climb runs to the maximum QP; the per-frame slope also sits near 0.1 dB/QP on
homes390, so engagement is borderline. Next: bound the climb (key + N QP,
patch `quality-cap-smooth-guards.patch` has it with a motion-onset release)
and judge on long-GOP VMAF trends before re-enabling.
Guarded variant (patch `quality-cap-guarded-wip.patch`: gradual floor, climb
bound key + 12 QP, motion-onset release against a decaying hint peak, PSNR
may drop at most 0.3 dB below its level when capping began): chirla 1800 f
never engages (identical to off), but homes390 300 f still fails the absolute
check (H.264 150 kbps VMAF 81.9 -> 74.8, AV1 400 kbps 87.7 -> 83.0). Diagnosis:
the per-frame slope is the wrong measure on static content. There, quality
accumulates over frames (off: homes390 PSNR 32.3 -> 33.2 -> 33.6 by thirds),
so a bit's value lies in later frames, which an in-frame PSNR-vs-QP slope
cannot see; the cap stops that build-up while the in-frame slope reads flat.
A usable measure would need the temporal quality trend at the current spend.
Trend variant (patch `quality-cap-trend-wip.patch`: plateau when the last 16
inter frames gain < 0.05 dB PSNR over the 16 before, plus the guards above)
also fails: homes390 H.264 150 kbps last thirds VMAF 82.6/85.1 -> 79.7/79.2 at
64 instead of 149 kbps (HEVC/AV1 -1.1..-1.3 in one third), chirla never
engages. **Parked (coordinator, 2026-11-08).** Conclusion: at our target
rates the bits still buy slow, real refinement on static content (homes390
keeps gaining ~0.06 dB per 16 frames, below what a 16-vs-16 test resolves),
so a bit-saving cap costs quality there; the "noise-coding" waste only
appears at much higher rates, where `rate.max_quality_qp` is the simple cap.

### Quality floors on a noisy still camera (2026-11-14)

Full study: docs/analysis/static-noise-2026-11-14.md.

- `rate.noise_floor_scale` (k, off) set a noise-relative floor: finest step = k × the running
  zero-vector sigma. Removed 2026-12-04 (source-history removal step 2, `docs/handoff/source-history-removal.md`): with `rate.noise_floor_max_qp{,_starved}`, the
  sigma and the rate log's `residual_sigma` column.
- `rate.quality_floor_cadence` (off) lets cadence base frames go below a floor by their offset.
- `decision.noise_skip` (off, `noise_skip.rs`) is the per-block skip that makes a floor efficient.

**`rate.max_quality_qp` is one codec-independent step.** Its unit is the H.264 QP of the pixel step. It can
be set from the CLI (`--param`), the C API (`NcParam` in `nc_encoder_create`) and the WASM page (overrides
text). Equivalents, from the AC quantizer tables:

| H.264 / HEVC / VVC QP | step (samples) | AV1 / VP9 qindex |
|---:|---:|---:|
| 10 | 2.0 | 9 |
| 14 | 3.2 | 19 |
| 18 | 5.0 | 33 |
| 20 | 6.3 | 44 |
| 22 | 7.9 | 57 |

Census of the day's L1 draw (588 streams):
- QP 10 is never reached (42/42 sampled points byte-identical with it on).
- QP 14 binds on one static long-window H.264 point.

**Open, AV2 step mapping (suspected bug, not fixed).**
- `quality_cap.rs` `pixel_step_per_unit` gives AV2 1 sample per rate-control unit; AV1 and VP9 get 1/8.
- nc-av2's `rate_control_quantizer_step` is `quantizer_step_q3 / 8` (AVM Q3 steps; qindex 1 = 40/8 = 5
  units).
- Evidence that this is off by about 8x:
  - In the census, AV2's finest frames read about 18 QP-equivalent coarser than every other codec's
    (33.5 against 16-18). 18 QP is a factor of 8.
  - One fixed-QP key of the same noisy still: AV2 qindex 49 (5 × 4 = 20 units, which the mapping calls a
    20-sample step) codes at 63.5 dB PSNR-Y. AV1 qindex 16 (a 2.5-sample step) codes at 56.2 dB.
- If confirmed, `rate.max_quality_qp` (and `rate.noise_floor_scale`) sit about 18 QP too coarse in AV2.
  No preset sets either, so no shipped stream is affected.

### Flicker: what is free and what it costs (2026-11-09, for Mark's decision)

Landed: `rate.level_step_scale` 0.5 (413ab20; J_real -0.0..-0.3%, flicker
-0.03..-0.05 dB, bodycam worst-1% -26..-31%), AV2 `cadence_scale` 0.7
(d0e3304; its board row now passes the flicker guard at J_real -6.9% vs our
AV1), H.264 fixed-QP key offset 6 (da0fef0). Lowlight flicker is cadence
plus per-frame RC jitter, not skip toggling (AV1 lowlight_pp22_004 cadence
on/off/off+step 2: 0.19 / 0.12 / 0.06 dB).

Beyond that, flicker costs J_real. CBR flicker set (lowlight_pp22_004,
lowlight_city_night, lowlight_bdd_00c497ae, bodycam_antare_0815,
crowd_mot20_02, pan_jaad_0117; AV2 with 3 pans), 150 f, vs the current
default, best shape per codec:

| Codec | Best cheap shape | dFlicker | J_real | J per -0.05 dB |
|---|---|---:|---:|---:|
| H.264 | cadence leaf penalty 0 | -0.04 dB | +1.0% | ~1.2% |
| HEVC | cadence leaf penalty 0 | -0.04 dB | +0.8% | ~1.0% |
| AV1 | cadence leaf penalty 0 | -0.06 dB | +1.0% | ~0.8% |
| AV2 | cadence scale 0.7 (landed) | -0.08 dB | +1.8% | ~1.1% |

Steeper shapes cost more per dB (AV1 base 2 / leaf 0: -0.11 dB at +2.8%;
base 0.84 / leaf 0.84: -0.07..-0.11 dB at +3.2..+3.4%, guards fail). The
board's remaining guards (H.264 vs openh264 +0.19 dB, AV1 lowlight vs SVT
+0.14..0.16, HEVC vs x265) would need roughly 0.15 dB more, i.e. ~3-5%
J_real with the temporal cadence alone. Tried and parked: spatial cadence
(rotating tiles; fixed QP -0.2 dB at +2.4..3.8%, CBR +7.6..9.2%), first-key
size changes (matching, cap 0.2/0.3: pan -12..-15%, crowd +2..+11%, need
motion information before frame 0). A 30-frame realuse study understated
cadence changes ~10x (PROCEDURES "Horizon-dependent parameters").
Decision-level stickiness (a lambda-bits credit for keeping the co-located
block's previous vector; patch `work/ratecontrol/stickiness-wip.patch` plus
`decision_history.rs.wip`): AV1 flicker set, 2 bits: dFlicker 0.00 dB at
J_real +0.5%; 6 bits: 0.00 dB at +6.6%. Our flicker is not vector toggling,
so a vector-level mechanism has nothing to remove; it is the frame QP
pattern (cadence) and per-frame RC jitter (`level_step_scale`).

### Content-adaptive periodic key boost (rejected, 2026-11-08)

A periodic key's boost scaled by (intra/inter cost ratio / 10)^0.5, the ratio
predicted by the key and inter rate models (measured H.264 GOP 60: static and
lowlight 11-140, crowd/pan/bodycam 1-9), bounded to x0.25..x4. CBR GOP 60,
240 f, PSNR/VMAF BD vs fixed boost: static set H.264 -0.8/-1.0%, HEVC
+0.35/+1.38% (chirla_s000c3 +3.4/+10.5%), AV1 -0.3/-0.4%; TRAIN staged
proxy-6 H.264 +0.1/0.0%, HEVC +1.1/+1.1%, AV1 +0.7/+0.5%. No gain: the
static-scaled key-level floor (`rate.key_level_offset`) already sizes later
keys on static content. Patch `work/ratecontrol/content-key-boost-v2.patch`.
Rejected on the way: inter frames >= key + K (K=6: homes390 −61% but cam22
+2.5/+8.8% H.264); a step floor k·sigma (the analyzer's sensor sigma is ~0 on
homes390; a still-block sigma needs k≈30-50, i.e. 25 sigma, and caps
pp22_004, whose VMAF still climbs 70 -> 86 with bits). Smooth release (floor
descending 1 QP/8 frames) climbs homes390 to QP 51: needs instant release on
motion onset, a climb bound and a per-frame VMAF trend before it can be
considered (patch `work/ratecontrol/quality-cap-smooth-wip.patch`).

### L3 vs flat CBR on static content (diagnosis, static_cam22 AV1 240 f single key)

PSNR-Y BD, negative means L3 is better:
- Fixed QP: L3 −7.7% vs plain flat. Flat with the CBR cadence
  (`rate.cadence_fixed_qp=1`) gains −4.8% by itself, so the structure's own
  gain is −3.9%.
- CBR (1 s buffer): L3 +0.8% (`layers.adaptive=0`) / −0.6% (adaptive).
- CBR (4 s buffer): L3 +0.5%; steady state (frames 120+) −1.1%.

Flat CBR already runs the 4-frame pseudo-layer cadence, so most of what
layering buys at fixed QP (the QP ladder) is in flat CBR too. That is why
"L3 loses to flat CBR" while L3 wins against flat fixed QP, whose default has no
cadence. The per-layer split is sane: T0 q191 / T1 221 / T2 230 at 450 kbps,
T0 holds 66% of the inter bits (fixed QP: 69%), and positions 1 and 3 get the
same q, so there is no phase modulation from the fullness correction. It is
not buffer-bound either (the 4 s buffer gives the same tie). The remaining ~3%
structure gain that fixed QP shows has not appeared under CBR; no cause
identified yet. Note for per-layer diagnostics: with `layers.adaptive=1` the
T0 phase moves after flat mini-GOPs, so `index % 4` is not the layer.

### First key and static refinement (screen, vs keycad)

The first key lands on its budget (chirla H.264 81 kbit against 78), so a
recode would not trigger; the problem is its share. On static content the
following P frames cost about 40 bytes each.
- `first_key_boost_scale` 1.75: static −5/−7%, lowlight −5/−11% (H.264/AV1),
  lowlight worst-1% −35%, motion clips +0.2…+2.5%. At 2.5 the motion clips
  lose +2…+3%. Not adopted, because of the motion trade-off.
- Skip heuristics off globally (AV1 skip bias/shave/chroma skip; H.264
  static skip): static −3%/0%, lowlight +1%/0%. The shortcuts are not why
  static areas stay poor; the RD/zero-residual choice at frame QP is.
- Targeted static refinement v1 (engine coded-quality map, recon == reference
  means inherited, `BlockDecision::refine`; H.264 honoured it by dropping
  zero tests and coefficient elimination; frame QP): fires on about 10% of
  cells per frame but is neutral (GOP 300 −0.1%, single key +0.2%; motion 0)
  and slightly worse on long chirla. At frame QP the refinement buys little
  while its bits raise every other block's QP. It needs a per-block QP finer
  than the frame (H.264 `mb_qp_delta`, HEVC `cu_qp_delta`, AV1 `delta_q`,
  none written today) to be worth it. The patch is kept at
  `work/ratecontrol/static-refinement-v1.patch`; it was not landed.

### Throughput note

A gated point took about 11 min under machine-wide disk saturation: about
1.6 GB is written per 150-frame point (recon, two decoder YUVs, a 933 MB
VMAF display copy). The eval-throughput agent is moving the pipeline to
streaming. Until then, run gated arms only for final candidates, at 2
workers.

### Controller structure added

- `select(is_key, index, hint, LayerPosition)`: the hierarchical-P interface
  (`layer.rs`); flat only for now.
- One rate model per cadence role (base/middle/leaf) plus the key model. The
  inter *level* quantizer is solved so that the cycle-average predicted bits
  meet the budget; frame QPs are level + role offset (step-ratio units, all
  codecs). Smoothing (`max_step`) limits the level, not the offsets. Real
  temporal layers should map onto the same slots.
- Registered params (`rate.*`, all default off, which is byte-identical):
  `cadence_period/base_boost/leaf_penalty/static_scaling`,
  `first_key_boost_scale`, `key_level_offset`, `key_level_static_scaling`.
  Fixed QP applies the cadence offsets too; the key params act only under
  rate control.

### Screen results (PSNR-YUV BD vs base CBR; negative is better)

| Candidate | H.264 | HEVC | AV1 | Notes |
|---|---:|---:|---:|---|
| cadence 4/3/1, CQP (fixed QP) | −5.7% | −6.8% | −3.1% | flicker 0.1 → 0.6 dB |
| cadence 4/3/1, CBR | −3.8% | −8.4% | −6.0% | worst-1% worse on pan/handheld |
| cadence 4/3/1 static-scaled, CBR | −4.3% | −5.1% | – | worst-1% −2.5/−1.9%; motion ≈ 0 |
| key boost 8 → 20 (GOP 300) | −3.2% | – | −6.4% | motion clips +2–3% |
| key_level_offset 3, GOP 60 | −5.9% | −4.3% | −7.1% | motion ≈ 0 |
| key_level_offset 6, GOP 60 | −6.3% | – | −9.4% | pan/handheld +1.3% |
| max-qp-step 2 | +1.8% | – | – | flicker down |
| model scene reset off | +0.3% | – | – | neutral |
| key6 static-scaled, GOP 60 | −6.1% | – | −7.6% | motion ≈ 0 |
| key6s + cadence scaled, GOP 60 | −7.4% | −6.0% | −8.6% | the frozen candidate |
| key6s + cadence scaled, GOP 300 | −4.2% | −5.1% | −4.8% | |
| key6s + cadence scaled, long GOP 1200 f | −3.6% | −8.9% | −3.9% | 3 long TRAIN clips |
| + startup refresh, GOP 300 | −4.2% | – | −6.0% | rejected (mixed) |

## Re-code on buffer overflow (2026-11-09, rc-vp9av2 agent): default 1.4

Static refinement bursts (a base frame far finer than its predecessors,
30-100x its prediction) caused most strict-CBR overruns; no engine-only
pricing caught them (per-role step limit, buffer ceiling, learned per-role
curves: patches in `work/ratecontrol/vp9av2/`). The actual size decides now.

- **Recode contract** (`CodecBackend::RECODE`, d458cd7): `begin_frame`
  derives the frame from its plan and committed state, `end_frame` commits
  nothing, `commit_frame` commits what later frames read. All five backends
  honour it (H.264 b0241e1, HEVC 51d4f07, AV1 3656bfc, AV2 d402cef, VP9
  754d639). Each has a `debug.recode_identity` test (every frame coded first
  at the other end of the quantizer range, then for real: identical bytes
  and recon) and an overflow-recode decode test. Gap: a stale AV1 CDEF
  working copy is not detected (it only forces a re-search with the same
  choices on the test content); it is restored from the committed copy by
  construction. Random-decision mode never re-codes.
- **`rate.recode_overflow`** = buffer-fullness ceiling as a multiple of the
  capacity, replayed exactly as `nceval`'s strict check (unclipped bucket,
  checked before its drain). A frame past it is re-coded: first assuming a
  steep slope (exponent 3, aiming at 90% of the room), a second time (rare)
  with the slope measured between the codings. The discarded coding feeds
  the model (without it london_bus 150 kbps re-coded 56 of 150 frames;
  with it 5). The frame budget also stays within the room.
- **Default 1.4 (c31494c)**, under the J_real compliance limit (1.5).
  Ceiling 1 (no overrun at all) cost static_cam22 +3.5% J_real.
  - J_real VAL, H.264, 11 clips: +0.2% (full +0.1%, low +0.2%), no guard;
    non-compliant points 2 -> 0, overrun frames 184 -> 99. Only
    static_london_bus changes (J +1.7/+3.2%, worst-1% -1.1/-1.6%, first-key
    pulse -0.33 dB); the other clips, TRAIN proxy-4 and the VAL proxy are
    byte-identical (no re-code, no CPU).
  - Fire rate: 0-2 re-codes per 150 frames at 1.4 (static content only);
    CPU about the fire fraction (one extra frame encode per re-code).
  - Long GOP (single key, 300 f, H.264/AV1, 150/300 kbps): homes390
    byte-identical. london_bus max fullness 2.83 -> 1.36 (H.264 150),
    2.13 -> 1.40 (H.264 300), 3.03 -> 1.29 (AV1 150), 1.50 -> 1.36 (AV1 300);
    overrun frames 186 -> 101 (H.264), 197 -> 82 (AV1); rates within
    ±1 kbps. Per-third VMAF at 300 kbps within 0.2; at 150 kbps H.264
    -1.5/-1.4/-0.4, AV1 -2.0/-1.7/-1.0 (PSNR -0.6..-1.0 dB in the first two
    thirds), the gap shrinking over the stream (no drift). Achieved-rate BD
    on london_bus 300 f: H.264 +6.9/+5.4%, AV1 +11.6/+10.9% (PSNR/VMAF).
  - **Accepted (coordinator, 2026-11-09):** the london_bus cost is the price
    of compliance. The old output peaked at about 3x the 1 s buffer, which
    no strict receiver can play, so its quality was not a legitimate
    reference; the absolute long-GOP guideline is waived for it.
  - Confirmation, J_real VAL (11 clips, 1.4 vs off; only london_bus
    changes in every codec, no guard trips anywhere):
    | Codec | J_real | non-compliant points | overrun frames | london_bus J full/low |
    |---|---:|---:|---:|---:|
    | H.264 | +0.2% | 2 -> 0 | 184 -> 99 | +1.7/+3.2% |
    | HEVC | +0.2% | 2 -> 0 | 126 -> 49 | +2.4/+3.3% |
    | AV1 | +0.4% | 2 -> 0 | 171 -> 73 | +3.8/+6.8% |
    | VP9 | +0.4% | 2 -> 0 | 203 -> 139 | +5.5/+6.3% |
    | AV2 | +0.0% | 3 -> 0 | 258 -> 98 | -0.5/-0.9% (worst-1% -8.9/-10.6%) |
    AV1/VP9 sit 0.1% over the +0.3% rule; kept at 1.4 (coordinator: under
    the rung-pairing rule the off arm's overshooting london_bus rungs drop
    out and count as compliance wins). No per-backend override.
- **Key-size cap (a88b231), both off:** one mechanism, `key_bits_cap()`:
  `rate.key_cap_buffer` (key ≤ X × buffer; the rate-control agent's
  first-key term) and `rate.key_cap_gop` (key ≤ share of its repayment
  phase). The boost is lowered so the key budget meets the cap (loan and
  repayment follow), and the key-level floor may not exceed it. Neither
  wins: key_cap_buffer 0.3 J_real proxy-4 -2.9% but crowd +5.6% (guard),
  0.2 -2.2% / crowd +9.2% (pan -12..-14%); key_cap_gop 0.3 at GOP 60 H.264
  +1.8/+1.4%, VP9 +2.5/+1.5% (lowlight +6..+11%). The static short-GOP
  key overshoot it targeted is mostly gone since recode 1.4 (chirla GOP 60
  H.264 keys ~85 kbit vs 132-150 before). A per-class cap (pan wins, crowd
  loses) needs motion knowledge: parked until the lookahead decision.

- **static_london_bus "+10%" is a short-window transient, not overspend**
  (2026-11-09). Loan-adjusted rate error of one encode at growing window
  lengths (single key, 1 s buffer): AV1 300 kbps +13.5/+8.0/+1.8/+1.4/+0.2%
  at 100/150/200/250/300 f; AV1 600 +12.5/+10.3/+2.2/+1.2/+0.7%; H.264 300
  +18.7/+10.8/+3.3/+0.4/-0.4%; H.264 600 +15.6/+15.6/+4.9/+1.1/+0.6%.
  Static refinement arrives in bursts of 0.5-1 s of bits (H.264 600 kbps:
  median inter frame 0.09x its budget, single frames 13-18x), funded by
  debt inside the buffer and repaid later, so a 150-frame average depends
  on which burst ends the window. A 1 s buffer may hold up to buffer/window
  (20% of 5 s) above target; the strict buffer check is the compliance test.
  Engine fixes tried, none adopted (patch
  `work/ratecontrol/vp9av2/static-overspend-bias-credit-debtgain-wip.patch`):
  prediction-bias correction (AV1 600 +10.3 -> +1.5%, H.264 still +8..+12%),
  credit limit (no effect), asymmetric debt gain (chaotic: H.264 300 +3.1%
  at gain 2, +19% at 4), both (AV1 +0.8/+4.1%, H.264 +4.8/+6.4%), tighter
  recode ceiling 1.2/1.0 (+6..+8% at 600/1200 with no re-code firing).
  Holding <= +3% over 150 f would cap each burst near 0.15 s and give up the
  refinement. Decision (coordinator): the paired-rung criterion moves to a
  buffer-aware form (methodology agent); no RC change.

- **Inter-only ceiling `rate.recode_overflow_inter` (2026-11-10, AV2
  quality agent):** 0 = the `rate.recode_overflow` ceiling; set, inter
  frames re-code past it while keys keep the main ceiling, and an inter
  frame may always take its drain (so a key above the inter ceiling does
  not starve the frames after it). AV2 default 1.1: VAL overrun frames
  66 -> 12 at J_real +0.4% (`static_london_bus`); details in
  `docs/handoff/av2.md` "Buffer overruns". Other codecs unchanged; AV1 at
  1.1 is the obvious next screen if its 40 board overrun frames matter.

### State for the next agent (rc-vp9av2, 2026-11-09)

- VP9 and AV2 meet H.264/HEVC/AV1 rate accuracy; their calibration lives
  in each backend's `CodecBackend::rate_model` (`RateModel`).
- Re-code on overflow is on by default (1.4) for all five codecs; every
  backend honours the recode contract with identity tests.
- Parked: AV2 max step 13 (no gain before recode; re-check if AV2 rows
  show QP pumping), per-class key cap (lookahead), role-refine limit and
  learned per-role curves (patches in `work/ratecontrol/vp9av2/`).
- Resume when the official VP9/AV2 J_real rows show RC-side weaknesses.

## VP9/AV2 calibration and static-burst overshoot (2026-11-08, rc-vp9av2 agent)

- **Per-codec rate model (e86fac6):** `CodecBackend::rate_model()` returns a
  `RateModel` (quantizer range, default inter step limit, bootstrap bits/pixel):
  `RateModel::QP` (H.264/HEVC default), `RateModel::AC_LOOKUP_QINDEX` (AV1, VP9),
  `nc-av2` `RATE_MODEL` (bootstrap 0.016). No codec matches remain in
  `rate_control.rs`. Byte-identical.
- **HEAD rate behaviour** (rate-only probe, 150-1500 kbps, 720p + 360p, GOP 30 and
  single key, 150 f; scratch `probe.py`): VP9 tracks AV1 frame for frame (same AC
  table): GOP 30 within ±1%, single key loan-adjusted ±0.6%. AV2 is similar. The only
  unreachable points are 720p crowd/pan at 150 kbps (max q; AV1 and HEVC too). The old
  VP9 2 Mb/s floor is gone.
- **AV2 max step 13** (AV2's step doubles every 24 qindex, so 20 qindex is 0.83 octave
  per frame vs AV1's 0.5): no gain. Motion is identical; static has lower QP spread but
  mixed rate error (hospital 150 kbps GOP 30 +3.3 -> +9.4%). Not landed.
- **Static overshoot diagnosis** (`static_chirla_s000c3_360p`, every codec +10-22%
  raw): the hint is not the cause (it is flat, about 13k). The per-frame step limit
  lets the level fall a whole step every frame, so a period-4 base frame lands up to 4
  steps finer than the previous base frame (VP9 q177 -> 92, 74 B -> 12 KB). Static
  bits grow far faster than step^-1.1 below the observed step.
- **Tried, not landed** (patch `work/ratecontrol/vp9av2/role-limit-buffer-ceiling-keycap-wip.patch`):
  - per-role refinement limit (`rate.role_refine_limit`, a frame at most N steps finer
    than the previous frame of its role). At N=1, strict-CBR overruns fall a lot
    (VP9 89 -> 6, HEVC 82 -> 9, AV1 73 -> 6, H.264 251 -> 61) and flicker falls 10-20%,
    but achieved-rate BD worsens (VP9 +1.7/+0.8%, AV2 +6.4/+6.1%, chirla 360p H.264
    +21/+12%, AV1 +12/+10%). N=2/3: H.264 chirla still +5..8% PSNR and overruns barely
    move. The bursts buy real refinement.
  - buffer ceiling (`rate.buffer_ceiling`: coarsen a frame whose pessimistic price,
    a decaying peak of its role's model, would overflow the target-drained bucket).
    The role models from near-skipped frames underprice the bursts by 2-10x, so 1-3
    overruns remain. Pricing finer-than-key frames by the key model clamps every frame
    at the key step and collapses rate (-40..-70%).
  - key-floor GOP-share cap (`rate.key_floor_gop_share`): a real bug. With a 1 s GOP
    the key-level floor (`key_level_offset`) is bounded only by the physical buffer,
    and static keys take 141-150 kbit of a 150 kbit GOP (all codecs +13..+26% at GOP
    30/60). A 0.25-0.5 share cap removes the key part, but the burst overshoot remains
    (+3..+17%). Screen it together with whatever fixes the bursts.
- **Next:** a burst fix that keeps refinement, e.g. re-code a frame once at a
  coarser q when its actual size overflows the strict bucket (one extra encode only on
  overflow), or a static-aware rate exponent learned from the role's own (q, bits)
  pairs.

## Original controller — 2026-11-07

## Implementation

`nc-encoder::RateControlConfig::new(target_bps)` enables the shared controller
through `Encoder::set_rate_control`. Reconfiguration preserves references and
learned models. `disable_rate_control` restores the original fixed-QP policy;
`request_keyframe` refreshes the next frame without resetting controller history.

The controller reuses current-frame analysis, with separate key/inter bit models,
actual packet feedback and a GOP-amortized key budget. Inter-to-inter QP smoothing
avoids spending extra bits on the P frames surrounding a keyframe. Keyframes use
their own budget directly. Native H.264/HEVC QP and AV1 AC-step tables drive the
rate model. All three backends honor the actual frame quantizer under rate control;
fixed-QP-only keyframe boosts are suppressed while RC owns the key budget.

Signed long-term bitrate debt and physical peak-drained buffer occupancy are
separate. Unused average-rate credit cannot enlarge physical buffer headroom.
Configuration covers target/peak rates, buffer duration, QP limits, P-frame QP step,
key budget and model/bootstrap constants. Model-exponent changes invalidate models
whose units changed. Packet totals, buffer/peak overruns and maximum-QP saturation
are observable through `RateControlStats`.

There is no lookahead, filler, frame dropping or re-encoding. Peak/buffer limits
are best-effort prediction constraints; a scene change or saturated QP can exceed
them and is counted. This does not implement transport pacing, row-level correction,
AQ, cyclic refresh or strict HRD signalling. Simple content can undershoot target.

## Interfaces

Native CLI accepts `--bitrate` and `--peak-bitrate` in kbps, `--buffer-ms`,
`--min-qp`, `--max-qp`, `--max-qp-step`, and `--rate-log` CSV. Without `--bitrate`,
fixed-QP behavior is unchanged. `--qp` is optional as a startup seed in bitrate
mode. See `crates/nc-cli/README.md` for complete examples.

Browser panels default to target500/peak1000 kbps and a1000ms buffer. Changing
rate/mode/buffer preserves workers, references and saved packets, but clears the
rolling measurement history. Other encoding settings restart the pipelines.
A shared button requests next-frame keys. QP and buffer occupancy/overruns are
shown beside the measured packet bitrate. Fixed quantizer remains selectable.

## Validation and evidence

- Independent fixed-QP before/after regression: three codecs, default/fast,
  aligned/cropped input, key/P/repeated-key chains; identical packets and
  reconstruction. `overnight/cqp-rc-regression/result.json`.
- Controller tests cover target-sensitive startup, current-frame complexity,
  packet budgets and scene spikes, physical buffer bounds, live changes,
  separate key/inter smoothing and unattainable-target reporting.
- AV1 frame-header tests verify actual coded QPs100/140/80 for key/P/forced-key
  configurations and restoration of fixed-QP key scaling when RC is disabled.
- The browser180-frame test changes500→250 kbps halfway, with repeated keys and
  an extra requested key at125. Expected overall375 kbps; actual H.264371.73,
  HEVC371.26, AV1372.58. All540 decoded frames match both standard decoders
  exactly. Peak buffer fractions remain below0.484 in this1000ms test.
- Native90-frame body/crowd tests at200 kbps/500ms/peak400 produce195.0–196.6 kbps,
  with last-two-second rates196.2–200.7 and no buffer overruns on those two sources.
  The completed18-case screen adds lowlight, pan, static and scene changes:
  actual rates195.02–197.50 kbps. All1620 decoded frames match encoder
  reconstruction and both reference decoders. Two AV1 cases (static and the
  scene-change sequence beginning with that static source) each report one startup
  overrun:3,637.33 bits beyond the100,000-bit peak-drained buffer. This remains an explicit
  limitation, not a strict-buffer pass.
- Browser UI checks pass: equal default targets, live target change without
  restart, requested keys, fixed/bitrate-mode switching, shutdown and mobile layout.

Browser evidence: `~/nanocodec-data/work/browser-demo/rate-control-v2/`,
`rate-ui.log`, `rate-workspace-tests-v2.log`, `rate-lint.log`.
Native evidence: `~/nanocodec-data/work/overnight/cdef-agent/realtime-ratecontrol/`.
Keep native and browser preprocessing/measurement identities separate.

## Bugs caught during integration

Variable-QP natural streams exposed an existing HEVC subset-decoder TU identifier
collision: skipped regions defaulted toTU0, aliasing the first coded TU and
suppressing boundary filtering. Uncoded regions now use a non-colliding sentinel.
A deterministic64x64 two-frame fixture differs by69 pixels before the fix and
matches encoder reconstruction/FFmpeg/HM afterward. The original failing90/180-frame
streams also match exactly after the fix, without re-encoding them.

The first controller revision limited QP movement across key/P transitions. This
forced unnecessary fine-quantizer P frames around keys, then excessive recovery.
Smoothing only the P-frame sequence removes that pumping. Startup key complexity
was corrected from4 to8 using the native multi-codec evidence; buffer limits were
not relaxed. The old browser regression artifacts remain in `rate-control/`;
the validated revision is `rate-control-v2/`.

## Reboot recovery

The machine was rebooted at19:10 after a hard hang. Previous-boot kernel evidence
shows NVIDIA mapping allocation errors at19:07:38, GPU MMU timeouts and a GPU-locked
watchdog report at19:10:08. The initiating process is not established; browser
validation ran nearby in time. Saved workspace tests, UI checks and all18 native
round2 certificates survived. Automated browser scripts now disable GPU and GPU
compositing, but no browser tests were restarted during recovery. Only the local
static server was restarted at the user's request. Evidence:
`work/browser-demo/reboot-2026-11-07/`. Do not restart old handles/PIDs after reboot.

### Saved-packet buffer audit

`round2/physical-buffer-audit.json` independently replays every saved CSV packet
against the configured400kbps peak drain and100,000-bit capacity. All18 cases
match every reported occupancy and overrun counter. The two AV1 events are the
same first source frame, at qindex163, with a16,288-byte packet. Their physical
excess is3,637.33 bits (3.64% of capacity), not16,970.67 bits. The original
`maximum_interval_excess_bits` report used the200kbps average-target drain;
that is a separate average-rate envelope and must not be described as peak-buffer
overflow. No streams or metrics were recomputed for this audit.

## Planned keyframe allocation correction (2026-11-07)

Integrated5a9e445/2708858 correct the expected periodic-key burst being treated
as excess rate debt. A scheduled key allocation is amortized across the GOP;
extra forced keys receive no free allocation. Real signed target debt is retained
when buffers shrink, and physical peak/VBV occupancy remains separate. Eleven
unit tests include periodic/forced keys, live target changes, period1, mid-GOP
enable, and a900frame buffer1ms/keyboost64 stress case.

R3 validation: all18cases pass standard+own/recon gates; actual198.01–200.47kbps
at200target. AV1five natural V1 mean+.542points, including lowlight-.403; actual
bitrate is closer to target than R2, so this is not an equal-rate RD claim.
Post-key P Y-PSNR mean gains across6contents H264+1.349/HEVC+1.102/AV1+.972dB.
The two AV1 startup3637bit physical overflow events are unchanged from R2.

Integrated source2708858 live test (includes HEVCscale2):180frames,500→250kbps
at90,peak2x/buffer1s,forcedkey125. Overall H264/HEVC/AV1 rates374.004/373.896/
375.037kbps vs375expected; all540frames standard+own/recon exact. Parsed keys
[0,30,60,90,120,125,150]; zero physical/peak overflows. Source is the native90frame
bodycam prefix looped twice, not the original browser test's input identity.
Evidence `work/overnight/cdef-agent/realtime-ratecontrol/round3-planned-key/`
and `dynamic-r3/`. No GPU/browser automation used for these checks.

### Open: reuse-term tracking on held-out static clips (2026-11-11)

d6388d23 (copies keep their error) lost AV1 Default J_real on held-out
static clips (`broad_independent_v1`, 8 clips vs its parent: +2.8%;
`otw_natural_noise` +9%, `meva_admin` +7.5%, `meva_bus_detail` +6%).
Restoring the full measurement (every still cell every frame, copies
measured; branch `heldout-fix-reuse-full`, params `persist.reuse_period`
/ `persist.reuse_copies`) won on those clips (AV1 -2.2%, H.264 -0.9%,
HEVC +0.2%) but not on the pool: L3 +0.22% [-0.09, +0.59] AMBIGUOUS, with
the same source moving both ways (`meva_bus_detail` 720p -6%, 540p +10%;
`meva_hospital_g301` +10%), for +2..3% AV1 and ~+10% H.264 Faster
instructions. Copies leave their measured error by more than the spread
in only 0.1-0.8% of cells, so the loss is not stale errors: the refinement
dynamics (which cells get refined when, with rate control's response) are
unstable on these clips. Not landed; the next step is understanding why a
refinement burst helps one scale of a source and hurts another.

## Layered keys and starved keys (rc-layerkey, 2026-11-16)

- **Layered keys were planned against T0.** `key_step` codes a key at the finer of its budget and
  the last inter level. The layer ladder anchors that level at T0 (the flat cadence at its middle
  frames), so a layered key was planned like a T0 frame, about 6 QP finer than the mini-GOP's mean
  at L1T3. `rate.key_level_mean` (0..1, default 0) moves the key's reference that share of the way
  to the mean (`level_mean_offset`). Results and why the default stays 0:
  `docs/handoff/av1-veryfast.md` "The key pulse of fixed layers".
- **Starved keys after P overspend (coordinator's base-only candidates).** Rate log,
  AV1 Fast and the base-only candidate on `pool_external_meva_admin_720p_536p` at 194k, keys every
  300: the key's quantizer is set by `key_allowance` in both (last inter level ~93, keys at 176 /
  200). Before the key the candidate's P frames ran 54-65 kbit over the line (fullness 0.39-0.52,
  Fast about 0), and the key got 93 kbit against Fast's 158 kbit.

## Key reserve: the run-up keeps the key's room (rc-keystarve, 2026-11-16)

- **Binding term** (instrumented build, the terms of `key_allowance` at the second key): the
  peak bucket's room, from the physical occupancy. Candidate: peak room 130.5 kbit, strict room
  148.2 kbit (strict occupancy 123.4 kbit), `key_bits_cap` off, repayable 721.8 kbit. Fast: peak
  room 206.9 kbit (empty bucket), strict 262.0 kbit. The "overspend" was one inter frame four
  frames before the key: 124.7 kbit at qindex 55 against a prediction of 1.2 kbit (budget 6.8
  kbit; Fast's frame there 31 kbit at 63). Before it the candidate was 48 kbit *under* the line.
  Four peak drains (12.9 kbit each) cannot clear it, so the key was capped. Both keys are
  allowance-bound (the inter level is finer than the room allows); the key model over-predicts
  (Fast: predicted 204 kbit, coded 158; candidate 129 / 93), so the allowance cuts deeper than
  its number.
- **Why not let the key borrow:** the binding room is the physical (peak) buffer, and the
  target is a ceiling that never overshoots the buffer. So the frames before the key keep its room.
- **`rate.key_reserve`** (0..1, engine default 1 since this change; `key_reserve_room` in `rate_control.rs`): an inter
  frame `k` frames before a scheduled periodic key may take at most each bucket's room now plus
  `k` drains less the reserve (`rate.key_reserve` of the key's allowance with empty buckets),
  never less than the interval's drain. It sits in `strict_room`, so the budget, the refinement
  floor and the re-code all respect it. It acts only in the last second or so before a key (the
  `k` drains make it loose before that) and not at all without periodic keys. On meva 194k the
  burst is re-coded and the key gets its full room: key 158.2 kbit at qindex 177 (Fast 158.3 at
  176), key PSNR-Y 29.54 -> 32.12 dB (Fast 32.15), whole-clip mean PSNR-Y 38.32 -> 38.88 (Fast
  38.85), K+30..90 34.90 -> 37.24. 0.5 codes the same stream as 0 there (the burst left the key
  more than half its room). Single key 1200 f: byte-identical on vs off.
- **Base-only on Fast** (`work/base-only/cand.params` + `rate.key_reserve 1`), final-check against Fast
  (draw 2026-11-16, 600 f, keys every 10 s): J -2.90% [-3.43, -2.41], no guard, BETTER
  (without the reserve: -2.44% [-2.98, -1.91], pulse guard +1.86 dB on meva_admin; meva_admin
  J +11.2% -> -4.2%).
- **Fast base-only not adopted (rc-keyfollow, 2026-11-16).** With the reserve its CBR J is on the
  Fast-Default line by c8a time and below it by instruction count:
  - c8a chart-path time (light-pipeline run): x1.148 of Fast's time, Default x1.501; the line
    (linear between Fast and Default's final-check -9.65%) at x1.148 is -2.85% against the
    candidate's -2.90%.
  - Callgrind (gate build 39bf6ed79, 150 f, 540p): CBR on `pool_crowd_mot_mot17_04` 400k,
    `pool_static_london_bus_540p` 195k, `pool_external_meva_admin_720p_536p` 194k, summed
    instructions x1.476 of Fast (per clip 1.24 / 1.50 / 1.76), Default x1.935; the line at
    x1.476 is -4.91%. Fixed QP 140 on crowd / meva: x1.23 / x1.43, Default x1.56 / x1.86.
  - The Fixed QP lens was below the line before (W -12.3 / J -20.8 against -13.3 / -21.7) and
    the reserve cannot change it (no rate control there).
  - No L3 screen was run: the final-check is the same L3 draw, and its J cannot move these
    verdicts. Faster base-only by the same callgrind (fixed QP 140, crowd / meva): x1.068 /
    x1.086 of Faster, Fast x1.31 / x1.26, consistent with its c8a numbers.
- **Base-only on Faster** (`faster-cand.params` + reserve) against Faster: J -8.30% [-9.63,
  -6.94], pulse guards +1.11 / +0.70 dB on `pool_static_london_bus_540p`, unchanged from without
  the reserve (-8.27%). That clip's key is not starved: the reserve leaves its stream
  byte-identical (389k, keys at 0 and 300). Its key is coded at the last inter frame's level,
  and the candidate's last level before the key was 153 against Faster's 146 (the level swings
  ~10 qindex between cadence frames: 143 / 153), so the key is 0.73 dB below Faster's while
  the candidate's P frames before it are about 1 dB better, which the pulse (key minus the
  P frames before it) counts twice. Not fixed here: a key planned against a mean of recent
  levels rather than the last frame's would be the next thing to try.
- **As the engine default** (code-only build, every preset of every codec moves), final-check
  against cb6a3b5fa (draw 2026-11-16, 600 f, keys every 10 s): AV1 Default J -0.01% [-0.03,
  -0.00] (AMBIGUOUS, no guard), H.264 Default -0.06% [-0.11, -0.02] (BETTER, no guard). Adopted
  on shared-first grounds. `static_recovery` passes with it on. The other Defaults, same
  arms and draw (rc-keyfollow, 2026-11-16): HEVC J -0.11% [-0.21, -0.01] (BETTER), VP9 -0.01%
  [-0.02, -0.00] (AMBIGUOUS), VVC +0.00% [-0.06, +0.07] (AMBIGUOUS), AV2 -0.22% [-0.43, -0.03]
  (BETTER), no guard on any: no codec pins it off. (The AV1 and H.264 rows were missing from
  the lever ledger: binary final-check arms shared one id; fixed in 39bf6ed79, rows added.)
- L1 screen (base-only Faster + reserve vs base-only Faster, 24 clips, 150 f): J +0.00%
  (no change at 150 frames); the mechanism acts only before periodic keys, so its evidence is
  final-check's long window (600 f, keys every 10 s).

## Key level mean: `rate.key_level_frames` (rc-keyfollow, 2026-11-16; tried, removed)

- **What it was:** a key is planned against the last inter level (`key_step`). The level is
  re-planned every frame by its cadence role's model, so it swings with the role: AV1 Faster
  base-only on `pool_static_london_bus_540p` (389k, keys every 300) alternated qindex 143 / 153
  between base and leaf frames, and the key took the leaf's level. `rate.key_level_frames`
  (default 0) planned the key against a running geometric mean of the coded inter levels with
  that time constant in frames (landed in c2d108b76, removed in the next commit).
- **Probe** (london_bus, 600 f, keys every 300, gate build 39bf6ed79, second key, PSNR-Y):
  389k Faster key q150 33.31 dB; base-only q152 33.08; base-only + mean 4 q145 33.85; + mean 8
  q147 33.63 (P frames K-60..K 34.70 Faster, 35.74 candidates). 97k: identical streams with and
  without the mean (the key is allowance-bound there).
- **Final-check**, Faster base-only + mean 8 against Faster (both 39bf6ed79, so both arms have
  `rate.key_reserve` on; draw 2026-11-16, 600 f, keys every 10 s, `work/rc-keyfollow/final-xc8.*`):
  J -8.17% [-9.51, -6.81], guards: pulse +1.07 dB, long pulse +1.04 dB, one rung overshoots
  that the anchor meets. Per clip against the same candidate without the mean (`final-xcandr`,
  anchor cb6a3b5fa): london_bus pulse +1.11 -> +0.91; `pool_fit_static_meva_school330_540p`
  +1.07 and `pool_chad_4_109` +1.06 unchanged (they were already over the guard, hidden behind
  london_bus as "worst clip"); `pool_chad_1_093` long pulse +0.70 -> +1.04. So the key level is
  not what holds the Faster base-only candidate: at least two other clips' pulses are over
  +0.5 dB with or without it. Removed (no gain worth a parameter). What those two clips' keys
  are bound by was not measured.

## Key quality match: `rate.key_quality_match` (faster-baseonly2, 2026-11-16; default 1)

- **Why.** AV1 Faster base-only (landed e097d830b) left its second key 0.28-0.73 dB below
  Faster's at 3 of 10 rung points. Probe on the current head (`work/faster-baseonly2/probe.sh`,
  `probe.py`; 600 f from frame 0, keys every 300, second key):
  - `pool_static_london_bus_540p` 389k is **level-bound**: the key takes the inter level's
    quantizer, q153 against Faster's q146. The candidate's whole inter level runs about 7
    qindex coarser than Faster's (frames 286-298: 143-153 against 132-150) while its P frames
    are about 1 dB better (base frames coded with Fast's tools), so a key at the level lands
    1.9 dB below them. The frame before the key also spikes 10 qindex in both arms (its
    unchanged-block share 0.65 against about 0.89).
  - `pool_chad_4_109` 300k and `pool_fit_static_meva_school330_540p` 97k are **bound by the
    physical buffer** in both arms: buffer empty before the key, the key fills it and
    overflows. Faster's key is larger because its key model under-predicts by more (+13 % /
    +25 % against the candidate's +7.5 % / +12 %): chad 359 against 339 kbit with a 300 kbit
    buffer. Nothing planned inside the buffer recovers that; a model that predicted
    accurately would shrink both keys. `rate.key_still_boost 6` (the AV1 Default's) makes those
    two keys smaller still (chad q197 282 kbit, meva q221 103 kbit) and london_bus unchanged
    (q152).
  - Extending `rate.key_level_mean` to flat streams is not the mechanism: a flat cadence's
    mean offset over a cycle is a constant (here +0.7 QP units, leaves +1.4, middles 0, base
    quieted before the key), which would plan the key coarser, and it does not follow the
    7-qindex gap between the level and what the inter frames reach.
- **What.** `KeyQuality` (`still_refine.rs`) already measures how far the inter frames' running
  PSNR-Y stands above the last key (the quiet run-up's strength). Where it stands above by
  `gain` dB, the key's quality requirement moves from the level's step toward the last key's
  step made `gain` dB finer at 6.02 dB per octave (`quality_matched_ratio`), never further
  from the level than `gain` itself, and never coarser. The buffers still bound the key. It
  reads the distortion the quiet run-up measures, so presets with `rate.prekey_quiet 0` are
  unchanged and pay nothing.
- **The bound matters.** Unbounded (19a86b7a7), H.264 Default's
  `external_uvg_volleyball_720p` (keys every 2 s) planned its second key q40 instead of q50
  (34.26 dB against P frames at 27.9; rate 297 -> 335 kbps at 300k): the first key, coded at
  the start-up boost (q38), calibrated the slope badly (real PSNR fell 2.4 dB per octave there,
  not 6.02). Final-check of that version (H.264 Default, on vs off): J -0.12 % [-0.22, -0.03],
  pulse guards +0.26 dB / worst clip +4.91 dB. Bounded (cc719f55d): volleyball byte-identical
  to off.
- **Probe, bounded, share 1** (london_bus 389k): candidate key q153 32.98 dB -> q141 34.30 dB
  (353 kbit; Faster 33.71), K+1..29 31.39 -> 31.83, K+30..89 29.93 -> 30.03, whole-clip mean
  PSNR-Y 33.71 -> 33.77 at the same total bits as Faster (7714k). Faster itself: q146 -> q145,
  33.71 -> 33.83. chad 300k and meva 97k: byte-identical in both arms.
- **Final-check, share 1 against 0** (code-only builds of 19a86b7a7, draw 2026-11-16, 600 f, keys
  every 10 s; `work/faster-baseonly2/final-kq2-*`; that build also measured distortion with
  the quiet run-up off, which these two presets never have, so the landed version codes the
  same streams there): AV1 Faster (base-only) J -0.00 % [-0.01,
  +0.00], no guard, london_bus pulse -0.40 dB, 3 of 27 clips move; H.264 Default +0.00 % [+0.00,
  +0.00], no guard, one clip moves. `preset_identity` of default 1 against 0: 297/297 identical
  (its three short clips never reach a second key with the inter frames above the first).
  Engine default 1 on shared-first grounds (no codec worse).
- **Final-check of the other Defaults, 1 against 0** (kqm-check, 2026-11-17): one build of
  2860f897e against the same commit with the default set to 0 (`--allow-same-presets`), draw
  2026-11-17, ladder, 600 f, keys every 10 s, n = 29 each (`work/kqm-check/final-*`):

  | Default | J (90 % CI) | guards | clips moving | largest per-clip J |
  |---|---|---|---|---|
  | HEVC | -0.05 % [-0.10, -0.00] | none | 6 | otw_natural_noise -2.0 % |
  | VP9 | -0.00 % [-0.02, +0.01] | none | 4 | chirla -0.3 % |
  | VVC | +0.01 % [-0.01, +0.04] | none | 3 | meva_school_g336 +0.4 % |
  | AV2 | -0.02 % [-0.03, +0.00] | none | 4 | otw_homes -0.8 % |
  | AV1 | -0.00 % [-0.01, +0.00] | none | 2 | otw_natural_noise -0.1 % |

  No codec worse with a guard, so no preset pins `rate.key_quality_match`. Balanced dKeyN
  -0.00 to -0.03 dB in all five; the largest single-clip dKeyN loss is HEVC
  `pool_meva_bus_g506` +0.34 dB (its J -0.7 %). Every Default and AV1 Faster / H.264 Default
  are now final-checked; the Fast/Faster presets of the other codecs are not.
