//! Residual shortcuts: the non-RD skip and DC-only paths, the quadrant SAD
//! tests, sparse and negligible residuals, the RD trim, and the trial planes.

use super::residual::CodedTx;
use super::{QINDEX_MAX, QUADRANTS, Vp9Backend};
use crate::recon::TxBlock;
use crate::transform::TxSize;
use crate::types::{MI_LOG2, uv_tx_size};
use crate::{contexts, transform, tree};
use nc_common::{Picture, PlaneIndex, PlaneView};
use nc_encoder::{Block, CodecBackend};

impl Vp9Backend {
    /// Residual RD for an inter block: when the prediction alone costs no
    /// more than the coded residual (SSE + lambda * bits, with token bits at
    /// the current contexts and the skip flag), restore the prediction and
    /// code the block as skipped. `known_bits` are the coded blocks' token
    /// bits when the transform-size search already priced them.
    pub(super) fn drop_unprofitable_residual(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
        known_bits: Option<f32>,
    ) {
        if self.scratch.coded.iter().all(|c| !c.eob_nonzero) {
            return;
        }
        let (row, col) = (block.y >> MI_LOG2, block.x >> MI_LOG2);
        let skip_prob = self.context.skip[contexts::skip(&self.grids.grid, row, col)];
        let lambda = self.lambda();
        let (coded_sse, skipped_sse) = self.block_sse(block, source, recon);
        let token_bits = known_bits.unwrap_or_else(|| self.token_bits(true));
        let coded = coded_sse + lambda * (token_bits + tree::bit_cost(false, skip_prob));
        let skipped = skipped_sse + lambda * tree::bit_cost(true, skip_prob);
        if skipped <= coded {
            self.restore_prediction(block, recon, TrialPlanes::All);
            for coded in &mut self.scratch.coded {
                coded.drop_levels();
            }
        }
    }

    /// Speed heuristic (`vp9.pre_tx_skip_energy`, AV1's light-PD1 energy
    /// test): the inter prediction's luma error is so small for the block's
    /// quantizer that its residual is not worth transforming. Not for a
    /// refined block (it exists to restore small detail).
    pub(super) fn negligible_luma_prediction_error(&self, block: &Block, source: &Picture) -> bool {
        let energy = self.params.pre_tx_skip_energy;
        if self.lossless || energy <= 0.0 || self.refining_block() {
            return false;
        }
        let n = block.size();
        let size = nc_dsp::BlockSize::new(n, n).expect("square VP9 block");
        let pred =
            PlaneView::new(&self.scratch.prediction[..n * n], n, n, n).expect("packed prediction");
        let src = source
            .plane(PlaneIndex::Y)
            .region(block.x as isize, block.y as isize, n, n)
            .expect("block inside the source");
        let stats = self
            .prediction_luma_stats(block)
            .unwrap_or_else(|| self.dsp.variance(size, &src, &pred));
        debug_assert_eq!(stats, self.dsp.variance(size, &src, &pred));
        let sse = stats.sse as f32;
        ENERGY_SCALE * sse < energy * (n * n) as f32 * f32::from(self.coding_q_idx)
    }

    /// Speed heuristic (`vp9.tx_search_min_levels`): the coded block has
    /// at most that many nonzero levels, so smaller transforms (which pay
    /// more per coefficient) are not tried.
    pub(super) fn sparse_residual(&self) -> bool {
        let limit = self.params.tx_search_min_levels.round() as usize;
        if limit == 0 {
            return false;
        }
        // Counting stops once the limit is passed: the later blocks
        // cannot change the answer.
        let scratch = &self.scratch;
        let mut nonzero = 0;
        for coded in scratch.coded.iter().filter(|c| c.eob_nonzero) {
            nonzero += scratch.levels[coded.levels()]
                .iter()
                .filter(|&&l| l != 0)
                .count();
            if nonzero > limit {
                return false;
            }
        }
        true
    }

    /// Speed heuristic (`vp9.inter_tx_split_spread`, HEVC's
    /// `inter_tu_split_spread`): the luma prediction error is spread evenly
    /// over the block's quadrants, so smaller transforms, which pay off
    /// where the residual is local, are not tried.
    pub(super) fn evenly_spread_residual(&self, block: &Block, source: &Picture) -> bool {
        let spread = self.params.inter_tx_split_spread;
        if spread <= 1.0 {
            return false;
        }
        let n = block.size();
        let pred = PlaneView::new(&self.scratch.prediction, n, n, n).expect("packed prediction");
        let src = source
            .plane(PlaneIndex::Y)
            .region(block.x as isize, block.y as isize, n, n)
            .expect("block inside the source");
        let quadrants = nc_encoder::quadrant_sse(&self.dsp, &src, &pred, n);
        let total: u64 = quadrants.iter().sum();
        let largest = quadrants.into_iter().max().unwrap_or(0);
        (largest as f32) * QUADRANTS < spread * total as f32
    }

    /// The rate-aware trimming of a transform block of `plane` and its λ:
    /// luma only, while the trellis is off (`trellis_lambda` covers it then).
    pub(super) fn rd_trim_lambda(&self, plane: PlaneIndex) -> Option<(nc_encoder::RateTrim, f64)> {
        if self.trellis.is_some() || self.lossless || plane != PlaneIndex::Y {
            return None;
        }
        let trim = self.rd_trim.filter(|t| t.covers(self.header.key))?;
        Some((trim, f64::from(self.lambda())))
    }

    /// The inexact residual shortcuts in force for an intra or inter block.
    pub(super) fn residual_shortcuts(&self, intra: bool) -> ResidualShortcuts {
        // A block quantised finer than the frame is being refined (the
        // reuse term restoring detail a degraded reference lost): the high
        // frequencies the approximation drops are what it is for. With
        // `vp9.inter_tx_split_spread` keeping such blocks in one 32x32
        // transform, a still region copied from a starved key stayed 8 dB
        // short for good (`VP9 Fast`, `nc-cli/tests/static_recovery.rs`).
        // An enhancement picture coded from the upscaled base only keeps every
        // frequency too (`coding_from_base_only`).
        let exact = self.refining_block() || self.coding_from_base_only();
        let partial_forward = self.params.partial_forward >= 0.5
            && !self.lossless
            && !exact
            && nc_encoder::WorkGate::partial_transform(&self.gates)
                .admits_quantizer(f32::from(self.coding_q_idx) / QINDEX_MAX as f32);
        // Speed heuristic (`vp9.pre_transform_zero_scale`): inter residual
        // within a multiple of the zero proof's limit is dropped untransformed.
        // Intra blocks and refined blocks keep the exact proof (a refined
        // block exists to restore small detail).
        let zero_scale = if !intra && !exact {
            self.params.pre_transform_zero_scale
        } else {
            1.0
        };
        // Speed heuristic (`vp9.nonrd_skip_scale`): libvpx's real-time skip
        // test, inter blocks only; refined blocks keep every frequency.
        let nonrd_scale = if !intra && !self.lossless && !exact {
            self.params.nonrd_skip_scale
        } else {
            0.0
        };
        ResidualShortcuts {
            partial_forward,
            zero_scale,
            nonrd_scale,
        }
    }

    /// Exact shortcut: an inter plane block's 4x4 and 8x8 transform blocks
    /// take their SADs from one pass over the block (into
    /// `scratch.quad_sads`), so those the zero proof drops (most of them at
    /// real-time rates) build no views or residual. Only small transforms,
    /// several to the plane block, pay for the pass. VP9 Veryfast (8x8
    /// inter transforms, no size search): -2.4% x86 instructions.
    pub(super) fn quad_sads(
        &mut self,
        block: &Block,
        (plane, tx): (PlaneIndex, TxSize),
        pictures: (&Picture, &Picture),
    ) -> Option<QuadSads> {
        let ss = usize::from(plane != PlaneIndex::Y);
        let (x, y, n) = (block.x >> ss, block.y >> ss, block.size() >> ss);
        if tx.side() > QUAD_STRIP || n <= tx.side() {
            return None;
        }
        plane_quad_sads(
            &self.dsp,
            pictures,
            plane,
            (x, y, n),
            &mut self.scratch.quad_sads,
        );
        Some(QuadSads {
            x,
            y,
            columns: n / QUAD_SIDE,
        })
    }

    /// Speed heuristic (`vp9.nonrd_block_test`, libvpx `model_rd_for_sb_y`
    /// as written): the whole plane block's residual, averaged over its
    /// transform blocks, passes [`nonrd_skip`] with nothing to code, so
    /// no transform block is visited. Inter blocks only (`scale` 0: off).
    /// Measured in docs/handoff/vp9-faster.md.
    pub(super) fn plane_skip(
        &self,
        block: &Block,
        (plane, tx, inter): (PlaneIndex, TxSize, bool),
        shortcuts: &ResidualShortcuts,
        (source, recon): (&Picture, &Picture),
    ) -> bool {
        let scale = shortcuts.nonrd_scale;
        if scale <= 0.0 || self.params.nonrd_block_test < 0.5 {
            return false;
        }
        let ss = usize::from(plane != PlaneIndex::Y);
        let (x, y, n) = (block.x >> ss, block.y >> ss, block.size() >> ss);
        if n == tx.side() {
            // One transform block: its own test is the same.
            return false;
        }
        let (xi, yi) = (x as isize, y as isize);
        let src = source.plane(plane).region(xi, yi, n, n);
        let rec = recon.plane(plane).region(xi, yi, n, n);
        let (src, rec) = (
            src.expect("block inside the source"),
            rec.expect("block inside the picture"),
        );
        let size = nc_dsp::BlockSize::new(n, n).expect("square VP9 plane block");
        // An inter block's `recon` holds its prediction here, whose luma the
        // engine or the filter search may have measured already.
        let known = (inter && plane == PlaneIndex::Y)
            .then(|| self.prediction_luma_stats(block))
            .flatten();
        let whole = known.unwrap_or_else(|| self.dsp.variance(size, &src, &rec));
        debug_assert_eq!(whole, self.dsp.variance(size, &src, &rec));
        // libvpx averages the block's sums over its transform blocks.
        let blocks = ((n / tx.side()) * (n / tx.side())) as i64;
        let average = nc_dsp::Variance {
            sse: (i64::from(whole.sse) / blocks) as u32,
            sum: (i64::from(whole.sum) / blocks) as i32,
        };
        let steps = self.header.steps_at(self.coding_q_idx, plane);
        nonrd_skip(average, tx, steps, scale) == NonrdSkip::All
    }

    /// [`nonrd_skip`] of an inter DCT transform block (`scale` 0: off).
    fn nonrd_skip_of(
        &self,
        tx_block: &TxBlock,
        tx: TxSize,
        steps: transform::Steps,
        scale: f32,
        source: &Picture,
        recon: &Picture,
    ) -> NonrdSkip {
        if scale <= 0.0 {
            return NonrdSkip::None;
        }
        let side = tx.side();
        let (x, y) = (tx_block.x as isize, tx_block.y as isize);
        let src = source.plane(tx_block.plane).region(x, y, side, side);
        let rec = recon.plane(tx_block.plane).region(x, y, side, side);
        let (src, rec) = (
            src.expect("block inside the source"),
            rec.expect("block inside the picture"),
        );
        let size = nc_dsp::BlockSize::new(side, side).expect("square VP9 transform block");
        nonrd_skip(self.dsp.variance(size, &src, &rec), tx, steps, scale)
    }

    /// Code an inter DCT transform block that [`nonrd_skip`] judges (at
    /// `scale`, 0 off) to need no AC coefficient: its DC coefficient alone
    /// (libvpx `vp9_xform_quant_dc`) or nothing. Returns whether it did;
    /// `false` leaves the block to the ordinary path.
    pub(super) fn code_nonrd(
        &mut self,
        source: &Picture,
        recon: &mut Picture,
        tx_block: &TxBlock,
        (tx, offset, quantization): (TxSize, usize, &transform::PlaneQuantization),
        (steps, scale): (transform::Steps, f32),
    ) -> bool {
        let skip = self.nonrd_skip_of(tx_block, tx, steps, scale, source, recon);
        let nonzero = match skip {
            NonrdSkip::None => return false,
            NonrdSkip::All => false,
            NonrdSkip::DcOnly(dc) => {
                self.code_dc(recon, tx_block, (tx, offset, quantization), steps, dc)
            }
        };
        let ty = transform::TxType::DctDct;
        let coded = CodedTx::new(tx_block, ty, usize::from(nonzero), offset);
        self.scratch.coded.push(coded);
        true
    }

    /// Code only the DC coefficient `dc` of a transform block; returns
    /// whether its level is nonzero.
    fn code_dc(
        &mut self,
        recon: &mut Picture,
        tx_block: &TxBlock,
        (tx, offset, quantization): (TxSize, usize, &transform::PlaneQuantization),
        steps: transform::Steps,
        dc: i16,
    ) -> bool {
        let area = tx.area();
        let levels = &mut self.scratch.levels[offset..offset + area];
        let nonzero = quantization.quantize_dc(&self.dsp, dc, &mut levels[0]);
        if nonzero {
            // Later pricing and reconstruction still see a raster block.
            levels[1..].fill(0);
            let ty = transform::TxType::DctDct;
            self.buffers
                .add_residual(recon, tx_block, ty, false, (levels, 1), steps);
        }
        nonzero
    }

    /// The planes a transform-size trial from `last` to `candidate` codes:
    /// chroma whose transform size does not change would code exactly as
    /// before (its prediction and quantization do not depend on luma).
    pub(super) fn trial_planes(
        &self,
        block: &Block,
        last: TxSize,
        candidate: TxSize,
    ) -> TrialPlanes {
        let chroma = |tx| uv_tx_size(block.log2_size(), tx);
        if !self.lossless && chroma(last) == chroma(candidate) {
            TrialPlanes::LumaOnly
        } else {
            TrialPlanes::All
        }
    }
}

/// The inexact residual shortcuts of one block
/// ([`Vp9Backend::residual_shortcuts`]).
pub(super) struct ResidualShortcuts {
    /// `vp9.partial_forward`.
    pub(super) partial_forward: bool,
    /// `vp9.pre_transform_zero_scale` (1: the exact proof).
    pub(super) zero_scale: f32,
    /// `vp9.nonrd_skip_scale` (0: off).
    pub(super) nonrd_scale: f32,
}

/// What libvpx's real-time skip test leaves of a transform block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NonrdSkip {
    /// Code it normally.
    None,
    /// Only its DC coefficient (this value) can be nonzero.
    DcOnly(i16),
    /// Nothing: every coefficient would quantize to zero.
    All,
}

/// libvpx's real-time skip test (`vp9_pickmode.c` `model_rd_for_sb_y`,
/// BSD-licensed; reimplemented): a transform block whose residual variance
/// is below `ac_q^2 / 64` has no AC coefficient worth coding, and one whose
/// squared mean is also below `dc_q^2 / 64` none at all; `scale` multiplies
/// both thresholds. libvpx averages the test over a block's transform units;
/// here each unit tests its own residual. The DC coefficient is libvpx's
/// `vpx_fdctNxN_1` (8x the orthonormal DC, 32x32 4x): the residual sum
/// times 8 / side (32x32: / 8), at most `2040 * 16` for 8-bit residuals:
/// a 16-bit coefficient like the forward's.
fn nonrd_skip(
    variance: nc_dsp::Variance,
    tx: TxSize,
    steps: transform::Steps,
    scale: f32,
) -> NonrdSkip {
    let area = tx.area() as i64;
    let (sse, sum) = (i64::from(variance.sse), i64::from(variance.sum));
    let var = sse - sum * sum / area;
    let threshold =
        |step: i32| scale * ((i64::from(step) * i64::from(step)) >> NONRD_THRESHOLD_SHIFT) as f32;
    if var as f32 >= threshold(steps.ac) {
        return NonrdSkip::None;
    }
    if ((sse - var) as f32) < threshold(steps.dc) {
        return NonrdSkip::All;
    }
    let dc = if tx == TxSize::Tx32 {
        sum / i64::from(DC_SUM_DIVISOR_32)
    } else {
        sum * DCT_DC_SCALE / tx.side() as i64
    };
    NonrdSkip::DcOnly(i16::try_from(dc).expect("the DC of 8-bit residuals fits 16 bits"))
}

/// libvpx's skip thresholds are the squared dequantizer step `>> 6`.
const NONRD_THRESHOLD_SHIFT: u32 = 6;

/// Forward DCT outputs are 8x orthonormal below 32x32 ...
const DCT_DC_SCALE: i64 = 8;

/// ... and the 32x32 DC is the residual sum / 8 (`vpx_fdct32x32_1`).
const DC_SUM_DIVISOR_32: i32 = 8;

/// Side of the cells of [`plane_quad_sads`] (the 4x4 quadrants of
/// `Dsp::sad_quads_8x8_row`) and the strip height of one kernel call.
const QUAD_SIDE: usize = 4;

const QUAD_STRIP: usize = 8;

/// Cells of the largest plane block (64x64 luma).
pub(super) const QUAD_SADS: usize = (64 / QUAD_SIDE) * (64 / QUAD_SIDE);

/// The 4x4 SADs of the `n`x`n` plane block at (`x`, `y`) of `source`
/// against `recon` (the block's prediction), raster order, into `out`.
fn plane_quad_sads(
    dsp: &nc_dsp::Dsp,
    (source, recon): (&Picture, &Picture),
    plane: PlaneIndex,
    (x, y, n): (usize, usize, usize),
    out: &mut [u16],
) {
    let columns = n / QUAD_SIDE;
    let blocks = n / QUAD_STRIP;
    let mut strip = [[0u16; 4]; 64 / QUAD_STRIP];
    for row in (0..n).step_by(QUAD_STRIP) {
        let (xi, yi) = (x as isize, (y + row) as isize);
        let src = source.plane(plane).region(xi, yi, n, QUAD_STRIP);
        let rec = recon.plane(plane).region(xi, yi, n, QUAD_STRIP);
        let (src, rec) = (
            src.expect("block inside the source"),
            rec.expect("block inside the picture"),
        );
        dsp.sad_quads_8x8_row(&src, &rec, &mut strip[..blocks]);
        let top = (row / QUAD_SIDE) * columns;
        for (i, [tl, tr, bl, br]) in strip[..blocks].iter().copied().enumerate() {
            out[top + 2 * i] = tl;
            out[top + 2 * i + 1] = tr;
            out[top + columns + 2 * i] = bl;
            out[top + columns + 2 * i + 1] = br;
        }
    }
}

/// Where [`plane_quad_sads`] measured a plane block: its origin and the
/// width of its rows of cells.
#[derive(Debug, Clone, Copy)]
pub(super) struct QuadSads {
    x: usize,
    y: usize,
    columns: usize,
}

impl QuadSads {
    /// The SAD of the `side`x`side` transform block `tx_block`.
    pub(super) fn tx_sad(self, quads: &[u16], tx_block: &TxBlock, side: usize) -> u32 {
        let (cx, cy) = (
            (tx_block.x - self.x) / QUAD_SIDE,
            (tx_block.y - self.y) / QUAD_SIDE,
        );
        let cells = side / QUAD_SIDE;
        (cy..cy + cells)
            .map(|row| {
                let start = row * self.columns + cx;
                quads[start..start + cells]
                    .iter()
                    .map(|&sad| u32::from(sad))
                    .sum::<u32>()
            })
            .sum()
    }
}

/// The planes of a block that code no residual.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ResidualDrop {
    None,
    Luma,
    All,
}

impl ResidualDrop {
    pub(super) fn includes(self, plane: PlaneIndex) -> bool {
        self == Self::All || (self == Self::Luma && plane == PlaneIndex::Y)
    }
}

/// Denominator of `vp9.pre_tx_skip_energy` (AV1's units: percent).
const ENERGY_SCALE: f32 = 100.0;

/// The planes a transform-size trial codes afresh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TrialPlanes {
    All,
    /// Luma only: chroma keeps the last trial's coding.
    LumaOnly,
}

impl TrialPlanes {
    pub(super) fn includes(self, plane: PlaneIndex) -> bool {
        self == Self::All || plane == PlaneIndex::Y
    }
}
