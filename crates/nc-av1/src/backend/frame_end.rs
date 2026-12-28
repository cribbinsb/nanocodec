//! The end of a picture: its frame header and OBUs, and the state later pictures
//! start from once it is kept.

use super::{Av1Backend, QuantizerMode, TxMode};
use crate::cdf::ResetCounters;
use crate::display_order::write_shown_slot;
use crate::grain::GrainState;
use crate::obu::{
    FrameHeader, FrameIds, FrameKind, IntraRefresh, LevelBasis, ObuType, RestorationTool,
    SequenceTools, SlotUse, sequence_header, write_obu,
};
use crate::restoration::FrameRestoration;
use crate::superres::Superres;
use nc_common::BitWriter;
use nc_encoder::{MAX_REFERENCE_SLOTS, SlotMask};
use std::sync::Arc;

impl Av1Backend {
    /// What the picture refreshes where it is intra: every slot as a key, or an upper
    /// spatial layer's own.
    fn intra_refresh(&self) -> IntraRefresh {
        let layer = self.spatial.as_ref().map(|spatial| spatial.current_layer);
        if layer.is_some_and(|layer| layer.intra_only) {
            IntraRefresh::SelectedSlots
        } else {
            IntraRefresh::AllSlots
        }
    }

    /// The coded picture's units: its frame header and tile, after the delimiter
    /// and sequence header where they are due (`CodecBackend::end_frame`).
    pub(super) fn finish_picture(&mut self) -> Vec<u8> {
        let refs = self.references;
        let tile = self.writer.finish_frame();
        let frame_id = self.frame_id();
        let mut frame = BitWriter::new();
        FrameHeader {
            kind: self.kind,
            intra_refresh: self.intra_refresh(),
            width: self.grids.width,
            height: self.grids.height,
            base_q_idx: self.frame_q_idx,
            chroma_delta_q: self.chroma_delta_q(),
            qm: self.frame_qm,
            delta_q_present: self.delta_q.present(),
            delta_q_res: self.delta_q.res(),
            segmentation: self.segments.header(),
            loop_filter: self.loop_filter,
            tx_mode_select: self.tx_mode == TxMode::Select,
            disable_cdf_update: !self.adapts_cdfs(),
            past_independent: self.past_independent(),
            warped_motion: self.local_warp.sequence.then_some(self.local_warp.frame),
            reference_select: self.frame_reference_select(),
            filter_switchable: self.switchable_filters.is_some(),
            cdef: self.cdef,
            restoration: self.restoration.sequence.then(|| {
                self.restoration
                    .chosen
                    .as_ref()
                    .map(FrameRestoration::params)
                    .unwrap_or_default()
            }),
            references: SlotUse {
                reference: refs.reference.slot as u8,
                secondary: refs.secondary.map(|s| s.slot as u8),
                // The context chain's save slot is refreshed too: §7.20
                // stores the CDFs with the frame (`coded_refresh`).
                refresh: refs.coded_refresh().0,
                context: self.context_slot().map(|slot| slot as u8),
            },
            film_grain: self.grain.as_ref().map(GrainState::syntax),
            superres_denom: self.superres.as_ref().map(Superres::denom),
            size: self.frame_size_syntax(),
            frame_id,
            order: self.order_syntax(),
        }
        .write(&mut frame);
        // tile_group_obu() with one tile: no tile_start_and_end_present_flag,
        // and the last tile carries no size field (AV1 §5.11.1).
        frame.put_bytes(&tile);
        let frame_bytes = frame.into_bytes();
        if self.spatial.is_some() {
            return self.write_spatial_unit(&frame_bytes);
        }

        let mut unit = Vec::with_capacity(tile.len() + 64);
        if !refs.secondary_follows() {
            write_obu(&mut unit, ObuType::TemporalDelimiter, None, &[]);
        }
        if self.kind == FrameKind::Key {
            write_obu(
                &mut unit,
                ObuType::SequenceHeader,
                None,
                &sequence_header(
                    self.stream_size,
                    self.temporal_layers,
                    self.signal,
                    self.frame_rate,
                    SequenceTools {
                        filter_intra: self.filter_intra_enabled(),
                        film_grain: self.grain.is_some(),
                        superres: self.superres.is_some(),
                        restoration: if self.restoration.sequence {
                            RestorationTool::Enabled
                        } else {
                            RestorationTool::Disabled
                        },
                        frame_ids: self.frame_ids.as_ref().map(FrameIds::lengths),
                        warped_motion: self.local_warp.sequence,
                        order_hint: self.order.is_some(),
                    },
                    LevelBasis {
                        fixed_base_q_idx: (self.quantizer_mode == QuantizerMode::Fixed)
                            .then_some(self.base_q_idx),
                        random_decisions: self.random.is_some(),
                        max_bitrate_bps: self.max_bitrate_bps,
                    },
                ),
            );
            self.write_encoder_info(&mut unit);
        }
        // Every picture of a B pattern has temporal id 0
        // (`Self::REORDERED_LAYERS`).
        let temporal_id = (self.temporal_layers > 1).then_some(refs.temporal_id());
        write_obu(&mut unit, ObuType::Frame, temporal_id, &frame_bytes);
        if let Some(anchor) = refs.secondary.filter(|_| refs.secondary_follows()) {
            let layer = temporal_id.map(|temporal_id| (temporal_id, 0));
            write_shown_slot(&mut unit, anchor.slot, layer, frame_id);
        }
        unit
    }

    /// The picture is kept: advance what later pictures start from
    /// (`CodecBackend::commit_frame`).
    pub(super) fn keep_picture(&mut self) {
        self.cdef_outcome.commit();
        // A key unit carried the message (`write_encoder_info`): a re-coded
        // key writes it again, only a committed one counts.
        if self.kind == FrameKind::Key {
            self.encoder_info = None;
        }
        let intra_only = self
            .spatial
            .as_ref()
            .is_some_and(|sp| sp.current_layer.intra_only);
        let refresh_all = self.kind == FrameKind::Key && !intra_only;
        // The refreshed slots now hold this frame's final CDFs (AV1 §7.20);
        // key frames refresh every slot, whereas intra-only frames refresh
        // only their explicit mask.
        // A frame nothing refreshes from (an unreferenced upper-layer frame)
        // saves none: the copy of the 35 KiB set was made and dropped (0.18 %
        // of AV1 veryfast's P-frame instructions with its three layers, x86
        // callgrind 2026-11-25; streams identical).
        let refreshed = self.references.coded_refresh();
        if refresh_all || !refreshed.is_empty() {
            let saved = Arc::new(self.cdfs.saved());
            for (slot, cdfs) in self.slot_cdfs.iter_mut().enumerate() {
                if refresh_all || refreshed.contains(slot) {
                    *cdfs = Some(Arc::clone(&saved));
                }
            }
        }
        std::mem::swap(
            &mut self.grids.cdef_memory,
            &mut self.grids.committed_cdef_memory,
        );
        if let Some(sp) = &mut self.spatial {
            let size = (self.grids.width, self.grids.height);
            let layer_id = sp.current_layer.spatial_id;
            for slot in 0..MAX_REFERENCE_SLOTS {
                if refresh_all || self.references.refresh.contains(slot) {
                    sp.slot_size[slot] = Some((size, size));
                    sp.slot_layer[slot] = Some(layer_id);
                }
            }
            self.keep_place(refresh_all, refreshed);
            self.grids.committed_kind = self.kind;
            return;
        }
        if let Some(grain) = &mut self.grain {
            let (key, refresh) = (self.kind == FrameKind::Key, refreshed);
            grain.commit(|slot| key || refresh.contains(slot));
        }
        let upscaled = self.superres.as_mut().map(Superres::commit);
        self.store
            .commit(self.kind == FrameKind::Key, refreshed, upscaled.as_ref());
        if let Some(ids) = &mut self.frame_ids {
            ids.commit(self.kind == FrameKind::Key, refreshed);
        }
        self.keep_place(refresh_all, refreshed);
        self.grids.committed_kind = self.kind;
    }

    /// The slots the kept picture `refresh`es (`all` of them after a key) hold its
    /// place in display order and its vectors.
    fn keep_place(&mut self, all: bool, refresh: SlotMask) {
        let refresh = if all { SlotMask::ALL } else { refresh };
        self.keep_motion(refresh);
        if let Some(order) = &mut self.order {
            order.commit(refresh);
        }
    }
}
