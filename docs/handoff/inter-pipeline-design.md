# Inter-frame pipeline: one design (2026-12-03)

Read-only study on main 3729739e7. I did not build or run anything, so every cost below is quoted from the handoff docs. Four things I did not read and the design leans on: the two implementers' diffs (branch logs only), the planner's body, H.264's `try_static_skip` body, and openh264's function bodies (call order only).

## Corrections to the brief's facts

- **Analysis is not interleaved with coding.** `encode_frame` runs whole-frame analysis, then `plan_rate` (`encoder.rs:589`), then `code_frame` (`encoder.rs:625`). The interleaving is inside the analysis only: pre-analysis strip, pyramid band, search row, per 64-line SB row (`analyzer/pre_rows.rs:200-220`). `PrePass::so_far()` (`pre_rows.rs:215`) feeds that row search and frame hold, not coding.
- **The HME is already source against source at both levels.** A coded frame's own input pyramid is swapped into its slot (`analyzer.rs:531-535`) and the search takes `prev_quarter` / `prev_half` from it (`motion/row_search.rs:58-59`). Only the full-pel stage reads the reconstruction (`inputs.prev`). Exception: the frame after a resize, where levels are rebuilt from the reconstruction (`analyzer.rs:262-284`).
- **The HME SADs are discarded, as stated.** `hme()` returns only a vector (`motion.rs:1071-1080`); `hme_level1` returns `best.1` (`motion.rs:1150`).
- **A "skip" test at the zero vector already runs before the plan, but only there.** `early_static_superblock` (`picture_coding.rs:374`) requires `B::ZERO_STATIC_SKIP` (`static_skip.rs:295`). H.264's predicted `P_Skip` goes to its own backend test (`static_skip.rs:154-158`).

## A. The pipeline on main today

Mx marks a statistic measured more than once.

| # | Stage (file) | Measures, against which picture | Stores | Cost | Readers |
|---|---|---|---|---|---|
| 1 | Pre-pass, per 8x8 strip (`preanalysis.rs`, `PrePass::run_to`) | Mean and variance of the source; zero-vector 8x8 SAD against the reference picture (the reconstruction on that path) **[M1]**; scene SAD on source half levels (`motion/zero_sads.rs:38-57`); fills the half level **[M4]** | `PreAnalysis.blocks`, `scene_sads`, static flag and share | 0.91-1.03 M of a T1 frame (engine-cpu "Where a T1 frame's cost goes"); scene part 0.38-0.98 % of a frame (static-detect "Fixed costs") | Search gates, planner, static tests, rate plan, noise, still map |
| 2 | Pyramid band (`pyramid.rs`) | Quarter level from the half level | The frame's pyramid, swapped into the slot at refresh | `downscale_2x` 0.20 M (engine-cpu) | HME; next frames' scene grid |
| 3 | Search gates per SB (`motion.rs:749-826`) | Zero-vector SAD on even rows against the reconstruction **[M1 again]** unless `ZeroSads::PreAnalysis`; gates judged on scene SADs (`JudgedSads`, `motion.rs:769-772`) | `SbStats.zz_sad`, `search` path | Inside 4-6 | Early static's bypass list (`static_skip.rs:87`) |
| 4 | HME quarter 33x9, centre = best of zero / last vector / camera (`motion.rs:1030-1081`, `1155-1187`) | Source against source | Vector only; **SADs dropped** | Inside 4-6 | Stage 6 |
| 5 | HME half 8x3 (`motion.rs:1093-1151`) | Source against source | Vector only | Inside 4-6 | Stage 6 |
| 6 | Full-pel 8x3 plus predictors, quadrants, mixed motion (`motion.rs:1191-1287`) | Even-row SAD grid against the **reconstruction**; 85 squares each keep their best | `fine`, `aggregated[3]`, `me_dist`, `cost_variance_8x8`; `Fields::store` | Stages 3-6: 1.6-5.3 M per T1 frame (engine-cpu); `Fields::store` 0.90 M whatever the content (fast-analysis "What a coding-side exit cannot reach") | Planner, decision seed, global fit, next frame's seeds |
| 7 | Frame scalars (`analyzer.rs:1174-1200`) | Global fit on stage-6 vectors; noise; still tracker; optional scene matches on source half levels **[M5: a second match at the same vectors]** | `global`, `noise_sigma`, `still` | Global fit 0.21, noise 0.30, still 0.45 M (fast-analysis); scene match about 5.4 M per HEVC slow frame on `ducks` (static-detect "Rebased state") | Structure, cadence, rate control, HME seed, `camera_is_still` |
| 8 | Rate plan (`encoder/rate_plan.rs`) | Temporal hint, temporal noise from stages 1 and 6 | `FramePlan` | 1.36 M at AV1 veryfast T1 (fast-analysis) | Everything below |
| 9 | Skip runs, H.264 only (`skip_run.rs:127-151`) | Static flag, then 4x4 zero-vector SADs against the reference **[M1 third read]**, or the backend's own test at `P_Skip` | Run; deferred edges | A run member about 1,090 Ir against 5,970 on the leaf walk (fast-analysis "Profile first") | Entropy |
| 10 | Early static SB, zero-vector codecs (`static_skip.rs:280-313`), off in every preset | Free gates: still camera and (flag or bypass); then the same 4x4 SADs | Verdict for the SB | 5,500 Ir per accepted AV1 SB (fast-analysis) | Stage 12 |
| 11 | Planner, not H.264 (`partition_plan.rs:16-21`) | Luma residual **variance** at the search vector and at zero, whole-pel, against the reconstruction **[M2]** | `LeafStats.search`, `.zero` | 1.8-6.6 M per frame (fast-analysis) | Split decision; stage 13 cache (`decision.rs:488-493`) |
| 12 | Late static skip per leaf (`inter_leaf.rs:66-69`) | Same test as 10, offered top-down **[M1; repeated per node level, fast-analysis "The accept gate"]** | none | Shipped at H.264 only: 2.21 M of a 13.8 M static T1 frame (engine-cpu) | Entropy |
| 13 | Ranking (`decision.rs:444-454`, `737`) | Variance of zero, skip vector, cheap vectors, search vector, plus lambda x bits. The skip candidate is measured **again** here, in another unit (variance) than stages 9-12 (4x4 SADs) **[M3]** | Winner | `choose_inter_mode` 2.8-12.7 M per frame (fast-analysis) | 14-15 |
| 14 | Sub-pel (`decision.rs:765-808`) | Bilinear or codec-filter variance; skipped where the skip vector wins under `skip_no_refine_lambdas` | Vector | Inside 13 | 15 |
| 15 | Final stage, intra gate (`final_stage.rs`, `decision/intra_choice.rs`) | DC intra; codec pricing | Mode | Inside 13 | 16 |
| 16 | `encode_block` (backend) | Codec-exact prediction (a second prediction of the winner), transform, quantisation; AV1 `pre_tx_skip`, residual drop: **a third skip rule [M3]** | Reconstruction, syntax | 2.5-35 M per frame (fast-analysis) | Loop filters |
| 17 | Row loop filters (`row_filter.rs`) | Luma error per row; chroma ratio | Filtered reconstruction | 5-17 % of an AV1/AV2 T1 frame (engine-cpu) | Next frame |
| 18 | Refresh (`frame_end.rs:94`, `analyzer.rs:517-536`) | none | Slot takes this frame's source pyramid | near zero | Next frame's stages 1, 4, 5 |

Duplicates, in short:
- **M1:** zero-vector samples are read by the pre-pass, the gate's even-row SAD, the 4x4 static test, and again inside the variance.
- **M2/M3:** the residual at the skip or zero vector is measured as 4x4 SADs (static test), as a variance (planner, ranking) and as SSE or coefficients (backend skip rules).
- **M4:** resolved. The reference's half level is the source's, so there is no downscaled reconstruction; this is exactly what the Hadamard test lacks.
- **M5:** scene matches repeat a match the HME made and dropped.

## B. The references

| Order | openh264 (call order read in `svc_base_layer_md.cpp`, `svc_mode_decision.cpp`; bodies not read, detail from fast-analysis "How the references decide") | SVT-AV1 M12 rtc (`docs/reference/svt-av1-m12-rtc.md`) |
|---|---|---|
| Frame | Pre-pass: 8x8 SADs, background detection, scene-change detection | Picture analysis: half and quarter levels, variances |
| ME | none before coding | **Open loop, whole frame, source against source**: zero-vector gates, HME, 8x3 full-pel; stores per-block vector and SAD, `me_dist`, 8x8 cost variance |
| Per block, first | **Skip first**: the background and static judges, then `WelsMdInterJudgePskip` (:1883, :1906) calling `WelsMdPSkipEnc` (:1423): the predicted skip vector's SAD against neighbour and co-located skip SADs, then a real transform all-zero test (`WelsTryPYskip`, :1510) | Detectors pick a lighter path from ME statistics and neighbour / co-located skip; they never force a skip |
| Then | `WelsMdP16x16` motion search (:1894) only if not skipped; refinement (:2012) | Sub-pel on the ME vector; rank NEAREST, NEAR, NEW by variance plus rate; one survivor |
| Skip decided | Before ME, at the skip vector | **After** ME and ranking: `lpd1_should_perform_tx` on the winner's SSE with neighbour context, then an RD-biased skip check |

openh264 can test skip before ME because its ME is per macroblock in coding order, so the predicted vector exists. SVT cannot and does not: its ME precedes coding, and it gets cheapness from the zero-vector bypass inside ME plus a one-candidate decision. We have SVT's ME placement and want openh264's skip placement; that mismatch is the clash.

## C. Target design

### (i) The central statistics

Each is produced once. The Scene view is source against source on levels; the Residual view is against the reconstruction.

| Statistic | Granularity | View | Producer | Consumers |
|---|---|---|---|---|
| `scene_sad` | 8x8 cell | Scene | Pre-pass (exists) | Static flag and share, still map, noise, temporal hint, search gates, skip test's free accept gate |
| `static` flag, `still` run | Cell | Scene | Pre-pass, still tracker | Planner never-split, skip-test offer, structure |
| `hme_sad`, `hme_zero_sad` | SB | Scene | HME; keep the two numbers it already computes (`best.0` at `motion.rs:1048-1071`, the zero entry of `hme_centre`) | `compensable_share`, `noisy_still_residual`, global fit weights, layer propagation. Replaces the scene-match pass (M5) |
| `zero_sad` | Cell | Residual | Pre-pass, all rows (exists as `reference_sad`) | Search gate's residual figure (replacing the even-row read, M1), skip-test SAD levels, zero prune |
| `best` vector and SAD | 8, 16, 32, 64 | Residual | Full-pel (exists) | Planner, NEW seed, skip test's "candidate equals analysis vector" gate and its free reject |
| `me_dist`, `cost_variance_8x8` | SB | Residual | Full-pel (exists) | Planner |
| `skip_residual` | Block at the skip candidate | Residual | The skip test, once | The ranking's skip candidate (iv); the backend, so the block is not predicted again |
| `skipped` map, `skip_mv` | Cell, per slot | Coded outcome | Coding, at refresh | Next frame: co-located skip context; the analysis's skip-prior gate (iii) |

The scalars from `hme_sad` are per SB, not per cell. If a reader needs cell granularity (layer propagation at slow), that is the written reason for keeping the scene-match there only; I did not measure whether SB granularity serves it.

### (ii) Order of exits for a block

1. **Static background.** Scene `static` on every cell and a still camera, with `zero_sad` within the accept level. Needs stage 1 only. The answer is "vector 0, nothing changed". It is the skip test's zero case, not a second test, and it decides nothing where the codec's skip vector is not zero.
2. **Skip test at the codec's skip vector.** Free gates, then SAD levels, then the Hadamard middle. Needs the codec's skip vector (left and above coded), `zero_sad` or analysis SADs, and neighbour and co-located skip.
3. **Merge and cheap candidates** share the same measure through the ranking (iv). They are not a third early test: fast-analysis "The band test" shows 97 % of the false accepts on the losing clip are skips at another vector, which the ranking, not an early accept, should choose.
4. **Search vector, sub-pel, intra gate, final stage.**

### (iii) Analysis search against the skip test

Three options:

- **(a) Skip prior inside the analysis.** A gate on last frame's skip map and vector plus this frame's scene SAD. It is cheap and keeps the row-interleaved cache behaviour, but it is a prediction: the real skip vector is not known, and a wrong prior removes the search result a moving block needs.
- **(b) Analysis one SB row ahead of coding.** Coded vectors of the row above exist, so the true skip vector is known for most blocks. It costs a restructuring: frame-level readers of whole-frame analysis (the rate plan at `encoder.rs:589`, global fit, structure) would have to read the previous frame's values or a pre-pass-only value. It is also not SVT's shape, which ARCHITECTURE section 2 says needs a measurement to leave.
- **(c) Skip test inside the analysis** for predictable candidates: the same problem as (a), plus the engine test would live in two crates.

**Recommendation: (a) as a gate on the existing search-path choice, no new stage.** The static bypass already removes the search on 63-83 % of static-clip area (fast-analysis "Static blocks on disposable frames"). What remains unreachable is the fixed part (`Fields::store`, trackers, rate plan; 6.8 M of the brief's 19 M figure), which a skip prior does not touch either. So:

- First make the bypass path cost almost nothing: no `Fields::store` of 85 entries for a static SB, one flag instead. This is exact.
- Then extend the bypass with one condition: an SB whose co-located cells were all skipped at a vector equal to last frame's analysis vector, and whose `scene_sad` is unchanged within the static limit, takes `OnePosition` at that vector. This re-uses `SbSearch::OnePosition` and adds no mechanism.
- (b) is the right long-term shape only if, after this, measured analysis on skipped blocks is still material. Decide on that profile, not now.

### (iv) One residual measure, one threshold family

- **Measure:** the luma residual of the candidate's prediction, summarised once as a block SAD, the worst cell SAD, and the Hadamard peaks (max |DC|, max |AC|) of the 2x2-downscaled residual. Chroma is cell SADs. The early test produces it and the ranking consumes it for that candidate, instead of re-measuring a variance (M3).
- **Threshold family:** multiples of the codec's `dead_zones` (`backend.rs:1174`) only, in three levels: accept (SAD), reject (SAD), band (Hadamard peaks).
- **Folded in:** `skip_no_refine_lambdas` and AV1's `pre_tx_skip` energy rule become readers of the same summary. Their lambda units are not dead-zone units, so the first step is a unit conversion giving identical streams, with the constant recorded. I did not verify that this conversion is exact; it is the main risk.
- **Analysis reject:** `best.sad` materially below the candidate's SAD rejects the early skip. It is the same comparison as `analysis_zero_prune` (`decision.rs:350-360`), so they share one ratio parameter.
- **Level asymmetry:** the reference's half level is the source's, so the downscaled residual needs the reconstruction's level. Build it per offered block inside the fused kernel, not per frame: a per-frame `downscale_2x` of the reconstruction is 0.20 M (fast-analysis "The cheap form of the band") paid even where nothing is offered. This is the one justified exception to "scene questions from levels": it is a coding question, so it reads the reconstruction.

### (v) Temporal structure

- **Reference distance above 1.** Seeds are scaled; windows are not (`motion.rs:1012-1026` clamps seeds, windows are fixed constants). SVT scales its HME window by `ceil(5 x dist / 8)`. Recommend scaling the quarter-level window with distance up to the existing `HME_RANGE` maximum only if a fast loop on layered presets shows a gain; no new parameter otherwise. Not measured.
- **Disposable frames (`PictureUse`).** Not computed when nobody reads the frame: the next frame's seeds from it (`hme`, 32x32 and 16x16 fields), still-tracker and noise updates, the `skipped` map, chroma feedback (exists), and filters (exists). The engine-cpu doc says whether a T1 update changes later decisions is not measured, so each is a stream-changing step with its own loop.
- **Base against non-base thresholds.** Only through role prefixes (`nonbase.decision.*`), on the one scale. Evidence: HEVC non-base frames hold 70 % of the saving and a quarter of the loss (fast-analysis "Roles").

### (vi) Per-codec surface

Five hooks and nothing else:

1. `skip_vector(block, after_run)`: zero for no codec by constant; every codec answers from its first skip or merge predictor.
2. `predict_at(block, mv)`, returning the luma (and chroma) prediction the codec would code for a fractional candidate; whole-sample candidates are the engine's copy.
3. `dead_zones()` (exists).
4. Skip syntax: `arm_skip(block, mv)`, and `code_skip_run` where one skip symbol per block makes a run cheaper (H.264; written syntax reason).
5. `max_leaf_log2()` (exists): the largest skip block.

### (vii) Deleted when this is in place

- **Hooks:** `ZERO_STATIC_SKIP`, `takes_static_skips`, `arm_static_skip`, `static_skip_vector`, `try_static_skip`, `static_sad_limits`, `zero_skip_vector`, `joins_skip_run`, `copy_skip_run` (the engine copies), `prefer_cached_inter`, `cu_trial_skip_vector` if nothing else reads it (not checked).
- **Parameters:** `decision.static_skip_early`, `static_skip_chroma_scale`, `static_zero_vector`, `analysis_zero_prune` (into the reject ratio), `analysis.recon_reference` and the owner's bundle list, `h264.skip_pred_sad` if the neighbour-context gate replaces it (needs its loop), `av1.pre_tx_skip_energy`.
- **Code:** `EarlyStatic.bypassed` and `declined`; the 4x4 SAD test (`static_test::within_limits`) once the three-level test replaces it; H.264's own `P_Skip` residual test; `ZeroSads::Measured` and the even-row zero SAD; the scene-match pass (`source_match.rs`, 527 lines) unless (i)'s cell-granularity reason holds; `zero_residual.rs` Parseval variants if unread (not checked).

## D. Conflicts, instructions and build order

| # | Conflict or gap | Instruction |
|---|---|---|
| 1 | Implementer 1's `Scene` view lists motion scalars "from the HME's SADs", but the HME drops them (`motion.rs:1071`, `1150`) | Implementer 1: return and store `hme_sad` and `hme_zero_sad` per SB from the existing loops; no new search, kernel or pass. State in the commit that after a resize those levels are not source-built (`analyzer.rs:262`) |
| 2 | Implementer 2's gate "analysis zero-vector bypass" reads `SbSearch::Static`, which implementer 1's types may hide; `worst_analysis_cell` requires `on_reference && StatRows::All` (`static_skip.rs:415`), both going away | Implementer 1 lands first and exposes `Residual::zero_sad(cell)` and `Residual::search_path(sb)`. Implementer 2 rebases on those names and adds no accessor of its own |
| 3 | Implementer 2 has a fused Hadamard kernel in five ISA tiers (aa7c2bba5) that needs a downscaled reconstruction; implementer 1 guarantees the slot's half level is the source's | Implementer 2: the kernel downsamples the difference itself, per offered block. Neither adds a reconstruction level to `ReconLevels` |
| 4 | Two threshold families would exist after implementer 2: dead-zone multiples for the early test, lambda variance for the ranking's skip rule | Implementer 2: the test returns its summary and the ranking reads it for the skip candidate. Convert `skip_no_refine_lambdas` to the family as an identity-checked step before any tuning |
| 5 | "Static test" and "skip test" as two offers at two scales (`static_scale`, `static_skip.rs:217-238`) | Implementer 2: one test, one scale, the static case being the zero candidate with the Scene gate. Remove the late/early split and the top-down re-offer; one verdict per largest block, then per leaf |
| 6 | The skip test cannot remove the analysis search (analysis precedes coding) | Neither builds option (b). Implementer 1 makes the static path store nothing per block (exact). The `OnePosition` skip-prior gate is a later step with its own loop |
| 7 | H.264 skip runs and the unified test: runs call `static_skip_test` then the backend's `joins_skip_run` | Implementer 2: runs call the one engine test with `skip_vector(block, after_run)`; the backend's test goes |
| 8 | Fractional candidates "through the backend's own prediction": the result should not be predicted again in `encode_block` | Implementer 2: an accepted skip's prediction is written to the reconstruction by the test path (as `copy_zero_vector_prediction` does today, `static_skip.rs:161`) |

Build order, each with its check:

1. Implementer 1: single path plus typed views. Check: the owner's correctness gates (clippy, tests, `preset_identity` listing changes, conformance 732/732), then fast loops per codec at three rungs.
2. Implementer 1: `hme_sad` stored; scalars read it; scene-match pass removed where SB granularity serves. Check: the six-codec `scene_change.rs` extended to scalars; the crowd clip's structure as the target; fast loop.
3. Exact trims: `ZeroSads::PreAnalysis` everywhere (stream-changing where even-row SADs were used, so a fast loop, not identity); no `Fields::store` for static SBs. Check: identity for the second.
4. Implementer 2: hook surface (vi) with the test behaving as today's (scale off). Check: `preset_identity` identical; conformance with the test forced on.
5. Implementer 2: three-level test at the skip vector, the summary shared with the ranking. Check: identity for the unit conversion step; then a fast loop that includes the screen's losing clips (crowd_pp22_027, volleyball, vidyo1_pristine; the 12-clip DEV loop held none), then the local screen at the end rungs and medium.
6. Role prefix for non-base frames; disposable-frame omissions one at a time. Check: fast loop each, bundle screen.
7. Skip-prior gate in the analysis. Check: frame_cost on a static and a moving clip first; fast loop only if the profile shows the search on skipped blocks is material.
8. Deletions of (vii), with an independent audit.

## E. Open questions for the owner

1. **Analysis ahead of coding by one SB row (option b)?** Recommend no for now: decide after step 3's profile shows what search cost remains on blocks that end skipped.
2. **May the frame scalars be per SB (from the HME) rather than per cell?** Recommend yes, with the scene-match kept only at rungs whose reader is shown to need cells.
3. **Is the per-block downscale of the reconstruction inside the Hadamard kernel an acceptable exception to "scene questions from levels"?** Recommend yes: it is a coding question and costs nothing where no block is offered.
4. **Should `skip_no_refine_lambdas` and AV1's `pre_tx_skip` be forced onto dead-zone units even if the conversion is not stream-identical?** Recommend yes; treat a difference as a reader to fix and screen it as part of step 5.
5. **Should disposable frames stop updating the still tracker and noise estimate?** Recommend trying it behind the existing `PictureUse`, one at a time; the effect on later frames is not measured.

### Critical Files for Implementation
- /home/mark/stuff/cribbinsb/nanocodec/crates/nc-analysis/src/motion.rs
- /home/mark/stuff/cribbinsb/nanocodec/crates/nc-analysis/src/analyzer.rs
- /home/mark/stuff/cribbinsb/nanocodec/crates/nc-encoder/src/encoder/static_skip.rs
- /home/mark/stuff/cribbinsb/nanocodec/crates/nc-encoder/src/decision.rs
- /home/mark/stuff/cribbinsb/nanocodec/crates/nc-encoder/src/backend.rs
