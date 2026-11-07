//! Safe decoder for the progressive, one-reference CABAC subset emitted here.
mod bits;
mod cabac;
mod headers;
mod residual;
mod syntax;
#[cfg(test)]
mod tests;
use crate::cabac::SliceKind;
use crate::macroblock::{self, Elimination, MbQuantizers, Prediction};
use crate::mbinfo::{MbKind, Neighbours};
use crate::mc::McKernels;
use crate::predict::{self, Availability};
use headers::Sps;
pub use nc_common::decode::DecodeError;
use nc_common::decode::{annex_b_units, unescape_rbsp};
use nc_common::{Picture, PlaneIndex};
use nc_dsp::{BlockSize, Dsp, H264Quantizer};
type Result<T> = std::result::Result<T, DecodeError>;
/// Decode one emitted Annex-B access unit per call, retaining the last reference.
/// Other H.264 profiles/tools are rejected rather than silently misdecoded.
#[derive(Debug)]
pub struct Decoder {
    sps: Option<Sps>,
    pps: bool,
    reference: Option<Picture>,
    dsp: Dsp,
    mc: McKernels,
}
impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}
impl Decoder {
    /// Create an empty decoder. The first packet must include SPS/PPS and IDR.
    #[must_use]
    pub fn new() -> Self {
        let dsp = Dsp::new();
        let mc = McKernels::new(&dsp);
        Self {
            sps: None,
            pps: false,
            reference: None,
            dsp,
            mc,
        }
    }
    /// Decode a complete emitted access unit into visible-size I420 pixels.
    ///
    /// # Errors
    /// Rejects truncated, malformed, unsupported or excessively large input.
    pub fn decode(&mut self, packet: &[u8]) -> Result<Picture> {
        if packet.len() > 64 * 1024 * 1024 {
            return Err(DecodeError::Unsupported("H264 packet allocation limit"));
        }
        let mut frame = None;
        for unit in annex_b_units(packet)? {
            if frame.is_some() {
                return Err(DecodeError::Unsupported("NAL after picture"));
            }
            let (&header, payload) = unit.split_first().ok_or(DecodeError::Truncated)?;
            if header & 0x60 == 0 {
                return Err(DecodeError::Unsupported("non-reference NAL"));
            }
            if header & 0x80 != 0 {
                return Err(DecodeError::Malformed("forbidden NAL bit"));
            }
            let data = unescape_rbsp(payload)?;
            match header & 31 {
                7 => {
                    self.sps = Some(headers::sps(&data)?);
                }
                8 => {
                    headers::pps(&data)?;
                    self.pps = true;
                }
                1 | 5 => {
                    if frame.is_some() {
                        return Err(DecodeError::Unsupported("multiple slices per packet"));
                    }
                    let sps = self.sps.ok_or(DecodeError::Malformed("missing SPS"))?;
                    if !self.pps {
                        return Err(DecodeError::Malformed("missing PPS"));
                    }
                    frame = Some(self.picture(&data, header & 31 == 5, sps)?);
                }
                _ => return Err(DecodeError::Unsupported("NAL type outside emitted subset")),
            }
        }
        let mut recon = frame.ok_or(DecodeError::Malformed("no H264 picture"))?;
        let sps = self.sps.ok_or(DecodeError::Malformed("missing SPS"))?;
        let mut visible = Picture::new(sps.width, sps.height, 0)?;
        for plane in PlaneIndex::ALL {
            let source = recon.plane(plane).view();
            let mut dest = visible.plane_mut(plane).view_mut();
            for y in 0..dest.height() {
                let width = dest.width();
                dest.row_mut(y).copy_from_slice(&source.row(y)[..width]);
            }
        }
        recon.extend_borders();
        self.reference = Some(recon);
        Ok(visible)
    }
    fn picture(&self, data: &[u8], idr: bool, sps: Sps) -> Result<Picture> {
        let (kind, qp, payload) = headers::slice(data, idr)?;
        if kind == SliceKind::P
            && self
                .reference
                .as_ref()
                .is_none_or(|r| r.width() != sps.cols * 16 || r.height() != sps.rows * 16)
        {
            return Err(DecodeError::Malformed("missing compatible reference"));
        }
        let mut c = cabac::Cabac::new(payload, kind, qp)?;
        let mut recon = Picture::new(sps.cols * 16, sps.rows * 16, 64)?;
        let mut mbs = vec![None; sps.cols * sps.rows];
        let quant = MbQuantizers::new(
            qp,
            Elimination {
                luma_8x8: 0,
                luma_mb: 0,
                chroma_ac: 0,
            },
            6,
            1.0,
            1.0,
        );
        for index in 0..mbs.len() {
            let (col, row) = (index % sps.cols, index / sps.cols);
            let nb = Neighbours::of(&mbs, sps.cols, col, row);
            let mb = syntax::macroblock(&mut c, kind, &nb)?;
            let (x, y) = (col * 16, row * 16);
            self.reconstruct(&mut recon, &mb, x, y, qp, &quant)?;
            mbs[index] = Some(mb.info);
            let end = c.terminate()?;
            if end != (index + 1 == mbs.len()) {
                return Err(DecodeError::Malformed("slice macroblock count"));
            }
        }
        crate::deblock::deblock_picture(&mut recon, &mbs, sps.cols, qp);
        Ok(recon)
    }
    fn reconstruct(
        &self,
        recon: &mut Picture,
        mb: &syntax::Macroblock,
        x: usize,
        y: usize,
        qp: u8,
        q: &MbQuantizers,
    ) -> Result<()> {
        let mut pred = Prediction::ZERO;
        if mb.info.is_intra() {
            let avail = Availability::at(x, y);
            if !predict::ChromaMode::usable(avail).any(|m| m == mb.info.chroma_pred_mode) {
                return Err(DecodeError::Malformed("unavailable chroma intra samples"));
            }
            for (comp, plane) in [PlaneIndex::U, PlaneIndex::V].into_iter().enumerate() {
                pred.chroma[comp] = predict::chroma_8x8(
                    &recon.plane(plane).view(),
                    x / 2,
                    y / 2,
                    mb.info.chroma_pred_mode,
                );
            }
            if mb.info.kind == MbKind::Intra4x4 {
                self.intra4(recon, mb, x, y, qp)?;
            } else {
                if !predict::Intra16x16Mode::usable(avail).any(|m| m == mb.luma_mode) {
                    return Err(DecodeError::Malformed("unavailable luma intra samples"));
                }
                pred.luma =
                    predict::luma_16x16(&recon.plane(PlaneIndex::Y).view(), x, y, mb.luma_mode);
            }
        } else {
            macroblock::predict_inter(
                &self.mc,
                self.reference
                    .as_ref()
                    .ok_or(DecodeError::Malformed("missing reference"))?,
                x,
                y,
                &mb.info.mvs,
                &mut pred,
            );
        }
        macroblock::reconstruct_macroblock(&self.dsp, recon, &pred, x, y, &mb.residual, q);
        Ok(())
    }
    fn intra4(
        &self,
        recon: &mut Picture,
        mb: &syntax::Macroblock,
        x: usize,
        y: usize,
        qp: u8,
    ) -> Result<()> {
        let quant = H264Quantizer::new(qp, true);
        let size = BlockSize::new(4, 4).ok_or(DecodeError::Malformed("4x4 kernel"))?;
        for index in 0..16 {
            let (bx, by) = crate::intra4x4::block_position(index);
            let (px, py) = (x + bx * 4, y + by * 4);
            let nb = crate::intra4x4::Neighbours::gather(
                &recon.plane(PlaneIndex::Y).view(),
                px,
                py,
                bx,
                by,
                x + 16 < recon.width(),
            );
            let mode = mb.info.intra_4x4_modes[by * 4 + bx];
            if !nb.allows(mode) {
                return Err(DecodeError::Malformed("unavailable Intra4x4 samples"));
            }
            let pred = nb.predict(mode);
            let mut scaled = [[0i32; 16]; 1];
            let mut block = [[0i32; 16]; 1];
            self.dsp.h264_dequantize_4x4(
                &mb.residual.luma[by * 4 + bx..=by * 4 + bx],
                &quant,
                &mut scaled,
            );
            self.dsp.h264_inverse_4x4(&scaled, &mut block);
            let residual = block[0].map(|v| v as i16);
            let mut dst = recon
                .plane_mut(PlaneIndex::Y)
                .region_mut(px as isize, py as isize, 4, 4)
                .ok_or(DecodeError::Malformed("intra destination"))?;
            for row in 0..4 {
                dst.row_mut(row)
                    .copy_from_slice(&pred[row * 4..row * 4 + 4]);
            }
            self.dsp.add_residual(size, &mut dst, &residual, 4);
        }
        Ok(())
    }
}
