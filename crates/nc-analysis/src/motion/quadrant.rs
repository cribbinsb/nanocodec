//! Quadrant centres for the full-pel search: each 32x32 quadrant of a
//! searched superblock that the SB's vectors leave with a large residual
//! looks for its own vector at half resolution, and a vector that differs
//! from the SB's own becomes an extra full-pel position.
//!
//! Why: the HME gives each 64x64 SB one centre, and the full-pel window
//! refines it by only ±1 row. Where a mover covers part of an SB over a
//! still background (people walking near a camera), the background decides
//! that centre and the mover's motion is never measured unless a neighbour
//! or last frame already had it (leaf-me diagnosis, 2026-12-02:
//! `wildtrack_cam1`, the analysis field's vertical component followed a ±8
//! whole-sample oracle with slope 0.10-0.16, and its vertical misses were
//! 42 % of the field's excess error on the most-changed blocks there and
//! 64 % on `vidyo4`). SVT-AV1 M12 has the same single centre per SB; its
//! slower presets widen the full-pel window to 24x16-32x16 instead, which
//! costs every SB several times the rows.
//!
//! Measured (H.264 medium fast loop, 12 clips, instructions): every
//! quadrant searched, its vector and four neighbours tried: dJ -0.74 %,
//! +5.0 % instructions (nearly all of it this search and its extra grid
//! positions, `frame_cost`); gated at 4 per luma pixel, the vector alone:
//! dJ -0.67 %, +1.08 %. Per-16x16 searches at full resolution (gate 12)
//! scored worse: dJ -0.62 %, +2.61 %. Local screens at gate 4 (62 clips):
//! H.264 medium dJ -0.83 %, CPU +1.60 %; slower dJ -0.49 %, +1.45 %. (All
//! in the luma reading of that time; the gate is now a level SAD per level
//! sample, 3.5 for that 4: `scene_change.rs`.)
//!
//! The search reuses the HME's 16x16 even-row scan kernel (a 32x32
//! quadrant is 16x16 at the half level HME level 1 reads), so it adds no
//! kernel.

use nc_common::PlaneView;

use super::{AT_32, FINE_LIMIT, SB, SbBest, SbSearchContext};
use crate::mv::Mv;

/// Quadrant edge, luma samples.
const QUADRANT: usize = SB / 2;
/// Quadrant edge at half resolution: the scan kernel's block.
const HALF_QUADRANT: usize = QUADRANT / 2;
/// Level samples of a quadrant: what its scene match sums over.
const LEVEL_SAMPLES: usize = HALF_QUADRANT * HALF_QUADRANT;
/// Half-resolution window: x in -8..=7, y in -4..=4 half samples around the
/// SB's centre (±16 and ±8 luma): the vertical reach the full-pel window
/// lacks, and the horizontal reach of its ±4 doubled.
const RANGE_X: i16 = 8;
const RANGE_Y: i16 = 4;
const ROW_POSITIONS: usize = 2 * RANGE_X as usize;
const ROWS: usize = 2 * RANGE_Y as usize + 1;
/// The half-resolution region every window position of a quadrant reads.
const REGION_WIDTH: usize = HALF_QUADRANT + ROW_POSITIONS - 1;
const REGION_HEIGHT: usize = HALF_QUADRANT + ROWS - 1;
/// Quadrants per SB, each adding at most one position.
const QUADRANTS: usize = 4;

impl SbSearchContext<'_, '_> {
    /// Fold into `best` the full-pel positions from each quadrant inside the
    /// picture whose best 32x32 match in `best`, as the scene has it (a
    /// level SAD per level sample, `scene_match.rs`), is not under the
    /// config's `quadrant_min_per_sample`, searched on its own around
    /// `centre`, less those the window around `centre` or `tried` already
    /// measured. A quadrant whose match the scene does not have (an odd
    /// vector) is not exempted: it is searched. Off without `hme_level1`,
    /// which keeps the half level's border.
    pub(super) fn quadrant_search(
        &self,
        src: &PlaneView<'_>,
        centre: Mv,
        visible: &[u16; 64],
        best: &mut SbBest,
        tried: &[Mv],
    ) {
        let config = self.inputs.config;
        let min_per_sample = config.quadrant_min_per_sample;
        if !config.hme_level1 || !min_per_sample.is_finite() {
            return;
        }
        let (width, height) = self.inputs.size;
        let mut more = [Mv::ZERO; QUADRANTS];
        let mut count = 0;
        for q in 0..QUADRANTS {
            let (x, y) = (
                self.sb_col * SB + (q % 2) * QUADRANT,
                self.sb_row * SB + (q / 2) * QUADRANT,
            );
            let inside = x + QUADRANT <= width && y + QUADRANT <= height;
            // The quadrant's match as the scene has it, never the grid's
            // SAD against the reconstruction.
            let found = best.block(AT_32 + q).mv;
            let level = ((x / 2, y / 2), HALF_QUADRANT);
            if !inside || self.scene_match_under(level, found, min_per_sample, LEVEL_SAMPLES) {
                continue;
            }
            let mv = self
                .quadrant_vector((x / 2, y / 2), centre)
                .clamped(FINE_LIMIT);
            let measured = config.in_window(Mv::new(mv.x - centre.x, mv.y - centre.y))
                || tried.contains(&mv)
                || more[..count].contains(&mv);
            if !measured {
                more[count] = mv;
                count += 1;
            }
        }
        self.evaluate_positions(src, &more[..count], visible, best);
    }

    /// The best vector (luma samples) of the quadrant whose half-resolution
    /// top-left sample is (`hx`, `hy`), over the window around `centre`.
    fn quadrant_vector(&self, (hx, hy): (usize, usize), centre: Mv) -> Mv {
        let h = self.half;
        let (x, y) = (hx as isize, hy as isize);
        let half_centre = Mv::new(centre.x / 2, centre.y / 2);
        let corner = (
            x + isize::from(half_centre.x - RANGE_X),
            y + isize::from(half_centre.y - RANGE_Y),
        );
        // Every window position's block lies in one region; past the half
        // level's border it is gathered (`Level::gathered`).
        let mut gathered;
        let region = h.region_position(corner, REGION_WIDTH, REGION_HEIGHT);
        let (reference, (px, py)) = if let Some(position) = region {
            (h.reference, position)
        } else {
            gathered = [0u8; REGION_WIDTH * REGION_HEIGHT];
            h.gathered(corner, REGION_WIDTH, &mut gathered);
            let view = PlaneView::new(&gathered, REGION_WIDTH, REGION_WIDTH, REGION_HEIGHT)
                .expect("the region's samples");
            (view, (0, 0))
        };
        let src = h.source(x, y, HALF_QUADRANT);
        let mut row = [0u32; ROW_POSITIONS];
        let mut best = (u32::MAX, half_centre);
        // Bounded by the best so far: a position can only win below it
        // (ties keep the earlier raster position), so the kernel may stop a
        // row early and the result is exact.
        for iy in 0..ROWS {
            self.dsp
                .sad_scan_bounded_16x16_at(&src, &reference, (px, py + iy), &mut row, best.0);
            let row_min = row.iter().copied().min().unwrap_or(u32::MAX);
            if row_min < best.0 {
                let ix = row.iter().position(|&sad| sad == row_min).unwrap_or(0);
                let mv = Mv::new(
                    half_centre.x - RANGE_X + ix as i16,
                    half_centre.y - RANGE_Y + iy as i16,
                );
                best = (row_min, mv);
            }
        }
        best.1.scaled(2)
    }
}
