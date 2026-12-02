//! Prediction-unit syntax and inter prediction (HEVC §7.3.8.6): merge index,
//! reference indices, motion-vector differences, the motion-vector predictor
//! and motion compensation.

use super::super::cabac::Engine;
use super::super::mc::Source;
use super::super::mvpred::{Predictor, Pu};
use super::super::picture::{Edges, PuMotion};
use super::super::slice::SliceType;
use super::super::{ctx, mc};
use super::{Cu, Part, SegmentDecoder};
use nc_common::decode::DecodeError;
use nc_dsp::Pixel;
use nc_encoder::Mv;

impl<T: Pixel> SegmentDecoder<'_, '_, T> {
    /// `prediction_unit()` (§7.3.8.6) and its motion compensation. Returns
    /// `merge_flag`.
    pub(super) fn prediction_unit(
        &mut self,
        e: &mut Engine<'_>,
        cu: &Cu,
        (dx, dy, w, h): (usize, usize, usize, usize),
        part_idx: usize,
        depth: u8,
        skip: bool,
    ) -> Result<bool, DecodeError> {
        let cx = self.cx;
        let header = cx.header;
        let (x, y) = (cu.x + dx, cu.y + dy);
        let merge = skip || e.bin(self.ctx.at(ctx::MERGE_FLAG, 0));
        let pu = Pu {
            cb: (cu.x, cu.y),
            cb_size: 1 << cu.log2,
            x,
            y,
            w,
            h,
            part_idx,
            vertical_split: cu.part.vertical_split(),
            horizontal_split: cu.part.horizontal_split(),
        };
        let motion = if merge {
            let index = self.merge_idx(e);
            #[cfg(feature = "analysis")]
            {
                self.analysis.pu.index = index;
            }
            self.predictor().merge(&pu, index)
        } else {
            let b = header.slice_type == SliceType::B;
            // inter_pred_idc: 0 L0, 1 L1, 2 BI.
            let idc = if !b {
                0
            } else if w + h != 12 && e.bin(self.ctx.at(ctx::INTER_PRED_IDC, usize::from(depth))) {
                2
            } else {
                usize::from(e.bin(self.ctx.at(ctx::INTER_PRED_IDC, ctx::INTER_PRED_IDC_LAST)))
            };
            let mut motion = PuMotion::NONE;
            let mut mvd = [Mv::default(); 2];
            let mut mvp_flag = [0; 2];
            for list in 0..2 {
                if idc != 2 && idc != list {
                    continue;
                }
                let ref_idx = self.ref_idx(e, header.num_ref_idx[list]);
                motion.ref_idx[list] = ref_idx as i8;
                if !(list == 1 && header.mvd_l1_zero && idc == 2) {
                    #[cfg(feature = "analysis")]
                    let start = e.bits_consumed();
                    mvd[list] = self.mvd(e)?;
                    #[cfg(feature = "analysis")]
                    {
                        self.analysis.pu.mvd_bits += (e.bits_consumed() - start) as u32;
                    }
                }
                mvp_flag[list] = usize::from(e.bin(self.ctx.at(ctx::MVP_FLAG, 0)));
            }
            #[cfg(feature = "analysis")]
            {
                self.analysis.pu.index = mvp_flag[0];
                self.analysis.pu.mvd = mvd;
            }
            for list in 0..2 {
                if motion.uses(list) {
                    let predictor = self.predictor();
                    let mvp =
                        predictor.amvp(&pu, list, motion.ref_idx[list] as usize, mvp_flag[list]);
                    motion.mv[list] = Mv {
                        x: mvp.x.wrapping_add(mvd[list].x),
                        y: mvp.y.wrapping_add(mvd[list].y),
                    };
                }
            }
            motion
        };
        self.pic.set_motion((x, y), (w, h), motion);
        #[cfg(feature = "analysis")]
        if self.s.stats.is_some() {
            self.pu_record((x, y, w, h), (skip, merge), &motion);
        }
        if cu.part != Part::P2Nx2N {
            // A 2Nx2N block's edges are its coding block's, already marked.
            self.pic.mark_edges((x, y), (w, h), Edges::Prediction);
        }
        self.motion_compensate((x, y), (w, h), &motion)?;
        Ok(merge)
    }

    fn predictor(&self) -> Predictor<'_, T> {
        let cx = self.cx;
        let header = cx.header;
        Predictor {
            pic: self.pic,
            slice: cx.slice,
            lists: &self.pic.slices[usize::from(cx.slice - 1)].lists,
            poc: cx.poc,
            col: cx.col,
            collocated_from_l0: header.collocated_from_l0,
            no_backward_pred: cx.no_backward_pred,
            log2_par_mrg_level: cx.pps.log2_parallel_merge_level,
            max_merge: header.max_merge_candidates,
            b_slice: header.slice_type == SliceType::B,
            num_ref_idx: header.num_ref_idx,
        }
    }

    fn merge_idx(&mut self, e: &mut Engine<'_>) -> usize {
        let max = self.cx.header.max_merge_candidates;
        if max <= 1 || !e.bin(self.ctx.at(ctx::MERGE_IDX, 0)) {
            return 0;
        }
        let mut index = 1;
        while index < max - 1 && e.bypass() {
            index += 1;
        }
        index
    }

    /// `ref_idx_lX` (truncated Rice, two context bins).
    fn ref_idx(&mut self, e: &mut Engine<'_>, count: usize) -> usize {
        let max = count.saturating_sub(1);
        let mut index = 0;
        while index < max {
            let bin = if index < 2 {
                e.bin(self.ctx.at(ctx::REF_IDX, index))
            } else {
                e.bypass()
            };
            if !bin {
                break;
            }
            index += 1;
        }
        index
    }

    /// `mvd_coding()` (§7.3.8.9).
    fn mvd(&mut self, e: &mut Engine<'_>) -> Result<Mv, DecodeError> {
        let greater0 = [
            e.bin(self.ctx.at(ctx::ABS_MVD_GT0, 0)),
            e.bin(self.ctx.at(ctx::ABS_MVD_GT0, 0)),
        ];
        let mut greater1 = [false; 2];
        for i in 0..2 {
            if greater0[i] {
                greater1[i] = e.bin(self.ctx.at(ctx::ABS_MVD_GT1, 0));
            }
        }
        let mut v = [0i32; 2];
        for i in 0..2 {
            if greater0[i] {
                let magnitude = if greater1[i] {
                    i64::from(e.exp_golomb(1)?) + 2
                } else {
                    1
                };
                if magnitude > 1 << 15 {
                    return Err(DecodeError::Malformed("motion vector difference"));
                }
                v[i] = if e.bypass() {
                    -(magnitude as i32)
                } else {
                    magnitude as i32
                };
                if v[i] > i32::from(i16::MAX) {
                    return Err(DecodeError::Malformed("motion vector difference"));
                }
            }
        }
        Ok(Mv {
            x: v[0] as i16,
            y: v[1] as i16,
        })
    }

    /// Weighted sample prediction of one prediction block (§8.5.3.3).
    fn motion_compensate(
        &mut self,
        (x, y): (usize, usize),
        (w, h): (usize, usize),
        motion: &PuMotion,
    ) -> Result<(), DecodeError> {
        let header = self.cx.header;
        let weighted = header.weights.as_ref();
        // At most one source per list, kept on the stack.
        let mut sources: [Option<Source<'_, T>>; 2] = [None, None];
        let mut count = 0;
        for list in 0..2 {
            if !motion.uses(list) {
                continue;
            }
            let index = motion.ref_idx[list] as usize;
            let picture = *self.cx.refs[list]
                .get(index)
                .ok_or(DecodeError::Malformed("reference index"))?;
            sources[count] = Some(Source {
                picture,
                mv: motion.mv[list],
                weight: weighted.and_then(|w| w.lists[list].get(index).copied()),
            });
            count += 1;
        }
        let sources = match sources {
            [Some(a), Some(b)] => [a, b],
            [Some(a), None] => [a, a],
            _ => return Err(DecodeError::Malformed("prediction block without motion")),
        };
        let sources = &sources[..count];
        let denominators = weighted.map_or([0; 2], |w| w.log2_denom);
        mc::predict(
            self.cx.dsp,
            self.cx.depths,
            self.cx.chroma.component,
            &mut self.s.buffers,
            &mut self.pic.samples,
            (x, y),
            (w, h),
            sources,
            denominators,
        );
        Ok(())
    }
}
