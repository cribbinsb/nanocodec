//! Block reconstruction shared by the encoder backend and the decoder:
//! transform-block traversal, prediction into the reconstruction, and
//! residual addition (VP9 §8.6.2, libvpx `vp9_decodeframe.c`
//! `predict_and_reconstruct_intra_block` / `reconstruct_inter_block`).
//!
//! Both sides call these with identical arguments, so the encoder's
//! reconstruction is the decoder's by construction.

use nc_common::{Picture, PlaneIndex, PlaneView};

use crate::inter_pred::{self, BlockPosition, InterScratch};
use crate::intra_pred::{self, Edges};
use crate::transform::{self, Steps, TxSize, TxType};
use crate::types::{IntraMode, MI_SIZE, Mv};

/// One transform block of a plane.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TxBlock {
    pub plane: PlaneIndex,
    /// Top-left in plane samples.
    pub x: usize,
    pub y: usize,
    pub tx: TxSize,
    /// Row/column offsets inside the coded block, in plane samples (the
    /// intra edge availability uses them).
    pub offset_x: usize,
    pub offset_y: usize,
    /// Side of the coded block in plane samples.
    pub block_side: usize,
}

impl TxBlock {
    /// Edge availability: inner transform blocks always have the edges
    /// above and to the left; above-right lies inside the block unless the
    /// transform block is in its rightmost column (`have_right`).
    pub(crate) fn edges(&self, top: bool, left: bool) -> Edges {
        Edges {
            top: top || self.offset_y > 0,
            left: left || self.offset_x > 0,
            right: self.offset_x + self.tx.side() < self.block_side,
        }
    }
}

/// Transform blocks of `plane` in a square block at luma `(x, y)` of side
/// `size`, raster order.
pub(crate) fn tx_blocks(
    plane: PlaneIndex,
    x: usize,
    y: usize,
    size: usize,
    tx: TxSize,
) -> impl Iterator<Item = TxBlock> {
    let ss = usize::from(plane != PlaneIndex::Y);
    let (px, py, side) = (x >> ss, y >> ss, size >> ss);
    let step = tx.side();
    (0..side).step_by(step).flat_map(move |dy| {
        (0..side).step_by(step).map(move |dx| TxBlock {
            plane,
            x: px + dx,
            y: py + dy,
            tx,
            offset_x: dx,
            offset_y: dy,
            block_side: side,
        })
    })
}

/// Run `f` with a stack prediction buffer sized to `side * side` so small
/// intra blocks do not zero 1,024 bytes.
#[inline]
fn with_prediction_buf<R>(side: usize, f: impl FnOnce(&mut [u8]) -> R) -> R {
    match side {
        4 => f(&mut [0u8; 4 * 4]),
        8 => f(&mut [0u8; 8 * 8]),
        16 => f(&mut [0u8; 16 * 16]),
        _ => f(&mut [0u8; 32 * 32]),
    }
}

/// Intra prediction of one transform block into `recon`. `top`/`left`
/// say whether the coded block has a neighbour above/left in the frame;
/// inner transform blocks always do.
pub(crate) fn predict_intra(
    dsp: &nc_dsp::Dsp,
    recon: &mut Picture,
    block: &TxBlock,
    mode: IntraMode,
    top: bool,
    left: bool,
) {
    let side = block.tx.side();
    let edges = block.edges(top, left);
    with_prediction_buf(side, |prediction| {
        intra_pred::predict(
            dsp,
            &recon.plane(block.plane).view(),
            (block.x, block.y),
            side,
            mode,
            edges,
            prediction,
        );
        write_block(recon, block.plane, block.x, block.y, side, prediction);
    });
}

/// How the intra mode search measures a prediction against the source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IntraMetric {
    /// Squared error (paired with lambda per bit).
    Sse,
    /// Hadamard SATD (paired with sqrt(lambda) per bit): tracks the coded
    /// residual's cost better than its energy does.
    Satd,
}

/// `metric` between `src` and the intra prediction of a `side`x`side` block
/// from pre-gathered `neighbours` (mode decision; avoids re-gathering edges
/// for every candidate mode).
pub(crate) fn intra_prediction_cost_with_edges(
    dsp: &nc_dsp::Dsp,
    neighbours: &nc_dsp::Vp9IntraEdges,
    src: &PlaneView<'_>,
    side: usize,
    (mode, metric): (IntraMode, IntraMetric),
) -> u64 {
    let size = nc_dsp::BlockSize::new(side, side).expect("square VP9 transform block");
    with_prediction_buf(side, |prediction| {
        dsp.vp9_intra_predict(
            nc_dsp::Vp9IntraMode::ALL[mode as usize],
            side,
            neighbours,
            &mut prediction[..side * side],
        );
        let pred =
            PlaneView::new(prediction, side, side, side).expect("prediction covers the block");
        match metric {
            IntraMetric::Sse => u64::from(dsp.variance(size, src, &pred).sse),
            IntraMetric::Satd => u64::from(dsp.satd(size, src, &pred)),
        }
    })
}

/// Inter prediction of every plane of a block into `packed`, plane after
/// plane at the block's size (the layout of the encoder's saved
/// prediction, which it then copies into the reconstruction once).
/// `luma`, when given, is the block's luma prediction already made with
/// `filter` (the encoder's filter choice keeps it).
pub(crate) fn predict_inter(
    dsp: &nc_dsp::Dsp,
    scratch: &mut InterScratch,
    packed: &mut [u8],
    (reference, ref_size, position): (&Picture, (usize, usize), &BlockPosition),
    (mv, filter): (Mv, nc_dsp::Vp9Filter),
    luma: Option<&[u8]>,
) {
    let mut offset = 0;
    for plane in PlaneIndex::ALL {
        let ss = usize::from(plane != PlaneIndex::Y);
        let side = (position.size * MI_SIZE) >> ss;
        let out = &mut packed[offset..offset + side * side];
        offset += side * side;
        if let (PlaneIndex::Y, Some(luma)) = (plane, luma) {
            out.copy_from_slice(&luma[..side * side]);
            continue;
        }
        inter_pred::predict_with_ref_size(
            dsp, reference, ref_size, plane, position, mv, filter, scratch, out,
        );
    }
}

/// The average of the predictions from `references` at `mvs` of every plane of a
/// block into `packed`, laid out as [`predict_inter`]'s (VP9 §8.5.2,
/// `isCompound`). Both references have the frame's size. `luma`, when given, is
/// the block's luma average already made with `filter`.
pub(crate) fn predict_average(
    dsp: &nc_dsp::Dsp,
    scratch: &mut InterScratch,
    packed: &mut [u8],
    (references, position): ([&Picture; 2], &BlockPosition),
    (mvs, filter): ([Mv; 2], nc_dsp::Vp9Filter),
    luma: Option<&[u8]>,
) {
    let mut offset = 0;
    for plane in PlaneIndex::ALL {
        let ss = usize::from(plane != PlaneIndex::Y);
        let side = (position.size * MI_SIZE) >> ss;
        let out = &mut packed[offset..offset + side * side];
        offset += side * side;
        if let (PlaneIndex::Y, Some(luma)) = (plane, luma) {
            out.copy_from_slice(&luma[..side * side]);
            continue;
        }
        let window = &mut scratch.window;
        inter_pred::predict(
            dsp,
            references[0],
            plane,
            position,
            mvs[0],
            filter,
            window,
            out,
        );
        inter_pred::average(
            dsp,
            references[1],
            plane,
            position,
            mvs[1],
            filter,
            window,
            out,
        );
    }
}

fn write_block_const<const SIDE: usize>(
    recon: &mut Picture,
    plane: PlaneIndex,
    x: usize,
    y: usize,
    samples: &[u8],
) {
    let mut view = recon.plane_mut(plane).view_mut();
    for (dy, row) in samples[..SIDE * SIDE]
        .as_chunks::<SIDE>()
        .0
        .iter()
        .enumerate()
    {
        view.row_mut(y + dy)[x..x + SIDE].copy_from_slice(row);
    }
}

fn write_block(
    recon: &mut Picture,
    plane: PlaneIndex,
    x: usize,
    y: usize,
    side: usize,
    samples: &[u8],
) {
    match side {
        4 => write_block_const::<4>(recon, plane, x, y, samples),
        8 => write_block_const::<8>(recon, plane, x, y, samples),
        16 => write_block_const::<16>(recon, plane, x, y, samples),
        32 => write_block_const::<32>(recon, plane, x, y, samples),
        _ => {
            let mut view = recon.plane_mut(plane).view_mut();
            for (dy, row) in samples.chunks_exact(side).enumerate() {
                view.row_mut(y + dy)[x..x + side].copy_from_slice(row);
            }
        }
    }
}

/// Reusable dequantization and inverse-transform buffers (reused rather
/// than zeroed per transform block: only the block's area is read). Both
/// are 16-bit: dequantized values fit 16 bits (§8.6.2; the encoder caps its
/// levels so, `Vp9QuantStep`), and so do the residuals.
#[derive(Debug, Clone)]
pub(crate) struct ResidualBuffers {
    dequantized: [i16; 32 * 32],
    residual: [i16; 32 * 32],
    /// The instance's kernels (the dispatched inverse transform).
    dsp: nc_dsp::Dsp,
}

impl ResidualBuffers {
    pub(crate) fn new(dsp: &nc_dsp::Dsp) -> Box<Self> {
        Box::new(Self {
            dequantized: [0; 32 * 32],
            residual: [0; 32 * 32],
            dsp: *dsp,
        })
    }

    /// The residual `levels` reconstruct to (dequantization and inverse),
    /// `tx.area()` samples.
    pub(crate) fn residual_of(
        &mut self,
        tx: TxSize,
        ty: TxType,
        lossless: bool,
        levels: &[i32],
        steps: Steps,
    ) -> &[i16] {
        let area = tx.area();
        // Every AC level shares one step: one branch-free pass the compiler
        // vectorizes, then the DC (`transform::dequantize_level`'s rule).
        // The products stay 32-bit; the capped results fit 16 bits.
        let shift = tx.dequant_shift();
        for (value, &level) in self.dequantized[..area].iter_mut().zip(&levels[..area]) {
            let magnitude = ((level.unsigned_abs() as i32 * steps.ac) >> shift) as i16;
            *value = if level < 0 { -magnitude } else { magnitude };
        }
        self.dequantized[0] = transform::dequantize_level(tx, 0, levels[0], steps) as i16;
        transform::inverse(
            &self.dsp,
            tx,
            ty,
            lossless,
            &self.dequantized,
            &mut self.residual,
        );
        &self.residual[..area]
    }

    /// Dequantize `levels` (raster) and add the inverse transform to the
    /// prediction already in `recon`. `eob` is its last nonzero scan
    /// position plus one.
    pub(crate) fn add_residual(
        &mut self,
        recon: &mut Picture,
        block: &TxBlock,
        ty: TxType,
        lossless: bool,
        (levels, eob): (&[i32], usize),
        steps: Steps,
    ) {
        let area = block.tx.area();
        // Exact shortcut: a DC-only DCT block adds one constant (most coded
        // blocks at low rates), without dequantizing and inverting the
        // whole block.
        if eob == 1 && dc_only_applies(block.tx, ty, lossless) {
            let dc = transform::dequantize_level(block.tx, 0, levels[0], steps) as i16;
            let value = transform::dc_only_residual(block.tx, dc);
            self.dsp
                .add_constant(&mut block_view(recon, block), i32::from(value));
            return;
        }
        self.residual_of(block.tx, ty, lossless, levels, steps);
        let side = block.tx.side();
        let size = nc_dsp::BlockSize::new(side, side).expect("square VP9 transform block");
        self.dsp.add_residual(
            size,
            &mut block_view(recon, block),
            &self.residual[..area],
            side,
        );
    }
}

/// Whether a DC-only block reconstructs as one constant
/// ([`transform::dc_only_residual`]): 8x8 and larger DCT blocks.
fn dc_only_applies(tx: TxSize, ty: TxType, lossless: bool) -> bool {
    ty == TxType::DctDct && !lossless && tx != TxSize::Tx4
}

/// The prediction under `block` in `recon`, as a view of the transform
/// block.
fn block_view<'a>(recon: &'a mut Picture, block: &TxBlock) -> nc_common::PlaneViewMut<'a> {
    let side = block.tx.side();
    recon
        .plane_mut(block.plane)
        .region_mut(block.x as isize, block.y as isize, side, side)
        .expect("transform block inside the plane")
}
/// `get_tx_type` / `intra_mode_to_tx_type_lookup`: luma of intra blocks
/// follows the mode (32x32 has only the DCT);
/// chroma, inter blocks, 32x32 and lossless use the DCT (WHT).
pub(crate) fn tx_type(
    plane: PlaneIndex,
    intra_mode: Option<IntraMode>,
    tx: TxSize,
    lossless: bool,
) -> TxType {
    match intra_mode {
        Some(mode) if plane == PlaneIndex::Y && tx != TxSize::Tx32 && !lossless => match mode {
            IntraMode::V | IntraMode::D117 | IntraMode::D63 => TxType::AdstDct,
            IntraMode::H | IntraMode::D153 | IntraMode::D207 => TxType::DctAdst,
            IntraMode::Tm | IntraMode::D135 => TxType::AdstAdst,
            IntraMode::Dc | IntraMode::D45 => TxType::DctDct,
        },
        _ => TxType::DctDct,
    }
}
