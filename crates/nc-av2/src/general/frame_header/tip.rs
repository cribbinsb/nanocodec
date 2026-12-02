//! Motion fields and temporal interpolated prediction (TIP) in the frame
//! header: optical flow, TIP parameters, references and TIP frames.

use super::super::references;
use super::super::references::MAX_REFERENCES;
use super::super::tiles::TileLayout;
use super::{
    FrameHeader, FrameType, OPTICAL_FLOW_PER_FRAME, Parser, SMALLEST_SUPERBLOCK_LOG2, TIP_MV_BITS,
    TIP_WEIGHT_BITS, filter_mode, obu_type,
};
use nc_common::decode::{DecodeError, Result};

impl Parser<'_, '_, '_, '_> {
    /// Temporal motion fields, optical flow and TIP.
    pub(super) fn motion_fields_and_tip(&mut self, header: &mut FrameHeader) -> Result<()> {
        let sequence = self.sequence();
        let inter = sequence.inter;
        if inter.motion_fields && header.frame_type == FrameType::Inter {
            header.use_motion_fields = self.bits.read_bit()?;
        }
        header.motion_field_step = 1 + u8::from(
            header.use_motion_fields
                && header.reference_count > 1
                && sequence.partition.superblock_log2 > SMALLEST_SUPERBLOCK_LOG2
                && self.bits.read_bit()?,
        );
        self.checkpoint("post-refmvbits");
        header.tip.filter = filter_mode::SHARP;
        let tip_frame = matches!(header.obu_type, obu_type::TIP | obu_type::LEADING_TIP);
        if inter.tip != 0 && header.reference_count > 1 && header.use_motion_fields {
            if tip_frame {
                header.tip.mode = 2;
                header.optical_flow = 2 * u8::from(inter.optical_flow != 0 && inter.tip_refine_mv);
            } else {
                header.tip.mode = u8::from(self.bits.read_bit()?);
                header.optical_flow = self.optical_flow()?;
            }
            if header.tip.mode != 0 {
                self.tip_parameters(header)?;
            }
            header.tip.references = self.tip_references(header)?;
        } else {
            header.optical_flow = self.optical_flow()?;
        }
        self.checkpoint("post-refinemv-tip");
        Ok(())
    }

    /// The frame's optical-flow refinement: the sequence's, or coded when
    /// the sequence leaves it to frames.
    fn optical_flow(&mut self) -> Result<u8> {
        let sequence_mode = self.sequence().inter.optical_flow;
        if sequence_mode < OPTICAL_FLOW_PER_FRAME {
            return Ok(sequence_mode);
        }
        Ok(if self.bits.read_bit()? {
            1
        } else {
            2 * u8::from(self.bits.read_bit()?)
        })
    }

    /// Hole filling, the global weight and, for TIP frames, the motion
    /// offset and filter.
    fn tip_parameters(&mut self, header: &mut FrameHeader) -> Result<()> {
        let inter = self.sequence().inter;
        if inter.tip_hole_fill {
            header.tip.hole_fill = self.bits.read_bit()?;
        }
        let both_sides = header.has_future_references && header.has_past_references;
        let refined = inter.tip_refine_mv && (inter.optical_flow != 0 || inter.refine_mv);
        if !both_sides || !refined {
            header.tip.global_weight = self.bits.read_bits(TIP_WEIGHT_BITS)? as u8;
        }
        if header.tip.mode == 2 {
            if !self.bits.read_bit()? {
                let mut row = self.bits.read_bits(TIP_MV_BITS)? as i8;
                let mut column = self.bits.read_bits(TIP_MV_BITS)? as i8;
                if row != 0 && self.bits.read_bit()? {
                    row = -row;
                }
                if column != 0 && self.bits.read_bit()? {
                    column = -column;
                }
                header.tip.motion = (row, column);
            }
            // Sharp, else regular or smooth.
            let sharp = self.bits.read_bit()?;
            header.tip.filter = match (sharp, sharp || self.bits.read_bit()?) {
                (true, _) => filter_mode::SHARP,
                (false, true) => filter_mode::REGULAR,
                (false, false) => filter_mode::SMOOTH,
            };
        }
        Ok(())
    }

    /// The two references TIP interpolates between: the nearest past and
    /// the next one when there are references on both sides, else the two
    /// nearest past, else the first two (dav2d `find_tip_ref_frames`).
    fn tip_references(&self, header: &FrameHeader) -> Result<[u8; 2]> {
        let count = usize::from(header.reference_count);
        if count == 1 {
            return Ok([0, 0]);
        }
        let mut distances = [0_i32; MAX_REFERENCES];
        for (rank, distance) in distances.iter_mut().enumerate().take(count) {
            let order = self.reference(header, rank as u8)?.order;
            *distance = self.order_difference(order, header.order);
        }
        // Ranks by distance, in dav2d's order for equal distances.
        let order = references::swap_insertion_order(count, |a, b| distances[a] < distances[b]);
        let past = distances[..count].iter().filter(|&&d| d < 0).count();
        let future = distances[..count].iter().any(|&d| d > 0);
        // References at the current order count on neither side (dav2d
        // 8f30abf3; AVM v1.0.0 `av2_setup_motion_field`).
        Ok(if past > 0 && future {
            [order[past - 1], order[past]]
        } else if past >= 2 {
            [order[past - 1], order[past - 2]]
        } else {
            [order[0], order[1]]
        }
        .map(|rank| rank as u8))
    }

    /// The rest of a TIP frame: sub-PU deblocking, its quantizer, tiles
    /// when its prediction is filtered, the context references.
    pub(super) fn tip_frame(&mut self, header: &mut FrameHeader) -> Result<()> {
        let sequence = self.sequence();
        if sequence.inter.deblock_sub_pu {
            header.deblock.sub_pu = self.bits.read_bit()?;
            if header.deblock.sub_pu {
                header.tip.apply_filter = self.bits.read_bit()?;
                if header.tip.apply_filter {
                    header.deblock.level_y = [true; 2];
                    header.deblock.level_u = true;
                    header.deblock.level_v = true;
                }
            }
        }
        self.checkpoint("post-tip_deblock");
        if sequence.inter.tip_explicit_qp {
            // dav2d 237229e leaves this syntax unimplemented.
            return Err(DecodeError::Unsupported(
                "AV2 TIP frames with an explicit quantizer",
            ));
        }
        let [first, second] = header.tip.references;
        header.quantizer.base = (self.reference(header, first)?.quantizer.base
            + self.reference(header, second)?.quantizer.base
            + 1)
            >> 1;
        if header.tip.apply_filter {
            self.tile_layout(header)?;
            self.checkpoint("post-tiling");
        } else {
            header.superblock_log2 = sequence.partition.superblock_log2;
            let superblocks = |size: u32| {
                let log2 = u32::from(header.superblock_log2);
                ((size + (1 << log2) - 1) >> log2) as u16
            };
            header.tiles = TileLayout {
                uniform: true,
                column_starts: vec![0, superblocks(header.width)],
                row_starts: vec![0, superblocks(header.height)],
            };
        }
        header.disable_cdf_update = true;
        // A signalled primary reference is kept here too (AVM
        // `set_primary_ref_frame_and_ctx`; dav2d be9e94d2).
        self.set_context_sources(header)
    }
}
