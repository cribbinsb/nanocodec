//! The tile decoder's analysis records (feature `analysis`): one coding
//! and one prediction record per block (`decode_block()`, AV1 §5.11.5)
//! and one transform record per luma transform block (§5.11.35), pushed
//! into [`StreamStats`]. Without the feature this module and every hook
//! are compiled out, so the decoder contains no analysis code.
//!
//! AV1 in the codec-neutral records: `qp` is the block's qindex
//! (`CurrentQIndex`, 0..=255); vectors are in 1/8 sample; a block coded
//! with `skip_mode` is `Skip`, `NEWMV`-family modes are `Inter` (explicit
//! difference) and the other inter modes `Merge`; `mode` holds the y mode
//! (intra, `IntraMode` symbol order) or the inter mode (`InterMode`
//! order); reference indices are reference names (`LAST_FRAME` = 1).
//!
//! AV1's own intra and transform tools have no neutral record field, so
//! they are tallied as `av1_*` facts, weighted by luma area (block or
//! transform) unless named otherwise: the y and uv modes, angle deltas,
//! filter intra, palette sizes, block and transform sizes, transform types,
//! coefficient bits per plane, and the frame header's tool flags. They let
//! two encoders' key frames be compared tool by tool
//! (docs/analysis/av1-key-intra-2026-11-28.md).

use nc_common::stream_stats::{
    BlockRecord, IntraClass, Pred, RecordKind, SIZE_CODE_SCALE, Shape, StreamStats, facts, flags,
};
use nc_dsp::{Av1TxType, Pixel};

use super::super::subset::FrameParameters;
use super::super::transform::TxSize;
use super::inter::InterModes;
use super::intra::IntraModes;
use super::{BlockPos, FrameDecoder};
use crate::backend::{FrameKind, UV_CFL_PRED};
use crate::decoder_range::SymbolReader;
use crate::modeinfo::Av1Mv;
use crate::predict::IntraMode;
use crate::tables::Partition;

/// `YMode` symbols (§6.10.22): `DC_PRED`, the directional `V_PRED` ..
/// `D67_PRED`, then `SMOOTH_PRED`, `SMOOTH_V_PRED`, `SMOOTH_H_PRED`,
/// `PAETH_PRED`.
const DC_PRED: u8 = 0;
const LAST_DIRECTIONAL: u8 = 8;
const LAST_SMOOTH: u8 = 11;
/// Luma samples per 4x4 mode-info unit.
const MI_SIZE: usize = 4;

/// What a block's records collect between `decode_block()`'s start and
/// its end.
#[derive(Debug, Clone, Copy, Default)]
pub(in super::super) struct BlockScratch {
    /// The partition the block came from.
    pub shape: Shape,
    /// Bits consumed when the block started.
    pub start: usize,
    /// Whether the block is inter (its transform records' `pred`).
    pub inter: bool,
}

/// Analysis facts of a frame (§5.9): starts its records. `slice_qp` is
/// `base_q_idx`, `slice_type` 2 for key frames, `slice_bytes` the tiles'.
pub(super) fn frame_facts(s: &mut StreamStats, params: &FrameParameters, tiles: &[&[u8]]) {
    /// AV1 vectors are in 1/8 sample.
    const MV_UNITS_PER_SAMPLE: i64 = 8;
    const KEY: i64 = 2;
    const INTER: i64 = 0;
    s.begin_frame();
    s.fact(facts::MV_UNITS_PER_SAMPLE, MV_UNITS_PER_SAMPLE, 0);
    let kind = if params.kind == FrameKind::Inter {
        INTER
    } else {
        KEY
    };
    s.fact("slice_type", kind, 0);
    s.fact("slice_qp", i64::from(params.base_q_idx), 0);
    let bytes: usize = tiles.iter().map(|t| t.len()).sum();
    s.fact("slice_bytes", 0, bytes as u64);
    s.fact("av1_reduced_tx_set", i64::from(params.reduced_tx_set), 0);
    s.fact("av1_tx_mode_select", i64::from(params.tx_mode_select), 0);
    s.fact("av1_qm_y", params.qm.map_or(-1, |qm| i64::from(qm[0])), 0);
    s.fact(
        "av1_delta_q_res",
        params.delta_q_res.map_or(-1, i64::from),
        0,
    );
    s.fact("av1_segmentation", i64::from(params.segments.is_some()), 0);
    s.fact("av1_screen_content", i64::from(params.screen_content), 0);
    s.fact("av1_u_dc_delta", i64::from(params.quant_deltas[1].0), 0);
    s.fact("av1_u_ac_delta", i64::from(params.quant_deltas[1].1), 0);
    s.fact("av1_v_dc_delta", i64::from(params.quant_deltas[2].0), 0);
    s.fact("av1_v_ac_delta", i64::from(params.quant_deltas[2].1), 0);
    s.fact("av1_cdef_bits", i64::from(params.cdef.bits), 0);
    for (plane, kind) in params.restoration.kind.iter().enumerate() {
        s.fact("av1_lr_plane_type", (plane * 10) as i64 + *kind as i64, 0);
    }
}

/// The sequence's intra tools (§5.5.2) the frame decodes with.
pub(super) fn sequence_facts(s: &mut StreamStats, filter_intra: bool, intra_edge_filter: bool) {
    s.fact("av1_enable_filter_intra", i64::from(filter_intra), 0);
    s.fact(
        "av1_enable_intra_edge_filter",
        i64::from(intra_edge_filter),
        0,
    );
}

/// A block or transform size as one value (`SIZE_CODE_SCALE`).
fn size_value(width: usize, height: usize) -> i64 {
    width as i64 * SIZE_CODE_SCALE + height as i64
}

/// The neutral shape of a partition type (§6.10.4).
pub(super) fn shape(partition: Partition) -> Shape {
    match partition {
        Partition::None | Partition::Split => Shape::Whole,
        Partition::Horz => Shape::HalfHorizontal,
        Partition::Vert => Shape::HalfVertical,
        Partition::HorzA => Shape::QuarterTop,
        Partition::HorzB => Shape::QuarterBottom,
        Partition::VertA => Shape::QuarterLeft,
        Partition::VertB => Shape::QuarterRight,
        Partition::Horz4 | Partition::Vert4 => Shape::Sixteenth,
    }
}

/// The neutral class of a `YMode` symbol.
fn intra_class(mode: u8) -> IntraClass {
    match mode {
        DC_PRED => IntraClass::Dc,
        m if m <= LAST_DIRECTIONAL => IntraClass::Angular,
        m if m <= LAST_SMOOTH => IntraClass::Planar,
        _ => IntraClass::Other,
    }
}

/// A vector as `[x, y]`.
fn vector(mv: Av1Mv) -> [i16; 2] {
    [mv.col, mv.row]
}

impl<T: Pixel> FrameDecoder<'_, T> {
    /// `decode_block()` starts: remember where (the bits) and from which
    /// partition.
    pub(super) fn start_block_record(&mut self, reader: &SymbolReader<'_>, inter: bool) {
        self.maps.analysis.start = reader.bits_consumed();
        self.maps.analysis.inter = inter;
    }

    /// A record of `kind` placed on the block (luma samples).
    fn placed(kind: RecordKind, block: BlockPos) -> BlockRecord {
        BlockRecord {
            kind,
            x: (block.mi_col * MI_SIZE) as u16,
            y: (block.mi_row * MI_SIZE) as u16,
            w: block.size.width() as u16,
            h: block.size.height() as u16,
            ..BlockRecord::default()
        }
    }

    fn coding_record(
        &mut self,
        reader: &SymbolReader<'_>,
        block: BlockPos,
        pred: Pred,
        skip: bool,
    ) {
        let scratch = self.maps.analysis;
        let coded = if skip {
            0
        } else {
            flags::CODED_Y | flags::CODED_CB | flags::CODED_CR
        };
        let record = BlockRecord {
            pred,
            shape: scratch.shape,
            flags: coded,
            qp: self.block_q as i16,
            bits: (reader.bits_consumed() - scratch.start) as u32,
            ..Self::placed(RecordKind::Coding, block)
        };
        if let Some(s) = &mut self.maps.stats {
            s.push(record);
        }
    }

    /// An intra block's coding and prediction records.
    pub(super) fn intra_records(
        &mut self,
        reader: &SymbolReader<'_>,
        block: BlockPos,
        modes: &IntraModes,
        skip: bool,
    ) {
        self.coding_record(reader, block, Pred::Intra, skip);
        let mode = modes.luma.mode.symbol() as u8;
        let palette_y = self.palette.as_ref().map_or(0, |p| p.block.y.size);
        if let Some(s) = &mut self.maps.stats {
            let area = (block.size.width() * block.size.height()) as u64;
            let bits = (reader.bits_consumed() - self.maps.analysis.start) as u64;
            s.fact("av1_y_mode", i64::from(mode), area);
            s.fact("av1_uv_mode", modes.uv as i64, area);
            s.fact(
                "av1_intra_bsize",
                size_value(block.size.width(), block.size.height()),
                area,
            );
            s.fact("av1_intra_block_bits", 0, bits);
            if modes.luma.mode.angle_context().is_some() {
                s.fact("av1_angle_delta", i64::from(modes.luma.angle_delta), area);
            }
            if modes.luma.mode == IntraMode::Dc {
                let filter = modes.luma.filter.map_or(-1, |f| f as i64);
                s.fact("av1_filter_intra", filter, area);
            }
            s.fact("av1_palette_y", i64::from(palette_y), area);
            if modes.uv == UV_CFL_PRED {
                s.fact("av1_cfl_alpha_u", i64::from(modes.alpha[0]), area);
            }
        }
        let record = BlockRecord {
            pred: Pred::Intra,
            mode,
            mode2: modes.uv as u8,
            class: intra_class(mode) as u8,
            ref_idx: [-1; 2],
            ..Self::placed(RecordKind::Prediction, block)
        };
        if let Some(s) = &mut self.maps.stats {
            s.push(record);
        }
    }

    /// An inter (or intra block copy) block's coding and prediction
    /// records.
    pub(super) fn inter_records(
        &mut self,
        reader: &SymbolReader<'_>,
        block: BlockPos,
        modes: &InterModes,
        (skip, skip_mode): (bool, bool),
    ) {
        let pred = if skip_mode || skip && !modes.mode.has_new_mv() {
            Pred::Skip
        } else if modes.mode.has_new_mv() {
            Pred::Inter
        } else {
            Pred::Merge
        };
        self.coding_record(reader, block, pred, skip);
        let compound = modes.compound.is_some();
        let record = BlockRecord {
            pred,
            mode: modes.mode as u8,
            flags: if compound { flags::BI } else { 0 },
            ref_idx: [modes.refs[0], if compound { modes.refs[1] } else { -1 }],
            mv: modes.mv.map(vector),
            ..Self::placed(RecordKind::Prediction, block)
        };
        if let Some(s) = &mut self.maps.stats {
            s.push(record);
        }
    }

    /// A transform block's coefficient bits, per plane; luma's type and size.
    pub(super) fn transform_facts(
        &mut self,
        plane: usize,
        tx: TxSize,
        kind: Av1TxType,
        bits: usize,
    ) {
        if let Some(s) = &mut self.maps.stats {
            s.fact("av1_coef_bits_plane", plane as i64, bits as u64);
            if plane == 0 {
                let area = (tx.width() * tx.height()) as u64;
                s.fact("av1_tx_type", kind as i64, area);
                s.fact("av1_tx_size", size_value(tx.width(), tx.height()), area);
            }
        }
    }

    /// A luma transform block's record: `eob` levels coded (0: none).
    pub(super) fn transform_record(&mut self, (px, py): (usize, usize), tx: TxSize, eob: usize) {
        let pred = if self.maps.analysis.inter {
            Pred::Inter
        } else {
            Pred::Intra
        };
        let record = BlockRecord {
            kind: RecordKind::Transform,
            pred,
            x: px as u16,
            y: py as u16,
            w: tx.width() as u16,
            h: tx.height() as u16,
            flags: if eob > 0 { flags::CODED_Y } else { 0 },
            qp: self.block_q as i16,
            nonzero: eob.min(usize::from(u16::MAX)) as u16,
            ..BlockRecord::default()
        };
        if let Some(s) = &mut self.maps.stats {
            s.push(record);
        }
    }
}
