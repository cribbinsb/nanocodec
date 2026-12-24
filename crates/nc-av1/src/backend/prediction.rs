//! Inter and intra prediction of a block's planes: single, compound and warped
//! predictions, and the cached luma prediction statistics the search reuses.

use super::residual::PlaneResidual;
use super::{Av1Backend, to_av1_mv};
use crate::cfl::ChromaFromLuma;
use crate::inter;
use crate::intra::LumaIntra;
use crate::modeinfo::Av1Mv;
use crate::predict::dc_value;
use crate::warp_samples::WarpModel;
use nc_common::{Picture, PlaneIndex, PlaneView};
use nc_dsp::BlockSize;
use nc_dsp::mc::av1::filter::Av1Filter;
use nc_encoder::{Block, Mv};

/// How one plane of a block is predicted.
pub(super) enum Prediction<'a> {
    /// Luma intra; chroma intra is DC in our subset (or `CfL`, below).
    Intra(LumaIntra),
    ChromaFromLuma(&'a ChromaFromLuma),
    Inter {
        reference: &'a Picture,
        mv: Av1Mv,
        /// The block's interpolation filter (both directions).
        filter: Av1Filter,
    },
    /// Behind a reference so the enum stays as small as the
    /// single-reference variants every other block uses.
    Compound(&'a CompoundPrediction<'a>),
    /// Locally warped (`backend/local_warp.rs`), behind a reference too.
    Warped(&'a WarpedPrediction<'a>),
}

/// A locally warped single-reference block (`WARPED_CAUSAL`, AV1
/// §7.11.3.5): its reference, vector and the model fitted to its
/// neighbours.
pub(super) struct WarpedPrediction<'a> {
    pub(super) reference: &'a Picture,
    pub(super) mv: Av1Mv,
    pub(super) model: WarpModel,
}

/// The two references and vectors of a compound block (`LAST_FRAME`,
/// `LAST2_FRAME`; AV1 §7.11.3.15).
pub(super) struct CompoundPrediction<'a> {
    pub(super) primary: &'a Picture,
    pub(super) secondary: &'a Picture,
    pub(super) mvs: [Av1Mv; 2],
}

/// The prediction a block is coded with ([`Av1Backend::code_block`]).
#[derive(Clone, Copy)]
pub(super) enum CodedPrediction<'a> {
    Intra(LumaIntra),
    /// One reference (`LAST_FRAME` or `LAST2_FRAME`, [`Av1Backend::active_ref`]).
    Single {
        reference: &'a Picture,
        mv: Av1Mv,
        /// The block's interpolation filter (both directions).
        filter: Av1Filter,
    },
    Compound(&'a CompoundPrediction<'a>),
    /// One reference, locally warped.
    Warped(&'a WarpedPrediction<'a>),
}

impl<'a> CodedPrediction<'a> {
    /// The prediction every plane of the block uses (chroma may take `CfL`
    /// instead).
    pub(super) fn prediction(&self) -> Prediction<'a> {
        match *self {
            Self::Intra(intra_mode) => Prediction::Intra(intra_mode),
            Self::Single {
                reference,
                mv,
                filter,
            } => Prediction::Inter {
                reference,
                mv,
                filter,
            },
            Self::Compound(compound) => Prediction::Compound(compound),
            Self::Warped(warped) => Prediction::Warped(warped),
        }
    }
}

/// One improving exact candidate, valid only in the current frame/reference.
#[derive(Debug, Clone, Copy)]
pub(super) struct CachedLuma {
    pub(super) block: Block,
    pub(super) mv: Av1Mv,
    pub(super) filter: nc_dsp::Filter,
    pub(super) secondary_ref: bool,
    pub(super) stats: nc_dsp::Variance,
}

impl Av1Backend {
    pub(super) fn known_luma_stats(
        &self,
        block: &Block,
        prediction: &Prediction<'_>,
    ) -> Option<nc_dsp::Variance> {
        // The engine planned with the regular filter.
        if let Prediction::Inter {
            mv,
            filter: Av1Filter::Regular,
            ..
        } = prediction
            && let Some((cached, vector, stats)) = self.scratch.planned_luma
            && *block == cached
            && *mv == vector
            && !self.is_secondary()
            && self.held_reference().is_none()
        {
            return Some(stats);
        }
        self.cached_luma_stats(block, prediction)
    }

    /// Statistics for the exact cached prediction, if its key matches.
    #[allow(clippy::inline_always)]
    #[inline(always)]
    pub(super) fn cached_luma_stats(
        &self,
        block: &Block,
        prediction: &Prediction<'_>,
    ) -> Option<nc_dsp::Variance> {
        let Prediction::Inter { mv, filter, .. } = prediction else {
            return None;
        };
        // The engine ranked candidates on its proxy of a held reference.
        if self.held_reference().is_some() {
            return None;
        }
        let secondary_ref = self.is_secondary();
        self.scratch
            .cached_luma
            .filter(|cached| {
                cached.block == *block
                    && cached.mv == *mv
                    && cached.filter == inter::kernel(*filter)
                    && cached.secondary_ref == secondary_ref
            })
            .map(|cached| cached.stats)
    }

    /// Write the prediction, reusing exact luma pixels when available.
    pub(super) fn predict_plane(
        &self,
        block: &Block,
        plane: PlaneIndex,
        prediction: &Prediction<'_>,
        recon: &mut Picture,
    ) {
        if let Prediction::Compound(compound) = prediction {
            let shift = usize::from(plane != PlaneIndex::Y);
            let (x, y) = (block.x >> shift, block.y >> shift);
            let n = 1usize << (block.log2_size() - shift as u8);
            if plane == PlaneIndex::Y && self.scratch.cached_pair == Some((*block, compound.mvs)) {
                self.place_cached_luma(plane, (x, y, n), recon);
                return;
            }
            self.predict_compound_plane(plane, (x, y, n, shift), compound, recon);
            return;
        }
        self.predict_single_plane(block, plane, prediction, recon);
    }

    /// Keep the ranking's exact luma of `block` at `mv` for its coding
    /// (`CodecBackend::cache_exact_luma`).
    pub(super) fn keep_exact_luma(
        &mut self,
        block: &Block,
        mv: Mv,
        filter: nc_dsp::Filter,
        (prediction, stats): (&[u8], nc_dsp::Variance),
    ) {
        let area = block.size() * block.size();
        let secondary_ref = self.is_secondary();
        self.scratch.luma_prediction[..area].copy_from_slice(prediction);
        self.scratch.cached_pair = None;
        self.scratch.cached_luma = Some(CachedLuma {
            block: *block,
            mv: to_av1_mv(mv),
            filter,
            secondary_ref,
            stats,
        });
    }

    /// Keep the ranking's averaged luma of `block` at the vectors `pair` into
    /// its two references (`CodecBackend::cache_pair_luma`), unless the engine
    /// ranked it on a proxy of a held reference.
    pub(super) fn keep_pair_luma(&mut self, block: &Block, pair: (Mv, Mv), prediction: &[u8]) {
        if self.reference_held || self.spatial.is_some() {
            return;
        }
        self.scratch.luma_prediction[..prediction.len()].copy_from_slice(prediction);
        self.scratch.cached_luma = None;
        self.scratch.cached_pair = Some((*block, [to_av1_mv(pair.0), to_av1_mv(pair.1)]));
    }

    /// Copy the ranking's exact prediction of the `n`x`n` luma block at
    /// (`x`, `y`) into `recon`.
    #[inline]
    fn place_cached_luma(
        &self,
        plane: PlaneIndex,
        (x, y, n): (usize, usize, usize),
        recon: &mut Picture,
    ) {
        let cached = PlaneView::new(&self.scratch.luma_prediction[..n * n], n, n, n)
            .expect("cached prediction is tightly packed");
        let mut dst = recon
            .plane_mut(plane)
            .region_mut(x as isize, y as isize, n, n)
            .expect("block inside reconstruction");
        self.dsp.copy_plane(&cached, &mut dst);
    }

    /// [`Self::predict_plane`] for every prediction but compound.
    #[allow(clippy::inline_always)]
    #[inline(always)]
    fn predict_single_plane(
        &self,
        block: &Block,
        plane: PlaneIndex,
        prediction: &Prediction<'_>,
        recon: &mut Picture,
    ) {
        let shift = usize::from(plane != PlaneIndex::Y);
        let (x, y) = (block.x >> shift, block.y >> shift);
        // The side of a square block (rectangles are intra: the any-shape
        // path below).
        let n = block.width() >> shift;
        if plane == PlaneIndex::Y && self.cached_luma_stats(block, prediction).is_some() {
            self.place_cached_luma(plane, (x, y, n), recon);
            return;
        }
        match prediction {
            Prediction::Intra(luma) => {
                let luma = if plane == PlaneIndex::Y {
                    *luma
                } else {
                    self.scratch.uv_mode
                };
                if block.log2_width != block.log2_height {
                    // Rectangles take the any-shape path (`intra.rs`).
                    let size = (block.width() >> shift, block.height() >> shift);
                    let edges =
                        LumaIntra::subsampled_block_edges(recon.plane(plane), (x, y), size, shift);
                    let mut dst = recon
                        .plane_mut(plane)
                        .region_mut(x as isize, y as isize, size.0, size.1)
                        .expect("blocks lie inside the picture");
                    luma.predict_block(&self.dsp, &edges, &mut dst);
                } else if luma == LumaIntra::DC {
                    let value = dc_value(recon.plane(plane), x, y, n, y > 0, x > 0);
                    recon
                        .plane_mut(plane)
                        .region_mut(x as isize, y as isize, n, n)
                        .expect("blocks lie inside the picture")
                        .fill(value);
                } else {
                    let edges = luma.subsampled_edges(recon.plane(plane), (x, y), n, shift);
                    let mut dst = recon
                        .plane_mut(plane)
                        .region_mut(x as isize, y as isize, n, n)
                        .expect("blocks lie inside the picture");
                    luma.predict(&self.dsp, &edges, &mut dst);
                }
            }
            Prediction::ChromaFromLuma(cfl) => {
                assert_ne!(plane, PlaneIndex::Y);
                let (width, height) = (block.width() >> shift, block.height() >> shift);
                let mut dst = recon
                    .plane_mut(plane)
                    .region_mut(x as isize, y as isize, width, height)
                    .expect("block inside reconstruction");
                cfl.predict(plane as usize - 1, &mut dst);
            }
            Prediction::Inter {
                reference,
                mv,
                filter,
            } => {
                let mut dst = recon
                    .plane_mut(plane)
                    .region_mut(x as isize, y as isize, n, n)
                    .expect("blocks lie inside the picture");
                if let Some(held) = self.held_reference() {
                    let (reference, reference_size) = held.plane(plane);
                    inter::predict_scaled(
                        &self.dsp,
                        reference,
                        reference_size,
                        held.scale_sizes((self.grids.width, self.grids.height)),
                        (x, y),
                        n,
                        *mv,
                        shift == 1,
                        *filter,
                        &mut dst,
                    );
                    return;
                }
                inter::predict(
                    &self.dsp,
                    reference.plane(plane),
                    x,
                    y,
                    n,
                    *mv,
                    shift == 1,
                    *filter,
                    &mut dst,
                );
            }
            Prediction::Warped(warped) => self.predict_warped_plane(block, plane, warped, recon),
            Prediction::Compound(_) => unreachable!("dispatched by predict_plane"),
        }
    }

    /// Compound prediction of one plane of a block. Kept out of line, away
    /// from the single-reference path.
    #[inline(never)]
    fn predict_compound_plane(
        &self,
        plane: PlaneIndex,
        (x, y, n, shift): (usize, usize, usize, usize),
        compound: &CompoundPrediction<'_>,
        recon: &mut Picture,
    ) {
        let CompoundPrediction {
            primary,
            secondary,
            mvs,
        } = *compound;
        let mut predictions = self.scratch.compound.borrow_mut();
        let [comp0, comp1] = &mut *predictions;
        let area = n * n;
        let primary_slot = self.references.reference.slot;
        let secondary_slot = self
            .references
            .secondary
            .expect("compound prediction requires a secondary reference")
            .slot;
        for (ref_pic, slot, mv, buf) in [
            (primary, primary_slot, mvs[0], &mut comp0[..area]),
            (secondary, secondary_slot, mvs[1], &mut comp1[..area]),
        ] {
            if let Some(held) = self.held_reference_for_slot(slot) {
                let (plane_ref, ref_size) = held.plane(plane);
                inter::predict_scaled_compound(
                    &self.dsp,
                    plane_ref,
                    ref_size,
                    held.scale_sizes((self.grids.width, self.grids.height)),
                    (x, y),
                    n,
                    mv,
                    shift == 1,
                    buf,
                );
            } else {
                inter::predict_compound(
                    &self.dsp,
                    ref_pic.plane(plane),
                    x,
                    y,
                    n,
                    mv,
                    shift == 1,
                    buf,
                );
            }
        }
        let mut dst = recon
            .plane_mut(plane)
            .region_mut(x as isize, y as isize, n, n)
            .expect("blocks lie inside the picture");
        let size = BlockSize::new(n, n).expect("square AV1 block size");
        self.dsp
            .average_compound(size, (&comp0[..area], &comp1[..area]), n, &mut dst);
    }

    pub(super) fn predict_without_residual(
        &self,
        block: &Block,
        plane: PlaneIndex,
        prediction: &Prediction<'_>,
        recon: &mut Picture,
    ) -> PlaneResidual {
        self.predict_plane(block, plane, prediction, recon);
        PlaneResidual::uncoded_plane(block, plane)
    }
}
