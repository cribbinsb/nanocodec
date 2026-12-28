//! Single-reference inter syntax: the mode and residual, warp (context, BAWP,
//! warp mode and delta), inter-intra and the interpolation filter.

use super::super::inter_record::{
    CompoundType, InterMode, InterRecord, MotionMode, NO_REFERENCE, Reference, TIP_FRAME,
    WARP_DELTA_ABSENT,
};
use super::super::record::BlockRecord;
use super::super::size::BlockSize;
use super::super::syntax::Neighbours;
use super::super::{Tile, context};
use super::{
    BAWP_CONTEXT_SHIFT, BAWP_EXPLICIT, COMPOUND_FILTER_CONTEXT, FRAME_PRECISION_EIGHTH,
    PRECISION_EIGHTH, PRECISION_SIGN_DERIVE_MAX, SWITCHABLE_FILTERS, TIP_WEIGHTS,
    WARP_DELTA_ESCAPE, WARP_DELTA_STEP, WARP_REFERENCES, WARP_RESIDUAL_MAX_REFERENCE,
    WEDGE_MAX_UNITS,
};
use crate::general::frame_header::filter_mode;
use crate::general::sample::Av2Sample;
use nc_common::decode::{DecodeError, Result};

impl<T: Av2Sample> Tile<'_, '_, T> {
    /// A single-reference block: its reference (or TIP), mode, adaptive
    /// MVD, block-adaptive weights, inter-intra or warp syntax, DRL index,
    /// precision and residual; returns whether it codes a filter.
    #[allow(clippy::too_many_lines, reason = "dav2d decode_b's single branch")]
    pub(super) fn single_syntax(
        &mut self,
        depth: usize,
        record: &BlockRecord,
        tip: bool,
        inter: &mut InterRecord,
        neighbours: Neighbours,
        precision_context: &mut u8,
    ) -> Result<bool> {
        let size = record.luma.unwrap_or(BlockSize::B4x4);
        let (bw4, bh4) = size.units();
        inter.compound = CompoundType::None;
        let forced_global = self.segment_forces_global();
        if forced_global {
            inter.references[0] = 0;
        } else if tip {
            inter.references[0] = TIP_FRAME;
            inter.weight = TIP_WEIGHTS[usize::from(self.frame.tip.global_weight)];
        } else {
            let count = self.references.count;
            let mut rank = 0;
            if count > 1 {
                let (counts, mut remaining) = self.reference_counts(neighbours);
                loop {
                    let current = counts[rank + 1];
                    remaining -= current;
                    let context = (current - remaining + 1).clamp(0, 2) as usize;
                    if self.bool(|m| &mut m.single_ref[context][rank])? {
                        break;
                    }
                    rank += 1;
                    if rank >= count - 1 {
                        break;
                    }
                }
            }
            inter.references[0] = rank as Reference;
        }
        if !forced_global {
            let range = self.reader.range();
            trace!(
                self,
                depth, "Post-ref[{},-1]: r={range}", inter.references[0]
            );
        }
        let context = self.reference_mode_context(size, inter.references, false);
        if forced_global {
            inter.mode = InterMode::Global;
        } else if tip {
            let new = self.bool(|m| &mut m.tip_mode)?;
            inter.mode = if new { InterMode::New } else { InterMode::Near };
            let range = self.reader.range();
            trace!(
                self,
                depth, "Post-tip_mode[{}]: r={range}", inter.mode as u8
            );
        } else {
            let mut warp = false;
            if bw4.min(bh4) >= 2 && self.frame.warp_delta {
                let warp_context = self.warp_context(size, inter.references[0]);
                warp = self.bool(|m| &mut m.warp[warp_context])?;
            }
            inter.mode = if warp {
                if !self.frame.force_integer_mv && !self.bool(|m| &mut m.warp_newmv)? {
                    InterMode::WarpNew
                } else {
                    InterMode::Warp
                }
            } else {
                InterMode::Near
                    .offset(self.symbol(|m| &mut m.inter_mode[context])? as i32)
                    .ok_or(DecodeError::Malformed("AV2 inter mode"))?
            };
            let range = self.reader.range();
            trace!(
                self,
                depth, "Post-single_inter_mode[ctx={context},{}]: r={range}", inter.mode as u8
            );
        }
        if self.sequence.inter.adaptive_mvd && inter.mode == InterMode::New {
            inter.amvd = self.amvd(depth, neighbours, inter.references[0], 4)?;
        }
        if tip {
            // TIP blocks have no further motion syntax.
        } else if inter.mode <= InterMode::New {
            self.bawp_syntax(depth, record, inter)?;
            self.inter_intra(depth, size, inter)?;
        } else {
            self.warp_syntax(depth, size, inter)?;
        }
        if inter.mode != InterMode::Warp && inter.mode != InterMode::Global {
            let max_drl_bits = self.frame.max_drl_bits;
            let mut drl = 0;
            let mut drl_context = 0;
            loop {
                if drl >= max_drl_bits {
                    break;
                }
                let flag = if tip {
                    self.bool(|m| &mut m.tip_drl[drl_context])?
                } else {
                    self.bool(|m| &mut m.drl[drl_context][context])?
                };
                if !flag {
                    break;
                }
                drl += 1;
                drl_context += usize::from(drl_context < 2);
            }
            inter.drl[0] = drl;
            let range = self.reader.range();
            trace!(self, depth, "Post-drl[{drl},-1]: r={range}");
        }
        let new_mode = matches!(inter.mode, InterMode::New | InterMode::WarpNew);
        let precision = self.mv_precision(depth, size, inter, new_mode, precision_context)?;
        inter.precision = [precision; 2];
        if new_mode || (inter.mode == InterMode::Warp && inter.warp_with_residual) {
            self.single_residual(depth, inter, precision)?;
        }
        if inter.mode == InterMode::WarpNew
            && inter.motion_mode == MotionMode::WarpDelta
            && (inter.warp_reference == 0
                || (self.sequence.inter.motion_modes.six_parameter_warp_delta
                    && inter.warp_reference == 1))
        {
            self.warp_delta(depth, size, inter)?;
        } else if inter.motion_mode == MotionMode::WarpDelta {
            inter.warp_delta = [0; 4];
        }
        inter.warp_inter_intra = false;
        if inter.mode == InterMode::Warp && bw4.min(bh4) >= 2 && bw4.max(bh4) <= WEDGE_MAX_UNITS {
            let group = super::super::intra::size_group(size);
            inter.warp_inter_intra = self.bool(|m| &mut m.warp_inter_intra[group])?;
            if inter.warp_inter_intra {
                inter.inter_intra_mode = self.symbol(|m| &mut m.inter_intra_mode[group])? as u8;
                inter.wedge_index = if self.bool(|m| &mut m.inter_intra_wedge)? {
                    self.wedge_index()?
                } else {
                    -1
                };
            }
            let range = self.reader.range();
            let (mode, wedge) = if inter.warp_inter_intra {
                (
                    i32::from(inter.inter_intra_mode),
                    i32::from(inter.wedge_index),
                )
            } else {
                (-1, -1)
            };
            trace!(
                self,
                depth,
                "Post-warp_ii[{},{mode},{wedge}]: r={range}",
                u8::from(inter.warp_inter_intra)
            );
        }
        Ok(!tip
            && inter.mode <= InterMode::New
            && (inter.mode != InterMode::Global || bw4.min(bh4) == 1))
    }

    /// The warp flag's context: how many top and left neighbours predict
    /// from `reference` with a warp (dav2d `get_warp_ctx`).
    fn warp_context(&self, size: BlockSize, reference: Reference) -> usize {
        let (bw4, bh4) = size.units();
        let b = self.bounds;
        let have_top = self.row > b.row_start;
        let have_left = self.column > b.column_start;
        let at_superblock_top = self.row & (self.geometry.superblock_units - 1) == 0;
        let have_top_right = if at_superblock_top {
            ((self.column + bw4 - 2) & !1) < b.column_end
        } else {
            self.column + bw4 <= b.column_end
        };
        let have_bottom_left = self.row + bh4 <= b.row_end;
        let warped = |references: [u8; 2], mode: u8| {
            (references[0] as i8 == reference || references[1] as i8 == reference)
                && mode >= MotionMode::WarpCausal as u8
        };
        let edge_at = |edge: &context::Edge, index: usize| {
            usize::from(warped(
                [edge.reference[0][index], edge.reference[1][index]],
                edge.motion_mode[index],
            ))
        };
        let cache_at = |index: usize| {
            let cache = &self.above_cache;
            usize::from(warped(
                [cache.reference[0][index], cache.reference[1][index]],
                cache.motion_mode[index],
            ))
        };
        let column = self.column as usize;
        let offset = column & (context::LEFT_UNITS - 1);
        let left = context::left_index(self.row);
        let mut context = 0;
        if have_top {
            if at_superblock_top {
                context += cache_at(offset & !1);
                if have_top_right && bw4 >= 4 {
                    context += cache_at((offset + bw4 as usize - 2) & !1);
                }
            } else {
                context += edge_at(&self.contexts.above, column);
                if have_top_right {
                    context += edge_at(&self.contexts.above, column + bw4 as usize - 1);
                }
            }
        }
        if have_left {
            context += edge_at(&self.contexts.left, left);
            if have_bottom_left {
                context += edge_at(&self.contexts.left, left + bh4 as usize - 1);
            }
        }
        context
    }

    /// Block-adaptive weighted prediction of a NEAR or NEW block.
    fn bawp_syntax(
        &mut self,
        depth: usize,
        record: &BlockRecord,
        inter: &mut InterRecord,
    ) -> Result<()> {
        let size = record.luma.unwrap_or(BlockSize::B4x4);
        let (bw4, bh4) = size.units();
        if !self.frame.bawp
            || inter.mode == InterMode::Global
            || bw4.min(bh4) < 2
            || self.references.scaled(inter.references[0] as usize)
        {
            return Ok(());
        }
        let mut luma = u8::from(self.bool(|m| &mut m.bawp[0])?);
        let mut chroma = 0;
        if luma != 0 {
            let context = if inter.mode == InterMode::New {
                2 - usize::from(inter.amvd)
            } else {
                0
            };
            luma += u8::from(self.bool(|m| &mut m.bawp_explicit[context])?);
            if luma == BAWP_EXPLICIT {
                luma += u8::from(self.bool(|m| &mut m.bawp_explicit_scale)?);
                luma |= (context as u8) << BAWP_CONTEXT_SHIFT;
            }
            if record.chroma.is_some() {
                chroma = u8::from(self.bool(|m| &mut m.bawp[1])?);
            }
        }
        inter.bawp = [luma, chroma];
        let range = self.reader.range();
        trace!(self, depth, "Post-bawp[{},{chroma}]: r={range}", luma & 3);
        Ok(())
    }

    /// Inter-intra of a NEAR or NEW block without block-adaptive weights.
    fn inter_intra(
        &mut self,
        depth: usize,
        size: BlockSize,
        inter: &mut InterRecord,
    ) -> Result<()> {
        let (bw4, bh4) = size.units();
        if self.frame.motion_modes.mask & (1 << MotionMode::InterIntra as u8) == 0
            || inter.bawp[0] != 0
            || bw4 * bh4 <= 2
            || bw4.max(bh4) > WEDGE_MAX_UNITS
            || !matches!(
                inter.mode,
                InterMode::Near | InterMode::Global | InterMode::New
            )
        {
            return Ok(());
        }
        let group = super::super::intra::size_group(size);
        if self.bool(|m| &mut m.inter_intra[group])? {
            inter.motion_mode = MotionMode::InterIntra;
            inter.inter_intra_mode = self.symbol(|m| &mut m.inter_intra_mode[group])? as u8;
            inter.wedge_index = -1;
            if bw4.min(bh4) > 1 && self.bool(|m| &mut m.inter_intra_wedge)? {
                inter.wedge_index = self.wedge_index()?;
            }
        }
        let range = self.reader.range();
        let on = inter.motion_mode == MotionMode::InterIntra;
        let (mode, wedge) = if on {
            (
                i32::from(inter.inter_intra_mode),
                i32::from(inter.wedge_index),
            )
        } else {
            (-1, -1)
        };
        trace!(
            self,
            depth, "Post-interintra[{},{mode},{wedge}]: r={range}", inter.motion_mode as u8
        );
        Ok(())
    }

    /// The warp syntax of a WARPMV or WARPNEWMV block: the warp kind, the
    /// model index, WARPMV's residual flag.
    fn warp_syntax(
        &mut self,
        depth: usize,
        size: BlockSize,
        inter: &mut InterRecord,
    ) -> Result<()> {
        inter.motion_mode = MotionMode::WarpDelta;
        let reference = inter.references[0];
        if inter.mode == InterMode::WarpNew && self.neighbours_use(size, reference) {
            let [x1, x2] = self.neighbour_motion_modes(size);
            let causal = MotionMode::WarpCausal as u8;
            let extend_context = usize::from(x1 >= causal) + usize::from(x2 >= causal);
            let modes = self.frame.motion_modes.mask;
            let causal_bit = 1 << causal;
            let delta_bit = 1 << MotionMode::WarpDelta as u8;
            if modes & (1 << MotionMode::WarpExtend as u8) != 0
                && self.bool(|m| &mut m.warp_extend[extend_context])?
            {
                inter.motion_mode = MotionMode::WarpExtend;
            } else if modes & (causal_bit | delta_bit) == causal_bit | delta_bit {
                let causal_context = usize::from(extend_context > 0)
                    + usize::from(x1 == causal)
                    + usize::from(x2 == causal);
                inter.motion_mode = if self.bool(|m| &mut m.warp_causal[causal_context])? {
                    MotionMode::WarpCausal
                } else {
                    MotionMode::WarpDelta
                };
            } else if modes & causal_bit != 0 {
                inter.motion_mode = MotionMode::WarpCausal;
            }
            let range = self.reader.range();
            trace!(
                self,
                depth, "Post-sngl_newmv_warp[{}]: r={range}", inter.motion_mode as u8
            );
        }
        if inter.motion_mode == MotionMode::WarpDelta {
            let mut index = 0;
            while index < WARP_REFERENCES {
                let more = match index {
                    0 => self.bool(|m| &mut m.warp_ref0)?,
                    1 => self.bool(|m| &mut m.warp_ref1)?,
                    _ => self.bool(|m| &mut m.warp_ref2)?,
                };
                if !more {
                    break;
                }
                index += 1;
            }
            inter.warp_reference = index;
            let range = self.reader.range();
            trace!(self, depth, "Post-warp_ref_idx[{index}/4]: r={range}");
        }
        if inter.mode == InterMode::Warp && inter.warp_reference < WARP_RESIDUAL_MAX_REFERENCE {
            inter.warp_with_residual = self.bool(|m| &mut m.warpmv_with_mvd)?;
            let range = self.reader.range();
            trace!(
                self,
                depth,
                "Post-warpmv_with_mvd[{}]: r={range}",
                u8::from(inter.warp_with_residual)
            );
        }
        Ok(())
    }

    /// A single reference's residual with coded or derived signs.
    fn single_residual(
        &mut self,
        depth: usize,
        inter: &mut InterRecord,
        precision: u8,
    ) -> Result<()> {
        let mut mv;
        let mut derived_at = -1;
        let mut parity = false;
        if inter.amvd {
            mv = self.amvd_residual()?;
        } else {
            mv = self.mv_residual(precision)?;
            let nonzero = i32::from(mv.x != 0) + i32::from(mv.y != 0);
            let derive = inter.mode != InterMode::Warp
                && nonzero != 0
                && self.sequence.inter.mvd_sign_derivation
                && inter.motion_mode == MotionMode::Translation
                && !self.frame.screen_content
                && self.frame.mv_precision != FRAME_PRECISION_EIGHTH
                && precision < PRECISION_SIGN_DERIVE_MAX;
            if derive {
                derived_at = nonzero;
                parity = ((mv.x + mv.y) >> (PRECISION_EIGHTH - precision)) & 1 != 0;
            }
        }
        let mut seen = 0;
        for component in [&mut mv.y, &mut mv.x] {
            if *component != 0 {
                seen += 1;
                let negative = if seen == derived_at {
                    parity
                } else {
                    self.bypass()?
                };
                if negative {
                    *component = -*component;
                }
            }
        }
        inter.residual[0] = mv;
        let range = self.reader.range();
        trace!(
            self,
            depth, "Post-mvdiff[0,y:{},x:{}]: r={range}", mv.y, mv.x
        );
        Ok(())
    }

    /// A warp delta's two or four parameters.
    fn warp_delta(&mut self, depth: usize, size: BlockSize, inter: &mut InterRecord) -> Result<()> {
        let coarse = self.bool(|m| &mut m.warp_delta_precision[size as usize])?;
        let six =
            self.sequence.inter.motion_modes.six_parameter_warp_delta && inter.warp_reference == 1;
        let count = if six { 4 } else { 2 };
        let step = WARP_DELTA_STEP >> u8::from(coarse);
        for (n, parameter) in inter.warp_delta.iter_mut().enumerate().take(count) {
            // The diagonal parameters (0, 3) and the others have models of
            // their own.
            let kind = usize::from(n == 1 || n == 2);
            let mut value = self.symbol(|m| &mut m.warp_delta[kind])?;
            if value == WARP_DELTA_ESCAPE && coarse {
                value += self.symbol(|m| &mut m.warp_delta_high[kind])?;
            }
            let mut value = value as i8;
            if value != 0 {
                if self.bool(|m| &mut m.warp_delta_sign)? {
                    value = -value;
                }
                value *= step;
            }
            *parameter = value;
        }
        if count == 2 {
            inter.warp_delta[2] = WARP_DELTA_ABSENT;
        }
        let range = self.reader.range();
        let shift = u32::from(!coarse);
        let shown = |n: usize| {
            if n < count {
                i32::from(inter.warp_delta[n]) >> shift
            } else {
                0
            }
        };
        trace!(
            self,
            depth,
            "Post-warp_param_signal[{},{},{},{}]: r={range}",
            shown(0),
            shown(1),
            shown(2),
            shown(3)
        );
        Ok(())
    }

    /// The interpolation filter: SHARP for skip mode, TIP and refined
    /// blocks, coded per block in switchable frames when the block may
    /// use one, else the frame's.
    pub(super) fn interp_filter(
        &mut self,
        depth: usize,
        (size, skip_mode): (BlockSize, bool),
        inter: &InterRecord,
        has_filter: bool,
    ) -> Result<u8> {
        if skip_mode
            || inter.references[0] == TIP_FRAME
            || inter.refine_mv != 0
            || inter.mode >= InterMode::OpflNearNear
        {
            return Ok(filter_mode::SHARP);
        }
        if self.frame.filter != filter_mode::SWITCHABLE {
            return Ok(self.frame.filter);
        }
        if !has_filter {
            return Ok(filter_mode::REGULAR);
        }
        let context = self.filter_context(size, inter.references);
        let filter = self.symbol(|m| &mut m.interp_filter[context])? as u8;
        let range = self.reader.range();
        trace!(
            self,
            depth, "Post-subpelfilter[ctx={context},{filter}]: r={range}"
        );
        Ok(filter)
    }

    /// The filter context: the spatial neighbours' filters where they
    /// predict from the block's first reference (dav2d `get_filter_ctx`).
    fn filter_context(&self, size: BlockSize, references: [Reference; 2]) -> usize {
        let reference = references[0];
        let compound = usize::from(references[1] != NO_REFERENCE) * COMPOUND_FILTER_CONTEXT;
        let [f0, f1] = self.spatial_neighbours(size).map(|neighbour| {
            neighbour.map_or(SWITCHABLE_FILTERS, |n| {
                let motion = self.neighbour_motion(Some(n));
                if motion[0] == reference || motion[1] == reference {
                    self.neighbour_value(n, |edge| &edge.filter)
                } else {
                    SWITCHABLE_FILTERS
                }
            })
        });
        compound
            + usize::from(if f0 == f1 || f1 == SWITCHABLE_FILTERS {
                f0
            } else if f0 == SWITCHABLE_FILTERS {
                f1
            } else {
                SWITCHABLE_FILTERS
            })
    }
}
