//! The full-pel window of a mostly static superblock: where most of an
//! SB's 16x16 cells are static (pre-analysis' noise-aware zero-vector test,
//! source against the reference's source, every 8x8 block of the cell),
//! the window shrinks to its centre and the zero vector, and only the
//! searches for part of the SB (neighbour and temporal candidates, the
//! quadrant search, mixed motion) look further for the cells that move.
//!
//! Why: an SB is bypassed only when the whole of it is static, so an SB
//! with one mover over a still background runs the full window for all
//! of it (H.264 medium base frames: 40-75 % of the static skips sat in
//! fully searched SBs). Its static cells need the zero vector alone. On a
//! disposable frame a slightly worse vector costs only that frame's bits.
//!
//! What stays as it was: the SB's HME (its SADs give the frame's
//! compensable share, which the temporal structure reads, and its vector
//! seeds the next frame) and the zero-vector gates. Every block still
//! keeps the best of the positions measured, the zero vector among them,
//! so `me_dist` and the cost variance are of measured SADs.
//!
//! Off by default (`analysis.static_cell_window`); measured effect in
//! `docs/handoff/static-cells.md`.

use super::{BLOCKS_PER_SB, SbSearchContext, SearchConfig};
use crate::mv::Mv;

/// 8x8 blocks per 16x16 cell edge.
const BLOCKS_PER_CELL: usize = 2;

/// The positions an SB's full-pel window measured around its centre.
#[derive(Debug, Clone, Copy)]
pub(super) enum Window {
    /// The configured window ([`SearchConfig::in_window`]).
    Configured,
    /// The centre alone (a mostly static SB; the zero vector is measured
    /// as an extra position).
    Centre,
}

impl Window {
    /// Whether the window measured `mv` (clamped) around `centre`.
    pub(super) fn measured(self, config: SearchConfig, centre: Mv, mv: Mv) -> bool {
        match self {
            Self::Configured => config.in_window(Mv::new(mv.x - centre.x, mv.y - centre.y)),
            Self::Centre => mv == centre.clamped(super::FINE_LIMIT),
        }
    }
}

impl SbSearchContext<'_, '_> {
    /// The window this SB measures: the centre alone where this frame
    /// shrinks mostly static SBs' windows and the SB's share of static
    /// 16x16 cells reaches the configured least.
    pub(super) fn window(&self) -> Window {
        let narrowed = self
            .inputs
            .config
            .static_cells
            .frame_min_share()
            .is_some_and(|min_share| self.static_cell_share() >= min_share);
        if narrowed {
            Window::Centre
        } else {
            Window::Configured
        }
    }

    /// The share of the SB's 16x16 cells (those with a block inside the
    /// picture) whose 8x8 blocks inside the picture pre-analysis all finds
    /// static.
    fn static_cell_share(&self) -> f32 {
        let blocks = &self.inputs.pre.blocks;
        let (c0, r0) = (self.sb_col * BLOCKS_PER_SB, self.sb_row * BLOCKS_PER_SB);
        let (c1, r1) = (
            (c0 + BLOCKS_PER_SB).min(blocks.cols()),
            (r0 + BLOCKS_PER_SB).min(blocks.rows()),
        );
        let (mut cells, mut still) = (0u8, 0u8);
        for cell_row in (r0..r1).step_by(BLOCKS_PER_CELL) {
            for cell_col in (c0..c1).step_by(BLOCKS_PER_CELL) {
                let rows = cell_row..(cell_row + BLOCKS_PER_CELL).min(r1);
                let static_cell = rows.into_iter().all(|r| {
                    (cell_col..(cell_col + BLOCKS_PER_CELL).min(c1))
                        .all(|c| blocks.get(c, r).is_static())
                });
                cells += 1;
                still += u8::from(static_cell);
            }
        }
        if cells == 0 {
            0.0
        } else {
            f32::from(still) / f32::from(cells)
        }
    }
}
