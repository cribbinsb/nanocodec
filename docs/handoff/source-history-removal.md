# Source-history removal (owner order: no delayed source levels, the reconstruction instead)

Design and removal order: `docs/analysis/source-history-audit-2026-12-04.md` §4 (on branch
`work/source-audit`, a9cec0b29; not on main), accepted by the reviewer in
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
- **Cost:** about 21 instructions per superblock in `SbSearchContext::run` for the unknown-scene
  checks. If worth it: prepare the effective gates and network flag once per frame or row and
  pass the unwrapped scene slice to the known path (`JudgedSads::of` re-checks availability).
  Inspect the emitted code first.
- **Slot identity:** the committed mapping proves a past refresh, not buffer identity; the
  encoder must keep reference selection and pool replacement in step (no path found that
  substitutes an empty picture under an old tag).
- **structure.rs** is shared with `work/compensable-fix` (joint Measured/Unavailable
  observation for the noisy-still gate); step 1 touched only `MotionSignal::still_fraction`
  and its trend update.

## Step 2: dead readers (branch work/source-step2, 2026-12-04; owner decisions 2026-12-04)

- **M2 deleted:** the zero-gate network (`gate_net.rs`, `analysis.zero_gate_net_*`, its label
  columns and training scripts); the owner released it from the 2026-12-02 keep list.
- **E1 deleted:** the temporal-noise sigma (`temporal_noise`, `quality_cap::residual_sigma`,
  `nc_analysis::still_change`), the noise-relative floor (`rate.noise_floor_scale`,
  `rate.noise_floor_max_qp{,_starved}`) and the rate log's `residual_sigma` column. If a noise
  floor is wanted later, the audit proposes measuring the noise on the current input (a
  current-input noise floor, audit §4.4 stop rule), never from the delayed source history.
- **M1 kept:** the noise skip is reachable through the shipped `--still-camera` option; the owner
  made no change.
- **Scene-cut detector retired** (owner decision 2026-12-04, branch work/source-step2b): the
  detector (`scene.rs`), its analysis (`Scene::noisy_still_residual`), the cut-only clear of the
  noisy-still evidence and the suppression of a cut frame's observation, in single-layer and
  spatial scheduling. `scene.*` load as deprecated inputs with no effect. The sampled evidence
  stays (too little stationary support clears the trend; a supported moving sample updates it);
  a requested key keeps the evidence (loss recovery or a new receiver in the same scene). A future
  explicit source-switch signal would be the right trigger for a reset.

## Step 2 brief (as planned)

Readers live on no shipped preset (audit §1.2): **M1** noise skip (`noise_skip.rs:246`,
`frame_tools.rs:102`; `decision.noise_skip` 0), **M2** the gate network's scene-grid shift
(`gate_net.rs`, `motion.rs` gate shift; weight 0 everywhere), **E1** the temporal-noise
quality floor (`recon_analysis.rs:82`; `rate.noise_floor_scale` 0, `--rate-log` statistic
only; deleting it needs the owner's explicit decision), and the scene-cut detector
(`scene.detect` 0) only if the owner retires it, with `realuse_conformance.sh` coverage
replaced.

First commit: delete M1 and M2 (code, parameters, presets' pins, tests, docs), one commit,
check `preset_identity.py` over all presets (must be identical: none is live) and the reader
checker (`tools/ci/check_analysis_readers.py`, the approved f9200321c version). Ask the owner
about E1 and the cut detector before touching them. Steps 3 onward change streams and need
the local screen at the rungs each reader is live on (audit §4.1, §4.3-4.5).
