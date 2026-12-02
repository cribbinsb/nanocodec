//! Intra macroblock decision: the SATD screen of the intra modes, the `Intra_4x4` /
//! `Intra_8x8` gates and their RD coding, and `Intra_16x16` RD cost.

use super::{
    H264Backend, INTRA_4X4_LAMBDA_RATIO, MB_LOG2, MB_SAMPLES, MB_SIZE, MbChoice, MbPlan,
    cond_term_flag,
};
use crate::cabac::SliceKind;
use crate::intra4x4::{Intra4x4Rdo, Intra4x4Result, ModeRd, code_intra_4x4};
use crate::intra8x8::{Intra8x8Rdo, Intra8x8Result, code_intra_8x8};
use crate::macroblock::{
    ALL_QUADRANTS, IntraModes, IntraNxnLevels, LumaTrellis, Prediction, Residual, ResidualKind,
    ResidualSkip, TrellisSettings, intra_nxn_residual, predict_intra, reconstruct_macroblock,
};
use crate::mbinfo::{MbInfo, Neighbours};
use crate::predict::ChromaMode;
use crate::residual::trellis::TrellisQuantizer;
use crate::residual_rd::luma_sse;
use crate::skip_pred::LumaScreen;
use crate::syntax::CodedMb;
use nc_common::{Picture, Source};
use nc_encoder::{Block, IntraGate, Mv};

/// The luma of an `I_NxN` macroblock as its trial coded it.
#[derive(Clone, Copy)]
pub(super) enum NxnLuma<'a> {
    Blocks4x4(&'a Intra4x4Result),
    Blocks8x8(&'a Intra8x8Result),
}

impl<'a> NxnLuma<'a> {
    fn levels(self) -> IntraNxnLevels<'a> {
        match self {
            Self::Blocks4x4(i4) => IntraNxnLevels::Blocks4x4(&i4.levels),
            Self::Blocks8x8(i8) => IntraNxnLevels::Blocks8x8(&i8.levels),
        }
    }

    /// The macroblock to write, with chroma mode `chroma` and `residual`.
    pub(super) fn coded(self, chroma: ChromaMode, residual: &Residual) -> CodedMb<'_> {
        match self {
            Self::Blocks4x4(i4) => CodedMb::Intra4x4 {
                luma_modes: i4.modes,
                chroma,
                residual,
            },
            Self::Blocks8x8(i8) => CodedMb::Intra8x8 {
                luma_modes: i8.modes,
                chroma,
                residual,
            },
        }
    }
}

/// The luma samples of the macroblock at `(x, y)` of `picture`.
fn copy_luma(picture: &Picture, (x, y): (usize, usize)) -> [u8; MB_SIZE * MB_SIZE] {
    let region = picture
        .plane(nc_common::PlaneIndex::Y)
        .region(x as isize, y as isize, MB_SIZE, MB_SIZE)
        .expect("macroblock inside the picture");
    let mut out = [0; MB_SIZE * MB_SIZE];
    for (r, row) in out.as_chunks_mut::<MB_SIZE>().0.iter_mut().enumerate() {
        row.copy_from_slice(region.row(r));
    }
    out
}

/// Write `luma` (from [`copy_luma`]) back over the macroblock at `(x, y)`.
fn restore_luma(picture: &mut Picture, (x, y): (usize, usize), luma: &[u8; MB_SIZE * MB_SIZE]) {
    let mut region = picture
        .plane_mut(nc_common::PlaneIndex::Y)
        .region_mut(x as isize, y as isize, MB_SIZE, MB_SIZE)
        .expect("macroblock inside the picture");
    for (r, row) in luma.as_chunks::<MB_SIZE>().0.iter().enumerate() {
        region.row_mut(r).copy_from_slice(row);
    }
}

impl H264Backend {
    /// `zero` with its luma verdict replaced by the neighbour screen's where
    /// the screen is sure (`h264.skip_pred_sad`), its SAD recorded for the
    /// macroblocks after it; `zero` unchanged when the screen is off.
    pub(super) fn screen_luma(
        &mut self,
        (x, y): (usize, usize),
        zero: ResidualSkip,
        bound: u32,
    ) -> ResidualSkip {
        let strength = self.tuning.skip_pred_sad;
        if strength <= 0.0 {
            return zero;
        }
        let pos = (x / MB_SIZE, y / MB_SIZE);
        let verdict = self
            .neighbour_sads
            .screen(pos, zero.luma_sad, bound, strength);
        self.neighbour_sads.record(pos, zero.luma_sad);
        match verdict {
            LumaScreen::Pass => ResidualSkip {
                luma: true,
                luma_quadrants: ALL_QUADRANTS,
                ..zero
            },
            LumaScreen::Fail => ResidualSkip {
                luma: false,
                ..zero
            },
            LumaScreen::Unsure => zero,
        }
    }

    /// The intra prediction of macroblock `(col, row)`: the best
    /// `Intra_16x16` and chroma modes, and `Intra_8x8` or `Intra_4x4` if
    /// they beat them. Trying `I_NxN` reconstructs its luma into `recon` as
    /// it goes; the winner's reconstruction is left there (`Intra_16x16`'s
    /// overwrites it when the macroblock is coded).
    fn choose_intra(
        &mut self,
        source: &Source<'_>,
        recon: &mut Picture,
        (col, row): (usize, usize),
        pred: &mut Prediction,
    ) -> (MbChoice, f32) {
        let (x, y) = (col * MB_SIZE, row * MB_SIZE);
        let dc_only = self.slice == SliceKind::P && self.tuning.inter_intra_dc_only >= 0.5;
        let modes = predict_intra(&self.dsp, source, recon, (x, y), pred, dc_only);
        // Lambda is in the squared-error domain, SATD is not.
        // I_NxN is only searched where Intra_16x16 predicts poorly (the
        // shared intra gate, one per block size): a smooth macroblock gains nothing from per-block directions. Quick
        // clips, 10 s IP: gate 8 costs +0.06% BD-rate for -4M instructions
        // per 720p frame (gate 4: +0.09%, -2M; gate 16: +0.54%, -6M).
        // I_NxN may read the macroblock above-right (§8.3.1.2, §8.3.2.2),
        // which is dirty on intra refresh's dirty edge; Intra_16x16 never
        // does.
        let block = Block::square(x, y, MB_LOG2);
        let refresh_edge = self
            .refresh
            .as_ref()
            .is_some_and(|w| w.on_dirty_edge(&block));
        let (gate_8x8, gate_4x4) = self.intra_nxn_gates();
        let admits =
            |gate: IntraGate| gate.admits(modes.luma_satd as f32, MB_SAMPLES, self.satd_lambda);
        let try_4x4 = admits(gate_4x4);
        let try_8x8 = admits(gate_8x8);
        if refresh_edge || !(try_4x4 || try_8x8) {
            return (MbChoice::Intra16x16(modes), modes.luma_satd as f32);
        }
        let rd = self.intra_rd_covers(self.slice);
        // The best choice so far and its cost: rate-distortion cost with
        // `rd`, SATD plus λ times mode bits otherwise. By SATD an I_NxN trial
        // stops once its cost reaches the best (it can only grow), which
        // changes no decision.
        let mut best_cost = if rd {
            self.intra_16x16_rd_cost(&block, source, recon, modes, pred)
        } else {
            modes.luma_satd as f32
        };
        let abort_above = |best: f32| if rd { f32::INFINITY } else { best };
        // `h264.trellis_intra_final`: the trials quantise plainly and the winning
        // I_NxN type is coded again with the trellis.
        let defer = self.tuning.trellis_intra_final >= 0.5;
        let final_8x8 = defer && self.nxn_trellis_covers(ResidualKind::Intra8x8);
        let final_4x4 = defer && self.nxn_trellis_covers(ResidualKind::Intra4x4);
        let mut best = MbChoice::Intra16x16(modes);
        let mut luma_8x8 = None;
        if try_8x8
            && let Some(i8) = self.code_intra_8x8_mb(
                source,
                recon,
                (col, row),
                (rd, !defer),
                abort_above(best_cost),
            )
        {
            let cost = if rd {
                let luma = NxnLuma::Blocks8x8(&i8);
                self.intra_nxn_rd_cost(&block, source, recon, modes, luma, pred)
            } else {
                i8.cost
            };
            if cost < best_cost {
                best_cost = cost;
                luma_8x8 = (try_4x4 && !final_8x8).then(|| copy_luma(recon, (x, y)));
                best = MbChoice::Intra8x8 {
                    modes,
                    i8: Box::new(i8),
                };
            }
        }
        let i4 = try_4x4
            .then(|| {
                self.code_intra_4x4_mb(
                    source,
                    recon,
                    (col, row),
                    (rd, !defer),
                    abort_above(best_cost),
                )
            })
            .flatten();
        if let Some(i4) = i4 {
            let cost = if rd {
                let luma = NxnLuma::Blocks4x4(&i4);
                self.intra_nxn_rd_cost(&block, source, recon, modes, luma, pred)
            } else {
                i4.cost
            };
            if cost < best_cost {
                let i4 = if final_4x4 {
                    self.code_intra_4x4_mb(source, recon, (col, row), (rd, true), f32::INFINITY)
                        .expect("a trial without a bound runs to the end")
                } else {
                    i4
                };
                let i4 = MbChoice::Intra4x4 {
                    modes,
                    i4: Box::new(i4),
                };
                return (i4, cost);
            }
        }
        if let MbChoice::Intra8x8 { i8, .. } = &mut best
            && final_8x8
        {
            **i8 = self
                .code_intra_8x8_mb(source, recon, (col, row), (rd, true), f32::INFINITY)
                .expect("a trial without a bound runs to the end");
        } else if let Some(luma) = luma_8x8 {
            // The Intra_4x4 trial overwrote the Intra_8x8 reconstruction.
            restore_luma(recon, (x, y), &luma);
        }
        (best, best_cost)
    }

    /// The intra choice of macroblock `block` (pictures as in
    /// [`Self::code_macroblock`]), or its inter fallback
    /// (`fallback`, [`BlockDecision::intra_fallback`]) where that costs less. The
    /// engine's directional estimate chose intra from source samples; on
    /// the reconstruction intra may cost more than the inter vector it beat
    /// (x264 compares both by SATD). Under `intra_rd` the intra cost is not
    /// in SATD units, so intra stands.
    pub(super) fn intra_or_fallback(
        &mut self,
        block: &Block,
        fallback: Option<Mv>,
        (source, reference, recon): (&Source<'_>, Option<&Picture>, &mut Picture),
        pred: &mut Prediction,
    ) -> MbPlan {
        let position = Self::mb_index(block);
        let (choice, intra_cost) = self.choose_intra(source, recon, position, pred);
        match fallback.zip(reference) {
            Some((mv, reference))
                if !self.intra_rd_covers(self.slice)
                    && self.inter_satd_cost(block, source, reference, mv) < intra_cost =>
            {
                MbPlan::Inter(mv)
            }
            _ => MbPlan::Intra(choice),
        }
    }

    /// The `Intra_8x8` and `Intra_4x4` gates of the current slice on the
    /// best `Intra_16x16` SATD ([`IntraGate`], in the SATD domain):
    /// `decision.intra_split_lambdas` λ per sample where set (`Intra_4x4`
    /// at [`INTRA_4X4_LAMBDA_RATIO`] times it; in an I slice both times
    /// `decision.intra_split_key_scale`), else the fixed
    /// `h264.intra*_gate_satd`; `Intra_8x8` closed in slices
    /// `h264.intra8x8` leaves it out of.
    fn intra_nxn_gates(&self) -> (IntraGate, IntraGate) {
        let lambdas = self.intra_split_lambdas;
        let key_scale = if self.slice == SliceKind::I {
            self.intra_split_key_scale
        } else {
            1.0
        };
        let gate_8x8 = IntraGate::new(lambdas, self.tuning.intra8x8_gate_satd)
            .scaled(key_scale)
            .open_if(self.intra_8x8_covers(self.slice));
        let gate_4x4 = IntraGate::new(
            lambdas * INTRA_4X4_LAMBDA_RATIO,
            self.tuning.intra4x4_gate_satd,
        )
        .scaled(key_scale);
        (gate_8x8, gate_4x4)
    }

    /// Whether `Intra_8x8` is tried in a `slice` (`h264.intra8x8`: 1 in key
    /// frames, 2 in every frame).
    fn intra_8x8_covers(&self, slice: SliceKind) -> bool {
        match self.tuning.intra8x8.round() as u8 {
            0 => false,
            1 => slice == SliceKind::I,
            _ => true,
        }
    }

    /// Whether intra macroblocks of a `slice` are decided by rate-distortion
    /// cost (`h264.intra_rd`: 1 in key frames, 2 in every frame).
    fn intra_rd_covers(&self, slice: SliceKind) -> bool {
        match self.tuning.intra_rd.round() as u8 {
            0 => false,
            1 => slice == SliceKind::I,
            _ => true,
        }
    }

    /// Whether `I_NxN` luma coded as `kind` (`Intra_4x4` or `Intra_8x8`) is
    /// trellised in the current slice.
    fn nxn_trellis_covers(&self, kind: ResidualKind) -> bool {
        self.lambda_scale <= 1.0
            && self
                .trellis
                .as_ref()
                .is_some_and(|t| t.covers(kind, self.slice, &self.tuning))
    }

    /// Code the luma of macroblock `(col, row)` as `Intra_4x4` into `recon`,
    /// each block trellised if `trellis` is set and the trellis covers
    /// `Intra_4x4`, and its mode chosen by rate-distortion cost if `rd`.
    // Out of line, so the block loop and its predictors are optimised as
    // one unit: inlined into `choose_intra`, the Intra_4x4 predictor stayed
    // a call and key frames cost 5% more instructions.
    #[inline(never)]
    fn code_intra_4x4_mb(
        &mut self,
        source: &Source<'_>,
        recon: &mut Picture,
        (col, row): (usize, usize),
        (rd, trellis): (bool, bool),
        abort_above: f32,
    ) -> Option<Intra4x4Result> {
        let (x, y) = (col * MB_SIZE, row * MB_SIZE);
        let nb = Neighbours::of(&self.mbs, self.params.mb_cols, col, row);
        let top_right_mb = row > 0 && col + 1 < self.params.mb_cols;
        let covered = trellis && self.nxn_trellis_covers(ResidualKind::Intra4x4);
        let cabac = self.cabac.as_ref().filter(|_| covered || rd);
        let bins = cabac.map(|c| c.bit_counter(&self.bin_costs));
        let luma = bins.as_ref().map(|bins| {
            let coded = |m: Option<&MbInfo>, bx: usize, by: usize| {
                cond_term_flag(m, true, |m| m.luma_block_coded(bx, by))
            };
            let (lambda, max_states, csf_tilt) =
                self.trellis.as_ref().map_or((self.rd_lambda, 1, 0.0), |t| {
                    (
                        t.lambda(
                            self.rd_lambda,
                            ResidualKind::Intra4x4,
                            self.slice,
                            &self.tuning,
                        ),
                        t.settings.states_for(self.slice == SliceKind::I),
                        t.settings.csf_tilt,
                    )
                });
            LumaTrellis {
                settings: TrellisSettings {
                    bins,
                    lambda,
                    max_states,
                    csf_tilt,
                },
                left_coded: std::array::from_fn(|by| coded(nb.left, 3, by)),
                above_coded: std::array::from_fn(|bx| coded(nb.above, bx, 3)),
            }
        });
        let mut own_search = None;
        let search = match self.trellis.as_mut() {
            Some(t) => &mut t.search,
            None => own_search.get_or_insert_with(TrellisQuantizer::default),
        };
        let rdo = luma.as_ref().map(|luma| Intra4x4Rdo {
            luma,
            search,
            trellis: covered,
            mode_rd: rd.then(|| ModeRd {
                lambda: self.rd_lambda,
                satd_lambda: self.satd_lambda,
                candidates: self.tuning.intra_rd_candidates.round() as usize,
            }),
        });
        code_intra_4x4(
            &self.dsp,
            source,
            recon,
            (x, y),
            top_right_mb,
            self.quantizers.luma_intra(),
            (self.satd_lambda, self.tuning.intra4x4_all_modes >= 0.5),
            |bx, by, own| nb.predicted_intra_4x4_mode(bx, by, own),
            rdo,
            abort_above,
        )
    }

    /// Code the luma of macroblock `(col, row)` as `Intra_8x8` into `recon`
    /// (`None` once its cost reaches `abort_above`, see [`code_intra_8x8`]),
    /// each block trellised if `trellis` is set and the trellis covers
    /// `Intra_8x8`, and its mode
    /// chosen by rate-distortion cost if `rd` and
    /// `h264.intra8x8_rd_candidates` is set.
    // Out of line, so the block loop and its predictors are optimised as
    // one unit: inlined into `choose_intra`, the Intra_4x4 predictor stayed
    // a call and key frames cost 5% more instructions.
    #[inline(never)]
    fn code_intra_8x8_mb(
        &mut self,
        source: &Source<'_>,
        recon: &mut Picture,
        (col, row): (usize, usize),
        (rd, trellis): (bool, bool),
        abort_above: f32,
    ) -> Option<Intra8x8Result> {
        let nb = Neighbours::of(&self.mbs, self.params.mb_cols, col, row);
        let trellis = self
            .trellis
            .as_ref()
            .filter(|_| trellis && self.nxn_trellis_covers(ResidualKind::Intra8x8))
            .map(|t| {
                (
                    t.lambda(
                        self.rd_lambda,
                        ResidualKind::Intra8x8,
                        self.slice,
                        &self.tuning,
                    ),
                    t.settings.states_for(self.slice == SliceKind::I),
                    t.settings.csf_tilt,
                )
            });
        let candidates = self.tuning.intra8x8_rd_candidates.round() as usize;
        let mode_rd = (rd && candidates > 0).then_some((self.rd_lambda, candidates));
        let cabac = self
            .cabac
            .as_ref()
            .filter(|_| trellis.is_some() || mode_rd.is_some());
        let bins = cabac.map(|c| c.bit_counter(&self.bin_costs));
        let mut own_search = None;
        let search = match self.trellis.as_mut() {
            Some(t) => &mut t.search,
            None => own_search.get_or_insert_with(TrellisQuantizer::default),
        };
        let rdo = bins.as_ref().map(|bins| Intra8x8Rdo {
            bins,
            search,
            trellis,
            mode_rd,
        });
        code_intra_8x8(
            &self.dsp,
            source,
            recon,
            (col * MB_SIZE, row * MB_SIZE),
            row > 0 && col + 1 < self.params.mb_cols,
            self.quantizers.luma_intra(),
            (self.satd_lambda, self.tuning.intra8x8_all_modes >= 0.5),
            |bx, by, own| nb.predicted_intra_4x4_mode(bx, by, own),
            rdo,
            abort_above,
        )
    }

    /// Luma squared error plus λ times the CABAC bits of the macroblock
    /// `block` coded as `Intra_16x16` in `modes` (prediction in `pred`),
    /// reconstructed into `recon`. Uses `self.residual`.
    fn intra_16x16_rd_cost(
        &mut self,
        block: &Block,
        source: &Source<'_>,
        recon: &mut Picture,
        modes: IntraModes,
        pred: &Prediction,
    ) -> f32 {
        let choice = MbChoice::Intra16x16(modes);
        self.transform_residual(
            &choice,
            ResidualSkip::NONE,
            source,
            pred,
            (block.x, block.y),
        );
        self.trellis_residual(block, source, pred);
        let residual = &*self.residual;
        reconstruct_macroblock(
            &self.dsp,
            recon,
            pred,
            block.x,
            block.y,
            residual,
            &self.quantizers,
        );
        let distortion = luma_sse(&self.dsp, source, recon, (block.x, block.y));
        distortion + self.rd_lambda * self.mb_bits(block, &CodedMb::Intra16x16 { modes, residual })
    }

    /// [`Self::intra_16x16_rd_cost`] of the macroblock coded as `I_NxN` with
    /// luma `luma` (already reconstructed into `recon`) and chroma in
    /// `modes`.
    fn intra_nxn_rd_cost(
        &mut self,
        block: &Block,
        source: &Source<'_>,
        recon: &Picture,
        modes: IntraModes,
        luma: NxnLuma<'_>,
        pred: &Prediction,
    ) -> f32 {
        intra_nxn_residual(
            &self.dsp,
            source,
            pred,
            block.x,
            block.y,
            &self.quantizers,
            luma.levels(),
            &mut self.residual,
        );
        self.trellis_residual(block, source, pred);
        let coded = luma.coded(modes.chroma, &self.residual);
        luma_sse(&self.dsp, source, recon, (block.x, block.y))
            + self.rd_lambda * self.mb_bits(block, &coded)
    }
}
