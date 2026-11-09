//! Safe decoder for the progressive, one-reference CABAC subset emitted here,
//! including the layered (hierarchical-P) reference structures, streams
//! with their upper temporal layers removed, and long-term references
//! (streams with lost frames recover from them).
mod bits;
mod cabac;
mod dpb;
mod headers;
mod residual;
mod syntax;
#[cfg(test)]
mod tests;
use crate::cabac::SliceKind;
use crate::macroblock::{self, Elimination, MbQuantizers, Prediction, Residual, ResidualKind};
use crate::mbinfo::{MbKind, Neighbours};
use crate::mbqp::QpTracker;
use crate::mc::McKernels;
use crate::predict::{self, Availability};
use dpb::Dpb;
use headers::{SliceHeader, Sps};
pub use nc_common::decode::DecodeError;
use nc_common::decode::{annex_b_units, unescape_rbsp};
use nc_common::{ColourInfo, Picture, PlaneIndex};
use nc_dsp::{BlockSize, Dsp, H264Quantizer};
type Result<T> = std::result::Result<T, DecodeError>;
/// NAL unit header fields (§7.3.1).
/// Number of 8-bit QP values (0..=51).
const QP_COUNT: usize = 52;
/// Inter rounding of the dequantising-only quantisers (unused when decoding).
const DEQUANT_ROUNDING_DIVISOR: u8 = 6;
const NAL_TYPE_MASK: u8 = 0x1f;
const NAL_REF_IDC_MASK: u8 = 0x60;
const NAL_TYPE_NON_IDR_SLICE: u8 = 1;
const NAL_TYPE_IDR_SLICE: u8 = 5;
/// Decode one emitted Annex-B access unit per call, retaining the reference frames.
/// Other H.264 profiles/tools are rejected rather than silently misdecoded.
#[derive(Debug)]
pub struct Decoder {
    sps: Option<Sps>,
    /// The active PPS, once one is seen.
    pps: Option<headers::Pps>,
    dpb: Dpb,
    dsp: Dsp,
    mc: McKernels,
}
impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}
impl Decoder {
    /// Test hook: overwrite every reference picture with `value`, as a
    /// decoder that lost a frame would hold wrong references.
    #[cfg(test)]
    pub(crate) fn corrupt_references(&mut self, value: u8) {
        self.dpb.corrupt_pictures(value);
    }
    /// Create an empty decoder. The first packet must include SPS/PPS and IDR.
    #[must_use]
    pub fn new() -> Self {
        let dsp = Dsp::new();
        let mc = McKernels::new(&dsp);
        Self {
            sps: None,
            pps: None,
            dpb: Dpb::default(),
            dsp,
            mc,
        }
    }
    /// Colour signalling of the active SPS (`None` before the first one).
    #[must_use]
    pub fn colour(&self) -> Option<ColourInfo> {
        self.sps.map(|sps| sps.colour)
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
        let mut reference_marking = None;
        for unit in annex_b_units(packet)? {
            if frame.is_some() {
                return Err(DecodeError::Unsupported("NAL after picture"));
            }
            let (&header, payload) = unit.split_first().ok_or(DecodeError::Truncated)?;
            let nal_type = header & NAL_TYPE_MASK;
            let reference = header & NAL_REF_IDC_MASK != 0;
            // Only P slices of the top temporal layer are non-reference.
            if !reference && nal_type != NAL_TYPE_NON_IDR_SLICE {
                return Err(DecodeError::Unsupported("non-reference NAL"));
            }
            if header & 0x80 != 0 {
                return Err(DecodeError::Malformed("forbidden NAL bit"));
            }
            let data = unescape_rbsp(payload)?;
            match nal_type {
                7 => {
                    self.sps = Some(headers::sps(&data)?);
                }
                8 => {
                    self.pps = Some(headers::pps(&data)?);
                }
                1 | 5 => {
                    if frame.is_some() {
                        return Err(DecodeError::Unsupported("multiple slices per packet"));
                    }
                    let sps = self.sps.ok_or(DecodeError::Malformed("missing SPS"))?;
                    let pps = self.pps.ok_or(DecodeError::Malformed("missing PPS"))?;
                    let idr = nal_type == NAL_TYPE_IDR_SLICE;
                    let (slice, payload) = headers::slice(&data, idr, reference)?;
                    // The emitted subset keeps one SPS and one PPS, re-sent
                    // (with a new id after a resolution change) before IDRs.
                    if slice.pps_id != pps.id || pps.sps_id != sps.id {
                        return Err(DecodeError::Unsupported("H264 inactive parameter set"));
                    }
                    if idr {
                        self.dpb
                            .start_idr(sps.max_num_ref_frames, sps.frame_num_gaps);
                    } else {
                        self.dpb.fill_gap(slice.frame_num)?;
                    }
                    frame = Some(self.picture(&slice, payload, sps)?);
                    reference_marking = reference.then_some((slice.frame_num, slice.marking));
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
        if let Some((frame_num, marking)) = reference_marking {
            recon.extend_borders();
            self.dpb.mark(frame_num, recon, &marking)?;
        }
        Ok(visible)
    }
    fn picture(&self, slice: &SliceHeader, payload: &[u8], sps: Sps) -> Result<Picture> {
        let (kind, qp) = (slice.kind, slice.qp);
        let chroma_offset = self
            .pps
            .ok_or(DecodeError::Malformed("slice before PPS"))?
            .chroma_qp_offset;
        let reference = match kind {
            SliceKind::P => Some(self.dpb.reference(slice.frame_num, &slice.modifications)?),
            SliceKind::I => None,
        };
        if reference.is_some_and(|r| r.width() != sps.cols * 16 || r.height() != sps.rows * 16) {
            return Err(DecodeError::Malformed("missing compatible reference"));
        }
        let mut c = cabac::Cabac::new(payload, kind, slice.cabac_init_idc, qp)?;
        let mut recon = Picture::new(sps.cols * 16, sps.rows * 16, 64)?;
        let mut mbs = vec![None; sps.cols * sps.rows];
        // Dequantisation only: the elimination and rounding settings do not matter.
        let mut quantizers: Vec<Option<MbQuantizers>> = vec![None; QP_COUNT];
        let mut tracker = QpTracker::new(qp);
        let mut residual = Residual::empty(ResidualKind::Inter);
        for index in 0..mbs.len() {
            let (col, row) = (index % sps.cols, index / sps.cols);
            let nb = Neighbours::of(&mbs, sps.cols, col, row);
            let mb = syntax::macroblock(&mut c, kind, &nb, &mut tracker, &mut residual)?;
            let (x, y) = (col * 16, row * 16);
            let mb_qp = mb.info.qp;
            let quant = quantizers[usize::from(mb_qp)].get_or_insert_with(|| {
                MbQuantizers::new(
                    mb_qp,
                    Elimination::NONE,
                    DEQUANT_ROUNDING_DIVISOR,
                    1.0,
                    1.0,
                    chroma_offset,
                )
            });
            self.reconstruct(&mut recon, reference, (&mb, &residual), x, y, mb_qp, quant)?;
            mbs[index] = Some(mb.info);
            let end = c.terminate()?;
            if end != (index + 1 == mbs.len()) {
                return Err(DecodeError::Malformed("slice macroblock count"));
            }
        }
        crate::deblock::deblock_picture(
            &self.dsp,
            &mut recon,
            &mbs,
            sps.cols,
            chroma_offset,
            slice.deblock,
        );
        Ok(recon)
    }
    #[allow(clippy::too_many_arguments)]
    fn reconstruct(
        &self,
        recon: &mut Picture,
        reference: Option<&Picture>,
        (mb, residual): (&syntax::Macroblock, &Residual),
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
                self.intra4(recon, mb, residual, x, y, qp)?;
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
                reference.ok_or(DecodeError::Malformed("missing reference"))?,
                x,
                y,
                &mb.info.mvs,
                &mut pred,
            );
        }
        macroblock::reconstruct_macroblock(&self.dsp, recon, &pred, x, y, residual, q);
        Ok(())
    }
    fn intra4(
        &self,
        recon: &mut Picture,
        mb: &syntax::Macroblock,
        residual: &Residual,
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
                &residual.luma[by * 4 + bx..=by * 4 + bx],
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
