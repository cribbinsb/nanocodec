//! The VVC decoder: general Main 10 and Main 10 4:4:4 streams (4:0:0,
//! 4:2:0, 4:2:2 and 4:4:4, palette and ACT), with a fast path for our own.
//! Not yet: the 12/16-bit range extensions and multilayer profiles
//! (docs/decoder-compliance.md, docs/FAQ.md#conformance).
//!
//! Canonical parameter sets retain the own-stream fast path (8-bit 4:2:0).
//! General streams (8 to 10 bits) use bounded syntax parsing and the general
//! decoding process at the sequence's sample type (`general::Instance`) and
//! chroma format (`Sequence::format`, docs/handoff/chroma-formats.md);
//! unsupported reconstruction fails explicitly.
use crate::decoder_blocks::{FRAME_BYTES, WORKING_BYTES};
use crate::decoder_headers::MAX_PICTURE_SAMPLES;
use crate::{chroma_qp::ChromaQpTable, headers, motion::MotionGrid};
use fallback::OwnRecord;
use general::{Instance, with_general};
use layers::{LayerFilter, VPS_NUT};
use nc_common::{
    Allowance, DecodeLimits, DecodedPicture, FrameNeeds, PacketTag, Picture, PictureRecycler,
    ShownPicture,
    decode::{DecodeError, Result, annex_b_units, unescape_rbsp},
};
use nc_dsp::Dsp;
use own_headers::{OwnPicture, parse_own_pps, parse_sps};
use own_slice::decode_slice;
use std::collections::VecDeque;

mod fallback;
mod general;
mod layers;
mod own_headers;
mod own_slice;
pub(crate) mod packet;

// Four luma samples cover the 8-tap interpolation footprint (two for chroma).
// Shared Plane border extension lets inter prediction borrow edge windows rather
// than allocate and gather the same clamped samples for every boundary CU.
const REFERENCE_BORDER: usize = 4;
const MAX_PENDING_BYTES: usize = 64 * 1024 * 1024;
/// ALF APS ids (`aps_adaptation_parameter_set_id` of ALF APSs: 0..=7).
const ALF_APS_IDS: usize = 8;
/// SPS ids (`sps_seq_parameter_set_id`: 0..=15) and PPS ids
/// (`pps_pic_parameter_set_id`: 0..=63).
const SPS_IDS: usize = 16;
const PPS_IDS: usize = 64;
/// Our SPS's fixed prefix (`headers::sps_head`): IDs, chroma format, CTU
/// size and PTL without GCI or sub-profiles; the CTU size follows the IDs
/// and chroma format (§7.3.2.4).
const SPS_PREFIX_BITS: usize = 48;
const SPS_BITS_BEFORE_CTU_SIZE: usize = 13;

/// `nal_unit_type` of end of sequence and end of bitstream NAL units (H.266
/// Table 5): the next IRAP picture starts a new coded video sequence.
const EOS_NUT: u8 = 21;
const EOB_NUT: u8 = 22;
/// The first `nal_unit_type` that is no slice.
const FIRST_NON_VCL_NUT: u8 = 12;
/// `nal_unit_type` of picture header NAL units.
const PH_NUT: u8 = 19;

/// What [`Decoder::push_unit`] made of one NAL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pushed {
    /// Parameters or metadata: no picture yet.
    Nothing,
    /// A picture shown in decoding order, by [`Decoder::shown`].
    Shown,
    /// A general stream's picture, queued for display-order output.
    Queued,
}

/// The error of 8-bit-only calls on a deeper stream.
const EIGHT_BIT_ONLY: DecodeError = DecodeError::Unsupported(
    "decoding-order output of more than 8 bits (use push_nal and next_output)",
);

/// Decoder for this crate's VVC streams and general Main 10 streams. Our own
/// streams' pictures show in decoding order; general streams' come out in
/// display order from [`Decoder::next_output`], 8-bit ones as `u8` samples
/// and deeper ones as `u16` ([`DecodedPicture`]).
#[derive(Debug, Default)]
pub struct Decoder {
    geometry: Option<headers::Geometry>,
    /// The PPS's settings; `None` until one of our PPSs arrives after the
    /// SPS.
    pps: Option<headers::PpsTools>,
    colour: nc_common::ColourInfo,
    /// The SPS's chroma QP map; `None` until an SPS arrives.
    chroma_qp: Option<ChromaQpTable>,
    /// The SPS's optional tools.
    tools: headers::Tools,
    /// The coded motion of the picture being decoded and, once it is
    /// decoded, of the latest picture (the next one's collocated motion);
    /// `None` until a picture of the SPS's geometry starts.
    motion: Option<MotionGrid>,
    /// Our own streams' latest decoded picture (coded size): the next P
    /// picture's reference, and what [`Self::shown`] shows.
    reference: Option<Picture>,
    reference_border_ready: bool,
    /// The other pictures the latest picture's RPL0 keeps in the DPB
    /// (§8.3.2: the long-term slot's picture, `references.rs`), with their POCs.
    retained: Vec<(u16, Picture)>,
    /// Whether the last decode succeeded, so `reference` is its picture.
    shown: bool,
    /// The general stream's picture [`Self::shown`] shows: the first one the
    /// last [`Self::decode_shown`] access unit output (§C.5.2), shared with
    /// the DPB.
    general_shown: Option<DecodedPicture>,
    /// The caller's limits, and what the pictures and block state take of them.
    allowance: Allowance,
    /// Replaced references, reused as later reconstructions and output copies.
    pictures: PictureRecycler,
    /// The POC LSBs of `reference`.
    latest_poc: Option<u16>,
    dsp: Dsp,
    /// Parameter NALs awaiting the next slice in the streaming API.
    pending: Vec<u8>,
    adaptation: [[Option<Box<crate::decoder_headers::Adaptation>>; 8]; 3],
    /// Our own streams' luma ALF APS banks, by APS id.
    alf_banks: [Option<Box<crate::alf_aps::SignalledFilters>>; ALF_APS_IDS],
    picture_header: Option<Box<crate::decoder_headers::PictureHeader>>,
    /// Whether the latest SPS is a general one (not our own streams').
    general: bool,
    /// General SPSs by `sps_seq_parameter_set_id`.
    general_sequences: [Option<Box<crate::decoder_headers::Sequence>>; SPS_IDS],
    /// General PPS RBSPs by `pps_pic_parameter_set_id`, parsed when a
    /// picture activates them (their syntax depends on their SPS).
    pps_rbsp: Vec<Option<Vec<u8>>>,
    /// The active SPS and PPS (§7.4.2.4.2), of the current picture.
    general_sequence: Option<Box<crate::decoder_headers::Sequence>>,
    general_picture: Option<Box<crate::decoder_headers::PictureParameters>>,
    /// The general decoding process of the current sequence.
    instance: Instance,
    /// Field parity from the current access unit's `frame_field_info` SEI.
    pending_field: Option<crate::decoder_metadata::FieldParity>,
    /// General pictures output before the sequence changed sample type,
    /// ahead of the current instance's.
    earlier: VecDeque<DecodedPicture>,
    /// The layer decoded and the NAL units ignored (§7.4.2.2).
    layers: LayerFilter,
    /// The fast path's units since its last IDR picture, decoded again by
    /// the general path when the fast path meets a tool it lacks.
    own_record: OwnRecord,
    /// The tag of the pictures that complete from here on.
    tag: PacketTag,
    /// General outputs to drop: pictures the fast path showed already.
    skip_outputs: usize,
    /// Coding-tool analysis, collected only when enabled.
    #[cfg(feature = "analysis")]
    stats: Option<nc_common::stream_stats::StreamStats>,
}
impl Decoder {
    /// An empty decoder, awaiting SPS and PPS.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Keep to `limits` from the next picture on
    /// ([`DecodeError::LimitExceeded`]).
    pub fn set_limits(&mut self, limits: DecodeLimits) {
        self.allowance.set_limits(limits);
    }

    /// Forget every picture and decode on from an IRAP picture, anywhere in the
    /// stream, as a new decoder would: the parameter sets stay.
    pub fn restart(&mut self) {
        self.motion = None;
        self.release_references();
        self.shown = false;
        self.general_shown = None;
        self.keep_pending_parameters();
        self.picture_header = None;
        let deep = self.is_high_depth();
        self.instance = match self.general_sequence.as_deref() {
            Some(sequence) => Instance::for_depth(sequence.depth),
            None => Instance::default(),
        };
        debug_assert_eq!(deep, self.is_high_depth(), "the sequence's sample type");
        self.pending_field = None;
        self.earlier.clear();
        self.own_record.restart();
        self.skip_outputs = 0;
    }

    /// Of the units waiting for a slice, keep the parameter sets.
    fn keep_pending_parameters(&mut self) {
        let pending = std::mem::take(&mut self.pending);
        for unit in annex_b_units(&pending).unwrap_or_default() {
            if unit[1] >> 3 != PH_NUT {
                self.pending.extend_from_slice(&[0, 0, 0, 1]);
                self.pending.extend_from_slice(unit);
            }
        }
    }

    /// The time of the packets that follow, any number the caller likes: each
    /// general picture they complete carries it to the output
    /// ([`PacketTag::time`]).
    pub fn set_time(&mut self, time: i64) {
        self.tag.time = time;
    }

    /// Whether the caller wants the pictures of the packets that follow (it
    /// does until told otherwise). One it does not want is marked so in the
    /// output ([`PacketTag::wanted`]), or skipped when no other depends on it.
    pub fn set_wanted(&mut self, wanted: bool) {
        self.tag.wanted = wanted;
    }

    /// Start collecting coding-tool analysis into `stats` (block records,
    /// and per-picture tallies unless `records_only`) from the next picture
    /// on. Decoding is unchanged.
    #[cfg(feature = "analysis")]
    pub fn collect_stats(&mut self, stats: nc_common::stream_stats::StreamStats) {
        self.stats = Some(stats);
    }

    /// The analysis collected so far, if enabled: the block records of the
    /// last decoded picture and the tallies of every completed one.
    #[cfg(feature = "analysis")]
    #[must_use]
    pub fn stats(&self) -> Option<&nc_common::stream_stats::StreamStats> {
        self.stats.as_ref()
    }

    /// Complete the analysis and hand it over; collection stops.
    #[cfg(feature = "analysis")]
    pub fn take_stats(&mut self) -> Option<nc_common::stream_stats::StreamStats> {
        let mut stats = self.stats.take()?;
        stats.finish();
        Some(stats)
    }

    /// Feed one NAL without its Annex-B start code. Metadata emits no picture.
    ///
    /// Our own streams' pictures are returned as they complete. General
    /// pictures are output once their last slice arrives, reordered using
    /// the SPS DPB limits, by [`Self::next_output`]: call it after each NAL
    /// and after `flush`. Unsupported coding tools fail explicitly.
    /// # Errors
    /// Rejects malformed metadata, oversized pending headers and unsupported NALs.
    pub fn push_nal(&mut self, nal: &[u8]) -> Result<Option<Picture>> {
        match self.push_unit(nal)? {
            Pushed::Shown => self.output().map(Some),
            Pushed::Nothing | Pushed::Queued => Ok(None),
        }
    }

    /// [`Self::push_nal`] without the output copy of pictures shown in
    /// decoding order (our own streams): `true` when this NAL completed such
    /// a picture, which [`Self::shown`] shows until the next call. General
    /// streams' pictures are reordered and still come from `next_output`.
    /// # Errors
    /// As [`Self::push_nal`].
    pub fn push_nal_shown(&mut self, nal: &[u8]) -> Result<bool> {
        Ok(self.push_unit(nal)? == Pushed::Shown)
    }

    /// Decode one access unit given as its NAL units. Returns whether it holds
    /// a coded picture, `false` for parameter sets alone, which wait for the
    /// next one. Our own streams' picture is [`Self::shown`] until the next
    /// call; those of other streams then due are [`Self::next_output`]'s.
    /// # Errors
    /// As [`Self::push_nal`], and a picture whose slices are not all there or a
    /// second one shown in decoding order.
    pub fn decode_access_unit(&mut self, units: &[&[u8]]) -> Result<bool> {
        self.shown = false;
        self.general_shown = None;
        if !self.tag.wanted && packet::leaves_nothing(units, &self.layers) {
            with_general!(&mut self.instance, general => general.note_skipped());
            return Ok(true);
        }
        let mut shown = false;
        for unit in units {
            let pushed = self.push_unit(unit)?;
            if shown && pushed != Pushed::Nothing {
                return Err(DecodeError::Unsupported("several pictures in one packet"));
            }
            shown |= pushed == Pushed::Shown;
        }
        if self.assembling() {
            with_general!(&mut self.instance, general => general.abandon());
            return Err(DecodeError::Malformed("packet ends inside a picture"));
        }
        Ok(units.iter().any(|unit| unit[1] >> 3 < FIRST_NON_VCL_NUT))
    }

    fn push_unit(&mut self, nal: &[u8]) -> Result<Pushed> {
        if !self.layers.keeps(nal)? {
            return Ok(Pushed::Nothing);
        }
        let kind = nal[1] >> 3;
        if matches!(
            kind,
            super::decoder_metadata::OPI
                | super::decoder_metadata::DCI
                | super::decoder_metadata::AUD
                | super::decoder_metadata::PREFIX_SEI
                | super::decoder_metadata::SUFFIX_SEI
                | super::decoder_metadata::FILLER
        ) {
            if let Some(parity) =
                super::decoder_metadata::validate(kind, &unescape_rbsp(&nal[2..])?)?
            {
                self.pending_field = Some(parity);
            }
            return Ok(Pushed::Nothing);
        }
        if matches!(kind, EOS_NUT | EOB_NUT) {
            self.end_sequence();
            return Ok(Pushed::Nothing);
        }
        // Every other type is a slice (0..=3, 7..=10) or a parameter set or
        // picture header (14..=19): `layers` dropped the reserved ones.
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
            return Ok(Pushed::Nothing);
        }
        let mut parameters = std::mem::take(&mut self.pending);
        // The transport already framed the slice: borrow it directly instead
        // of copying and scanning its CABAC payload for Annex-B start codes.
        let result = if parameters.is_empty() {
            self.decode_units(&[nal])
        } else {
            annex_b_units(&parameters).and_then(|mut units| {
                units.push(nal);
                self.decode_units(&units)
            })
        };
        parameters.clear();
        self.pending = parameters;
        if !result? {
            return Ok(Pushed::Nothing);
        }
        if !self.general {
            return Ok(Pushed::Shown);
        }
        with_general!(&mut self.instance, general => general.queue_output(self.tag))?;
        Ok(Pushed::Queued)
    }

    /// Take another general picture released by the streaming decoder, in
    /// display order.
    pub fn next_output(&mut self) -> Option<DecodedPicture> {
        loop {
            let picture = self
                .earlier
                .pop_front()
                .or_else(|| self.instance.next_output())?;
            if self.skip_outputs == 0 {
                return Some(picture);
            }
            // Shown already by the fast path (`fallback`).
            self.skip_outputs -= 1;
        }
    }

    /// Pictures decoded but not output yet: they wait for one that is shown
    /// before them ([`Self::flush`] makes them due).
    #[must_use]
    pub fn waiting(&self) -> usize {
        with_general!(&self.instance, general => general.waiting())
    }

    /// Release the pictures still waiting through [`Self::next_output`] or
    /// [`Self::next_shown`]: at the end of the stream, or when their time has
    /// come by the caller's clock and the one before them is missing.
    /// # Errors
    /// Rejects parameter sets left without a following picture.
    pub fn flush(&mut self) -> Result<()> {
        // Suffix APSs follow the picture they come with (§7.4.2.4.4).
        let is_complete = annex_b_units(&self.pending)
            .unwrap_or_default()
            .iter()
            .all(|unit| {
                unit.get(1)
                    .is_some_and(|byte| byte >> 3 == packet::SUFFIX_APS_NUT)
            });
        if is_complete {
            with_general!(&mut self.instance, general => general.flush_output())
        } else {
            Err(DecodeError::Malformed("VVC headers without a picture"))
        }
    }

    /// Bit depths of the active general sequence (`None` before one, and
    /// for our own streams, which are 8-bit).
    #[must_use]
    pub fn depths(&self) -> Option<nc_common::BitDepths> {
        self.general_sequence
            .as_ref()
            .map(|s| nc_common::BitDepths {
                luma: s.depth,
                chroma: s.depth,
            })
    }

    /// Colour description carried by the most recently accepted SPS.
    #[must_use]
    pub fn colour(&self) -> nc_common::ColourInfo {
        self.colour
    }

    /// Test hook: overwrite every reference picture with `value`, as a
    /// decoder that lost a picture would hold wrong references.
    #[cfg(test)]
    pub(crate) fn corrupt_references(&mut self, value: u8) {
        let retained = self.retained.iter_mut().map(|(_, picture)| picture);
        for picture in self.reference.iter_mut().chain(retained) {
            for plane in nc_common::PlaneIndex::ALL {
                picture.plane_mut(plane).view_mut().fill(value);
            }
        }
        self.reference_border_ready = false;
    }

    /// Test hook: how many reference pictures the fast path holds (the
    /// latest and the retained long-term ones).
    #[cfg(test)]
    pub(crate) fn held_references(&self) -> usize {
        usize::from(self.reference.is_some()) + self.retained.len()
    }

    /// Decode one Annex-B access unit: one picture, with all its slices.
    /// # Errors
    /// Rejects truncated/malformed data and syntax outside the emitted subset.
    pub fn decode(&mut self, packet: &[u8]) -> Result<Picture> {
        self.decode_shown(packet)?;
        self.output()
    }

    /// [`Self::decode`] without the output copy: the picture is shown by
    /// [`Self::shown`] until the next call. Our own streams show each
    /// access unit's picture; a general stream shows the first picture the
    /// access unit outputs (§C.5.2: reordered, `ph_pic_output_flag` and
    /// `NoOutputOfPriorPicsFlag` honoured), so one that outputs none (a
    /// skipped RASL picture, a picture held for reordering) shows nothing,
    /// and further ones wait for [`Self::next_shown`].
    /// # Errors
    /// As [`Self::decode`].
    pub fn decode_shown(&mut self, packet: &[u8]) -> Result<()> {
        // A packet that cannot even be split shows nothing either.
        self.shown = false;
        self.general_shown = None;
        let completed = self.decode_units(&annex_b_units(packet)?)?;
        if self.assembling() || (!completed && !self.general) {
            with_general!(&mut self.instance, general => general.abandon());
            return Err(DecodeError::Malformed("VVC access unit without all slices"));
        }
        if self.general {
            if completed {
                with_general!(&mut self.instance, general => general.queue_output(self.tag))?;
            }
            self.next_shown();
        }
        match self.instance {
            Instance::High(_) => Err(EIGHT_BIT_ONLY),
            Instance::Eight(_) => Ok(()),
        }
    }

    /// Show the next general picture output but not shown yet (a stream
    /// that reorders can output several in one access unit); `false`
    /// (nothing shown) when there is none, always for our own streams.
    pub fn next_shown(&mut self) -> bool {
        self.general_shown = self.next_output();
        self.general_shown.is_some()
    }

    /// Decode one access unit at either sample depth without an output copy.
    /// The picture is borrowed through [`Self::shown_high`] (deep) or [`Self::shown`] (8-bit).
    /// # Errors
    /// As [`Self::decode_shown`], except that supported deep streams are accepted.
    pub fn decode_shown_any_depth(&mut self, packet: &[u8]) -> Result<()> {
        // The original call completes a valid deep picture before reporting
        // its eight-bit return-type restriction. Reuse that exact eight-bit
        // call graph, and lift only this specific API restriction.
        match self.decode_shown(packet) {
            Err(EIGHT_BIT_ONLY) => Ok(()),
            result => result,
        }
    }

    /// Whether the active sequence stores its samples in u16.
    #[must_use]
    pub fn is_high_depth(&self) -> bool {
        matches!(self.instance, Instance::High(_))
    }

    /// Borrow deep output only; the original eight-bit shown path stays separate.
    #[must_use]
    pub fn shown_high(&self) -> Option<(ShownPicture<'_, u16>, nc_common::BitDepths)> {
        match self.general_shown.as_ref()? {
            DecodedPicture::High(picture) => Some((picture.view(), picture.depths)),
            DecodedPicture::Eight(_) => None,
        }
    }

    /// Whether the active general sequence codes only the luma plane.
    #[must_use]
    pub fn is_monochrome(&self) -> bool {
        self.general_sequence.as_ref().is_some_and(|s| !s.chroma)
    }

    /// The visible samples (the SPS conformance window) of the picture the
    /// last successful [`Self::decode_shown`] decoded.
    #[must_use]
    pub fn shown(&self) -> Option<ShownPicture<'_>> {
        if self.general {
            return match self.general_shown.as_ref()? {
                DecodedPicture::Eight(picture) => Some(picture.view()),
                DecodedPicture::High(_) => None,
            };
        }
        if !self.shown {
            return None;
        }
        let picture = self.reference.as_ref()?;
        let geometry = self.geometry?;
        ShownPicture::window(picture, (0, 0), (geometry.width, geometry.height))
    }

    /// A copy of the shown picture, in a recycled buffer when one fits.
    fn output(&mut self) -> Result<Picture> {
        let (width, height) = self
            .shown()
            .map(|shown| (shown.width(), shown.height()))
            .ok_or(DecodeError::Malformed("missing VVC picture"))?;
        let mut output = self.pictures.take(width, height, 0)?;
        if let Some(shown) = self.shown() {
            shown.copy_to(&mut output);
        }
        Ok(output)
    }

    fn accept_sps(&mut self, rbsp: &[u8]) -> Result<()> {
        self.pps = None;
        self.general_picture = None;
        self.picture_header = None;
        if let Some(info) = parse_sps(rbsp).ok().filter(|_| !self.own_record.disabled()) {
            let changed_profile = self.general;
            if changed_profile {
                self.general = false;
                self.general_sequence = None;
                self.general_sequences = Default::default();
                self.pps_rbsp.clear();
                self.instance = Instance::default();
                // The general path kept the APSs it read: the own banks
                // predate them.
                self.alf_banks = Default::default();
            }
            self.colour = info.colour;
            self.chroma_qp = Some(info.chroma_qp);
            if self.tools != info.tools {
                self.motion = None;
            }
            self.tools = info.tools;
            if changed_profile || self.geometry != Some(info.geometry) {
                self.motion = None;
                self.release_references();
            }
            self.geometry = Some(info.geometry);
        } else {
            let sequence = crate::decoder_headers::Sequence::parse(rbsp)?;
            self.motion = None;
            self.general = true;
            let id = usize::from(sequence.id);
            self.general_sequences[id] = Some(Box::new(sequence));
        }
        Ok(())
    }

    fn accept_pps(&mut self, rbsp: &[u8]) -> Result<()> {
        if self.general {
            let id = usize::from(rbsp.first().ok_or(DecodeError::Truncated)? >> 2);
            if self.pps_rbsp.len() < PPS_IDS {
                self.pps_rbsp.resize(PPS_IDS, None);
            }
            self.pps_rbsp[id] = Some(rbsp.to_vec());
            return Ok(());
        }
        let geometry = self
            .geometry
            .ok_or(DecodeError::Malformed("PPS before SPS"))?;
        self.pps = Some(parse_own_pps(rbsp, &geometry)?);
        Ok(())
    }

    /// Store one of our own streams' luma ALF APS banks (`alf_aps.rs`).
    fn accept_alf_aps(&mut self, rbsp: &[u8]) -> Result<()> {
        let aps = crate::decoder_headers::Adaptation::parse(rbsp)?;
        let bank = crate::alf_aps::SignalledFilters::from_adaptation(&aps)
            .ok_or(DecodeError::Unsupported("VVC APS outside the subset"))?;
        *self
            .alf_banks
            .get_mut(usize::from(aps.id))
            .ok_or(DecodeError::Malformed("VVC ALF APS id"))? = Some(Box::new(bank));
        Ok(())
    }

    /// Decode one of our own streams' pictures (`predicted`: a P picture)
    /// on the canonical path; returns it and its POC.
    #[allow(
        clippy::let_and_return,
        reason = "the analysis build calls `decode_slice` with its records"
    )]
    fn decode_own(&mut self, rbsp: &[u8], predicted: bool) -> Result<OwnPicture> {
        let geometry = self
            .geometry
            .ok_or(DecodeError::Malformed("slice before SPS"))?;
        self.allowance.admit(&FrameNeeds {
            size: (geometry.coded_width, geometry.coded_height),
            default_samples: MAX_PICTURE_SAMPLES,
            kept_frames: usize::from(self.reference.is_some()) + self.retained.len(),
            working_bytes: WORKING_BYTES,
            frame_bytes: FRAME_BYTES,
        })?;
        if predicted && !self.reference_border_ready {
            if let Some(reference) = &mut self.reference {
                reference.extend_borders();
            }
            self.reference_border_ready = true;
        }
        let chroma_qp = self
            .chroma_qp
            .ok_or(DecodeError::Malformed("slice before SPS"))?;
        let motion = self.motion.get_or_insert_with(|| {
            MotionGrid::new(
                geometry.coded_width,
                geometry.coded_height,
                geometry.ctu_log2,
                self.tools.merge_candidates,
            )
        });
        // The pictures a P picture's RPL0 may list: the latest and those it
        // kept.
        let latest = self.latest_poc.zip(self.reference.as_ref());
        let dpb: Vec<(u16, &Picture)> = latest
            .into_iter()
            .chain(self.retained.iter().map(|(poc, picture)| (*poc, picture)))
            .collect();
        // The analysis build passes its records along (one more argument).
        #[cfg(feature = "analysis")]
        let decoded = decode_slice(
            rbsp,
            &geometry,
            &chroma_qp,
            (self.tools, self.pps.unwrap_or_default()),
            predicted,
            (&dpb, motion),
            &self.alf_banks,
            self.latest_poc,
            &self.dsp,
            &mut self.pictures,
            self.stats.as_mut(),
        );
        #[cfg(feature = "analysis")]
        if let Some(s) = &mut self.stats {
            s.finish();
        }
        #[cfg(not(feature = "analysis"))]
        let decoded = decode_slice(
            rbsp,
            &geometry,
            &chroma_qp,
            (self.tools, self.pps.unwrap_or_default()),
            predicted,
            (&dpb, motion),
            &self.alf_banks,
            self.latest_poc,
            &self.dsp,
            &mut self.pictures,
        );
        decoded
    }

    /// Keep, of the retained pictures, those the new picture's RPL0 lists
    /// (`listed` POCs); the others leave the DPB (§8.3.2).
    fn retain(&mut self, listed: &[u16]) {
        let (kept, released): (Vec<_>, Vec<_>) = std::mem::take(&mut self.retained)
            .into_iter()
            .partition(|(poc, _)| listed.contains(poc));
        self.retained = kept;
        for (_, picture) in released {
            self.pictures.give(picture);
        }
    }

    /// Activate PPS `id` and its SPS for the picture that starts (§7.4.2.4.2):
    /// a different SPS starts a new sequence, without the old references.
    fn activate(&mut self, id: u8) -> Result<()> {
        let rbsp = self
            .pps_rbsp
            .get(usize::from(id))
            .and_then(Option::as_deref)
            .ok_or(DecodeError::Malformed("VVC PH missing PPS"))?;
        // pps_pic_parameter_set_id u(6), then pps_seq_parameter_set_id u(4).
        let sequence_id = match rbsp {
            [first, second, ..] => usize::from((first & 3) << 2 | second >> 6),
            _ => return Err(DecodeError::Truncated),
        };
        let sequence = self.general_sequences[sequence_id]
            .as_deref()
            .ok_or(DecodeError::Malformed("VVC PPS references missing SPS"))?;
        let parameters = crate::decoder_headers::PictureParameters::parse(rbsp, sequence)?;
        if self.general_sequence.as_deref() != Some(sequence) {
            let depth = sequence.depth;
            self.colour = sequence.signal.colour.unwrap_or_default();
            self.general_sequence = Some(Box::new(sequence.clone()));
            self.start_sequence(depth)?;
        }
        self.general_picture = Some(Box::new(parameters));
        Ok(())
    }

    /// A new coded video sequence of samples of `depth` starts (a different
    /// SPS): the pictures the last one still holds for output go out first,
    /// then its references are dropped and decoding continues in a fresh
    /// process of the sequence's sample type.
    fn start_sequence(&mut self, depth: nc_common::BitDepth) -> Result<()> {
        with_general!(&mut self.instance, general => general.flush_output())?;
        while let Some(picture) = self.instance.next_output() {
            self.earlier.push_back(picture);
        }
        self.instance = Instance::for_depth(depth);
        self.reference = None;
        self.latest_poc = None;
        Ok(())
    }

    /// The PPS id of the picture a slice NAL starts: its embedded picture
    /// header's, or the picture header NAL's before it.
    fn slice_pps_id(&self, rbsp: &[u8]) -> Result<u8> {
        if crate::decoder_headers::PictureHeader::embedded(rbsp)? {
            return crate::decoder_headers::PictureHeader::peek_pps_id(
                crate::decoder_headers::Reader::after_flag(rbsp)?,
            );
        }
        self.picture_header
            .as_ref()
            .map(|header| header.pps_id)
            .ok_or(DecodeError::Malformed("VVC missing PH"))
    }

    /// A picture header NAL: activate its PPS and keep it for the slices.
    fn accept_picture_header(&mut self, rbsp: &[u8]) -> Result<()> {
        let id = crate::decoder_headers::PictureHeader::peek_pps_id(
            crate::decoder_headers::Reader::new(rbsp),
        )?;
        self.activate(id)?;
        let mut reader = crate::decoder_headers::Reader::new(rbsp);
        let header = crate::decoder_headers::PictureHeader::parse(
            &mut reader,
            self.general_sequence.as_ref().unwrap(),
            self.general_picture.as_ref().unwrap(),
        )?;
        reader.finish(false)?;
        self.picture_header = Some(Box::new(header));
        Ok(())
    }

    /// A general slice NAL (activating its PPS when it starts a picture);
    /// `true` when it completes its picture.
    fn general_slice(&mut self, rbsp: &[u8], kind: u8, temporal_id: u8) -> Result<bool> {
        let field = if self.assembling() {
            None
        } else {
            self.activate(self.slice_pps_id(rbsp)?)?;
            self.pending_field.take()
        };
        let mut active = general::Active {
            sequence: self.general_sequence.as_deref().unwrap(),
            parameters: self.general_picture.as_deref().unwrap(),
            picture_header: self.picture_header.as_deref(),
            adaptation: &self.adaptation,
            field,
            dsp: &self.dsp,
            allowance: &mut self.allowance,
            #[cfg(feature = "analysis")]
            stats: self.stats.as_mut(),
        };
        with_general!(
            &mut self.instance,
            general => general.decode_slice(&mut active, rbsp, kind, temporal_id)
        )
    }

    /// An end of sequence (or bitstream) NAL unit (H.266 §7.4.3.10).
    fn end_sequence(&mut self) {
        self.pending_field = None;
        with_general!(&mut self.instance, general => general.end_sequence());
    }

    /// Whether a general picture's slices are still arriving.
    fn assembling(&self) -> bool {
        with_general!(&self.instance, general => general.assembling())
    }

    /// Decode `units`; `false` when they end inside a general picture whose
    /// other slices are still to come. A fast-path refusal hands the stream
    /// to the general path (`fallback`).
    fn decode_units(&mut self, units: &[&[u8]]) -> Result<bool> {
        let own = !self.general;
        match self.decode_units_once(units) {
            Ok(completed) => {
                if own && !self.general {
                    self.own_record.accepted(units);
                }
                Ok(completed)
            }
            // Only a stream the fast path took (an SPS like ours) falls back.
            Err(refusal)
                if own
                    && self.geometry.is_some()
                    && matches!(refusal, DecodeError::Unsupported(..)) =>
            {
                self.fall_back(units, refusal)
            }
            Err(error) => Err(error),
        }
    }

    /// Hand a stream the fast path refused in `units` to the general path:
    /// decode again from the last IDR picture, then `units`. Past the
    /// record's bound the `refusal` stands.
    fn fall_back(&mut self, units: &[&[u8]], refusal: DecodeError) -> Result<bool> {
        let Some((pictures, shown)) = self.own_record.replay() else {
            return Err(refusal);
        };
        let replayed: Vec<Vec<Vec<u8>>> = pictures
            .iter()
            .map(|picture| picture.iter().map(|unit| unit.to_vec()).collect())
            .collect();
        self.own_record = OwnRecord::disabled_for_stream();
        self.reset_own_path();
        self.skip_outputs += shown;
        for picture in &replayed {
            let units: Vec<&[u8]> = picture.iter().map(Vec::as_slice).collect();
            if self.decode_units_once(&units)? {
                with_general!(&mut self.instance, general => general.queue_output(self.tag))?;
            }
        }
        self.decode_units_once(units)
    }

    /// Drop the fast path's state: the general path starts afresh.
    fn reset_own_path(&mut self) {
        self.pps = None;
        self.geometry = None;
        self.motion = None;
        self.release_references();
        self.alf_banks = Default::default();
        self.shown = false;
    }

    /// Release the fast path's reference pictures, the latest and those
    /// kept for long-term entries: a new sequence or path lists none of
    /// them, and their size may no longer match.
    fn release_references(&mut self) {
        if let Some(picture) = self.reference.take() {
            self.pictures.give(picture);
        }
        for (_, picture) in std::mem::take(&mut self.retained) {
            self.pictures.give(picture);
        }
        self.reference_border_ready = false;
        self.latest_poc = None;
    }

    fn decode_units_once(&mut self, units: &[&[u8]]) -> Result<bool> {
        self.shown = false;
        let mut picture = None;
        let mut general_done = false;
        for &unit in units {
            if !self.layers.keeps(unit)? {
                continue;
            }
            let rbsp = unescape_rbsp(&unit[2..])?;
            let kind = unit[1] >> 3;
            // Only slices and APSs may come between the slices of a picture.
            if self.assembling() && !matches!(kind, 0..=3 | 7..=10 | 17 | 18 | 23 | 24 | 25) {
                with_general!(&mut self.instance, general => general.abandon());
                return Err(DecodeError::Malformed("VVC picture with missing slices"));
            }
            match kind {
                kind @ (super::decoder_metadata::OPI
                | super::decoder_metadata::DCI
                | super::decoder_metadata::AUD
                | super::decoder_metadata::PREFIX_SEI
                | super::decoder_metadata::SUFFIX_SEI
                | super::decoder_metadata::FILLER) => {
                    if let Some(parity) = super::decoder_metadata::validate(kind, &rbsp)? {
                        self.pending_field = Some(parity);
                    }
                }
                EOS_NUT | EOB_NUT => self.end_sequence(),
                // The base layer needs nothing from a VPS beyond its layer
                // id (§7.4.3.3, `layers`).
                VPS_NUT if picture.is_none() => {}
                headers::SPS_NUT if picture.is_none() => {
                    self.accept_sps(&rbsp)?;
                }
                headers::PPS_NUT if picture.is_none() => {
                    self.accept_pps(&rbsp)?;
                }
                19 if self.general && !self.assembling() => {
                    self.accept_picture_header(&rbsp)?;
                }
                headers::PREFIX_APS_NUT if picture.is_none() && !self.general => {
                    self.accept_alf_aps(&rbsp)?;
                }
                17 | 18 if self.general => {
                    let parameters = crate::decoder_headers::Adaptation::parse(&rbsp)?;
                    let kind = parameters.kind();
                    let id = usize::from(parameters.id);
                    self.adaptation[kind][id] = Some(Box::new(parameters));
                }
                kind @ (0..=3 | 7..=10) if self.general => {
                    if general_done {
                        return Err(DecodeError::Unsupported(
                            "VVC multiple pictures per access unit",
                        ));
                    }
                    general_done = self.general_slice(&rbsp, kind, unit[1] & 7)?;
                }
                kind @ (headers::IDR_N_LP | headers::TRAIL_NUT | headers::GDR_NUT)
                    if picture.is_none() && self.pps.is_some() =>
                {
                    if unit[1] & 7 != 1 {
                        return Err(DecodeError::Unsupported("VVC subset temporal layer"));
                    }
                    picture = Some(self.decode_own(&rbsp, kind != headers::IDR_N_LP)?);
                }
                _ => {
                    return Err(DecodeError::Unsupported(
                        "VVC NAL type/order or missing PPS",
                    ));
                }
            }
        }
        if general_done {
            self.shown = true;
            return Ok(true);
        }
        // A general picture still assembling, or none (skipped RASL
        // pictures), completes nothing.
        if picture.is_none() && (self.general || self.assembling()) {
            return Ok(false);
        }
        let OwnPicture {
            picture: coded,
            poc,
            listed,
        } = picture.ok_or(DecodeError::Malformed("missing VVC picture"))?;
        self.retain(&listed);
        // Extend only when a later inter picture actually uses this reference.
        // All-intra streams and the final output need no border work.
        if let Some(replaced) = self.reference.replace(coded) {
            let previous = self.latest_poc;
            // A stream listing the long-term slot keeps every picture the new
            // one lists (§8.3.2), which a later picture may list again; its
            // borders were extended when the new picture predicted from it.
            // Other streams list only the latest picture, never again.
            match previous.filter(|poc| self.tools.long_term_slot && listed.contains(poc)) {
                Some(poc) => self.retained.push((poc, replaced)),
                None => self.pictures.give(replaced),
            }
        }
        if let Some(motion) = self.motion.as_mut().filter(|_| self.tools.temporal_mvp) {
            motion.commit_motion_field();
        }
        self.reference_border_ready = false;
        self.latest_poc = Some(poc);
        self.shown = true;
        Ok(true)
    }
}
