# Narrower full-pel window for mostly static superblocks (static-cells, 2026-12-04)

Owner question (2026-12-04): why no narrower search for completely static regions on
disposable frames? Code: `crates/nc-analysis/src/motion/static_cells.rs`, parameters
`analysis.static_cell_window` (0 off, 1 disposable frames, 2 every inter frame) and
`analysis.static_cell_share` (default 0.5). Landed default off: `preset_identity` 387/387
identical (main dfb8bfb25 against af216ed72).

## What main does for a mixed superblock

The zero-vector gates bypass a superblock only when the whole of it is static (every 8x8 block
static in pre-analysis, or its zero SAD, average or worst cell, under the static gate). Any other
superblock runs HME (where its SAD is over the skip-HME gate) and the full-pel window over all
64x64, plus candidates and the quadrant search, even when most of its 16x16 cells are static.

## The mechanism

Where the frame qualifies and at least `static_cell_share` of a superblock's 16x16 cells are
static (all four 8x8 pre-analysis flags), the full-pel window measures its centre and the zero
vector only; the neighbour and temporal candidates, the quadrant search and mixed motion still
run for the moving cells. HME is kept: its SADs are the frame's compensable share (the temporal
structure reads it) and its vector seeds the next frame. The grid kernel measures all 64x64 per
position, so the saving is positions, not area (a per-cell kernel would be new SIMD work).

## Results

Pending (frame_cost table and fast loops).
