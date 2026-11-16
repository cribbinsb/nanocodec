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

(Results are added below as they are measured.)
