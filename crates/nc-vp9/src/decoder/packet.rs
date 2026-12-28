//! What a frame's or superframe's headers say without decoding it.
//!
//! No VP9 frame is known to be droppable: even one that refreshes no slot and
//! saves no probabilities leaves its motion vectors, segment map and loop
//! filter deltas to the next frame (§7.2, `UsePrevFrameMvs`), whose header says
//! whether it uses them.

use nc_common::decode::Result;
use nc_common::{Droppable, FrameFacts, FrameTally, PacketFacts, PacketInfo, Start};

use super::header::outline;
use crate::superframe::split_superframe;

/// Reads the facts about VP9 packets ([`PacketFacts`]).
#[derive(Debug, Default)]
pub struct PacketParser;

/// The facts about the frame at the start of `data`.
fn frame_facts(data: &[u8]) -> FrameFacts {
    let Ok(frame) = outline(data) else {
        return FrameFacts::UNKNOWN;
    };
    FrameFacts {
        start: if frame.key { Start::Key } else { Start::No },
        droppable: if frame.refresh != 0 || frame.refresh_context {
            Droppable::No
        } else {
            Droppable::Unknown
        },
        shown: frame.show_frame,
        size: frame.size,
    }
}

impl PacketFacts for PacketParser {
    fn read(&mut self, units: &[&[u8]]) -> Result<PacketInfo> {
        let mut tally = FrameTally::default();
        for unit in units {
            for frame in split_superframe(unit).unwrap_or_else(|| vec![unit]) {
                tally.add(frame_facts(frame));
            }
        }
        Ok(tally.info())
    }
}
