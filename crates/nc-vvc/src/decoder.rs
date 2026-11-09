//! Bounded decoder for our H.266 intra subset; rejects unsupported tools.
//!
//! Parameter sets are deliberately restricted to the emitted configuration.
//! Headers are parsed before allocation, then checked against canonical syntax.
use crate::{contexts::Contexts, decoder_cabac::Reader, headers, recon};
use nc_common::{
    Picture, PlaneIndex,
    decode::{BitReader, DecodeError, Result, annex_b_units, unescape_rbsp},
};

/// Decoder for this crate's experimental all-intra VVC streams.
#[derive(Debug, Default)]
pub struct Decoder {
    dimensions: Option<(usize, usize)>,
    pps_ready: bool,
}
impl Decoder {
    /// An empty decoder, awaiting SPS and PPS.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Decode one Annex-B access unit containing exactly one IDR picture.
    /// # Errors
    /// Rejects truncated/malformed data and syntax outside the emitted subset.
    pub fn decode(&mut self, packet: &[u8]) -> Result<Picture> {
        let mut picture = None;
        for unit in annex_b_units(packet)? {
            if unit.len() < 2 {
                return Err(DecodeError::Truncated);
            }
            if unit[0] != 0 || unit[1] & 7 != 1 {
                return Err(DecodeError::Unsupported("VVC layer/temporal id"));
            }
            let rbsp = unescape_rbsp(&unit[2..])?;
            match unit[1] >> 3 {
                headers::SPS_NUT if picture.is_none() => {
                    self.dimensions = Some(parse_sps(&rbsp)?);
                    self.pps_ready = false;
                }
                headers::PPS_NUT if picture.is_none() => {
                    let (w, h) = self
                        .dimensions
                        .ok_or(DecodeError::Malformed("PPS before SPS"))?;
                    if rbsp != headers::pps(w, h) {
                        return Err(DecodeError::Unsupported("VVC PPS tools"));
                    }
                    self.pps_ready = true;
                }
                headers::IDR_N_LP if picture.is_none() && self.pps_ready => {
                    let (w, h) = self
                        .dimensions
                        .ok_or(DecodeError::Malformed("slice before SPS"))?;
                    picture = Some(decode_slice(&rbsp, w, h)?);
                }
                _ => {
                    return Err(DecodeError::Unsupported(
                        "VVC NAL type/order or missing PPS",
                    ));
                }
            }
        }
        picture.ok_or(DecodeError::Malformed("missing VVC picture"))
    }
}

fn parse_sps(bytes: &[u8]) -> Result<(usize, usize)> {
    let mut r = BitReader::new(bytes);
    // The subset has a fixed 48-bit prefix (IDs, PTL without GCI/subprofiles).
    r.skip_bits(48)?;
    r.skip_bits(2)?; // GDR and resampling
    let cw = r.read_ue()? as usize;
    let ch = r.read_ue()? as usize;
    if cw == 0
        || ch == 0
        || cw > headers::MAX_DIMENSION
        || ch > headers::MAX_DIMENSION
        || !cw.is_multiple_of(headers::CTU_SIZE)
        || !ch.is_multiple_of(headers::CTU_SIZE)
    {
        return Err(DecodeError::Unsupported("VVC coded dimensions"));
    }
    let (mut width, mut height) = (cw, ch);
    if r.read_bit()? {
        let left = r.read_ue()?;
        let right = r.read_ue()? as usize;
        let top = r.read_ue()?;
        let bottom = r.read_ue()? as usize;
        if left != 0 || top != 0 || right >= cw / 2 || bottom >= ch / 2 {
            return Err(DecodeError::Malformed("VVC conformance window"));
        }
        width -= 2 * right;
        height -= 2 * bottom;
    }
    if bytes != headers::sps(width, height) {
        return Err(DecodeError::Unsupported("VVC SPS tools"));
    }
    Ok((width, height))
}

fn decode_slice(bytes: &[u8], width: usize, height: usize) -> Result<Picture> {
    let mut r = BitReader::new(bytes);
    r.skip_bits(15)?; // embedded PH flags, PPS id, POC, no-output flag
    let qp = 26i64 + i64::from(r.read_se()?);
    if !(0..=i64::from(headers::MAX_QP)).contains(&qp) {
        return Err(DecodeError::Malformed("VVC QP"));
    }
    let qp = qp as u32;
    r.trailing_bits()?;
    let prefix = headers::slice(qp);
    if !bytes.starts_with(&prefix) {
        return Err(DecodeError::Unsupported("VVC slice header"));
    }
    let mut reader = Reader::new(r.remaining_bytes()?)?;
    let mut contexts = Contexts::new(qp);
    let (cw, ch) = headers::coded_size(width, height);
    let mut picture = Picture::new(cw, ch, 0)?;
    for y in (0..ch).step_by(headers::CTU_SIZE) {
        for x in (0..cw).step_by(headers::CTU_SIZE) {
            let levels = read_block(&mut reader, &mut contexts)?;
            for plane in PlaneIndex::ALL {
                let shift = usize::from(plane != PlaneIndex::Y);
                let (px, py) = (x >> shift, y >> shift);
                let pred = recon::prediction(&picture, plane, px, py);
                recon::store(
                    &mut picture,
                    plane,
                    px,
                    py,
                    &pred,
                    levels[plane as usize],
                    qp,
                );
            }
        }
    }
    if !reader.terminate()? {
        return Err(DecodeError::Malformed("missing VVC end of slice"));
    }
    let mut visible = Picture::new(width, height, 0)?;
    for plane in PlaneIndex::ALL {
        let src = picture.plane(plane).view();
        let mut dst = visible.plane_mut(plane).view_mut();
        for y in 0..dst.height() {
            let row = dst.row_mut(y);
            row.copy_from_slice(&src.row(y)[..row.len()]);
        }
    }
    Ok(visible)
}

fn read_block(r: &mut Reader<'_>, c: &mut Contexts) -> Result<[i32; 3]> {
    if !r.bin(&mut c.mpm)? || !r.bin(&mut c.planar)? || r.bypass()? || r.bin(&mut c.chroma_mode)? {
        return Err(DecodeError::Unsupported("VVC intra mode"));
    }
    let cb = r.bin(&mut c.cbf_cb)?;
    let cr = r.bin(&mut c.cbf_cr[usize::from(cb)])?;
    let y = r.bin(&mut c.cbf_y)?;
    let mut levels = [0; 3];
    for (plane, present) in [y, cb, cr].into_iter().enumerate() {
        if present {
            levels[plane] = read_residual(r, c, usize::from(plane != 0))?;
        }
    }
    Ok(levels)
}

fn read_residual(r: &mut Reader<'_>, c: &mut Contexts, ch: usize) -> Result<i32> {
    if r.bin(&mut c.last_x[ch])? || r.bin(&mut c.last_y[ch])? {
        return Err(DecodeError::Unsupported("VVC AC coefficients"));
    }
    let mut magnitude = 1;
    if r.bin(&mut c.greater1[ch])? {
        let parity = u32::from(r.bin(&mut c.parity[ch])?);
        magnitude = 2 + parity;
        if r.bin(&mut c.greater2[ch])? {
            magnitude = 4 + parity + 2 * read_remainder(r)?;
        }
    }
    if magnitude > 32767 {
        return Err(DecodeError::Malformed("VVC coefficient range"));
    }
    Ok(if r.bypass()? {
        -(magnitude as i32)
    } else {
        magnitude as i32
    })
}

fn read_remainder(r: &mut Reader<'_>) -> Result<u32> {
    let mut prefix = 0;
    while r.bypass()? {
        prefix += 1;
        if prefix > 19 {
            return Err(DecodeError::Malformed("VVC residual prefix"));
        }
    }
    if prefix < 5 {
        Ok(prefix)
    } else {
        let bits = prefix - 5;
        Ok(5 + ((1 << bits) - 1) + r.bypass_bits(bits)?)
    }
}
