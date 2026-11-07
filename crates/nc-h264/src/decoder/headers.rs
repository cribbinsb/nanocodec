//! Strict parsing of nanocodec's progressive High-profile parameter sets.
use super::bits::Bits;
use super::{DecodeError, Result};
use crate::cabac::SliceKind;
#[derive(Debug, Clone, Copy)]
pub(super) struct Sps {
    pub cols: usize,
    pub rows: usize,
    pub width: usize,
    pub height: usize,
}
pub(super) fn sps(data: &[u8]) -> Result<Sps> {
    let mut b = Bits::new(data);
    if b.bits(8)? != 100 {
        return Err(DecodeError::Unsupported("H264 profile"));
    }
    b.bits(8)?;
    b.bits(8)?;
    b.expect(0)?;
    b.expect(1)?;
    b.expect(0)?;
    b.expect(0)?;
    if b.bit()? || b.bit()? {
        return Err(DecodeError::Unsupported("H264 scaling/bypass"));
    }
    b.expect(0)?;
    b.expect(2)?;
    b.expect(1)?;
    if b.bit()? {
        return Err(DecodeError::Unsupported("frame gaps"));
    }
    let cols = b
        .ue()?
        .checked_add(1)
        .ok_or(DecodeError::Malformed("SPS width"))? as usize;
    let rows = b
        .ue()?
        .checked_add(1)
        .ok_or(DecodeError::Malformed("SPS height"))? as usize;
    if cols > 512 || rows > 512 || cols * rows > 32768 {
        return Err(DecodeError::Unsupported("picture allocation limit"));
    }
    if !b.bit()? || !b.bit()? {
        return Err(DecodeError::Unsupported("interlaced H264"));
    }
    let (mut left, mut right, mut top, mut bottom) = (0, 0, 0, 0);
    if b.bit()? {
        left = b.ue()? as usize;
        right = b.ue()? as usize;
        top = b.ue()? as usize;
        bottom = b.ue()? as usize;
    }
    if left != 0 || top != 0 || right >= 8 || bottom >= 8 {
        return Err(DecodeError::Unsupported("H264 crop"));
    }
    // VUI is not needed for reconstruction; fully consume the emitted subset.
    if b.bit()? {
        for _ in 0..4 {
            if b.bit()? {
                return Err(DecodeError::Unsupported("H264 VUI"));
            }
        }
        if b.bit()? {
            b.bits(32)?;
            b.bits(32)?;
            b.bit()?;
        }
        for _ in 0..3 {
            if b.bit()? {
                return Err(DecodeError::Unsupported("H264 HRD"));
            }
        }
        if b.bit()? {
            b.bit()?;
            for _ in 0..6 {
                b.ue()?;
            }
        }
    }
    b.trailing()?;
    Ok(Sps {
        cols,
        rows,
        width: cols * 16 - 2 * right,
        height: rows * 16 - 2 * bottom,
    })
}
pub(super) fn pps(data: &[u8]) -> Result<()> {
    let mut b = Bits::new(data);
    b.expect(0)?;
    b.expect(0)?;
    if !b.bit()? || b.bit()? {
        return Err(DecodeError::Unsupported("H264 PPS entropy/order"));
    }
    for _ in 0..3 {
        b.expect(0)?;
    }
    if b.bit()? || b.bits(2)? != 0 {
        return Err(DecodeError::Unsupported("weighted prediction"));
    }
    for _ in 0..3 {
        if b.se()? != 0 {
            return Err(DecodeError::Unsupported("H264 PPS quantizer offset"));
        }
    }
    if !b.bit()? || b.bit()? || b.bit()? || !b.bit()? || b.bit()? || b.se()? != 0 {
        return Err(DecodeError::Unsupported("H264 PPS tools"));
    }
    b.trailing()?;
    Ok(())
}
pub(super) fn slice(data: &[u8], idr: bool) -> Result<(SliceKind, u8, &[u8])> {
    let mut b = Bits::new(data);
    b.expect(0)?;
    let kind = match b.ue()? {
        7 if idr => SliceKind::I,
        5 if !idr => SliceKind::P,
        _ => return Err(DecodeError::Unsupported("H264 slice type")),
    };
    b.expect(0)?;
    b.bits(4)?;
    if idr {
        b.ue()?;
        if b.bit()? || b.bit()? {
            return Err(DecodeError::Unsupported("IDR marking"));
        }
    } else {
        if b.bit()? || b.bit()? || b.bit()? {
            return Err(DecodeError::Unsupported("P reference lists"));
        }
        b.expect(0)?;
    }
    let qp = 26i64 + i64::from(b.se()?);
    if !(0..=51).contains(&qp) {
        return Err(DecodeError::Malformed("slice QP"));
    }
    b.expect(0)?;
    if b.se()? != 0 || b.se()? != 0 {
        return Err(DecodeError::Unsupported("deblock offsets"));
    }
    b.align_cabac()?;
    Ok((kind, qp as u8, &data[b.position() / 8..]))
}
