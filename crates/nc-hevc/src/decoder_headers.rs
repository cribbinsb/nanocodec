//! Parse the independently signalled HEVC Main 8-bit single-reference subset.
use crate::contexts::SliceKind;
use nc_common::decode::{BitReader, DecodeError};

#[derive(Debug, Clone, Copy)]
pub(super) struct Sequence {
    pub width: usize,
    pub height: usize,
    pub max_tu: u8,
    pub inter_depth: u8,
}
#[derive(Debug, Clone, Copy)]
pub(super) struct Parameters {
    pub qp: i32,
    pub chroma_offset: i32,
    pub beta: i32,
    pub tc: i32,
    pub sign_hiding: bool,
}
pub(super) struct Slice<'a> {
    pub kind: SliceKind,
    pub qp: i32,
    pub sao: (bool, bool),
    pub data: &'a [u8],
}
fn eq(actual: u32, expected: u32, field: &'static str) -> Result<(), DecodeError> {
    if actual == expected {
        Ok(())
    } else {
        Err(DecodeError::Unsupported(field))
    }
}
fn flag(r: &mut BitReader<'_>, expected: bool, field: &'static str) -> Result<(), DecodeError> {
    eq(u32::from(r.read_bit()?), u32::from(expected), field)
}
fn ue(r: &mut BitReader<'_>, expected: u32, field: &'static str) -> Result<(), DecodeError> {
    let value = r.read_ue()?;
    eq(value, expected, field)
}
fn profile(r: &mut BitReader<'_>) -> Result<(), DecodeError> {
    eq(r.read_bits(2)?, 0, "profile space")?;
    flag(r, false, "high tier")?;
    eq(r.read_bits(5)?, 1, "Main profile")?;
    r.skip_bits(88)?;
    Ok(())
}
pub(super) fn vps(bytes: &[u8]) -> Result<(), DecodeError> {
    let mut r = BitReader::new(bytes);
    eq(r.read_bits(4)?, 0, "VPS id")?;
    eq(r.read_bits(2)?, 3, "base layer flags")?;
    eq(r.read_bits(6)?, 0, "multiple layers")?;
    eq(r.read_bits(3)?, 0, "VPS sublayers")?;
    flag(&mut r, true, "temporal nesting")?;
    eq(r.read_bits(16)?, 65535, "VPS reserved bits")?;
    profile(&mut r)?;
    flag(&mut r, true, "VPS ordering")?;
    ue(&mut r, 1, "DPB size")?;
    ue(&mut r, 0, "picture reordering")?;
    ue(&mut r, 0, "latency")?;
    eq(r.read_bits(6)?, 0, "maximum layer")?;
    ue(&mut r, 0, "layer sets")?;
    flag(&mut r, false, "VPS timing")?;
    flag(&mut r, false, "VPS extension")?;
    r.trailing_bits()?;
    if r.remaining_bits() != 0 {
        return Err(DecodeError::Malformed("VPS trailing data"));
    }
    Ok(())
}
pub(super) fn sequence(bytes: &[u8]) -> Result<Sequence, DecodeError> {
    let mut r = BitReader::new(bytes);
    eq(r.read_bits(4)?, 0, "VPS id")?;
    eq(r.read_bits(3)?, 0, "SPS sublayers")?;
    flag(&mut r, true, "temporal nesting")?;
    profile(&mut r)?;
    ue(&mut r, 0, "SPS id")?;
    ue(&mut r, 1, "chroma format")?;
    let width = r.read_ue()? as usize;
    let height = r.read_ue()? as usize;
    if width == 0
        || height == 0
        || width > 8192
        || height > 8192
        || width * height > 16_777_216
        || !width.is_multiple_of(8)
        || !height.is_multiple_of(8)
    {
        return Err(DecodeError::Unsupported("picture dimensions"));
    }
    flag(&mut r, false, "conformance crop")?;
    ue(&mut r, 0, "luma bitdepth")?;
    ue(&mut r, 0, "chroma bitdepth")?;
    ue(&mut r, 4, "POC width")?;
    flag(&mut r, true, "sublayer ordering")?;
    ue(&mut r, 1, "DPB size")?;
    ue(&mut r, 0, "picture reordering")?;
    ue(&mut r, 0, "latency")?;
    ue(&mut r, 0, "minimum CU")?;
    ue(&mut r, 3, "CTU size")?;
    ue(&mut r, 0, "minimum TU")?;
    let max_tu = r
        .read_ue()?
        .checked_add(2)
        .ok_or(DecodeError::Malformed("maximum TU"))?;
    if !(4..=5).contains(&max_tu) {
        return Err(DecodeError::Unsupported("maximum TU size"));
    }
    let inter_depth = r.read_ue()?;
    if inter_depth > 2 {
        return Err(DecodeError::Unsupported("inter transform depth"));
    }
    ue(&mut r, 0, "intra transform depth")?;
    flag(&mut r, false, "scaling lists")?;
    flag(&mut r, false, "asymmetric partitions")?;
    flag(&mut r, true, "SAO support")?;
    flag(&mut r, false, "PCM")?;
    ue(&mut r, 1, "reference sets")?;
    ue(&mut r, 1, "negative references")?;
    ue(&mut r, 0, "positive references")?;
    ue(&mut r, 0, "reference delta POC")?;
    flag(&mut r, true, "reference used")?;
    flag(&mut r, false, "long term references")?;
    flag(&mut r, true, "temporal MVP")?;
    flag(&mut r, false, "strong smoothing")?;
    flag(&mut r, false, "VUI")?;
    flag(&mut r, false, "SPS extension")?;
    r.trailing_bits()?;
    if r.remaining_bits() != 0 {
        return Err(DecodeError::Malformed("SPS trailing data"));
    }
    Ok(Sequence {
        width,
        height,
        max_tu: max_tu as u8,
        inter_depth: inter_depth as u8,
    })
}
pub(super) fn parameters(bytes: &[u8]) -> Result<Parameters, DecodeError> {
    let mut r = BitReader::new(bytes);
    ue(&mut r, 0, "PPS id")?;
    ue(&mut r, 0, "SPS id")?;
    flag(&mut r, false, "dependent slices")?;
    flag(&mut r, false, "output flags")?;
    eq(r.read_bits(3)?, 0, "extra header bits")?;
    let sign_hiding = r.read_bit()?;
    flag(&mut r, false, "CABAC init")?;
    ue(&mut r, 0, "L0 references")?;
    ue(&mut r, 0, "L1 references")?;
    let qp = r
        .read_se()?
        .checked_add(26)
        .ok_or(DecodeError::Malformed("PPS QP"))?;
    if !(0..=51).contains(&qp) {
        return Err(DecodeError::Malformed("PPS QP"));
    }
    for field in ["constrained intra", "transform skip", "CU QP delta"] {
        flag(&mut r, false, field)?;
    }
    let chroma_offset = r.read_se()?;
    if !(-12..=12).contains(&chroma_offset) || r.read_se()? != chroma_offset {
        return Err(DecodeError::Unsupported("chroma QP offsets"));
    }
    for field in [
        "slice chroma QP",
        "weighted prediction",
        "weighted biprediction",
        "transquant bypass",
        "tiles",
        "wavefront",
        "cross-slice filtering",
    ] {
        flag(&mut r, false, field)?;
    }
    flag(&mut r, true, "deblock control")?;
    flag(&mut r, false, "deblock override")?;
    flag(&mut r, false, "deblock disabled")?;
    let beta = r.read_se()?;
    let tc = r.read_se()?;
    if !(-6..=6).contains(&beta) || !(-6..=6).contains(&tc) {
        return Err(DecodeError::Malformed("deblock offsets"));
    }
    flag(&mut r, false, "PPS scaling lists")?;
    flag(&mut r, false, "reference lists")?;
    ue(&mut r, 0, "parallel merge level")?;
    flag(&mut r, false, "slice header extension")?;
    flag(&mut r, false, "PPS extension")?;
    r.trailing_bits()?;
    if r.remaining_bits() != 0 {
        return Err(DecodeError::Malformed("PPS trailing data"));
    }
    Ok(Parameters {
        qp,
        chroma_offset,
        beta,
        tc,
        sign_hiding,
    })
}
pub(super) fn slice(bytes: &[u8], idr: bool, params: Parameters) -> Result<Slice<'_>, DecodeError> {
    let mut r = BitReader::new(bytes);
    flag(&mut r, true, "multiple slices")?;
    if idr {
        flag(&mut r, false, "prior picture output")?;
    }
    ue(&mut r, 0, "slice PPS")?;
    let expected = if idr { 2 } else { 1 };
    ue(&mut r, expected, "slice type")?;
    if !idr {
        r.read_bits(8)?;
        flag(&mut r, true, "reference set")?;
        flag(&mut r, true, "temporal MVP flag")?;
    }
    let sao = (r.read_bit()?, r.read_bit()?);
    if !idr {
        flag(&mut r, false, "reference count override")?;
        ue(
            &mut r,
            5 - crate::mvpred::MAX_MERGE_CANDIDATES as u32,
            "merge candidate count",
        )?;
    }
    let qp = params
        .qp
        .checked_add(r.read_se()?)
        .ok_or(DecodeError::Malformed("slice QP"))?;
    if !(0..=51).contains(&qp) {
        return Err(DecodeError::Malformed("slice QP"));
    }
    r.trailing_bits()?;
    let data = r.remaining_bytes()?;
    Ok(Slice {
        kind: if idr {
            SliceKind::Intra
        } else {
            SliceKind::Predicted
        },
        qp,
        sao,
        data,
    })
}
