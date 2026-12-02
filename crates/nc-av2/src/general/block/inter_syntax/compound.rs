//! Compound inter syntax: the compound references and their contexts, the
//! compound DRL, the compound residual vectors and refinement flag, and the
//! compound type, wedge and weight.

use super::super::inter_record::{
    CompoundType, EQUAL_WEIGHT, InterMode, InterRecord, MotionMode, NO_REFERENCE, Reference,
    TIP_FRAME,
};
use super::super::size::BlockSize;
use super::super::syntax::Neighbours;
use super::super::{Tile, context};
use super::motion_vectors::joint_scale_residual;
use super::{
    FRAME_PRECISION_EIGHTH, PRECISION_EIGHTH, PRECISION_SIGN_DERIVE_MAX, WEDGE_CENTRED_ANGLES,
    WEDGE_INDICES, WEDGE_MAX_UNITS, WEDGE_QUADRANT_ANGLES, WEDGE_UNCENTRED_ANGLE, WEIGHT_FLAGS,
    WEIGHTS,
};
use crate::general::sample::Av2Sample;
use nc_common::decode::{DecodeError, Result};

impl<T: Av2Sample> Tile<'_, '_, T> {
    /// A compound block's references, mode, residuals and blend; returns
    /// whether it codes an interpolation filter.
    #[allow(clippy::too_many_lines, reason = "dav2d decode_b's compound branch")]
    pub(super) fn compound_syntax(
        &mut self,
        depth: usize,
        size: BlockSize,
        inter: &mut InterRecord,
        neighbours: Neighbours,
        precision_context: &mut u8,
    ) -> Result<bool> {
        let (bw4, bh4) = size.units();
        inter.references = self.compound_references(neighbours)?;
        let range = self.reader.range();
        trace!(
            self,
            depth, "Post-ref[{},{}]: r={range}", inter.references[0], inter.references[1]
        );
        let [r0, r1] = inter.references;
        let refs = self.references;
        let context = self.reference_mode_context(size, inter.references, true);
        let mut mode = if r0 == r1 {
            let mode = InterMode::NearNear as u8
                + self.symbol(|m| &mut m.comp_mode_same_refs[context])? as u8;
            // The same-reference list has no NEWMV_NEARMV.
            mode + u8::from(mode > InterMode::NearNew as u8)
        } else {
            let joint_context =
                usize::from(refs.distance[r0 as usize] != -refs.distance[r1 as usize]);
            if self.bool(|m| &mut m.comp_mode_joint[joint_context])? {
                InterMode::JointNew as u8
            } else {
                InterMode::NearNear as u8 + self.symbol(|m| &mut m.comp_mode[context])? as u8
            }
        };
        let mut coded = mode;
        let optical_flow = refs.optical_flow;
        if optical_flow != 0
            && mode != InterMode::GlobalGlobal as u8
            && bw4.min(bh4) >= 2
            // A reference at the frame's own order counts as future here
            // (AVM v1.0.0 `opfl_allowed_cur_refs_bsize`; dav2d 60c16dad).
            && (refs.distance[r0 as usize] >= 0) != (refs.distance[r1 as usize] >= 0)
            && !refs.scaled(r0 as usize)
            && !refs.scaled(r1 as usize)
        {
            let opfl_context = usize::from(mode > InterMode::NearNear as u8);
            if optical_flow == 2 || self.bool(|m| &mut m.opfl[opfl_context])? {
                mode += 6 - u8::from(mode >= InterMode::GlobalGlobal as u8);
                if optical_flow == 1 {
                    coded = mode;
                }
            }
        }
        let range = self.reader.range();
        trace!(
            self,
            depth, "Post-comp_inter_mode[ctx={context},{coded}]: r={range}"
        );
        inter.mode = InterMode::from_u8(mode).ok_or(DecodeError::Malformed("AV2 compound mode"))?;
        let coded = InterMode::from_u8(coded).ok_or(DecodeError::Malformed("AV2 compound mode"))?;
        let new_mode = matches!(
            inter.mode,
            InterMode::NearNew
                | InterMode::NewNear
                | InterMode::NewNew
                | InterMode::JointNew
                | InterMode::OpflNearNew
                | InterMode::OpflNewNear
                | InterMode::OpflNewNew
                | InterMode::OpflJointNew
        );
        if self.sequence.inter.adaptive_mvd && new_mode {
            let mode_context = match coded {
                InterMode::NewNear => 1,
                InterMode::OpflNearNew => 2,
                InterMode::OpflNewNear => 3,
                InterMode::JointNew => 5,
                InterMode::OpflJointNew => 6,
                InterMode::NewNew => 7,
                InterMode::OpflNewNew => 8,
                _ => 0,
            };
            inter.amvd = self.amvd(depth, neighbours, r0, mode_context)?;
        }
        let joint = matches!(inter.mode, InterMode::JointNew | InterMode::OpflJointNew);
        let mut joint_scale = 0;
        if joint {
            joint_scale = if inter.amvd {
                self.symbol(|m| &mut m.jmvd_amvd_scale)?
            } else {
                self.symbol(|m| &mut m.jmvd_scale)?
            };
            let range = self.reader.range();
            trace!(
                self,
                depth, "Post-jmvd_scale_mode[{joint_scale}]: r={range}"
            );
        }
        if coded == InterMode::NewNew
            && bw4.min(bh4) > 1
            && !self.frame.force_integer_mv
            && r0 != r1
            && self.frame.optical_flow != 2
            && self.frame.motion_modes.mask & (1 << MotionMode::WarpCausal as u8) != 0
            && self.neighbours_use(size, r0)
            && self.neighbours_use(size, r1)
        {
            let [x1, x2] = self.neighbour_motion_modes(size);
            let causal = MotionMode::WarpCausal as u8;
            let warp_context = usize::from(x1 >= causal || x2 >= causal)
                + usize::from(x1 == causal)
                + usize::from(x2 == causal);
            if self.bool(|m| &mut m.warp_causal[warp_context])? {
                inter.motion_mode = MotionMode::WarpCausal;
            }
            let range = self.reader.range();
            trace!(
                self,
                depth, "Post-comp_newmv_warp[{}]: r={range}", inter.motion_mode as u8
            );
        }
        if inter.mode != InterMode::GlobalGlobal {
            self.compound_drl(depth, inter, coded, context)?;
        }
        let precision = self.mv_precision(depth, size, inter, new_mode, precision_context)?;
        inter.precision = [precision; 2];
        if inter.mode != InterMode::GlobalGlobal {
            self.compound_residuals(depth, inter, precision, joint_scale)?;
        }
        let refine = self.refine_mv_flag(depth, size, inter, coded)?;
        inter.refine_mv = refine;
        inter.compound = CompoundType::Average;
        if coded <= InterMode::JointNew
            && refine != 1
            && !(coded == InterMode::JointNew && inter.amvd)
            && self.sequence.inter.masked_compound
            && bw4.min(bh4) >= 2
        {
            self.compound_type(depth, size, inter, coded, neighbours)?;
        }
        inter.weight = EQUAL_WEIGHT;
        if refine == 0
            && joint_scale == 0
            && self.sequence.inter.cwp
            && inter.compound == CompoundType::Average
            && matches!(coded, InterMode::NearNear | InterMode::JointNew)
        {
            self.compound_weight(depth, inter, coded)?;
        }
        Ok(inter.mode <= InterMode::JointNew
            && inter.refine_mv == 0
            && inter.motion_mode == MotionMode::Translation
            && (inter.mode != InterMode::GlobalGlobal || bw4.min(bh4) == 1))
    }

    /// A compound block's two references (dav2d `decode_b`'s compound
    /// reference loop): flags per rank, a pair of one reference twice in
    /// sequences that allow it.
    fn compound_references(&mut self, neighbours: Neighbours) -> Result<[Reference; 2]> {
        let count = self.references.count as i32;
        if count <= 1 {
            return Ok([0, 0]);
        }
        let same = i32::from(self.sequence.references.same_reference_compounds);
        let (counts, mut remaining) = self.reference_counts(neighbours);
        let mut references = [0; 2];
        let mut n = 0;
        let mut maybe_same = same != 0;
        let mut direction = false;
        let mut i: i32 = 0;
        while i < count + n - 2 + i32::from(maybe_same) {
            let current = counts[(i + 1) as usize];
            remaining -= current;
            let rank = i as usize;
            let bit = if n == 0 && (i == 2 || (i >= count - 2 && i + 1 >= same)) {
                true
            } else {
                let context = (current - remaining + 1).clamp(0, 2) as usize;
                if n == 0 {
                    self.bool(|m| &mut m.comp0_ref[context][rank])?
                } else {
                    let side = usize::from(direction ^ self.references.future[rank]);
                    self.bool(|m| &mut m.comp1_ref[context][side][rank])?
                }
            };
            if bit {
                references[n as usize] = i as Reference;
                n += 1;
                if n == 2 {
                    break;
                }
                direction = self.references.future[rank];
            }
            if maybe_same {
                maybe_same = !bit && i + 1 < same;
                if bit {
                    i -= 1;
                    remaining += current;
                }
            }
            i += 1;
        }
        if n < 2 {
            references[1] = (count - 1) as Reference;
            if n == 0 {
                references[0] = (count - 1 - i32::from(same < count)) as Reference;
            }
        }
        Ok(references)
    }

    /// The mode and DRL context of a block's references: how many of the
    /// above and left neighbours (near and far) share them, and whether
    /// any coded a residual (dav2d `get_snglref_ctx`, `get_compref_ctx`).
    pub(super) fn reference_mode_context(
        &self,
        size: BlockSize,
        references: [Reference; 2],
        compound: bool,
    ) -> usize {
        use InterMode::{
            JointNew, NearNew, New, NewNear, NewNew, OpflJointNew, OpflNearNew, OpflNewNear,
            OpflNewNew,
        };
        let (bw4, bh4) = size.units();
        let b = self.bounds;
        let have_top = self.row > b.row_start;
        let have_left = self.column > b.column_start;
        let have_top_right = self.column + bw4 <= b.column_end;
        let have_bottom_left = self.row + bh4 <= b.row_end;
        let tip = self.frame.tip.references.map(|r| r as Reference);
        let in_modes = |mode: u8, modes: &[InterMode]| modes.iter().any(|&m| m as u8 == mode);
        let first_new = [
            New,
            NewNear,
            NewNew,
            JointNew,
            OpflNewNear,
            OpflNewNew,
            OpflJointNew,
        ];
        // The joint modes are missing here (AVM `compound_ref1_mode`).
        let second_new = [NearNew, NewNew, OpflNearNew, OpflNewNew];
        let any_new = [
            New,
            NearNew,
            NewNear,
            NewNew,
            JointNew,
            OpflNearNew,
            OpflNewNear,
            OpflNewNew,
            OpflJointNew,
        ];
        let mut new = false;
        let mut count = |edge: &context::Edge, index: usize| -> bool {
            let r = [
                edge.reference[0][index] as i8,
                edge.reference[1][index] as i8,
            ];
            let mode = edge.mode[index];
            if compound {
                if r[0] == TIP_FRAME && tip == references {
                    new |= mode == New as u8;
                    true
                } else if r == references {
                    new |= in_modes(mode, &any_new);
                    true
                } else {
                    false
                }
            } else if r[0] == references[0] {
                new |= in_modes(mode, &first_new);
                true
            } else if r[1] == references[0] {
                new |= in_modes(mode, &second_new);
                true
            } else {
                false
            }
        };
        let column = self.column as usize;
        let left = context::left_index(self.row);
        let mut above = false;
        if have_top {
            above |= count(&self.contexts.above, column);
            if have_top_right {
                above |= count(&self.contexts.above, column + bw4 as usize - 1);
            }
        }
        let mut beside = false;
        if have_left {
            beside |= count(&self.contexts.left, left);
            if have_bottom_left {
                beside |= count(&self.contexts.left, left + bh4 as usize - 1);
            }
        }
        usize::from(beside) + usize::from(above) + 2 * usize::from(new)
    }

    /// A compound block's DRL indices: one per reference for `NEAR_NEAR`
    /// and `NEAR_NEW`, the second after the first for one reference twice.
    fn compound_drl(
        &mut self,
        depth: usize,
        inter: &mut InterRecord,
        coded: InterMode,
        mode_context: usize,
    ) -> Result<()> {
        let indices = 1 + usize::from(coded <= InterMode::NearNew);
        let max_drl_bits = self.frame.max_drl_bits;
        let (mut n, mut context) = (0, 0);
        for r in 0..indices {
            while n < max_drl_bits && self.bool(|m| &mut m.drl[context][mode_context])? {
                n += 1;
                context += usize::from(context < 2);
            }
            inter.drl[r] = n;
            n = if coded == InterMode::NearNear && inter.references[0] == inter.references[1] {
                inter.drl[0] + u8::from(inter.drl[0] < max_drl_bits)
            } else {
                0
            };
            context = usize::from(n.min(2));
        }
        if indices == 1 {
            inter.drl[1] = inter.drl[0];
        }
        let range = self.reader.range();
        trace!(
            self,
            depth, "Post-drl[{},{}]: r={range}", inter.drl[0], inter.drl[1]
        );
        Ok(())
    }

    /// A compound block's residuals: each NEW reference's, signs coded or
    /// derived from their sum; a joint mode codes the nearer reference's
    /// and projects it to the other (dav2d `decode_b`).
    fn compound_residuals(
        &mut self,
        depth: usize,
        inter: &mut InterRecord,
        precision: u8,
        joint_scale: usize,
    ) -> Result<()> {
        let joint = matches!(inter.mode, InterMode::JointNew | InterMode::OpflJointNew);
        let [r0, r1] = inter.references.map(|r| r as usize);
        let refs = self.references;
        let (mut start, mut end) = (0, 2);
        let mut distances = [0_i32; 2];
        if joint {
            distances = [
                i32::from(refs.abs_distance[r0]),
                i32::from(refs.abs_distance[r1]),
            ];
            start = usize::from(distances[0] < distances[1]);
            if refs.future[r0] != refs.future[r1] {
                distances[1 - start] = -distances[1 - start];
            }
            end = start + 1;
        }
        let modes = inter.mode.per_reference();
        let (mut sum, mut nonzero) = (0, 0);
        for (n, &mode) in modes.iter().enumerate().take(end).skip(start) {
            if mode != InterMode::New {
                continue;
            }
            if inter.amvd {
                inter.residual[n] = self.amvd_residual()?;
            } else {
                let mv = self.mv_residual(precision)?;
                sum += mv.y + mv.x;
                nonzero += i32::from(mv.y != 0) + i32::from(mv.x != 0);
                inter.residual[n] = mv;
            }
        }
        if matches!(inter.mode, InterMode::NearNear | InterMode::OpflNearNear) {
            return Ok(());
        }
        let derive = self.sequence.inter.mvd_sign_derivation
            && inter.drl == [0, 0]
            && nonzero >= 3 * (end - start) as i32 - 2
            && !self.frame.screen_content
            && self.frame.mv_precision != FRAME_PRECISION_EIGHTH
            && precision < PRECISION_SIGN_DERIVE_MAX
            && matches!(
                inter.mode,
                InterMode::NewNew
                    | InterMode::OpflNewNew
                    | InterMode::JointNew
                    | InterMode::OpflJointNew
            )
            && inter.motion_mode == MotionMode::Translation;
        let derived_at = if derive { nonzero } else { -1 };
        let parity = (sum >> (PRECISION_EIGHTH - precision)) & 1 != 0;
        let mut seen = 0;
        for (n, &mode) in modes.iter().enumerate().take(end).skip(start) {
            if mode != InterMode::New {
                continue;
            }
            let mut mv = inter.residual[n];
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
            inter.residual[n] = mv;
            let range = self.reader.range();
            trace!(
                self,
                depth, "Post-mvdiff[{n},y:{},x:{}]: r={range}", mv.y, mv.x
            );
        }
        if joint {
            // The reference not coded takes the coded one's residual,
            // scaled by their distances, at eighth samples.
            let other = end & 1;
            let coded = 1 - other;
            inter.precision[other] = PRECISION_EIGHTH;
            inter.precision[coded] = precision;
            let mut mv = inter.residual[coded]
                .project(distances[other].clamp(-31, 31), distances[coded].min(31));
            joint_scale_residual(&mut mv, inter.amvd, joint_scale);
            inter.residual[other] = mv;
        }
        Ok(())
    }

    /// `refine_mv`: decoder-side MV refinement of a compound block whose
    /// references lie equally far on both sides (2: implied).
    fn refine_mv_flag(
        &mut self,
        depth: usize,
        size: BlockSize,
        inter: &InterRecord,
        coded: InterMode,
    ) -> Result<u8> {
        let (bw4, bh4) = size.units();
        let refs = self.references;
        let [r0, r1] = inter.references.map(|r| r as usize);
        let switchable_new = refs.optical_flow == 1
            && matches!(
                inter.mode,
                InterMode::NearNew | InterMode::NewNear | InterMode::NewNew | InterMode::JointNew
            );
        // Only translation: a warped compound block neither signals nor
        // implies it (AVM v1.0.0 `is_refinemv_allowed`; dav2d 5bf33c8f).
        if !refs.refine_mv
            || inter.motion_mode != MotionMode::Translation
            || bw4.min(bh4) < 2
            || bw4 * bh4 <= 4
            || inter.mode == InterMode::GlobalGlobal
            || refs.distance[r0] != -refs.distance[r1]
            || refs.distance[r0] == 0
            || refs.scaled(r0)
            || refs.scaled(r1)
            || switchable_new
        {
            return Ok(0);
        }
        if matches!(
            coded,
            InterMode::NearNear | InterMode::OpflNearNear | InterMode::OpflJointNew
        ) {
            return Ok(2);
        }
        let context = coded as usize - InterMode::NearNear as usize;
        let refine = self.bool(|m| &mut m.refine_mv[context])?;
        let range = self.reader.range();
        trace!(
            self,
            depth,
            "Post-refinemv[ctx={},{}]: r={range}",
            context + 1,
            u8::from(refine)
        );
        Ok(u8::from(refine))
    }

    /// The compound blend: a wedge or difference mask, or the average.
    fn compound_type(
        &mut self,
        depth: usize,
        size: BlockSize,
        inter: &mut InterRecord,
        coded: InterMode,
        neighbours: Neighbours,
    ) -> Result<()> {
        let (bw4, bh4) = size.units();
        let refs = self.references;
        let furthest = refs.furthest_future.map_or(-2, |rank| rank as Reference);
        let side_context = |tile: &Self, n: usize| -> usize {
            if n >= neighbours.count {
                return 0;
            }
            let neighbour = neighbours.at[n].expect("a counted neighbour");
            let motion = tile.neighbour_motion(Some(neighbour));
            if motion[1] == NO_REFERENCE {
                usize::from(motion[0] == furthest) * 2
            } else {
                usize::from(
                    tile.neighbour_value(neighbour, |edge| &edge.comp_type)
                        > CompoundType::Average as u8,
                )
            }
        };
        let (c0, c1) = (side_context(self, 0), side_context(self, 1));
        let [r0, r1] = inter.references.map(|r| r as usize);
        let context = c0
            + c1
            + usize::from(c0 != 0 && c1 != 0)
            + usize::from(refs.abs_distance[r0] == refs.abs_distance[r1]) * 6;
        let masked = self.bool(|m| &mut m.comp_type_masked[context])?;
        let mut value = -1;
        let mut wedge_sign = -1;
        if masked {
            inter.mode = coded;
            if bw4.max(bh4) <= WEDGE_MAX_UNITS && !self.bool(|m| &mut m.comp_type_weighted)? {
                inter.compound = CompoundType::Wedge;
                inter.wedge_index = self.wedge_index()?;
                inter.wedge_sign = self.bypass()?;
                value = i32::from(inter.wedge_index);
                wedge_sign = i32::from(inter.wedge_sign);
            } else {
                inter.compound = CompoundType::Difference;
                inter.mask_sign = self.bypass()?;
                value = i32::from(inter.mask_sign);
            }
        }
        let range = self.reader.range();
        let letter = ['?', 'w', 'm'][inter.compound as usize - 1];
        trace!(
            self,
            depth,
            "Post-comp_inter_type[ctx={context},{},{letter}={value}|{wedge_sign}]: r={range}",
            inter.compound as u8 - 1
        );
        Ok(())
    }

    /// A wedge index: quadrant, angle, distance (dav2d `read_wedge_idx`).
    pub(super) fn wedge_index(&mut self) -> Result<i8> {
        let quadrant = self.symbol(|m| &mut m.wedge_quad)?;
        let angle =
            WEDGE_QUADRANT_ANGLES * quadrant + self.symbol(|m| &mut m.wedge_angle[quadrant])?;
        let distance = if !WEDGE_CENTRED_ANGLES.contains(&angle) || angle == WEDGE_UNCENTRED_ANGLE {
            1 + self.symbol(|m| &mut m.wedge_dist2)?
        } else {
            self.symbol(|m| &mut m.wedge_dist)?
        };
        Ok(WEDGE_INDICES[angle][distance])
    }

    /// The compound weight of a `NEAR_NEAR` or `JOINT_NEW` average.
    fn compound_weight(
        &mut self,
        depth: usize,
        inter: &mut InterRecord,
        coded: InterMode,
    ) -> Result<()> {
        let mut index = 0;
        while index < WEIGHT_FLAGS && self.bool(|m| &mut m.cwp[index])? {
            index += 1;
        }
        let [r0, r1] = inter.references.map(|r| r as usize);
        // References at the frame's own order are on neither side (AVM
        // v1.0.0 `get_cwp_coding_idx`; dav2d 8a2ac4af).
        let [d0, d1] = [r0, r1].map(|r| self.references.distance[r]);
        let one_side = usize::from((d0 > 0 && d1 > 0) || (d0 < 0 && d1 < 0));
        inter.weight = WEIGHTS[one_side][index];
        if coded != inter.mode && inter.weight != EQUAL_WEIGHT {
            // Optical flow in every block, which a weight turns off.
            inter.mode = coded;
            inter.refine_mv = 0;
        }
        let range = self.reader.range();
        trace!(
            self,
            depth, "Post-compweightpred_idx[{}]: r={range}", inter.weight
        );
        Ok(())
    }
}
