# Source-history audit (2026-12-04, revised after review)

Owner: "please do an audit of all remaining uses of the delayed low res-input frame and
determine in each case if using the reconstructed data would be same or better. We need to
design out this shit." And: "there is no way that 2x2 avg saying something is static can
matter vs reality in a properly designed system"; for the temporal-layer decision: "isn't the
property you're looking for block matching being successful with low error?"

So every reader below is asked what **coding** question it needs answered (will this block
code as a cheap copy; does the frame predict well; is another search worth its cost; should
bits be spent repairing this area), not "did the scene change".

Base: main 758a86492. Branch `work/source-audit` (not for landing). Diagnostic build: feature
`source-audit-diag` (`crates/nc-encoder/src/source_audit.rs`,
`crates/nc-analysis/src/shadow_audit.rs`); streams are identical with and without the record
(SHA-256 of all 32 streams compared, measured). Every verdict is marked **measured** (with its
data) or **from the code**.

## 0. What this revision changes

Two external reviews, both REVISE, both "proceed with the source-history removal plan"
(`~/nanocodec-data/work/astra-review-source-audit-20261204.md` on 7f87a26ec,
`~/nanocodec-data/work/astra-review-source-audit-2-20261204.md` on d4cc8af5e). Accepted in full.

First revision (d4cc8af5e):
- **Withdrawn:** the first version's conclusion that the encoder needs a delayed source half
  level per reference slot. No shipped inter-frame decision has been shown to require the old
  input pixels, and none of these measurements shows one.
- **Withdrawn:** "only 0-10 % of cells can be decided from the reconstruction" (a one-sided
  test). With `|Z-E| <= F <= Z+E` decided coverage is 0.4-61 % (table A), 0 violations in
  48,204,480 cells (measured; the reviewer reproduced the count).
- **Kept:** coding error obscures true input change (static clips: under 4 % decidable). It
  is a scene fact; no coding reader needs it (§3).
- Diagnostic: two-sided bounds; coverage, false accepts and false refusals with their
  denominators; the label from `CodecBackend::kept_leaf` plus H.264 skip runs; the flags'
  own threshold logged; the unrestricted search in shadow on a sample of bypassed
  superblocks; the step is the sample step (the first version used the native table's).

Second revision (this one):
- **Table B now scores the fast path's actual predicate.** d4cc8af5e scored an uncapped
  floating-point limit with drift at a third of it: far more permissive than `refined.rs`
  (its limit exceeded 10 a sample on 3,110 of 4,768 inter frames, reviewer). The diagnostic
  now uses the exact per-cell rule of `work/fastpath-merged` (3520153cb, `RefinedRule::at` /
  `RefinedLimit::admits`: limit = `max(1, min(clamp(max(0.3 x step, noise floor), 1, 10),
  0.1 x cell mean))` per sample, fixed-point drift `|diff| <= 84/256 x limit`), and an
  approximation of its whole accept per 16x16 unit (zero analysis vectors, hot 4x4 within 3x
  the codec's 4x4 bound, chroma 4x4 and 8x8 within the codec's bounds at scale 1, left and top
  units coded as copies). The claim "refuses at most 5 % of copies on 30/32 runs" is
  **withdrawn**: the exact predicate alone refuses 1-74 % of copies. Full-copy recall is
  reported beside luma-copy recall. Verdicts A3-A5, C3 move to "experiment needed".
- **Bypass replay uses a step available before the search** (the previous coded frame's, or
  the same layer's last), not the kept attempt's (search runs before rate planning,
  `encoder.rs:574` vs `:589`). The shadow result is restated: no misses by the defined
  whole-superblock SAD criterion; **coding quality unmeasured**; by a 64x64 cost criterion
  (shadow > 10 % cheaper than zero) the source gate bypasses 1,710 such superblocks and the
  candidate R_0.1 rule 22,407. R_0.1 alone is **rejected** as a search gate; A7/K1 move to
  "experiment needed". The shadow is the normal hierarchical entry with only the two outer
  bypasses lifted (it keeps the configured window exit and the original neighbours), on a
  fixed spatial phase that repeats every frame.
- **AV1 label:** AV1's `kept_leaf` counts a coded transform tree as luma residual even with
  every luma EOB zero (reviewer, `block_coding.rs:320`). The diagnostic now takes AV1's own
  "any luma coefficient" for the audit label only (`nc_encoder::audit_luma_coded`; production
  `kept_leaf` and reuse unchanged, streams identical to the previous diagnostic build); the
  label counts did not move on these 16 AV1 runs.
- **Layer criterion:** measured elsewhere today (coordinator, H.264), "best-match residual
  per sample / step" does **not** separate the noisy still (0.07-0.10) from layered clips
  (0.03-0.20): coding error dominates. The share of textured searched blocks moving
  coherently does (0.001 on stills, 0.03-0.43 moving). Table D averages B over all cells, not
  textured searched support; it is kept as a log only (§2, §4.5).
- New evidence cited: with both H.264 layering gates off, all three benchmark loss clips code
  within 0.2 dB of the 2026-12-02 release although the source static flag still over-reads
  (coordinator; files in §4.5). The reviewers' design notes
  (`~/nanocodec-data/work/astra-static-vs-motion-design-20261204.md`,
  `astra-review-compensable-fix-20261204.md`) are taken into §4.

## Answers first

1. **No coding decision has been shown to need the delayed source**, and none of the readers'
   questions is a source question (§3). This audit does not yet show that a reconstruction
   rule is as good for the coding shortcuts; that is the fast path's closed-loop screen. What
   it measures (table B): the source static flag mispredicts the coding outcome both ways
   (refuses 0-81 % of the cells the full path copies; 2-99.5 % of its accepts are not copies);
   the fast path's exact per-cell predicate refuses 1-74 % of copies and 1-99 % of its accepts
   are not copies; the approximate whole fast-path accept is precise (non-copies at most 0.8 %
   of its luma accepts, at most 10 % of its full-copy accepts) and refuses 22-100 % of copies.
   Neither the flag nor the predicate dominates; the deciding evidence is the coding result.
2. **The source search gate is conservative, and a bare step rule is not a replacement**
   (table C). By the defined whole-superblock SAD criterion no sampled bypass misses a gain;
   by the 64x64 cost criterion the source gate bypassed 1,710 superblocks the shadow search
   would make > 10 % cheaper, R_0.1 (at a step available before the search) 22,407; coding
   quality is unmeasured. The replacement to test is the probe rule of §4.3, judged first by
   actual ordinary coding on the discordant superblocks, then closed loop.
3. **Layer decision:** "best-match residual / step" does not separate a noisy still from
   layered content (coordinator's measurement); coherent motion on textured, searched blocks
   does. That is the compensable-fix line (§4.5).
4. **End state: no delayed source copy.** Removal order with the reviewers' dependencies,
   each step testable; two hard cases with rules and stop conditions; the drift guard as the
   fast path's explicit per-cell bound (§4).

## 1. Inventory

### 1.1 Producers: what is kept, and what it costs

Kept between frames (`crates/nc-analysis/src/analyzer.rs:135-236`, `SlotLevels`): the half
and quarter luma levels (2x2 means) of the **source** of the frame in each reference slot,
plus one spare pyramid for the next refresh. The input's own levels (`input_levels`) are
filled during pre-analysis and *move* into the slots the frame refreshes
(`reconstruction_refreshed`, `analyzer.rs:382`). No full-resolution source is kept.

**Memory at 1080p** (from the code: `Pyramid::new`, `Plane::new`, `conflict_free_stride`):

| level | size | border | stride x rows | bytes |
|---|---|---|---|---|
| half | 960x540 | 32 (pad_x 64) | 1088 x 604 | 657,152 |
| quarter | 480x270 | 48 (pad_x 64) | 704 x 366 | 257,664 |
| one pyramid | | | | **914,816 (0.87 MiB)** |

The delayed source levels come to (slots + 1) x 0.87 MiB: 1.7 MiB on a flat chain and more
with temporal layers. The input's own pyramid (0.87 MiB) is needed by the level search
whatever the reference is made of.

**Instructions** (measured: `tools/dev/frame_cost.py --labels`, build box, main 758a86492,
30 frames, 800 kbps, mean self-Ir per inter frame; diagnostic, one clip each). The
classifier is `~/nanocodec-data/scratch/source-audit/py/classify.py` and
`levelsearch.py`; the reports are in `~/nanocodec-data/scratch/source-audit/fcrep/`.

| bucket (functions) | H.264 vf crowd | H.264 vf static | AV1 med crowd | AV1 med static |
|---|--:|--:|--:|--:|
| scene pass: half-level zero-vector SADs, static flags (`ScenePass`, `is_static`, `with_static`, `SceneSad`) | 457 k | 460 k | 530 k | 565 k |
| input half-level fill (`downscale_2x`; needed for the level search anyway) | 221 k | 221 k | 221 k | 221 k |
| still tracker (`StillTracker`, `dilate`) | 362 k | 372 k | 363 k | 372 k |
| noise estimate + still-change counts | 235 k | 547 k | 108 k | 507 k |
| compensable share | 95 k | 93 k | 96 k | 93 k |
| RC temporal hint (`scene_change_sum`, `from_preanalysis`) | 490 k | 490 k | 490 k | 490 k |
| camera fit (`global::fit`, `is_textured`) | 122 k | 125 k | 122 k | 125 k |
| search gates on scene SADs (`zero_sads`) | 96 k | 236 k | 258 k | 618 k |
| **source-history scalars and flags, total** (not the saving: §6) | **2.58 M (7.0 %)** | **2.55 M (10.2 %)** | **3.27 M (2.5 %)** | **3.12 M (2.2 %)** |
| level search on source levels, inclusive (HME, HME level 1, quadrant, scene match, level builds) | 1.53 M (4.2 %) | 0.11 M | 3.68 M (2.8 %) | 0.40 M |
| mean inter frame | 36.9 M | 25.1 M | 129.6 M | 140.5 M |

Clips: `quick:crowd_mot17_09` (moving) and `layergate_fit:fit_static_otw283` (static), both
720p. At 1080p the per-sample buckets scale by 2.25x.

Moving the level search to reconstruction levels would not delete its cost. It would
*add* one half+quarter build per refreshed reference: about 0.27 M Ir per 720p frame, by
analogy with the input's own `downscale_2x` and `build_band` costs above.

### 1.2 Readers

The pinned checker (`tools/ci/check_analysis_readers.py`) has 33 `Scene` and 34 `Residual`
annotated rows (the first version said 69); it counts view acquisitions, not producers,
parameters or indirect consumers, so the table rows alone do not establish removal safety
(review). On main the generated table in `docs/handoff/static-detect.md` is **stale** (the check fails there).
Which codecs and presets each reader is live on is traced from the presets' effective
parameters (`tools/ci/uniform_settings_model.py`). All of it is from the code.

| # | reader (file:line) | source item read | decision fed | live on |
|---|---|---|---|---|
| A1 | `decision.rs:121` `is_static` → planner never-split `partition_plan.rs:610` | static flag | static node coded as a leaf, no split search | HEVC, AV1, VP9, AV2, VVC: all |
| A2 | → rd_split keep-plan `rd_split.rs:667` | static flag | no deeper/shallower trials | HEVC slow+, AV1/VP9/AV2 slow+, VVC slow+ |
| A3 | → late static skip `inter_leaf.rs:60`, `static_skip.rs:438` | static flag | residual-free skip offered | H.264 all |
| A4 | → early skip `static_skip.rs:652`, `inter_leaf.rs:437` | static flag | superblock settled / early offer | H.264 vf-slow, HEVC faster/fast, VVC faster-medium |
| A5 | → H.264 skip runs `skip_run.rs:139` | static flag | macroblock joins a skip run | H.264 all |
| A6 | → winner-walk veto `decision.rs:684` | static flag | no sub-pel walk | H.264 medium+, HEVC slower+, AV1 slower, VP9 all, AV2 slower, VVC veryslow |
| A7 | search static bypass `nc-analysis/src/motion.rs:787,1033` | static flags | zero vector, no search | **all** |
| B1 | `rate_control.rs:566` static fraction | static share | still share, cadence strength | all (RC) |
| B2 | `structure.rs:488-511` via `frame_schedule.rs:305` | static share, still fraction | adaptive layers' static gate | H.264 all, AV1 vf/faster, AV2 faster/fast |
| B3 | `block_plan.rs:210` `cadence_depth` | static share, compensable, camera | frame depth (second ref, propagation role, reuse price) | see consumers: HEVC all, AV1 medium+, VP9 fast+, AV2 fast+, VVC all |
| B4 | `frame_schedule.rs:85-95` | camera + static share | second-reference hold on a moving camera | AV1 slow, VP9 slow |
| B5 | `rate_plan.rs:198`, `:184` | static share | fixed-QP cadence | fixed QP only (not in the benchmark) |
| B6 | `spatial_encode/layer_rate.rs:144,283` | static share | spatial layer rates | spatial modes only |
| C1 | `block_plan.rs:40` → `reuse.rs:472`, `still_plan.rs:61` | still map | reuse plan, pre-key still hold | `persist.reuse`: H.264 faster+, HEVC all, AV1 faster+, VP9 fast+, AV2 all, VVC all |
| C2 | `frame_end.rs:247` → `reuse.rs:688,690` | still map | reuse observation/tracking | as C1 |
| C3 | `picture_coding.rs:568` → `inter_leaf.rs:73` | still map | still block takes zero vector, no trials | H.264 vf, HEVC fast, VP9 vf/faster |
| C4 | `block_plan.rs:108` → `aq.rs:616` | still map | periodic-key AQ | HEVC medium+ |
| C5 | `spatial_encode/upper_layers.rs:240,423` | still map | upper-layer reuse/AQ | spatial only |
| D1 | `frame_tools.rs:391,422` | noise sigma | sub-pel shifts; sub-pel walk gate | shifts: H.264/HEVC/VVC medium; walk: AV1 vf-fast, AV2 faster/fast |
| D2 | `frame_tools.rs:124` | noise sigma | inheritance backoff; AV1 chroma RD; AV1 CDEF (spatial) | inherited depth presets; AV1 fast |
| D3 | `scene_change.rs:66` `static_level_limit`, `motion.rs:765` gate shifts | noise sigma | the static limit itself; gate shifts | all; shifts H.264/HEVC/VVC medium |
| D4 | `upper_layers.rs:284` | noise sigma | upper layers | spatial only |
| E1 | `recon_analysis.rs:82` `temporal_noise` | still changes | quality floor | **none** (`rate.noise_floor_scale` 0; `--rate-log` statistics only) |
| F1 | `motion_analysis.rs:62` compensable share → `structure.rs:486-503` (noisy-still veto, max-compensable gate) | quarter-level SAD pair + scene grid | flat vs layered | H.264 all, AV1 vf/faster, AV2 faster/fast |
| F2 | → `rate_plan.rs:113` cadence motion hint | compensable, camera | RC cadence strength | all (RC) |
| F3 | `scene.rs:66` `noisy_still_residual` | scene grid x (1 - compensable) | scene-cut inter cost; **also the adjacent-frame layer veto** (`frame_schedule.rs:321`, `structure.rs:489`) | cut: none (`scene.detect` 0); veto: as B2 |
| G1 | `analyzer.rs:913` `camera_fit` (source HME vectors) → `picture_coding.rs:43` | camera | early skip's free level | H.264 vf-slow, HEVC faster/fast, VVC faster-medium |
| G2 | → `picture_coding.rs:289` fine floor | camera | planner floor | HEVC medium-slower, AV1 medium+, VP9 slow, AV2 medium+, VVC medium/slow |
| G3 | → structure, cadence, RC start-up (`startup_lookahead.rs`) | camera | as B2/F2 | as B2/F2 |
| H1 | `rate_control.rs:563` temporal hint | Σ 1+sqrt(4 L) | inter-frame complexity for the bit model | all (RC) |
| I1 | `aq.rs:554` base MC concentration (`SceneBlocks`) | HME vector + SAD pair, scene grid | base-frame AQ | HEVC medium-slower, VP9 slow+, VVC faster-slow |
| I2 | `aq.rs:412` first-key MC refine (`SceneBlocks`) | same | first-key refine block QP | H.264 faster+, HEVC all, AV1 faster+, VP9 fast+, AV2 all, VVC all |
| J1 | `reuse.rs:547,745,876` | scene change per cell | reuse plan; how fast the reuse term forgets error | as C1 |
| K1 | `motion/zero_sads.rs:54` gates (static / one-position / skip-HME) | scene grid | how much search a superblock gets | all but H.264 medium-slower |
| K2 | `motion/quadrant.rs:89`, `motion.rs:1068-1084` (`scene_match_under`) | half-level matches | quadrant search; full-pel window exit | quadrant: medium+ of H.264/AV1/VP9/AV2, HEVC medium+; exit: undetermined from the code |
| L1 | `motion/level_search.rs` HME + level 1 | reference **source** half/quarter levels | full-pel search centres (seeds) | all |
| M1 | `noise_skip.rs:246`; `frame_tools.rs:102` | scene change, camera still | noise map | **none** (`decision.noise_skip` 0) |
| M2 | `gate_net.rs` / `motion.rs:752` | scene grid | gate shift | **none** (weight 0) |
| N | `labels.rs:*`, `frame_end.rs:100`, `controls.rs:54` | various | label dump / accessor | diagnostics only |


## 2. Measurements (revised diagnostic)

**Runs** (measured): 8 clips x 2 rungs (300 and 1200, scaled per clip as the benchmark does) x
{H.264 veryfast, AV1 medium}, 150 frames, the benchmark CBR command
(`frame_cost.encode_argv`), native on the build box, 80 s, no paid AWS. Each encode was
run twice, with and without the record: all 32 stream hashes identical. Data:
`remote-out/audit/out6/*.jsonl` in this worktree (gitignored); runner
`remote-out/audit/run_audit.py`; summaries `~/nanocodec-data/scratch/source-audit/py/summ3.py`
(full tables in `summ6.txt` there), `doc_tables.py`, `bypass_rules.py`. The drone clips
(`neda_manor`, `rva_jaani`) are from the sealed held-out set: diagnosis only.

Symbols, per whole 8x8 luma cell of an inter frame (full-row SADs):

| symbol | meaning |
|---|---|
| Z | input against the reference **reconstruction**, zero vector |
| B | the same at the analysis' 8x8 vector |
| E | the reference frame's own coded error (its reconstruction against its source) |
| F | input against the reference frame's **source** (full resolution; kept only by the diagnostic) |
| lim | 4 x the level limit the static flags were set with (previous frame's noise; equal to the frame-end limit on 141-149 of 149 frames per run) |
| S | the analysis' source static flag |
| label | what the kept coding made of the cell: **luma copy** = primary reference, zero vector, no luma coefficient (`KeptLeaf::zero_copy`; on AV1 the backend's own "any luma coefficient", see §0); **full copy** = also no chroma residual; H.264 skip-run members are full copies |
| rc | the fast path's exact per-cell refined predicate (`work/fastpath-merged` 3520153cb, `RefinedLimit::admits`) at the coding's sample step, the flags' noise and the cell's source sum |
| fp | an approximation of the fast path's whole accept, per 16x16 unit: rc and a zero analysis 8x8 vector on all four cells, every 4x4 luma SAD within 3x the codec's 4x4 bound (`hot_4x4_bound`), both chroma planes' 4x4 and 8x8 SADs within the codec's bounds at scale 1, left and top units coded as copies. Stricter than the fast path where the preset scales its bounds up; a unit judged alone |

Valid bounds: `|Z-E| <= F <= Z+E`. "Sure static" = `Z+E <= lim`; "sure changed" =
`|Z-E| > lim`; the rest is undecided. FA = false accept (predictor accepts, label says no);
FR = false refusal (predictor refuses, label says yes). Every rate names its denominator.

### Table A. Scene truth with two-sided bounds (a scene fact, not a coding one)

Denominator: cells whose reference source the diagnostic kept (all whole inter cells).
Bound violations (sure static but F changed, or sure changed but F static): **0 in every
run** (measured).

| run | cells | F static | decided (sure static + sure changed) | sure static | sure changed | S false static: % cells / % F-changed | S false changed: % cells / % F-static |
|---|--:|--:|--:|--:|--:|--:|--:|
| crowd AV1 med 1200 | 2145600 | 64.7 | **26.3** | 1.6 | 24.7 | 3.0 / 8.4 | 0.2 / 0.3 |
| crowd AV1 med 300 | 2145600 | 64.7 | **24.5** | 0.4 | 24.1 | 3.0 / 8.4 | 0.2 / 0.3 |
| crowd H.264 vf 1200 | 2145600 | 61.8 | **27.8** | 1.4 | 26.3 | 3.4 / 8.9 | 0.2 / 0.3 |
| crowd H.264 vf 300 | 2145600 | 61.8 | **26.8** | 0.5 | 26.3 | 3.4 / 8.9 | 0.2 / 0.3 |
| pan AV1 med 1200 | 2145600 | 34.7 | **52.8** | 9.2 | 43.5 | 2.2 / 3.4 | 0.2 / 0.7 |
| pan AV1 med 300 | 2145600 | 34.7 | **48.4** | 6.6 | 41.8 | 2.2 / 3.4 | 0.2 / 0.7 |
| pan H.264 vf 1200 | 2145600 | 30.0 | **59.3** | 7.8 | 51.5 | 1.8 / 2.6 | 0.2 / 0.7 |
| pan H.264 vf 300 | 2145600 | 30.0 | **54.8** | 5.0 | 49.8 | 1.8 / 2.6 | 0.2 / 0.7 |
| otw283 AV1 med 1200 | 2145600 | 91.5 | **1.0** | 0.2 | 0.8 | 5.2 / 61.6 | 0.0 / 0.0 |
| otw283 AV1 med 300 | 2145600 | 91.5 | **0.6** | 0.1 | 0.5 | 5.2 / 61.6 | 0.0 / 0.0 |
| otw283 H.264 vf 1200 | 2145600 | 91.5 | **1.0** | 0.3 | 0.7 | 5.2 / 61.6 | 0.0 / 0.0 |
| otw283 H.264 vf 300 | 2145600 | 91.5 | **0.6** | 0.1 | 0.5 | 5.2 / 61.6 | 0.0 / 0.0 |
| neda AV1 med 1200 | 1197960 | 13.3 | **60.8** | 2.5 | 58.4 | 3.8 / 4.4 | 0.0 / 0.3 |
| neda AV1 med 300 | 1197960 | 13.3 | **48.8** | 1.3 | 47.5 | 3.8 / 4.4 | 0.0 / 0.3 |
| neda H.264 vf 1200 | 1197960 | 13.3 | **57.4** | 0.7 | 56.6 | 3.8 / 4.4 | 0.0 / 0.3 |
| neda H.264 vf 300 | 1197960 | 13.3 | **45.8** | 0.4 | 45.5 | 3.8 / 4.4 | 0.0 / 0.3 |
| jaani AV1 med 1200 | 1197960 | 46.6 | **14.0** | 0.6 | 13.4 | 18.2 / 34.2 | 0.0 / 0.1 |
| jaani AV1 med 300 | 1197960 | 46.6 | **6.4** | 0.2 | 6.2 | 18.2 / 34.2 | 0.0 / 0.1 |
| jaani H.264 vf 1200 | 1197960 | 43.7 | **18.2** | 0.4 | 17.8 | 17.0 / 30.2 | 0.0 / 0.1 |
| jaani H.264 vf 300 | 1197960 | 43.7 | **9.4** | 0.1 | 9.3 | 17.0 / 30.2 | 0.0 / 0.1 |
| lowlight AV1 med 1200 | 536400 | 57.6 | **30.8** | 9.9 | 20.9 | 4.6 / 10.8 | 0.4 / 0.8 |
| lowlight AV1 med 300 | 536400 | 57.6 | **22.7** | 4.5 | 18.2 | 4.6 / 10.8 | 0.4 / 0.8 |
| lowlight H.264 vf 1200 | 536400 | 50.2 | **31.9** | 3.6 | 28.4 | 4.2 / 8.4 | 0.5 / 0.9 |
| lowlight H.264 vf 300 | 536400 | 50.2 | **27.2** | 1.7 | 25.5 | 4.2 / 8.4 | 0.5 / 0.9 |
| hospital AV1 med 1200 | 536400 | 99.4 | **3.9** | 3.9 | 0.0 | 0.6 / 98.7 | 0.0 / 0.0 |
| hospital AV1 med 300 | 536400 | 99.4 | **0.4** | 0.4 | 0.0 | 0.6 / 98.7 | 0.0 / 0.0 |
| hospital H.264 vf 1200 | 536400 | 99.4 | **2.3** | 2.3 | 0.0 | 0.6 / 98.7 | 0.0 / 0.0 |
| hospital H.264 vf 300 | 536400 | 99.4 | **0.4** | 0.4 | 0.0 | 0.6 / 98.7 | 0.0 / 0.0 |
| homes390 AV1 med 1200 | 2145600 | 36.5 | **24.7** | 8.0 | 16.7 | 3.7 / 5.8 | 0.1 / 0.2 |
| homes390 AV1 med 300 | 2145600 | 36.5 | **20.7** | 5.2 | 15.5 | 3.7 / 5.8 | 0.1 / 0.2 |
| homes390 H.264 vf 1200 | 2145600 | 36.5 | **22.2** | 7.5 | 14.7 | 3.7 / 5.8 | 0.1 / 0.2 |
| homes390 H.264 vf 300 | 2145600 | 36.5 | **19.4** | 4.1 | 15.3 | 3.7 / 5.8 | 0.1 / 0.2 |

Reading: the reconstruction decides 24-61 % of cells on moving content (mostly "sure
changed"), 6-32 % on jaani, low light and the noisy still, and under 4 % on the clean static
clips, where coding error is larger than the noise-level limit. The source flag's own error is
"static but changed at full resolution": 3-11 % of F-changed cells on moving content, 30-34 %
on jaani (the 2x2-mean cancellation), and large shares of the tiny F-changed sets of the static
clips. None of this says what coding should do; table B does.

### Table B. Against the coding label (what the full path coded)

Denominator: all whole inter cells (every one labelled, 100 % coverage). Accepts % of cells;
FA % of the predictor's accepts (luma label); FR % of the cells the coding copied, for the luma
label and the full-copy label (a skip discards chroma too). The full per-label tables, with
the zero-vector-only variant, are in `summ6.txt`.

| run | luma copy % | full copy % | S: acc / FA % acc / FR % luma / FR % full | rc (exact per-cell predicate): acc / FA % acc / FR % luma / FR % full | fp (approx. fast-path unit accept): acc / FA % acc / FR % luma / FR % full |
|---|--:|--:|--:|--:|--:|
| crowd AV1 med 1200 | 58.7 | 56.5 | 67.5 / 19.8 / 7.7 / 7.7 | 68.8 / 23.1 / 9.9 / 9.6 | 15.5 / 0.3 / 73.7 / 73.1 |
| crowd AV1 med 300 | 62.8 | 61.3 | 67.5 / 17.6 / 11.4 / 11.2 | 44.6 / 21.3 / 44.1 / 43.6 | 6.3 / 0.0 / 89.9 / 89.7 |
| crowd H.264 vf 1200 | 68.8 | 68.4 | 65.1 / 6.5 / 11.6 / 11.4 | 58.9 / 9.1 / 22.1 / 21.9 | 26.4 / 0.1 / 61.7 / 61.5 |
| crowd H.264 vf 300 | 82.8 | 81.8 | 65.1 / 2.5 / 23.4 / 22.6 | 28.9 / 3.3 / 66.2 / 65.9 | 8.8 / 0.0 / 89.4 / 89.3 |
| pan AV1 med 1200 | 15.5 | 15.2 | 36.7 / 64.7 / 16.5 / 15.9 | 47.0 / 76.3 / 28.3 / 28.1 | 4.1 / 0.1 / 73.5 / 72.9 |
| pan AV1 med 300 | 13.6 | 13.3 | 36.7 / 73.3 / 28.2 / 27.4 | 37.0 / 81.5 / 49.8 / 49.5 | 2.1 / 0.0 / 84.6 / 84.2 |
| pan H.264 vf 1200 | 39.4 | 39.3 | 31.6 / 17.6 / 33.9 / 33.8 | 36.8 / 36.2 / 40.5 / 40.4 | 8.4 / 0.0 / 78.7 / 78.6 |
| pan H.264 vf 300 | 67.3 | 67.2 | 31.6 / 4.9 / 55.3 / 55.3 | 23.9 / 13.4 / 69.2 / 69.2 | 5.1 / 0.0 / 92.5 / 92.5 |
| otw283 AV1 med 1200 | 83.0 | 80.3 | 96.7 / 16.3 / 2.5 / 2.4 | 92.4 / 12.1 / 2.2 / 2.3 | 56.8 / 0.2 / 31.8 / 31.0 |
| otw283 AV1 med 300 | 90.1 | 88.8 | 96.7 / 9.4 / 2.7 / 2.7 | 92.0 / 9.0 / 7.0 / 6.8 | 61.0 / 0.1 / 32.3 / 31.6 |
| otw283 H.264 vf 1200 | 91.1 | 90.3 | 96.7 / 7.8 / 2.1 / 2.0 | 89.1 / 2.2 / 4.3 / 4.1 | 69.4 / 0.0 / 23.8 / 23.2 |
| otw283 H.264 vf 300 | 96.2 | 96.0 | 96.7 / 3.3 / 2.8 / 2.8 | 87.1 / 1.7 / 11.0 / 11.0 | 68.2 / 0.1 / 29.2 / 29.1 |
| neda AV1 med 1200 | 0.4 | 0.4 | 17.0 / 99.5 / 78.2 / 77.7 | 43.6 / 99.1 / 3.7 / 3.7 | 0.0 / - / 100.0 / 100.0 |
| neda AV1 med 300 | 1.2 | 1.1 | 17.0 / 98.6 / 80.8 / 80.5 | 40.1 / 97.7 / 23.8 / 23.9 | 0.0 / - / 100.0 / 100.0 |
| neda H.264 vf 1200 | 5.3 | 5.2 | 17.0 / 83.4 / 47.1 / 45.8 | 36.0 / 88.5 / 22.6 / 22.9 | 0.0 / - / 100.0 / 100.0 |
| neda H.264 vf 300 | 21.1 | 20.5 | 17.0 / 66.2 / 72.7 / 72.2 | 24.1 / 67.3 / 62.7 / 62.4 | 0.0 / - / 100.0 / 100.0 |
| jaani AV1 med 1200 | 39.6 | 38.8 | 64.8 / 45.1 / 10.0 / 9.9 | 88.0 / 55.6 / 1.4 / 1.3 | 0.0 / - / 100.0 / 100.0 |
| jaani AV1 med 300 | 48.1 | 47.6 | 64.8 / 36.9 / 15.1 / 15.1 | 76.3 / 45.7 / 14.0 / 13.9 | 0.0 / - / 100.0 / 100.0 |
| jaani H.264 vf 1200 | 58.1 | 57.9 | 60.7 / 20.7 / 17.2 / 17.2 | 78.3 / 30.6 / 6.5 / 6.4 | 0.0 / - / 100.0 / 100.0 |
| jaani H.264 vf 300 | 79.4 | 79.2 | 60.7 / 9.3 / 30.7 / 30.7 | 53.1 / 12.5 / 41.5 / 41.5 | 0.0 / - / 100.0 / 100.0 |
| lowlight AV1 med 1200 | 15.5 | 14.1 | 61.7 / 76.9 / 8.0 / 7.8 | 60.9 / 79.8 / 20.8 / 20.7 | 1.3 / 0.6 / 92.0 / 92.0 |
| lowlight AV1 med 300 | 20.6 | 19.4 | 61.7 / 72.2 / 17.0 / 16.7 | 41.1 / 75.5 / 51.1 / 51.0 | 0.5 / 0.3 / 97.8 / 97.8 |
| lowlight H.264 vf 1200 | 52.3 | 51.2 | 54.0 / 24.2 / 21.8 / 21.6 | 42.9 / 33.2 / 45.2 / 45.1 | 0.0 / - / 100.0 / 100.0 |
| lowlight H.264 vf 300 | 78.9 | 78.5 | 54.0 / 5.9 / 35.6 / 35.4 | 23.5 / 11.0 / 73.5 / 73.5 | 0.0 / - / 100.0 / 100.0 |
| hospital AV1 med 1200 | 85.8 | 84.6 | 100.0 / 14.2 / 0.0 / 0.0 | 94.3 / 10.5 / 1.7 / 1.7 | 38.6 / 0.0 / 55.0 / 55.0 |
| hospital AV1 med 300 | 91.2 | 89.2 | 100.0 / 8.8 / 0.0 / 0.0 | 95.4 / 6.8 / 2.5 / 2.5 | 71.2 / 0.0 / 21.9 / 21.6 |
| hospital H.264 vf 1200 | 91.8 | 88.1 | 100.0 / 8.2 / 0.0 / 0.0 | 83.6 / 1.2 / 9.9 / 8.5 | 0.0 / - / 100.0 / 100.0 |
| hospital H.264 vf 300 | 96.5 | 96.3 | 100.0 / 3.5 / 0.0 / 0.0 | 91.5 / 0.9 / 6.0 / 6.0 | 0.0 / - / 100.0 / 100.0 |
| homes390 AV1 med 1200 | 80.9 | 73.5 | 40.1 / 11.1 / 56.0 / 55.4 | 72.2 / 13.8 / 23.1 / 23.1 | 14.9 / 0.8 / 81.7 / 80.6 |
| homes390 AV1 med 300 | 86.4 | 81.9 | 40.1 / 10.6 / 58.5 / 58.0 | 65.6 / 11.6 / 32.8 / 32.8 | 12.3 / 0.1 / 85.7 / 85.3 |
| homes390 H.264 vf 1200 | 83.4 | 82.1 | 40.1 / 4.4 / 54.1 / 54.1 | 71.0 / 9.3 / 22.8 / 22.8 | 28.0 / 0.3 / 66.5 / 66.0 |
| homes390 H.264 vf 300 | 94.0 | 93.4 | 40.1 / 1.8 / 58.1 / 58.1 | 60.7 / 3.4 / 37.6 / 37.6 | 23.4 / 0.1 / 75.1 / 75.0 |

Caveat (from the code): on H.264 the late static skip and skip runs are offered on S, so S's
accepts partly cause the copies they are scored against; its refusals that the coding copied
anyway are a lower bound on what an S-free offer finds. On AV1 medium there is no static skip
offer, so the label is less tied to S.

Reading (measured): S mispredicts the coding outcome in both directions. The exact per-cell
predicate (rc) is not better across the board: it refuses fewer copies than S on the drones
(except jaani H.264 300) and the noisy still, more on crowd, pan, low light and the clean static
clips (e.g. lowlight H.264 300: 73.5 % against 35.6 %). The approximate whole accept (fp) is
precise but refuses most copies, and accepts nothing on 12 runs (both drones on both codecs;
hospital and low light on H.264), where its bounds at scale 1 or the neighbour test bind (not
diagnosed further). fp is a lower envelope of the fast path and rc an upper one, so
the fast path refuses at least rc's FR. No verdict follows from this table: the fast path's
closed-loop screen decides. The two-sided sure-static bound is useless for coding (accepts
0-10 %).

### Table C. The search a bypassed superblock would have had (shadow, outer bypasses lifted)

A fixed 1-in-4 superblock pattern (`(7 col + 3 row) mod 4 = 0`, the same phase every frame).
For a superblock a gate bypassed (static or one-position), the normal hierarchical search
entry ran in shadow, with only the two outer bypasses lifted: it keeps the configured window
exit and the original neighbours (position counts set aside; streams identical). "Matters" =
removes >= 20 % of the zero SAD **and** >= 0.1 sample step per sample, over the whole
superblock. "cost10" = the shadow's 64x64 SAD-plus-vector cost is more than 10 % under the
zero vector's. Neither is kept-leaf RD or coded quality: a small moving region can gain while
the 4,096-sample mean stays under "matters".

| run | bypassed SBs sampled | shadow 64x64 cost < 0.9 x zero cost | 8x8 SAD removed (sum, % of zero SAD) | removed per sample, x step (mean) | 8x8 gain >= 20% and >= 0.1 step/sample | nonzero 64x64 vector | cells copied in bypassed | mean positions/shadow SB | searched SBs sampled | searched: SAD removed % | searched: gain >= 20% and >= 0.1 step |
|---|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|
| crowd AV1 med 1200 | 2008 | 0.8 | 10.9 | 0.006 | 0.0 | 24.4 | 89.5 | 322 | 6932 | 60.5 | 31.5 |
| crowd AV1 med 300 | 2008 | 2.9 | 16.1 | 0.004 | 0.0 | 67.8 | 88.5 | 322 | 6932 | 48.6 | 8.8 |
| crowd H.264 vf 1200 | 4816 | 1.4 | 10.3 | 0.006 | 0.0 | 31.4 | 97.2 | 165 | 4124 | 62.4 | 48.8 |
| crowd H.264 vf 300 | 4816 | 1.2 | 13.3 | 0.005 | 0.0 | 70.2 | 99.0 | 165 | 4124 | 49.6 | 13.8 |
| pan AV1 med 1200 | 1139 | 9.7 | 36.9 | 0.004 | 0.0 | 84.3 | 62.7 | 263 | 7801 | 56.1 | 27.5 |
| pan AV1 med 300 | 1139 | 20.0 | 43.2 | 0.003 | 0.0 | 90.2 | 42.1 | 263 | 7801 | 43.9 | 6.6 |
| pan H.264 vf 1200 | 1763 | 10.3 | 20.2 | 0.004 | 0.0 | 82.9 | 94.5 | 145 | 7177 | 59.2 | 34.9 |
| pan H.264 vf 300 | 1763 | 13.7 | 17.9 | 0.002 | 0.0 | 94.4 | 99.3 | 145 | 7177 | 45.5 | 8.0 |
| otw283 AV1 med 1200 | 6260 | 0.0 | 1.7 | 0.002 | 0.0 | 0.1 | 84.1 | 318 | 2680 | 1.3 | 0.3 |
| otw283 AV1 med 300 | 6260 | 0.0 | 3.7 | 0.003 | 0.0 | 5.3 | 91.6 | 318 | 2680 | 2.8 | 0.0 |
| otw283 H.264 vf 1200 | 8612 | 0.0 | 1.3 | 0.002 | 0.0 | 0.0 | 92.0 | 164 | 328 | 2.8 | 0.0 |
| otw283 H.264 vf 300 | 8612 | 0.0 | 2.7 | 0.003 | 0.0 | 3.7 | 96.6 | 164 | 328 | 3.9 | 0.0 |
| neda AV1 med 1200 | 0 | - | - | 0.000 | - | - | - | 0 | 5066 | 54.1 | 52.6 |
| neda AV1 med 300 | 0 | - | - | 0.000 | - | - | - | 0 | 5066 | 37.3 | 5.8 |
| neda H.264 vf 1200 | 76 | 15.8 | 18.7 | 0.009 | 0.0 | 97.4 | 52.4 | 166 | 4990 | 47.8 | 62.4 |
| neda H.264 vf 300 | 76 | 0.0 | 16.3 | 0.003 | 0.0 | 97.4 | 60.8 | 166 | 4990 | 28.4 | 0.5 |
| jaani AV1 med 1200 | 959 | 0.3 | 4.2 | 0.004 | 0.0 | 1.7 | 83.1 | 308 | 4107 | 5.5 | 1.4 |
| jaani AV1 med 300 | 959 | 0.0 | 7.9 | 0.005 | 0.0 | 6.3 | 86.7 | 308 | 4107 | 6.3 | 0.0 |
| jaani H.264 vf 1200 | 2194 | 6.3 | 6.0 | 0.008 | 0.0 | 18.9 | 87.5 | 163 | 2872 | 10.9 | 4.4 |
| jaani H.264 vf 300 | 2194 | 7.0 | 10.6 | 0.008 | 0.0 | 41.4 | 94.2 | 163 | 2872 | 13.7 | 0.2 |
| lowlight AV1 med 1200 | 176 | 12.5 | 28.0 | 0.012 | 0.0 | 71.0 | 71.7 | 300 | 2059 | 48.5 | 16.2 |
| lowlight AV1 med 300 | 176 | 10.2 | 27.3 | 0.006 | 0.0 | 93.2 | 65.0 | 300 | 2059 | 38.4 | 2.0 |
| lowlight H.264 vf 1200 | 705 | 14.2 | 20.6 | 0.010 | 0.0 | 75.3 | 90.8 | 163 | 1530 | 51.3 | 26.7 |
| lowlight H.264 vf 300 | 705 | 5.4 | 15.0 | 0.004 | 0.0 | 85.7 | 98.5 | 163 | 1530 | 39.3 | 3.9 |
| hospital AV1 med 1200 | 2227 | 0.0 | 1.1 | 0.001 | 0.0 | 0.0 | 85.8 | 273 | 8 | 2.1 | 0.0 |
| hospital AV1 med 300 | 2227 | 0.0 | 2.6 | 0.003 | 0.0 | 0.4 | 91.2 | 273 | 8 | 3.9 | 0.0 |
| hospital H.264 vf 1200 | 2235 | 0.0 | 0.9 | 0.002 | 0.0 | 0.0 | 91.8 | 141 | 0 | - | - |
| hospital H.264 vf 300 | 2235 | 0.0 | 2.2 | 0.003 | 0.0 | 0.0 | 96.5 | 141 | 0 | - | - |
| homes390 AV1 med 1200 | 963 | 7.7 | 34.2 | 0.006 | 0.0 | 77.8 | 96.0 | 246 | 7977 | 3.5 | 0.0 |
| homes390 AV1 med 300 | 963 | 3.5 | 30.5 | 0.004 | 0.0 | 92.2 | 91.5 | 246 | 7977 | 4.6 | 0.0 |
| homes390 H.264 vf 1200 | 2940 | 4.4 | 13.6 | 0.006 | 0.0 | 31.9 | 97.2 | 153 | 6000 | 2.3 | 0.0 |
| homes390 H.264 vf 300 | 2940 | 0.9 | 11.8 | 0.004 | 0.0 | 44.4 | 98.6 | 153 | 6000 | 3.3 | 0.0 |

**Candidate reconstruction bypass rule R_0.1**, replayed on the same sampled superblocks:
bypass when Z per sample <= 0.1 x a sample step **available before the search** (the
previous coded frame's, "prev", or the same temporal layer's last, "layer"); the kept
attempt's step is shown for reference only. "Matters" is judged at the kept step. Per run:
bypassed % / bypassed that matter / bypassed with cost10.

| run | SBs sampled | matter (kept step) | source gate: bypassed % / of them matter / cost10 | R_0.1 kept step: bypassed % / matter / cost10 | R_0.1 prev step: bypassed % / matter / cost10 | R_0.1 same-layer step: bypassed % / matter / cost10 |
|---|--:|--:|--:|--:|--:|--:|
| crowd AV1 med 1200 | 8940 | 2181 | 22.5 / 0 / 17 | 61.2 / 0 / 187 | 61.4 / 6 / 182 | 61.4 / 6 / 182 |
| crowd AV1 med 300 | 8940 | 610 | 22.5 / 0 / 58 | 83.1 / 0 / 1031 | 83.5 / 29 / 1030 | 83.5 / 29 / 1030 |
| crowd H.264 vf 1200 | 8940 | 2012 | 53.9 / 0 / 66 | 61.2 / 0 / 215 | 60.5 / 11 / 171 | 61.0 / 0 / 201 |
| crowd H.264 vf 300 | 8940 | 569 | 53.9 / 0 / 57 | 81.0 / 0 / 849 | 81.0 / 1 / 834 | 81.0 / 1 / 835 |
| pan AV1 med 1200 | 8940 | 2144 | 12.7 / 0 / 110 | 59.5 / 0 / 2231 | 59.4 / 0 / 2212 | 59.4 / 0 / 2212 |
| pan AV1 med 300 | 8940 | 516 | 12.7 / 0 / 228 | 82.6 / 0 / 3711 | 82.9 / 36 / 3718 | 82.9 / 36 / 3718 |
| pan H.264 vf 1200 | 8940 | 2506 | 19.7 / 0 / 181 | 59.7 / 0 / 2602 | 58.0 / 175 / 2448 | 59.3 / 0 / 2574 |
| pan H.264 vf 300 | 8940 | 574 | 19.7 / 0 / 242 | 82.6 / 0 / 3872 | 84.3 / 100 / 4047 | 82.2 / 0 / 3831 |
| otw283 AV1 med 1200 | 8940 | 8 | 70.0 / 0 / 0 | 44.2 / 0 / 0 | 43.0 / 0 / 0 | 43.0 / 0 / 0 |
| otw283 AV1 med 300 | 8940 | 1 | 70.0 / 0 / 3 | 65.2 / 0 / 3 | 65.4 / 0 / 3 | 65.4 / 0 / 3 |
| otw283 H.264 vf 1200 | 8940 | 0 | 96.3 / 0 / 0 | 22.1 / 0 / 0 | 21.8 / 0 / 0 | 21.8 / 0 / 0 |
| otw283 H.264 vf 300 | 8940 | 0 | 96.3 / 0 / 0 | 53.0 / 0 / 0 | 52.3 / 0 / 0 | 52.3 / 0 / 0 |
| neda AV1 med 1200 | 5066 | 2664 | 0.0 / 0 / 0 | 17.4 / 0 / 694 | 17.3 / 13 / 684 | 17.3 / 13 / 684 |
| neda AV1 med 300 | 5066 | 293 | 0.0 / 0 / 0 | 54.0 / 0 / 1804 | 53.5 / 24 / 1757 | 53.5 / 24 / 1757 |
| neda H.264 vf 1200 | 5066 | 3112 | 1.5 / 0 / 12 | 7.4 / 0 / 168 | 7.2 / 0 / 158 | 7.2 / 0 / 158 |
| neda H.264 vf 300 | 5066 | 27 | 1.5 / 0 / 0 | 54.1 / 0 / 1491 | 53.9 / 0 / 1484 | 53.9 / 0 / 1484 |
| jaani AV1 med 1200 | 5066 | 59 | 18.9 / 0 / 3 | 34.0 / 0 / 23 | 30.4 / 0 / 25 | 30.4 / 0 / 25 |
| jaani AV1 med 300 | 5066 | 0 | 18.9 / 0 / 0 | 70.0 / 0 / 21 | 71.4 / 0 / 37 | 71.4 / 0 / 37 |
| jaani H.264 vf 1200 | 5066 | 125 | 43.3 / 0 / 139 | 22.9 / 0 / 127 | 21.6 / 0 / 139 | 22.5 / 0 / 138 |
| jaani H.264 vf 300 | 5066 | 5 | 43.3 / 0 / 153 | 67.4 / 0 / 642 | 66.8 / 1 / 792 | 67.8 / 0 / 722 |
| lowlight AV1 med 1200 | 2235 | 333 | 7.9 / 0 / 22 | 58.0 / 0 / 473 | 58.3 / 3 / 467 | 58.3 / 3 / 467 |
| lowlight AV1 med 300 | 2235 | 41 | 7.9 / 0 / 18 | 89.8 / 0 / 689 | 90.2 / 8 / 676 | 90.2 / 8 / 676 |
| lowlight H.264 vf 1200 | 2235 | 409 | 31.5 / 0 / 100 | 57.6 / 0 / 475 | 56.5 / 33 / 476 | 57.0 / 0 / 455 |
| lowlight H.264 vf 300 | 2235 | 60 | 31.5 / 0 / 38 | 90.6 / 0 / 647 | 92.1 / 14 / 669 | 90.2 / 0 / 639 |
| hospital AV1 med 1200 | 2235 | 0 | 99.6 / 0 / 0 | 42.2 / 0 / 0 | 39.9 / 0 / 0 | 39.9 / 0 / 0 |
| hospital AV1 med 300 | 2235 | 0 | 99.6 / 0 / 0 | 53.3 / 0 / 0 | 53.2 / 0 / 0 | 53.2 / 0 / 0 |
| hospital H.264 vf 1200 | 2235 | 0 | 100.0 / 0 / 0 | 8.0 / 0 / 0 | 7.9 / 0 / 0 | 7.9 / 0 / 0 |
| hospital H.264 vf 300 | 2235 | 0 | 100.0 / 0 / 0 | 27.6 / 0 / 0 | 27.3 / 0 / 0 | 27.3 / 0 / 0 |
| homes390 AV1 med 1200 | 8940 | 0 | 10.8 / 0 / 74 | 54.7 / 0 / 140 | 54.1 / 0 / 141 | 54.1 / 0 / 141 |
| homes390 AV1 med 300 | 8940 | 0 | 10.8 / 0 / 34 | 78.9 / 0 / 88 | 78.8 / 0 / 88 | 78.8 / 0 / 88 |
| homes390 H.264 vf 1200 | 8940 | 0 | 32.9 / 0 / 128 | 39.9 / 0 / 135 | 39.7 / 0 / 135 | 39.7 / 0 / 135 |
| homes390 H.264 vf 300 | 8940 | 0 | 32.9 / 0 / 27 | 65.6 / 0 / 34 | 65.6 / 0 / 34 | 65.6 / 0 / 34 |

cost10 among bypassed, all runs: source gate 1710, R_0.1 prev step 22407

Reading (measured): (1) the source gate bypasses no superblock that matters by the SAD
criterion, and 1,710 by the cost criterion: **no misses by the defined SAD criterion on the
sampled superblocks; coding quality unmeasured**; (2) R_0.1 at an available step misses up to
175 superblocks that matter (pan H.264 1200, prev step; up to 36 with the same layer's step)
and bypasses 22,407 cost10 superblocks: rejected as a stand-alone gate; (3) on static clips
with a coarse reference it bypasses far less than the source gate (hospital H.264 8 % against
100 %): extra work for no gain, the first hard case (§4.3). Next measurement: actual ordinary
coding of a small sample of the discordant pan superblocks and partial-motion blocks, then the
closed-loop screen.

### Table D. B/step and Z/step per frame, logged (no gate tested here)

Per inter frame: B per sample / sample step and Z per sample / step, averaged over **all**
cells (not the textured searched support a layer criterion needs); the source scalars the
current layer gates read; the share of frames above the base layer (adaptive layers are live
on H.264 veryfast, not AV1 medium).

| run | frames | median B/step | p90 B/step | median Z/step | share of frames on layer > 0 | source static share (mean) | source compensable (mean) |
|---|--:|--:|--:|--:|--:|--:|--:|
| crowd AV1 med 1200 | 149 | 0.062 | 0.121 | 0.153 | 0.0 | 0.68 | 0.40 |
| crowd AV1 med 300 | 149 | 0.029 | 0.057 | 0.056 | 0.0 | 0.68 | 0.40 |
| crowd H.264 vf 1200 | 149 | 0.072 | 0.146 | 0.124 | 26.2 | 0.65 | 0.40 |
| crowd H.264 vf 300 | 149 | 0.041 | 0.053 | 0.061 | 26.2 | 0.65 | 0.40 |
| pan AV1 med 1200 | 149 | 0.067 | 0.088 | 0.145 | 0.0 | 0.37 | 0.38 |
| pan AV1 med 300 | 149 | 0.032 | 0.056 | 0.054 | 0.0 | 0.37 | 0.38 |
| pan H.264 vf 1200 | 149 | 0.054 | 0.129 | 0.124 | 73.2 | 0.32 | 0.46 |
| pan H.264 vf 300 | 149 | 0.030 | 0.052 | 0.047 | 73.2 | 0.32 | 0.46 |
| otw283 AV1 med 1200 | 149 | 0.110 | 0.261 | 0.111 | 0.0 | 0.97 | 0.00 |
| otw283 AV1 med 300 | 149 | 0.076 | 0.214 | 0.077 | 0.0 | 0.97 | 0.00 |
| otw283 H.264 vf 1200 | 149 | 0.154 | 0.301 | 0.154 | 0.0 | 0.97 | 0.00 |
| otw283 H.264 vf 300 | 149 | 0.099 | 0.166 | 0.099 | 0.0 | 0.97 | 0.00 |
| neda AV1 med 1200 | 149 | 0.109 | 0.219 | 0.228 | 0.0 | 0.17 | 0.02 |
| neda AV1 med 300 | 149 | 0.066 | 0.113 | 0.103 | 0.0 | 0.17 | 0.02 |
| neda H.264 vf 1200 | 149 | 0.167 | 0.191 | 0.305 | 0.0 | 0.17 | 0.02 |
| neda H.264 vf 300 | 149 | 0.073 | 0.081 | 0.100 | 0.0 | 0.17 | 0.02 |
| jaani AV1 med 1200 | 149 | 0.116 | 0.248 | 0.120 | 0.0 | 0.65 | 0.00 |
| jaani AV1 med 300 | 149 | 0.071 | 0.162 | 0.074 | 0.0 | 0.65 | 0.00 |
| jaani H.264 vf 1200 | 149 | 0.133 | 0.280 | 0.137 | 18.1 | 0.61 | 0.00 |
| jaani H.264 vf 300 | 149 | 0.074 | 0.156 | 0.076 | 18.1 | 0.61 | 0.00 |
| lowlight AV1 med 1200 | 149 | 0.071 | 0.119 | 0.140 | 0.0 | 0.62 | 0.23 |
| lowlight AV1 med 300 | 149 | 0.028 | 0.061 | 0.046 | 0.0 | 0.62 | 0.23 |
| lowlight H.264 vf 1200 | 149 | 0.069 | 0.159 | 0.123 | 58.4 | 0.54 | 0.29 |
| lowlight H.264 vf 300 | 149 | 0.028 | 0.059 | 0.043 | 58.4 | 0.54 | 0.29 |
| hospital AV1 med 1200 | 149 | 0.114 | 0.248 | 0.114 | 0.0 | 1.00 | 0.00 |
| hospital AV1 med 300 | 149 | 0.093 | 0.235 | 0.094 | 0.0 | 1.00 | 0.00 |
| hospital H.264 vf 1200 | 149 | 0.181 | 0.369 | 0.181 | 0.0 | 1.00 | 0.00 |
| hospital H.264 vf 300 | 149 | 0.137 | 0.273 | 0.137 | 0.0 | 1.00 | 0.00 |
| homes390 AV1 med 1200 | 149 | 0.083 | 0.183 | 0.085 | 0.0 | 0.40 | 0.00 |
| homes390 AV1 med 300 | 149 | 0.056 | 0.123 | 0.058 | 0.0 | 0.40 | 0.00 |
| homes390 H.264 vf 1200 | 149 | 0.109 | 0.199 | 0.110 | 0.0 | 0.40 | 0.00 |
| homes390 H.264 vf 300 | 149 | 0.075 | 0.135 | 0.076 | 0.0 | 0.40 | 0.00 |

Reading (measured): the static clips read higher B/step (0.08-0.18) than the layered crowd and
pan (0.03-0.07), and the drone (0.07-0.17) overlaps both: B/step does not separate. The
coordinator's separate H.264 measurement agrees (noisy still 0.07-0.10 against layered
0.03-0.20) and finds that the share of textured searched blocks moving coherently separates
(0.001 on stills, 0.03-0.43 moving) (§4.5).

## 3. Per reader: the coding question, the reconstruction figure, the verdict

Reader ids are §1.2's (the pinned checker has 33 `Scene` and 34 `Residual` annotated rows;
the review mapped all 33 Scene rows onto these families). "Stored" figures are ones the
analysis already keeps per 8x8 against the reconstruction: pre-analysis' zero-vector SAD and
signed sum (Z, `reference_sum_diffs`), the motion field's best vector and SAD (B), the
aggregated 16/32/64 fields, and (after coding) `KeptLeaf` per leaf. Data for "measured":
`remote-out/audit/out6` (tables A-D) unless another file is named. Pass/fail numbers are
judged on the local screen (`nceval.quick --local`) unless stated.

| reader | coding question it needs answered | reconstruction figure that answers it | verdict | basis |
|---|---|---|---|---|
| A3 late static skip, A4 early skip, A5 H.264 skip runs | Will this block code as a zero-vector copy with no residual at this quantiser, and is the copy within a bound of the input? | The fast path's refined test against the reconstruction (`refined.rs`, per cell: limit `max(1, min(clamp(0.3 x step, 1..10), 0.1 x cell mean))` per sample, signed change within 84/256 of it), zero vectors, hot-4x4 and chroma guards, left/top copied, then the codec's own skip test | **experiment needed** | measured, table B: S refuses 0-81 % of the cells the coding copies and 2-99.5 % of its accepts are not copies; the exact per-cell predicate refuses 1-74 % (neither dominates). Pass: `work/fastpath-merged`'s local screen IMPROVES at each rung where it is live, with its dark-content and drift tests passing; fail otherwise. Not decided by this audit |
| C3 still block takes zero vector, no trials | Same as A3 (a coding shortcut, not a still-map question) | as A3 | **experiment needed** (as A3) | measured, table B; the review's point that C3 is a coding shortcut is accepted |
| A1 planner never-split, A2 RD keep-plan | Does a whole-node copy settle the node, i.e. would no child or vector code better? | the fast path's refined test (`refined.rs`) on every 8x8 of the node **and** zero best vectors (B == Z) on all its cells | **experiment needed** | Pass: missed winning splits (forced ordinary decision in shadow on a 1-in-16 node sample) <= 1 % of nodes and the local screen IMPROVES at the A1/A2 rungs; fail: either misses. From the code: a tolerable zero residual alone does not prove the split RD-optimal |
| A6 winner-walk veto | Would the sub-pel walk improve this leaf? | Z vs B gap per cell: no walk where B >= 0.95 Z (zero is the match) and Z <= 0.3 step | **experiment needed** | Pass: walk-skipped leaves whose shadow walk gains > 1 % of their cost under 2 % of skipped leaves, local screen at A6 rungs; fail otherwise |
| A7, K1 search bypass / one-position / skip-HME gates | Is another search worth its work here? | Z per sample against a step known before the search (same layer's last), then a one-position probe at the neighbour or co-located previous vector before any full search (§4.3) | **experiment needed** | measured, table C: by the whole-SB SAD criterion the source gate misses no sampled superblock; by the 64x64 cost criterion it bypasses 1,710 the shadow makes > 10 % cheaper, coding quality unmeasured. The bare rule R_0.1 at an available step misses up to 175 that matter and bypasses 22,407 cost10 superblocks: rejected alone. Pass/fail in §4.3 |
| K2 quadrant search, full-pel window exit; L1 HME seeds | Where should the full-pel window be centred? | HME and quadrant on half/quarter levels **of the reconstruction** the full-pel search reads | **experiment needed** | Pass: shadow on a 1-in-16 SB sample, recon-level seeds reach within 1 % of the source-level seeds' final 8x8 SAD on >= 98 % of SBs on pan, drone and low light at the lowest rung, and the local screen IMPROVES or is within the shared-mechanism allowance; fail otherwise. Build one level pair per reconstructed picture, shared across slots |
| B1 RC static fraction; F2 cadence motion hint; B5 fixed-QP cadence | How much will the next frames' bits be spent on change vs repetition (persistence)? | Share of area coded as copies on the previous frame (`KeptLeaf`), and the frame's best-match residual B/step | **experiment needed** | Pass: closed-loop RC harness (nine cases, astra's) holds budget within today's error and the local screen at the end rungs IMPROVES; fail: any OTW underspend > 5 % or VP9 short-clip loss > 0.2 dB (the failure modes the earlier direct replacement showed, `~/nanocodec-data/work/astra-rate-recon-hint-20261204.md`) |
| B2, F1 adaptive-layer gates (static share, still fraction, compensable share, noisy-still residual); adjacency veto (`frame_schedule.rs:321`, `structure.rs:489`) | Does the frame predict well from an older reference (would layering pay)? | Share of textured, actually searched blocks moving coherently with a positive measured gain (compensable-fix `motion/evidence.rs`), with a separate stationary-support residual in reconstruction units; missing evidence = unknown | **experiment needed (running)** | Measured elsewhere today (coordinator, H.264): with both layering gates off, all three benchmark loss clips code within 0.2 dB of the 2026-12-02 release although the source static flag still over-reads: the flag's accuracy does not matter to coding there. B/step does not separate the noisy still (0.07-0.10) from layered clips (0.03-0.20); coherent textured motion does (0.001 vs 0.03-0.43). Pass/fail in §4.5 |
| B3 cadence depth; B4 second-reference hold | Will a second reference / deeper role pay on this content? | Matched-area B/step and coherent motion on searched, textured area (`evidence.rs`) | **experiment needed** | Pass: realised second-ref use and bits per quality on the rungs where B3/B4 are live (AV1 slow, VP9 slow, HEVC/AV1 medium+) at least as good, local screen IMPROVES; fail otherwise |
| B6, C5, D4 spatial layer rates, upper-layer reuse/AQ, noise | Same questions for the spatial modes | Same figures on the base layer's reconstruction | **experiment needed** (spatial modes only) | Not in the benchmark; migrate with the base readers and check spatial-mode conformance tests |
| C1, C2, J1 reuse plan, observation, forgetting (`reuse.rs`) | Will spending bits to refine this stored area now pay back in later predictions? | Slot-bound history of realised copies (`KeptLeaf`), displacement and coded error already tracked per block; current Z vs stored error as **separate** inputs | **experiment needed** (hard case 2, §4.4) | Pass: on a poorly reconstructed static background, refinement bits recovered (error of the next 8 dependent frames) at least as well as today; local screen IMPROVES; fail: recovered error falls by > 10 % or quality on the static clips drops. From the code: feeding Z as the "source change" would erase the tracked error (`reuse.rs:505,572,918`) |
| C4 periodic-key AQ; I1 base MC concentration; I2 first-key refine | Where will the next frames reuse this key's pixels most? | 32x32 aggregated reconstruction vectors with (Z, B); realised copy share | **experiment needed** | Pass: AQ map correlation with today's >= 0.8 on static and pan, and the local screen at I2's rungs IMPROVES; fail otherwise. From the code: startup lookahead (`startup_profile.rs:71-109`) compares the first two **uncoded inputs** before any reconstruction exists; it is not the per-slot history and stays (or a no-lookahead startup is screened separately) |
| G1, G2, G3 camera fit (early-skip free level, fine floor, structure) | Is there a coherent global motion the coding can exploit? | `global::fit` on the reconstruction field's searched, textured 16x16 vectors | **experiment needed** | Pass: fit within 0.5 sample of the source fit on pan, drone, low light (all rungs) and local screen at G1/G2 rungs; fail otherwise. Earlier measured: the 8x8 median reads smaller at low rate (pan 1.4-2.7 vs 1.9-3.7) |
| D1, D2, D3 noise sigma (sub-pel shifts, inheritance, static limit) | Does the decision need a noise estimate at all? | If needed: a current-input spatial noise estimate on flat patches (no history); the reconstruction residual is quantisation, not noise | **experiment needed** | Per use, disable the use alone (not pin sigma: not identity, review finding 4); pass: local screen at its rungs within the shared allowance; fail: keep a current-input spatial estimate. From the code: no reader needs the *delayed* source for this |
| H1 RC temporal hint | Bits at the planned step for this frame | Σ(1 + sqrt(B)) or Σ(1 + sqrt(Z)) against the reconstruction | **experiment needed** | Open-loop (first version, in-sample): lower residual on 20-22 of 32 runs; in-sample only. Pass/fail as B1 (closed loop) |
| E1 temporal noise; M1 noise skip; M2 gate net | none shipped | none | **delete** | from the code: live on no preset; E1 is a logged statistic (`rate_control/levels.rs:141`): its retirement is an explicit decision |
| Scene-cut detector (F3 residual, key on cut) | Would a key now be cheaper than an inter frame? | Σ B against the reconstruction > 1.8 x Σ intra estimate, 8-frame minimum | **delete or replace** | measured: 2 of 30 benchmark and 1 source in 171 pool clips hold a cut (§5); off on every preset (from the code). If kept, the reconstruction rule replaces it; `realuse_conformance.sh` coverage must be replaced deliberately |
| Repeat detection, labels, diagnostics (N) | Exact input repeats are a source question | Current vs previous **pre-analysis** (`analyzer.rs:435`), not the per-slot pyramid | **unaffected** | from the code |

**Summary.** No reader's coding question needs the delayed source, and no measurement here
gives a reason to keep it. No replacement is measured "same or better" yet: every live reader
needs the stated experiment, judged by the production rule, inputs available when the decision
is made, and coding outcomes. Only the dead readers (E1, M1, M2) are settled (delete).

## 4. The design with no delayed source copy

**End state.** `SlotLevels` holds no source levels. Each referenced picture gets one
half+quarter level pair built from its **committed, filtered** reconstruction once, cached per
real slot (shared by every slot holding the picture, built lazily on first read) and
invalidated on refresh and resize; held frames and discarded retries keep the committed slot's
identity. A reconstruction pyramid replaces the source storage: leaving both resident defeats
the memory objective (design note). Every per-cell and per-frame figure is
against the reconstruction: Z and its signed sum (pre-analysis, already stored), B and the
fields (motion, already stored), `KeptLeaf` per coded leaf. The only source-against-source
comparisons left are within the **current** input (repeat test, startup lookahead's first two
inputs) and need no per-slot history.

### 4.1 Removal order (each step small, stream-preserving unless stated, and testable)

The review's dependency findings fix the order (`pre_rows.rs:68` zips the reference
picture with the source pyramid before supplying either; `analyzer.rs:565,738` requires the
source levels and a scene grid before enabling the motion field and tagging the slot;
`zero_sads.rs:55` expects a scene grid; `motion_analysis.rs:126,275` and the adjacency veto
read the source residual).

1. **Decouple reference validity from the source levels** (stream-identical). A slot's
   reference is valid when it holds a reconstructed picture; the motion field and slot tag
   no longer require source levels or a scene grid; "unknown" is distinct from a zero score
   in every reader. Check: `preset_identity.py` over all presets, stream hashes; tests: partial
   border, held frame, retry, resize, periodic key, spatial layers, interleaved slots, the
   no-reference case.
2. **Delete dead readers** (E1 statistic by explicit decision, M1, M2; the cut detector if the
   owner retires it, with `realuse_conformance.sh` coverage replaced). Check: identity on all
   presets (none is live).
3. **Coding shortcuts to the reconstruction** (A3-A5, C3: the fast path's refined accept then the codec's test;
   then A1/A2/A6 by their experiments). Stream-changing; local screen per codec at the rungs
   each is live, monotone-ladder rule. Synthetic tests: luma ramp (drift guard, §4.2), chroma-
   only change including NV12, noisy still, a poorly coded stationary background and its
   transition into motion. The source flag still exists for the other readers.
4. **Search gates to R_0.1 plus the probe** (A7, K1; hard case 1, §4.3). Stream-changing.
5. **Level search on reconstruction levels** (L1, K2), behind an A/B switch with the shadow
   comparison of table C's kind still available. Then the source quarter level goes.
6. **Persistence and pricing readers** (C1, C2, J1, C4, I1, I2; hard case 2, §4.4), each its
   own screen.
7. **Frame scalars** (B1-B6, F1-F2, G1-G3, H1, adjacency veto), fitted offline to their own
   outcomes on development clips (whole pool, captured statistics), then closed loop; the
   ordinary RC control stays until the alternative passes.
8. **Noise**: disable each use separately (D1-D3); keep a current-input spatial estimate only
   where a use fails without it.
9. **Delete the source levels**: no allocation of `SlotLevels` source pyramids, no
   `ScenePass` source half level, no fallback. Check: reference SAD and motion field produced
   on every eligible frame (assertion in the diagnostic build), allocation and build counts,
   peak bytes (`analyzer.rs:374`), flat and layered runs; a reader stays source-dependent only
   if its decision regresses in this comparison **and** a current-input statistic fails.

### 4.2 Drift guard (repeated skips against a reference that is slightly off)

From the code: the guard must be against the **reconstruction**. A source-to-source flag
compares consecutive inputs, so a slow ramp of +0.25 a sample a frame reads static on every
frame while the copied reference drifts without limit. The fast path's rule
(`work/fastpath-merged` 3520153cb, `refined.rs`) tests every 8x8 cell against the reference
reconstruction it would copy. Its explicit bound, per cell and per frame, with L the cell's
limit per sample:

- L = max(1, min(clamp(max(0.3 x step, noise floor), 1, 10), 0.1 x the cell's mean luma));
- zero-vector SAD per sample <= L, and |mean(input - reference)| <= (84/256) x L
  (`REFINED_DRIFT_FRACTION` 0.33 in 1/256 fixed point);
- plus the hot-4x4 and chroma guards of the whole accept.

A copy leaves the reference unchanged, so every later frame is compared with the same stored
pixels: the signed error between the input and the copied picture never exceeds 0.33 x L, and
the mean absolute error never exceeds L, however long the run.

Synthetic tests (pass/fail): (a) static textured scene plus +0.25 a sample a frame for 100
frames at H.264 QP 28 (step about 16, L = 4.8 on a mid-grey cell): copies stop once the signed
change passes 0.33 x 4.8 = 1.6 a sample (about 7 frames) and the signed error never exceeds
it; on a dark cell (mean 20, L = 2) they stop at 0.66; (b) a textured pan (landmarks, 1 sample
a frame): the visible reconstruction error on the moving detail stays under L per cell on every
frame (a translating constant patch is an exact zero-position copy and proves nothing);
(c) sigma-2 noise on a still scene still copies. Fail: any copy with signed error over 0.33 x L
or mean absolute error over L.

### 4.3 Hard case 1: search bypass on a coarse reference

Problem (measured, table C): a bare step rule is not enough either way. With a coarse
reference, Z is large on a static area (coding error, not motion) and the rule searches for no
gain (hospital H.264: R_0.1 bypasses 8-28 % against the source gate's 100 %); on moving content
it bypasses superblocks the search would make much cheaper (22,407 cost10 against 1,710).

Rule to test (reconstruction only, inputs available before the search): the step is the same
temporal layer's last sample step (the previous frame's on the first inter frame and after a
role switch); bypass when `Z/sample <= 0.1 x step` **and** a one-position probe at the best of
the neighbour-median and co-located previous-frame vectors (both stored) removes < 10 % of the
zero cost; if Z is over the step term, the probe also decides whether the superblock gets the
one-position search only (probe gain < 20 %) or the ordinary search. The probe is one 64x64 SAD
grid evaluation against 141-322 positions for a full search (table C). On sparse, separated
textured would-be bypasses the probe also supplies motion evidence (design note), never a zero
vote.

Measurement, in order: (1) actual ordinary coding (forced in shadow) of a small sample of the
discordant superblocks (pan AV1 300 cost10 bypasses, partial-motion blocks): the kept-leaf RD
the bypass gives up; (2) log the probe per sampled superblock and replay against the shadow;
(3) the instruction fast loop and the local screen at the end rungs and medium. **Pass**: on
the 8 clips x 2 rungs x 2 codecs, cost10 superblocks bypassed <= the source gate's 1,710 and
"matters" misses 0; search positions on hospital/otw283 <= 1.2 x today's; the screen IMPROVES.
**Stop** if the probe still bypasses more cost10 superblocks than the source gate on any moving
clip (pan, drone, low light), or the static clips' work exceeds 1.2 x today's with no quality
gain: then the gate needs another reconstruction input (the slot's realised copy share or a
stationary-support count), not the source.

### 4.4 Hard case 2: reuse refinement of a static, poorly reconstructed background

Problem (from the code): the reuse term decides whether spending bits now to improve a stored
area pays back. Today its "the scene changed, forget the stored error" input is the source
change. Replacing it by Z would read the stored coding error as change and erase the very
signal being tracked (`reuse.rs:505,572,918`).

Rule to test: keep the two inputs separate. (a) **Persistence**: the slot-bound count of
consecutive frames each block was coded as a copy (`KeptLeaf`, already reported per leaf),
and the displacement of its realised vectors; forget the stored error when the block stops
being copied or its realised vector moves (> 1 sample). (b) **Error**: the stored coded error
of the block (already tracked). Refinement opportunity = persistence x stored error, no scene
term.

Measurement: synthetic poorly coded static background (key at QP+12, then 60 static frames)
and its transition into motion; then the 8 audit clips. **Pass**: the background's error after
8 dependent frames recovers at least as fast as today's, no refinement bits spent within 2
frames after motion starts, and the local screen at the reuse rungs IMPROVES. **Stop**: if a
noisy still (homes390) is refined repeatedly (refinement bits > 1.5 x today's) or recovery is
> 10 % slower: then add a current-input noise floor, not the source history.

### 4.5 Temporal-layer gates: the owner's criterion

Criterion (owner): "block matching being successful with low error". Measured today
(coordinator, H.264; `/tmp/claude-1000/-home-mark-stuff-cribbinsb-nanocodec/74223e06-415e-4511-8017-1467f101197f/scratchpad/bisect/`:
`p2.py` and its output, `fix2.txt`, `ms_sweep.txt`; a session scratchpad, so copy them before
they are swept):

- (a) with both H.264 layering gates off, all three benchmark loss clips code within 0.2 dB of
  the 2026-12-02 release although the source static flag still over-reads: the flag's per-cell
  accuracy does not matter to coding; the damage came through a threshold on its share;
- (b) best-match residual per sample / step does **not** separate the noisy still (0.07-0.10)
  from layered clips (0.03-0.20): coding error dominates it (table D agrees); what separates
  is the share of textured, searched blocks moving coherently (0.001 on stills, 0.03-0.43 on
  moving clips).

So the criterion is applied as the reviewers' design note states it
(`~/nanocodec-data/work/astra-static-vs-motion-design-20261204.md`): how much a credible
displacement improves on keeping the same block at zero, on textured, actually searched
regions, spatially corroborated; a bypassed superblock casts no motion vote; missing evidence
is "unknown", never zero (`astra-review-compensable-fix-20261204.md` finding 1: a stale veto can
otherwise persist indefinitely); the stationary residual is in reconstruction units, refitted,
not the source half-level 1.3. The compensable-fix agent (worktree
`~/nanocodec-data/worktrees/compensable-fix`, `motion/evidence.rs`) is building exactly this.
Pass/fail for the gate: layer choice by this evidence gives bits per quality at least as good
as today on static, global-motion and mixed clips at both rates, CBR with periodic keys, no
rise in first-attempt overflow or recodes; homes390 stays flat; neda and earth recover layers;
constants fitted on independent sequences, not the diagnosis clips.

## 5. Scene cuts

Counted (measured by a scan subagent, locally, 72 s wall, 7 core-minutes). Each clip was
decoded at 160 px grey, piped. Per frame: the mean absolute difference, a histogram change
and ffmpeg `scdet`, plus a persistent-jump test: the difference ≥ 8, ≥ 2.5x both
neighbours, and the next 3 frames still ≥ 80 % of the jump away from the frame before.
Every candidate was looked at in a thumbnail, and the thumbnails were deleted. Pool: every
frame of every clip, 84,019 frames, since the pool's start rotates. Fast subset: the coded
frames, 4,687.

| set | clips with a real cut | which |
|---|---|---|
| benchmark fast subset (30) | **2** | `ho_wm_drone_deutsche_welle_daily_drone_elstertalbr_c` f40 (edited DW video, viaduct → village); `ho_wm_music_lightning_safety_awareness_week_detectin_18f92a` f71 (night sky → graphic, then a fade) |
| graded pool (171) | **3, one source** | `pool_foodmarket`, `_360p`, `_pristine` f206 (edited Netflix sequence) |

Not cuts: `pool_crowd_mot20_04_540p` f500 (an exposure jump on the same camera);
`pool_lowlight_bdd100_bdd_00db9030` f897-913 (dashcam freeze then jump); bodycam whip pans;
repeated-frame clips; lightning flashes. 190 of the 201 entries were already cut-checked by
the clip builders (`eval/clipset/extract.py:49,179`, `build_pool.py:173`, `cut_checked`).
At 160 px, `scdet` alone scored the real cuts only 9.7-13.3 (maximum over all frames
13.3), so a threshold on it would not separate them. The scripts and per-frame scores are
in `~/nanocodec-data/scratch/source-audit/` (`scan*.py`, `pool_out.json`, `fast_out.json`).

**The machinery** (from the code):
- `scene.rs:61-127`: inter cost = `noisy_still_residual` (source); intra cost from the
  input's moments. A cut when inter > 1.8 x intra, inter > 3 x its running average, and
  at least 8 frames since the last key.
- `frame_schedule.rs:64-75,210-231` and `spatial_encode/base_layer.rs:81`: turn the frame
  into a key, restart the key clock, refresh every slot.
- `source_chain.rs:101`: slot refresh on a cut (tools only).
- `key_budget.rs`, `reuse.rs` and `layer_propagation.rs` only react to "a key".
- `scene.detect` = 0 in every codec and preset (`params.rs:422-432`); only tests and
  `tools/ci/realuse_conformance.sh` turn it on.
- Cost when off: none. When on: about 104 k Ir per 720p frame (`frame_schedule.rs:216`).

**Without it** (from the code; this is already the shipped behaviour):
- A cut is coded as an inter frame. Its blocks pass the intra gate
  (`decision.rs:65-68`, residual variance > 64 a sample), so most go intra.
- The source temporal hint jumps, and the rate-control spike reaction
  (`rate_control/feedback.rs:121-127`) relearns on a 3x miss.
- Nothing refreshes the other slots or restarts the key clock.

If a rule is ever wanted, one test on reconstruction data already measured would do:
code a key when Σ best-match SAD against the reconstruction (`Residual`) exceeds about
1.8 x Σ intra estimate (`scene.rs:69-74`'s intra half), with the 8-frame minimum. For
live camera content it would fire on nothing here. Keep the rate-control spike reaction. Retiring the detector is an owner decision (below).


Review corrections (accepted): saved cut-scan coverage is 4,687 frames over 30 clips and
84,019 frames over 171 clips; the visual classifications amount to two benchmark entries and
three variants of one pool sequence. A largely pre-screened corpus does not establish that
future live feeds hold no switches. Deleting a default-off detector gives no speed gain, and
`tools/ci/realuse_conformance.sh:67,137` enables it on purpose: retiring it is an owner
decision with its coverage replaced, tested on a true hard switch, a flash or exposure jump, a
pan, and recovery through the next key.

## 6. Cost and memory (corrected per review finding 5)

The §1.1 bucket totals reproduce, but they are not the saving. The level-search self bucket
sits inside the total and is not shown as a row (0.503 / 0.008 / 1.080 / 0.133 M Ir per
frame on H.264 crowd / H.264 static / AV1 crowd / AV1 static); the displayed inclusive search
figure overlaps it; input downscaling (0.221 M) serves the current frame's search and stays;
the 0.490 M temporal bucket includes all of `Complexity::from_preanalysis`. Tracking, the fit
and the search survive the change in reconstruction form. The "+0.27 M per refreshed
reference" for reconstruction levels is an estimate: count distinct builds (lazy quarter
builds, shared slots). Memory: the first version's intermediate design (source half **and**
reconstruction half+quarter) would have been 657,152 bytes **more** per retained picture
than today; the end state here holds one reconstruction pyramid per referenced picture
(914,816 bytes at 1080p) and no source pyramid, so it is net equal per picture and saves the
spare pyramid only if builds are shared. The decider is a measured producer-off delta
(same binary and config, whole-encode cycles and Ir) and peak bytes (`analyzer.rs:374`) in
step 9 of §4.1, flat and layered.

## 7. Records

Ideas ledger: this revision adds no adopted change; the experiments in §3 and §4 are to be
recorded with `nceval.levers ideas add` as each runs.
