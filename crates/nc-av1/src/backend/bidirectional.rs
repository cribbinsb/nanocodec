//! Blocks that average two references, and pictures with one on each side
//! (`crate::display_order`): the block's compound vector list, skip mode, and the
//! picture's order syntax and entropy context.

use super::mode_syntax::{comp_ref_bits, compound_inter_mode_bits, intra_inter_context};
use super::prediction::CompoundPrediction;
use super::{Av1Backend, CurrentCompound, MAX_NEAR_INDEX, to_engine_mv, valid_av1_mv};
use crate::display_order::{FrameOrder, write_show_header};
use crate::modeinfo::{Av1Mv, BlockMode, ModeInfo};
use crate::mvref::find_compound_mv_stack;
use crate::obu::{FrameKind, reference_slots};
use nc_encoder::{Block, Mv, ReferenceChoice};

impl Av1Backend {
    /// Take the place in display order of the picture shown `index`-th, once
    /// its references are known. The layers of a spatial unit are one instant's, so
    /// they share its order hint.
    pub(super) fn start_order(&mut self, index: u64) {
        let index = self
            .spatial
            .as_ref()
            .map_or(index, |sp| sp.current_layer.display_index);
        let select = self.frame_reference_select();
        let context = self.context_slot();
        let references = &self.references;
        let Some(order) = self.order.as_mut() else {
            return;
        };
        order.start_frame(index);
        if select {
            let slots = reference_slots(
                references.reference.slot,
                references.secondary.map(|link| link.slot),
                context,
            );
            // Skip mode is used where its two references are the pair blocks
            // average, `LAST_FRAME` and `LAST2_FRAME` (positions 0 and 1).
            order.skip_mode = order
                .skip_mode_references(&slots)
                .map(|pair| pair == (0, 1) && references.secondary_follows());
        }
        self.start_motion_field();
    }

    /// The order syntax of the picture's header.
    pub(super) fn order_syntax(&self) -> Option<FrameOrder> {
        self.order.as_ref().map(|order| FrameOrder {
            hint: order.current(),
            shown_later: self.references.shown_later(),
            motion_field: self.uses_motion_field(),
            skip_mode: order.skip_mode,
        })
    }

    /// The header that shows the hidden anchor, the last picture coded
    /// (`crate::display_order`): it ends the anchor's unit where the picture
    /// between is dropped, and shows each layer of a spatial stream.
    pub(super) fn show_anchor(&self) -> Vec<u8> {
        let anchor = &self.references;
        debug_assert!(anchor.shown_later());
        let slot = anchor.refresh.0.trailing_zeros() as usize;
        let id = self.frame_ids.as_ref();
        let id = id.map(|ids| ids.syntax(FrameKind::Inter, slot, None, None));
        let layer = match &self.spatial {
            Some(sp) => Some((sp.current_layer.temporal_id, sp.current_layer.spatial_id)),
            None => (self.temporal_layers > 1).then_some((anchor.temporal_id(), 0)),
        };
        let mut header = Vec::new();
        write_show_header(&mut header, slot, layer, id);
        header
    }

    /// Whether the frame's two references lie on different sides of it
    /// (`RefFrameSignBias` differs, AV1 §5.9.2).
    pub(super) fn references_opposed(&self) -> bool {
        let Some((order, second)) = self.order.as_ref().zip(self.references.secondary) else {
            return false;
        };
        order.follows(second.slot) != order.follows(self.references.reference.slot)
    }

    /// Whether the frame's blocks code `skip_mode`.
    fn has_skip_mode(&self) -> bool {
        self.order
            .as_ref()
            .is_some_and(|order| order.skip_mode == Some(true))
    }

    /// The slot whose saved CDFs an inter frame loads (`primary_ref_frame`,
    /// AV1 §5.9.2) when not its primary reference's: the context chain's,
    /// else the following anchor's for a picture between two. That anchor
    /// started from the preceding one's CDFs and adapted them to the scene as it
    /// is now, so they are the same statistics, one picture fresher.
    pub(super) fn context_slot(&self) -> Option<usize> {
        let references = &self.references;
        let following = references
            .secondary
            .filter(|_| references.secondary_follows());
        references.context.load.or(following).map(|link| link.slot)
    }

    /// The compound list of `block` and the bits of choosing its two
    /// references, built once per block and kept until the block is coded.
    pub(super) fn compound_for(&mut self, block: &Block) -> CurrentCompound {
        if let Some(current) = self.lists.compound.filter(|c| c.block == *block) {
            return current;
        }
        let stack = find_compound_mv_stack(
            &self.grids.mode_info,
            block.x,
            block.y,
            block.log2_size(),
            self.references_opposed(),
            self.frame_motion(),
        );
        let (above, left) = self.neighbours(block);
        let reference_bits = self.cdfs.intra_inter[intra_inter_context(above, left)].bits(1)
            + comp_ref_bits(&self.cdfs, above, left);
        let skip_mode_bits = self
            .has_skip_mode()
            .then(|| self.cdfs.skip_mode[skip_mode_context(above, left)].bits(1));
        *self.lists.compound.insert(CurrentCompound {
            block: *block,
            stack,
            reference_bits,
            skip_mode_bits,
        })
    }

    /// Bits of averaging `block` from the two references at the vector pair
    /// `mvs`. The list's first pair costs what skip mode does where the frame
    /// has it: most blocks between two pictures leave no residual, and one that
    /// does then pays more than it was ranked at. Against ranking it at its
    /// full mode bits: fixed QP, medium, 5 clips J -0.28 %, instructions
    /// +0.2 %.
    pub(super) fn pair_bits(&mut self, block: &Block, mvs: (Mv, Mv)) -> f32 {
        let (Some(first), Some(second)) = (valid_av1_mv(mvs.0), valid_av1_mv(mvs.1)) else {
            return f32::INFINITY;
        };
        let pair = [first, second];
        let current = self.compound_for(block);
        let coded =
            || current.reference_bits + compound_inter_mode_bits(&self.cdfs, &current.stack, pair);
        match current.skip_mode_bits {
            Some(bits) if pair == current.stack.vector(0) => bits.min(coded()),
            _ => coded(),
        }
    }

    /// The first pairs of `block`'s compound list, what `NEAREST_NEARESTMV` (or
    /// skip mode) and `NEAR_NEARMV` name, and the zero pair.
    pub(super) fn listed_pairs(&mut self, block: &Block, out: &mut Vec<(Mv, ReferenceChoice)>) {
        let near_count = (self.params.near_count as usize).min(MAX_NEAR_INDEX);
        let stack = self.compound_for(block).stack;
        let listed = &stack.mvs[..stack.count.min(1 + near_count)];
        let zero = (!listed.contains(&[Av1Mv::ZERO; 2])).then_some([Av1Mv::ZERO; 2]);
        for &[first, second] in listed.iter().chain(&zero) {
            let secondary_mv = to_engine_mv(second);
            out.push((
                to_engine_mv(first),
                ReferenceChoice::Compound { secondary_mv },
            ));
        }
    }

    /// Code `skip_mode` (AV1 §5.11.10) where the frame has it, and say whether the
    /// block takes it: it averages the first pair of its list and has no
    /// residual, which the one symbol then says in full.
    pub(super) fn write_skip_mode(
        &mut self,
        block: &Block,
        compound: Option<&CompoundPrediction<'_>>,
        skip: bool,
        (above, left): (Option<ModeInfo>, Option<ModeInfo>),
    ) -> bool {
        if !self.has_skip_mode() {
            return false;
        }
        debug_assert_eq!(self.kind, FrameKind::Inter);
        let taken = skip
            && compound.is_some_and(|pair| pair.mvs == self.compound_for(block).stack.vector(0));
        self.writer.write_bool(
            taken,
            &mut self.cdfs.skip_mode[skip_mode_context(above, left)],
        );
        taken
    }
}

/// Context of `skip_mode` (AV1 §8.3.2): the neighbours coded in it.
fn skip_mode_context(above: Option<ModeInfo>, left: Option<ModeInfo>) -> usize {
    [above, left]
        .into_iter()
        .flatten()
        .filter(|cell| cell.mode == BlockMode::SkipMode)
        .count()
}
