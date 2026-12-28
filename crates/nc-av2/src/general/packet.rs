//! What a temporal unit's headers say without decoding it (OBU types,
//! `refresh_frame_flags`, the sequence's size and conformance window).

use nc_common::decode::{BitReader, Result};
use nc_common::{Droppable, FrameFacts, FrameTally, PacketFacts, PacketInfo, Start};

use super::decoder::other_obu;
use super::frame_header::{Context, obu_type, outline};
use super::multi_frame_header::{self, MultiFrameHeaders};
use super::sequence::{self, SequenceHeader};
use crate::obu::{self, Obu};

/// Reads the facts about AV2 packets ([`PacketFacts`]).
#[derive(Debug, Default)]
pub struct PacketParser {
    sequence: Option<SequenceHeader>,
    multi_frame_headers: MultiFrameHeaders,
}

impl PacketParser {
    /// The facts about the frame of `obu`, whose header starts at `bits`.
    fn frame(&self, obu: &Obu<'_>, bits: &mut BitReader<'_>) -> FrameFacts {
        let kind = obu.header.obu_type;
        let start = match kind {
            obu_type::CLOSED_LOOP_KEY => Start::Key,
            obu_type::OPEN_LOOP_KEY => Start::OpenGop,
            _ => Start::No,
        };
        let outline = self.sequence.as_ref().and_then(|sequence| {
            let context = Context {
                sequence,
                slots: &[],
                obu_type: kind,
                temporal_layer: obu.header.temporal_id,
                embedded_layer: obu.header.embedded_id,
                multi_frame_headers: &self.multi_frame_headers,
            };
            outline(&context, bits).ok()?
        });
        let Some(frame) = outline else {
            return FrameFacts {
                start,
                ..FrameFacts::UNKNOWN
            };
        };
        FrameFacts {
            start,
            // Everything a frame leaves is in the slots.
            droppable: if frame.refresh == 0 {
                Droppable::Yes
            } else {
                Droppable::No
            },
            shown: frame.shown,
            size: frame.size.and_then(|size| self.visible(size)),
        }
    }

    /// `size` inside the sequence's conformance window.
    fn visible(&self, (width, height): (u32, u32)) -> Option<(usize, usize)> {
        let crop = self.sequence.as_ref()?.crop.unwrap_or_default();
        let width = width.checked_sub(crop.left.checked_add(crop.right)?)?;
        let height = height.checked_sub(crop.top.checked_add(crop.bottom)?)?;
        Some((width as usize, height as usize))
    }
}

/// Whether an OBU of `kind`, not a frame, sets nothing for later frames.
fn is_passing(kind: u8) -> bool {
    matches!(
        kind,
        other_obu::TEMPORAL_DELIMITER
            | other_obu::METADATA
            | other_obu::METADATA_GROUP
            | other_obu::BUFFER_REMOVAL_TIMING
            | other_obu::PADDING
    )
}

impl PacketFacts for PacketParser {
    fn read(&mut self, units: &[&[u8]]) -> Result<PacketInfo> {
        let mut tally = FrameTally::default();
        for unit in units {
            let mut rest = *unit;
            while !rest.is_empty() {
                let (obu, after) = obu::parse(rest)?;
                rest = after;
                let kind = obu.header.obu_type;
                if obu_type::is_frame(kind) {
                    let mut bits = BitReader::new(obu.payload);
                    // `is_first_tile_group`: a later one belongs to the same
                    // frame.
                    if obu_type::is_header_only(kind) || bits.read_bit()? {
                        tally.add(self.frame(&obu, &mut bits));
                    }
                    continue;
                }
                if !is_passing(kind) {
                    tally.keep();
                }
                match kind {
                    other_obu::SEQUENCE_HEADER => {
                        self.sequence = sequence::parse(obu.payload).ok();
                    }
                    other_obu::MULTI_FRAME_HEADER => {
                        let headers = &mut self.multi_frame_headers;
                        if multi_frame_header::parse(obu.payload, headers).is_err() {
                            // Whichever it replaces no longer holds.
                            *headers = MultiFrameHeaders::default();
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(tally.info())
    }
}
