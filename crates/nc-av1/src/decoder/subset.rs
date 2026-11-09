//! The frame-level gate in front of the block layer: maps a fully parsed
//! frame header onto the parameters [`super::tile`] decodes, or names the
//! first tool it does not decode yet. The names are what
//! `tools/ci/av1_conformance.sh` reports per vector, so they double as the
//! conformance gap list.
use super::frame_header::{
    CdefParams, FrameHeader, FrameSize, FrameType, GlobalMotion, INTERP_SWITCHABLE, LoopFilter,
    Restoration, TOTAL_REFS, TxMode, WarpType,
};
use super::sequence::Sequence;
use crate::obu::FrameKind;
use nc_common::decode::DecodeError;

/// Interpolation filter the block layer predicts with (`EIGHTTAP`).
const INTERP_EIGHTTAP: u8 = 0;

fn unsupported(tool: &'static str) -> Result<(), DecodeError> {
    Err(DecodeError::Unsupported(tool))
}

/// Sequence-level tools the block layer does not decode yet.
///
/// # Errors
/// `Unsupported` naming the tool.
pub(super) fn check_sequence(seq: &Sequence) -> Result<(), DecodeError> {
    if seq.mono_chrome {
        unsupported("AV1 monochrome")?;
    }
    Ok(())
}

/// What the block layer decodes a frame with.
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)] // the specification's flags
pub(super) struct FrameParameters {
    pub kind: FrameKind,
    /// Luma size: the frame's, or the coded (8-aligned) size the block
    /// layer works in.
    pub width: usize,
    pub height: usize,
    pub base_q_idx: u32,
    /// (DC, AC) quantiser offsets of Y, U and V (§5.9.12).
    pub quant_deltas: [(i32, i32); 3],
    /// `reduced_tx_set`: the smaller transform-type sets.
    pub reduced_tx_set: bool,
    /// `TX_MODE_SELECT`: blocks code their transform sizes.
    pub tx_mode_select: bool,
    pub loop_filter: LoopFilter,
    pub cdef: CdefParams,
    /// The frame's size, including its superres upscaling.
    pub size: FrameSize,
    /// `lr_params()`: each plane's restoration type and unit size.
    pub restoration: Restoration,
    pub allow_high_precision_mv: bool,
    pub force_integer_mv: bool,
    /// `gm_params` per reference name.
    pub global_motion: [GlobalMotion; TOTAL_REFS],
    /// `RefFrameSignBias` per reference name.
    pub sign_bias: [bool; TOTAL_REFS],
}

/// The block layer's frame parameters for `h`.
///
/// # Errors
/// `Unsupported` naming the first frame-level tool outside the block
/// layer's subset.
pub(super) fn frame_parameters(h: &FrameHeader) -> Result<FrameParameters, DecodeError> {
    let kind = match h.frame_type {
        FrameType::Key => FrameKind::Key,
        FrameType::Inter => FrameKind::Inter,
        FrameType::IntraOnly => return Err(DecodeError::Unsupported("AV1 intra-only frames")),
        FrameType::Switch => return Err(DecodeError::Unsupported("AV1 switch frames")),
    };
    check_coding_tools(h)?;
    check_filters(h)?;
    let q = &h.quant;
    if q.qm.is_some() {
        unsupported("AV1 quantizer matrices")?;
    }
    Ok(FrameParameters {
        kind,
        width: h.size.width,
        height: h.size.height,
        base_q_idx: q.base_q_idx,
        quant_deltas: [
            (q.delta_y_dc, 0),
            (q.delta_u_dc, q.delta_u_ac),
            (q.delta_v_dc, q.delta_v_ac),
        ],
        reduced_tx_set: h.reduced_tx_set,
        tx_mode_select: h.tx_mode == TxMode::Select,
        loop_filter: h.loop_filter,
        cdef: h.cdef,
        size: h.size,
        restoration: h.restoration,
        allow_high_precision_mv: h.allow_high_precision_mv,
        force_integer_mv: h.force_integer_mv,
        global_motion: h.global_motion,
        sign_bias: h.sign_bias,
    })
}

/// Prediction and coefficient tools.
fn check_coding_tools(h: &FrameHeader) -> Result<(), DecodeError> {
    if !h.size.width.is_multiple_of(2) || !h.size.height.is_multiple_of(2) {
        unsupported("AV1 odd frame size")?;
    }
    if h.allow_screen_content_tools {
        unsupported("AV1 screen content tools (palette, intrabc)")?;
    }
    if h.tiles.count() > 1 {
        unsupported("AV1 multiple tiles")?;
    }
    if h.coded_lossless {
        unsupported("AV1 lossless")?;
    }
    if h.segmentation.enabled {
        unsupported("AV1 segmentation")?;
    }
    if h.delta.q_present {
        unsupported("AV1 block quantizer deltas")?;
    }
    if h.disable_frame_end_update_cdf && !h.disable_cdf_update {
        unsupported("AV1 adaptation without frame-end CDF update")?;
    }
    if h.frame_type.is_intra() {
        return Ok(());
    }
    if h.reference_select {
        unsupported("AV1 compound prediction")?;
    }
    if h.is_motion_mode_switchable {
        unsupported("AV1 OBMC and warped motion")?;
    }
    if h.interpolation_filter == INTERP_SWITCHABLE || h.interpolation_filter != INTERP_EIGHTTAP {
        unsupported("AV1 interpolation filters other than EIGHTTAP")?;
    }
    if h.allow_high_precision_mv {
        unsupported("AV1 high-precision motion vectors")?;
    }
    if h.use_ref_frame_mvs {
        unsupported("AV1 temporal motion vectors")?;
    }
    if h.global_motion
        .iter()
        .any(|gm| gm.kind != WarpType::Identity)
    {
        unsupported("AV1 global motion")?;
    }
    Ok(())
}

/// Output filters.
fn check_filters(h: &FrameHeader) -> Result<(), DecodeError> {
    if h.film_grain.apply_grain {
        unsupported("AV1 film grain")?;
    }
    Ok(())
}
