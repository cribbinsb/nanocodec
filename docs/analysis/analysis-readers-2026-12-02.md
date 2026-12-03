# Analysis results and their readers, 2026-12-02

Owner: "we should tidy this stuff up. If stuff isn't read we shouldn't generate it. We should
consider what is actually needed and useful, and make this more uniform across codecs, not a
random mess." Later: "the more stuff that can be in the common code the better."

This is an audit only. No code was changed. It describes main at 7a1a7799f. The parameter
values come from each codec's `DEFAULT_PARAMS` (`nanocodec params --codec C`, which is the
medium rung), with `presets/slowest.toml` and `presets/<codec>/<rung>.toml` laid over it, as
`presets.rs::preset_params` does. Cost figures are quoted from
`docs/analysis/absolute-profile-2026-12-02.md`, `docs/handoff/static-detect.md` or module
comments; where none gives a cost, it is "not known". Paths are relative to `crates/`.

**Changing today** (described as they are on main), marked **[changing]** below:

- The static flag is moving to a half-resolution source change (branch `work/recon-hevc`).
- The reference-error grid (`nc-analysis/src/reference_error.rs`,
  `nc-encoder/src/reference_error.rs`) is to be removed.
- The kept quarter rows (`nc-analysis/src/source_change.rs`) are to be removed.
- The shared static test is `nc-encoder/src/static_test.rs`.

## 1. Producers

> **Historical, removed 2026-12-03.** This section predates the one-path bundle and names what it deleted: source analysis and its switch (`analysis.recon_reference`, `ReferenceSource`, the kept source frames), row sampling (`analysis.frame_sample_rows`), even-row statistics (`analysis.preanalysis_rows`), the non-mean pyramid levels (`analysis.pyramid_downsample`), the search's own zero-vector SADs (`analysis.zero_sads_from_pre` is now the only behaviour) and the two-path scene fit. Every codec and preset now analyses against the reconstruction, whole frame, on 2x2-mean levels (docs/handoff/static-detect.md, "One path: built").

The analysis runs every frame whenever the encoder has a `source_analyzer` (`None` only when
the picture is too small for the pyramid, `encoder/construct.rs:713`). The entry point is
`Analyzer::analyze_with` (`nc-analysis/src/analyzer.rs:1203-1311`); its result is a
`FrameAnalysis` (analyzer.rs:132).

| Result | Computed | Granularity | When | Cost |
|---|---|---|---|---|
| Pyramid levels (half, quarter) | `pyramid.rs`, analyzer.rs:1227 | frame | every frame, except frames that reuse HME seeds or get an external seed; recon pyramids are swapped in from the coded frame's own levels (analyzer.rs:566) | not known |
| `PreAnalysis.blocks` (sum, squared deviations, `sad_prev`, static flag) | `preanalysis.rs:889-950` | 8x8 | every frame | memory-bound, about 55 cycles per MB on the Cortex-A78 |
| `PreAnalysis.macroblock_energy` | preanalysis.rs:870 | 16x16 | every frame | small |
| `PreAnalysis.static_fraction` | preanalysis.rs:423 / 1096; overwritten on the recon path (source_change.rs:139) | frame | every frame | small |
| `PreAnalysis.mean_luma` | preanalysis.rs (sampled rows) | frame | every frame | small |
| `PreAnalysis.sample: RowSample` | preanalysis.rs:411 | frame | every frame | none |
| `PreAnalysis.source_sads` **[changing]** | source_change.rs:146: one block row in four against the kept rows of the previous input | 8x8 | only with `analysis.recon_reference` | a quarter of the previous input's luma per turn |
| `PreAnalysis.sampled: SampledRows` **[changing]** | source_change.rs:144 | rows of 8x8 | only with `recon_reference` | as above |
| `PreAnalysis.corrected_sads` **[changing]** | preanalysis.rs:804 / 932 | 8x8 | `recon_reference` and a reference-error grid | see the grid |
| `repeats()`, `Analyzer::next_repeats_last` | preanalysis.rs:617; analyzer.rs:686 / 668 | frame | only when the structure reads repeats or `hold.enable` | +0.7 % of H.264 medium's instructions if run whole every frame |
| `MotionAnalysis.hme` | motion.rs (HME on the pyramid) | 64x64 | every frame with a reference | part of ME |
| `MotionAnalysis.fine` (best vector and SAD) | `motion.rs`, `SbSearchContext::run` | 8x8 | every frame with a reference | **the largest analysis cost**: analysis/ME is 17-27 % of T1 self instructions at every fastest rung |
| `MotionAnalysis.aggregated[3]` | motion.rs | 16, 32, 64 | every frame with a reference | part of ME |
| `MotionAnalysis.sb: Grid<SbStats>` | motion_analysis.rs | 64x64 | every frame with a reference | small |
| `MotionAnalysis.global` (tx, ty, zoom, `peak_displacement`, `inlier_fraction`) | `global.rs:115`, analyzer.rs:1275 | frame | every frame with a reference | small |
| `MotionAnalysis.effort` (search counters) | `effort.rs`, analyzer.rs:1259-1289 | frame | every frame with a reference | not known |
| `MotionAnalysis.reference_error: f32` **[changing]** | `recon_analysis.rs:125` | frame | non-zero only with `recon_reference` | none |
| `compensable_share()`, `residual_per_sample`, `mean_me_dist()`, `frame_sample*()` | `motion_analysis.rs` | frame | on demand | small |
| `FrameAnalysis.noise_sigma` | `noise.rs` (`frame_noise`) | frame | every frame | its per-frame medians, with siblings in `quality_cap.rs:193` and `layer_propagation.rs:358`, take 0.5-1.7 % of T1 |
| `FrameAnalysis.still: StillMap` | `still.rs:143` | 8x8 | every frame | about 0.4 % of an HEVC Fast P frame; the `source` runs **[changing]** duplicate the tracking on the recon path |
| `FrameAnalysis.reconstruction_slot` | analyzer.rs:1301 | frame | `Some` only with `recon_reference` | none |
| Reference-error grid **[changing]** | `encoder/reference_error.rs` `ErrorPass`, in the row-filter pass | 8x8 as four quarters | only with `recon_reference` (AV1 fast and medium) | **+0.73 % of instructions at AV1 fast, +0.54 % at AV1 medium** |
| Grain model | `grain.rs` | frame | only with `grain.*` | not known |

## 2. Readers

A "reader" is code outside `nc-analysis`. "Always" means no parameter turns it off.

### `PreAnalysis.blocks`

| Reader | Decision | Switch |
|---|---|---|
| `decision.rs:126 is_static` -> `inter_leaf.rs:70`; `static_trial.rs:124` | static-skip verdict, motion ranking | `decision.static_skip` (`static_test.rs`, `encoder/static_skip.rs`) |
| `recon_analysis.rs:186 analysis_sads` | zero-vector pruning | `decision.analysis_zero_prune` |
| `decision/measurer.rs:441 source_energy` | leaf RD, intra gate | always |
| `aq.rs` | AQ offsets | `rate.aq_strength`, `persist.*`, `layers.propagation`, key AQ |
| `reuse.rs` | reuse term | `persist.reuse` |
| `noise_skip.rs:227` | noise skip | `decision.noise_skip` |
| `block_plan.rs:262-268` (dark-cell share) | depth model | `structure.depth_model` |
| `scene.rs:66-75` | scene cut | `scene.detect` |
| `rate_control.rs:596 frame_sum` | spatial complexity hint | always |

### `PreAnalysis.static_fraction`

| Reader | Decision | Switch |
|---|---|---|
| `block_plan.rs:214`; `rate_plan.rs:204` | QP cadence strength | always |
| `rate_control.rs:589` `Complexity` | rate hint and levels | always |
| `frame_schedule.rs:336` -> `structure.rs` | adaptive temporal-layer gate | `layers.adaptive`, `layers.adaptive_max_static` |
| `block_plan.rs:271` | depth model | `structure.depth_model` |
| `picture_coding.rs:288` | fine-floor features | `planner.fine_floor_static` |
| `startup_lookahead.rs:60`, `base_layer.rs:318` | start-up caps | always |
| `spatial/rate_split.rs:380`, `layer_rate.rs:143` | spatial-layer rate split | SVC only |

### Other `PreAnalysis` results

| Result | Reader | Decision | Switch |
|---|---|---|---|
| `mean_luma` | `block_plan.rs:274` | depth model | `structure.depth_model` only |
| `source_sads` **[changing]** | `reuse.rs:515/779/913`; `noise_skip.rs:248` | reuse term; noise skip | `persist.reuse`; `decision.noise_skip` |
| `sampled.scene_change_sum` **[changing]** | `rate_control.rs:597` | temporal complexity hint | always (recon path) |
| `corrected_sads` **[changing]** | the `scene_change_sum` fallback for non-adjacent references (`encoder/rate_plan.rs:121`) | rate hint | recon path; **`corrected_sad()` has no non-test reader** |
| `repeat` | `frame_schedule.rs:335` | adaptive layer gate | `structure.reads_repeats()` |
| `next_repeats_last` | `held_frames.rs:87`, `spatial_encode/unit_schedule.rs:120` | frame hold | `hold.enable` |

### `MotionAnalysis`

| Result | Reader | Decision | Switch |
|---|---|---|---|
| `fine` | `search_seeds.rs:62`, `block_walk.rs:500` | the codec's search seeds | always |
| `fine` | `layer_propagation.rs:196` | layer propagation | `layers.propagation` |
| `fine` | `aq.rs:368`; `persistence.rs:60` | first-key MC refine; key persistence | AQ; `persist.*` |
| `fine` | `recon_analysis.rs:158`; `frame_tools.rs:113`; `split_override.rs:280`; `scene.rs:73` | zero prune; noise skip; split override; scene cut | each off in every shipped preset |
| `aggregated` | `partition_plan.rs:770`; `search_seeds.rs:63` | planner; seeds | always |
| `aggregated` | `spatial_encode.rs:1010` | next-layer HME seed | SVC |
| `sb` | `partition_plan.rs:1214`; `frame_end.rs:291` | planner depth limits; motion evidence | always |
| `sb` | `fine_floor.rs:113` | fine floor | `planner.fine_floor_*` |
| `hme` | **none outside nc-analysis** (next frame's seed) | | |
| `global` tx, ty, zoom | `frame_schedule.rs:312` | layer gate; QP cadence motion gate; inherited depth; fine floor | `layers.adaptive_max_camera_motion`; `rate.cadence_motion_gate`; `structure.inherited_depth`; `planner.fine_floor_camera` |
| `global.peak_displacement` | `startup_lookahead.rs:77` | start-up caps | always |
| `global.inlier_fraction` | **none** (only `examples/analyze.rs`) | | |
| `effort` | **none** (only the example and tests) | | |
| `reference_error` via `scene_blocks()` **[changing]** | `layer_propagation.rs:348`; `aq.rs:375/509`; `persistence.rs:64` | propagation; AQ motion terms; key persistence | `layers.propagation`; AQ; `persist.*` |
| `compensable_share()` | `frame_schedule.rs:333` | layer gate; cadence motion gate | `layers.adaptive_max_compensable`; `rate.cadence_max_compensable` |
| `residual_per_sample` | `recon_analysis.rs:207` | layer gate | `layers.adaptive_max_noise_residual` |

### `noise_sigma`

| Reader | Decision | Switch |
|---|---|---|
| AV1 `residual.rs:338`; `loop_filters.rs:363/657` | UV bypass; CDEF band and forced search | `av1.transform_rd_uv_max_noise_sigma` (255, in effect off); `av1.cdef_local_noise_full_search_sigma` |
| AV2 `backend.rs:833` | chroma delta | `av2.chroma_noise_scale` |
| `inheritance.rs:318` | inherited depth | `structure.inherited_depth` |
| `frame_tools.rs:416` | fitted shifts | `*_shift_noise` (H.264 / HEVC / VVC medium only) |
| inside analysis | next frame's static limits, still runs | always |

### `StillMap`

| Result | Reader | Decision | Switch |
|---|---|---|---|
| `blocks` | `decision.rs:134 is_still` | zero-vector shortcut | `decision.static_zero_vector` |
| `blocks`, runs | `reuse.rs` | reuse term | `persist.reuse` |
| `blocks` | `aq.rs:574` | periodic key AQ | `key_aq_qp` > 0 |
| `fraction` | `frame_schedule.rs:334` | layer gate | `layers.adaptive_min_still` / `_max_static` |
| running still share | key still boost, still-level damping | key and level | `rate.key_still_boost`, `rate.still_level_damping` |

## 3. The matrix

> **Historical, removed 2026-12-03.** This section predates the one-path bundle and names what it deleted: source analysis and its switch (`analysis.recon_reference`, `ReferenceSource`, the kept source frames), row sampling (`analysis.frame_sample_rows`), even-row statistics (`analysis.preanalysis_rows`), the non-mean pyramid levels (`analysis.pyramid_downsample`), the search's own zero-vector SADs (`analysis.zero_sads_from_pre` is now the only behaviour) and the two-path scene fit. Every codec and preset now analyses against the reconstruction, whole frame, on 2x2-mean levels (docs/handoff/static-detect.md, "One path: built").

Rungs: VF veryfast, Fr faster, F fast, M medium, S slow, Sr slower, VS veryslow. H.264, AV1
and VP9 run VF to Sr; HEVC and VVC run Fr to VS; AV2 runs Fr to Sr. **Bold** marks a cell
that differs from the majority of codecs at the same rung. "m" = a measured figure is written
beside the setting; "u" = unscreened or no figure.

**Off in every shipped preset:** `decision.noise_skip`, `planner.noise_split`,
`planner.split_override`, `planner.fine_floor_static` (and the other non-camera fine-floor
terms), `structure.depth_model`, `decision.analysis_zero_prune`, `analysis.zero_gate_net_*`,
`scene.detect`, `layers.adaptive_min_still`, `persist.strength`, `hold.code_skip`,
`rate.noise_floor_scale`, `analysis.hme_from_seed`.

**On at the same value everywhere:** `still.min_run` 8, `still.guard` 1, `hold.enable` 1,
`layers.adaptive` 1, `rate.cadence_period` 4, `rate.cadence_static_scaling` 1,
`rate.cadence_max_camera_motion` 2, `rate.cadence_max_compensable` 0.68, and
`rate.cadence_motion_gate` 1, which **each of the six codecs sets separately** over an engine
default of 0.

**The readers that vary:**

| Reader (switch) | H.264 | HEVC | AV1 | VP9 | AV2 | VVC | Reason given |
|---|---|---|---|---|---|---|---|
| Shared static test (`decision.static_skip`) | **all rungs** | off | off | off | off | off | "the other codecs' bounds are not yet fitted": an omission, not a measured reason |
| Still zero-vector shortcut (`decision.static_zero_vector`) | **VF** | **F** | off | **VF, Fr** | off | off | HEVC F and VP9 m; H.264 VF u. A checkerboard |
| Recon analysis (`analysis.recon_reference`) **[changing]** | off | off | **F, M** | off | off | off | m at AV1 |
| Gated temporal layers (`layers.count` 3) | **all rungs** | flat | **VF, Fr** | flat | **Fr, F** | flat | mostly m |
| Layer propagation | off | S, VS | **Fr**, S, Sr | **off** | M, S, Sr | M, S | m where on; VP9 and H.264 never screened |
| Reuse term (`persist.reuse`) | Fr-Sr | all | Fr-Sr | F-Sr | all | all | the fastest-rung offs are m; HEVC / AV2 / VVC fastest rungs never screened off |
| Reuse level price | off | off | off | **M, S, Sr** | off | off | VP9 m; never tried elsewhere |
| Inherited depth (`structure.inherited_depth`) | **off** | all | M, S, Sr | M, S, Sr | F-Sr | all | ons m; the fast-rung offs and H.264's off are u |
| Key still boost (`rate.key_still_boost`) | 6 | **4** | 0 at VF, 6 | **0 at VF and F**, 6 else | 6, **4 at F** | 6 | HEVC 4 m; VP9 F and AV2 F u: checkerboards |
| Still-level damping | 0.5 | **0** | 0 at VF, 0.5 | **0** | 0.5, **0 at F** | 0.5 | HEVC 0 m; VP9 0 u since 2026-11-18 |
| Fine floor, camera term | **off** | M, S, Sr | M, S, Sr | **S only** | M, S, Sr | M, S | the offs are "(not screened)" pins |
| Layer gate limits | 16 / 0.68 | (flat) | VF **64 / 1**, Fr 16 / 0.68 | (flat) | Fr **64 / 0.68**, F 16 / 0.68 | (flat) | AV1 VF 64 m; the rest copied from H.264 |
| Sampled frame scalars (`analysis.frame_sample_rows`) | **4 at VF** | 1 | 1 | 1 | 1 | 1 | m at H.264 VF |
| Even-row pre-analysis (`analysis.preanalysis_rows`) | 0 | 0 | 0 | **1 at VF** | 0 | 0 | u; its comment cites an H.264 faster setting that no longer exists |
| Variance AQ (`rate.aq_strength`) | 0 | 0 | 0 | **0.000302 at F** | 0 | 0 | u; a near-zero value that switches the AQ planning on (`aq.rs:134`) |
| Fitted linear shifts | **M only** | **M only** | 0 | 0 | 0 | **M only (HEVC's values copied)** | m at H.264 and HEVC medium; VVC u |

**Stale comments.** Several `DEFAULT_PARAMS` comments say "the other presets pin it off"
where most rungs now inherit the value: `structure.unified` at HEVC (backend.rs:938), AV1,
AV2 and VVC; `layers.propagation` at AV2 (backend.rs:1144).

## 4. Findings

### (a) Generated but never read, or read only in tests and label dumps

1. **The reference-error grid** **[changing]** and `PreAnalysis::corrected_sads`: +0.73 %
   (AV1 fast) and +0.54 % (AV1 medium) of instructions. The only live reader is the rate
   hint's `scene_change_sum` fallback for frames whose reference is not the previous frame
   (`encoder/rate_plan.rs:121`). Remove the grid together with that fallback: removing it
   alone changes AV1 fast and medium streams.
2. **`MotionAnalysis.effort`**: filled on every frame; read only by `examples/analyze.rs` and
   tests.
3. **`PreAnalysis.mean_luma`** and the dark-cell share: computed every frame; the only reader
   is the depth model, off in every shipped preset.
4. **`GlobalMotion.inlier_fraction`**: written by every fit; read only by the example.
5. **`MotionAnalysis.hme`**: published but read only inside nc-analysis; should be private
   analyzer state.
6. **Readers off in every shipped preset** (listed in section 3). Most are already lazy; their
   parameters and code are for the param-purge rule to decide.

### (b) Generated every frame, read only when a parameter is on

1. `mean_luma` and the dark-cell share: compute only when `structure.depth_model` is on.
2. VP9 fast's `rate.aq_strength = 0.000302`: set it to 0, or make the check test for an
   effective strength.
3. `noise_sigma` with its per-frame medians (0.5-1.7 % of T1 with its siblings). It has
   always-on internal readers, so check before making it lazy.
4. The still map's per-block runs: where both the reuse term and the zero-vector shortcut are
   off (H.264 VF, VP9 VF) only the frame fraction is needed. A small saving.
5. The source-change kept rows on the source path **[changing]**: kept only for frame hold.

### (c) Readers whose on/off pattern has no stated reason: proposed uniform settings

For the owner to decide. The proposals follow the monotone-ladder rule.

1. **The shared static test**: on only at H.264. Proposal: on everywhere, screened at each
   codec's two end rungs and medium, paired with the half-level source change. It addresses
   the profile's top defect (no static early exit).
2. **The still zero-vector shortcut**: a checkerboard. Proposal: fold it into one static
   early exit with item 1.
3. **Layer propagation**: scattered. Proposal: one switch point per codec, on from medium to
   the slow end, off at the fast rungs; screen VP9 and H.264 medium and slow.
4. **Key still boost and still-level damping**: Proposal: engine defaults 6 and 0.5; HEVC
   keeps its measured pins; re-screen VP9 and the VP9 F, AV2 F and AV1 VF pins.
5. **Inherited depth**: Proposal: on everywhere, with H.264 screened.
6. **Fine floor, camera term**: Proposal: -1 from medium to the slow end at all six.
7. **Reuse level price** (VP9 only): screen at one other codec's medium, then make it the
   default from medium or remove it.
8. **The reuse term's fastest-rung off**: Proposal: off at each codec's fastest rung, as one
   rule.
9. **Sampled frame scalars and even-row pre-analysis**: screen both at every codec's fastest
   rung, as one "fastest-rung analysis" setting.
10. **Layer-gate limits**: one set (16 / 0.68) wherever layers are on, keeping AV1 VF's
    measured 64.
11. **The fitted linear shifts**: one engine set fitted across codecs on all rungs, or delete
    them.
12. **`rate.cadence_motion_gate`**: identical in all six codecs. Make 1 the engine default and
    delete six table rows (exact).

## 5. Proposal: the analysis the engine needs

| Question | Keep | Readers | Drop or move |
|---|---|---|---|
| **Did this block change?** | One per-8x8 **source change**: the half-level source against the reference's half-level input **[changing]**, the noise-relative static flag from it, the frame's static share, one `StillMap` over that flag | static test / early exit; reuse; still plan; key still boost; damping; layer gate; cadence strength; rate hint | the reference-error grid and `corrected_sads`; the kept quarter rows, `source_sads`, `sampled`; the `StillMap.source` duplicate; `analysis.recon_static_step`, `analysis.recon_error_step` |
| **How does it move?** | `fine`, `aggregated`, `sb`, the global fit (tx, ty, zoom, peak), `compensable_share` | search seeds, planner, propagation, persistence, AQ, cadence motion gate, layer gate, inherited depth | `effort`, `inlier_fraction`; `hme` becomes private; `scene_blocks`' uniform allowance |
| **How noisy is the source?** | one `noise_sigma` per frame, from the source change | static limits, rate control's temporal noise, inherited depth, AV1 CDEF, AV2 chroma | the shifts' noise terms if the shifts go |
| **What will it cost to code?** | block moments and the 16x16 energy; `fine`'s SAD as the inter cost; `mean_me_dist` | leaf RD and intra gate, AQ, spatial hint, start-up caps | `mean_luma` and the dark-cell share |

## 6. Codec-local code that should be shared

Rows marked *(read)* were checked in today's code; rows marked *(grep)* were found by function
name and their bodies were not compared. The estimates are rough.

### 6.1 Status of the earlier candidates

| Source item | Status |
|---|---|
| Audit #16 still / static skip | **Done** (`f06954437`, `20633be21`); boilerplate left (6.2 item 4) |
| Audit #1 consensus defaults | quant part done; **`rate.*` open** (`rate.key_still_boost`, `rate.cadence_motion_gate`) |
| Audit #12 filter-search cadence | **Open** *(read)*: AV1 `backend/loop_filters.rs:640-668`; VVC `alf_search.rs:157`, `in_loop.rs:148` |
| Audit #19 early merge | **Open** *(read for HEVC)*: `nc-hevc/src/backend/inter_coding.rs:56` |
| Audit #20, #21, #23-#26 | **Open**, per that doc; not re-checked |
| Audit #2, 4-11, 13, 15, 17, 18, 22, 27, 28 | done; #3 and #14 decided not shared |
| Kernel-sharing sections 7, 8, 9 (scalar add-and-clip / SSE loops; quantize variants; merge plan #5, #6, #7, #10) | open per the doc |
| Sparse Hadamard intra costs | H.264 only; the other five open |

### 6.2 New items, ranked by the duplicated logic a move would remove

1. **Residual and pre-transform skip screens** *(grep)*, about 150-300 lines, in five codecs:
   H.264 `macroblock/residual_skip.rs:46-89` and `backend/residual.rs:585`; VP9
   `backend/residual_skip.rs`; AV1 `backend/residual.rs:751-757` and `mds3.rs:63`; AV2
   `pre_tx_skip.rs:75` and `block_coder/inter_search.rs:629/638`. The codec supplies its dead
   zones and transform size set; the engine owns the screen and its single parameter.
   Streams change.
2. **The final-stage intra screen** *(read: H.264, HEVC, AV1)*, about 200-400 lines, in six
   codecs: each takes the least-luma-SSE mode of a small set; they differ only in the mode
   lists. The codec supplies its mode list, a predict hook and the mode bits. Exact if the
   mode order is kept.
3. **Audit #20, #21 and #26**, about 170 lines.
4. **The static-skip boilerplate** *(read: HEVC, VP9, AV2)*, about 100 lines, exact:
   `static_skip_vector`, `zero_skip_vector`, `static_sad_limits`, `try_static_skip` repeat
   across codecs. H.264 differs for a syntax reason (`P_Skip` uses a predicted vector).
5. **Loop-filter search cadence and unchanged-CTU skips** (audit #12), about 50-80 lines.
   Streams change.
6. **SAO edge-offset search** (audit #23), about 250 lines, in HEVC and VVC. Streams change.
7. **H.264 intra NxN gates** *(grep)*: `backend/intra.rs:84`, `:270`, about 50-100 lines.
8. **Analysis-fed gates in one codec only**: AV1's UV bypass (`backend/residual.rs:335-339`),
   AV2's `av2.chroma_noise_scale`. About 20 lines.
9. **H.264-only sub-pel hook**: `subpel_skip_variance` (`backend/codec_backend.rs:325`).
10. **Parameter-table convergence**, about 30 rows: HEVC's and VVC's identical shift sets;
    `analysis.quadrant_min_sad_per_pixel` 4.0 at H.264, AV1 and VP9; the
    `rate.cadence_motion_gate` and `rate.key_still_boost` rows; H.264's
    `analysis.*_sad_per_pixel` zeros and `window_half_width 4`.

**Still to read, to confirm items 1, 2 and 7:** the VP9, VVC and AV2 `screen_intra` bodies;
VP9 `residual_skip.rs`; H.264 `residual_skip.rs` and `intra.rs:84-300`; AV1 and VVC
`try_static_skip`; AV2's CDEF cadence.
