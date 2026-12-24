//! The block coder's side of the engine's skip test (`nc_encoder`,
//! `encoder/static_skip.rs`): the prediction of a skip candidate that is
//! not a whole-sample copy, arming, and the coding of an armed block.
//!
//! An armed block's reconstruction is already in the picture when it is
//! coded: the engine's copy of the reference at a whole-sample vector (a
//! repeat frame's blocks too, `hold.rs` "Repeat frames"), or the
//! candidate's prediction made here ([`BlockCoder::predict_skip_planes`]).
//! Its coding therefore predicts and measures nothing: it writes the
//! block's syntax and records the state later blocks read
//! ([`BlockCoder::code_armed_skip`]). Both sides derive the block's
//! signalling from the same function ([`BlockCoder::skip_signalling`]), so
//! the syntax names exactly the vector and filter that were predicted.

use super::inter_prediction::whole_sample_filter;
use super::pixels::{plane_origin, store};
use super::{BlockCoder, FlexMvSearch, InterBlock, PRIMARY_RANK, Signal, choose_signalling};
use crate::interp_filter::{self, FrameFilter};
use crate::motion::MvPrecision;
use crate::mv_refs::InterMode;
use crate::prediction::InterpFilter;
use nc_common::decode::Result;
use nc_common::{Picture, PlaneIndex};

impl BlockCoder {
    /// The single-reference signalling of the block of side `size` at
    /// `(x, y)` coded as a skip at `mv` (row, column; eighth-pel luma), or
    /// `None` where no syntax expresses the vector ([`choose_signalling`]).
    ///
    /// Its filter is one that needs no search: the frame's, the uncoded
    /// one, and where the block codes a switchable filter the cheapest
    /// symbol at a vector that is whole-sample in every plane or else the
    /// regular filter ([`whole_sample_filter`]). The filter search
    /// (`choose_filter`) weighs each filter's luma error against the
    /// source, which the skip test does not hand over with its candidate;
    /// AV1 codes its armed skips with the regular filter for the same
    /// reason.
    fn skip_signalling(
        &self,
        (x, y): (usize, usize),
        size: usize,
        mv: (i32, i32),
    ) -> Result<Option<InterBlock>> {
        let candidates = self.candidates(x, y, size)?;
        let Some((mode, index)) = choose_signalling(candidates, mv) else {
            return Ok(None);
        };
        let filter_context = self.filter_context_of((x, y), size, mode);
        let filter = match (self.options.filter, filter_context) {
            (FrameFilter::Fixed(filter), _) => filter,
            (FrameFilter::Switchable, None) => interp_filter::UNCODED,
            (FrameFilter::Switchable, Some(context)) => {
                let bits = self.filter_symbols.bits(&self.writer, context);
                whole_sample_filter(mv, &bits).unwrap_or(InterpFilter::Regular)
            }
        };
        Ok(Some(InterBlock {
            x,
            y,
            size,
            filter,
            reference: self.reference,
            signal: Signal::Single {
                mv,
                mode,
                index,
                candidates,
                filter_context,
                precision: MvPrecision::Quarter,
            },
        }))
    }

    /// Predict `planes` of the block of side `size` at `(x, y)` at the
    /// skip candidate `mv` from `reference` into `recon`: what coding the
    /// block armed at `mv` reconstructs (`CodecBackend::predict_at`).
    /// `false` where the block is not predicted here: under the syntax
    /// stress test, which draws its own filters; where no syntax expresses
    /// the vector; or while the engine has selected another reference than
    /// the primary one its skip test reads.
    /// # Errors
    /// Propagates candidate and prediction errors (a vector out of range).
    pub fn predict_skip_planes(
        &mut self,
        (x, y): (usize, usize),
        size: usize,
        mv: (i32, i32),
        reference: &Picture,
        planes: &[PlaneIndex],
        recon: &mut Picture,
    ) -> Result<bool> {
        if self.random.is_some() || self.reference != PRIMARY_RANK {
            return Ok(false);
        }
        let Some(block) = self.skip_signalling((x, y), size, mv)? else {
            return Ok(false);
        };
        self.predict(reference, block.filter, (x, y), size, mv, planes)?;
        for &index in planes {
            let plane = index as usize;
            store(
                &self.quantizer.dsp,
                recon,
                index,
                plane_origin(plane, (x, y)),
                size >> usize::from(plane != 0),
                &self.prediction[plane],
            );
        }
        Ok(true)
    }

    /// Arm the block of side `size` at `(x, y)` as a skip at `mv`: its
    /// [`Self::encode_inter`] at that vector, which must come next, codes
    /// it without a residual from the reconstruction already written
    /// (`CodecBackend::arm_skip`). `false`, and nothing armed, where the
    /// block cannot be coded so: no syntax expresses the vector, or the
    /// engine has selected another reference than the primary one.
    /// # Errors
    /// Propagates candidate errors.
    pub fn arm_skip(
        &mut self,
        (x, y): (usize, usize),
        size: usize,
        mv: (i32, i32),
    ) -> Result<bool> {
        let codable =
            self.reference == PRIMARY_RANK && self.skip_signalling((x, y), size, mv)?.is_some();
        self.armed_skip = codable.then_some(((x, y), mv));
        Ok(codable)
    }

    /// Code the block of side `size` at `(x, y)` as a skipped copy of the primary
    /// reference at the zero vector, without writing its samples anywhere: for a
    /// picture nothing predicts from and whose samples the encoder has.
    /// # Errors
    /// Propagates candidate and syntax errors.
    pub fn code_copy(&mut self, (x, y): (usize, usize), size: usize) -> Result<()> {
        self.state.check_order(x, y)?;
        self.leaf_choices.begin_block();
        self.code_armed_skip((x, y), size, (0, 0))
    }

    /// Code the armed block of side `size` at `(x, y)` as a skip at `mv`:
    /// its syntax and its state, nothing else.
    ///
    /// Speed (exact against predicting the block again): the prediction of
    /// every plane, its error against the source and the skip-mode ranking
    /// are not run for a block whose reconstruction is already written.
    /// Skip mode is still taken where it codes the same samples in fewer
    /// bits ([`Self::copy_skip_mode`]).
    pub(super) fn code_armed_skip(
        &mut self,
        (x, y): (usize, usize),
        size: usize,
        mv: (i32, i32),
    ) -> Result<()> {
        let single = self
            .skip_signalling((x, y), size, mv)?
            .expect("a block is armed only at a vector its syntax expresses");
        // The caches of a prediction this block no longer makes.
        self.cached_luma = None;
        self.planned_luma = None;
        if let Signal::Single {
            filter_context: Some(_),
            ..
        } = single.signal
        {
            self.leaf_choices.coded_filter(single.filter);
        }
        // A NEWMV skip at a whole-sample vector (the engine's copies) may
        // code it at whole samples: the same samples in fewer bits.
        let single = match (self.options.flex_mv, single.signal) {
            (
                Some(FlexMvSearch {
                    whole_sample: true, ..
                }),
                Signal::Single {
                    mode: InterMode::New,
                    ..
                },
            ) if self.random.is_none() && MvPrecision::Integer.holds(mv) => {
                self.cheaper_whole_sample(single)
            }
            _ => single,
        };
        let block = self.copy_skip_mode(&single, mv)?.unwrap_or(single);
        self.record_inter(&block, None)
    }
}
