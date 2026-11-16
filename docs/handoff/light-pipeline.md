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

Open: the M10 gap in Weighted (-14.2 at about
x1.07 new Fast's time) is not closed by re-mixing existing levers.
