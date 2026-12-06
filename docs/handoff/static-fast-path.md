# H.264 static fast path (`decision.refined_skip`) on main (work/fastpath-h264, 2026-12-04 night)

The design, its review history and the measurements before this branch are in
`docs/handoff/static-detect.md` ("The cheap hot-4x4 certificate" and the sections after it).
This file records the branch that brings it onto main and finishes it.

## Step 1: on main, switch off by default (7a99b5402, dce2a66c2)

work/fastpath-merged @ 3520153cb squashed onto main 06a99aa47, conflicts resolved once
(commit message of 7a99b5402). One semantic merge: main's skip-run decline handed to the leaf
walk (fd61f484f) is kept; under the refined rule it is handed only for a block that is no
refined candidate on its own evidence (`Encoder::refined_candidate`), since a candidate's
verdict can turn once the run's flush makes its pending left neighbour a copy. The three H.264
preset pins are removed (engine default off); their text is kept for the curve-check commit.

Binaries: `~/nanocodec-data/scratch/fastpath-h264/bin/S1` (= dce2a66c2, gate profile), main
`~/nanocodec-data/charts/builds/0ea73a9b` (same build as 06a99aa47). Runner
`~/nanocodec-data/scratch/fastpath-h264/fc.sh`, logs `r/`.

- preset_identity (`--strip-metadata`) main vs S1: 387/387 identical.
- Off cost (frame_cost, H.264 faster, 30 frames, rung 800, streams identical): crowd17 whole
  -0.09 %, ducks +0.04 %.
- On (`decision.refined_skip=1`, veryfast, 60 frames, rung 800, whole encode vs main):

| clip | whole | T0 | T2 | bytes main / on |
|---|---|---|---|---|
| quick:crowd_mot17_09 | +0.75 % | +0.43 % | +1.21 % | 237,982 / 237,839 |
| pool_crowd_mot20_02_540p | -1.02 % | -0.48 % | -2.21 % | 165,140 / 166,134 |
| pool_ducks_take_off_pristine | +1.16 % | +0.71 % | +2.11 % | 251,196 (identical) |
| fit_static_otw283 | -21.67 % | -24.42 % | | 227,960 / 227,613 |
| main:static_otw_homes390 | -9.82 % | -10.56 % | | 232,568 / 233,968 |

crowd17, ducks and otw283 bytes equal the branch's own (Q3) runs.

## Step 2: moving-clip cost (7280b8061, e0eeb494f)

**Gate builds mislead here.** The gate profile (no LTO, 16 units) moves whole functions in and
out of line between builds (`Support::provided`, `leaf_extent`, `predict_16x16`,
`is_textured` each appear or vanish by 100-300 k a frame with streams identical); a cut
that saved work measured +0.3 % worse. Decisions below are from release (fat LTO) builds:
`~/nanocodec-data/scratch/fastpath-h264/bin/R*`, base `Rmain` (06a99aa47 release), runner
`fcr.sh`. Even there, off vs main on identical streams moves a class by up to +1 % (crowd17 T2
+0.96 %), so differences under ~0.5 % between builds are not resolved.

**Cuts.**
1. (7280b8061) Pre-analysis back to its plain SAD kernels (luma and chroma) with the switch on;
   the largest 4x4 SADs and reference sums measured in `StaticEvidence::begin` only for the
   units passing the stored SAD and luma terms (`RefinedLimit::without_drift`), one kernel call
   per cell row of a dense segment or of each run (`kernel_spans`), then the drift term
   (`RefinedRow::all_with_reference_sums`) and the luma-clean bit; the kept 16x16 units' chroma
   cells measured the same way (`StaticEvidence::chroma_maxima`, read by
   `static_test::stored_chroma_quads_within`). Exact: same values from the same samples (debug
   assertions that the stored verdicts equal the sample tests pass; bytes equal on every clip).
2. (e0eeb494f) A superblock that is no candidate on its own eligibility bit is asked nothing
   more (`Encoder::refined_candidate`, inlined).
3. Tried and dropped (measured worse): a dense segment's measured terms in one branch-free pass
   (`word_with_reference_sums` cost 333 k a crowd17 T2 frame against the 160 k it saved in
   `begin`).

**Release, H.264 veryfast, 60 frames, rung 800, whole encode vs main (R1 = merged branch before
the cuts, R5 = e0eeb494f):**

| clip | R1 on | R5 on | R5 off | bytes main / on |
|---|---|---|---|---|
| quick:crowd_mot17_09 | +1.47 % | +1.67 % | +0.06 % | 237,982 / 237,839 |
| pool_crowd_mot20_02_540p | | +0.86 % | | 165,140 / 166,134 |
| pool_ducks_take_off_pristine | +0.95 % | -0.04 % | -0.22 % | 251,196 (identical) |
| fit_static_otw283 | -17.84 % | -15.06 % | | 227,960 / 227,613 |
| main:static_otw_homes390 | | -7.33 % | | 232,568 / 233,968 |

Quality of the two clips whose stream grows (nceval.quick fast loop `--clips`, diagnostic,
full CBR ladder, e0eeb494f off vs on): mot20 dJ -0.18 %, instructions +2.36 %; homes390 dJ
+0.11 %, instructions -5.45 %.

**What is left on crowd17 (release, T2 frame of 22.8 M, R5):** evidence building ~740 k
(`begin` 280 k, `RefinedRow::word` 92 k, quad-max kernel 305 k, `measure_cells` 65 k), the
offer and tracking ~650 k (`static_skip_test` +177 k, `refined_skip` 156 k,
`note_static_evidence` 110 k, `neighbours_still` 46 k, `refined_static` 42 k,
`refined_superblock` 32 k, halo writes 43 k), against savings of ~450 k (`code_leaf` -154 k,
`samples_within` -91 k, `choose_inter_mode` -55 k, `frame_static_bounds` -43 k). crowd17's
background is mostly eligible, and main's early skip (6309d6349) already takes those blocks
cheaply in its skip runs, so the fast path repeats main's decision with dearer machinery: about
170 instructions a macroblock against 0.3 % of a T2 frame = ~8 a macroblock. Per-macroblock
evidence cannot reach that budget; reaching it needs the fast path to replace main's ordinary
offer on these blocks rather than run before it (a design change for the owner).

## Replace design (owner decision 2026-12-05: one skip decision, not two)

Brief: the fast path's test replaces main's early-skip offer (`decision.early_skip`) on the
blocks it covers; skip runs stay, fed by the one test; moving candidates in the same test.

**Step 1 (rebase).** Rebased onto main 9af6fdda1 (clean; one clippy fix in the test,
9e0163c4c). Clippy and workspace tests pass; preset_identity (`--strip-metadata`) main vs
9e0163c4c: 387/387 identical.

**Step 2 (audit).** A shadow audit (uncommitted diagnostic,
`~/nanocodec-data/scratch/fastpath-h264/audit/`: `skip_audit.rs` + `run_audit.py`) asks
every macroblock of a skip-run coding, in coding order on the real path's state, both
verdicts: main's offer (run join: scene flag or search bypass, then the SAD / frequency
test at the zero vector; where the join is not offered, the leaf's moving candidate) and
the fast path's (eligibility, neighbours, skip vector, stored / sample luma and chroma).
The audit changes no stream (checked per clip). H.264 veryfast, 60 frames, rung 800
(mot20: 474 kbps, its source cap), `decision.refined_skip=1`, macroblock counts:

| clip | old zero accepts | fast accepts | both | old only (inelig / neighb / rule off / chroma+luma) | fast only | old moving accepts |
|---|---|---|---|---|---|---|
| quick:crowd_mot17_09 | 73,451 | 34,597 | 27,648 | 45,803 (31,786 / 1,910 / 12,107 / 0) | 6,949 | 3,497 |
| pool_crowd_mot20_02_540p | 37,715 | 30,917 | 22,426 | 15,289 (12,898 / 1,981 / 378 / 32) | 8,491 | 6,363 |
| pool_ducks_take_off_pristine | 0 | 0 | 0 | 0 | 0 | 0 |
| fit_static_otw283 | 177,040 | 185,327 | 172,789 | 4,251 (2,335 / 1,369 / 0 / 547) | 12,538 | 31 |
| main:static_otw_homes390 | 65,789 | 87,912 | 50,520 | 15,269 (13,680 / 1,481 / 0 / 108) | 37,392 | 30 |

"Rule off": frames where the refined rule is not read (off the reference or a moving
camera) but main's scene-flag gate still offers. The refined rule's terms: raising
`analysis.refined_step` to 0.6 or 1.0 changes nothing measurable (the step term does not
bind here); dropping the luma and drift terms (`refined_luma=0`, `refined_drift=1`) halves
crowd17's ineligible old accepts (31,786 -> 13,771) but nearly doubles homes390's fast
accepts (87,912 -> 164,511), most of them blocks main's own test refuses.
The three history clips (vcd2_38ab396, st_johannes, hustadvika) are in a sealed set: the
audit cannot read them; they come through the curve check (step 4).

**Decision check (free fast loops, 16 clips, CPU = instructions, base 9e0163c4c with the
switch off = main's streams).** H.264 veryfast:

| arm | dJ | instructions | score [95 %] |
|---|---|---|---|
| refined_skip=1 (fast path in front of the early test) | -0.18 % | -3.71 % | -1.47 [-3.57, +0.08] |
| refined_skip=1, early_skip=0 (replace) | -0.32 % | -3.92 % | -1.68 [-3.37, -0.41] |
| refined_skip=1, early_skip=0, static_skip=0 (fast path the only zero-vector test) | -0.28 % | -0.94 % | -0.61 [-2.59, +1.12] |

Replace at the other rungs: faster -0.39 [-1.89, +0.70] (dJ -0.26 %, -0.46 %); fast +0.14
[-0.76, +0.93] (worse); medium -0.02 [-1.31, +0.97]. The static background's scene-flag SAD
test (`decision.static_skip`) stays: without it the dark and panning clips lose 5-18 %
instructions. So the early test's extra copies (crowd17: 45,803 of its 73,451) cost more J
than the work they saved.

## Step 3 (816c85750, ae10f5bbd)

- 816c85750: `Encoder::early_offer()`: the early test is not offered where
  `decision.refined_skip` is on (engine-wide). On = 9e0163c4c's refined_skip=1 +
  early_skip=0 (preset_identity h264 54/54 identical).
  Cost (release, one binary, so no inlining noise; veryfast 60 frames; switch off vs on):
  crowd17 whole +0.51 % (T0 +0.80, T1 -0.04, T2 +0.61); mot20 (474 kbps) -0.35 %. T0
  attribution: evidence ~790 k (`begin` 307 k, quad-max kernels 311 k, `RefinedRow::word`
  93 k, `measure_cells` 77 k), offer and tracking ~420 k (`refined_skip` 163 k,
  `note_static_evidence` 128 k, `neighbours_still` 50 k, `refined_static` 47 k,
  `refined_superblock` 35 k), against the early test's ~840 k gone.
- ae10f5bbd: the neighbour test reads the codec's own coded-block record
  (`CodecBackend::coded_zero_copy`; H.264: its macroblock records) instead of the evidence's
  halo / copy map / trial journal (deleted, -590 lines); a skip run's unwritten members count
  as copies (`after_run > 0`), so a flush never turns a verdict and main's run-decline rule
  (fd61f484f) applies under the refined rule too.
- Cost after ae10f5bbd (release, one binary on vs off, veryfast 60 frames): crowd17 whole
  -0.03 % (T0 +0.32, T1 -0.54, T2 -0.17), mot20 -1.12 %, otw283 -17.15 % (T0 -19.6 %).
  Fast loops on vs off: veryfast -1.93 [-3.72, -0.56] (dJ -0.32 %, -4.61 %), faster -0.60
  [-2.12, +0.45], fast -0.01 [-0.93, +0.73], medium -0.11 [-1.40, +0.86]. Off = main
  (preset_identity 387/387).

## Step 4: candidate fdca357a2 (on main a5dd00e91; switch on at veryfast and faster)

- Box checks: clippy, 2183 tests, landing conformance H.264 61/61, static_recovery pass;
  preset_identity vs main 369/387 (the 18 that differ: H.264 veryfast and faster only).
- Curve check (same tree on main 9af6fdda1, `cc-e058.log`): every H.264 preset FAILs the
  2026-12-02 baseline including untouched ones (main's own regression: lightning_safety,
  epic_kitchens_p11). Candidate - main: veryfast -0.73 % [-1.22, -0.31], faster -0.73 %
  [-1.19, -0.25]; veryfast paired on the early test's loss clips: vcd2_38ab396 -1.12,
  hustadvika -4.26, st_johannes -0.22.
- Local sized screen veryfast: IMPROVES THE FRONT, dJ -0.24 %, dCPU -0.73 %, score -0.49
  [-0.95, -0.03] over 62 clips (time and instructions agree). Worst clips:
  pool_fit_lowlight_pp22_093_540p dCPU +8.9 %, pool_fit_pan_jaad_0202_540p +6.2 %.

## Moving candidates (4c56dcdf5, on top of the candidate; not in the review range)

The fast path's rule at a leaf's moving P_Skip vector (`refined_moving_skip`: analysis vector
within a sample, prediction by the codec, refined cells at the candidate's SAD and
prediction sum, 4x4 reject bound, chroma bounds). v1 without a pre-reject: veryfast fast
loop -1.21 [-3.10, +0.29] (dJ -0.40 %, instructions -2.32 %) against -1.93 without it. With
the search-SAD pre-reject (MOVING_SAD_MARGIN 2), release frame_cost against the candidate:
pan_jaad_0202 whole +4.6 %, crowd17 +2.3 %, lowlight_pp22_093 +1.3 %: most macroblocks pass
the gates, are predicted and measured, and fail; the few accepts save little.
Attribution (pan, T0): `static_skip_test` +195 k, `luma_cell_rows` +131 k, the quad-max
kernel +161 k, `aggregated_block` +92 k, `refined_limit_at` +77 k (derived per call: cache it
per frame), skip-vector derivation +44 k. Not worth landing as is.
The two flagged clips' cost in the candidate is not from moving candidates (adding them
makes both worse): it is the early test's zero-vector copies the refined rule refuses; on the
dark clip the refined rule's luma term (`analysis.refined_luma`) is the likely binding term
(the audit showed the luma and drift terms remove half of crowd17's early-test copies).
Next: measure which term refuses there before any change (a quality guard, not a speed knob).

## The static copy (work/cheap-static, 2026-12-05): state for a successor

Owner's rule: "only the tree is culled when the whole block is covered with static". Branch
`work/cheap-static` (worktree `~/nanocodec-data/worktrees/cheap-static`), on main 49d5ca285;
beside main's skip tests, which are untouched. One parameter, `decision.static_copy` (P, 0 =
off, streams identical to main). Nothing landed; no quality judgement has passed yet.

**Design as built** (`crates/nc-encoder/src/static_copy.rs`, engine side
`encoder/static_copy.rs`):
- Per 16x16 unit and per reference slot, one byte: the log-step code of the step the unit was
  last coded at with a residual or intra (`step_code`, 16 codes an octave), carried through
  zero-vector copies of a static source. Written once per coded reference frame from the kept
  coding's blocks (`coded_blocks.rs`; `map_coded` then the branchless `merge`); a key sets every
  unit to the key's step; spatial-layer, transplanted and repeat codings forget the slots they
  replace.
- Per frame, a byte map of the units to copy: all four 8x8 cells static by the shared static
  flag's test (scene change within the frame's static limit; `PreAnalysis::scene_limit`,
  `Scene::changes`) AND the reference's unit refined at a step <= P x the frame's step.
- Frame gate `MIN_STATIC_SHARE` 0.35, judged on every 4th unit row: under it no lookups, no upkeep,
  slots forgotten (a frame under it costs 4-7 k instructions at 720p).
- The cull: `Planner::plan_node` makes any node whose every 16x16 is set a copy leaf (no descent);
  every other node runs exactly as main (no forced split). Leaves read the same map
  (`code_static_copy`); H.264 macroblocks read their superblock's verdict and join skip runs at a
  zero P_Skip vector. Codec hook: `CodecBackend::arm_zero_copy` (default `arm_skip` at zero;
  H.264 writes `P_L0_16x16` at zero with no residual where `P_Skip`'s vector is not zero).
- No camera gate: the global-motion fit read a still laptop camera as moving on 56 of 59 frames
  (translation median 2.45 samples, video call), which kept the call from ever being refined.
- Cell labels gained a `scene` column (scene change, static limit) for the area tables.

**Checks (as of 4326e07d1):** P=0 identity 387/387; conformance with P=2 on every preset of six
codecs 732/732 bit-exact; `static_recovery` 15/15 including `the_fixture_exercises_the_static_copy`
(not VP9 Veryfast: its streams are identical with and without the copy on that picture);
clippy clean.

**Cost (frame_cost, fastest rungs, 30 frames, 720p; `~/nanocodec-data/scratch/cheap-static/own12.txt`):**
P=0 0.1 k; frames under the gate 4-7 k; phone indoor and CCTV -8 to -34 % instructions for
150-195 k (720p) / 15-19 k (320x240) of own cost. Accepted by the coordinator.

**Stage A (fast loop, instructions, fastest rung, P=2, static test at 2x the limit, draw
2026-12-05):** score H.264 +1.31, HEVC +0.07, VVC +5.68, AV1 -4.28, VP9 +0.77, AV2 +5.33; a pan
+22 to +32 % dJ, the dark call up to +147 %, low light up to +46 %: the 2x test admits real change.

**Stage A2 (same, static test at 1x = the shared flag):** H.264 -1.65, HEVC -1.51, VVC +0.07,
AV1 -2.66, VP9 -1.58, AV2 +2.13. Pan now +0.5 to +4.8; still destructive: AV2 dark call +38.2 %,
drone +8 to +11 % (H.264, VP9, AV2), AV2 low light pp22 +16.5 %. Wins: meva hospital -27 to -35 %
CPU with better quality; otw homes -2 to -27 % CPU.

**Why (per-unit evidence, `stale.py`, `copied.py`):** the dark call's copies are not stale (copy
error per sample a median 0.04 of the step, p99 0.17); the loss grows with the rate (AV2 at equal
rate: -0.3 dB PSNR-Y at 300 k, -0.6 at 1200 k) and halves at P=1 (1200 k: P0 44.89, P1 44.64, P2
44.49 dB): P=2 copies references coarser than the current coding. At P=1 the remainder is likely
the reuse term: it codes still blocks finer than the frame step, which the copy pre-empts (the
state compares with the frame step only).

**Decided (coordinator, 2026-12-05):** `decision.static_copy_change` deleted (the copy reads the
shared static flag's test). Next: stage A3 = A2 at P=1. If positive on most codecs with no
destructive clip: the sized screen (medium rung at P=1; at the fastest rung P=1 vs P=2 for H.264,
HEVC, AV1), then rc_stability quick, static_recovery, conformance, one `Reviewed:` range. If the
AV2 dark call or the drone stay destructive at P=1: report before adding the one candidate
judgement (compare the state with the block's own reuse-term step, not the frame step).

**Run recipe:** `~/nanocodec-data/scratch/cheap-static/stageA2.sh` (six `nceval.quick --local
--fast-loop --draw 2026-12-05` arms, about 30 min); the profile table runs as ONE nc-remote job
(`remote-out/v5stage/run.sh` in the worktree, clips uploaded with `--clip`, results fetched to
`remote-out/v5`), and its box job directory is removed after the fetch.

**Stage A3 (a0f68fed5, P=1, the shared static flag, same draw; `stageA3-<codec>.json`):** all six
FAST LOOP BETTER: H.264 -0.88 [-2.73, +0.40] (dJ +0.48, dCPU -3.89 %), HEVC -0.70 [-1.59, -0.08],
VVC -0.18 [-1.42, +0.64], AV1 -1.18 [-3.14, -0.05], VP9 -0.87 [-2.14, +0.02], AV2 -0.17 [-1.84,
+1.45]. Drone fixed (-0.4 to +0.9 % dJ, -2 to -19 % CPU), pan +0.5 to +2.3, low light within
+1.3. Left over: the AV2 dark call +10.3 % dJ (-5.9 % CPU; H.264 +4.7, others +1 to +2), over the
screen's 8 % look line. P=0 identity on a0f68fed5: 387/387. Reported before adding the reuse-term
step comparison (the coordinator's condition).

**Next candidate, not built (coordinator, 2026-12-05):** compare the state with the block's own
step (its reuse-term quantizer offset) instead of the frame's step. Evidence: the dark call
(vc1k android indoor slow darklight) at P=1 is AV2 +10.3 % dJ, H.264 +4.7 %; its copies are not
stale (copy error a median 0.04 of the step); the loss grows with the rate and halves from P=2
to P=1 (AV2 1200 k: 44.89 / 44.64 / 44.49 dB at P 0 / 1 / 2), consistent with copies pre-empting
the reuse term's finer coding of still blocks. Cost: one more lookup per unit in the frame-start
pass. The adoption screen goes ahead at P=1 without it.

**Adoption screen at the fastest rungs (a0f68fed5, P=1, `nceval.quick --local`, timed on CPUs
14-15; `~/nanocodec-data/scratch/cheap-static/screenF-<codec>.{json,log}`): DOES NOT IMPROVE on
all six.** H.264 veryfast stage-1 mean +0.96 (UB +2.61, futile; mean dJ +1.35 %, dCPU -1.13 %;
LOOK uvg volleyball +16.4 % dJ). HEVC faster 62 clips mean -0.14, UB +0.18 (dJ +0.27, dCPU
-1.35; worst waterfall +6.8). VVC faster +0.67, UB +1.04 (dJ +0.72, dCPU -0.54). AV1 veryfast
stopped by the hard check (meva hospital +6.84 % dJ at -28.3 % CPU over the +5 % line; hard mean
score -1.45). VP9 veryfast +0.05, UB +0.45 (dJ +0.62, dCPU -1.37; volleyball +5.5). AV2 faster
+0.45, UB +1.47 (dJ +0.90, dCPU -2.74; LOOK vidyo3 +9.3 %). Local CPU check agreed on every arm
that reached it. Reading: on the timed screen's draw the CPU saving is about 1-3 % (the fast
loop's instruction counts showed 2-6 % on its draw, which holds more static-camera clips), not
enough to pay for +0.3-1.4 % dJ; the losses are static-camera content with moving subjects
(volleyball, vidyo3, the dark call). No preset value set; nothing to land.

**For the successor (option 2: the block's own step).**
- Where the per-block step is at hand when the copy's maps are built: `begin_static_copy`
  (`encoder/static_copy.rs`) runs inside `code_picture`, after the frame's per-block analysis
  (`encoder/block_plan.rs`, step 3 of the pipeline) has planned the reuse term
  (`self.layer.reuse`, `ReuseTerm::plan`). `ReuseTerm::offsets()` is every 8x8 cell's planned
  offset in QP units (negative = finer; empty when none), `ReuseTerm::finest_offset(block, cols)`
  the finest over a block; block AQ's total per-leaf offset is `Encoder::leaf_qp_offset`
  (`block_walk.rs`) and `BlockAq::finest_offset_qp`. A cell's step is the frame step times
  `2^(offset / QP_UNITS_PER_OCTAVE)` (`qp_cadence.rs`). The natural change: in `build_maps`,
  compare each unit's state code with `step_code(step x 2^(finest offset of its four cells /
  QP_UNITS_PER_OCTAVE) x P)` instead of one frame-wide limit (one more zipped input per unit row).
- Test clips (diagnosis only, `--clips` is never evidence): the dark call
  `vc1k_android_indoor_slowmotion_darklight_720x1280_30_3684123115` (set `vc1k_dev`), `external_uvg_volleyball_720p`,
  `pool_vidyo3_pristine`, `pool_waterfall_pristine`, `pool_meva_hospital_g301` (the win that the AV1
  hard check flagged). Fast loop on named clips, one codec:
  `cd eval && python3 -m nceval.quick --codec h264 --preset veryfast --param decision.static_copy=1
  --commit <sha> --local --fast-loop --clips <a>,<b>,... --json OUT` (CPU = instructions).
  Same draw as stages A-A3: `--fast-loop --draw 2026-12-05`. Sized screen: drop `--fast-loop`
  and `--draw` (screenF.sh in `~/nanocodec-data/scratch/cheap-static/`).
- Profile table, ONE nc-remote job: from the worktree, `clips=$(sed 's/^/--clip /'
  remote-out/v5stage/clips.txt | tr '\n' ' ')` then `~/nanocodec-data/bin/nc-remote run --name
  cheap-static-table --expect-minutes 10 --justify "..." $clips --data remote-out/v5stage --fetch
  remote-out/v5 -- "cargo build --profile gate -p nanocodec-cli && bash remote-out/v5stage/run.sh"`
  (run.sh: 6 codecs x 5 clips x P (0,1) and (2,4), frame_cost --labels on the box; edit its
  `--arm` params, now without `decision.static_copy_change`). Parse with
  `python3 ~/nanocodec-data/scratch/cheap-static/own_table.py` (StaticCopy self-cost per inter
  frame, instruction change, static-skip area; the last table is `own12.txt` there); then remove the box job directory path by path
  (`rmbox.py` with a literal list). `remote-out/` is git-ignored: it holds the staged clip
  entries, not committed.
- Per-unit evidence scripts: `stale.py` (copied cells' copy error / step, luma, change/limit,
  from the label dump) and `copied.py` (copied area per setting); `share.py` (per-frame static
  share) and `area.py` (area vs threshold), all in `~/nanocodec-data/scratch/cheap-static/`.
