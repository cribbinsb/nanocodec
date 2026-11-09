//! Bounded decoder for our H.266 intra/inter subset; rejects unsupported tools.
//!
//! Canonical parameter sets retain the own-stream fast path. General 8-bit Main
//! headers use bounded syntax parsing; unsupported reconstruction fails explicitly.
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

// Four luma samples cover the 8-tap interpolation footprint (two for chroma).
// Shared Plane border extension lets inter prediction borrow edge windows rather
// than allocate and gather the same clamped samples for every boundary CU.
const REFERENCE_BORDER: usize = 4;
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
    reference_border_ready: bool,
    next_poc: Option<u8>,
    dsp: Dsp,
    /// Parameter NALs awaiting the next single-slice picture in the streaming API.
    pending: Vec<u8>,
    adaptation: [[Option<Box<crate::decoder_headers::Adaptation>>; 8]; 3],
    picture_header: Option<Box<crate::decoder_headers::PictureHeader>>,
    general_sequence: Option<Box<crate::decoder_headers::Sequence>>,
    general_picture: Option<Box<crate::decoder_headers::PictureParameters>>,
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
        if nal[0] != 0 || nal[1].trailing_zeros() >= 3 {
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
            14..=19 | 0..=3 | 7..=10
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
        if matches!(kind, 14..=19) {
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

    fn accept_sps(&mut self, rbsp: &[u8]) -> Result<()> {
        self.pps_ready = false;
        self.general_picture = None;
        self.picture_header = None;
        if let Ok(info) = parse_sps(rbsp) {
            let changed_profile = self.general_sequence.take().is_some();
            self.colour = info.colour;
            self.chroma_qp = Some(info.chroma_qp);
            if changed_profile || self.dimensions != Some(info.dimensions) {
                self.reference = None;
                self.next_poc = None;
            }
            self.dimensions = Some(info.dimensions);
        } else {
            let sequence = crate::decoder_headers::Sequence::parse(rbsp)?;
            if self.general_sequence.as_deref() != Some(&sequence) {
                self.reference = None;
                self.next_poc = None;
            }
            self.colour = sequence.colour;
            self.general_sequence = Some(Box::new(sequence));
        }
        Ok(())
    }

    fn accept_pps(&mut self, rbsp: &[u8]) -> Result<()> {
        if let Some(sequence) = &self.general_sequence {
            let parameters = crate::decoder_headers::PictureParameters::parse(rbsp, sequence)?;
            self.general_picture = Some(Box::new(parameters));
            return Ok(());
        }
        let (w, h) = self
            .dimensions
            .ok_or(DecodeError::Malformed("PPS before SPS"))?;
        if rbsp != headers::pps(w, h) {
            return Err(DecodeError::Unsupported("VVC PPS tools"));
        }
        self.pps_ready = true;
        Ok(())
    }

    fn decode_general(&self, rbsp: &[u8], kind: u8, temporal_id: u8) -> Result<Picture> {
        let sequence = self.general_sequence.as_ref().unwrap();
        let parameters = self.general_picture.as_ref().unwrap();
        if usize::from(temporal_id - 1) >= sequence.dpb.len() {
            return Err(DecodeError::Malformed("VVC temporal layer exceeds SPS"));
        }
        let header = crate::decoder_headers::SliceHeader::parse(
            rbsp,
            kind,
            sequence,
            parameters,
            self.picture_header.as_deref(),
        )?;
        let mut units = crate::decoder_blocks::parse(rbsp, sequence, parameters, &header)?;
        crate::decoder_blocks::inverse_residuals(&mut units, sequence, &header, &self.dsp);
        Err(DecodeError::Unsupported("VVC general reconstruction"))
    }

    fn decode_units<'a>(&mut self, units: impl IntoIterator<Item = &'a [u8]>) -> Result<Picture> {
        let mut picture = None;
        for unit in units {
            if unit.len() < 2 {
                return Err(DecodeError::Truncated);
            }
            if unit[0] != 0 || unit[1].trailing_zeros() >= 3 {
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
                    self.accept_sps(&rbsp)?;
                }
                headers::PPS_NUT if picture.is_none() => {
                    self.accept_pps(&rbsp)?;
                }
                19 if self.general_picture.is_some() => {
                    let mut reader = crate::decoder_headers::Reader::new(&rbsp);
                    let header = crate::decoder_headers::PictureHeader::parse(
                        &mut reader,
                        self.general_sequence.as_ref().unwrap(),
                        self.general_picture.as_ref().unwrap(),
                    )?;
                    reader.finish(false)?;
                    self.picture_header = Some(Box::new(header));
                }
                17 | 18 if self.general_sequence.is_some() => {
                    let parameters = crate::decoder_headers::Adaptation::parse(&rbsp)?;
                    let kind = parameters.kind();
                    let id = usize::from(parameters.id);
                    self.adaptation[kind][id] = Some(Box::new(parameters));
                }
                kind @ (0..=3 | 7..=10) if self.general_picture.is_some() => {
                    return self.decode_general(&rbsp, kind, unit[1] & 7);
                }
                kind @ (headers::IDR_N_LP | headers::TRAIL_NUT)
                    if picture.is_none() && self.pps_ready =>
                {
                    if unit[1] & 7 != 1 {
                        return Err(DecodeError::Unsupported("VVC subset temporal layer"));
                    }
                    let (w, h) = self
                        .dimensions
                        .ok_or(DecodeError::Malformed("slice before SPS"))?;
                    let predicted = kind == headers::TRAIL_NUT;
                    if predicted && !self.reference_border_ready {
                        if let Some(reference) = &mut self.reference {
                            reference.extend_borders();
                        }
                        self.reference_border_ready = true;
                    }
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
        let (coded, poc) = picture.ok_or(DecodeError::Malformed("missing VVC picture"))?;
        let (width, height) = self
            .dimensions
            .ok_or(DecodeError::Malformed("missing VVC SPS"))?;
        let visible = crop(&coded, width, height)?;
        // Extend only when a later inter picture actually uses this reference.
        // All-intra streams and the final output need no border work.
        self.reference = Some(coded);
        self.reference_border_ready = false;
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
    // Keep all-intra decoding on the original unpadded allocation path.
    let border = if inter_frame { REFERENCE_BORDER } else { 0 };
    let mut picture = Picture::new(cw, ch, border)?;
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
