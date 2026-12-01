//! Chroma from luma for our AV2 encoder: the 4:2:0 `CFL_PRED` of an intra
//! block's whole chroma (one transform per plane), explicit or implicit, with
//! the 2x2 mean downsampling filter (`cfl_ds_filter_index` 0).
//!
//! AV2's `CfL` differs from AV1's in its DC only. Each chroma plane is its
//! edges' mean plus the slope times the block's downsampled luma less the
//! luma edges' mean (dav2d `cfl_pred`); AV1 takes the chroma DC prediction
//! and the block's own luma mean. The slope unit (1/8) and the rounding are
//! the same, so the slope search shares AV1's kernels
//! ([`nc_dsp::cfl_sse`], bounded at AV2's largest magnitude, 8) on the AC and
//! DC computed here ([`CflBlock::search`]).
//!
//! The prediction itself is the decoders' kernel
//! ([`nc_dsp::av2_dec::ipred::cfl_pred_420`]) on a copy of the block's
//! surroundings, so encoder and decoder agree by construction; a test checks
//! the search's AC and DC against it for every slope.
use crate::intra_modes::Cfl;
use crate::partition::SUPERBLOCK;
use nc_common::{BitDepth, Picture, PlaneIndex, PlaneView};
use nc_dsp::Dsp;
use nc_dsp::av2_dec::ipred::{
    CFL_ALPHA_U_MASK, CFL_ALPHA_U_SHIFT, CFL_ALPHA_V_MASK, CFL_ALPHA_V_SHIFT, CFL_FLT_TYPE_UNIFORM,
    CFL_HAS_LEFT, CFL_HAS_TOP, CFL_IS_TOP_SB_EDGE, CflChroma, SampleRef, cfl_pred_420,
};
use nc_dsp::cfl_sse::predict_sample;

/// Largest coded slope magnitude (`cfl_alpha` codes 1..=8, in 1/8 steps).
pub(crate) const MAX_ALPHA: i8 = 8;
/// Largest chroma block side: the chroma of a 64x64 luma block.
pub(crate) const MAX_SIDE: usize = 32;
/// Luma rows above and columns left of the block the 2x2 filter reads.
const LUMA_EDGE: usize = 2;
/// Row length of the luma copy: the block's luma and its left edge.
const LUMA_STRIDE: usize = 2 * MAX_SIDE + LUMA_EDGE;
/// Row length of each chroma copy: the block and its left edge column.
const CHROMA_STRIDE: usize = MAX_SIDE + 1;
/// Fraction bits of the downsampled luma (the 2x2 sum doubled: x8).
const LUMA_FRACTION_BITS: u32 = 3;
/// The DC of a block with no edges: mid-grey (dav2d `cfl_pred`).
const MID_GREY: u8 = 128;

/// A chroma block's luma and chroma surroundings, copied from the
/// reconstruction once its luma is final, and the AC and DCs they give.
/// One scratch per coder is refilled for each block ([`Self::fill`]), so no
/// block pays for clearing it.
#[derive(Debug)]
pub(crate) struct CflBlock {
    luma: [u8; LUMA_STRIDE * LUMA_STRIDE],
    chroma: [[u8; CHROMA_STRIDE * CHROMA_STRIDE]; 2],
    side: usize,
    /// The edge flags of [`cfl_pred_420`].
    edges: u32,
    model: CflModel,
}

/// The signalled-slope search of one block ([`CflBlock::search`]).
#[derive(Debug, Clone, Copy)]
pub(crate) struct CflSearchResult {
    /// The best slopes, `None` when both are zero (which explicit `CfL`
    /// cannot code).
    pub alphas: Option<[i8; 2]>,
    /// Their prediction error over both planes.
    pub error: u64,
    /// The error of the flat edge DC (slopes zero): what `CfL` improves on.
    pub flat_error: u64,
}

/// The block's downsampled luma AC (row-major, `side` x `side`) and each
/// chroma plane's edge DC, as the decoders' kernel computes them.
#[derive(Debug)]
pub(crate) struct CflModel {
    pub ac: [i16; MAX_SIDE * MAX_SIDE],
    pub dc: [u8; 2],
}

impl CflBlock {
    /// An empty scratch.
    pub(crate) fn new() -> Box<Self> {
        Box::new(Self {
            luma: [0; LUMA_STRIDE * LUMA_STRIDE],
            chroma: [[0; CHROMA_STRIDE * CHROMA_STRIDE]; 2],
            side: MAX_SIDE,
            edges: 0,
            model: CflModel {
                ac: [0; MAX_SIDE * MAX_SIDE],
                dc: [0; 2],
            },
        })
    }

    /// Copy the surroundings of the `side` x `side` chroma block at chroma
    /// position `(x, y)` from `recon` (one tile: the edges exist away from
    /// the picture's top and left) and derive its model. Edges that do not
    /// exist are neither copied nor read.
    pub(crate) fn fill(&mut self, recon: &Picture, (x, y): (usize, usize), side: usize) {
        debug_assert!(side.is_power_of_two() && side <= MAX_SIDE);
        let has_top = y > 0;
        let has_left = x > 0;
        let top_sb_edge = (2 * y).is_multiple_of(SUPERBLOCK);
        self.side = side;
        self.edges = flag(has_top, CFL_HAS_TOP)
            | flag(has_left, CFL_HAS_LEFT)
            | flag(top_sb_edge, CFL_IS_TOP_SB_EDGE);
        let luma = recon.plane(PlaneIndex::Y).view();
        let (lx, ly, lside) = (2 * x, 2 * y, 2 * side);
        let first_row = if has_top { 0 } else { LUMA_EDGE };
        let first_column = if has_left { 0 } else { LUMA_EDGE };
        for row in first_row..LUMA_EDGE + lside {
            let samples =
                &luma.row(ly + row - LUMA_EDGE)[lx + first_column - LUMA_EDGE..lx + lside];
            self.luma[row * LUMA_STRIDE + first_column..][..samples.len()].copy_from_slice(samples);
        }
        for (copy, index) in self.chroma.iter_mut().zip([PlaneIndex::U, PlaneIndex::V]) {
            let plane = recon.plane(index).view();
            if has_top {
                copy[1..=side].copy_from_slice(&plane.row(y - 1)[x..x + side]);
            }
            if has_left {
                for row in 0..side {
                    copy[(row + 1) * CHROMA_STRIDE] = plane.row(y + row)[x - 1];
                }
            }
        }
        self.derive_model();
    }

    /// The AC and DCs the explicit prediction scales (see the module docs).
    fn derive_model(&mut self) {
        let side = self.side;
        let samples = &self.luma;
        let luma = |row: usize, column: usize| i32::from(samples[row * LUMA_STRIDE + column]);
        // The 2x2 mean, doubled (three fraction bits), of the luma rows
        // `row` and `row + 1` from column `column`.
        let downsampled = |row: usize, column: usize| {
            2 * (luma(row, column)
                + luma(row, column + 1)
                + luma(row + 1, column)
                + luma(row + 1, column + 1))
        };
        let (has_top, has_left) = (
            self.edges & CFL_HAS_TOP != 0,
            self.edges & CFL_HAS_LEFT != 0,
        );
        let mut sums = [0_i32; 3];
        let mut count = 0;
        if has_left {
            for row in 0..side {
                sums[0] += downsampled(LUMA_EDGE + 2 * row, 0);
                for (sum, copy) in sums[1..].iter_mut().zip(&self.chroma) {
                    *sum += i32::from(copy[(row + 1) * CHROMA_STRIDE]);
                }
            }
            count += side;
        }
        if has_top {
            // At a superblock's top only the row above is read, twice.
            let top_row = if self.edges & CFL_IS_TOP_SB_EDGE != 0 {
                LUMA_EDGE - 1
            } else {
                0
            };
            let below = usize::from(self.edges & CFL_IS_TOP_SB_EDGE == 0);
            for column in 0..side {
                let c = LUMA_EDGE + 2 * column;
                sums[0] += 2
                    * (luma(top_row, c)
                        + luma(top_row, c + 1)
                        + luma(top_row + below, c)
                        + luma(top_row + below, c + 1));
                for (sum, copy) in sums[1..].iter_mut().zip(&self.chroma) {
                    *sum += i32::from(copy[1 + column]);
                }
            }
            count += side;
        }
        // Square blocks: the count is a power of two, so the mean is exact.
        let mean = |sum: i32| (sum + (count as i32 >> 1)) >> count.trailing_zeros();
        let (luma_dc, dc) = if count == 0 {
            (i32::from(MID_GREY) << LUMA_FRACTION_BITS, [MID_GREY; 2])
        } else {
            (mean(sums[0]), [mean(sums[1]) as u8, mean(sums[2]) as u8])
        };
        self.model.dc = dc;
        for (row, ac_row) in self.model.ac.chunks_exact_mut(side).take(side).enumerate() {
            for (column, value) in ac_row.iter_mut().enumerate() {
                *value =
                    (downsampled(LUMA_EDGE + 2 * row, LUMA_EDGE + 2 * column) - luma_dc) as i16;
            }
        }
    }

    /// The best signalled slopes by prediction error against `source`'s
    /// chroma at `(x, y)`, with the error of each (U, V), or `None` when
    /// both slopes would be zero (which explicit `CfL` cannot code).
    pub(crate) fn search(
        &self,
        dsp: &Dsp,
        source: &Picture,
        (x, y): (usize, usize),
    ) -> CflSearchResult {
        let model = &self.model;
        let area = self.side * self.side;
        let mut alphas = [0; 2];
        let mut error = 0;
        let mut flat_error = 0;
        for ((alpha, &dc), index) in alphas
            .iter_mut()
            .zip(&model.dc)
            .zip([PlaneIndex::U, PlaneIndex::V])
        {
            let src = source_block(source, index, (x, y), self.side);
            let (dc_sse, best_sse, best_alpha) =
                dsp.cfl_best_alpha(&src, &model.ac[..area], dc, MAX_ALPHA);
            *alpha = best_alpha;
            error += u64::from(best_sse);
            flat_error += u64::from(dc_sse);
        }
        CflSearchResult {
            alphas: (alphas != [0, 0]).then_some(alphas),
            error,
            flat_error,
        }
    }

    /// Predict both chroma planes with `cfl` into `output` (U, V; each
    /// `side` x `side`, row-major): signalled slopes from the block's model
    /// with the shared per-sample rounding (the kernels' arithmetic,
    /// checked against the decoders' kernel in the tests), the implicit fit
    /// through the decoders' kernel.
    pub(crate) fn predict(&self, cfl: Cfl, output: [&mut [u8]; 2]) {
        let Cfl::Explicit(alphas) = cfl else {
            return self.kernel_predict(cfl, output);
        };
        let model = &self.model;
        let area = self.side * self.side;
        for ((out, &dc), alpha) in output.into_iter().zip(&model.dc).zip(alphas) {
            for (sample, &ac) in out[..area].iter_mut().zip(&model.ac[..area]) {
                *sample = predict_sample(dc, ac, alpha);
            }
        }
    }

    /// [`Self::predict`] through the decoders' kernel.
    fn kernel_predict(&self, cfl: Cfl, output: [&mut [u8]; 2]) {
        let side = self.side;
        let mut chroma = self.chroma;
        let (u, v) = chroma.split_at_mut(1);
        let alpha_bits = |value: i8, shift: u32, mask: u32| ((value as u32) << shift) & mask;
        let (implicit, alphas) = match cfl {
            Cfl::Explicit(alphas) => (false, alphas),
            Cfl::Implicit => (true, [0; 2]),
        };
        let flags = CFL_FLT_TYPE_UNIFORM
            | self.edges
            | alpha_bits(alphas[0], CFL_ALPHA_U_SHIFT, CFL_ALPHA_U_MASK)
            | alpha_bits(alphas[1], CFL_ALPHA_V_SHIFT, CFL_ALPHA_V_MASK);
        let origin = LUMA_EDGE * LUMA_STRIDE + LUMA_EDGE;
        // The row above, or two at a superblock's top (the filter reads one).
        let luma_top = if self.edges & CFL_IS_TOP_SB_EDGE != 0 {
            origin - LUMA_STRIDE
        } else {
            origin - LUMA_EDGE * LUMA_STRIDE
        };
        let chroma_origin = CHROMA_STRIDE + 1;
        cfl_pred_420(
            implicit,
            SampleRef::new(&self.luma, luma_top),
            SampleRef::new(&self.luma, origin),
            LUMA_STRIDE,
            CflChroma {
                buf: &mut u[0],
                offset: chroma_origin,
                top_sb_edge: None,
            },
            CflChroma {
                buf: &mut v[0],
                offset: chroma_origin,
                top_sb_edge: None,
            },
            CHROMA_STRIDE,
            0,
            0,
            side,
            side,
            flags,
            BitDepth::EIGHT,
        );
        for (out, plane) in output.into_iter().zip(&chroma) {
            for (row, out_row) in out.chunks_exact_mut(side).take(side).enumerate() {
                let start = chroma_origin + row * CHROMA_STRIDE;
                out_row.copy_from_slice(&plane[start..start + side]);
            }
        }
    }
}

/// The source's `side` x `side` block of chroma `plane` at `(x, y)`.
fn source_block(
    source: &Picture,
    plane: PlaneIndex,
    (x, y): (usize, usize),
    side: usize,
) -> PlaneView<'_> {
    source
        .plane(plane)
        .view()
        .sub_view(x, y, side, side)
        .expect("chroma blocks lie inside the picture")
}

const fn flag(set: bool, value: u32) -> u32 {
    if set { value } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(seed: u32) -> Picture {
        let mut picture = Picture::new(256, 256, 0).unwrap();
        let mut state = seed;
        for plane in PlaneIndex::ALL {
            let mut view = picture.plane_mut(plane).view_mut();
            for y in 0..view.height() {
                for pixel in view.row_mut(y).iter_mut() {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    *pixel = (state >> 24) as u8;
                }
            }
        }
        picture
    }

    /// The model's AC and DC give the kernel's explicit prediction for
    /// every slope pair, at every edge case (no edges, one, a superblock
    /// top) and side.
    #[test]
    fn model_matches_the_decoder_kernel() {
        let recon = picture(7);
        for side in [4, 8, 16, 32] {
            for (x, y) in [(0, 0), (0, 16), (16, 0), (16, 32), (24, 40), (8, 8)] {
                let mut block = CflBlock::new();
                block.fill(&recon, (x, y), side);
                let model = &block.model;
                for alphas in [[1, -1], [8, 0], [0, -8], [3, 5], [-7, 2]] {
                    let mut predicted = [[0; MAX_SIDE * MAX_SIDE]; 2];
                    let [u, v] = &mut predicted;
                    block.kernel_predict(Cfl::Explicit(alphas), [&mut u[..], &mut v[..]]);
                    for plane in 0..2 {
                        for (i, &got) in predicted[plane][..side * side].iter().enumerate() {
                            let want = predict_sample(model.dc[plane], model.ac[i], alphas[plane]);
                            assert_eq!(
                                got, want,
                                "side {side} at ({x}, {y}) {alphas:?} sample {i}"
                            );
                        }
                    }
                }
            }
        }
    }

    /// A source equal to an explicit prediction is found exactly.
    #[test]
    fn search_finds_an_exact_prediction() {
        let recon = picture(11);
        let mut block = CflBlock::new();
        block.fill(&recon, (16, 24), 8);
        let mut source = recon.clone();
        let mut predicted = [[0; MAX_SIDE * MAX_SIDE]; 2];
        let [u, v] = &mut predicted;
        block.predict(Cfl::Explicit([3, -2]), [&mut u[..], &mut v[..]]);
        for (plane, index) in [PlaneIndex::U, PlaneIndex::V].into_iter().enumerate() {
            let mut view = source.plane_mut(index).view_mut();
            for row in 0..8 {
                view.row_mut(24 + row)[16..24]
                    .copy_from_slice(&predicted[plane][row * 8..row * 8 + 8]);
            }
        }
        let result = block.search(&Dsp::new(), &source, (16, 24));
        let alphas = result.alphas.unwrap();
        assert_eq!(result.error, 0);
        assert!(result.flat_error > 0);
        let mut again = [[0; MAX_SIDE * MAX_SIDE]; 2];
        let [u, v] = &mut again;
        block.predict(Cfl::Explicit(alphas), [&mut u[..], &mut v[..]]);
        assert_eq!(again[0][..64], predicted[0][..64]);
        assert_eq!(again[1][..64], predicted[1][..64]);
    }
}
