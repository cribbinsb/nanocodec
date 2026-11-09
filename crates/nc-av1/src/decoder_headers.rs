//! Bounded OBU framing and the exact single-tile headers emitted by nc-av1,
//! including temporal-layer extension headers and operating points.
use crate::{
    cdef::CdefParams,
    loopfilter::LoopFilterParams,
    obu::{
        FrameHeader, FrameKind, OBU_EXTENSION_FLAG, SlotUse, TEMPORAL_ID_SHIFT, operating_point_idc,
    },
};
use nc_common::ColourInfo;
use nc_common::colour::{matrix, read_code_points};
use nc_common::decode::{BitReader, DecodeError};

/// One OBU: type, `temporal_id` (0 without an extension header) and payload.
pub(super) struct Obu<'a> {
    pub kind: u8,
    pub temporal_id: u8,
    pub payload: &'a [u8],
}

/// Most temporal layers (operating points) emitted.
const MAX_TEMPORAL_LAYERS: u32 = 3;

pub(super) fn packets(mut packet: &[u8]) -> Result<Vec<Obu<'_>>, DecodeError> {
    let mut out = Vec::new();
    while !packet.is_empty() {
        let header = packet[0];
        packet = &packet[1..];
        if header & 0x81 != 0 || header & 2 == 0 {
            return Err(DecodeError::Unsupported("AV1 OBU framing"));
        }
        let mut temporal_id = 0;
        if header & OBU_EXTENSION_FLAG != 0 {
            let (&extension, rest) = packet.split_first().ok_or(DecodeError::Truncated)?;
            // spatial_id and the reserved bits must be zero.
            if extension & ((1 << TEMPORAL_ID_SHIFT) - 1) != 0 {
                return Err(DecodeError::Unsupported("AV1 spatial layers"));
            }
            temporal_id = extension >> TEMPORAL_ID_SHIFT;
            packet = rest;
        }
        let mut reader = BitReader::new(packet);
        let size = usize::try_from(reader.read_leb128()?)
            .map_err(|_| DecodeError::Malformed("AV1 OBU size"))?;
        let consumed = reader.position() / 8;
        packet = packet.get(consumed..).ok_or(DecodeError::Truncated)?;
        let payload = packet.get(..size).ok_or(DecodeError::Truncated)?;
        packet = &packet[size..];
        out.push(Obu {
            kind: (header >> 3) & 15,
            temporal_id,
            payload,
        });
        if out.len() > 8 {
            return Err(DecodeError::Unsupported("too many AV1 OBUs per packet"));
        }
    }
    Ok(out)
}
/// The sequence header fields the decoder needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Sequence {
    pub width: usize,
    pub height: usize,
    /// Temporal layers (1: flat, one operating point decoding everything).
    pub temporal_layers: u8,
    /// Colour signalling from `color_config()`.
    pub colour: ColourInfo,
    /// `enable_filter_intra`: DC intra blocks up to 32x32 code
    /// `use_filter_intra`.
    pub filter_intra: bool,
}

pub(super) fn sequence(payload: &[u8]) -> Result<Sequence, DecodeError> {
    let mut r = BitReader::new(payload);
    expect(&mut r, 3, 0)?; // Main profile.
    expect(&mut r, 1, 0)?; // still_picture
    expect(&mut r, 1, 0)?; // reduced_still_picture_header
    if r.read_bit()? {
        timing_info(&mut r)?;
        expect(&mut r, 1, 0)?; // decoder_model_info_present_flag
    }
    expect(&mut r, 1, 0)?; // initial_display_delay_present_flag
    // One operating point per temporal layer count kept (§5.5.1).
    let operating_points = r.read_bits(5)? + 1;
    if operating_points > MAX_TEMPORAL_LAYERS {
        return Err(DecodeError::Unsupported("AV1 operating point count"));
    }
    let temporal_layers = operating_points as u8;
    for op in 0..temporal_layers {
        expect(&mut r, 12, operating_point_idc(temporal_layers, op))?;
        expect(&mut r, 5, 31)?; // unconstrained level
        expect(&mut r, 1, 0)?; // main tier
    }
    let wb = r.read_bits(4)? + 1;
    let hb = r.read_bits(4)? + 1;
    let width = r.read_bits(wb)? as usize + 1;
    let height = r.read_bits(hb)? as usize + 1;
    if width > 4096 || height > 2304 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
        return Err(DecodeError::Unsupported(
            "AV1 dimensions must be even within 4096x2304",
        ));
    }
    expect(&mut r, 1, 0)?; // frame_id_numbers_present_flag
    expect(&mut r, 1, 0)?; // use_128x128_superblock
    let filter_intra = r.read_bit()?; // enable_filter_intra
    // The intra edge filter, compound/warped/dual filtering, order hints,
    // screen content and superresolution are off.
    for _ in 0..9 {
        expect(&mut r, 1, 0)?;
    }
    expect(&mut r, 1, 1)?; // enable_cdef
    expect(&mut r, 1, 0)?; // enable_restoration
    expect(&mut r, 1, 0)?; // high_bitdepth
    expect(&mut r, 1, 0)?; // mono_chrome
    let description = if r.read_bit()? {
        let d = read_code_points(&mut r)?;
        // The identity matrix implies 4:4:4 without a color_range bit
        // (AV1 §5.5.2), outside the 4:2:0 subset.
        if d.matrix == matrix::IDENTITY {
            return Err(DecodeError::Unsupported("AV1 identity matrix (4:4:4)"));
        }
        Some(d)
    } else {
        None
    };
    let colour = ColourInfo {
        description,
        full_range: r.read_bit()?, // color_range
    };
    expect(&mut r, 2, 0)?; // unspecified chroma sample position
    expect(&mut r, 1, 0)?; // separate_uv_delta_q
    expect(&mut r, 1, 0)?; // film grain
    r.trailing_bits()?;
    if r.remaining_bits() != 0 {
        return Err(DecodeError::Malformed("AV1 sequence trailing data"));
    }
    Ok(Sequence {
        width,
        height,
        temporal_layers,
        colour,
        filter_intra,
    })
}
/// Skip `timing_info()` (AV1 §5.5.3): informative only.
fn timing_info(r: &mut BitReader<'_>) -> Result<(), DecodeError> {
    let num_units_in_display_tick = r.read_bits(32)?;
    let time_scale = r.read_bits(32)?;
    if num_units_in_display_tick == 0 || time_scale == 0 {
        return Err(DecodeError::Malformed("AV1 timing_info zero tick"));
    }
    if r.read_bit()? {
        r.read_uvlc()?; // num_ticks_per_picture_minus_1
    }
    Ok(())
}
fn expect(r: &mut BitReader<'_>, bits: u32, value: u32) -> Result<(), DecodeError> {
    if r.read_bits(bits)? == value {
        Ok(())
    } else {
        Err(DecodeError::Unsupported(
            "AV1 frame tool outside nc-av1 subset",
        ))
    }
}
fn delta(r: &mut BitReader<'_>) -> Result<i32, DecodeError> {
    if !r.read_bit()? {
        return Ok(0);
    }
    let value = r.read_bits(7)? as i32;
    Ok((value << 25) >> 25)
}
pub(super) fn frame(
    payload: &[u8],
    width: usize,
    height: usize,
) -> Result<(FrameHeader, &[u8]), DecodeError> {
    let mut r = BitReader::new(payload);
    expect(&mut r, 1, 0)?;
    let kind = match r.read_bits(2)? {
        0 => FrameKind::Key,
        1 => FrameKind::Inter,
        _ => return Err(DecodeError::Unsupported("AV1 frame type")),
    };
    let inter = kind == FrameKind::Inter;
    expect(&mut r, 1, 1)?;
    if inter {
        expect(&mut r, 1, 0)?;
    }
    let disable_cdf_update = r.read_bit()?;
    expect(&mut r, 1, 0)?;
    let mut references = SlotUse::FLAT;
    if inter {
        expect(&mut r, 3, 0)?; // primary_ref_frame: LAST_FRAME
        references.refresh = r.read_bits(8)? as u8;
        // Single-reference prediction: every ref_frame_idx names one slot.
        references.reference = r.read_bits(3)? as u8;
        for _ in 1..7 {
            expect(&mut r, 3, u32::from(references.reference))?;
        }
        expect(&mut r, 1, 0)?;
        expect(&mut r, 1, 0)?;
        expect(&mut r, 1, 0)?;
        expect(&mut r, 2, 0)?;
        expect(&mut r, 1, 0)?;
    } else {
        expect(&mut r, 1, 0)?;
    }
    if !disable_cdf_update {
        expect(&mut r, 1, 0)?; // disable_frame_end_update_cdf
    }
    expect(&mut r, 1, 1)?;
    if width > 64 {
        expect(&mut r, 1, 0)?;
    }
    if height > 64 {
        expect(&mut r, 1, 0)?;
    }
    let q = r.read_bits(8)?;
    if q == 0 {
        return Err(DecodeError::Unsupported("AV1 lossless"));
    }
    expect(&mut r, 1, 0)?;
    let udc = delta(&mut r)?;
    let uac = delta(&mut r)?;
    if udc != uac {
        return Err(DecodeError::Unsupported(
            "AV1 distinct chroma quantizer deltas",
        ));
    }
    expect(&mut r, 1, 0)?;
    expect(&mut r, 1, 0)?;
    expect(&mut r, 1, 0)?;
    let loop_filter = loop_filter_params(&mut r)?;
    let (cdef, alternate) = cdef_sets(&mut r)?;
    if let Some(other) = alternate
        && (cdef.y_pri != 0
            || cdef.y_sec != 0
            || cdef.uv_pri != other.uv_pri
            || cdef.uv_sec != other.uv_sec)
    {
        return Err(DecodeError::Unsupported("AV1 CDEF set layout"));
    }
    let tx_mode_select = r.read_bits(1)? != 0;
    if inter {
        expect(&mut r, 1, 0)?;
    }
    expect(&mut r, 1, 0)?;
    if inter {
        for _ in 0..7 {
            expect(&mut r, 1, 0)?;
        }
    }
    r.align_zero()?;
    let header = FrameHeader {
        kind,
        width,
        height,
        base_q_idx: q,
        chroma_delta_q: udc,
        loop_filter,
        tx_mode_select,
        disable_cdf_update,
        cdef,
        cdef_alternate: alternate,
        references,
    };
    Ok((header, r.remaining_bytes()?))
}

/// `loop_filter_params()` (AV1 §5.9.11) of a 4:2:0 stream; the subset
/// has no loop filter deltas.
fn loop_filter_params(r: &mut BitReader<'_>) -> Result<LoopFilterParams, DecodeError> {
    let mut params = LoopFilterParams::OFF;
    params.level[0] = r.read_bits(6)? as u8;
    params.level[1] = r.read_bits(6)? as u8;
    if params.is_on() {
        params.level[2] = r.read_bits(6)? as u8;
        params.level[3] = r.read_bits(6)? as u8;
    }
    params.sharpness = r.read_bits(3)? as u8;
    if r.read_bits(1)? != 0 {
        return Err(DecodeError::Unsupported("AV1 loop filter deltas"));
    }
    Ok(params)
}

fn cdef_sets(r: &mut BitReader<'_>) -> Result<(CdefParams, Option<CdefParams>), DecodeError> {
    let damping = r.read_bits(2)? as u8;
    let bits = r.read_bits(2)?;
    if bits > 1 {
        return Err(DecodeError::Unsupported("AV1 more than two CDEF sets"));
    }
    let mut strength = || -> Result<CdefParams, DecodeError> {
        Ok(CdefParams {
            damping_minus_3: damping,
            y_pri: r.read_bits(4)? as u8,
            y_sec: r.read_bits(2)? as u8,
            uv_pri: r.read_bits(4)? as u8,
            uv_sec: r.read_bits(2)? as u8,
        })
    };
    let first = strength()?;
    Ok((first, if bits == 1 { Some(strength()?) } else { None }))
}
