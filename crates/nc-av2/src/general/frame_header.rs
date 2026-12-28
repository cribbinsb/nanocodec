//! The complete AV2 frame header (`uncompressed_header` of every frame OBU:
//! key frames, regular and leading tile groups, switch, random-access,
//! bridge, TIP and show-existing OBUs), every field of AVM v1.0.0 for 8-bit
//! 4:2:0 streams.
//!
//! Field order and derivations follow dav2d `obu.c` `parse_frame_hdr`
//! (commit 237229e) and AVM `read_uncompressed_header`. The in-loop filter
//! parameters are in [`filters`], loop restoration's in [`restoration`],
//! global motion's in [`global_motion`].
//!
//! Parsing reports each of dav2d's `DEBUG_FRAME_HDR` checkpoints (`post-ids`,
//! `post-quant`, ...) with its bit offset through a [`Trace`] hook, so a
//! stream's headers can be held against dav2d's trace field by field
//! (`examples/dump_headers.rs`, docs/handoff/av2.md).
pub mod filters;
pub mod global_motion;
pub mod restoration;

use super::multi_frame_header::{MultiFrameHeader, MultiFrameHeaders};
use super::references::{self, MAX_REFERENCES, SlotInfo};
use super::sequence::{SegmentFeatures, SequenceHeader};
use super::tiles::TileLayout;
use filters::{Ccso, Cdef, Deblock, Gdf};
use global_motion::GlobalMotion;
use nc_common::decode::{BitReader, DecodeError, Result};
use restoration::Restoration;
use std::sync::Arc;

mod coding_tools;
mod reference_syntax;
mod tip;

/// Most reference slots of a sequence (AVM `REF_FRAMES` extended: dav2d
/// `DAV2D_NUM_REF_FRAMES`).
pub const MAX_SLOTS: usize = 16;

/// The frame OBU types (AV2 §6.2, dav2d `Dav2dObuType`).
pub mod obu_type {
    /// `OBU_CLOSED_LOOP_KEY`.
    pub const CLOSED_LOOP_KEY: u8 = 4;
    /// `OBU_OPEN_LOOP_KEY`.
    pub const OPEN_LOOP_KEY: u8 = 5;
    /// `OBU_LEADING_TILE_GROUP`.
    pub const LEADING_TILE_GROUP: u8 = 6;
    /// `OBU_REGULAR_TILE_GROUP`.
    pub const TILE_GROUP: u8 = 7;
    /// `OBU_SWITCH`.
    pub const SWITCH: u8 = 10;
    /// `OBU_LEADING_SEF` (show-existing frame).
    pub const LEADING_SHOW_EXISTING: u8 = 11;
    /// `OBU_REGULAR_SEF`.
    pub const SHOW_EXISTING: u8 = 12;
    /// `OBU_LEADING_TIP`.
    pub const LEADING_TIP: u8 = 13;
    /// `OBU_REGULAR_TIP`.
    pub const TIP: u8 = 14;
    /// `OBU_BRIDGE_FRAME`.
    pub const BRIDGE: u8 = 19;
    /// `OBU_RAS_FRAME` (random-access switch).
    pub const RANDOM_ACCESS_SWITCH: u8 = 21;

    /// Whether OBUs of `kind` carry a frame header.
    #[must_use]
    pub fn is_frame(kind: u8) -> bool {
        matches!(
            kind,
            CLOSED_LOOP_KEY
                | OPEN_LOOP_KEY
                | LEADING_TILE_GROUP
                | TILE_GROUP
                | SWITCH
                | LEADING_SHOW_EXISTING
                | SHOW_EXISTING
                | LEADING_TIP
                | TIP
                | BRIDGE
                | RANDOM_ACCESS_SWITCH
        )
    }

    /// Whether OBUs of `kind` hold a frame header only, no tile data
    /// (dav2d `hdr_only`).
    #[must_use]
    pub fn is_header_only(kind: u8) -> bool {
        matches!(
            kind,
            LEADING_SHOW_EXISTING | SHOW_EXISTING | LEADING_TIP | TIP | BRIDGE
        )
    }
}

/// Bits of a TIP frame's global weight index.
const TIP_WEIGHT_BITS: u32 = 3;
/// Bits of each TIP frame motion component's magnitude.
const TIP_MV_BITS: u32 = 4;
/// Bits of `primary_ref_frame`, of a signalled reference count, and of a
/// film grain parameter set id.
const SMALL_INDEX_BITS: u32 = 3;
/// Bits of the film grain random seed.
const GRAIN_SEED_BITS: u32 = 16;
/// Bits of the interpolation filter of a non-switchable frame.
const FILTER_BITS: u32 = 2;
/// Bits of a tile-size field width (`tile_size_bytes_minus_1`).
const TILE_SIZE_BYTES_BITS: u32 = 2;
/// Bits of a frame quantizer delta (sign included).
const QUANT_DELTA_BITS: u32 = 7;
/// Bits of a quantizer-matrix level, and of the matrix-set count.
const QM_LEVEL_BITS: u32 = 4;
const QM_COUNT_BITS: u32 = 2;
/// Bits of `log2(delta_q_res)`.
const DELTA_Q_RES_BITS: u32 = 2;
/// Bits of `reduced_tx_set`.
const REDUCED_TX_SET_BITS: u32 = 2;
/// Largest display order hint (AVM limit, dav2d `1 << 30`).
const MAX_ORDER: u32 = 1 << 30;
/// Width of `base_q_idx` at 8 bits.
const QINDEX_BITS: u32 = 8;
/// Choices of `max_drl_bits` and of `max_bvp_drl_bits` overrides.
const DRL_BITS_CHOICES: u32 = 5;
const BVP_DRL_BITS_CHOICES: u32 = 3;

/// A frame's kind (dav2d `Dav2dFrameType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FrameType {
    /// A key frame (closed or open loop).
    #[default]
    Key,
    /// An inter frame.
    Inter,
    /// An intra-only frame.
    Intra,
    /// A switch frame (switch and random-access OBUs).
    Switch,
}

impl FrameType {
    /// Key or intra-only: no references.
    #[must_use]
    pub fn is_intra(self) -> bool {
        matches!(self, Self::Key | Self::Intra)
    }
}

/// Motion modes a frame allows, as bits of [`MotionModes::mask`] (dav2d
/// `enum MotionMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MotionModes {
    /// Bit 0 translation (always), 1 inter-intra, 2 causal warp, 3 warp
    /// delta, 4 warp extension.
    pub mask: u8,
}

impl MotionModes {
    /// Translation only.
    pub const TRANSLATION: Self = Self { mask: 1 };
    /// Bit of warp-delta motion.
    pub const WARP_DELTA: u8 = 1 << 3;
    /// Bits of the modes beyond translation, lowest first.
    const OPTIONAL: [u8; 4] = [1 << 1, 1 << 2, 1 << 3, 1 << 4];

    /// The modes a sequence allows.
    #[must_use]
    pub fn of_sequence(sequence: &SequenceHeader) -> Self {
        let modes = sequence.inter.motion_modes;
        let flags = [
            modes.inter_intra,
            modes.warp_causal,
            modes.warp_delta,
            modes.warp_extend,
        ];
        let mut mask = Self::TRANSLATION.mask;
        for (bit, on) in Self::OPTIONAL.iter().zip(flags) {
            if on {
                mask |= bit;
            }
        }
        Self { mask }
    }
}

/// Temporal interpolated prediction of the frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Tip {
    /// 0 off, 1 a TIP reference for blocks, 2 the whole frame is the TIP
    /// prediction (TIP OBUs).
    pub mode: u8,
    /// `tip_frame_hole_fill`.
    pub hole_fill: bool,
    /// `tip_global_wtd_index`.
    pub global_weight: u8,
    /// The frame-level TIP picture is deblocked.
    pub apply_filter: bool,
    /// The whole-frame motion offset (row, column).
    pub motion: (i8, i8),
    /// Its interpolation filter (dav2d `Dav2dFilterMode`).
    pub filter: u8,
    /// The two reference ranks it interpolates between.
    pub references: [u8; 2],
}

/// TIP frame mode in which the whole frame is the TIP prediction.
pub const TIP_FRAME_MODE: u8 = 2;

/// dav2d's interpolation filter numbers (`Dav2dFilterMode`).
pub mod filter_mode {
    /// `DAV2D_FILTER_8TAP_REGULAR`.
    pub const REGULAR: u8 = 0;
    /// `DAV2D_FILTER_8TAP_SMOOTH`.
    pub const SMOOTH: u8 = 1;
    /// `DAV2D_FILTER_8TAP_SHARP`.
    pub const SHARP: u8 = 2;
    /// `DAV2D_FILTER_BILINEAR` (refinement searches).
    pub const BILINEAR: u8 = 3;
    /// `DAV2D_FILTER_SWITCHABLE`.
    pub const SWITCHABLE: u8 = 4;
}

/// Intra block copy as a frame allows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IntraBlockCopy {
    /// `allow_global_intrabc`: from anywhere already decoded.
    pub global: bool,
    /// `allow_local_intrabc`: from the current superblock's area.
    pub local: bool,
    /// `max_bvp_drl_bits`.
    pub max_drl_bits: u8,
}

/// The frame's quantizers (`quantization_params`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Quantizer {
    /// `base_q_idx`.
    pub base: u16,
    /// Deltas to `base`: luma DC, U DC and AC, V DC and AC.
    pub y_dc: i8,
    /// U DC delta.
    pub u_dc: i8,
    /// U AC delta.
    pub u_ac: i8,
    /// V DC delta.
    pub v_dc: i8,
    /// V AC delta.
    pub v_ac: i8,
    /// Quantizer matrices, when used.
    pub matrices: Option<QuantMatrices>,
}

/// The quantizer-matrix levels of each matrix set (`qm_y`, `qm_u`, `qm_v`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct QuantMatrices {
    /// Sets used: one, or up to four with segmentation.
    pub count: u8,
    /// Luma matrix level of each set.
    pub y: [u8; 4],
    /// U matrix level of each set.
    pub u: [u8; 4],
    /// V matrix level of each set.
    pub v: [u8; 4],
}

/// The frame's segmentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Segmentation {
    /// The segment features in force.
    pub features: SegmentFeatures,
    /// `segmentation_update_map`.
    pub update_map: bool,
    /// `segmentation_temporal_update`.
    pub temporal_update: bool,
    /// Segment ids are read before the skip flag (a segment skips or uses
    /// global motion).
    pub preskip: bool,
    /// The highest segment with any feature, if any.
    pub last_active: Option<u8>,
}

/// Segment-derived quantizers and lossless flags (dav2d
/// `segmentation.qidx`, `lossless`, `all_lossless`, `any_lossless`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Lossless {
    /// Each segment's quantizer index.
    pub qindex: [u16; super::sequence::MAX_SEGMENTS],
    /// Segments coded losslessly, as a bit mask.
    pub segments: u16,
    /// Every segment is lossless.
    pub all: bool,
}

/// Film grain applied to the frame's output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FilmGrain {
    /// The film grain model (FGM OBU parameter set) it uses.
    pub id: u8,
    /// `grain_seed`.
    pub seed: u16,
}

/// A show-existing-frame OBU: output the picture of a slot again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShowExisting {
    /// `frame_to_show_map_idx`.
    pub slot: u8,
    /// Film grain for this output.
    pub film_grain: Option<FilmGrain>,
}

/// One frame header: every field AVM v1.0.0 codes, with what dav2d derives
/// from them and from the reference slots.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(clippy::struct_excessive_bools, reason = "the header's flags")]
pub struct FrameHeader {
    /// The OBU type the header came in ([`obu_type`]).
    pub obu_type: u8,
    /// Key, inter, intra-only or switch.
    pub frame_type: FrameType,
    /// Temporal and embedded layer (OBU extension).
    pub temporal_layer: u8,
    /// Embedded (spatial/quality) layer.
    pub embedded_layer: u8,
    /// Long-term frame id of a key frame (`ltr_id`), if coded.
    pub long_term_id: Option<u8>,
    /// Long-term ids of the references of open-loop key and random-access
    /// frames.
    pub long_term_references: Vec<u8>,
    /// `restricted_prediction_switch` of switch frames.
    pub restricted_prediction_switch: bool,
    /// Output at once (`show_frame`).
    pub show_immediate: bool,
    /// Output later in display order (`implicit_output_frame`).
    pub show_implicit: bool,
    /// `frame_size_override_flag`.
    pub frame_size_override: bool,
    /// The coded order hint.
    pub order_hint: u16,
    /// Display order: the order hint unwrapped (dav2d `frame_offset`).
    pub order: u32,
    /// `signal_primary_ref_frame`.
    pub primary_signalled: bool,
    /// `disable_cross_frame_cdf_init` (no CDFs from a reference).
    pub no_cross_frame_context: bool,
    /// The reference rank whose CDFs the frame starts from, and the second
    /// one averaging uses.
    pub primary_reference: Option<u8>,
    /// The second CDF source of averaging.
    pub secondary_reference: Option<u8>,
    /// Slots the frame replaces (`refresh_frame_flags`).
    pub refresh: u16,
    /// The frame names its references (`explicit_ref_frame_map`).
    pub explicit_references: bool,
    /// The slot of each reference rank (`ref_frame_idx`): `reference_count`
    /// distinct ones, the rest repeat the first.
    pub references: [u8; MAX_REFERENCES],
    /// `num_total_refs`.
    pub reference_count: u8,
    /// Display order of each reference (dav2d `refpoc`), kept for later
    /// frames' global motion.
    pub reference_orders: [u32; MAX_REFERENCES],
    /// References after / before the frame in display order.
    pub has_future_references: bool,
    /// Some reference precedes the frame in display order.
    pub has_past_references: bool,
    /// Luma size.
    pub width: u32,
    /// Luma height.
    pub height: u32,
    /// `use_ref_frame_mvs`, and the motion field sample step.
    pub use_motion_fields: bool,
    /// Temporal motion field sample step (1 or 2, in 8x8 units).
    pub motion_field_step: u8,
    /// Optical-flow refinement: 0 off, 1 switchable, 2 every block.
    pub optical_flow: u8,
    /// Temporal interpolated prediction.
    pub tip: Tip,
    /// A bridge frame's only reference, the slot it copies resized (AVM
    /// `bridge_frame_ref_idx`): every block predicts from it at zero
    /// motion, with no symbols coded.
    pub bridge_slot: Option<u8>,
    /// log2 of the frame's superblock size.
    pub superblock_log2: u8,
    /// The frame's tiles.
    pub tiles: TileLayout,
    /// `context_update_tile_id`.
    pub context_update_tile: u16,
    /// `tile_size_bytes`.
    pub tile_size_bytes: u8,
    /// `allow_screen_content_tools`, `cur_frame_force_integer_mv`.
    pub screen_content: bool,
    /// Motion vectors are whole samples.
    pub force_integer_mv: bool,
    /// Intra block copy, when allowed.
    pub intra_block_copy: Option<IntraBlockCopy>,
    /// `max_drl_bits`.
    pub max_drl_bits: u8,
    /// Motion vector precision: 0 integer, 1 half, 2 quarter, 3 eighth.
    pub mv_precision: u8,
    /// The frame's interpolation filter ([`filter_mode`]).
    pub filter: u8,
    /// The motion modes blocks may use.
    pub motion_modes: MotionModes,
    /// `disable_cdf_update`.
    pub disable_cdf_update: bool,
    /// The quantizers.
    pub quantizer: Quantizer,
    /// Segmentation, when enabled.
    pub segmentation: Option<Segmentation>,
    /// Each segment's quantizer and lossless flag.
    pub lossless: Lossless,
    /// `log2(delta_q_res)` when superblocks code quantizer deltas.
    pub delta_q: Option<u8>,
    /// `tcq_mode`, `allow_parity_hiding`.
    pub tcq: bool,
    /// Luma DC parity hiding.
    pub parity_hiding: bool,
    /// Deblocking.
    pub deblock: Deblock,
    /// The guided detail filter.
    pub gdf: Gdf,
    /// CDEF, when enabled.
    pub cdef: Option<Cdef>,
    /// Loop restoration.
    pub restoration: Restoration,
    /// Cross-component sample offsets.
    pub ccso: Ccso,
    /// `TX_MODE_SELECT` (else the largest transforms).
    pub tx_mode_select: bool,
    /// `reference_select` (compound references allowed).
    pub reference_select: bool,
    /// `skip_mode_present`.
    pub skip_mode: bool,
    /// Block-adaptive weighted prediction.
    pub bawp: bool,
    /// `allow_warpmv_mode`.
    pub warp_delta: bool,
    /// `reduced_tx_set`.
    pub reduced_tx_set: u8,
    /// Global motion of each reference.
    pub global_motion: GlobalMotion,
    /// Film grain for the output, when applied.
    pub film_grain: Option<FilmGrain>,
}

impl FrameHeader {
    /// Key, intra-only: no references.
    #[must_use]
    pub fn is_intra(&self) -> bool {
        self.frame_type.is_intra()
    }

    /// Whether the frame codes block symbols: TIP and bridge frames
    /// predict every block from the header alone.
    #[must_use]
    pub fn codes_symbols(&self) -> bool {
        self.tip.mode != TIP_FRAME_MODE && self.bridge_slot.is_none()
    }

    /// Output now or later (dav2d `showable`).
    #[must_use]
    pub fn is_shown(&self) -> bool {
        self.show_immediate || self.show_implicit
    }

    /// What reference ranking needs of this frame once it is in a slot;
    /// `frame` identifies the decoded frame (slots it fills share it).
    #[must_use]
    pub fn slot_info(&self, frame: u32) -> SlotInfo {
        SlotInfo {
            frame,
            order: self.order,
            quantizer: self.quantizer.base,
            inter: self.frame_type == FrameType::Inter,
            temporal_layer: self.temporal_layer,
            embedded_layer: self.embedded_layer,
            size: (self.width, self.height),
        }
    }
}

/// A parsed frame OBU header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    /// Output a slot's picture again.
    ShowExisting(ShowExisting),
    /// A frame to decode (or, for TIP OBUs, to predict whole).
    Frame(Box<FrameHeader>),
}

/// A frame header's reference slots: the header of the frame each holds
/// and its identity (slots one frame filled share it).
#[derive(Debug, Clone, Default)]
pub struct SlotHeader {
    /// The frame's header.
    pub header: Arc<FrameHeader>,
    /// Identity of the decoded frame.
    pub frame: u32,
}

/// Receives each of dav2d's `DEBUG_FRAME_HDR` checkpoints with the bit
/// offset from the start of the OBU payload.
pub type Trace<'t> = &'t mut dyn FnMut(&'static str, usize);

/// What a frame header depends on beyond its own bits.
#[derive(Debug)]
pub struct Context<'a> {
    /// The active sequence header.
    pub sequence: &'a SequenceHeader,
    /// The reference slots (`ref_frame_map`), `sequence.references.slots`
    /// of them.
    pub slots: &'a [Option<SlotHeader>],
    /// The OBU type and its layer ids.
    pub obu_type: u8,
    /// The OBU's temporal layer.
    pub temporal_layer: u8,
    /// The OBU's embedded layer.
    pub embedded_layer: u8,
    /// The multi-frame headers received so far.
    pub multi_frame_headers: &'a MultiFrameHeaders,
}

/// Reads one header with its trace.
struct Parser<'a, 'r, 'd, 't> {
    context: &'r Context<'a>,
    bits: &'r mut BitReader<'d>,
    trace: Trace<'t>,
    /// The multi-frame header the frame names, if any.
    multi_frame_header: Option<MultiFrameHeader>,
}

impl<'a> Parser<'a, '_, '_, '_> {
    fn checkpoint(&mut self, name: &'static str) {
        let position = self.bits.position();
        (self.trace)(name, position);
    }

    fn sequence(&self) -> &'a SequenceHeader {
        self.context.sequence
    }

    /// The header of the frame in `slot`.
    fn slot(&self, slot: u8) -> Result<&'a FrameHeader> {
        self.context
            .slots
            .get(usize::from(slot))
            .and_then(Option::as_ref)
            .map(|held| &*held.header)
            .ok_or(DecodeError::MissingKey)
    }

    /// The header of reference rank `rank`.
    fn reference(&self, header: &FrameHeader, rank: u8) -> Result<&'a FrameHeader> {
        self.slot(header.references[usize::from(rank)])
    }

    /// `a - b` in display order as the sequence counts it (dav2d
    /// `get_poc_diff`: zero without order hints).
    fn order_difference(&self, a: u32, b: u32) -> i32 {
        if self.sequence().inter.order_hint_bits == 0 {
            0
        } else {
            references::order_difference(a, b)
        }
    }
}

/// Parse a frame OBU's header from the start of its payload (after the
/// first-tile flag for OBUs with tile data, which the caller reads): every
/// field up to and including film grain. The tile-group fields that follow
/// are the caller's.
/// # Errors
/// Truncation, references to empty slots, out-of-range fields, and the
/// syntax dav2d leaves unimplemented (TIP frames with an explicit
/// quantizer).
pub fn parse(context: &Context<'_>, bits: &mut BitReader<'_>, trace: Trace<'_>) -> Result<Parsed> {
    let mut parser = Parser {
        context,
        bits,
        trace,
        multi_frame_header: None,
    };
    parser.parse()
}

/// What a frame header says on its own, without the reference slots: up to
/// `refresh_frame_flags`, and the size where that names none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outline {
    /// `refresh_frame_flags`.
    pub refresh: u16,
    /// Output now or later ([`FrameHeader::is_shown`]).
    pub shown: bool,
    /// Width and height; `None` when a reference may give them.
    pub size: Option<(u32, u32)>,
}

/// The [`Outline`] of the frame header at `bits` (as [`parse`] takes it),
/// whatever `context.slots` hold; `None` for headers that say little without
/// them: those that show an existing frame or copy one (bridge frames).
/// # Errors
/// Truncation and out-of-range fields.
pub fn outline(context: &Context<'_>, bits: &mut BitReader<'_>) -> Result<Option<Outline>> {
    if matches!(
        context.obu_type,
        obu_type::SHOW_EXISTING | obu_type::LEADING_SHOW_EXISTING | obu_type::BRIDGE
    ) {
        return Ok(None);
    }
    let mut parser = Parser {
        context,
        bits,
        trace: &mut |_, _| {},
        multi_frame_header: None,
    };
    parser.ids()?;
    let mut header = parser.frame();
    parser.frame_type(&mut header)?;
    parser.order_and_primary(&mut header)?;
    parser.refresh(&mut header)?;
    let sized_by_itself = header.is_intra() || !header.frame_size_override;
    let size = if sized_by_itself {
        Some(parser.own_size(&header)?)
    } else {
        None
    };
    Ok(Some(Outline {
        refresh: header.refresh,
        shown: header.is_shown(),
        size,
    }))
}

impl Parser<'_, '_, '_, '_> {
    /// An empty header of the OBU's type and layers.
    fn frame(&self) -> FrameHeader {
        FrameHeader {
            obu_type: self.context.obu_type,
            temporal_layer: self.context.temporal_layer,
            embedded_layer: self.context.embedded_layer,
            ..FrameHeader::default()
        }
    }

    /// The multi-frame header the frame names, if any, and its sequence
    /// header, which must be the active one.
    fn ids(&mut self) -> Result<()> {
        let kind = self.context.obu_type;
        // `mfh_id`: zero, the header codes its fields itself (AVM
        // `setup_multiframe_header_id`, `setup_sequence_header_id`).
        let id = if kind == obu_type::BRIDGE {
            0
        } else {
            self.bits.read_uvlc()? as usize
        };
        let sequence_id = if id == 0 {
            self.bits.read_uvlc()?
        } else {
            let named = self
                .context
                .multi_frame_headers
                .get(id)
                .copied()
                .flatten()
                .ok_or(DecodeError::Malformed("AV2 multi-frame header id"))?;
            if named.size.is_some_and(|(w, h)| {
                w > self.sequence().max_width || h > self.sequence().max_height
            }) {
                return Err(DecodeError::Malformed("AV2 multi-frame header size"));
            }
            self.multi_frame_header = Some(named);
            named.sequence_id
        };
        if sequence_id != u32::from(self.sequence().id) {
            return Err(DecodeError::Malformed("AV2 frame sequence id"));
        }
        Ok(())
    }

    fn parse(&mut self) -> Result<Parsed> {
        let kind = self.context.obu_type;
        self.ids()?;
        // The slot a bridge frame copies (AVM `read_uncompressed_header`).
        let bridge_slot = if kind == obu_type::BRIDGE {
            let slot = self
                .bits
                .read_bits(self.sequence().references.slot_bits())? as u8;
            self.slot(slot)?;
            Some(slot)
        } else {
            None
        };
        self.checkpoint("post-ids");
        if matches!(
            kind,
            obu_type::SHOW_EXISTING | obu_type::LEADING_SHOW_EXISTING
        ) {
            return self.show_existing().map(Parsed::ShowExisting);
        }
        let mut header = self.frame();
        self.frame_type(&mut header)?;
        if let Some(slot) = bridge_slot {
            return self
                .bridge_frame(header, slot)
                .map(|header| Parsed::Frame(Box::new(header)));
        }
        self.order_and_primary(&mut header)?;
        self.refresh(&mut header)?;
        if !header.is_intra() {
            self.reference_map(&mut header)?;
        }
        self.frame_size(&mut header)?;
        if !header.is_intra() {
            for rank in 0..MAX_REFERENCES {
                header.reference_orders[rank] = self.reference(&header, rank as u8)?.order;
            }
            self.motion_fields_and_tip(&mut header)?;
            if header.tip.mode == 2 {
                self.tip_frame(&mut header)?;
                self.film_grain(&mut header)?;
                return Ok(Parsed::Frame(Box::new(header)));
            }
        }
        self.coding_tools(&mut header)?;
        self.tiles(&mut header)?;
        self.quantizer(&mut header)?;
        self.segmentation(&mut header)?;
        self.quant_matrices(&mut header)?;
        self.delta_q_and_lossless(&mut header)?;
        filters::parse(self, &mut header)?;
        self.frame_modes(&mut header)?;
        if !header.is_intra() {
            global_motion::parse(self, &mut header)?;
        }
        self.film_grain(&mut header)?;
        Ok(Parsed::Frame(Box::new(header)))
    }

    /// The rest of a bridge frame's header (AVM `read_uncompressed_header`
    /// and `setup_frame_size` with `is_bridge_frame`; dav2d 237229e does not
    /// decode them): the copied slot's display order, its refresh, a size
    /// no larger than the slot's, the copied slot as the only reference
    /// (AVM `init_ref_map_pair` ranks no other), its quantizer, and no
    /// filters or symbols.
    fn bridge_frame(&mut self, mut header: FrameHeader, slot: u8) -> Result<FrameHeader> {
        let sequence = self.sequence();
        let copied = self.slot(slot)?;
        header.frame_size_override = true;
        header.order_hint = copied.order_hint;
        header.order = copied.order;
        // `bridge_frame_overwrite_flag`: refresh as an inter frame codes it,
        // else the copied slot alone.
        if self.bits.read_bit()? {
            self.refresh(&mut header)?;
        } else {
            header.refresh = 1 << slot;
        }
        let (copied_width, copied_height) = (copied.width, copied.height);
        let width = self.bits.read_bits(u32::from(sequence.width_bits))? + 1;
        let height = self.bits.read_bits(u32::from(sequence.height_bits))? + 1;
        let size = (width.min(copied_width), height.min(copied_height));
        (header.width, header.height) = size;
        self.checkpoint("post-framesize");
        header.references = [slot; MAX_REFERENCES];
        header.reference_count = 1;
        header.reference_orders = [copied.order; MAX_REFERENCES];
        header.bridge_slot = Some(slot);
        let copied_quantizer = copied.quantizer;
        header.quantizer.base = copied_quantizer.base;
        header.quantizer.u_ac = copied_quantizer.u_ac;
        header.quantizer.v_ac = copied_quantizer.v_ac;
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
        header.disable_cdf_update = true;
        let (primary, secondary) = self.context_sources(&header)?;
        header.primary_reference = primary;
        header.secondary_reference = secondary;
        Ok(header)
    }

    /// A show-existing OBU: the slot, an optional order-hint check, film
    /// grain.
    fn show_existing(&mut self) -> Result<ShowExisting> {
        let sequence = self.sequence();
        let slot = self.bits.read_bits(sequence.references.slot_bits())? as u8;
        if slot >= sequence.references.slots {
            return Err(DecodeError::Malformed("AV2 show-existing slot"));
        }
        let order = self.slot(slot)?.order;
        let order_hint_bits = u32::from(sequence.inter.order_hint_bits);
        if !self.bits.read_bit()? {
            let coded = self.bits.read_bits(order_hint_bits)?;
            if coded != order {
                return Err(DecodeError::Malformed("AV2 show-existing order hint"));
            }
        }
        self.checkpoint("post-existing_frame_idx");
        let mut film_grain = None;
        if self.sequence().film_grain {
            film_grain = self.film_grain_fields()?;
            self.checkpoint("post-filmgrain");
        }
        Ok(ShowExisting { slot, film_grain })
    }

    /// The frame type, long-term ids and output flags.
    fn frame_type(&mut self, header: &mut FrameHeader) -> Result<()> {
        let sequence = self.sequence();
        if sequence.single_picture {
            header.frame_type = FrameType::Key;
            header.show_immediate = true;
            return Ok(());
        }
        let kind = header.obu_type;
        header.frame_type = match kind {
            obu_type::CLOSED_LOOP_KEY | obu_type::OPEN_LOOP_KEY => FrameType::Key,
            obu_type::RANDOM_ACCESS_SWITCH | obu_type::SWITCH => {
                header.restricted_prediction_switch = self.bits.read_bit()?;
                FrameType::Switch
            }
            obu_type::LEADING_TIP | obu_type::TIP | obu_type::BRIDGE => FrameType::Inter,
            _ if self.bits.read_bit()? => FrameType::Inter,
            _ => FrameType::Intra,
        };
        let id_bits = u32::from(sequence.references.long_term_id_bits);
        if header.frame_type == FrameType::Key {
            if id_bits != 0 {
                // Coded plus one; zero is "none" (dav2d `ltr_id` -1).
                header.long_term_id = (self.bits.read_bits(id_bits)? as u8).checked_sub(1);
            }
        } else if matches!(
            kind,
            obu_type::RANDOM_ACCESS_SWITCH | obu_type::OPEN_LOOP_KEY
        ) && id_bits != 0
        {
            let count = self.bits.read_bits(SMALL_INDEX_BITS)?;
            for _ in 0..count {
                header
                    .long_term_references
                    .push(self.bits.read_bits(id_bits)? as u8);
            }
        }
        if kind != obu_type::BRIDGE {
            if kind != obu_type::OPEN_LOOP_KEY {
                header.show_immediate = self.bits.read_bit()?;
            }
            if !header.show_immediate && !sequence.monotonic_output {
                header.show_implicit = self.bits.read_bit()?;
            }
        }
        self.checkpoint("post-frametype_bits");
        Ok(())
    }

    /// The frame size no reference gives: coded, the multi-frame header's, or
    /// the sequence maximum.
    fn own_size(&mut self, header: &FrameHeader) -> Result<(u32, u32)> {
        let sequence = self.sequence();
        if header.frame_size_override {
            return Ok((
                self.bits.read_bits(u32::from(sequence.width_bits))? + 1,
                self.bits.read_bits(u32::from(sequence.height_bits))? + 1,
            ));
        }
        Ok(self
            .multi_frame_header
            .and_then(|named| named.size)
            .unwrap_or((sequence.max_width, sequence.max_height)))
    }

    /// The frame size: a reference's, coded, or the sequence maximum.
    fn frame_size(&mut self, header: &mut FrameHeader) -> Result<()> {
        let sequence = self.sequence();
        let mut size = None;
        if header.frame_size_override && header.frame_type == FrameType::Inter {
            for rank in 0..header.reference_count {
                if self.bits.read_bit()? {
                    let reference = self.reference(header, rank)?;
                    size = Some((reference.width, reference.height));
                    break;
                }
            }
        }
        let (width, height) = match size {
            Some(size) => size,
            None => self.own_size(header)?,
        };
        header.width = width;
        header.height = height;
        self.checkpoint("post-framesize");
        if header.frame_type == FrameType::Inter && !sequence.references.explicit_map {
            self.rank_references(header, Some((width, height)));
            if header.reference_count == 0 {
                return Err(DecodeError::Malformed("AV2 no reference of a usable size"));
            }
            self.checkpoint("post-refs2");
        }
        Ok(())
    }
}

/// log2 of 64x64 and 128x128 superblocks.
const SMALLEST_SUPERBLOCK_LOG2: u8 = 6;
const LARGE_SUPERBLOCK_LOG2: u8 = 7;
const LARGEST_SUPERBLOCK_LOG2: u8 = 8;
/// `enable_opfl_refine` value leaving the choice to frames.
const OPTICAL_FLOW_PER_FRAME: u8 = 3;
/// `enable_tcq` value leaving the choice to frames.
const TCQ_PER_FRAME: u8 = 2;
