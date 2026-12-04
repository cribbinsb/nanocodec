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
