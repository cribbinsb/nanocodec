# Source-history removal (owner order: no delayed source levels, the reconstruction instead)

Design and removal order: `docs/analysis/source-history-audit-2026-12-04.md` §4 (on main since
step 2), accepted by the reviewer in
`~/nanocodec-data/work/astra-review-source-audit-3-20261204.md`.

## Step 1: landed (22ee0a170, 2026-12-04)

Exact: preset_identity 387/387 streams identical against main; static_recovery 13/13;
H.264 veryfast crowd 30 frames instructions -0.010 % (T2 +0.006 %). Reviews:
`astra-review-source-step1-20261204.md` (FIX FIRST, fixed) and
`astra-review-source-step1-2-20261204.md` (LAND). Ledger idea
`source-history-removal-step-1-reference-validity-from-the-reconstruction`.

What the analyzer now guarantees (`crates/nc-analysis/src/analyzer.rs`):

- **A slot is a reference** when the encoder supplies its picture and a coded frame refreshed
  it (`SlotLevels::committed_picture`). The picture alone is not enough: the encoder hands over
  its slot buffers before any frame fills them, and searching the first key against that
  unfilled buffer changed every stream.
- **Source levels are optional.** `PreReference::Reconstruction { scene: Option<..> }`: the
  reconstruction gives the residual SADs and the slot tag; without the source half level
  there is no scene grid (`PreAnalysis::scene_sads` None).
- **The search runs without them.** A slot without source levels is searched on levels built
  from its reconstruction (`SlotLevels::searchable`, one pyramid allocated on first need,
  rebuilt for each such frame; ordinary frames build nothing). With no scene grid the gates are
  `ZeroVectorGates::CLOSED`, the gate network gets nothing, all-static is not read, the scene
  match reads "not measured": every superblock takes the hierarchical search;
  `SbStats::gated_per_sample` is None.
- **Unknown is not zero** in the readers: `Scene::static_share`, `Scene::temporal_change`,
  `Scene::still` are None; rate control borrows the last measured inter hint, learns nothing
  and does not feed the stillness (`Complexity::temporal`/`static_fraction` Options); the
  still tracker breaks its runs and publishes no map; the structure's still and static trends
  skip a missing value.
- **Forcing for tests:** `analyzer/tests.rs` `forget_source_levels` invalidates a slot's
  source pyramid, keeping its committed picture (fused and pre-measured paths, partial border,
  held frame, retry, resize, periodic key, interleaved slots, spatial layer, first frame).
  These are analyzer-level; no encoder-level forcing exists.

Every shipped preset still keeps source levels, so nothing in today's streams takes the new
path.

## Reviewer notes for later steps (not done in step 1)

- **Rate control (step 7):** cold start has no measured inter hint to borrow (the bootstrap is
  used, and successive unmeasured frames train no model). Cadence strength
  (`rate_control/levels.rs` `cadence_strength`), the rate plan, spatial layer rates and the
  second-reference hold still read an unknown static share as 0. Before dropping source
  levels routinely: test a cold-start stream, a sustained reconstruction-only interval across
  roles, and a resize; choose the cadence fallback on rate, level and quality. The rate log
  prints 0 for unmeasured (display only).
- **Cost:** about 21 instructions per superblock was the T0 self-instruction delta in
  `SbSearchContext::run`; the profile did not isolate the cost of an individual check or explain
  the T2 increase. If worth it: prepare the effective gates once per frame or row and pass the
  unwrapped scene slice to the known path (`JudgedSads::of` re-checks availability). The
  network-enable flag in the earlier suggestion is obsolete after M2 (the network is gone).
  Inspect the emitted code first.
- **Slot identity:** the committed mapping proves a past refresh, not buffer identity; the
  encoder must keep reference selection and pool replacement in step (no path found that
  substitutes an empty picture under an old tag).
- **structure.rs** is shared with `work/compensable-fix` (joint Measured/Unavailable
  observation for the noisy-still gate); step 1 touched only `MotionSignal::still_fraction`
  and its trend update.

## Step 2: dead readers, landed (eb383a174, 1514e81de, 79715a831; verified)

Exact: preset_identity 387/387 identical against 06a99aa47. Reviews:
`astra-review-source-step2-20261204.md`, `astra-review-source-step2-2-20261204.md` (LAND). Ledger
ideas `source-history-removal-step-2-delete-the-zero-gate-network-m2` and `...-noise-floor-e1`.

- **M2 removed:** the zero-gate network (`gate_net.rs`, weights, the nine `analysis.zero_gate_net_*`,
  the label dump's `sb.gate_inputs`/`sb.has_gate_inputs`/`sb.gate_sads`, `eval/learned/gate_*`). The
  owner released it from the 2026-12-02 keep list.
- **E1 removed:** the temporal-noise sigma (`temporal_noise`, `quality_cap::residual_sigma`,
  `nc_analysis::still_change`), the noise-relative floor (`rate.noise_floor_scale`,
  `rate.noise_floor_max_qp{,_starved}`), `RateControlConfig::temporal_noise_stat`,
  `RateControlStats::residual_sigma` and the rate log's `residual_sigma` column. H.264 veryfast
  crowd 30 frames: instructions -0.07 % without `--rate-log`, -0.28 % with (the log used to switch
  the statistic on). If a noise floor is wanted later, the audit proposes a noise measurement on the
  current input (§4.4 stop rule), never the source history.
- **M1 kept:** the noise skip is reachable through the shipped `--still-camera`; the owner made no
  change.

## Step 2b: scene-cut detector retired, landed (fbb9bfeb5)

Exact: preset_identity 387/387 identical against 79715a831; instructions +0.08 % at H.264
veryfast crowd, in functions the change does not touch (the deleted code never ran as automatic cut
evaluation on the default encode, but the parent still called the optional detector constructor at
setup; cause of the difference read as inlining, not proven). Review `astra-review-source-step2b-20261204.md` (LAND). Ledger idea
`source-history-removal-step-2b-retire-the-scene-cut-detector`.

- Removed: `scene.rs` (`SceneDetector`, `FrameCosts`), `Scene::noisy_still_residual` (F3), the
  scheduler's cut decision, the cut-only clear of the noisy-still evidence and the dropping of a cut
  frame's still observation (single-layer and spatial). `scene.*` and `SceneParams` stay as
  deprecated inputs with no effect (CHANGELOG, Unreleased).
- Kept: the sampled noisy-still evidence; a requested key keeps it (loss recovery or a new receiver
  in the same scene). A future explicit source-switch signal would be the right reset trigger.
- `realuse_conformance.sh`: a cut without a key and a key requested at the cut (`--keyframe`). Its
  H.264 case `--simulate-loss 9 --bitrate 300` fails ("recovery frame Inter") on main too: not
  investigated.

## Readers of the source history that remain (audit §1.2; status after step 2b)

Every one below still reads the delayed source levels (scene grid, source flags, source levels);
"live" is the audit's trace from the presets.

| ids | reader | status | audit step |
|---|---|---|---|
| A1-A6 | static flag: planner never-split, rd_split keep-plan, static/early skips and skip runs, winner-walk veto (A4 early skip: H.264 Veryfast-Slow, HEVC Faster/Fast, VVC Faster-Medium) | live | 3 (stream-changing; A3-A5 and C3 first: fast path's refined accept, then the codec's test) |
| A7, K1 | search static bypass; zero-vector gates (static / one-position / skip-HME) | live | 4 (R_0.1 plus the probe, §4.3) |
| L1, K2 | level search on the reference's source levels; quadrant search and window exit | live | 5 (reconstruction levels, A/B switch) |
| C1, C2, C4, C5, J1, I1, I2 | still map (reuse, pre-key hold, periodic-key AQ, upper layers), reuse's scene change per cell, base MC concentration, first-key refine (C3 is a coding shortcut, step 3) | live | 6 (one screen each, §4.4) |
| B1-B6, F1, F2, G1-G3, H1 | frame scalars: static share, compensable share, camera fit, temporal hint (RC, structure, cadence, second-reference hold, spatial rates) | live | 7 (offline fit, then closed loop) |
| D1-D4 | noise sigma (sub-pel, inheritance, AV1 chroma/CDEF, static limit, gate shifts, upper layers) | live | 8 (disable each use separately) |
| M1 | noise skip | off in presets; live behind `--still-camera` | owner: keep; step 8 (retained opt-in reader: a cell that passes the motion check still reads the source change, `noise_skip.rs:246`, so it keeps its source dependency; verify with `--still-camera` before the producer goes in step 9; preset identity cannot exercise it) |
| N | label dump, accessors | diagnostics | with the producers |
| E1, M2, F3 | temporal noise, gate network, cut cost | **removed** (steps 2, 2b) | done |

## Next: step 3, coding shortcuts to the reconstruction (audit §4.1 item 3)

Stream-changing: the local screen per codec at the rungs each reader is live on, monotone-ladder
rule. First commit: A3-A5 and C3 take the fast path's refined accept against the reconstruction,
then the codec's own test, with the source flag left in place for the other readers. Scope per
audit §1.2: A3/A5 H.264; A4 (early skip) H.264 Veryfast-Slow, HEVC Faster/Fast, VVC
Faster-Medium; C3 H.264 Veryfast, HEVC Fast, VP9 Veryfast/Faster. Screen each at the rungs where
its reader is live (codec/rung screen kept). The candidate refined implementation is branch
`work/fastpath-merged`, now being rebuilt as `work/fastpath-h264` (audit §4.2); its refined
predicate is not on main.

Outcomes a reader may authorise. C3 on main selects a zero motion vector and bypasses the mode
trials, but residual coding remains available; the branch just above it (`inter_leaf.rs:63-79`) is
the one that codes a skip. A refined verdict may gate C3 and still send its zero-vector leaf
through normal residual coding. Converting that leaf to an unconditional copy is a different
experiment and needs its own screen. C3 belongs to step 3 only. Before screening, the
synthetic tests of §4.1 item 3: a luma ramp (the drift guard, §4.2), a chroma-only change including
NV12, a noisy still, and a poorly coded stationary background with its transition into motion.
A1/A2/A6 follow by their own experiments.

## Reviewer's open notes

- From step 1 (section above): rate control's cold start and the unknown static share read as 0 in the
  cadence strength, rate plan, spatial rates and second-reference hold (before dropping source
  levels routinely, step 7); about 21 instructions per superblock for the unknown-scene checks;
  slot identity kept in step by the encoder.
- From step 2b: `CompensableChange` still stores the frame's total scene SAD
  (`motion_analysis.rs:57`, `:103`) after its last reader went: removing the stored `change` field is
  an exact follow-up (only the share needs to survive). The CHANGELOG line "a cut is coded as an
  inter frame" is better as "a scene change alone no longer inserts a key".
- From step 2: the +0.08 % (2b) and +0.19 % (M2 alone) instruction rises were not shown to be
  inlining; the -0.28 % figure needs the rate log to be quoted.
