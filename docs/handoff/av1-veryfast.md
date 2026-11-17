# AV1 Veryfast (handoff)

Owner: av1-veryfast agent, branch `feature/av1-veryfast` (2026-11-16). Goal (Mark): an AV1 rung below
Faster that competes with SVT-AV1 M12 and M13 on both results charts. Work dir
`~/nanocodec-data/work/av1-veryfast/`.

## What landed

- `presets/av1/veryfast.toml` (re-pointed after the coordinator's review, see "The key pulse"):
  AV1 Faster plus six levers (chroma skip 7, inter blocks 32x32 and up, depth removal scale 8, one
  NEARMV, no integer probes, key frames planned by source variance), fixed three temporal layers
  (`layers.adaptive` 0) and the layered key planned against its mini-GOP's mean step
  (`rate.key_level_mean` 1): vA + key fix, since 2026-11-16 late ("Re-adopting fixed layers"); since
  2026-11-16 night shaking cameras stay flat (the jitter gate alone, "Shaking cameras flat"). Before
  that it was vE (Faster's gated layers); the first landing (8f50771cb) was vA without the key fix.
- The rung is listed in `nc_encoder::presets`, the CLI help (generic), the static-recovery test (layered
  recovery, with Faster), the chart families and head-to-head pairs (`nceval.chart`), the real-use rows
  (`nceval.rows`), the browser demo's preset list and its speed hint. The lens picks it up as an
  optional rung (`nceval.ctc.conditions`). The chart's timing plan entry is made by the next chart
  refresh (`chart_refresh.py scan`).
- The lever ledger now holds lens ablations (`nceval.ctc compare --ledger`, `nceval.levers cost`,
  56b6ff1e4); this agent's single levers and bundles are in it (base `faster`, rate `lens` for the lens,
  cost rows from the c8a session).

## Base-only effort (2026-11-17, 2caf7d21d)

Keys and T0 frames take Faster's values of the four per-block levers (inter_min_log2 4, NEARMV 3, integer
probes, chroma skip 5) and Fast's pre-transform skip and skip bias; the other frames keep Veryfast's, as
`light.*` lines. Lens +7.7 / -6.2 -> +3.3 / -10.4 (M13 +4.1 / -4.8); c8a fixed-QP chart 1025-1044 fps
against M13 979-994 in four sessions; CBR pool L3 J -1.27 % [-1.89, -0.68] with x86 +4.9 %; final-check
quality -5.87 %. Candidates and the Faster side: docs/analysis/zen5-fixed-qp-goal.md "Veryfast and Faster
base-only re-mix".

## Single levers on Faster (2026-11-16)

Time: c8a.large chart path (`aws_timing.py`, chart clips at the 600k-rung QP matched per variant,
2 repeats; Faster 343-346 fps). Jetson: jperf cycles, min of 3, same streams (binary 4a5b8dd1), mean of the
three clips' changes (bundles: change of the summed cycles). CBR: pool L1 quality J against Faster (draw 2026-11-16, 24 clips, dCPU 0). Lens: J and
Weighted against x264 medium, change from Faster (+2.1 / -13.5).

| lever | c8a time | Jetson | CBR L1 J | lens J / W |
|---|---:|---:|---:|---:|
| `layers.adaptive` 0 (fixed L1T3) | -6.7 % | -8.4 % | +2.46 % | +0.6 / -1.2 |
| `av1.chroma_skip_sad_num` 7 | -1.7 % | -2.2 % | +2.22 % | +0.2 / +0.2 |
| `planner.inter_min_log2` 5 | -8.7 % | -4.1 % | +2.68 % | +1.6 / +1.8 |
| `planner.depth_removal_qp_scale` 8 | -1.9 % | -1.1 % | +0.90 % | +0.5 / +0.4 |
| `av1.near_count` 1 | -0.8 % | -1.6 % | | +0.2 / +0.3 |
| `decision.codec_fullpel_probe` 0 | -3.0 % | -2.0 % | +2.55 % | +1.4 / +1.2 |
| `planner.intra_plan` 1 | -5.4 % | -4.4 % | +1.82 % | +3.1 / +2.9 |
| old Faster's groups (f-c3n undone) | -9.9 % | -12.0 % | +9.54 % | +8.1 / +12.4 |
| `decision.codec_subpel_seed_lambdas` 0.5 | -3.7 % | -5.0 % | +2.59 % | +4.8 / +7.7 |
| window 2x0 | -2.5 % | -2.9 % | +2.70 % | +2.2 / +2.6 |
| HME trio (x 8, level 1 off, skip 8) | -1.8 % | -2.4 % | +2.13 % | +1.9 / +1.5 |
| frame-level CDEF | -1.4 % | +1.3 % | +7.08 % | +3.0 / +5.9 |
| fixed L1T3 + cheap non-base frames | -5.5 % | -8.5 % | +7.08 % | +2.0 / +0.9 |
| `nonbase.av1.cdf_update` 0 | -0.7 % | -1.2 % | | +1.5 / +1.7 |
| `decision.intra_gate_variance` 256 | -0.4 % | -0.9 % | | +1.7 / +1.8 |
| `av1.cdef_local_search_period` 8 | -0.3 % | -0.7 % | | +0.3 / +0.3 |
| `av1.skip_bias_energy` 1 | -0.1 % | -0.0 % | | +2.2 / +3.0 |
| lean pre-analysis | +0.3 % | -0.0 % | | +0.2 / -0.0 |

## Bundles

| bundle | c8a fps (SVT M13 / M12 same session) | Jetson cycles | CBR L1 J | final-check J | periodic-key pulse | lens J / W vs x264 |
|---|---:|---:|---:|---:|---:|---:|
| vA = Veryfast (the seven) | 451.5 / 451.9 (449.6 / 420.4; 449.4 / 422.1) | -19.4 % | +11.18 % | +11.86 % [+10.29, +13.48] | +1.15 dB (worst +4.05) | -6.2 / +7.6 |
| vB = vA without the key planner | 429.2 | -17.6 % | +10.30 % | +12.05 % [+9.97, +14.34] | +1.15 dB | -9.1 / +4.9 |
| vE = vA without fixed layers | 413.6 | | | +10.42 % [+9.35, +11.54] | +0.29 dB | |
| vC = vA + window 2x0 + HME trio | 480.8 | -24.0 % | +38.79 % | | | +8.0 / +24.6 |

Pool levels for Veryfast against Faster at k 0.6 with dCPU -21.1 % (x86 -24.2 %, Jetson -19.4 %,
weighted 1:2): L1 J -1.48 %, L2 +0.79 %, L3 (ladder, 78 clips) **-0.13 % [-2.05, +1.69]**: on Faster's
exchange rate; every class over the +3 % quality guard, as a speed rung is.

Final-checks: 600 f, keys every 10 s, 27 clips, against Faster on the same binary (`fc/`). The
key planner is free on the long window (vA against vB). The fixed layers cost 1.5 points of J and
deepen the periodic-key pulse by 0.86 dB balanced (vA against vE); why the layered stream's keys
dip deeper is not known yet. Long single-key run (900 f, CBR 600, PSNR-Y per third, Veryfast
against Faster): long_crowd_mot20_02 -0.30 / -0.28 / -0.24 dB, long_static_chirla_s024c2 +0.12 /
-0.08 / -0.11 dB: no drift.

## The key pulse of fixed layers (2026-11-16, evening)

Worst final-check clip pool_crowd_mot_mot17_04 (960x540, keys every 2 s, the pulse pass's rungs 97
and 195 kbit/s, 600 f; `pulse/trace.py`: key PSNR-Y against the median of the 8 frames before it).
Mean over the 9 later keys:

| | 97 kbit/s: key / before / pulse / key qindex / key bytes | 195 kbit/s |
|---|---|---|
| Faster | 31.15 / 30.01 / 1.14 / 203 / 5808 | 33.76 / 32.46 / 1.30 / 176 / 10085 |
| vA (fixed layers) | 33.51 / 30.68 / 2.83 / 180 / 10385 | 36.18 / 32.86 / 3.32 / 152 / 17168 |
| vE (no fixed layers) | 31.23 / 29.82 / 1.41 / 207 / 6742 | 33.83 / 32.32 / 1.51 / 177 / 11261 |

- The keys do not get worse: with fixed layers they are coded 23-24 qindex finer, 1.5-1.8x larger,
  and stand 2.8-3.3 dB above the P frames before them (the P frames are about level). The pulse is
  the key standing too high, not a starved key. Its top-layer frames are coded at qindex 244-264
  around it.
- `rate.prekey_quiet` scales only the flat cadence offset (`RateController::cadence_offset`); a
  layered stream's ladder offset (`frame_offset`, `!layer.is_flat()`) is not quieted. Here the P frames
  before the key are not what moves, so that is not the cause. Why the key is planned so much finer
  on a layered stream is not known yet (the layer ladder's T0 boost, 0.35 step ratio, did not explain
  it: `layers.cbr_base_step_ratio` 0.5 left the key at qindex 184 and the pulse at 2.55 dB).
- Key caps measured on vA (final-check against Faster): `rate.key_cap_gop` 0.2: pulse +0.79 dB
  balanced, J +12.19 %; `rate.key_cap_buffer` 0.5: +0.95 dB, J +17.06 %. Neither is a fix.
- **Cause found (rc-layerkey, 2026-11-16).** `RateController::key_step` plans a key at the finer of
  its budget and the last inter *level*. The flat cadence's level is its middle frames' quantizer; the
  layer ladder (`qp_cadence::LayerLadder`) anchors the level at T0, its finest frame (so the top layer
  can still reach the maximum quantizer). A layered key was therefore planned like a T0 frame: L1T3 at
  the CBR ladder (0.35 / 0.7) puts the mini-GOP's mean step 6 QP above T0, the 23-24 qindex seen.
  Rate log at 97k, frame 60: vA key qindex 178 = the last level, budget 19 kbit, coded 82.5 kbit; Faster
  key 204 = its level, budget 24 kbit, coded 43.8 kbit.
- **Fix: `rate.key_level_mean`** (shared engine, default 0 = unchanged; 297/297 preset-identity streams
  identical). 1 plans a layered key against its mini-GOP's mean step (`level_mean_offset`). On vA,
  `pool_crowd_mot_mot17_04`: 97k key 33.51 -> 30.34 dB, qindex 180 -> 216, 10385 -> 5606 bytes, pulse
  2.83 -> 0.64 dB (Faster 1.14); 195k pulse 3.32 -> 0.72 dB (Faster 1.30).
  - Final-check, vA + key_level_mean 1 against shipped Veryfast (vE), 27 clips, keys every 10 s:
    J **+0.67 % [+0.26, +1.11]**, periodic-key pulse **-0.86 dB** balanced (worse on 0/28 clips), no
    guard. (Unfixed vA cost 1.5 points J and +0.86 dB pulse against vE, from the bundle table.)
  - CBR pool L1 (150 f, single key, so the fix itself is inert there): vA + fix against vE J +2.01 %
    [+0.03, +3.31], quality only; bodycam / drone / lowlight over the +3 % class guard (camera motion,
    where adaptive layers go flat). At about -7 % CPU (c8a -6.7 %, Jetson -8.4 %) and k 0.6 that is
    about -2 % J_real.
  - As an engine default it lost: final-check Faster (adaptive layers) old -> fix, AV1 J +1.13 %
    [+0.59, +1.72] (worst-1 % VMAF +2.64 %), H.264 +0.36 % [+0.12, +0.64], while the periodic pulse fell
    (AV1 crowd up to -2.3 dB). Over 10 s GOPs the finer layered key pays back; so the default stays 0.
  - Fixed layers and intra refresh: the encoder refuses refresh with fixed layers; the landing
    conformance plan now skips the refresh case for presets with `layers.count` > 1 and
    `layers.adaptive` 0 (`fixed_temporal_layers`), so `av1-veryfast-refresh` no longer fails.
  - Long single-key run: unaffected by construction (the first key has no inter level); Faster and
    Veryfast `long_crowd_mot20_02` 900 f streams byte-identical old -> fix. static_recovery passes.
- Re-pointed to vE. Winning its speed back with other levers failed: c8a fps / CBR L1 J against
  Faster: vE 419 / +9.24 %; vE + seed 0.5 + `nonbase.av1.cdf_update` 0 + CDEF period 8 (vF) 439 /
  +18.31 %; vE + seed 0.5 + window 2x0 (vG) 447 / +29.07 %; vE + seed 0.5 + HME trio + cdf (vH) 449 /
  +22.65 % (SVT M13 459, M12 430 in that session). These levers interact badly with 32x32 inter blocks.

## Re-adopting fixed layers (2026-11-16, late)

Candidate: shipped Veryfast (vE) + `layers.adaptive` 0 + `rate.key_level_mean` 1, against vE, same
binary (026b45dcc). Work dir `~/nanocodec-data/work/av1-vf-layers/`.

- Pool screen (draw 2026-11-16, dCPU -7.8 % = c8a -6.7 % and Jetson -8.4 % weighted 1:2, k 0.6): L1 J
  -2.67 % [-4.65, -1.37], L2 +0.29 % [-1.77, +2.51], L3 (78 clips, full ladder: the deltas trend with
  the rung) **J -0.73 % [-2.11, +0.69]**, AMBIGUOUS; quality J-full +4.5 % balanced (median +0.8 %),
  bodycam +14.7 % (guard), crowd +2.3, lowlight +2.0, pan +2.8, static +0.9; periodic-key pulse -0.93 dB
  balanced; worst-clip VMAF BD +2.44 % (guard).
- Bodycam, the guard: worst clips `pool_external_antare_intruder_bwc_720p_540p` +33.8 %,
  `pool_bodycam_cart_shouting_12` +27.9 %, `pool_bodycam_shoplifting_10` +23.6 %; the loss is even across
  PSNR, VMAF and MS-SSIM. These are the shaking cameras Faster's jitter gate
  (`layers.adaptive_max_camera_jitter` 2) keeps flat. The cheap alternative, gated layers with only the
  jitter and camera-motion gates (repeat and static gates off), was costed and not screened: callgrind
  on the chart clips at vA's chart QPs it keeps `bodycam_bc1` flat (byte-identical to vE there), so it
  keeps only about half of the speed (x86 instructions, chart clips, 150 f: vE 20.07 G, fixed layers
  18.05 G = -10.1 %, the hybrid about -4 to -5 % once its QP is matched). The speed is the point of this
  rung, so the guard is accepted.
- Final-check (600 f, keys every 10 s, 27 clips, commits 026b45dcc -> 08616dec2, quality only):
  **J +2.65 % [+1.86, +3.54]**; crowd +5.1 %, static +5.6 % over the class guard; periodic-key pulse
  -0.93 dB balanced, worst clip +1.19 dB. (The rate-control agent's run of the same pair gave +0.67 %
  [+0.26, +1.11]; that run's draw and estimator are in its ledger row, the difference is not explained
  here.)
- Frontier: per point of CPU this step costs 0.34 (final-check) to 0.58 (pool L3) points of quality J;
  Faster -> vE cost about 0.8 (final-check +10.4 % for about -13 % CPU). So it lies beyond the
  Faster-Veryfast line. On the CBR chart estimate: 0.761 x 1.0265 - 1 = about -21.9 % against x264
  medium at about 450 chart-path fps (vA 451-461), against M13 -18.2 % / 459 and M12 -20.4 % / 430:
  faster than M12 and better than both, near M13's speed (the chart refresh measures it).
- preset_identity 026b45dcc -> 08616dec2: 288/297 identical, the 9 that differ are all AV1 Veryfast.
- Web speed hint: Jetson cycle ratio to Faster 0.89 x (1 - 0.084) = 0.81 (two measurements multiplied,
  not one), AV1 Veryfast cost 0.36.

## Shaking cameras flat (2026-11-16, night)

Veryfast keeps adaptive layers with only the camera-jitter gate, limit 8 (`layers.adaptive_max_camera_jitter`
8, camera-motion gate opened to 64, compensable 1; repeat, static, residual and inheritance gates off).
358f7d299 widens `layers.adaptive_max_camera_motion`'s range to 64 (no stream changes); f406246dd is the
preset. Work dir `~/nanocodec-data/work/av1-vf-jitter/`.

- Faster's gates (jitter 2 + camera motion 16) on the fixed-layer Veryfast keep the chart bodycam
  (`bodycam_bc1`, 30 fps) flat, through both gates: with the jitter gate off, camera motion 16 alone still
  kept it flat. x86 instructions, chart clips, 150 f, rate-matched QPs: fixed layers 18.02 G, Faster's
  gates 19.06 G (+5.8 %; old gated Veryfast 20.07 G). Pool L1 against fixed layers: quality -1.71 %,
  J +1.77 % [+0.71, +3.05] with that CPU (k 0.6): worse.
- Jitter-limit sweep with the motion gate off (stream bytes at a fixed QP, 0 = flat, 64 = layered): the chart
  bodycam is layered from 8 up; at 8 the pool's worst fixed-layer losers (intruder, cart_shouting, knife,
  refused_entry, mostly shoplifting) are flat, queue_scuffle and pub_garden mostly layered. 8 was picked from
  this probe (8 pool clips plus the chart bodycam).
- Chart clips at Veryfast's chart QPs: 18.12 G against 18.02 G (+0.5 %; bytes up to +1.8 %, not re-matched).
  Pool CPU (callgrind, 60 f from frame 0, CBR 400k, every L3 bodycam and every fifth other L3 clip):
  bodycams +5.2 % mean (knife +20.9 %, pub_garden +17.2 %, cart +9.2 %), others +0.4 %; about +1.0 %
  clip-weighted and +1.4 % class-balanced.
- Pool screen against fixed layers (draw 2026-11-16, same binary): L3 (78 clips) J **-1.77 % [-3.14,
  -0.39]** at dCPU +0.5 (chart), **-1.23 % [-2.60, +0.15]** at dCPU +1.4 (pool, class-balanced), BETTER
  both; quality -2.07 % balanced, bodycam -8.4 % (cart_shouting -26.3, refused_entry -18.5, intruder
  -18.5, shoplifting -16.6, pub_garden -12.5, knife -11.8; oxford_street +14.3, queue_scuffle +4.5), crowd
  -1.0, lowlight -1.5, pan +0.3, static +0.2; worst clip oxford_street +14.3 %, then
  meva_bus_detail +12.6 %; no guard.
- Final-check (600 f, keys every 10 s, 28 clips, 358f7d299 -> f406246dd, no bodycam among them): J
  -0.14 % [-0.37, +0.10], BETTER; classes within +-0.4 %; periodic-key pulse +0.05 dB balanced. Guard: one
  long-window point of `pool_meva_hospital_g301` over target by > 2.5 %. Direct check (600 f from frame
  0, keys every 300 f, CBR 60/100/150/250): new 61.0 / 97.8 / 150.7 / 246.8 kbps, old 60.7 / 102.8 /
  151.7 / 246.1; the flagged rung was not reproduced, judged not a regression.
- static_recovery passes. Jetson cycles and c8a time not measured; the web speed hint is unchanged.

## Against SVT on the charts (estimates; the chart refresh measures them)

- CBR chart, Veryfast (vE): final-check J +10.42 % against Faster puts it near 0.689 x 1.104 - 1 =
  -23.9 % against x264 medium, at 419 chart-path fps (M13 459 / -18.2, M12 430 / -20.4 in that
  session): better J than both, 2.6 % slower than M12, 9 % slower than M13. Jetson: Faster 74.6 fps /
  (1 - 0.112) = about 84 fps against M13 79.2 and M12 70.9 (cycles, not timed fps).
- vA (fixed layers, before the key fix): -22.9 % at 451-461 fps, Jetson about 93 fps. The shipped
  Veryfast since 2026-11-16 late is vA + key fix (estimate above).
- Fixed QP chart (lens): Veryfast (vE) J -7.0 / Weighted +8.4; vA -6.2 / +7.6. M13 -4.8 / +4.1, M12 -10.4 / -1.5. Fixed-QP speed not timed (Faster 901 fps, M13 984, M12
  899 on that chart).

## Open

- Bodycam with fixed layers: done by the jitter-only gate ("Shaking cameras flat"); oxford_street and
  meva_bus_detail lose 13-14 % there, not yet looked at. Old note: a layer structure that pays on shaking
  cameras without giving up the speed; not tried.
- vC shows the window and HME levers collapse quality once blocks are 32x32 and up (+38.8 % CBR).
- Not tried: per-superblock light effort (`feature/adaptive-effort`) on this base.

## Tools (work dir)

`variants.txt` / `v/*.params` (levers), `lensbatch.sh` (box lens batches; `--ledger` after),
`match_qp.py` + `matchall.sh` (chart QPs per variant), `mkplan.py` + `summ.py` (c8a timing plan and
summary), `mkjet.py` + `jw/` (Jetson jperf wrappers, binary 4a5b8dd1), `screen.sh` (pool screens
against Faster), `fc/` (final-check arms), `longgop.sh`, `make_doc_rows.py` (the 2026-11-16 ledger
backfill).
