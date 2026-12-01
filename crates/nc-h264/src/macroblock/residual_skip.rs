//! Whether an inter macroblock's residual can be skipped: the per-quadrant SATD
//! and energy tests behind `ResidualSkip`.

use super::{ALL_QUADRANTS, MB, MB_CHROMA, MbQuantizers, Prediction};
use nc_common::{Picture, PlaneIndex, PlaneView};
use nc_dsp::Dsp;

/// Residual components selected for omission by inter SAD thresholds.
/// Unit scales retain the original quantizer-derived zero bounds; larger
/// scales deliberately discard small residuals before transform and partition
/// search. Decoder reconstruction still uses the signalled zero residual.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResidualSkip {
    /// Every luma 4x4 block.
    pub luma: bool,
    /// Per luma 8x8 quadrant (bit `b8`, raster): its four 4x4 blocks.
    /// Selected quadrants omit their residual for either transform size;
    /// see [`inter_residual_skip`].
    pub luma_quadrants: u8,
    /// Every 4x4 block and the DC block of each chroma component.
    pub chroma: [bool; 2],
    /// The 16x16 luma SAD (the sum of the sixteen 4x4 SADs tested; 0 when
    /// nothing was measured), for the neighbour screen (`skip_pred.rs`).
    pub luma_sad: u32,
}

impl ResidualSkip {
    /// Nothing proven zero: every block is transformed.
    pub const NONE: Self = Self {
        luma: false,
        luma_quadrants: 0,
        chroma: [false; 2],
        luma_sad: 0,
    };

    /// Nothing at all needs coding.
    pub fn all(self) -> bool {
        self.luma && self.chroma[0] && self.chroma[1]
    }
}

/// Select residual components to omit using cached quantizer-dependent SAD
/// bounds. Unit scales preserve the original 4x4 zero test; larger configured
/// scales make an approximate early-skip decision. Luma 8x8 transforms retain
/// the existing policy of omitting quadrants that pass the 4x4 test.
pub fn inter_residual_skip(
    dsp: &Dsp,
    source: &Picture,
    pred: &Prediction,
    x: usize,
    y: usize,
    quantizers: &MbQuantizers,
) -> ResidualSkip {
    residual_skip_within(dsp, source, pred, x, y, quantizers.inter_zero_limits)
}

/// [`inter_residual_skip`] of a prediction given as views of the
/// reference (a whole-sample vector's [`crate::mc::MacroblockViews`]).
pub fn inter_residual_skip_views(
    dsp: &Dsp,
    source: &Picture,
    pos: (usize, usize),
    (luma, chroma): (&PlaneView<'_>, &[PlaneView<'_>; 2]),
    quantizers: &MbQuantizers,
) -> ResidualSkip {
    residual_skip_views(dsp, source, pos, luma, chroma, quantizers.inter_zero_limits)
}

/// [`inter_residual_skip`] against explicit `[luma 4x4, chroma 4x4,
/// chroma DC]` SAD bounds.
pub fn residual_skip_within(
    dsp: &Dsp,
    source: &Picture,
    pred: &Prediction,
    x: usize,
    y: usize,
    limits: [u32; 3],
) -> ResidualSkip {
    let luma = PlaneView::new(&pred.luma, MB, MB, MB).expect("prediction covers the block");
    let chroma = [0, 1].map(|c| {
        PlaneView::new(&pred.chroma[c], MB_CHROMA, MB_CHROMA, MB_CHROMA)
            .expect("prediction covers the block")
    });
    residual_skip_views(dsp, source, (x, y), &luma, &chroma, limits)
}

/// [`residual_skip_within`] for a prediction given as views (16x16 luma,
/// 8x8 chroma), e.g. blocks of the reference picture itself.
pub fn residual_skip_views(
    dsp: &Dsp,
    source: &Picture,
    (x, y): (usize, usize),
    pred_luma: &PlaneView<'_>,
    pred_chroma: &[PlaneView<'_>; 2],
    [luma_limit, ac_limit, dc_limit]: [u32; 3],
) -> ResidualSkip {
    let src_luma = source
        .plane(PlaneIndex::Y)
        .region(x as isize, y as isize, MB, MB)
        .expect("block inside the picture");
    // Each plane's region by hand: through `[U, V].map` the closure stayed out
    // of line (~58 instructions a plane, callgrind 2026-11-30).
    let chroma_region = |plane| {
        source
            .plane(plane)
            .region((x / 2) as isize, (y / 2) as isize, MB_CHROMA, MB_CHROMA)
            .expect("block inside the picture")
    };
    let src_chroma = [chroma_region(PlaneIndex::U), chroma_region(PlaneIndex::V)];
    let sad = dsp.macroblock_sad(
        (&src_luma, pred_luma),
        [
            (&src_chroma[0], &pred_chroma[0]),
            (&src_chroma[1], &pred_chroma[1]),
        ],
        [luma_limit, ac_limit, dc_limit],
    );
    ResidualSkip {
        luma: sad.luma_quadrants == ALL_QUADRANTS,
        luma_quadrants: sad.luma_quadrants,
        chroma: sad.chroma,
        luma_sad: u32::from(sad.luma_sad),
    }
}
