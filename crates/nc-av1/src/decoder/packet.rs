//! What a temporal unit's headers say without decoding it (AV1 §7.6: key frame
//! and delayed random access points; `refresh_frame_flags`).

use nc_common::decode::{BitReader, Result};
use nc_common::{ChromaSampling, Droppable, FrameFacts, FrameTally, PacketFacts};
use nc_common::{PacketInfo, Start, StreamFacts};

use super::frame_header::{self, FrameType, LayerIds, Outline};
use super::obu::{self, OBU_FRAME, OBU_FRAME_HEADER, OBU_SEQUENCE_HEADER};
use super::sequence::{self, Sequence};

/// Reads the facts about AV1 packets ([`PacketFacts`]).
#[derive(Debug, Default)]
pub struct PacketParser {
    sequence: Option<Sequence>,
}

/// Whether decoding can begin at a temporal unit whose first frame is `first`,
/// with a sequence header in the unit or not.
fn start(first: Outline, has_sequence: bool) -> Start {
    match (first.frame_type, first.show_frame) {
        (FrameType::Key, true) => Start::Key,
        // A delayed random access point (§7.6.3): frames shown before the key
        // frame is may need earlier ones. Without the sequence header the
        // stream marks none.
        (FrameType::Key, false) if has_sequence => Start::OpenGop,
        _ => Start::No,
    }
}

impl PacketParser {
    /// The facts about the frame whose header starts `payload`.
    fn frame(&self, payload: &[u8], layer: LayerIds, has_sequence: bool) -> FrameFacts {
        let Some(sequence) = &self.sequence else {
            return FrameFacts::UNKNOWN;
        };
        match frame_header::outline(&mut BitReader::new(payload), sequence, layer) {
            Ok(Some(frame)) => FrameFacts {
                start: start(frame, has_sequence),
                // Everything a frame leaves is in the slots.
                droppable: if frame.refresh_frame_flags == 0 {
                    Droppable::Yes
                } else {
                    Droppable::No
                },
                shown: frame.show_frame,
                size: frame.size,
            },
            // Showing a key frame refreshes every slot, and which frame it is
            // only the slot knows.
            Ok(None) => FrameFacts {
                start: Start::No,
                ..FrameFacts::UNKNOWN
            },
            Err(_) => FrameFacts::UNKNOWN,
        }
    }
}

impl PacketFacts for PacketParser {
    fn read(&mut self, units: &[&[u8]]) -> Result<PacketInfo> {
        let mut tally = FrameTally::default();
        let mut has_sequence = false;
        for unit in units {
            for obu in obu::split(unit)? {
                match obu.kind {
                    OBU_SEQUENCE_HEADER => {
                        self.sequence = sequence::parse(obu.payload).ok();
                        has_sequence = true;
                        tally.keep();
                    }
                    OBU_FRAME | OBU_FRAME_HEADER => {
                        tally.add(self.frame(obu.payload, obu.layer, has_sequence));
                    }
                    _ => {}
                }
            }
        }
        Ok(tally.info())
    }

    fn stream(&self) -> StreamFacts {
        StreamFacts::agreed(self.sequence.map(|sequence| StreamFacts {
            size: Some((sequence.max_frame_width, sequence.max_frame_height)),
            pixel_shape: None,
            full_range: Some(sequence.colour.full_range),
            colour: sequence.colour.description,
            bits: Some(sequence.bit_depth.bits() as u8),
            chroma: Some(ChromaSampling::from(
                (!sequence.mono_chrome).then_some(sequence.chroma_format),
            )),
        }))
    }
}
