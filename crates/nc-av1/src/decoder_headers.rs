//! Bounded OBU framing and the exact single-tile headers emitted by nc-av1.
use crate::{
    cdef::CdefParams,
    obu::{FrameHeader, FrameKind, sequence_header},
};
use nc_common::{
    BitWriter,
    decode::{BitReader, DecodeError},
};

pub(super) fn packets(mut packet: &[u8]) -> Result<Vec<(u8, &[u8])>, DecodeError> {
    let mut out = Vec::new();
    while !packet.is_empty() {
        let header = packet[0];
        packet = &packet[1..];
        if header & 0x85 != 0 || header & 2 == 0 {
            return Err(DecodeError::Unsupported("AV1 OBU framing"));
        }
        let mut reader = BitReader::new(packet);
        let size = usize::try_from(reader.read_leb128()?)
            .map_err(|_| DecodeError::Malformed("AV1 OBU size"))?;
        let consumed = reader.position() / 8;
        packet = packet.get(consumed..).ok_or(DecodeError::Truncated)?;
        let payload = packet.get(..size).ok_or(DecodeError::Truncated)?;
        packet = &packet[size..];
        out.push(((header >> 3) & 15, payload));
        if out.len() > 8 {
            return Err(DecodeError::Unsupported("too many AV1 OBUs per packet"));
        }
    }
    Ok(out)
}
pub(super) fn sequence(payload: &[u8]) -> Result<(usize, usize), DecodeError> {
    let mut r = BitReader::new(payload);
    r.skip_bits(3 + 1 + 1 + 1 + 1 + 5 + 12 + 5 + 1)?;
    let wb = r.read_bits(4)? + 1;
    let hb = r.read_bits(4)? + 1;
    let width = r.read_bits(wb)? as usize + 1;
    let height = r.read_bits(hb)? as usize + 1;
    if width > 4096 || height > 2304 || !width.is_multiple_of(8) || !height.is_multiple_of(8) {
        return Err(DecodeError::Unsupported(
            "AV1 dimensions must be multiples of 8 within 4096x2304",
        ));
    }
    if payload != sequence_header(width, height) {
        return Err(DecodeError::Unsupported(
            "AV1 sequence tools outside nc-av1 subset",
        ));
    }
    Ok((width, height))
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
    expect(&mut r, 1, 0)?;
    expect(&mut r, 1, 0)?;
    if inter {
        expect(&mut r, 3, 0)?;
        expect(&mut r, 8, 1)?;
        for _ in 0..7 {
            expect(&mut r, 3, 0)?;
        }
        expect(&mut r, 1, 0)?;
        expect(&mut r, 1, 0)?;
        expect(&mut r, 1, 0)?;
        expect(&mut r, 2, 0)?;
        expect(&mut r, 1, 0)?;
    } else {
        expect(&mut r, 1, 0)?;
    }
    expect(&mut r, 1, 0)?;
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
    expect(&mut r, 6, 0)?;
    expect(&mut r, 6, 0)?;
    expect(&mut r, 3, 0)?;
    expect(&mut r, 1, 0)?;
    let (cdef, alternate) = cdef_sets(&mut r)?;
    if let Some(other) = alternate
        && (cdef.y_pri != 0
            || cdef.y_sec != 0
            || cdef.uv_pri != other.uv_pri
            || cdef.uv_sec != other.uv_sec)
    {
        return Err(DecodeError::Unsupported("AV1 CDEF set layout"));
    }
    expect(&mut r, 1, 0)?;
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
        cdef,
        cdef_alternate: alternate,
    };
    let mut canonical = BitWriter::new();
    header.write(&mut canonical);
    if payload.get(..r.position() / 8) != Some(canonical.into_bytes().as_slice()) {
        return Err(DecodeError::Malformed("AV1 noncanonical frame header"));
    }
    Ok((header, r.remaining_bytes()?))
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
