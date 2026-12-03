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

## ARM speed diagnosis (2026-11-17)

Question (Mark): why is AV1 Veryfast about as fast as H.264 Veryfast on Zen 5 but much slower on Arm
(AV1/H.264 fps, lens: Zen 5 1.05, Zen 3 0.90, Graviton4 0.83, Jetson 0.73; CBR chart: 0.89, 0.69, 0.62,
0.60)? Work dir `~/nanocodec-data/work/av1vf-arm/` (`table.py`, `kernels.py`, `families.py`, Jetson
`prof.sh`, reports in `jetson/`, `c8a.large/`, `c6a.large/`).

**Method.** One build everywhere, d40f86b3 (the c8a CBR chart's AV1 Veryfast build; same crates as the
Graviton series' 2caf7d21): Jetson release build, x86 `nanocodec-timed-release`. Clips lowlight_city_night
and crowd_mot17_09, 150 f 720p. "chart": the CBR chart plan's command lines (rate-matched QP,
`--temporal-layers 1`). "lens": the lens quantizers 135 + 185 (AV1) and 27 + 37 (H.264), no
`--temporal-layers` (preset layers), summed. Jetson core 3: `perf stat` + `perf record -e cpu_cycles:u`
(the board's perf, `~/nanocodec-tools/profiling/perf/...`). c8a.large (Zen 5, AVX-512 tier) and c6a.large
(Zen 3, AVX2 tier): `aws_timing.py --plan plan-vf.json --perf ...` (3 rounds, then `perf record -g`;
$0.02, both terminated, in the ledger). c8a records hardware cycles (kernel samples dropped); c6a records
task-clock, so its column is time, not cycles. c8a reports have about 1.3k samples per run: families under
~2 % are noisy. Symbols are self time; fat LTO inlines small helpers into their callers.

**Same-build fps ratios (measured, 3 chart clips).** c8a chart 428.6 / 553.3 = **0.77** (the published
0.89 pairs AV1 at d40f86b3 with H.264 at its chart build 4a5b8dd1, 503.6 fps); c6a 229.1 / 336.1 = 0.68;
lens-quantizer pair c8a 1.05, c6a 0.89. Jetson cycles (2 clips): chart 0.53, lens 0.67. So on the same
build the chart gap is 0.77 on Zen 5 too; the Arm-specific part is the rest.

**Jetson perf stat** (per frame, user space): AV1 chart 36.4 M instructions / 17.2 M cycles (IPC 2.1,
backend stall 31-34 %, backend-memory 18-21 %); H.264 chart 22.9 M / 9.1 M (IPC 2.5, 25 %, 13-15 %). Lens:
AV1 42.3 M / 19.4 M, H.264 31.9 M / 12.9 M.

**Families, Mcycles per frame** (c6a in ms per frame; table.py):

| family | chart: Jetson AV1 / H.264 | c8a AV1 / H.264 | Jetson/c8a AV1 / H.264 | lens: Jetson AV1 / H.264 | c8a AV1 / H.264 | Jetson/c8a AV1 / H.264 |
|---|---:|---:|---:|---:|---:|---:|
| MC | 1.29 / 0.35 | 0.26 / 0.18 | **5.0** / 1.9 | 1.54 / 0.47 | 0.30 / 0.19 | **5.2** / 2.4 |
| ME / SAD / sub-pel search | 2.60 / 1.94 | 1.18 / 0.94 | 2.2 / 2.1 | 2.74 / 1.97 | 1.19 / 1.10 | 2.3 / 1.8 |
| distortion (variance) | 1.26 / 0.32 | 0.38 / 0.15 | **3.3** / 2.1 | 1.30 / 0.31 | 0.46 / 0.15 | 2.9 / 2.0 |
| transforms (+ residual) | 2.26 / 0.56 | 0.84 / 0.57 | **2.7** / 1.0 | 2.29 / 1.10 | 0.86 / 0.89 | **2.7** / 1.2 |
| quant / dequant | 0.56 / 0.42 | 0.38 / 0.26 | 1.5 / 1.6 | 0.64 / 0.95 | 0.40 / 0.69 | 1.6 / 1.4 |
| entropy | 1.35 / 0.67 | 1.27 / 0.64 | 1.1 / 1.1 | 2.09 / 2.27 | 2.15 / 2.56 | 1.0 / 0.9 |
| loop filters (CDEF / deblock) | 2.15 / 0.32 | 0.86 / 0.24 | **2.5** / 1.3 | 2.68 / 0.53 | 1.02 / 0.44 | **2.6** / 1.2 |
| intra | 0.07 / 0.05 | 0.04 / 0.01 | – | 0.08 / 0.04 | 0.05 / 0.02 | – |
| memory (libc copies, borders, alloc) | 1.38 / 0.48 | 0.68 / 0.43 | **2.0** / 1.1 | 1.52 / 0.53 | 0.65 / 0.35 | 2.3 / 1.5 |
| pre-analysis | 0.74 / 0.70 | 0.33 / 0.35 | 2.2 / 2.0 | 0.71 / 0.74 | 0.36 / 0.40 | 2.0 / 1.9 |
| glue (mode decision, codec) | 3.59 / 3.27 | 2.64 / 2.89 | 1.4 / 1.1 | 3.82 / 4.01 | 2.79 / 3.75 | 1.4 / 1.1 |
| **total** | **17.23 / 9.08** | **8.87 / 6.66** | **1.94 / 1.36** | **19.40 / 12.91** | **10.24 / 10.53** | **1.90 / 1.23** |

c6a (ms/frame) chart AV1 / H.264 3.75 / 2.53, lens 4.38 / 3.81; its shares sit between c8a and the Jetson
(e.g. ME/SAD 10.5 % of AV1 on c6a, 5.1 % c8a, 14.8 % Jetson).

**Reading.** Scalar code (entropy, glue) takes about the same cycles per frame on the A78AE as on Zen 5
(ratio 0.9-1.4); the SIMD kernels take 2-5x the cycles. H.264 Veryfast spends 43-49 % of its Jetson cycles in
scalar entropy and glue, AV1 Veryfast 29-30 %: AV1 does more of its work in kernels, and its kernels
(MC, CDEF, AV1 transforms, 32-wide variance) are the ones with the largest Arm/Zen 5 ratios. If every AV1
family scaled as H.264 does as a whole (1.36 chart, 1.23 lens), Jetson AV1 would be 12.1 (chart) / 12.6
(lens) Mcycles per frame instead of 17.2 / 19.4: the Arm-specific excess is 5.2 / 6.8 Mcycles per frame,
30-35 % of the Jetson AV1 encode.

**Kernels** (Mcycles per frame Jetson / c8a, chart; `kernels.py`) and the checkasm view (Jetson NEON
ns/call against the PC's AVX2 ns/call, `nc-checkasm --bench`; over all 1016 kernel/size pairs the median
NEON/AVX2 ratio is 3.17, quartiles 2.31-4.25; Jetson checkasm build `targets/jetson-checkasm` 12:16,
PC build `targets/border-trait` 08:01, both near head; PC not a quiet machine, ns approximate):

- AV1 MC (`mc::av1_neon::{put,both,vertical}`, all widths): 1.29 / 0.26, **5.0x** (H.264 MC 1.9x).
  checkasm: `av1_predict_2d` / `av1_smooth_2d` 16x16-64x64 NEON/AVX2 8.0-8.9, `av1_predict_h` 32x32 /
  64x64 7.5 / 8.5, `av1_sharp_2d` 6.7-7.6: the widest outliers in the whole bench. NEON 2-D is only
  4.6-6x its scalar reference at 32-64 wide. Code (read, d40f86b3): the NEON kernels step 8 output
  pixels at a time at every width (`LANES` = 8, also the whole-pel copy), the horizontal dot products
  span all 8 taps; the AVX2 kernels filter 16 outputs per vector, AVX-512 32, and x86 has the
  active-taps `put_taps` path. Why the NEON 2-D path is 8x slower than AVX2 per call: not known yet
  (test: per-pass counts of `put`/`both` on the Jetson, the 2-D kernel at 32x32 under `perf annotate`).
- CDEF (filter + direction): 1.81 / 0.56, **3.2x** (`block8_interior` 0.84, `block4_pair` 0.48,
  `find_dir` 0.44 vs 0.10 = 4.2x). checkasm: `cdef_find_dir` 4.5, `cdef8_strided_both` 4.3, filter
  8x8 3.6-4.1, 4x4 2.1-2.4. The NEON filter is the generic 16-bit filter on 8 lanes
  (`cdef/neon.rs`); the AVX-512 one is dav1d's byte `vpermb`/VNNI graph. H.264 deblock is 1.3x.
- AV1 forward transforms (`neon_forward::narrow_columns<32,16>` 0.52, `forward_32_low` 0.24,
  `forward_16`, 64 rows): 1.46 / 0.44, **3.3x**; inverse 0.42 / 0.23, 1.9x. checkasm: inverse
  DCT 16x32 / 32x16 / 32x32 6.9 / 6.1 / 5.3, forward 32x32 2.9, 16x16 3.2. H.264 transforms 1.0-1.8x.
- `variance<32/64>` (diff, distortion of the 32x32+ inter blocks): 1.08 / 0.31, **3.5x** against the
  AVX-512 kernel; checkasm 32x32 NEON/AVX2 2.38 (below the median, so the gap is AVX-512 width, not a
  weak NEON kernel). H.264 uses `variance<16>`, 2.1x.
- Sub-pel variance (search): 0.40 / 0.20, 2.0x; checkasm 32x32 / 64x64 7.5 / 7.9 (sub_pixel_variance
  is 20x its scalar, still an outlier against AVX2).
- SAD and search grids: 1.71 / 0.69, 2.5x; H.264's 1.07 / 0.32 = 3.3x: shared kernels, worse for
  H.264. `sad_x4` 64x64 6.0, `sad` 64x64 4.4 (NEON 1.6-2.3x scalar at 64 wide).
- libc copies: Jetson `__memcpy_generic` 0.82 + `__memset_generic` 0.27 Mcycles/frame (AV1 chart; H.264
  0.23 + 0.18). x86 border extension uses `border_store::avx2` (non-temporal stores); other ISAs fall back
  to `copy_from_slice` / `fill` (`border_store/mod.rs`), i.e. libc. Callers on the Jetson (pcsample
  link register, crowd, AV1): `CdefSource::fill_rows_to` 1.8 % of samples (AV1 only), `yuv::read_frame`
  1.8 % (H.264 1.0 %; harness input), `Plane::extend_border_rows_with` 0.8 % (H.264 1.0 %),
  `ReferencePool::finish` 0.5 % (H.264 0.9 %). checkasm `copy_plane` 1280x8 NEON 1.0x scalar, 4.3x
  the AVX2 time. Why AV1's read_frame copy is larger than H.264's: not known yet.
- Quantise: 0.59 / 0.43, 1.4x: not a cause.
- Not causes: intra (< 0.1 Mcycles/frame), entropy and glue (scalar, ~1x).

**Ranked by Jetson cycles recoverable** (excess over H.264's Arm/Zen 5 scaling, chart / lens, Mcycles
per frame of 17.2 / 19.4; an AV1 kernel at H.264's ratio):

1. AV1 MC, NEON put/prep 2-D and horizontal paths: **0.94 / 1.17** (5.5-6 %); checkasm 7.5-8.9x AVX2.
2. CDEF filter + find_dir: **1.04 / 1.40** (6-7 %); `find_dir` alone 0.30 / 0.38.
3. AV1 forward transforms (narrow 8-lane columns, 32/64 sizes): **0.86 / 0.79** (4-5 %); inverse
   32-sizes 0.11 / 0.22.
4. SAD / search grids: **0.77 / 0.91** (4.5 %), shared with H.264 (which loses as much in ratio).
5. `variance<32/64>`: **0.66 / 0.72** (4 %); NEON is not narrow against AVX2 here, the x86 gain is AVX-512.
6. libc memcpy/memset on the paths x86 covers with AVX2 kernels or non-temporal stores (borders, CDEF source
   rows): **0.34 / 0.49** (2-2.5 %).
7. Sub-pel variance: 0.13 / 0.25; quantise 0.00 / 0.14.

Together 4.9 / 6.1 of the 5.2 / 6.8 Mcycles per frame excess. All are kernel width or kernel structure
on NEON, none is AV1-only scalar code. AV1-only work H.264 does not do (CDEF, larger transforms) shows up
because its NEON kernels scale badly, not because it is scalar. No fix was tried here; the kernels go to
the kernel agent.

### Why instructions don't turn into cycles

2026-11-18, completed before further NEON optimisation. The MC change removed
instructions from a small part of the encode while leaving its main memory
traffic and frontend work substantially unchanged. This is a mixed cache,
execution and frontend limit, not evidence that the whole encoder saturates DRAM.

**Method.** Frozen shared-copy baseline 22f9a3b44 and fractional-MC source
55718b130, the same release binaries used for the preceding five-pair MC
measurement. AV1 and H.264 Veryfast on lowlight_city_night and crowd_mot17_09,
150 frames at 1280x720, chart QP AV1 165/198 and H.264 39/43, temporal layers 1.
Core 3 fixed at 1.728 GHz, exclusive `jetson-timed.sh`, five rotated paired
rounds after one warmup. Eight six-event PMU groups avoid multiplexing: every
counter was scheduled 100% of its run. Output/reconstruction go to `/dev/null`.

**PMU limits.** MIDR `0x410fd421` is A78AE r0p1. Arm erratum 2446531
misattributes frontend/backend *slot* events on that revision; those events
are not used. Cycle-stall events remain the coarse breakdown. Total stalled
slots and retired/speculative operations close to six slots per cycle, but
a reliable frontend/backend slot split is unavailable. No SPE device is
exposed, and there are no separate dependency-only or store-buffer-full
counters in this core's event set: read/write accesses and write-allocate
refills are traffic indicators, not direct stall-cycle measurements.
[Arm PMU definitions](https://support.arm.com/documentation/101779/0002/Debug-descriptions/Performance-Monitoring-Unit/PMU-events),
[Arm erratum 2446531](https://documentation-service.arm.com/static/682222e90aae2a5d8f0446c4?token=).

| Clip | Frozen point | Mcycles/frame | IPC | Backend cycles | Memory-backend cycles | Frontend cycles |
|---|---|---:|---:|---:|---:|---:|
| lowlight_city_night | av1_before | 15.70 | 2.05 | 35.0% | 21.9% | 11.1% |
| lowlight_city_night | av1_after | 15.46 | 2.03 | 35.3% | 21.8% | 11.0% |
| lowlight_city_night | h264_after | 9.24 | 2.49 | 27.6% | 16.4% | 7.7% |
| crowd_mot17_09 | av1_before | 18.73 | 2.12 | 31.4% | 18.1% | 11.5% |
| crowd_mot17_09 | av1_after | 18.71 | 2.09 | 31.8% | 18.2% | 11.6% |
| crowd_mot17_09 | h264_after | 10.42 | 2.37 | 29.5% | 18.7% | 8.0% |

These are cycle ratios from the same PMU group; they are not additive slot
categories. AV1 after the port has L2 refill/access ratios of about 19–20%,
against H.264's 9–10%. Instruction-cache refills are about 6.1–6.7 per thousand
retired instructions for AV1, versus 1.9–2.4 for H.264. TLB-walk rates are
roughly 0.24–0.30 per thousand, without a large codec difference. The MC port
barely changes data-cache miss rates or absolute memory-stall work. These
counters alone do not identify buffers or prove a DRAM-bandwidth limit.

Across all eight groups (40 paired observations per clip), the median MC
cycle change is lowlight -0.53% / crowd +0.07%; instructions -2.33% / -1.48%.
The cycle result is small and variable, consistent with the earlier whole
measurement. The port's combined MC text footprint shrank from 112,184 to
94,760 bytes; a larger MC binary is not the explanation.

**Where the stalls are.** Two native profiles per codec/clip sampled cycles,
memory-backend stalls, all backend stalls, frontend stalls and L1D/L1I refills
at 999 Hz, on the same locked core. Shares below weight samples by their
recorded event periods; each column has its own denominator. Sampling can skid,
so these identify hot functions, not precise faulting loads or stall causes.

| AV1 after MC, self attribution | Lowlight cycles | Crowd cycles | Lowlight memory-stall samples | Crowd memory-stall samples |
|---|---:|---:|---:|---:|
| glibc memcpy | 8.4% | 7.1% | 23.8% | 22.6% |
| ordinary variance, width 32 | 6.2% | 5.1% | 16.9% | 15.6% |
| SAD 8x8 quadrant row | 3.3% | 2.4% | 8.1% | 8.2% |
| all fractional-MC family functions | 4.7% | 4.3% | 3.9% | 4.5% |

Before MC, that family's cycle shares were only 5.1% / 3.7%. A substantial
per-call improvement therefore has a small whole-encode ceiling, and the
removed instructions do not remove most cache misses. The sampled MC cycle
shares themselves fluctuate: they do not establish a measured cycle win.
Other backend stalls also remain, including the serial range-coder work;
the available counters cannot assign the residual exactly to dependencies,
execution ports or stores. Frontend-stall/L1I samples concentrate in
`code_block`, coefficient writing, `code_plane`, mode choice and transform
transitions. Optimising their instruction working set and call/glue work can
still help; an isolated filter's instruction count is not a whole-core model.

**Which buffers.** Sampled link-register addresses resolve glibc copy callers
against the exact PIE binary's symbol table. Among AV1's sampled libc
copy/clear memory-stall periods, reconstruction output accounts for 36–39%,
CDEF source-row staging 29–32%, input reading 17–18%, and picture/plane border
extension about 10–12%. These are predominantly frame-row passes. CDEF staging
copies unfiltered reconstructed rows before in-place filtering; it is distinct
from the filter's small block-local scratch. The reconstruction output is
`--display-recon /dev/null`: no YUV file is written, but the CLI still copies
rows into its buffered writer. That is harness/output overhead, not a reason
to redesign prediction scratch. H.264 has the same I/O overhead (roughly
58–62% of its libc copy/clear memory-stall periods is reconstruction output).

SAD and variance account for another substantial share of load stalls and
L1D refills. Their inputs are source/reference or prediction windows; these
samples do not distinguish those inputs or supply a physical memory address.
Thus reference-window locality and repeated block evaluations remain useful
targets, but a claim that a particular reference buffer saturates DRAM would
need further address-level evidence. Neither the last-level cache event
(which can include peer-cache refills) nor this board's available tegrastats
output supplies DRAM bandwidth utilisation. TLB walks are a secondary cost,
not the dominant codec difference.

**Decision.** Kernel speed can still pay off where cycles are actually spent:
reference-first SAD/search and variance comparisons are the next gate. Avoid
another fractional-MC rewrite on the strength of instruction counts alone.
Frame-pass traffic and AV1's larger frontend working set survive that rewrite;
small hot scratch buffers have not been identified as the main bottleneck.
Keep output-copy costs visible when interpreting end-to-end measurements.

Raw counters, binary hashes, PMU metadata, native profiles, weighted symbol
attribution and resolved libc callers:
`~/nanocodec-data/work/astra-evidence-kernels-20261118/`.

**Cache fixes, 2026-11-18.** The diagnosis above led to two exact changes.
CDEF's nominal line buffer used to retain every copied row, and the AV1 encoder
never dropped old bands. It now physically reuses a bounded rolling source,
including the original two-row halo. At 720p the shared three-plane live source
falls from 1,382,400 to 133,120 bytes; full-picture strength-search snapshots
can still retain their allocated capacity. Both sample widths and AV1/AV2
encode/decode use the same storage. This changes storage, not filter arithmetic.

Raw I/O now scatters input directly into visible picture rows and presents
byte output as frame-wide vectors. The CLI replay reader forwards vectored
reads; encoder reconstruction and cropped decoder output share the same
partial/interrupted-write loop. This avoids repeated buffered row copies on
large frames. Kernel vector limits can leave a buffered tail, so it does not
promise zero copies. The existing little-endian u16 conversion remains.

The following are *separate* comparisons, five alternating pairs per PMU
group, two groups per point, fixed core 3 under the exclusive timing lock.
Each uses 150 frames and the shipped preset's temporal settings, unlike the
forced-T1 diagnosis above. Every compared stream hash matched. Negative is
less CPU work; do not add the columns to claim a measured combined result.

| Clip | Preset | CDEF only, user cycles | CDEF only, total task-clock | I/O only, total task-clock | I/O with reconstruction, total task-clock |
|---|---|---:|---:|---:|---:|
| lowlight_city_night | AV1 Veryfast | -1.48% | -1.37% | -1.30% | -4.69% |
| crowd_mot17_09 | AV1 Veryfast | -1.22% | -1.04% | -1.63% | -3.08% |
| lowlight_city_night | AV1 Faster | -1.42% | -1.40% | not measured | not measured |
| crowd_mot17_09 | AV1 Faster | -0.24% | -0.33% | not measured | not measured |
| lowlight_city_night | H.264 Veryfast | not applicable | not applicable | -1.96% | -6.05% |
| crowd_mot17_09 | H.264 Veryfast | not applicable | not applicable | -3.30% | -6.12% |

CDEF's instruction changes stay between -0.11% and +0.02%. With reconstruction
omitted, L2 refills fall 1.3–6.9%; memory-stall events improve on three of four
points, but crowd Faster worsens 3.2%. With reconstruction, individual memory
counters are mixed even where cycles improve. This is an observed cache-locality
gain, not a claim that every cache counter falls. I/O is judged by task-clock
including kernel time, independently cross-checked with child user+system CPU
time; user-only hardware cycles would overstate its gain.

One public prepared-720p FourPeople AV1 stream, 90 frames, five paired whole
decodes with `--discard 1`, improves 12.71% in user cycles / 12.51% in total
task-clock from coefficient-only control to the cache/I/O bundle; all 90 frame
hashes match. Instructions rise 0.35%. This is one stream, not a decode-chart
claim. The frontend pressure identified above remains: these fixes do not
establish an instruction-cache improvement.

Receipts are `perf-cdef/`, `perf-io/`, `decode-cache/`, their metadata/hashes,
and `cache-*-analysis.json` in the round directory. The complete round and
correctness receipts are in [the round handoff](astra-kernels-20261118.md).

### Validation against dav1d (Jetson)

2026-11-17. The ranking above compares Jetson NEON with Zen 5 AVX-512 / AVX2, which mixes kernel quality
with vector width. This checks each kernel against dav1d 1.5.4's aarch64 assembly (BSD) on the same core.
Work dir on the board: `~/nanocodec-data/work/dav1d-validate/`.

**Method.** Jetson core 3, 1.72 GHz, under `jetson-timed.sh`. Ours: release build of variance-integration
f599d3867, NEON tier (with the dot-product row filter the board detects). Inverse transforms from
`nc-checkasm --bench --isa neon`. MC from a scratch bench (`mcbench/`, `Dsp::predict_samples` /
`predict_compound_samples`, nc-checkasm's timer: 20 ms calibrated, best of 5), because nc-checkasm has
no V-only, copy or prep cases at these sizes. Its HV numbers match nc-checkasm's `av1_predict_2d` /
`av1_sharp_2d` (32x32: 1767 against 1768 ns). dav1d: a wall-clock C harness (`dav1dwall.c`, same timer)
that calls dav1d's exported NEON and NEON-dotprod functions from its `libdav1d.a`, for square
w x w blocks at fractions 5/16 (x) and 9/16 (y). For the transforms, "full" means all 32x32 coded
coefficients (eob = max) and "dc" means eob 0.

**dav1d's checkasm misreports ns on this board.** Its ticks are user CPU cycles (PERF_COUNT_HW_CPU_CYCLES,
1.72 GHz), but checkasm 1.2.0 calibrates 1.18-1.22 ns/tick, so its ns column is about 2.1x too high
(32x32 full IDCT: checkasm 4404 ns, 3607 ticks; wall clock 2094 ns = 0.58 ns/tick). Compare checkasm
ticks or wall clock, never its ns column. Its stock MC bench also averages heights from 2 to 4w with
random fractions, and benchmarks no smooth filter. The sub-size transform rows below are checkasm ticks
x 0.580 (the harness-to-ticks factor at 16/32/64 full: 0.583 / 0.580 / 0.578).

**MC** (ns/call; put = 8-bit pixels out; prep = AV1 compound i16 intermediate, dav1d `prep` / our
`predict_compound`. Smooth times are the same as regular within 1 % on both sides, so they are left
out. dav1d dispatches dotprod on this core, but for V its plain NEON is faster, so the bar is the faster
of the two. Ratio = ours / bar):

| kernel | ours | dav1d dotprod | dav1d NEON | ratio | verdict |
|---|---:|---:|---:|---:|---|
| put copy 8x8 / 16 / 32 / 64 | 27 / 42 / 77 / 178 | 7 / 13 / 51 / 175 | 8 / 13 / 51 / 178 | 3.7 / 3.2 / 1.5 / 1.0 | worth work below 64 |
| prep copy 8x8 / 16 / 32 / 64 | 26 / 57 / 176 / 714 | 8 / 16 / 60 / 227 | 8 / 16 / 59 / 226 | 3.3 / 3.5 / 3.0 / 3.2 | worth work |
| put regular H 8 / 16 / 32 / 64 | 55 / 177 / 673 / 2675 | 32 / 120 / 478 / 1915 | 46 / 159 / 626 / 2436 | 1.7 / 1.5 / 1.4 / 1.4 | worth work |
| put regular V 8 / 16 / 32 / 64 | 52 / 169 / 627 / 2467 | 40 / 146 / 573 / 2275 | 34 / 131 / 518 / 2072 | 1.5 / 1.3 / 1.2 / 1.2 | borderline |
| put regular HV 8 / 16 / 32 / 64 | 144 / 478 / 1767 / 6842 | 100 / 357 / 1344 / 5202 | 122 / 424 / 1592 / 6178 | 1.4 / 1.3 / 1.3 / 1.3 | worth work |
| put sharp H 8 / 16 / 32 / 64 | 49 / 171 / 667 / 2668 | 33 / 120 / 477 / 1914 | 54 / 197 / 767 / 3025 | 1.5 / 1.4 / 1.4 / 1.4 | worth work |
| put sharp V 8 / 16 / 32 / 64 | 68 / 221 / 850 / 3341 | 40 / 145 / 573 / 2274 | 42 / 169 / 670 / 2678 | 1.7 / 1.5 / 1.5 / 1.5 | worth work |
| put sharp HV 8 / 16 / 32 / 64 | 160 / 554 / 2053 / 7920 | 121 / 430 / 1617 / 6266 | 169 / 580 / 2146 / 8228 | 1.3 / 1.3 / 1.3 / 1.3 | worth work |
| prep regular H 8 / 16 / 32 / 64 | 51 / 162 / 613 / 2424 | 30 / 112 / 445 / 1788 | 40 / 142 / 542 / 2192 | 1.7 / 1.4 / 1.4 / 1.4 | worth work |
| prep regular V 8 / 16 / 32 / 64 | 54 / 173 / 634 / 2479 | 37 / 140 / 547 / 2166 | 34 / 129 / 517 / 2071 | 1.6 / 1.3 / 1.2 / 1.2 | borderline |
| prep regular HV 8 / 16 / 32 / 64 | 139 / 460 / 1700 / 6565 | 100 / 358 / 1358 / 5314 | 120 / 421 / 1588 / 6163 | 1.4 / 1.3 / 1.3 / 1.2 | worth work |
| prep sharp H / V / HV 32x32 | 606 / 844 / 1984 | 445 / 547 / 1640 | 690 / 669 / 2142 | 1.4 / 1.5 / 1.2 | worth work |

**Inverse DCT_DCT + add** (ns/call):

| kernel | ours | dav1d | ratio | verdict |
|---|---:|---:|---:|---|
| 16x16 full | 467 | 412 | 1.13 | not |
| 32x32 full | 2564 | 2094 | 1.22 | borderline |
| 64x64 full (32x32 coded) | 6953 | 6763 | 1.03 | not |
| 16x16 / 32x32 / 64x64 DC only | 42 / 84 / 257 | 35 / 98 / 381 | 1.23 / 0.86 / 0.67 | not |
| 32x32, nonzero in top-left 8x8 / 16x16 | 975 / 1329 | 1301 / 1566 | 0.75 / 0.85 | not (ours faster) |
| 64x64, nonzero in top-left 8x8 / 16x16 | 4156 / 5578 | 5069 / 5639 | 0.82 / 0.99 | not |

dav1d's sub-size rows use its own eob classes (nonzero within the top-left 8k x 8k), which are close to,
but not exactly the same as, our `av1_inverse_dct_add_sparse` limits.
Ours depends on the data and dav1d's does not: our NEON inverse runs 16-bit lanes and falls back to a
wide path when a range probe fails (`txfm/narrow_inverse.rs`). nc-checkasm's `av1_inverse_full_low32`
case (dense coefficients of up to +-2048) takes 6135 ns at 32x32 and 23615 ns at 64x64, 2.4x and 3.4x the
forward-transform-coefficient case above. How often real encodes take the wide path is not known yet
(test: count fallbacks over a chart encode).

**CDEF** (measured by Astra on the same board; copied here, not re-measured):

| NEON kernel | ours ns | dav1d ns |
|---|---:|---:|
| direction search | 75.9 | 101.1 |
| 8x8 both | 200.5 | 243.9 |
| 8x8 primary | 77.2 | 100.1 |
| 8x8 secondary | 119.6 | 153.3 |
| 4x4 both | 73.8 | 72.3 |
| 4x4 primary | 38.3 | 30.7 |
| 4x4 secondary | 50.8 | 47.1 |

Ours is 18-25 % faster at direction search and 8x8, and 2-25 % slower at 4x4. Not worth work.

**Reading.** Measured against dav1d on the same core, our AV1 NEON MC filters are 1.2-1.7x slower, not
the 7.5-8.9x the AVX2 comparison suggested: most of that gap is vector width. The largest measured
ratios are the whole-pel copies (put below 64 wide, and prep at every width: 3-3.7x) and the horizontal
and sharp vertical passes at 8-16 wide (1.5-1.7x). Inverse transforms are within 1.22x of dav1d (32x32
dense), or faster when sparse. CDEF is already ahead of dav1d. Not compared: forward transforms and the
encoder-only SAD / variance kernels, because dav1d has no equivalent (libvpx/libaom NEON would be the
yardstick there).

## Beyond veryfast (fast-front, 2026-11-25)

Owner job: move the weakest points of our front against the references' front in the BP-3.13
benchmark (build 889309c99, c8i.2xlarge, BD-J against x264 medium). Nothing landed: no
parameter change gave a front gain on held-out clips. Data: `~/nanocodec-data/scratch/fast-front/`
(`gap.py` front against front per view, `vc1k.py` point-by-point family comparison, `prof/`),
`~/nanocodec-data/tuning/sens-av1-veryfast-2026-11-25/`, `tuning/sf-av1-superfast.sqlite`,
`~/nanocodec-data/work/fast-front/` (quick screens and CPU A/B).

**The gap (speed Mpx/CPU-s / BD-J; the references' front interpolated in log speed).**

| view | where we are behind or absent |
|---|---|
| "ours" CBR | above 252 only H.264 veryfast (288 / -8.3); nothing above 288 (openh264 362 / +27.8, x264 ultrafast 394 / +79). At SVT M13 (252 / -8.8) we have H.264 faster (252 / -12.6); AV1 veryfast (217.5 / -24.6) is 0.95x M12's speed |
| "ours" Fixed QP | nothing competitive above 218: SVT M13 240 / -2.3 and M12 220 / -7.8 against AV1 veryfast 217.7 / -22.5; H.264 veryfast 220 / +21.1 is 29 points behind the references' front at its speed |
| VC-1K CBR | the worst view: at M13 (247 / -24.0) our front is 17.6 points behind (H.264 faster 265 / +9.5; AV1 veryfast 227 / -30.1 is 0.92x its speed); M11 (182 / -36.6) leads our front by 0.9; elsewhere we lead by 0.6-4.3 |
| AOM-CTC CBR | at M13 (235 / -21.2) only H.264 above it (251 / -14.4); AV1 veryfast 220 / -32.4 |
| AOM-CTC Fixed QP | nothing of ours above 194 (AV1 veryfast 193.5 / -20.4 against M13 195 / -2.8) |

Ranked: (1) no AV1 / HEVC / VP9 point at or above M13's speed (every view; worst on VC-1K and
Fixed QP); (2) H.264's fast rungs at Fixed QP; (3) VC-1K's middle range, where SVT is level.

**VC-1K against SVT M13 at the same targets** (398 points, AV1 veryfast minus M13): bytes
-2.0 %, PSNR-Y -0.07 dB, VMAF -0.22, CPU x1.11. Our key takes 7.8 % of the stream's bytes
against 1.4 %; frame 0 is +7.2 dB, the last 30 frames -0.39 dB and -1.7 VMAF. CPU ratio by
motion class: slow x1.17, medium x1.09, fast x1.06 (dark x1.21): SVT gains most on quiet
footage. On the "ours" view the same comparison gives key 12.6 % against 2.2 %, last 30
frames -1.02 dB / -0.2 VMAF, CPU x1.13. The key's share is first-key rate control's (branch
`first-key`).

**Where AV1 veryfast's time goes** (callgrind, gate build, 720p, benchmark flags, CBR 800,
four quick clips; share of a P frame): analysis 11-19 % (motion search 5-13 %), planner 6-7 %,
mode decision 17-26 %, block coding 31-41 %, in-loop filters 10-19 % (almost all CDEF;
`cdef::choose_superblocks` 6.7-12.2 % of a 61-frame encode), frame end 3-4 %. The key costs
11-12 P frames (bodycam 4.6): 6.8-7.5 % of a 150-frame encode, against 2.2 % for HEVC faster,
2.0 % for H.264 veryfast and 4.4 % for VP9 veryfast; half of it is `KeyPlanner::plan_node`
(`planner.intra_plan` 2).

**A faster rung from parameters: no.** One-sided sweep of 36 levers
(`eval/tune_spaces/sf-av1-veryfast-sens.txt`, 16 clips, single-point J, callgrind): nothing
better than 0.23 % J per 1 % CPU, and those are small (search window half-width 2: +0.50 % /
x0.978; seed gate 0.3: +1.27 % / x0.979; 32x32 minimum on base frames: +1.21 % / x0.980;
`planner.intra_plan` 1: +1.55 % / x0.984). What SVT drops at this speed costs us far more:
per-superblock CDEF off +16.4 % / x0.976, base-frame deblocking off +4.5 % / x0.984, the
light settings on base frames +7.0 % / x0.966. A 13-term search at CPU <= 0.84x
(`sf-av1-superfast.txt`, 30 trials, $0.17) never got below x0.889 (J +30 %); its best trades
were x0.956 at +1.5 % and x0.927 at +3.5 %. Held out (`nceval.quick`, draw 2026-11-25):

| candidate | L1 J (n 24) | probe 1/150, 1/300 | CPU |
|---|---|---|---|
| core: window 2, static zero vector, seed gate 0.18 | +1.25 % [+0.96, +1.63] | +2.31 %, +1.85 % | cycles -2.1..-2.9 % c8i, -3.5..-3.9 % c8g |
| S1: core at seed 0.3 + window exit 2, 2 cheap vectors, 1 NEARMV, 32x32 minimum | +5.34 % [+3.41, +8.01] (bodycam +15.8 %) | +5.69 %, +5.33 % | callgrind x0.927 |

The core is neutral at veryfast's front slope (k 0.57); S1 trades about 1:1. The chord from
AV1 veryfast to H.264 faster is 1.07 % J per 1 % CPU, so neither is a rung.

**CDEF reuse (branch `fast-front-cdef-reuse`, not landed).** The local search period reuses
little because a changed luma candidate (it follows the frame quantizer) forces a search;
`av1.cdef_local_candidate_search` 0 removes that. Instructions, 61 frames: CBR -0.4 / +0.2 /
-0.5 / +0.6 %, with period 16 -2.0 / +3.6 (stream drift) / -2.7 / -0.7 %; fixed QP -1.3 /
-3.6 / -0.2 / -0.7 % and -2.6 / -7.5 / -0.8 / -1.5 %. The reuse path filters nearly as much
as the search. Not applying CDEF in the encoder on frames nothing references: -1.8 % mean
(-0.2..-4.3 %), streams identical; not worth the split.

**What is left.** The range above 220 needs code speed in block coding and mode decision at
veryfast's decisions (the two are 50-65 % of a P frame), or a cheaper CDEF application; the
parameters are spent. The key frame (7 % of a 150-frame AV1 veryfast encode) is the one
stage three times dearer than the other codecs'.

## Exact code speed (fast-code, 2026-11-25)

Owner job: the range above 220 Mpx/CPU-s needs code speed; make the AV1 fast rungs faster with
exact changes (target 5 % of AV1 veryfast's whole-encode instructions). Result: **-1.65 %**
(streams identical, 387/387 `preset_identity`); the profile holds no larger exact redundancy.
Data: `~/nanocodec-data/scratch/fast-code/prof/` (`prof.sh`, `run.sh`, `agg.py`, `fdiff.py`,
`lines.py`, `cmp.py`), callgrind files in the worktree's `remote-out/prof0..4`.

**Method.** x86 callgrind (AVX2 tier: valgrind has no AVX-512), `--profile profiling`
(release + debug info), 720p, 150 frames, one key, CBR 800 with the benchmark's flags
(`nceval.fairness.own_conditions`: 1 s buffer, peak = target, strict buffer, key cap 1.0,
first-key lookahead off, hold off, no encoder info), four quick clips (crowd, bodycam, pan,
lowlight). P frame = (150-frame run - 1-frame run) / 149. glibc's `rep movsb` / `rep stosb`
are counted per byte by callgrind, so copies and fills above 2 KiB weigh more there than in
time.

**Where AV1 veryfast's instructions go** (crowd; base b2c7dba4d). Whole encode 6.02 G: key
400 M (6.6 %), P 37.7 M a frame.

| P frame, inclusive | share |
|---|---|
| block coding (`encode_block`): `code_plane` 22.7 % (forward transform 5.6, quantise 3.4+, prediction 3.2, inverse 2.3), coefficient writing 5.3 | 33.2 % |
| in-loop filters: CDEF 17.2 (8x8 kernel 6.3, 4x4 pairs 3.2, directions 1.5, glue 4.7), deblock 2.2 | 19.6 % |
| mode decision (`choose_inter_mode`): measurements 6.1, seed refinement 3.7, mode bits 2.4, vector stack 2.0 | 15.5 % |
| analysis: motion search 9.7, pre-analysis 3.3, global fit 0.6, still / noise / seeds 1.6 | 15.5 % |
| planner | 6.1 % |
| frame end (range coder run) 2.8, feedback (luma MSE 1.2, reuse 0.5) 1.6, per-frame scans and copies about 3 | 7-8 % |

Self cost is flat: the largest function is 6.3 % (CDEF 8x8), no source line above 0.4 %.
Kernels checked against their minimum per sample (variance 32-wide 16 instructions a row,
quantiser 18 per 8 coefficients in 32-bit lanes, CDEF 8x8 about 790 a block): only the
quantiser has room (below).

| key frame, inclusive | share |
|---|---|
| planning (`KeyPlanner::plan_node`): 17.8 k nodes costed for 5.8 k leaves; `residual_cost` 39.4 (coefficient cost walk 14.5, quantise 6.1, transforms, gain), DC value 4.8 | 45.8 % |
| coding: mode choice 13.9 (four modelled candidates on the 51 % of leaves past the flat gate), `code_block` 22.9 (coefficient writing 8.9) | 38.5 % |
| CDEF 6.0, deblock 2.8, frame end 3.6 | 12.8 % |

Why the key costs 11-12 P frames against HEVC's 3: nothing is repeated; it is the full
bottom-up plan (every node of every superblock down to 8x8, three planes, each a transform,
quantisation and coefficient cost walk), 46 % of the key. No re-codes under the strict buffer
on these clips (one `code_picture` call per frame).

**Landed** (instructions; P = per P frame, whole = 150-frame encode, mean of four clips):

| change | AV1 veryfast | other rungs | commit |
|---|---|---|---|
| planner margins boxed (an empty 2.7 KiB slot was moved three times per superblock) | P -0.56 % | HEVC faster -0.49 % whole, VP9 veryfast -0.53 % | 79b655eb2 |
| coded skip share only when the filter decision reads it (AV1 walked every 4x4 cell) | P -0.30 % | AV1 only | 4ecdf954e |
| `dc_value` on one window | key -0.77 % | AV1, AV2 keys | e85ba04dd |
| unreferenced frames: no saved CDF set, no border extension | P -0.34 % | H.264 veryfast -0.11 % | 766f51de6 |
| last frame's 16x16 seed vectors rescaled on read | P -0.35 % | H.264 veryfast -0.27 % | 1eb8963df |
| planner's measurer set up on first use | P -0.1 % | within 0.02 % | 16223df9e |
| scene detector's inter SAD sum as integers | P -0.11 % | every rung -0.09..-0.13 % | 1b9d4809d |
| **all** | **whole -1.65 %** (P -1.71, key -0.77) | AV1 faster -0.89, H.264 veryfast -0.51, HEVC faster -0.58, VP9 veryfast -0.62 % whole | |

**On the timing machines** (`aws_cpu_ab.py`, the first six commits against b2c7dba4d, CBR 800,
150 frames, four quick clips, 5 interleaved rounds; cycles with the 95 % interval, then
instructions; run `~/nanocodec-data/work/cpu-ab/run-20261125-064411-271204`):

| rung | c8i.2xlarge (Granite Rapids, AVX-512) | c8g.2xlarge (Graviton 4) |
|---|---|---|
| AV1 veryfast | -2.15 % [-2.25, -2.05], -1.39 % | -1.64 % [-2.53, -0.73], -1.61 % |
| AV1 faster | -1.03 % [-1.15, -0.91], -0.70 % | -1.62 % [-2.28, -0.96], -0.94 % |
| H.264 veryfast | -0.37 % [-0.50, -0.23], -0.35 % | -0.63 % [-1.15, -0.11], -0.45 % |
| HEVC faster | -0.41 % [-0.73, -0.08], -0.37 % | -0.92 % [-1.55, -0.28], -0.59 % |
| VP9 veryfast | -0.40 % [-0.62, -0.18], -0.37 % | -0.92 % [-1.42, -0.42], -0.59 % |

No rung is slower on either CPU. The scene detector's sum (1b9d4809d) is not in this run.

**Exact, not done** (callgrind share of an AV1 veryfast P frame):

- Per-frame parameter parsing (`Av1Params` / `DecisionParams::from_overrides` from the
  override map for each frame's role): 0.27 %. Needs a cache keyed on the override set.
- CDF set copies (`clone_from` and `saved()` build a 35 KiB temporary and move it): 0.19 %,
  about 0.07 % in time. Needs field-wise in-place copies.
- `ModeInfoGrid::clear` at frame start: 0.31 %. Exact only if no cell is read before it is
  written in the frame (the vector-list scans above-right); not proven.
- 16-bit-lane quantiser (the kernel widens to 32 bits; 3.4 % of a P frame, perhaps a third
  off): a restructured kernel in four tiers whose exactness needs a proof for numerators
  past 16 bits.

**Stream-changing, for the coordinator** (key frame; instruction shares of the AV1 veryfast
key, which is 6.6 % of a 150-frame encode):

- Key plan priced with the linear or modelled coefficient rate instead of the CDF walk
  (`av1.key_linear_rate_eob_share`, 0 today; `KEY_LEVEL_RATE`): the walk is 14.5 % of the
  key (1.0 % of the encode).
- Key plan without the chroma planes (two of the three `residual_cost` calls a node):
  about a third of planning, 15 % of the key (1.0 % of the encode).
- Key plan that stops early (`planner.intra_flat_stop` was removed 2026-12-03 unshipped; or top-down with a variance
  pre-selection): 17.8 k nodes are costed for 5.8 k leaves; halving the nodes is 20 % of the
  key (1.4 % of the encode).
- Unread-filter skip on unreferenced frames (fast-front, -1.8 %): not exact under CBR
  because rate control reads the filtered frame's luma MSE; exact only if that MSE were
  taken before the filters, which changes rate control's input.

## x86 wide vertical interpolation (2026-11-26)

AV1, AV2, HEVC, VVC and the relevant VP9 path share the AVX2/AVX-512 ICL
byte-input filter. dav1d 1.5.4's rolling byte interleave schedule lets the
32- and 64-wide kernels retain each packed tap pair across output rows.

On an Ice Lake core, the median matched 32/64-wide vertical time moves
from 1.84×/1.80× dav1d to 1.19×/1.05× on AVX2, and from 1.40×/1.30× to
1.23×/1.08× on ICL. The 32×32 AVX2 regular put takes 1,363 instructions per
call, down from 2,079. AV1 release AVX2 on Crowd 720p, 12 frames, takes
0.10% fewer instructions at Veryfast and 0.08% fewer at Faster.

Both x86 tiers pass 1,812,781 checkasm cases and 333/333 release preset
streams across the five affected codecs. The end-to-end numbers are
instruction counts from this clip.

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
