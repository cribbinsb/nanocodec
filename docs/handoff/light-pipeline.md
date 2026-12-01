# Light pipeline: per-superblock effort (handoff)

Owner: decision-pipeline agent, branch `feature/light-pipeline` (2026-11-16).
Goal: `docs/analysis/zen5-fixed-qp-goal.md` (back on the Fixed QP frontier on
Zen 5); diagnosis: `docs/analysis/content-adaptive-cost-2026-11-16.md`.

## What it is

SVT-AV1 real time codes most superblocks with a light mode-decision pass and
the hard ones with the regular pass. Our presets chose effort per stream or
per frame only. Three pieces, all default-off (streams unchanged while off):

1. **Superblock effort class** (`nc-encoder/src/effort_class.rs`,
   `effort.*`): an inter superblock is *light* when its best 16x16
   motion-search SAD per sample is under `effort.light_sad_per_step`
   quantizer sample steps (and, optionally, its 8x8 SAD spread under
   `effort.light_spread_per_step` steps). Measured against the step, so one
   rule serves fixed QP and rate control. `effort.light_nonbase_only` keeps
   base frames regular (SVT's regular PD1 on base frames).
2. **`light.<name> = value` overlay**: light superblocks are coded with those
   values on top of the frame's settings. Allowed: the engine's `decision.*`
   and `planner.*` (bar the frame-level gates) and the names a backend lists
   in `CodecBackend::SUPERBLOCK_PARAMS`. Backends parse their light set once
   a frame (`set_light_params`) and swap per superblock
   (`use_light_params`). AV1 implements it (its per-block `av1.*` tools and
   `quant.trellis`; `av1.inter_tx_split` can only be switched off, as the
   frame's `TxMode` follows the regular setting). Other codecs: not yet
   (their codec values are ignored; engine values still apply).
3. **Absolute depth removal** (`planner.depth_removal_sad_per_step`): SVT's
   `cost_32 < RDCOST(λ, 8192, 512·6)` rule with the λ term carried by the
   step: no split below 32x32 where the best 32x32 SAD per sample is under
   that many steps.

Spatial layers never use light superblocks.

## Measurements

Lens harness: `~/nanocodec-data/work/light-pipeline/lens.py` (copy of the
diagnosis's `ablate.py`; Weighted BD against x264 medium on the AOM CTC LD
lens, 12 sequences, six quantizers; variants in `variants-<codec>.json`).

Zen 5 timing: `~/nanocodec-data/work/light-pipeline/c8a/` (one c8a.large core,
4 AOM CTC 720p sequences x 2 lens quantizers, 130 frames, median of 3 rotated
rounds; `drive_time.py`, `summary.py`).

### 2026-11-16, AV1, Default as the regular setting (c8a run `out-1`)

Light bundle = Fast's per-block levers. Weighted = lens BD against x264 medium
(PC lens, PSNR only).

| point | Zen 5 fps | Weighted |
|---|---:|---:|
| SVT M13 / M12 / M10 | 401 / 357 / 216 | +4.1 / -1.5 / -14.2 |
| AV1 Fast | 311 | +1.6 |
| Default, every superblock light (`effort.regular_fraction` 0) | 200 | -9.5 |
| `regular_fraction` 0.25 / 0.5 | 171 / 158 | -15.8 / -17.2 |
| AV1 Default | 152 | -17.9 |

One lever on every superblock (fps; Weighted cost against Default): trellis
off 167, +1.24; transform-split off 164, +2.0; decision/motion levers 159,
+2.9; P-frame intra, depth 25/50, partial forward 153-154, +0.3-0.6; transform
RD skip, linear coefficient rate, pre-transform skip 149-152, about 0.

- On a Default base per-superblock effort stops at 200 fps: Fast's other
  110 fps are frame-level (deblocking, CDEF, key-frame intra, structure).
- `planner.depth_removal_sad_per_step` 0.5 alone: +11.4 Weighted for about
  8 % of time (Johnny, FourPeople, Touchdown +34-35 %): small blocks still pay
  on low-residual static content at fine quantizers. Not used.
- Proxy scale: AV1's sample step is 16.5 (qindex 110) to 155 (qindex 235),
  so typical proxies are a few hundredths; a flat residual in a 16x16 block
  quantises to zero below about step/32.

### 2026-11-16, later: filter gate, key budget, Fast base, tune

Fixed-QP lens = box lens (`nceval.ctc local`), Weighted / J against x264 medium;
fps = c8a lens-style (4 CTC sequences x 2 QPs) unless marked "chart path"
(`tools/dev/aws_timing.py`, the chart's 3 clips at the 600k-rung matched QP).

- **Filter gate on Default** (`filter.*`): deblocking skip share 0.75: 153 fps (Default
  152), -17.7 / -26.1; proxy 0.05: 153, -17.5 / -25.5; proxy 0.5 (fires on nearly every
  frame): 159, -15.1 / -24.2. Not a large lever on Default. On Fast + deblocking: +2.3 %
  fps for 0.2-0.3 Weighted.
- **Fast base, regular superblocks heavier** (tx split, trellis, exact forward, no depth
  removal; light ones keep Fast's), deblocking and gates: rf 1 / 0.5 / 0.25: 186 / 202 /
  228 fps, -11.8 / -11.4 / -9.4 Weighted, -20.9 / -20.7 / -19.9 J (M10: 213, -14.2 /
  -19.5).
- **Key budget** on that base (Default key intra set on regular key superblocks):
  key_regular_fraction 0.25 / 0.5 / 1: 222 / 218 / 213 fps, J -20.6 / -21.1 / -21.7:
  linear, no knee. It does not fix the periodic-key pulse (the AV1 agent's final-check
  with the Default key set: +1.10 dB).
- **Faster / Veryfast rungs** (chart path, time relative to M13): AV1 Faster 1.25
  (+14.5 / -5.5), HEVC Faster 1.11 (+17.4 / +4.8), H.264 Faster 0.99 (+46.6 / +29.2),
  H.264 Veryfast 0.85 (+56.0 / +39.5), VP9 Faster 1.39 (+12.8 / -3.5), VP9 Veryfast 1.33
  (+26.7 / +10.7); M12 1.07 (-1.5 / -10.4). All dominated by M12 in the 320-450 band.
- **Joint tune** (`nceval.tune` study light-fastbase-av1, 60 trials, CBR): front points
  t42 / t33 / t59 at x1.17 / x1.30 / x1.31 chart-path time against Fast, CBR quality J
  -6.8 / -9.3 / -10.0 % (Default on the same day's L1 draw: -17.0 % at x1.79), about 3
  points above the Fast-Default line in CBR; on the fixed-QP lens -2.0 / -4.5 / -5.0
  Weighted, -16.7 / -18.2 / -18.4 J: below the line there. t33 final-check against Fast:
  J -8.18 % [-9.52, -6.86] but the periodic-key pulse guard fails (+2.55 dB worst clip,
  static clips): handed to the rate-control agent as a test case.

### 2026-11-16, afternoon: group ablations and two landings

Method (reusable): put one group of a rung's differing parameters to the
neighbouring rung's values, measure each on the box lens (`nceval.ctc local`,
batched in one `nc-remote` job so one build serves several variants) and c8a
lens-style timing (`c8a/drive_time.py`), rank by Weighted per % of time against
the line between the two rungs, then build the bundle and confirm with
chart-path timing (`chart/match_qp.py` + `tools/dev/aws_timing.py --plan`),
quality-only CBR levels (`nceval.screen --dcpu 0`) against the CBR line
(Default vs the base on the same draw) and `nceval.levels final-check`
(candidate binary with its presets/ beside it).

- **AV1 Fast** (011bfa1cc): the Default's CDEF settings, sub-pel move biases,
  cheap and seed refinement, pre-transform skip energy/model/RD and
  deblocking. Lens -6.5 / -17.1 -> -11.0 / -19.7; chart path x1.104 x86 time,
  Jetson cycles x1.052; CBR L3 quality -3.31 %; final-check -3.25 %, no guards
  (needs rate.prekey_quiet, 86d268d54). Without deblocking the static class
  fails; on the lens deblocking costs VMAF but in CBR it is a gain.
- **AV1 Default** (landing now): exact_rank_margin 0, cdef_search_row_step 1,
  keyframe_cfl 1 from Slow. Lens -17.9 / -26.0 -> -18.9 / -26.7 at +2.4 %
  time; CBR L1 -0.80 %; final-check -0.30 % [-0.49, -0.11], no guards.
  H.264 and HEVC already set exact_rank_margin 0; VVC, VP9, AV2 L1 screens
  of 0 are recorded below when done (the engine default becomes 0 if they hold).
- **Not adopted:** Default with trellis off (dB: lens -18.0 at +8 % speed,
  CBR L1 +1.14 % WORSE) and also with Fast's key intra set (dC: +15 %,
  +3.93 % WORSE with class guards); the other Slow groups (trellis states,
  second reference, seed refine/lambda, residual MV, tx-split energy,
  P-frame intra, key RD candidates) are at or below the Default -> Slow line.
- **Light-pipeline knobs** (effort budgets, `light.*`, `filter.*`) stay
  default-off; on the AV1 Fast base their tune front is above the line in
  CBR but below it on the fixed-QP lens, and t33/t42 (handed to rate
  control) need the prekey fix too.

- **Engine default exact_rank_margin 0** (feature/rank-margin): VVC L3
  -0.43 % BETTER, final-check -0.28 % with a +0.68 dB pulse on one clip;
  AV2 L3 +0.12 % AMBIGUOUS, final-check -0.19 % no guards; VP9 inert (no
  `luma_filter`). VVC/AV2 Slow pin 1.1. AV1 Default change on the Jetson:
  x1.048 cycles (docs/analysis/zen5-fixed-qp-goal.md).

### 2026-11-16, evening: the budget as a CBR rung on today's Fast (feature/cbr-budget)

Head 4a5b8dd1b (Fast after 011bfa1cc and 727f97482). Candidates = today's Fast plus each
point's budget values (appended to a copy of `presets/av1/fast.toml`, same gate binary;
work dir `~/nanocodec-data/work/cbr-budget/`). Time = chart path on c8a
(`aws_timing.py`, QP matched per point with `tools/match_qp.py`), two sessions: Fast
262.0 / 259.4 fps, Default 170.9 / 169.4 (x1.533 / x1.531), t33 x1.130 in both. CBR J
against Fast, dCPU 0, draw 2026-11-16. Line = Fast->Default at that time, from Default's own
L1 (-9.41 %) and final-check (-9.65 % [-10.39, -8.90], itself +0.95 dB pulse).

| point | time vs Fast (fps) | x86 callgrind | L1 J (line) | final-check J (line) | guards |
|---|---:|---:|---:|---:|---|
| t42 | x1.042 (251.5) | x1.056 | -1.12 % (-0.74) | +0.11 % [-0.30, +0.49] (-0.76) | pulse +1.13 (meva_hospital), ceiling |
| t33 | x1.130 (231.9) | x1.190 | -2.47 % (-2.30) | -1.24 % [-1.72, -0.76] (-2.35) | pulse +1.52 (meva_hospital) |
| tune 63 | x1.121 (231.4) | x1.184 | -2.51 % (-2.14) | -1.19 % [-1.51, -0.88] (-2.20) | pulse +0.77 (otw_homes_00168), overshoot |
| tune 49 | x1.109 (233.9) | x1.161 | -2.63 % (-1.93) | -0.42 % [-0.73, -0.12] (-1.98) | pulse +1.17, overshoot |

- On L1 every point is within about 0.7 of the line (inside the interval); on the long
  window every point is 0.9-1.6 points below it.
- Pulse traces (meva_hospital_g301, 600 f, second key near frame 300; keys sit 5-13 dB BELOW their P
  frames on this clip, in Fast too): t33's second key is worse at three of four rungs (53k
  32.02 -> 30.80, 106k 32.33 -> 31.43, 212k 34.42 -> 32.06 dB; 424k 41.35 -> 41.52) and the
  frames after it at 212k are 2-3 dB worse (35.69 -> 32.78); the P frames before it gain
  0.1-0.6 dB. Not a judgement case. `work/cbr-budget/pulse-hospital.txt`.
- Re-tune (`nceval.tune` study cbr-budget-av1, 74 trials, 150 f, x86 callgrind; budgets,
  `effort.regular_proxy`, filter gates and the light bundle's contents): front from x1.11
  (J -0.67) to x1.39 (-4.31); every front point is below the L1 line by 0.3-1.8 points;
  nothing is cheaper than x1.11 callgrind. Space: `work/cbr-budget/space-cbr-budget.txt`.
- Not proposed: no point reaches the Fast->Default CBR line on the long window, so no
  fixed-QP lens run was made.

### 2026-11-16, late: Faster base-only, the pulse judgement (faster-baseonly)

Candidate: AV1 Faster + base-only regular effort (`work/base-only/faster-cand.params`, binary
and presets `work/base-only/xcand/`), anchor Faster (`work/cbr-budget/head`, 4a5b8dd1b).
Final-check (draw 2026-11-16): J -8.27 % [-9.60, -6.90], pulse guard +1.11 / +1.07 / +1.06 dB
on london_bus / meva_school330 / chad_4_109 (all static class).

- **Where the guard reads.** The pulse is |key PSNR-Y minus the median of the 8 P frames before
  it|, test minus anchor, interpolated in log rate over the overlap (`jreal.periodic_pulse`,
  `matched_delta`). These three clips are not in the 2 s pass, which takes one clip per class:
  external_uvg_volleyball for static. Their values come from the long-window ladder itself
  (600 f, keys at 0 and 300, every rung). In the 2 s pass (150 f, rungs 0-1, re-encoded) the
  candidate's london_bus pulse is smaller than Faster's.
- **Frame by frame** on the final-check's cached points (scripts `work/base-only/pulse_frames.py`
  and `ratelogs.py`, output `pulse-judgement.txt`, rate logs `ratelogs/`). Second key,
  candidate minus Faster:

| clip, rung | key Y / VMAF | key kbit | P-8 median Y | K+1..29 Y / VMAF | K+30..89 Y / VMAF |
|---|---|---|---|---|---|
| london_bus 97k | +0.02 / -0.2 | 101 / 104 | +0.72 | -0.06 / -1.6 | +0.05 / -0.2 |
| london_bus 195k | -0.05 / +1.1 | 184 / 188 | +0.93 | +0.15 / +1.6 | +0.27 / +1.2 |
| london_bus 389k | **-0.73 / -1.6** | 294 / 328 | +0.96 | -0.03 / -0.3 | +0.51 / +1.4 |
| chad_4 150k | +0.24 / +1.0 | 197 / 183 | +1.40 | +0.18 / -0.2 | +0.26 / -1.0 |
| chad_4 300k | **-0.28 / -1.6** | 339 / 359 | +1.74 | +0.25 / +0.4 | +0.62 / +0.7 |
| chad_4 600k | +0.03 / 0.0 | 654 / 655 | +2.54 | +0.21 / -1.1 | +0.72 / -1.0 |
| chad_4 1200k | 0.00 / +0.1 | 1203 / 1205 | +1.43 | +0.57 / -0.3 | +1.14 / -0.9 |
| meva_school 97k | **-0.41 / -2.8** | 114 / 129 | +0.64 | +0.02 / -0.5 | +0.12 / -0.4 |
| meva_school 195k | +0.02 / 0.0 | 208 / 213 | +1.11 | +0.22 / -0.6 | +0.50 / +0.3 |
| meva_school 390k | +0.09 / 0.0 | 402 / 405 | +1.16 | +0.43 / -0.1 | +0.78 / -0.1 |

  The pulse grows mostly because the P frames before the key are 0.6-2.5 dB better. At 3 of 10
  points the key is also absolutely worse, with fewer bits. The frames after the key are never
  worse in PSNR-Y, and their VMAF moves both ways, as it does over the whole clip.
- **What limits those keys** (rate logs, re-encoded with `--rate-log`):
  - london_bus 389k is level-bound: the key takes the last inter frame's level, 153 against
    Faster's 146 (rate-control handoff, "Key level mean").
  - chad_4 300k and meva_school 97k are allowance-bound in both arms. Buffer fullness is 0
    before the key in both, and the key qindex is coarser than the last inter level (chad
    190 / 188 against 149 / 162; meva 217 / 211 against 148 / 145). Both keys fill the buffer to 1.0.
  - The difference is the key-size model. Faster's key overshoots its prediction by +13 % (chad,
    359 against 317 kbit) and +25 % (meva, 129 against 103). The candidate's overshoots by +7.5 %
    (339 / 315) and +12 % (114 / 102).
  - The candidate's first key (frame 0, same qindex 208 / 233 in both arms) is coded with Fast's
    tools and costs 3.7 % / 12 % more bits (+0.15 / +0.5 dB). Its second key is planned 2 / 6
    qindex coarser for about the same predicted size.
  - So the candidate's key is not short of room. Faster's key gets more bits by overrunning the
    same allowance by more.
- **Decision: not adopted, still held.** The brief's rule was to adopt only if the key and the
  frames after it are equal or better in absolute terms, and three keys are measurably worse.
  No L3 screen was run and nothing was landed. The next lever is key sizing that does not
  depend on how far the anchor overruns: a key model that is not biased by a first key coded
  with different tools, or a key level tied to the mini-GOP rather than the last leaf.
- **Adopted (coordinator, later 2026-11-16; e097d830b, faster-baseonly2).** The pulse guard is
  relative (CLAUDE.md, b6ceca2fb): a pulse from better P frames with the key a few tenths worse
  at a few rungs is not a block. `presets/av1/faster.toml` now carries the base-only block; the
  14 Faster per-block lines became their `light.*` overlay, same values. Pool screen, draw
  2026-11-16, CPU credit dCPU +9.4 % at k 0.6: L1 J -2.20 % [-5.20, +0.35], L2 -1.63 %
  [-3.83, +0.42], L3 (ladder, 78 clips) -0.41 % [-1.39, +0.61] AMBIGUOUS, no guard. L3 quality
  alone: J-full -7.0 %, J-low -5.1 %, PSNR -11.0 %, VMAF v1 -6.3 %, MS-SSIM -3.6 %; buffer
  overrun frames 1197 against 934, non-compliant points 0 in both. `preset_identity`: only
  AV1 Faster's 9 of 297 streams differ. Site speed hint: AV1 Faster cost 0.45 -> 0.49
  (x1.094 c8a time). Jetson cycles not measured. Work dir `work/faster-baseonly2/`.
- **The key, fixed forward where it can be** (rate-control handoff, "Key quality match"):
  london_bus 389k is level-bound, and `rate.key_quality_match` (engine default 1) lifts its key
  from 32.98 to 34.30 dB, above Faster's 33.71 (pulse in the final-check -0.40 dB).
  chad_4 300k and meva_school 97k are bound by the physical buffer in both arms; Faster's key
  is larger there only because its key model under-predicts by more and overflows the buffer
  further, which no plan inside the buffer can match.

Open: the M10 gap in Weighted (-14.2 at about
x1.07 new Fast's time) is not closed by re-mixing existing levers.

## Adaptive tool thresholds (branch `adaptive-thresholds`, 2026-11-17)

**Current state (2026-12-01): `docs/analysis/adaptive-thresholds-2026-12-01.md`.** Live at AV1
veryfast (quarter) and faster (six tools), HEVC faster (subpel, rank) and VVC fast / faster
(subpel); HEVC fast had no live tool and its lines are gone. The motion band now uses each
superblock's shifted exit (`SbStats::one_position_gate`). Depth, rank and motion sit at a bound
on most clips (stale targets). Free numbers and the proposed H.264 / AV2 / AV1 screens are
there; the sections below are the 11-17 history.

Owner direction (2026-11-17): carry the frame-role line further. (1) Non-base frames may drop
tools of the preset that earn little, paying for richer base frames. (2) Instead of on/off, move
each gated tool's threshold by what the encoder observes while coding: per tool and per clip, how
often the tool's extra work changes the decision on the blocks that ran it; tighten where it
rarely does, loosen where it often does; bounded, smooth, deterministic and anchored on the
preset, so one mechanism serves fixed QP and CBR.

### Inventory: threshold-gated tools (engine and AV1), AV1 Fast / Faster

CPU share = callgrind inclusive instructions, gate build, AV1 at CBR 600 kbit/s, 60 frames
(one key), crowd_mot17_09 / bodycam_bc1 720p (`work/adaptive-thresholds/prof/`). "Signal" is what
a block that ran the tool can report about the decision without coding anything twice.

| tool (registered parameter) | Fast | Faster (base / non-base) | CPU share Fast; Faster | decision-change signal |
|---|---|---|---|---|
| CDEF per-block search (`av1.cdef_local_search_period`; engine `filter.cdef_reuse_proxy`, `filter.cdef_max_reuse`) | every frame | every 4th frame | `choose_superblocks` 13.0 / 16.3 %; 7.5 / 6.2 % (+ reuse `cdef_map::apply` 3.1 / 8.3 %) | share of filter blocks whose on/off choice the search flips against the choice it would have reused |
| sub-pel refinement of the search seed (`decision.codec_subpel_seed_lambdas`, `_large`) and of the best cheap vector (`decision.refine_cheap_min_lambdas`, `decision.seed_refine_ratio`) | 0.1 / 0.05 | 0.1 / 0.05, ratio 1.1 / cheap off | `refine_codec_seed` 2.6 / 3.7 %; 2.9 / 4.5 % | the refined vector moved off its seed and won the ranking |
| exact-filter ranking prune (`decision.exact_rank_margin`) | 1.1 | 1.1 | `Measurer::predict_into` 1.1 / 2.0 %; 1.3 / 2.7 % | a candidate inside the margin became the best |
| integer-neighbour probes (`decision.codec_fullpel_probe_min_lambdas`) | 0.0094 | 0.0094 | inside `Measurer::measure` (3.1 % in all) | the probed vector won the ranking |
| DC intra trial (`decision.intra_gate_variance`) | 64 | 64 | small (DC only in Fast) | intra won |
| depth removal (`planner.depth_removal_th_*`, `_qp_scale`, `_min_quantizer`) | off | off / 25, 50, x4 | planner 9.5-11 %; 5.8-8.7 % (all of planning) | a superblock just above the removal threshold was planned below 32x32 |
| motion-search exits (`analysis.static_sad_per_pixel`, `one_position_sad_per_pixel`, `skip_hme_sad_per_pixel`, `window_exit_sad_per_pixel`) | defaults | defaults | `motion::search` 7.3 %; 10.0 % | the full search's vector differs from the exit's (blocks just above the exit) |
| pre-transform luma skip (`av1.pre_tx_skip_energy`, `_score`, `_rd`, `_model`) | 15 / 70 / 50 / 1 | same / energy 100, RD 100, model 0 | part of `code_plane` (21-23 %) | a block that passed the gate quantised to zero anyway |
| inter chroma residual skip (`av1.chroma_skip_sad_num`) | 5 | 5 | part of `code_chroma` (8.9-11 %) | as above, chroma |
| transform-RD residual rejection (`av1.transform_rd_skip`, `_gain_scale`, `av1.residual_rd_max_mv`, `av1.skip_bias_*`) | 2 / 1.25 / 8 | same / bias energy 0.25 | saves inverse work; a decision, not a search | - |
| transform-split trial (`av1.inter_tx_split_energy`, `_concentration`), trellis (`quant.trellis`), key-frame intra sets (`av1.keyframe_*`) | off | off | - | - |
| frame-level gates (`effort.*` proxy, `filter.deblock_skip_*`, `still.*`, `decision.noise_skip`) | off | base-only effort | - | - |

Every tool above already has a registered parameter; none has a measured value per clip.

### Design: one engine controller per gated tool (`nc-encoder/src/threshold_control.rs`)

**What a tool reports.** A gated tool runs where its gate value g (in units that already follow
the quantizer: λ multiples of residual per sample, or cost ratios) is on the running side of its
threshold T. Only the blocks *just* inside the gate inform the threshold: those in the margin
band between T and `adapt.band` x T (on the running side). For each of them the tool records one
**run**, and a **win** when its extra work changed the decision. The fallback outcome (the
unrefined seed, the unprobed candidate set, the pruned candidate, the reused CDEF choice) is
known on the same block, same reference, so every observation is paired: the measurement the
adaptive-effort study (§5.4) found necessary, at no extra coding.

**What the controller does.** Per tool and per frame role (base / non-base), a multiplier s on
the preset's threshold, in the cheaper direction (s > 1 skips more), bounded by
`adapt.min_scale` and `adapt.max_scale` (non-base: `adapt.nonbase_max_scale`, which may reach
"nearly off": the band above the bound still runs, so evidence keeps coming and the tool can
come back). At the end of each mini-GOP (`adapt.period` coded frames), once the role has
`adapt.min_runs` band runs, the band's win rate r is compared with the tool's target win rate
t (`adapt.<tool>_target`): r < t / `adapt.hysteresis` multiplies s by `adapt.step`, r > t x
hysteresis divides it, otherwise s holds; the evidence then restarts. Raising the threshold moves
the band to blocks with a larger g, where the tool wins more often, so s settles where the
marginal win rate equals the target: a per-clip operating point on the preset's price for that
tool. Deterministic (integer counts of coding decisions, updated at frame boundaries in coding
order), so the same input gives the same stream. The target is the preset's knob: a Fast-like
point sets a high target (only tools that win often keep running), a Default-like point a low
one.

**Plumbing.**
- Engine tools (sub-pel seed gates, exact-rank margin, integer probes; next: depth removal and
  motion-search exits) record their band evidence in `decision.rs` / the planner and read their
  threshold from `DecisionParams` / `PlannerParams`, which `Encoder::adjusted_for_frame`
  scales per frame role. They serve every codec that runs the engine's decision.
- Codec tools feed the controller through `CodecBackend`: the backend reports what a searched
  frame changed (`CodecBackend::filter_search_evidence`), and the engine turns the controller's
  state into the existing per-frame interface (`FilterEffort::cdef` Search / Reuse). AV1's CDEF
  search is the first: the controller sets the interval between searches; base frames always
  search.
- All `adapt.*` default off: streams unchanged.
- A CDEF search's evidence is weighted: each filter block counts by the squared error its on/off
  choice saves, and the "win" share is the part of that value in blocks the search flipped
  against the reused choice. Counted unweighted, 7-48 % of blocks flipped every frame on the
  chart clips (CBR 600), most of them blocks where on and off are nearly equal.

### Measurements (2026-11-17, mechanism b819cb9d5)

Method. CPU = x86 callgrind instructions of a gate build, geometric mean: CBR = the chart clips
(lowlight, crowd, bodycam 720p) at 600 kbit/s, 90 f; fixed QP = WestWindEasy, Johnny, SpeedBag at
q135 / q210, 130 f, one key (the lens's commands). CBR quality = pool L1 (draw 2026-11-17, 24
clips, single point) J against the preset, quality only (dCPU 0). Lens = `nceval.ctc local` on the
build box (12 AOM CTC sequences, Weighted / J against x264 medium). The line = the Fast -> Faster
segment at the same CPU: Faster is x0.804 of Fast's CBR instructions at L1 J +6.54 % [+2.29,
+9.56], so +0.33 J per 1 % of instructions saved. Scripts, parameter files and logs:
`~/nanocodec-data/work/adaptive-thresholds/` (`icount.sh`, `icq.py`, `screen.sh`, `lensbatch.sh`,
`v/*.params`). Every row is in the lever ledger (base fast / faster).

Controller traces (Fast, all four tools, CBR 600, 90 f, multiplier per cycle): the exact-rank
margin's band wins 1-2 % on crowd and bodycam (margin tightened to the bound, 1.025) and 11-17 %
on lowlight (loosened); the probe gate tightens to its bound on lowlight (band win rate 0.5-3 %)
and stays near x2-3 elsewhere; the seed gate wanders x0.5-x4 with band win rates 2-32 % from
cycle to cycle; the CDEF search changes 6-13 % of its value per frame on crowd, 30-50 % on
bodycam, 9-50 % on lowlight.

**AV1 Fast** (default targets: sub-pel 0.15, rank 0.1, probe 0.1; CDEF as named):

| variant | CBR instr | L1 quality J | line | fixed-QP instr | lens W / J |
|---|---:|---:|---:|---:|---|
| Fast | 1 | 0 | | 1 | -11.0 / -19.6 |
| Faster | x0.804 | +6.54 % [+2.29, +9.56] | | | -5.7 / -18.3 |
| sub-pel | x0.991 | +0.07 % [-0.36, +0.69] | +0.30 | | |
| sub-pel target 0.3, non-base bound 16 | x0.970 | +1.73 % [+1.02, +2.50] | +1.00 | | |
| rank | x0.999 | +0.25 % [-0.16, +0.37] | +0.05 | | |
| rank target 0.2, bound 16 | x0.997 | +0.44 % [-0.01, +0.54] | +0.09 | | |
| probe | x0.997 | +0.19 % [-0.12, +0.35] | +0.10 | | |
| probe target 0.2, bound 16 | x0.992 | +0.31 % [+0.07, +0.57] | +0.27 | | |
| CDEF target 0.15 | x0.997 | -0.28 % [-0.35, +0.10] | +0.11 | | |
| CDEF target 0.3 | x0.991 | +1.08 % [+0.34, +1.22] | +0.30 | | |
| CDEF target 0.5, bound 16 | x0.979 | +1.49 % [+0.75, +1.73] | +0.69 | | |
| sub-pel + rank + probe | x0.983 | +0.49 % [-0.14, +1.00] | +0.55 | | |
| all four (CDEF 0.15) | x0.977 | +0.52 % [-0.08, +1.04] | +0.77 | x0.984 | -11.1 / -19.7 |
| all four, targets 0.3 / 0.2 / 0.2 / 0.3, bound 16 | x0.949 | +2.88 % [+1.97, +3.62] | +1.71 | | -9.5 / -18.4 |
| all four, targets 0.5 / 0.4 / 0.4 / 0.5, bounds 16 / 64 | x0.935 | +5.62 % [+4.20, +7.42] | +2.16 | | -7.0 / -16.3 |

- At the default targets every variant is on the Fast -> Faster line within L1's noise (about
  0.5 points); none is clearly beyond it. Pushed harder (higher targets, non-base frames allowed
  to drop a tool nearly entirely), the controller loses quality faster than the line: the
  aggressive bundles are 1.2-3.5 points below it, and the CDEF interval costs the drone class.
- So on Fast these gates are already near their per-clip optimum: the tools they gate are 1-16 %
  of instructions, and moving the gates per clip redistributes little. The fixed-QP lens agrees
  (all four: Weighted -0.1 at x0.984; the aggressive bundles lose 1.5 and 4.0).

**AV1 Faster** (sub-pel + rank + probe, default targets; Faster runs Fast's values on base frames
and its own on non-base frames, and each role gets its own multipliers):

| | CBR instr | fixed-QP instr | L1 quality J | L2 J (dCPU -2.0 %, k 0.6) | L3 J (ladder, 78 clips) | lens W / J |
|---|---:|---:|---:|---:|---:|---|
| Faster | 1 | 1 | 0 | | | -5.7 / -18.3 |
| + adapt | x0.980 | x0.992 | -0.33 % [-0.80, +0.19] | -1.58 % [-1.85, -1.34] | -1.43 % [-1.59, -1.28] BETTER, quality J full -0.3 %, low -0.2 %, no guards | -6.1 / -18.4 |

On Faster the controller is a win on both axes: fewer instructions and better quality, on both
charts. `nceval.levels final-check` (b819cb9d5 -> 574412eb2, 600 f, keys every 10 s, 29 clips,
quality only): J -0.09 % [-0.44, +0.26] BETTER, no guards. Adopted into `presets/av1/faster.toml`.

Off means free (release builds, every codec's Default, 31 f crowd 720p CBR 600, against the
base): the first version cost H.264 +0.27 % and the others +0.06-0.10 % of instructions with every
`adapt.*` off, all of it inside `choose_inter_mode` (callgrind source lines: the evidence locals
kept alive across the ranking, not the checks themselves). The decision now has two instances,
`choose_inter_mode_with::<GATHER>`, chosen per block by whether a controller gathers: H.264
+0.054 %, HEVC +0.015 %, AV1 +0.047 %, VP9 +0.017 %, AV2 +0.034 %, VVC +0.023 % (VP9's path
does not reach the change; its spread between builds was ±0.03 %). Streams identical, with
adapt on as well.

### Round 2 (2026-11-17, afternoon): depth removal, motion exits, the other codecs

New tools (0a4459ade, default off):
- **Depth removal** (`adapt.depth`, target 0.15): a superblock whose larger improvement over
  removal's scaled thresholds is 1 to `adapt.band` (removal tested, not fired) is a run, a win
  when the planner still plans it below 32x32; the multiplier scales
  `planner.depth_removal_qp_scale`. The removal decision keeps its arithmetic
  (`removal_terms`).
- **Motion-search exits** (`adapt.motion`, target 0.2): a superblock searched past the
  one-position exit whose zero-vector SAD per sample is 1 to `adapt.band` times that exit is a
  run, a win when its best 64x64 prediction saves at least 1/8 of the zero vector's SAD; the
  multiplier scales the static, one-position and skip-HME gates together. The win is a proxy
  for the skip-HME gate (the exit's own window-at-zero result is not measured).
- Pre-transform and chroma skip: not wired (their gates are scores of several signals; no
  single threshold to scale).

Traces (AV1 Faster, CBR 600, 90 f): depth removal's band superblocks are still planned below
32x32 on 40-100 % of them on all three chart clips (the multiplier goes to its lower bound, less
removal); the motion exits tighten on crowd and lowlight (band wins 5-25 %) and loosen on
bodycam (60-80 %).

Results (CPU = x86 callgrind, gate build; CBR = chart clips at 600 kbit/s 90 f; fixed QP =
WestWindEasy/Johnny/SpeedBag at two lens points, 130 f; L1/L3 = pool draw 2026-11-17, L3 with the
CBR dCPU at k 0.6; final-check = quality only, 600 f, keys every 10 s; lens = Weighted / J vs x264
medium). "A3" = `adapt.subpel`, `adapt.rank`, `adapt.probe`.

| preset + change | CBR CPU | fixed-QP CPU | L1 quality J | L3 J (with dCPU) | final-check J | lens W / J (before -> after) | decision |
|---|---:|---:|---:|---:|---:|---|---|
| H.264 Fast + A3 | x1.006 | | -1.29 % | +0.01 % AMBIGUOUS | | +29.4 / +13.9 -> +29.3 / +13.8 | not adopted |
| H.264 Faster + A3 | x1.000 | | 0.00 (identical streams: no gate set) | | | | - |
| HEVC Fast + A3 | x0.980 | x0.989 | +0.23 % | -1.12 % [-1.39, -0.86] BETTER | +0.01 % [-0.18, +0.20] | -6.0 / -15.5 unchanged | **adopted** |
| HEVC Faster + A3 | x1.014 | x1.005 | -1.21 % (ladder) | -0.99 % [-1.41, -0.61] BETTER | -1.53 % [-2.00, -1.07] BETTER | +17.4 / +4.8 -> +16.2 / +3.4 | **adopted** |
| VP9 Fast / Faster + A3 | x1.000 | | 0.00 (identical) | | | | - |
| AV2 Fast + A3 | x0.996 | | +0.20 % | | | | not adopted |
| VVC Fast + A3 | x0.980 | x0.990 | +0.05 % | -1.10 % [-1.29, -0.90] BETTER | +0.24 % [-0.08, +0.60] | -6.9 / -16.5 -> -6.7 / -16.3 | **adopted** (cheaper, quality level) |
| AV1 Faster + depth | x1.011 | | -0.39 % | | | -6.1 / -18.4 -> -6.0 / -18.3 | not adopted |
| AV1 Faster + motion | x0.995 | x0.987 | -0.81 % | -0.59 % [-0.83, -0.36] BETTER | -0.35 % [-0.57, -0.11] BETTER | -6.1 / -18.4 -> -6.2 / -18.3 | **adopted** |
| AV1 Faster + both | x1.006 | x0.994 | -1.16 % | -0.14 % [-0.37, +0.07] BETTER (ladder) | | -6.2 / -18.3 | not adopted (motion alone is cheaper) |
| AV1 Fast + motion | x1.002 | | -0.51 % | -0.11 % [-0.34, +0.12] BETTER | | | not adopted (at the line) |

Landed in 73d58c7d2 (HEVC Fast, HEVC Faster, VVC Fast: A3; AV1 Faster: + `adapt.motion`). The
gates the presets set: HEVC Fast light seed gate 0.05 and rank margin 1.1, HEVC Faster seed gate
0.3 and margin 1.5, VVC Fast seed gate 0.05 (its margin 1.0 does not prune); the probe gate is 0
outside AV1, so `adapt.probe` is inert there.

c8a.large Fixed QP chart timing (`fixedqp_timing.py`, 12 lens sequences x 6 QPs, one session,
build 73d58c7d, each preset against itself with every `adapt.*` off; SVT M12 892.5 fps): AV1
Faster 830.4 -> 828.3 fps, HEVC Fast 460.3 -> 459.9, HEVC Faster 651.0 -> 650.0, VVC Fast 287.6
-> 287.3: speed-neutral within 0.25 % on Zen 5 (the 1-1.3 % fewer fixed-QP instructions do not
show). Two sessions, $0.04. Plans and record: `~/nanocodec-data/work/adaptive-thresholds/timing/`
(give `run` an absolute `--out`: with a relative one the staged clip links break and tar
reports "File removed before we read it").

Not done: Jetson cycles; the CDEF interval loses on CBR at every target tried and is not in any
preset.
