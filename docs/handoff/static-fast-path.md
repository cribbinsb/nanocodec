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
