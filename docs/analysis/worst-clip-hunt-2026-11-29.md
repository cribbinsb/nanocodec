# Worst-clip hunt (2026-11-29)

**Question.** Where do we lose badly on whole clips, and what in the code causes it? Today's
three catastrophes (av1@veryfast partial transforms, h264@veryfast exact finalists, h264@slower
second reference; remediation-2026-11-28.md) were each one setting. This hunt looked for the
next ones. It is diagnosis, not adoption: every number below is a direct build-box A/B on one
clip (150 frames, the benchmark's CBR argv and its 4 rungs, PSNR-YUV BD-rate from `--sse-log`
against the source, per-encode user+sys CPU), never a pool screen.

**Cost.** $0 of AWS spot. About 2,300 encodes on the shared build box (c6i.12xlarge, about
50 min of wall time over 8 jobs).

## Step 1: outliers from stored data

- **Source:** the 11-28 history (`bp4-fasthist-2026-11-28-*`: 30 fast-subset clips, 35 families,
  both chips) and the reference encoders on the same clips (`bp4-ours-refs-*`: x264, x265, SVT-AV1
  M8-M13, libvpx, libaom).
- **Method:** per-clip BD-J against the zero line (x264 medium~psnr), read through
  `tools/bench/fastfront.py`'s loaders. The two chips' quality figures agree to 0.1 point (the
  streams are the same).
- **Searched:** each family's clips against its median; faster-beats-slower inversions within a
  codec; and per-clip gaps between codecs against the median gap.

| rank | where | clip(s) | loss beyond the family's median | shared by |
|---|---|---|---|---|
| 1 | H.264, every rung | `wm_music_lightning_safety` | +72..+87 behind HEVC (h264@medium +77 % vs x264) | 6 rungs |
| 2 | AV1 fast..slow, VP9, HEVC (single-layer rungs) | `wm_drone_drone_video_of_j_neda`, `wm_texture_nohsngithiang_falls` | av1@faster beats av1@fast by 18.5 and 12.6; AV1/VP9 medium about 10 behind HEVC | 4 AV1 + 6 VP9 rungs |
| 3 | HEVC, VVC (and x265) | `ucf_crimes_normal_videos`, `ucf_crimes_shooting053` (320x240 fixed CCTV) | +21..+47 behind our H.264 | every rung |
| 4 | every codec, x265 and SVT too | `wm_night_shanghai_bund_fireworks` | +40..+150 over the median; our H.264 +24 % vs x264 | all 35 |
| 5 | H.264, every rung | `drone_deutsche_welle`, `ugc_vlog` x2, `city_h_street`, `lexington`, `intercity` | +23..+32 behind HEVC | 6 rungs |

## Step 2: causes

### D1. The fade: the inter level's step limit fills the buffer (H.264 worst, every codec)

**What happens.** Lightning is a 20-frame fade-in from black, from frame 71 (luma mean 29 to 123),
then a focus pull. The H.264 Default rate log at 325 kbps shows it:

- Frames 72-74 are inter frames (static share 0.03). The model priced them at 140k, 30k and
  29k bits against budgets of 9.6k, 5.6k and 3.7k bits.
- The inter level may rise only `level_step()` a frame (the 4-QP codec limit times
  `rate.level_step_scale` 0.5, damped further on still content). So the frames were coded at
  QP 23-27, as 17.8, 8.8 and 7.7 kB.
- The strict buffer went to 0.97.
- The next 70 frames then ran at QP 45-55, with 24-500 bytes a frame against a 1.35 kB budget.
  PSNR-Y fell to 23-29 dB; HEVC holds 31-33 there.

**Cause.** In `RateController::select` (`rate_control.rs`), the flicker guard clamps upward moves
too. A frame the model already prices at 4-15x its budget is a fade, not hint noise.

**Evidence.**

- `--max-qp-step 16` gave H.264 -15.9 % on the clip and HEVC -2.9 %. On five other H.264 clips it
  moved -1.6..+0.0 %.
- The same frame is behind the loss the gated layering shows on this clip (D2): +20 % at
  AV1 medium.

**Fix (landed, default off): `rate.level_step_overshoot`.**

- **Rule:** an inter frame whose bits at the step-limited level the model predicts past this
  multiple of its budget takes the level it solved for. This applies only to frames whose
  unchanged-block share is below `rate.level_step_overshoot_max_still` (0.25).
- **One frame only:** the next frame steps from the limited level.
- **Why both guards:**
  - Without the still guard, `ucf_crimes_shooting053` at HEVC lost +19..+34 %. On a still
    picture the refinement cliff (`rate.still_level_damping`) reads as an overshoot.
  - Without the one-frame rule it still lost +8 %, and both CCTV clips +5..+14 % at every codec.
    The level jumped to QP 62 and took 20 frames to come back down at the step limit.
- **Result:** 30 fast-subset clips at medium, value 4:

| codec | mean BD | median | lightning | worst other clip | CPU (geo mean) |
|---|---|---|---|---|---|
| H.264 | -0.36 % | 0.00 | -14.2 % | +1.6 % (drone_deutsche) | x0.992 |
| AV1 | -0.28 % | 0.00 | -10.2 % | +0.8 % (festivals) | x0.996 |
| HEVC | -0.02 % | 0.00 | -3.4 % | +1.3 % (shooting053, ugc_vlog) | x0.997 |

- Before the two guards, value 2 gave about the same on lightning (H.264 -17.5 %, AV1 -11.8 %,
  HEVC -6.2 %, VVC -4.5 %).
- **Next:** turn it on as the engine default after a pool screen.
  - The screen: `nceval.quick` medium, H.264 and AV1 first (the codecs it moves), then the two
    end rungs.
  - It is a rate-control change, so the long windows are needed (CLAUDE.md "Proportionate
    checks").
  - The hunt data cannot say whether it holds at 1/300 keys or on fades in the wider pool.

### D2. The adaptive layer gate: right on half the content, wrong on the other half (every codec)

**What differs.** Gated L1T3 is h264's adaptive temporal layers (`layers.count` 3 with h264's
`layers.adaptive_*` gate: camera motion 16, compensable 1, repeat share 0.25, static 0.68,
jitter 2).

- **Where it is on:** H.264 at every rung, AV1 at veryfast and faster, AV2 at faster and fast.
  The other rungs are flat: AV1 fast-slower, HEVC, VP9, VVC, AV2 medium+.
- **How the rungs compare:** on smooth slow-camera content the layered rungs win and the flat
  ones lose. av1@faster beats av1@fast by 18.5 points on the drone clip.
- **The gate set matters:** the engine's own gate values (`layers.count` 3 alone) did nothing on
  the drone clip (camera motion over 2). Only h264's gate set opens it: AV1 medium -28.8 %.

**Effect of gated L1T3 at medium** (30 clips, BD-rate vs flat):

| codec | mean | median | best clips | worst clips |
|---|---|---|---|---|
| AV1 | -0.52 % | +0.35 | drone_j -28.8, nohsng -25.9, epic_p11 -11.0, night_fourth -10.0, earth_to_space -8.5 | lightning +20.2, city_2025 +13.1, square_dancing +8.1, city_h +6.0 |
| HEVC | +1.40 % | +0.79 | drone_j -17.7, earth_to_space -8.2, nohsng -6.1 | lightning +19.6, vcd2_7b68 +12.4, minnehaha +9.2, ugc_vlog_2394 +8.0 |
| VP9 | +2.25 % | +1.64 | nohsng -24.4, drone_j -22.6, earth_to_space -15.7 | lightning +21.5, square_dancing +17.6, city_2025 +14.6, drone_deutsche +14.5 |

**The other side, at H.264.** The always-layered H.264 shows the same losses: `layers.count` 1
gives lightning -9.9 %, drone_deutsche -5.5 %, city_h -2.2 %. This is part of H.264's
cluster in rank 5. H.264 vlog and intercity are unaffected: the gate already kept them flat.

**Cause.** The gate's decision (layered against flat, from camera motion, compensable share and
stillness) is a coin flip on this set. It admits moving crowds, handheld street scenes and fades,
where the far references of hierarchical P lose. On the flat rungs it is simply off, so the large
gains on smooth pans and textures are never taken.

**Upper bound of a perfect per-clip gate:** about -3.0 % (AV1), -2.3 % (VP9) and -1.4 % (HEVC)
mean BD-rate over the 30 clips, at no extra CPU (layered non-base frames are cheaper). This is
the largest lever found here. Flipping a preset is not the fix: the mean is about 0.

**Proposed fix.** Re-fit the gate on the per-clip split measured here, with `nceval.tune` on long
windows. The adoption screen must not use these 30 clips (they are the fast front's). Then turn
it on at every rung of every codec, monotone by construction. The adoption step is not run yet.
Fix D1 first: the fade is one of the gate's three worst clips.

### D3. 16x16 inter floor on fixed-camera content (HEVC, VVC, AV1)

**Where.** The 320x240 CCTV clips (rank 3) and fireworks (rank 4).

**Evidence.** `planner.inter_min_log2` 3 (8x8 inter blocks), 11 small or fixed-camera clips at
medium:

| clip | HEVC | VVC | AV1 | H.264 |
|---|---|---|---|---|
| ucf normal_videos | -12.1 | -17.0 | -9.7 | 0 (no effect) |
| ucf shooting053 | -6.8 | -13.0 | -5.3 | 0 |
| shanghai fireworks | -10.2 | -20.8 | -4.9 | 0 |
| square_dancing | -8.5 | -9.7 | -3.2 | 0 |
| festivals | -1.8 | -6.2 | -1.3 | 0 |
| city_2025, city_h, intercity, hustadvika (moving camera) | +2.8..+4.4 | +2.0..+5.8 | +0.7..+4.3 | 0 |
| CPU | x1.10-1.29 | x1.13-1.27 | x1.08-1.22 | x1.0 |

**Cause.** It is not the resolution: hustadvika (202x360) and city_2025 (304x540) lose. It is
the camera, exactly as `fine_floor.rs` measured on 11-23. The fine-floor gate that captures this
exists but is held (ledger `gff-fine-floor-gate`, HEVC slow ejected on CPU). This hunt adds that
the fixed-camera gain is 7-21 % on whole clips at medium, the rung that has never had it.

**Proposed fix.** The 11-23 hand gate (open below about 1.7 samples a frame of camera motion) at
HEVC and VVC medium, screened against the front slope.

### D4. Fireworks: the key frame and the P floor (every codec)

**What happens.**

- Our key frame is 9.8 kB at 41 dB at 500 kbps. x264's is 2.7 kB at 30 dB.
- Our P frames then fall to 28-30 dB, against x264's 30-35 dB at the same bytes (mean PSNR-Y
  over 150 frames: 33.8 against 35.7 dB).
- A periodic base frame every 8 takes 8x a P frame's bytes. On content that changes every frame
  (sparks) that inheritance is wasted.

**Status.** Part of this is D3 (8x8: VVC -21 %, HEVC -10 %). The key-size part belongs to the
open key-frame work (key-frame-size-vs-references-2026-11-29.md). It was not diagnosed further.

### D5. H.264's other cluster (rank 5)

**What is explained.**

- `--max-qp-step 16` and the overshoot lift move these clips by at most 1.6 %, so they are not
  rate control.
- Layering explains up to 5.5 % (drone_deutsche) and 2.2 % (city_h).

**What is not.** The remaining 20-30 points against HEVC on moving, detailed 960x540 content
is not explained. x264 (the zero line) also wins there, so it is an H.264 encoder gap, not an
HEVC tool gap. The next step is a mode and partition statistics comparison against x264 on
drone_deutsche. That needs a bisect of x264's options, which is outside this hunt's budget.

## Follow-up: the screens (2026-11-29 evening)

Spend about $1.8 of the $15 the owner added (ledger $950.17 before, $950.24 just after; the
pools' charges arrive later).

**Before screening.** `static_recovery` passed 13/13 with the lift on as the default. Long
single-key runs (600 frames, 4 clips per codec at H.264 and AV1) showed lightning -5.1 % (H.264)
and -3.0 % (AV1), the rest between 0 and -0.2 %, and no drift.

**D1 at H.264 medium (63 clips): DOES NOT IMPROVE.**

- Score +0.26 [-0.11, +0.89] on c8i and +0.25 on c8g; dJ +0.28 %, dCPU -0.10 / -0.14 %.
- Only 7 of the 63 clips changed at all. One carried the whole loss:
  `pool_external_antare_intruder_bwc` (a shaking bodycam at 10 fps), dJ +20.5 %.
- The other six moved -1.33..+0.23 %.

**Why the bodycam lost.** In the build-box rate log, frames 9-20 have camera motion of 11-44
samples per frame, and motion compensation predicts 86-89 % of their difference. The
complexity hint priced them at 4x+ their budget anyway. The lift took them to QP 58-69, and
they were dropped to 25 bytes.

**Guard: `rate.level_step_overshoot_max_compensable` (0.68).** The fade frames it is for are
0-57 % compensable.

- With it, the bodycam is bit-identical to the base at every rung.
- Lightning keeps +0.5..+0.8 dB (about -15 %).

**Not re-screened, on cost.** The screen's other six changed clips sum to -1.05 points over 63.
With the bodycam fixed, the expected screen mean is about -0.02 %, which cannot pass the rule's
upper bound. Fades are too rare in the pool for this to move the front measurably. It stays
off, as a correct mechanism for the clips it fixes.

**D3 at HEVC medium, stage 1 (16 clips): DOES NOT IMPROVE.** The 11-23 hand gate
(`inter_min_log2` 3, `fine_floor_bias` 1, `fine_floor_camera` -1) gave dJ -0.57 % at dCPU
+13.65 / +13.24 %, score +0.88 / +0.83 at k 0.106. The fixed-camera wins are too rare in the
pool to pay the CPU. VVC, with the steeper slope (k 0.18), was not run.

## D2 re-fit: stopped at the separability check

**The fit set.** The 63 dev-pool clips of the day's draw (the H.264 screen's; 62 coded, one
failed in the harness). Each was coded at AV1 medium, 150 frames, the benchmark's 4 CBR rates,
flat and forced L1T3 (`layers.count` 3, `layers.adaptive` 0). That is 504 build-box encodes, $0
on the pools.

**The pool is not the fast subset.** Forced layered is +14.2 % mean PSNR-YUV BD-rate on the
pool. Only 8 of the 62 clips gain:

| clip | layered vs flat |
|---|---|
| pan_jaad_0223 | -16.2 % |
| pp22_detail_crowd | -14.6 % |
| otw_homes_00015 | -11.3 % |
| in_to_tree | -9.9 % |
| pan_jaad 0101, 0147 | -4.9, -4.6 % |
| vc1k outdoor slow | -2.2 % |

The other 54 lose, and the videocall, lowlight and static classes lose +10..+72 %.

- **Oracle:** a perfect per-clip choice is worth only -1.03 % here, against -3.0 % on the 30
  fast-subset clips. That subset over-represents smooth drone and waterfall content.
- **The gate cannot separate them.** Replaying the gate's per-mini-GOP rule (smoothed camera
  motion, compensable and static share, jitter, 0.9 enter ratio) from the flat runs' rate logs
  over a grid of 1,680 threshold sets:
  - the best set layers about 1 % of mini-GOPs and scores +0.03 % (5-fold held out +0.09 %);
  - H.264's set would score +4.79 % (worst clip +35 %), the engine's +6.72 %.
- **Stopped** before any screen money, at the plan's stop point. AV1 medium stays flat.

**A consequence to check.** H.264 runs this gate at every rung (codec default `layers.count` 3).
If H.264 behaves as AV1 on the pool, flat H.264 could gain. The free check: the same 62 clips at
H.264 medium, flat against the current gated L1T3 (496 build-box encodes).

**Result: no.** Flat against gated is +0.44 % mean (median 0, 40 of 62 clips change), at CPU
x1.019, worst +28.0 % (otw_homes_00015).

- Flat wins on low light: -5..-14 % (vc1k darklight -13.8, bdd lowlight -8.6, waterfall -8.2).
- Gated layering wins on pans and fixed cameras: +8..+28 % for flat (otw_homes, in_to_tree,
  pp22_detail_crowd, pp22_068, jaad 0223).

H.264's gate already takes most of what layering offers. The low-light losses are a narrower
lever (a low-light or noise term in the gate) for later.

## Outcome

| fix | verdict | numbers |
|---|---|---|
| D1 fade lift | DOES NOT IMPROVE (H.264 medium) | +0.26 / +0.25 over 63 clips; the bodycam that carried it is fixed by the compensable guard; not re-screened |
| D3 camera-gated 8x8 floor | DOES NOT IMPROVE (HEVC medium, stage 1) | dJ -0.57 %, dCPU +13.5 %, score +0.86 |
| D2 layer-gate re-fit | stopped at separability | pool oracle -1.03 %; best threshold set +0.03 % |
| H.264 flat | no gain | +0.44 %, CPU x1.019 |

No stream-changing change landed. The front is unchanged; the fast front was skipped.

**Landed.**
- `rate.level_step_overshoot` with its still and compensable guards, off (98ddc60aa,
  de36b078d).
- The stop line to $965 (577930695).
- This write-up.

**Spend.** About $0.3 on the pools: the ledger read $950.17 before the two screens and $950.47
after.

**Method lesson.** The fast-front set (30 clips) over-represents smooth drone and waterfall
content: its per-clip levers came out about 3x larger than on the dev pool (layering oracle -3.0
against -1.0 %). Size whole-clip fixes on dev-pool labels before screening.

**Open, not pursued.**
- D4: the fireworks key-frame size, for the key-frame work.
- D5: H.264's gap to x264 on moving detailed content.
- A low-light or noise term for H.264's layer gate (flat wins -5..-14 % on low light).

## Records

- Ledger ideas, all rejected:
  - `worst-clip-fade-level-step-lift`
  - `worst-clip-adaptive-layer-gate`
  - `worst-clip-fixed-camera-8x8-floor`
  - `worst-clip-h264-flat-vs-gated`
- The two screens' rows: nceval.quick, 2026-11-29.
- The experiment files (build-box specs and per-clip outputs) were deleted with the worktree;
  the numbers above are the record.
