//! The key-frame planning cost of an intra leaf
//! ([`nc_encoder::CodecBackend::intra_leaf_cost`], `hevc.intra_leaf_cost`):
//! what lets the engine's key-frame planner (`planner.intra_plan` 2) choose
//! HEVC key-frame CU sizes from transform cost instead of coding one fixed
//! size, so detail gets 8x8 CUs (where `PART_NxN` can then apply) and flat
//! areas 64x64 ones.
//!
//! Each plane of each transform block of the leaf is predicted by DC from
//! the *source* neighbours (the reconstruction does not exist yet; at key
//! quality the two are close), then transformed, quantised as
//! `code_residual` would, priced by the CABAC estimate and reconstructed
//! for the remaining distortion. The mode syntax is priced as the cheapest
//! candidate-list code. This is the HEVC form of the AV1 backend's leaf
//! cost (SVT-AV1's I-frame "light PD0 with a transform").

use nc_common::{Picture, PlaneIndex, PlaneView};
use nc_dsp::BlockSize;
use nc_encoder::Block;

use super::{HevcBackend, Scratch, plane_rect, transform_units};
use crate::headers::LOG2_MIN_CB;
use crate::predict::{self, ModeCode};
use crate::scan::ScanKind;

/// Sample value of a prediction with no available neighbour (8-bit
/// `1 << (BitDepth − 1)`, §8.4.4.2.2).
const MID_SAMPLE: u32 = 128;

impl HevcBackend {
    /// [`nc_encoder::CodecBackend::intra_leaf_cost`] of `block`.
    pub(super) fn key_leaf_cost(&self, source: &Picture, block: &Block) -> f32 {
        let part_bits = if block.log2_size == LOG2_MIN_CB as u8 {
            self.bin_bits(self.contexts.part_mode, true)
        } else {
            0.0
        };
        let mut bits = part_bits
            + self.intra_mode_bits(ModeCode::Mpm(0))
            + self.bin_bits(self.contexts.intra_chroma_pred_mode, false);
        let mut distortion = 0u64;
        for &(x, y, log2) in transform_units(block, self.info.max_transform_log2).as_slice() {
            for plane in PlaneIndex::ALL {
                let (d, b) = self.dc_block_cost(source, plane, plane_rect(plane, x, y, log2));
                distortion += d;
                bits += b;
            }
        }
        distortion as f32 + self.rd_lambda() * bits
    }

    /// Distortion and bits of one block of `plane` (`(x, y, n)` in plane
    /// samples) coded with a DC prediction from the source neighbours.
    fn dc_block_cost(
        &self,
        source: &Picture,
        plane: PlaneIndex,
        (x, y, n): (usize, usize, usize),
    ) -> (u64, f32) {
        let luma = plane == PlaneIndex::Y;
        let log2 = n.trailing_zeros() as u8;
        let src_plane = source.plane(plane).view();
        let src = src_plane
            .sub_view(x, y, n, n)
            .expect("block inside the picture");
        let dc = source_dc(&src_plane, x, y, n);
        let flat = [dc; crate::transform::MAX_COEFFS];
        let pred = PlaneView::new(&flat, n, n, n).expect("flat prediction");
        let size = BlockSize::new(n, n).expect("transform sizes 4..32");
        let quantizer = &self.frame_quantization.planes[usize::from(!luma)].transforms[1]
            [usize::from(log2 - 2)]
        .quantizer;
        let transform = crate::transform::kind(log2, luma).expect("transform sizes 4..32");
        let mut scratch = self.scratch.borrow_mut();
        let Scratch {
            residual,
            levels,
            coeffs,
            scaled,
            decoded,
        } = &mut *scratch;
        let area = n * n;
        self.dsp
            .residual_sad(size, &src, &pred, &mut residual[..], n);
        self.dsp
            .hevc_forward(transform, &residual[..area], n, &mut coeffs[..area]);
        let nonzero = self
            .dsp
            .hevc_quantize_from(&coeffs[..area], quantizer, &mut levels[..area]);
        let cbf_ctx = if luma {
            self.contexts.cbf_luma[1]
        } else {
            self.contexts.cbf_chroma[0]
        };
        let mut bits = self.bin_bits(cbf_ctx, nonzero > 0);
        if nonzero == 0 {
            let sse = residual[..area]
                .iter()
                .map(|&r| u64::from(r.unsigned_abs()).pow(2))
                .sum();
            return (sse, bits);
        }
        let scan = ScanKind::for_intra(predict::DC, log2, luma);
        bits += self.levels_bits(&levels[..area], log2, scan, luma);
        self.dsp
            .hevc_dequantize(&levels[..area], quantizer, &mut scaled[..area]);
        self.dsp
            .hevc_inverse(transform, &scaled[..area], &mut decoded[..area]);
        let sse = residual[..area]
            .iter()
            .zip(&decoded[..area])
            .map(|(&r, &d)| {
                let e = i64::from(r) - i64::from(d);
                (e * e) as u64
            })
            .sum();
        (sse, bits)
    }
}

/// The DC value (§8.4.4.2.5) of the `n`-square block at `(x, y)` predicted
/// from its source neighbours: the mean of the row above and the column to
/// the left, either side alone where the other is outside the picture, or
/// mid-grey at the picture's corner.
fn source_dc(plane: &PlaneView<'_>, x: usize, y: usize, side: usize) -> u8 {
    let above = (y > 0).then(|| {
        plane.row(y - 1)[x..x + side]
            .iter()
            .map(|&s| u32::from(s))
            .sum::<u32>()
    });
    let left = (x > 0).then(|| {
        (0..side)
            .map(|row| u32::from(plane.row(y + row)[x - 1]))
            .sum::<u32>()
    });
    let count = side as u32;
    let dc = match (above, left) {
        (Some(above), Some(left)) => (above + left + count) / (2 * count),
        (Some(sum), None) | (None, Some(sum)) => (sum + count / 2) / count,
        (None, None) => MID_SAMPLE,
    };
    dc as u8
}
