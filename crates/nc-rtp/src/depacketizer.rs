//! The receiver: RTP packets in (any order, some lost), decoder-ready units
//! out, plus the signals a sender needs back: a keyframe request when
//! decoding cannot continue, and the frames known lost.
//!
//! Each packet is parsed by its payload format (pieces of NAL units, OBUs
//! or VP9 frames) and, when negotiated, its Dependency Descriptor. The
//! assembler orders packets into units. A complete unit is delivered when
//! it is decodable; a unit with gaps is cut down to its complete layer
//! frames when the packets describe frames (Dependency Descriptor, VP9
//! descriptor). Decodability follows the frames' references when the
//! packets give them, otherwise the rule is "after a loss, wait for a key"
//! (docs/handoff/rtp.md "Receiver rules").

use std::collections::{BTreeSet, VecDeque};

use crate::assembler::{AssembledUnit, Assembler, Stored};
use crate::av1;
use crate::dependency_descriptor::{DependencyDescriptor, Dti, TemplateStructure};
use crate::error::Result;
use crate::nal::{self, h264::H264, hevc::Hevc, vvc::Vvc};
use crate::packet::{RtpHeader, RtpPacket};
use crate::packetizer::PayloadFormat;
use crate::payload::{FrameTag, ParsedPayload};
use crate::seq::Unwrapper;
use crate::vp9;
use crate::vp9_pair;

/// Default reorder window in packets: about a frame of 1200-byte packets
/// at 10 Mbit/s, 30 fps.
pub const DEFAULT_REORDER_WINDOW: usize = 64;
/// Frame identities remembered as decoded (for reference checks).
const DECODED_HISTORY: usize = 4096;

/// Lost frame numbers kept for a caller that does not take them: the newest,
/// the only ones feedback can still repair.
const MAX_LOST_FRAMES: usize = 1024;

/// Depacketizer settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepacketizerConfig {
    /// The payload format.
    pub format: PayloadFormat,
    /// Packets a gap may stay open before it counts as loss.
    pub reorder_window: usize,
    /// RFC 8285 id of the Dependency Descriptor, if negotiated.
    pub dependency_descriptor_id: Option<u8>,
    /// Keep delivering after a loss instead of waiting for a key unit: for
    /// streams that repair themselves (intra refresh, LTR recovery on loss
    /// feedback), where the decoder's own reference checks decide.
    pub deliver_after_loss: bool,
    /// Accept only this payload type (others are ignored).
    pub payload_type: Option<u8>,
}

impl DepacketizerConfig {
    /// Defaults for `format` (AV1: Dependency Descriptor id 1).
    #[must_use]
    pub fn new(format: PayloadFormat) -> Self {
        Self {
            format,
            reorder_window: DEFAULT_REORDER_WINDOW,
            dependency_descriptor_id: (format == PayloadFormat::Av1).then_some(1),
            deliver_after_loss: false,
            payload_type: None,
        }
    }
}

/// One delivered unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedUnit {
    /// The RTP timestamp.
    pub timestamp: u32,
    /// Decoder input: H.264/HEVC/VVC one Annex-B access unit, AV1 one
    /// temporal unit; VP9 one entry per layer frame, or two where a layer holds
    /// a hidden frame and the one shown before it (pack several with
    /// `nc_vp9::pack_superframe`).
    pub frames: Vec<Vec<u8>>,
    /// A key unit: decoding can start here.
    pub key: bool,
    /// Every packet of the unit arrived (false: only its complete,
    /// decodable layer frames are delivered).
    pub complete: bool,
    /// Spatial ids of the delivered layer frames, when the packets say.
    pub spatial_ids: Vec<u8>,
    /// Frame numbers of the delivered layer frames (Dependency Descriptor
    /// frame numbers or VP9 picture numbers, unwrapped), when the packets
    /// say: the numbers a receiver acknowledges in loss feedback.
    pub frame_ids: Vec<u64>,
}

/// Receiver counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReceiverStats {
    /// Packets accepted.
    pub packets: u64,
    /// Packets declared lost.
    pub lost_packets: u64,
    /// Packets that came after their place was consumed.
    pub late_packets: u64,
    /// Units delivered.
    pub units: u64,
    /// Units (or their layer frames) not delivered.
    pub dropped_units: u64,
}

/// A layer frame of a unit, as its packets describe it.
#[derive(Debug, Clone)]
struct FrameRun {
    tag: FrameTag,
    /// Indices of its packets in the unit.
    packets: Vec<usize>,
    complete: bool,
}

/// Turns RTP packets back into decoder input.
#[derive(Debug, Clone)]
pub struct Depacketizer {
    config: DepacketizerConfig,
    assembler: Assembler,
    /// The SSRC being received, once a packet arrived.
    source: Option<u32>,
    /// The last packet of another source (RFC 3550 Appendix A.1's
    /// probation): two in sequence switch to it, so that one stray packet
    /// cannot reset the stream.
    candidate: Option<(RtpHeader, Vec<u8>)>,
    /// A packet of a key unit arrived from `source`.
    source_key: bool,
    structure: Option<TemplateStructure>,
    frame_numbers: Unwrapper<16>,
    picture_ids: Unwrapper<15>,
    decoded: BTreeSet<u64>,
    waiting_for_key: bool,
    keyframe_request: bool,
    lost_frames: VecDeque<u64>,
    ready: VecDeque<ReceivedUnit>,
    stats: ReceiverStats,
}

impl Depacketizer {
    /// A receiver for one RTP stream.
    #[must_use]
    pub fn new(config: DepacketizerConfig) -> Self {
        Self {
            assembler: Assembler::new(config.reorder_window),
            config,
            source: None,
            candidate: None,
            source_key: false,
            structure: None,
            frame_numbers: Unwrapper::new(),
            picture_ids: Unwrapper::new(),
            decoded: BTreeSet::new(),
            // Nothing decodes before the first key unit.
            waiting_for_key: true,
            keyframe_request: false,
            lost_frames: VecDeque::new(),
            ready: VecDeque::new(),
            stats: ReceiverStats::default(),
        }
    }

    /// Take one datagram.
    ///
    /// # Errors
    /// A packet that does not parse (it is dropped; the stream goes on).
    pub fn push(&mut self, datagram: &[u8]) -> Result<()> {
        let packet = RtpPacket::parse(datagram)?;
        if self
            .config
            .payload_type
            .is_some_and(|pt| pt != packet.header.payload_type)
        {
            return Ok(());
        }
        if !self.is_new_source(&packet.header) {
            self.source = Some(packet.header.ssrc);
            self.candidate = None;
            return self.accept(&packet);
        }
        let follows = |held: &RtpHeader| {
            held.ssrc == packet.header.ssrc
                && held.sequence.wrapping_add(1) == packet.header.sequence
        };
        match self.candidate.take() {
            Some((header, held)) if follows(&header) => {
                let held = RtpPacket::parse(&held)?;
                self.switch_source(packet.header.ssrc);
                let first = self.accept(&held);
                let key = self.source_key;
                let second = self.accept(&packet);
                if !key && !self.source_key {
                    self.keyframe_request = true;
                }
                first.and(second)
            }
            _ => {
                self.candidate = Some((packet.header, datagram.to_vec()));
                Ok(())
            }
        }
    }

    /// Whether a packet is not of the stream being received: another SSRC,
    /// or the same one restarted at another sequence number.
    fn is_new_source(&self, header: &RtpHeader) -> bool {
        self.source.is_some_and(|ssrc| ssrc != header.ssrc)
            || self.assembler.is_restart(header.sequence, header.timestamp)
    }

    /// A sender restarted: deliver what the old stream left, then receive
    /// the new one from a clean state.
    fn switch_source(&mut self, ssrc: u32) {
        let requested = self.keyframe_request;
        self.drain(true);
        // A key of the old stream is of no use any more.
        self.keyframe_request = requested;
        self.assembler.restart();
        self.source = Some(ssrc);
        self.structure = None;
        self.frame_numbers = Unwrapper::new();
        self.picture_ids = Unwrapper::new();
        self.decoded.clear();
        self.waiting_for_key = true;
        self.source_key = false;
    }

    /// Take a packet of the current stream.
    fn accept(&mut self, packet: &RtpPacket<'_>) -> Result<()> {
        let mut parsed = self.parse_payload(packet)?;
        parsed.info.dependency_descriptor = self
            .config
            .dependency_descriptor_id
            .and_then(|id| packet.extension(id))
            .map(<[u8]>::to_vec);
        self.stats.packets += 1;
        self.source_key |= parsed.info.key;
        let held = self.assembler.push(
            packet.header.sequence,
            packet.header.timestamp,
            packet.header.marker,
            parsed,
        );
        if !held {
            self.stats.dropped_units += 1;
            self.waiting_for_key = true;
            self.keyframe_request = true;
        }
        self.drain(false);
        Ok(())
    }

    /// End of stream: every gap is loss; release what is left.
    pub fn flush(&mut self) {
        self.drain(true);
    }

    /// Playout deadline (a time-based jitter buffer): packets of RTP
    /// timestamp `timestamp` or older are due, so a gap before one of
    /// them is loss now rather than when the reorder window overflows.
    pub fn set_playout_deadline(&mut self, timestamp: u32) {
        self.assembler.set_deadline(timestamp);
        self.drain(false);
    }

    /// The next delivered unit.
    pub fn pop(&mut self) -> Option<ReceivedUnit> {
        self.ready.pop_front()
    }

    /// True once after decoding stopped for want of a key unit: the caller
    /// sends a PLI or FIR (RFC 4585, RFC 5104).
    pub fn take_keyframe_request(&mut self) -> bool {
        std::mem::take(&mut self.keyframe_request)
    }

    /// Frames known lost or undecodable since the last call (Dependency
    /// Descriptor frame numbers or VP9 picture numbers, unwrapped), for
    /// loss feedback to the encoder.
    pub fn take_lost_frames(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.lost_frames).into()
    }

    /// Counters.
    #[must_use]
    pub fn stats(&self) -> ReceiverStats {
        ReceiverStats {
            lost_packets: self.assembler.lost_packets,
            late_packets: self.assembler.late_packets,
            ..self.stats
        }
    }

    fn parse_payload(&mut self, packet: &RtpPacket<'_>) -> Result<ParsedPayload> {
        match self.config.format {
            PayloadFormat::H264 => nal::depacketize::<H264>(packet.payload),
            PayloadFormat::Hevc => nal::depacketize::<Hevc>(packet.payload),
            PayloadFormat::Vvc => nal::depacketize::<Vvc>(packet.payload),
            PayloadFormat::Av1 => av1::depacketize(packet.payload),
            PayloadFormat::Vp9 => {
                let ids = &mut self.picture_ids;
                vp9::depacketize(packet.payload, |id| ids.unwrap(u64::from(id)))
            }
        }
    }

    /// The frame tag a Dependency Descriptor gives, updating the structure.
    fn parse_descriptor(&mut self, data: &[u8]) -> Option<FrameTag> {
        let descriptor = DependencyDescriptor::parse(data, self.structure.as_ref()).ok()?;
        if let Some(structure) = &descriptor.structure {
            self.structure = Some(structure.clone());
        }
        let frame = descriptor.resolve(self.structure.as_ref()?).ok()?;
        let id = self
            .frame_numbers
            .unwrap(u64::from(descriptor.frame_number));
        Some(FrameTag {
            id,
            start: descriptor.start_of_frame,
            end: descriptor.end_of_frame,
            references: Some(
                frame
                    .fdiffs
                    .iter()
                    .filter_map(|&d| id.checked_sub(u64::from(d)))
                    .collect(),
            ),
            disposable: frame
                .dtis
                .iter()
                .all(|dti| matches!(dti, Dti::Discardable | Dti::NotPresent)),
            spatial_id: frame.spatial_id,
            temporal_id: frame.temporal_id,
        })
    }

    fn drain(&mut self, flush: bool) {
        while let Some(mut unit) = self.assembler.pop(flush) {
            for (_, packet) in &mut unit.packets {
                if let Some(data) = packet.parsed.info.dependency_descriptor.take() {
                    let tag = self.parse_descriptor(&data);
                    packet.parsed.info.frame = tag.or(packet.parsed.info.frame.take());
                }
            }
            self.deliver(&unit);
        }
    }

    /// Decide what of one assembled unit reaches the decoder.
    fn deliver(&mut self, unit: &AssembledUnit) {
        let first = &unit.packets[0].1;
        let timestamp = first.raw_timestamp;
        let key = unit.packets.iter().any(|(_, p)| p.parsed.info.key);
        let starts_clean = first
            .parsed
            .pieces
            .first()
            .is_some_and(|piece| !piece.continues_previous);
        let runs = frame_runs(unit);
        if let Some(runs) = runs {
            self.deliver_frames(unit, &runs, timestamp, key);
            return;
        }
        let complete = !unit.gap_before && !unit.gap_inside && starts_clean;
        let usable = if key {
            complete || (!unit.gap_inside && starts_clean)
        } else {
            complete
        };
        if !usable {
            self.stats.dropped_units += 1;
            if !self.config.deliver_after_loss && !known_non_reference(unit) {
                self.start_waiting();
            }
            return;
        }
        if unit.gap_before && !key && !self.config.deliver_after_loss {
            // Whole units may have been lost before this one.
            self.start_waiting();
        }
        if self.waiting_for_key && !key && !self.config.deliver_after_loss {
            self.stats.dropped_units += 1;
            return;
        }
        if key {
            self.waiting_for_key = false;
        }
        let objects = objects(unit.packets.iter().map(|(_, p)| p));
        self.push_ready(
            timestamp,
            self.join(objects),
            key,
            true,
            Vec::new(),
            Vec::new(),
        );
    }

    /// Deliver the complete, decodable layer frames of a unit whose packets
    /// describe frames.
    fn deliver_frames(
        &mut self,
        unit: &AssembledUnit,
        runs: &[FrameRun],
        timestamp: u32,
        key: bool,
    ) {
        let all_complete = !unit.gap_inside && runs.iter().all(|run| run.complete);
        let undescribed = runs.iter().any(|run| run.tag.references.is_none());
        if unit.gap_before && undescribed && !key && !self.config.deliver_after_loss {
            // Frames that do not list their references (VP9 non-flexible
            // mode) after a loss: whole frames may be missing before them.
            self.start_waiting();
        }
        let mut objects_out = Vec::new();
        let mut spatial_ids = Vec::new();
        let mut frame_ids = Vec::new();
        for run in runs {
            let tag = &run.tag;
            let references_met = match &tag.references {
                Some(references) => references.iter().all(|r| self.decoded.contains(r)),
                // Not described: decodable unless a loss is pending.
                None => !self.waiting_for_key || key,
            };
            let key_frame = key && tag.spatial_id == 0;
            let decodable =
                run.complete && (references_met || key_frame || self.config.deliver_after_loss);
            if !decodable {
                if self.lost_frames.len() == MAX_LOST_FRAMES {
                    self.lost_frames.pop_front();
                }
                self.lost_frames.push_back(tag.id);
                if tag.references.is_none() || (tag.spatial_id == 0 && !tag.disposable) {
                    self.start_waiting();
                }
                continue;
            }
            if key_frame {
                self.waiting_for_key = false;
            }
            self.decoded.insert(tag.id);
            while self.decoded.len() > DECODED_HISTORY {
                self.decoded.pop_first();
            }
            let packets = run.packets.iter().map(|&i| &unit.packets[i].1);
            if self.config.format == PayloadFormat::Vp9 {
                let pieces = packets.flat_map(|packet| &packet.parsed.pieces);
                let parts: Vec<&[u8]> = pieces.map(|piece| &piece.data[..]).collect();
                objects_out.extend(vp9_pair::split(&parts));
            } else {
                objects_out.extend(objects(packets));
            }
            spatial_ids.push(tag.spatial_id);
            frame_ids.push(tag.id);
        }
        if spatial_ids.is_empty() {
            self.stats.dropped_units += 1;
            return;
        }
        if !all_complete {
            self.stats.dropped_units += 1;
        }
        let frames = self.join(objects_out);
        self.push_ready(timestamp, frames, key, all_complete, spatial_ids, frame_ids);
    }

    fn start_waiting(&mut self) {
        if !self.waiting_for_key {
            self.waiting_for_key = true;
            self.keyframe_request = true;
        }
    }

    fn join(&self, objects: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
        match self.config.format {
            PayloadFormat::H264 | PayloadFormat::Hevc | PayloadFormat::Vvc => {
                vec![nal::join(&objects)]
            }
            PayloadFormat::Av1 => vec![av1::join(&objects)],
            PayloadFormat::Vp9 => objects,
        }
    }

    fn push_ready(
        &mut self,
        timestamp: u32,
        frames: Vec<Vec<u8>>,
        key: bool,
        complete: bool,
        spatial_ids: Vec<u8>,
        frame_ids: Vec<u64>,
    ) {
        self.stats.units += 1;
        self.ready.push_back(ReceivedUnit {
            timestamp,
            frames,
            key,
            complete,
            spatial_ids,
            frame_ids,
        });
    }
}

/// Concatenate packets' pieces into whole objects; a piece whose object
/// began or ends outside these packets is dropped with that object.
fn objects<'a>(packets: impl Iterator<Item = &'a Stored>) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut open: Option<Vec<u8>> = None;
    for packet in packets {
        for piece in &packet.parsed.pieces {
            let mut object = if piece.continues_previous {
                match open.take() {
                    Some(mut object) => {
                        object.extend_from_slice(&piece.data);
                        object
                    }
                    None => continue,
                }
            } else {
                piece.data.clone()
            };
            if piece.continues_next {
                open = Some(std::mem::take(&mut object));
            } else {
                out.push(object);
            }
        }
    }
    out
}

/// Split a unit into layer frames by the packets' frame tags; `None` when
/// any packet has no tag.
fn frame_runs(unit: &AssembledUnit) -> Option<Vec<FrameRun>> {
    let mut runs: Vec<FrameRun> = Vec::new();
    let mut previous_seq = None;
    for (index, (seq, packet)) in unit.packets.iter().enumerate() {
        let tag = packet.parsed.info.frame.clone()?;
        let contiguous = previous_seq.is_some_and(|p: u64| p + 1 == *seq);
        previous_seq = Some(*seq);
        match runs.last_mut() {
            Some(run) if run.tag.id == tag.id => {
                run.complete &= contiguous;
                run.tag.end = tag.end;
                run.packets.push(index);
            }
            _ => runs.push(FrameRun {
                // A frame whose first packet says it starts the frame is
                // whole at its start even after a gap.
                complete: tag.start,
                packets: vec![index],
                tag,
            }),
        }
    }
    for run in &mut runs {
        run.complete &= run.tag.end;
    }
    Some(runs)
}

/// True when the unit's packets say no later picture references it
/// (H.264 `nal_ref_idc == 0` on its slice), so losing it needs no key.
fn known_non_reference(unit: &AssembledUnit) -> bool {
    !unit.gap_before
        && unit
            .packets
            .iter()
            .filter_map(|(_, p)| p.parsed.info.reference)
            .fold(None, |acc: Option<bool>, r| Some(acc.unwrap_or(true) && !r))
            .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filter::LayerFilter;
    use crate::layering::{InterLayer, LayerFrame, LayerStructure};
    use crate::packetizer::{Packetizer, PacketizerConfig, UnitLayers};

    /// A low-overhead AV1 OBU (`kind`, optional `(temporal, spatial)`).
    fn obu(kind: u8, layer: Option<(u8, u8)>, len: usize) -> Vec<u8> {
        let mut out = vec![(kind << 3) | 0x02];
        if let Some((t, s)) = layer {
            out[0] |= 0x04;
            out.push((t << 5) | (s << 3));
        }
        out.extend(nc_common::leb128(len as u64));
        out.extend((0..len).map(|i| (i % 249) as u8 + 1));
        out
    }

    fn frame(spatial: u8, number: u64, references: &[u64], key: bool) -> LayerFrame {
        LayerFrame {
            spatial_id: spatial,
            temporal_id: 0,
            frame_number: number,
            references: references.to_vec(),
            key,
            inter_layer: spatial > 0,
            range: None,
            context_saved: false,
            disposable: false,
        }
    }

    /// A stream with a frame of delay, one packet a unit: a key, a pair (a hidden
    /// picture and the one shown before it), the header that shows the hidden one,
    /// and an ordinary picture that refers to the pair.
    fn pair_stream(format: PayloadFormat) -> Vec<Vec<u8>> {
        let structure = LayerStructure::single(320, 180, 1);
        let shows = LayerFrame {
            disposable: true,
            ..frame(0, 2, &[1], false)
        };
        let frames = [
            frame(0, 0, &[], true),
            frame(0, 1, &[0], false),
            shows,
            frame(0, 3, &[1], false),
        ];
        let mut packetizer = Packetizer::new(PacketizerConfig::new(format)).unwrap();
        let mut packets = Vec::new();
        for (time, frame) in (0..).step_by(3000).zip(&frames) {
            let unit = if format == PayloadFormat::Vp9 {
                vec![if frame.key { 0x82 } else { 0x86 }; 50]
            } else {
                [obu(2, None, 0), obu(6, None, 50)].concat()
            };
            let layers = UnitLayers {
                structure: &structure,
                frames: std::slice::from_ref(frame),
            };
            packets.extend(packetizer.packetize(&unit, time, Some(layers)).unwrap());
        }
        packets
    }

    /// Losing the header that shows a picture costs that picture alone; losing the
    /// pair, which later pictures refer to, asks for a key.
    #[test]
    fn a_lost_unit_nothing_needs_asks_for_no_key() {
        for format in [PayloadFormat::Av1, PayloadFormat::Vp9] {
            let packets = pair_stream(format);
            assert_eq!(packets.len(), 4, "{format:?}");
            for (lost, delivered, asks) in [(1, 1, true), (2, 3, false)] {
                let mut receiver = Depacketizer::new(DepacketizerConfig::new(format));
                for (at, packet) in packets.iter().enumerate() {
                    if at != lost {
                        receiver.push(packet).unwrap();
                    }
                }
                receiver.flush();
                let units = std::iter::from_fn(|| receiver.pop()).count();
                assert_eq!(units, delivered, "{format:?}, {lost} lost");
                assert_eq!(
                    receiver.take_keyframe_request(),
                    asks,
                    "{format:?}, {lost} lost"
                );
            }
        }
    }

    /// L1T2 with a Dependency Descriptor: a top-layer frame that lost a packet
    /// costs itself, a base-layer one asks for a key.
    #[test]
    fn a_damaged_top_layer_frame_asks_for_no_key() {
        let structure = LayerStructure::single(320, 180, 2);
        let top = LayerFrame {
            temporal_id: 1,
            ..frame(0, 1, &[0], false)
        };
        let frames = [frame(0, 0, &[], true), top, frame(0, 2, &[0], false)];
        let mut packetizer = Packetizer::new(PacketizerConfig::new(PayloadFormat::Av1)).unwrap();
        let units: Vec<Vec<Vec<u8>>> = (0..)
            .step_by(3000)
            .zip(&frames)
            .map(|(time, frame)| {
                let unit = [obu(2, None, 0), obu(6, None, 2000)].concat();
                let layers = UnitLayers {
                    structure: &structure,
                    frames: std::slice::from_ref(frame),
                };
                packetizer.packetize(&unit, time, Some(layers)).unwrap()
            })
            .collect();
        for (damaged, delivered, asks) in [(1, 2, false), (2, 2, true)] {
            let mut receiver = Depacketizer::new(DepacketizerConfig::new(PayloadFormat::Av1));
            for (at, unit) in units.iter().enumerate() {
                assert!(unit.len() > 1);
                let kept = unit.len() - usize::from(at == damaged);
                for packet in &unit[..kept] {
                    receiver.push(packet).unwrap();
                }
            }
            receiver.flush();
            let got = std::iter::from_fn(|| receiver.pop()).count();
            assert_eq!(got, delivered, "unit {damaged}");
            assert_eq!(receiver.take_keyframe_request(), asks, "unit {damaged}");
        }
    }

    /// Two L2T1 temporal units (a key and an inter unit) as RTP packets.
    fn two_layer_stream() -> Vec<Vec<Vec<u8>>> {
        let structure = LayerStructure {
            spatial_sizes: vec![(320, 180), (640, 360)],
            temporal_layers: 1,
            inter_layer: InterLayer::Full,
        };
        let mut packetizer = Packetizer::new(PacketizerConfig::new(PayloadFormat::Av1)).unwrap();
        let units = [
            [frame(0, 0, &[], true), frame(1, 1, &[], true)],
            [frame(0, 2, &[0], false), frame(1, 3, &[1], false)],
        ];
        units
            .iter()
            .enumerate()
            .map(|(index, frames)| {
                let mut unit = obu(2, None, 0);
                if index == 0 {
                    unit.extend(obu(1, None, 12));
                }
                unit.extend(obu(6, Some((0, 0)), 2000));
                unit.extend(obu(6, Some((0, 1)), 3000));
                packetizer
                    .packetize(
                        &unit,
                        3000 * index as u32,
                        Some(UnitLayers {
                            structure: &structure,
                            frames,
                        }),
                    )
                    .unwrap()
            })
            .collect()
    }

    #[test]
    fn a_descriptor_filling_the_mtu_is_an_error() {
        let structure = LayerStructure {
            spatial_sizes: vec![(320, 180), (640, 360)],
            temporal_layers: 1,
            inter_layer: InterLayer::Full,
        };
        let mut config = PacketizerConfig::new(PayloadFormat::Av1);
        // The smallest MTU the packetizer accepts.
        config.mtu = 29;
        let mut packetizer = Packetizer::new(config).unwrap();
        let units = [
            [frame(0, 0, &[], true), frame(1, 1, &[], true)],
            [frame(0, 2, &[0], false), frame(1, 3, &[1], false)],
        ];
        for frames in &units {
            let mut unit = obu(2, None, 0);
            unit.extend(obu(6, Some((0, 0)), 200));
            let result = packetizer.packetize(
                &unit,
                0,
                Some(UnitLayers {
                    structure: &structure,
                    frames,
                }),
            );
            assert!(
                matches!(result, Err(crate::RtpError::Config(_))),
                "{result:?}"
            );
            assert_eq!(packetizer.next_sequence(), 0);
        }
    }

    /// A unit that makes no packet (an AV1 temporal delimiter alone) sends
    /// nothing, so a layer structure it carries is not sent either: the
    /// next unit's packets are those of a sender that never saw it (they
    /// still carry the structure).
    #[test]
    fn a_unit_without_packets_sends_no_structure() {
        let structure = LayerStructure {
            spatial_sizes: vec![(320, 180), (640, 360)],
            temporal_layers: 1,
            inter_layer: InterLayer::Full,
        };
        let frames = [frame(0, 0, &[], true), frame(1, 1, &[], true)];
        let mut unit = obu(2, None, 0);
        unit.extend(obu(6, Some((0, 0)), 200));
        let layers = UnitLayers {
            structure: &structure,
            frames: &frames,
        };
        let config = PacketizerConfig::new(PayloadFormat::Av1);
        let mut skipped = Packetizer::new(config.clone()).unwrap();
        let mut delimited = Packetizer::new(config).unwrap();
        let empty = delimited
            .packetize(
                &obu(2, None, 0),
                0,
                Some(UnitLayers {
                    structure: &structure,
                    frames: &[],
                }),
            )
            .unwrap();
        assert_eq!(empty, Vec::<Vec<u8>>::new());
        assert_eq!(
            delimited.packetize(&unit, 0, Some(layers)).unwrap(),
            skipped.packetize(&unit, 0, Some(layers)).unwrap()
        );
    }

    fn receive(packets: &[Vec<u8>]) -> Vec<ReceivedUnit> {
        let mut receiver = Depacketizer::new(DepacketizerConfig::new(PayloadFormat::Av1));
        for packet in packets {
            receiver.push(packet).unwrap();
        }
        receiver.flush();
        std::iter::from_fn(|| receiver.pop()).collect()
    }

    #[test]
    fn a_lost_enhancement_packet_leaves_the_base_layer_decodable() {
        let units = two_layer_stream();
        let mut packets: Vec<Vec<u8>> = units.concat();
        // The last packet of the second unit belongs to its enhancement frame.
        let lost = units[0].len() + units[1].len() - 1;
        packets.remove(lost);
        let received = receive(&packets);
        assert_eq!(received.len(), 2);
        assert!(received[0].complete && received[0].spatial_ids == vec![0, 1]);
        assert!(!received[1].complete && received[1].spatial_ids == vec![0]);
    }

    #[test]
    fn the_layer_filter_forwards_a_decodable_base_layer() {
        let packets: Vec<Vec<u8>> = two_layer_stream().concat();
        let mut filter = LayerFilter::new(1, 0, 0);
        let forwarded: Vec<Vec<u8>> = packets
            .iter()
            .filter_map(|p| filter.filter(p).unwrap())
            .collect();
        assert!(forwarded.len() < packets.len());
        let received = receive(&forwarded);
        assert_eq!(received.len(), 2);
        assert!(
            received
                .iter()
                .all(|u| u.complete && u.spatial_ids == vec![0])
        );
    }

    #[test]
    fn a_lost_reference_frame_stops_delivery_until_a_key() {
        let units = two_layer_stream();
        // The whole second unit's base frame is lost: its first packet.
        let mut packets: Vec<Vec<u8>> = units.concat();
        packets.remove(units[0].len());
        let mut receiver = Depacketizer::new(DepacketizerConfig::new(PayloadFormat::Av1));
        for packet in &packets {
            receiver.push(packet).unwrap();
        }
        receiver.flush();
        assert_eq!(receiver.pop().map(|u| u.spatial_ids), Some(vec![0, 1]));
        assert_eq!(
            receiver.pop(),
            None,
            "neither frame of the second unit is decodable"
        );
        assert!(receiver.take_keyframe_request());
        assert_eq!(receiver.take_lost_frames(), vec![65538, 65539]);
    }

    /// Three VP9 pictures of two spatial layers (a key picture and two
    /// inter pictures), each layer frame shown, as RTP packets.
    fn two_layer_vp9_stream(inter_layer: InterLayer) -> Vec<Vec<u8>> {
        // First bytes of a Profile 0 key and inter frame (VP9 §6.2).
        const KEY: u8 = 0b1000_0010;
        const INTER: u8 = 0b1000_0110;
        let structure = LayerStructure {
            spatial_sizes: vec![(320, 180), (640, 360)],
            temporal_layers: 1,
            inter_layer,
        };
        let mut packetizer = Packetizer::new(PacketizerConfig::new(PayloadFormat::Vp9)).unwrap();
        let mut packets = Vec::new();
        for picture in 0..3u64 {
            let base = picture * 2;
            let key = picture == 0;
            let lower = key || inter_layer == InterLayer::Full;
            let s0: Vec<u8> = std::iter::once(if key { KEY } else { INTER })
                .chain((0..1500).map(|i| (i % 251) as u8))
                .collect();
            let s1: Vec<u8> = std::iter::once(INTER)
                .chain((0..2500).map(|i| (i % 241) as u8))
                .collect();
            let s0_refs = if key { vec![] } else { vec![base - 2] };
            let mut s1_refs = if key { vec![] } else { vec![base - 1] };
            if lower {
                s1_refs.push(base);
            }
            let frames = [
                LayerFrame {
                    range: Some(0..s0.len()),
                    ..frame(0, base, &s0_refs, key)
                },
                LayerFrame {
                    inter_layer: lower,
                    range: Some(s0.len()..s0.len() + s1.len()),
                    ..frame(1, base + 1, &s1_refs, key)
                },
            ];
            let unit = [s0, s1].concat();
            packets.extend(
                packetizer
                    .packetize(
                        &unit,
                        3000 * picture as u32,
                        Some(UnitLayers {
                            structure: &structure,
                            frames: &frames,
                        }),
                    )
                    .unwrap(),
            );
        }
        packets
    }

    /// Two layers of a hidden frame and the one shown before it: four frames, though
    /// no index says so, and two of a receiver of the base layer.
    #[test]
    fn vp9_layers_of_a_pair_arrive_as_a_frame_for_each_picture() {
        let structure = LayerStructure {
            spatial_sizes: vec![(320, 180), (640, 360)],
            temporal_layers: 1,
            inter_layer: InterLayer::Full,
        };
        let hidden = |length| [vec![0b1000_0101], vec![7; length]].concat();
        let shown = |length| [vec![0b1000_0110, 0, 0], vec![9; length]].concat();
        let pictures = [hidden(3000), shown(300), hidden(4000), vec![0b1000_1010]];
        let sizes: Vec<usize> = pictures.iter().map(Vec::len).collect();
        let base = sizes[0] + sizes[1];
        let mut unit = pictures.concat();
        // The superframe index (VP9 Annex B): four sizes of two bytes.
        let marker = 0b1100_1011;
        unit.push(marker);
        unit.extend(sizes.iter().flat_map(|&size| (size as u16).to_le_bytes()));
        unit.push(marker);
        let frames = [
            LayerFrame {
                range: Some(0..base),
                ..frame(0, 0, &[], true)
            },
            LayerFrame {
                inter_layer: true,
                range: Some(base..base + sizes[2] + sizes[3]),
                ..frame(1, 1, &[0], true)
            },
        ];
        let mut packetizer = Packetizer::new(PacketizerConfig::new(PayloadFormat::Vp9)).unwrap();
        let layers = UnitLayers {
            structure: &structure,
            frames: &frames,
        };
        let packets = packetizer.packetize(&unit, 0, Some(layers)).unwrap();
        let whole = receive_vp9(&packets);
        assert_eq!(whole.len(), 1);
        assert_eq!(whole[0].frames, pictures);
        assert_eq!(whole[0].spatial_ids, [0, 1]);
        let filter = LayerFilter::vp9(InterLayer::Full, 0, 0);
        assert_eq!(
            receive_vp9(&forward(&packets, filter))[0].frames,
            pictures[..2]
        );
    }

    fn receive_vp9(packets: &[Vec<u8>]) -> Vec<ReceivedUnit> {
        let mut receiver = Depacketizer::new(DepacketizerConfig::new(PayloadFormat::Vp9));
        for packet in packets {
            receiver.push(packet).unwrap();
        }
        receiver.flush();
        std::iter::from_fn(|| receiver.pop()).collect()
    }

    fn forward(packets: &[Vec<u8>], mut filter: LayerFilter) -> Vec<Vec<u8>> {
        packets
            .iter()
            .filter_map(|p| filter.filter(p).unwrap())
            .collect()
    }

    #[test]
    fn vp9_spatial_layers_arrive_whole_and_filter_by_layer() {
        for inter_layer in [InterLayer::Full, InterLayer::KeyOnly] {
            let packets = two_layer_vp9_stream(inter_layer);
            let whole = receive_vp9(&packets);
            assert_eq!(whole.len(), 3);
            assert!(
                whole
                    .iter()
                    .all(|u| u.complete && u.spatial_ids == vec![0, 1])
            );

            let base = receive_vp9(&forward(&packets, LayerFilter::vp9(inter_layer, 0, 0)));
            assert_eq!(base.len(), 3);
            assert!(base.iter().all(|u| u.complete && u.spatial_ids == vec![0]));

            // K-SVC: the base goes to the upper layer's receiver on the key
            // picture only.
            let top = receive_vp9(&forward(&packets, LayerFilter::vp9(inter_layer, 1, 0)));
            let expected: Vec<Vec<u8>> = match inter_layer {
                InterLayer::Full => vec![vec![0, 1]; 3],
                _ => vec![vec![0, 1], vec![1], vec![1]],
            };
            assert_eq!(
                top.iter()
                    .map(|u| u.spatial_ids.clone())
                    .collect::<Vec<_>>(),
                expected
            );
            assert!(top.iter().all(|u| u.complete));
        }
    }

    const KEY: [u8; 5] = [0x65, 0x88, 1, 2, 3];
    const INTER: [u8; 5] = [0x41, 0x9a, 1, 2, 3];

    fn h264_packet(ssrc: u32, sequence: u16, timestamp: u32, marker: bool, nal: &[u8]) -> Vec<u8> {
        let mut out = vec![0x80, 0x60 | (u8::from(marker) << 7)];
        out.extend(sequence.to_be_bytes());
        out.extend(timestamp.to_be_bytes());
        out.extend(ssrc.to_be_bytes());
        out.extend(nal);
        out
    }

    /// A receiver 100 one-packet frames into a stream, at sequence number
    /// 20,000 and past the late limit in time.
    fn running_h264_receiver() -> Depacketizer {
        let mut receiver = Depacketizer::new(DepacketizerConfig::new(PayloadFormat::H264));
        for i in 0..100u16 {
            let nal = if i == 0 { &KEY } else { &INTER };
            let time = 5_000_000 + 3000 * u32::from(i);
            receiver
                .push(&h264_packet(1, 20_000 + i, time, true, nal))
                .unwrap();
        }
        while receiver.pop().is_some() {}
        receiver
    }

    #[test]
    fn a_restarted_sender_is_received_at_once() {
        // A new SSRC, and the same SSRC with a new sequence and timestamp.
        for (ssrc, sequence) in [(2, 100), (2, 40_000), (1, 100)] {
            let mut receiver = running_h264_receiver();
            for i in 0..3u16 {
                let nal = if i == 0 { &KEY } else { &INTER };
                let packet = h264_packet(ssrc, sequence + i, 3000 * u32::from(i), true, nal);
                receiver.push(&packet).unwrap();
            }
            receiver.flush();
            let units: Vec<_> = std::iter::from_fn(|| receiver.pop()).collect();
            assert_eq!(units.len(), 3, "ssrc {ssrc}, sequence {sequence}");
            assert!(units[0].key);
            assert!(!receiver.take_keyframe_request(), "it began with a key");
        }
    }

    #[test]
    fn a_restart_without_a_key_asks_for_one() {
        let mut receiver = running_h264_receiver();
        for i in 0..2u16 {
            let packet = h264_packet(2, 100 + i, 3000 * u32::from(i), true, &INTER);
            receiver.push(&packet).unwrap();
        }
        assert!(receiver.take_keyframe_request());
    }

    #[test]
    fn stray_and_very_late_packets_do_not_restart_the_stream() {
        let mut receiver = running_h264_receiver();
        let next =
            |i: u16| h264_packet(1, 20_100 + i, 5_300_000 + 3000 * u32::from(i), true, &INTER);
        receiver.push(&h264_packet(2, 7, 0, true, &KEY)).unwrap();
        receiver.push(&next(0)).unwrap();
        // A burst 150 packets old, late by its timestamps.
        for i in 0..3u16 {
            let time = 4_850_000 + 3000 * u32::from(i);
            receiver
                .push(&h264_packet(1, 19_950 + i, time, true, &INTER))
                .unwrap();
        }
        receiver.push(&next(1)).unwrap();
        assert_eq!(std::iter::from_fn(|| receiver.pop()).count(), 2);
        assert_eq!(receiver.stats().late_packets, 3);
        assert!(!receiver.take_keyframe_request());
    }

    #[test]
    fn a_unit_without_an_end_is_dropped_at_the_limit() {
        let mut receiver = running_h264_receiver();
        for i in 0..20_000u16 {
            let packet = h264_packet(1, 20_100u16.wrapping_add(i), 5_300_000, false, &INTER);
            receiver.push(&packet).unwrap();
        }
        assert!(receiver.take_keyframe_request());
        assert_eq!(receiver.stats().dropped_units, 1);
        assert_eq!(receiver.stats().lost_packets, 20_000);
        // The next key resumes delivery.
        receiver
            .push(&h264_packet(1, 40_100, 5_303_000, true, &KEY))
            .unwrap();
        assert!(receiver.pop().is_some_and(|unit| unit.key));
    }
}
