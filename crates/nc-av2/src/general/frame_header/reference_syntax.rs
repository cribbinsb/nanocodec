//! The frame header's reference syntax: order hint and primary reference,
//! refresh flags, the reference map and its ranking, and the context
//! sources.

use super::super::references;
use super::super::references::{Current, MAX_REFERENCES, SlotInfo};
use super::{FrameHeader, FrameType, MAX_ORDER, Parser, SMALL_INDEX_BITS, obu_type};
use nc_common::decode::{DecodeError, Result};

impl Parser<'_, '_, '_, '_> {
    /// `frame_size_override_flag`, the order hint (unwrapped into display
    /// order past the latest shown reference) and the primary reference.
    pub(super) fn order_and_primary(&mut self, header: &mut FrameHeader) -> Result<()> {
        if self.sequence().single_picture {
            return Ok(());
        }
        header.frame_size_override =
            header.frame_type == FrameType::Switch || self.bits.read_bit()?;
        let order_hint_bits = u32::from(self.sequence().inter.order_hint_bits);
        header.order_hint = self.bits.read_bits(order_hint_bits)? as u16;
        let latest = self
            .context
            .slots
            .iter()
            .flatten()
            .filter(|held| held.header.is_shown())
            .map(|held| held.header.order)
            .max()
            .unwrap_or(0);
        let range = 1_u32 << order_hint_bits;
        let half = range >> 1;
        let mut order = u32::from(header.order_hint);
        // Closed-loop key frames and restricted switch frames take the
        // coded hint as it is: they drop the references it would be
        // unwrapped against (AVM v1.0.0 `get_disp_order_hint`; dav2d
        // 236742f2).
        let as_coded = header.obu_type == obu_type::CLOSED_LOOP_KEY
            || (header.frame_type == FrameType::Switch && header.restricted_prediction_switch);
        if !as_coded && latest >= order && latest - order >= half {
            order += (latest - order + half) & !(range - 1);
        }
        if order >= MAX_ORDER {
            return Err(DecodeError::Malformed("AV2 display order"));
        }
        header.order = order;
        if header.frame_type == FrameType::Inter {
            header.primary_signalled = self.bits.read_bit()?;
            if !matches!(header.obu_type, obu_type::LEADING_TIP | obu_type::TIP) {
                header.no_cross_frame_context = self.bits.read_bit()?;
            }
            if header.primary_signalled {
                header.primary_reference =
                    primary_rank(self.bits.read_bits(SMALL_INDEX_BITS)? as u8);
            }
        }
        self.checkpoint("post-frame_size_override_flag");
        Ok(())
    }

    /// `refresh_frame_flags`, in its short or full form.
    pub(super) fn refresh(&mut self, header: &mut FrameHeader) -> Result<()> {
        let sequence = self.sequence();
        let slots = sequence.references.slots;
        let all = u16::MAX >> (16 - u32::from(slots));
        let slot_bits = sequence.references.slot_bits();
        let short = sequence.references.short_refresh_flags;
        let kind = header.obu_type;
        let layered = sequence.max_embedded_layer != 0;
        header.refresh = if kind == obu_type::CLOSED_LOOP_KEY && !layered {
            all
        } else if matches!(kind, obu_type::OPEN_LOOP_KEY | obu_type::CLOSED_LOOP_KEY) {
            // Key frames of layered sequences name their slots (AVM
            // `read_uncompressed_header`; dav2d after 237229e).
            if short {
                1 << self.bits.read_bits(slot_bits)?
            } else {
                self.bits.read_bits(u32::from(slots))? as u16
            }
        } else if header.frame_type != FrameType::Switch && short {
            if self.bits.read_bit()? {
                let slot = self.bits.read_bits(slot_bits)?;
                if slot >= u32::from(slots) {
                    return Err(DecodeError::Malformed("AV2 refreshed slot"));
                }
                1 << slot
            } else {
                0
            }
        } else {
            self.bits.read_bits(u32::from(slots))? as u16
        };
        self.checkpoint("post-refresh_frame_flags");
        Ok(())
    }

    /// The references of an inter or switch frame: named, or ranked from
    /// the slots (again with the frame size once it is known).
    pub(super) fn reference_map(&mut self, header: &mut FrameHeader) -> Result<()> {
        let sequence = self.sequence();
        header.explicit_references = header.obu_type != obu_type::BRIDGE
            && (header.frame_type == FrameType::Switch
                || (sequence.references.explicit_map && self.bits.read_bit()?));
        if header.explicit_references {
            let count = self.bits.read_bits(SMALL_INDEX_BITS)? as u8;
            if usize::from(count) > MAX_REFERENCES.min(usize::from(sequence.references.slots)) {
                return Err(DecodeError::Malformed("AV2 reference count"));
            }
            for reference in header.references.iter_mut().take(usize::from(count)) {
                let slot = self.bits.read_bits(sequence.references.slot_bits())? as u8;
                if slot >= sequence.references.slots {
                    return Err(DecodeError::Malformed("AV2 reference slot"));
                }
                *reference = slot;
            }
            header.reference_count = count;
        } else {
            self.rank_references(header, None);
        }
        if header.reference_count == 0 {
            return Err(DecodeError::Malformed("AV2 inter frame without references"));
        }
        for rank in 0..header.reference_count {
            let order = self.reference(header, rank)?.order;
            let difference = self.order_difference(header.order, order);
            header.has_future_references |= difference < 0;
            header.has_past_references |= difference > 0;
        }
        self.checkpoint("post-refs");
        Ok(())
    }

    /// Rank the slots for an implicitly referenced frame (dav2d
    /// `get_ref_frames`), with the frame size when known.
    pub(super) fn rank_references(&self, header: &mut FrameHeader, size: Option<(u32, u32)>) {
        let sequence = self.sequence();
        // Only the layers the frame's layers depend on rank (AVM
        // `is_tlayer_scalable_and_dependent`, `is_mlayer_scalable_and_dependent`).
        let embedded = usize::from(header.embedded_layer);
        let temporal = sequence.temporal_dependencies[embedded][usize::from(header.temporal_layer)];
        let embedded_dependencies = sequence.embedded_dependencies[embedded];
        let infos: Vec<Option<SlotInfo>> = self
            .context
            .slots
            .iter()
            .map(|held| held.as_ref().map(|held| held.header.slot_info(held.frame)))
            .collect();
        let (ranked, count) = references::rank(
            &infos,
            Current {
                order: header.order,
                embedded_layer: header.embedded_layer,
                layer_masks: (temporal, embedded_dependencies),
                size,
            },
        );
        header.references = ranked;
        header.reference_count = count as u8;
    }

    /// The primary and secondary context references of an inter frame: the
    /// derived ones, unless the frame signals its primary (dav2d
    /// `derive_pri_sec_ref`).
    pub(super) fn set_context_sources(&self, header: &mut FrameHeader) -> Result<()> {
        let (primary, secondary) = self.context_sources(header)?;
        if !header.primary_signalled || primary.is_none() {
            header.primary_reference = primary;
        } else if header
            .primary_reference
            .is_some_and(|rank| rank >= header.reference_count)
        {
            return Err(DecodeError::Malformed("AV2 primary reference"));
        }
        header.secondary_reference = header.primary_reference.and_then(|chosen| {
            if secondary == Some(chosen) {
                primary
            } else {
                secondary
            }
        });
        Ok(())
    }

    /// The inter frames nearest in quantizer, then in order, among the
    /// references (dav2d `derive_pri_sec_ref`).
    pub(super) fn context_sources(&self, header: &FrameHeader) -> Result<(Option<u8>, Option<u8>)> {
        let mut infos = [None; MAX_REFERENCES];
        for rank in 0..header.reference_count {
            infos[usize::from(rank)] = Some(self.reference(header, rank)?.slot_info(0));
        }
        Ok(references::context_sources(
            &infos[..usize::from(header.reference_count)],
            header.quantizer.base,
            header.order,
        ))
    }
}

/// `primary_ref_frame` as a rank: 7 is none.
fn primary_rank(coded: u8) -> Option<u8> {
    (coded != PRIMARY_REF_NONE).then_some(coded)
}

/// `primary_ref_frame` value meaning none (AVM `PRIMARY_REF_NONE`).
const PRIMARY_REF_NONE: u8 = 7;
