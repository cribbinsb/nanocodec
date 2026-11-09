//! The frame-level gate in front of the block layer: maps a fully parsed
//! frame header onto the parameters [`super::tile`] decodes, or names the
//! first tool it does not decode yet. The names are what
//! `tools/ci/av1_conformance.sh` reports per vector, so they double as the
//! conformance gap list.
use super::frame_header::{
    FrameHeader, FrameType, INTERP_SWITCHABLE, SUPERRES_NUM, TxMode, WarpType,
};
use super::sequence::Sequence;
use crate::cdef::CdefParams;
use crate::loopfilter::LoopFilterParams;
use crate::obu::{self, FrameKind, SlotUse};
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
    if seq.use_128x128_superblock {
        unsupported("AV1 128x128 superblocks")?;
    }
    if seq.enable_intra_edge_filter {
        unsupported("AV1 intra edge filter")?;
    }
    Ok(())
}

/// The block layer's frame parameters for `h`.
///
/// # Errors
/// `Unsupported` naming the first frame-level tool outside the block
/// layer's subset.
pub(super) fn frame_parameters(h: &FrameHeader) -> Result<obu::FrameHeader, DecodeError> {
    let kind = match h.frame_type {
        FrameType::Key => FrameKind::Key,
        FrameType::Inter => FrameKind::Inter,
        FrameType::IntraOnly => return Err(DecodeError::Unsupported("AV1 intra-only frames")),
        FrameType::Switch => return Err(DecodeError::Unsupported("AV1 switch frames")),
    };
    check_coding_tools(h)?;
    check_filters(h)?;
    let q = &h.quant;
    if q.delta_y_dc != 0 || q.delta_u_dc != q.delta_u_ac || q.delta_v_dc != q.delta_u_dc {
        unsupported("AV1 DC or separate chroma quantizer deltas")?;
    }
    if q.qm.is_some() {
        unsupported("AV1 quantizer matrices")?;
    }
    let (cdef, cdef_alternate) = cdef_sets(h)?;
    let lf = &h.loop_filter;
    Ok(obu::FrameHeader {
        kind,
        width: h.size.width,
        height: h.size.height,
        base_q_idx: q.base_q_idx,
        chroma_delta_q: q.delta_u_ac,
        loop_filter: LoopFilterParams {
            level: lf.level,
            sharpness: lf.sharpness,
        },
        tx_mode_select: h.tx_mode == TxMode::Select,
        disable_cdf_update: h.disable_cdf_update,
        cdef,
        cdef_alternate,
        references: SlotUse {
            reference: h.ref_frame_idx[0],
            refresh: h.refresh_frame_flags,
        },
    })
}

/// Prediction and coefficient tools.
fn check_coding_tools(h: &FrameHeader) -> Result<(), DecodeError> {
    if h.size.superres_denom != SUPERRES_NUM {
        unsupported("AV1 superres")?;
    }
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
    if h.reduced_tx_set {
        unsupported("AV1 reduced transform set")?;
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

/// Loop filter, restoration and output filters.
fn check_filters(h: &FrameHeader) -> Result<(), DecodeError> {
    if h.loop_filter.delta_enabled {
        unsupported("AV1 loop filter deltas")?;
    }
    if h.restoration.any() {
        unsupported("AV1 loop restoration")?;
    }
    if h.film_grain.apply_grain {
        unsupported("AV1 film grain")?;
    }
    Ok(())
}

/// The CDEF layouts the block layer applies: one strength set, or two whose
/// first leaves luma unfiltered and whose chroma strengths agree.
fn cdef_sets(h: &FrameHeader) -> Result<(CdefParams, Option<CdefParams>), DecodeError> {
    let c = &h.cdef;
    let set = |i: usize| CdefParams {
        damping_minus_3: c.damping - 3,
        y_pri: c.y_pri[i],
        y_sec: coded_secondary(c.y_sec[i]),
        uv_pri: c.uv_pri[i],
        uv_sec: coded_secondary(c.uv_sec[i]),
    };
    match c.bits {
        0 => Ok((set(0), None)),
        1 if c.y_pri[0] == 0
            && c.y_sec[0] == 0
            && c.uv_pri[0] == c.uv_pri[1]
            && c.uv_sec[0] == c.uv_sec[1] =>
        {
            Ok((set(0), Some(set(1))))
        }
        _ => Err(DecodeError::Unsupported("AV1 CDEF strength sets")),
    }
}

/// A secondary strength as coded (4 is coded as 3).
fn coded_secondary(strength: u8) -> u8 {
    strength.min(3)
}
