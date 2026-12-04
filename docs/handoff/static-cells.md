# Narrower full-pel window for mostly static superblocks (static-cells, 2026-12-04)

Owner question (2026-12-04): why no narrower search for completely static regions on
disposable frames? Built, measured, not material: removed again. Built as
`analysis.static_cell_window` (0 off, 1 disposable frames, 2 every inter frame) and
`analysis.static_cell_share` (0.5) in 76b5fb320 (+ c8e5c47be, never landed); reverted by the
commit that adds this note. Ideas ledger: `static-cell-narrow-window`.

**What main does for a mixed superblock.** The zero-vector gates bypass a superblock only when
the whole of it is static (every 8x8 pre-analysis flag static, or its zero SAD, average or worst
cell, under the static gate); every other superblock searches all of its 64x64, even when most
of its 16x16 cells are static. On the HME rungs that is HME plus the full-pel window, the
candidates and the quadrant search; on H.264 medium and slower (`analysis.predict` 1) the
predictive search (free candidates, descent, recovery walk where triggered). The grid kernel
measures all 85 blocks of the superblock per position, so narrowing a mixed superblock saves
positions, never area. What the built mechanism did: where at least half of a superblock's 16x16
cells were static (all four flags), the hierarchical path measured only its window's centre and
the zero vector, the predictive path only its free candidates (no descent, no recovery); HME, the
candidates and the quadrant search stayed, so the compensable share (the structure reads it), the
gate evidence and the seeds were unchanged. `preset_identity` 387/387 off.

**Where the cost went and what it bought.** Fast loops (16 clips, draw 2026-12-04,
instructions, same-commit base), score = dJ + k dCPU: disposable frames only (1) is a no-op on
the benchmark command (flat presets; adaptive layering rarely on): H.264 medium +0.01
[-0.02, +0.05], veryfast -0.04 [-0.10, +0.01]. Every inter frame (2): H.264 medium dJ +0.13 %,
instructions -1.11 %, score -0.12 [-0.42, +0.21]; veryfast dJ +0.25 %, -0.03 %, +0.24
[-0.04, +0.63] (its windows are already 4x3 / 2x3); AV1 and H.264 slow not finished (stopped for PC load). With
forced L1T2, frame_cost (60 frames; static_chirla, crowd_mot17_09, pan_jaad_0127, the dark
slow-motion call) put the disposable frames' saving at 1-5 % of their instructions (H.264 medium
T1 -1.1 to -5.4 %, AV1 medium -0.3 to -4.1 %), 0.3-1 % of the whole encode; with each preset's
own structure (90 frames, static clips) the structure stayed flat in both arms, and arm 2 cost
2-5 % bytes on referenced frames at equal MSE. What is left on a narrowed superblock: the HME
scan, kept for the compensable share (0.17-0.87M instructions per disposable frame at H.264
medium, 1-2 % of the frame), and the grid positions of the candidates (all superblocks' remaining
grid kernel 0.3M static to 1.8M crowd per disposable frame, 1.7-4.3 %). A moving-cells-only grid
kernel could save at most the static share of the narrowed superblocks' part of that, under 1-2 %
of a disposable frame, so it was not built (owner's call, 2026-12-04).
