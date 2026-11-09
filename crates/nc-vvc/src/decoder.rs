//! Bounded decoder for our H.266 intra/inter subset; rejects unsupported tools.
//!
//! Parameter sets are deliberately restricted to the emitted configuration.
//! Headers are parsed before allocation, then checked against canonical syntax.
use crate::{
    chroma_qp::ChromaQpTable, contexts::Contexts, decoder_cabac::Reader, decoder_syntax, headers,
    inter, motion::MotionGrid, recon,
};
use nc_common::{
    Picture, PlaneIndex,
    decode::{BitReader, DecodeError, Result, annex_b_units, unescape_rbsp},
};
use nc_dsp::Dsp;
use nc_encoder::PredictionMode;

const MAX_PENDING_BYTES: usize = 64 * 1024 * 1024;

/// Decoder for this crate's experimental VVC streams.
#[derive(Debug, Default)]
pub struct Decoder {
    dimensions: Option<(usize, usize)>,
    pps_ready: bool,
    colour: nc_common::ColourInfo,
    /// The SPS's chroma QP map; `None` until an SPS arrives.
    chroma_qp: Option<ChromaQpTable>,
    reference: Option<Picture>,
    next_poc: Option<u8>,
    dsp: Dsp,
    /// Parameter NALs awaiting the next single-slice picture in the streaming API.
    pending: Vec<u8>,
}
impl Decoder {
    /// An empty decoder, awaiting SPS and PPS.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one NAL without its Annex-B start code. Metadata emits no picture.
    ///
    /// This currently accepts the same single-slice I/P subset as `decode`;
    /// unsupported picture types and multi-slice syntax still fail explicitly.
    /// # Errors
    /// Rejects malformed metadata, oversized pending headers and unsupported NALs.
    pub fn push_nal(&mut self, nal: &[u8]) -> Result<Option<Picture>> {
        if nal.len() < 2 {
            return Err(DecodeError::Truncated);
        }
        if nal[0] != 0 || nal[1] & 7 != 1 {
            return Err(DecodeError::Unsupported("VVC layer/temporal id"));
        }
        let kind = nal[1] >> 3;
        if matches!(
            kind,
            super::decoder_metadata::AUD
                | super::decoder_metadata::PREFIX_SEI
                | super::decoder_metadata::SUFFIX_SEI
                | super::decoder_metadata::FILLER
        ) {
            return super::decoder_metadata::validate(kind, &unescape_rbsp(&nal[2..])?)
                .map(|()| None);
        }
        if !matches!(
            kind,
            headers::SPS_NUT | headers::PPS_NUT | headers::IDR_N_LP | headers::TRAIL_NUT
        ) {
            return Err(DecodeError::Unsupported("VVC NAL type"));
        }
        // Bound accumulation independently of any outer transport/framer.
        if nal.len()
            > MAX_PENDING_BYTES
                .saturating_sub(self.pending.len())
                .saturating_sub(4)
        {
            return Err(DecodeError::Unsupported("VVC pending access unit size"));
        }
        if matches!(kind, headers::SPS_NUT | headers::PPS_NUT) {
            self.pending.extend_from_slice(&[0, 0, 0, 1]);
            self.pending.extend_from_slice(nal);
            return Ok(None);
        }
        let mut parameters = std::mem::take(&mut self.pending);
        // The transport already framed the slice: borrow it directly instead
        // of copying and scanning its CABAC payload for Annex-B start codes.
        let result = if parameters.is_empty() {
            self.decode_units(std::iter::once(nal))
        } else {
            annex_b_units(&parameters)
                .and_then(|units| self.decode_units(units.into_iter().chain(std::iter::once(nal))))
        };
        parameters.clear();
        self.pending = parameters;
        result.map(Some)
    }

    /// Complete a NAL stream. This subset has no reordered output to drain.
    /// # Errors
    /// Rejects parameter sets left without a following picture.
    pub fn flush(&mut self) -> Result<()> {
        if self.pending.is_empty() {
            Ok(())
        } else {
            Err(DecodeError::Malformed("VVC headers without a picture"))
        }
    }

    /// Colour description carried by the most recently accepted SPS.
    #[must_use]
    pub fn colour(&self) -> nc_common::ColourInfo {
        self.colour
    }

    /// Decode one Annex-B access unit containing exactly one IDR or P picture.
    /// # Errors
    /// Rejects truncated/malformed data and syntax outside the emitted subset.
    pub fn decode(&mut self, packet: &[u8]) -> Result<Picture> {
        self.decode_units(annex_b_units(packet)?)
    }

    fn decode_units<'a>(&mut self, units: impl IntoIterator<Item = &'a [u8]>) -> Result<Picture> {
        let mut picture = None;
        for unit in units {
            if unit.len() < 2 {
                return Err(DecodeError::Truncated);
            }
            if unit[0] != 0 || unit[1] & 7 != 1 {
                return Err(DecodeError::Unsupported("VVC layer/temporal id"));
            }
            let rbsp = unescape_rbsp(&unit[2..])?;
            match unit[1] >> 3 {
                kind @ (super::decoder_metadata::AUD
                | super::decoder_metadata::PREFIX_SEI
                | super::decoder_metadata::SUFFIX_SEI
                | super::decoder_metadata::FILLER) => {
                    super::decoder_metadata::validate(kind, &rbsp)?;
                }
                headers::SPS_NUT if picture.is_none() => {
                    let SequenceInfo {
                        dimensions,
                        colour,
                        chroma_qp,
                    } = parse_sps(&rbsp)?;
                    self.colour = colour;
                    self.chroma_qp = Some(chroma_qp);
                    if self.dimensions != Some(dimensions) {
                        self.reference = None;
                        self.next_poc = None;
                    }
                    self.dimensions = Some(dimensions);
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
                kind @ (headers::IDR_N_LP | headers::TRAIL_NUT)
                    if picture.is_none() && self.pps_ready =>
                {
                    let (w, h) = self
                        .dimensions
                        .ok_or(DecodeError::Malformed("slice before SPS"))?;
                    let predicted = kind == headers::TRAIL_NUT;
                    let chroma_qp = self
                        .chroma_qp
                        .ok_or(DecodeError::Malformed("slice before SPS"))?;
                    let (decoded, poc) = decode_slice(
                        &rbsp,
                        w,
                        h,
                        &chroma_qp,
                        predicted,
                        self.reference.as_ref(),
                        self.next_poc,
                        &self.dsp,
                    )?;
                    picture = Some((decoded, poc));
                }
                _ => {
                    return Err(DecodeError::Unsupported(
                        "VVC NAL type/order or missing PPS",
                    ));
                }
            }
        }
        let (mut coded, poc) = picture.ok_or(DecodeError::Malformed("missing VVC picture"))?;
        let (width, height) = self
            .dimensions
            .ok_or(DecodeError::Malformed("missing VVC SPS"))?;
        let visible = crop(&coded, width, height)?;
        coded.extend_borders();
        self.reference = Some(coded);
        self.next_poc = Some(poc.wrapping_add(1));
        Ok(visible)
    }
}

fn parse_sps(bytes: &[u8]) -> Result<SequenceInfo> {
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
    let mut r = BitReader::new(bytes);
    r.skip_bits(headers::sps_head(width, height).bit_len())?;
    let chroma_qp = ChromaQpTable::parse(&mut r)?;
    let mut tools = nc_common::BitWriter::new();
    headers::sps_tools(&mut tools);
    r.skip_bits(tools.bit_len())?;
    let mut colour = nc_common::ColourInfo::default();
    if r.read_bit()? {
        // The emitted colour-only VUI is exactly five bytes. Bound before reads.
        if r.read_ue()? != 4 {
            return Err(DecodeError::Unsupported("VVC VUI payload"));
        }
        r.align_zero()?;
        r.skip_bits(7)?; // fixed progressive/aspect/overscan/description flags
        colour.description = Some(nc_common::colour::read_code_points(&mut r)?);
        colour.full_range = r.read_bit()?;
    }
    if bytes != headers::sps(width, height, colour, &chroma_qp) {
        return Err(DecodeError::Unsupported("VVC SPS tools"));
    }
    Ok(SequenceInfo {
        dimensions: (width, height),
        colour,
        chroma_qp,
    })
}

/// What the decoder keeps from an accepted SPS.
struct SequenceInfo {
    dimensions: (usize, usize),
    colour: nc_common::ColourInfo,
    chroma_qp: ChromaQpTable,
}

fn decode_slice(
    bytes: &[u8],
    width: usize,
    height: usize,
    chroma_qp: &ChromaQpTable,
    inter_frame: bool,
    reference: Option<&Picture>,
    next_poc: Option<u8>,
    dsp: &Dsp,
) -> Result<(Picture, u8)> {
    let mut r = BitReader::new(bytes);
    r.skip_bits(6)?; // embedded PH flags and PPS id
    let poc = r.read_bits(8)? as u8;
    if inter_frame {
        if reference.is_none() || next_poc != Some(poc) {
            return Err(DecodeError::Malformed(
                "missing or out-of-order VVC reference",
            ));
        }
        r.skip_bits(10)?; // L1-zero flag, P slice type, local RPL0/RPL1
    } else {
        if poc != 0 {
            return Err(DecodeError::Malformed("VVC IDR POC"));
        }
        r.skip_bits(1)?; // no-output flag
    }
    let qp = 26i64 + i64::from(r.read_se()?);
    if !(0..=i64::from(headers::MAX_QP)).contains(&qp) {
        return Err(DecodeError::Malformed("VVC QP"));
    }
    let qp = qp as u32;
    r.skip_bits(3)?; // SAO luma/chroma and sign hiding flags, validated by canonical header
    r.trailing_bits()?;
    let prefix = headers::slice(qp, inter_frame, poc);
    if !bytes.starts_with(&prefix) {
        return Err(DecodeError::Unsupported("VVC slice header"));
    }
    let mut reader = Reader::new(r.remaining_bytes()?)?;
    let mut contexts = Contexts::new(qp, inter_frame);
    let (cw, ch) = headers::coded_size(width, height);
    let mut picture = Picture::new(cw, ch, 0)?;
    let mut motion = MotionGrid::new(cw, ch);
    let mut sao = Vec::new();
    let mut slice = SliceDecoder {
        reader: &mut reader,
        contexts: &mut contexts,
        motion: &mut motion,
        picture: &mut picture,
        inter_frame,
        reference,
        dsp,
        qp: [qp, chroma_qp.map(qp)],
    };
    for y in (0..ch).step_by(headers::CTU_SIZE) {
        for x in (0..cw).step_by(headers::CTU_SIZE) {
            sao.push(crate::sao::code(
                slice.reader,
                slice.contexts,
                crate::sao::CtuSao::default(),
                x,
                y,
            )?);
            slice.motion.begin_ctu(x);
            slice.block(nc_encoder::Block {
                x,
                y,
                log2_size: headers::CTU_LOG2,
            })?;
        }
    }
    if !reader.terminate()? {
        return Err(DecodeError::Malformed("missing VVC end of slice"));
    }
    crate::filter::apply(dsp, &mut picture, &motion, [qp, chroma_qp.map(qp)]);
    crate::sao::apply(dsp, &mut picture, &sao);
    Ok((picture, poc))
}

fn crop(picture: &Picture, width: usize, height: usize) -> Result<Picture> {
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

struct SliceDecoder<'a, 'b> {
    reader: &'a mut Reader<'b>,
    contexts: &'a mut Contexts,
    motion: &'a mut MotionGrid,
    picture: &'a mut Picture,
    inter_frame: bool,
    reference: Option<&'a Picture>,
    dsp: &'a Dsp,
    /// Luma and chroma QP.
    qp: [u32; 2],
}
impl SliceDecoder<'_, '_> {
    fn block(&mut self, block: nc_encoder::Block) -> Result<()> {
        if block.log2_size > 3
            && self
                .reader
                .bin(&mut self.contexts.split[self.motion.split_ctx(&block)])?
        {
            for child in block.quadrants() {
                self.block(child)?;
            }
            return Ok(());
        }
        let Self {
            reader,
            contexts,
            motion,
            picture,
            inter_frame,
            reference,
            dsp,
            qp,
        } = self;
        let (inter_frame, reference, qp) = (*inter_frame, *reference, *qp);
        let (x, y) = (block.x, block.y);
        let p = motion.predictors(&block);
        let coding = decoder_syntax::block(reader, contexts, inter_frame, &p, block.size())?;
        let levels = coding.levels;
        for plane in PlaneIndex::ALL {
            let shift = usize::from(plane != PlaneIndex::Y);
            let (px, py) = (x >> shift, y >> shift);
            let pred = match coding.mode {
                PredictionMode::IntraDc => crate::intra::prediction(
                    dsp,
                    picture,
                    Some(motion),
                    plane,
                    &block,
                    if plane == PlaneIndex::Y {
                        coding.intra_mode
                    } else {
                        coding.chroma_mode
                    },
                ),
                PredictionMode::Inter(mv) => {
                    let side = block.size() >> shift;
                    let mut pred = vec![0; side * side];
                    let reference = reference
                        .ok_or(DecodeError::Malformed("VVC inter CU without reference"))?
                        .plane(plane);
                    if plane == PlaneIndex::Y {
                        inter::predict_luma(dsp, reference, px, py, side, side, mv, &mut pred);
                    } else {
                        inter::predict_chroma(dsp, reference, px, py, side, side, mv, &mut pred);
                    }
                    pred
                }
            };
            recon::store(
                dsp,
                picture,
                plane,
                px,
                py,
                &pred,
                &levels[plane as usize],
                qp[usize::from(plane != PlaneIndex::Y)],
            );
        }
        motion.record(
            &block,
            coding.mode,
            coding.skip,
            coding.intra_mode,
            levels.each_ref().map(|c| c.iter().any(|&v| v != 0)),
        );
        Ok(())
    }
}
