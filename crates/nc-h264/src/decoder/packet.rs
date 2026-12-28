//! What an access unit's headers say without decoding it (NAL unit types,
//! `nal_ref_idc`, the parameter sets' sizes).
//!
//! An I picture that is no IDR picture promises nothing about references across
//! it, unless a recovery point SEI message (§D.2.8) goes with it that says the
//! pictures are right from there on in output order.

use std::collections::BTreeMap;

use nc_common::decode::{DecodeError, Result, unescape_rbsp};
use nc_common::{Droppable, PacketFacts, PacketInfo, Start, StreamFacts};

use super::pps::MAX_PPS_ID;
use super::reader::Reader;
use super::sei::is_exact_recovery_point;
use super::slice::parse_head;
use super::sps::{self, MAX_SPS_ID};
use super::{
    FORBIDDEN_ZERO_BIT, NAL_IDR_SLICE, NAL_PARTITION_A, NAL_PARTITION_C, NAL_PPS, NAL_REF_IDC_MASK,
    NAL_REF_IDC_SHIFT, NAL_SEI, NAL_SLICE, NAL_SPS, NAL_TYPE_MASK,
};

/// Bytes of a slice that hold its header up to `pic_parameter_set_id`: three
/// `ue(v)` codes, of at most 63, 7 and 17 bits, and their escapes.
const SLICE_HEAD_BYTES: usize = 20;

/// Reads the facts about H.264 packets ([`PacketFacts`]).
#[derive(Debug, Default)]
pub struct PacketParser {
    /// What each SPS says.
    streams: BTreeMap<u32, StreamFacts>,
    /// The SPS each PPS names.
    sequences: BTreeMap<u32, u32>,
}

impl PacketParser {
    fn sequence_parameters(&mut self, payload: &[u8]) {
        match unescape_rbsp(payload).and_then(|rbsp| sps::parse(&rbsp)) {
            Ok(sps) => {
                self.streams.insert(sps.id, sps.facts());
            }
            // Whichever it replaces no longer holds.
            Err(_) => self.streams.clear(),
        }
    }

    fn picture_parameters(&mut self, payload: &[u8]) {
        let ids = || -> Result<(u32, u32)> {
            let rbsp = unescape_rbsp(payload)?;
            let mut r = Reader::new(&rbsp);
            Ok((
                r.ue_max(MAX_PPS_ID, "pic_parameter_set_id")?,
                r.ue_max(MAX_SPS_ID, "seq_parameter_set_id")?,
            ))
        };
        match ids() {
            Ok((id, sequence)) => {
                self.sequences.insert(id, sequence);
            }
            Err(_) => self.sequences.clear(),
        }
    }

    /// The size of the pictures of PPS `id`.
    fn size(&self, id: u32) -> Option<(usize, usize)> {
        self.streams.get(self.sequences.get(&id)?)?.size
    }
}

impl PacketFacts for PacketParser {
    fn read(&mut self, units: &[&[u8]]) -> Result<PacketInfo> {
        let mut info = PacketInfo::EMPTY;
        // As in `Decoder`: a sequence can begin at an I picture later ones may
        // predict from, with an exact recovery point.
        let mut exact_recovery = false;
        let mut is_reference = false;
        let mut all_intra = None;
        for unit in units {
            let (&header, payload) = unit.split_first().ok_or(DecodeError::Truncated)?;
            if header & FORBIDDEN_ZERO_BIT != 0 {
                return Err(DecodeError::Malformed("forbidden_zero_bit"));
            }
            match header & NAL_TYPE_MASK {
                NAL_SPS => {
                    self.sequence_parameters(payload);
                    info.droppable = Droppable::No;
                }
                NAL_PPS => {
                    self.picture_parameters(payload);
                    info.droppable = Droppable::No;
                }
                kind @ NAL_SLICE..=NAL_IDR_SLICE => {
                    if (header >> NAL_REF_IDC_SHIFT) & NAL_REF_IDC_MASK != 0 {
                        is_reference = true;
                        info.droppable = Droppable::No;
                    }
                    if kind == NAL_IDR_SLICE {
                        info.start = Start::Key;
                    }
                    // Partitions B and C name no parameter set.
                    if !(NAL_PARTITION_A + 1..=NAL_PARTITION_C).contains(&kind) {
                        let head = &payload[..payload.len().min(SLICE_HEAD_BYTES)];
                        let head = unescape_rbsp(head).and_then(|head| parse_head(&head));
                        let intra = head.as_ref().is_ok_and(|&(intra, _)| intra);
                        all_intra = Some(intra && all_intra.unwrap_or(true));
                        let size = head.ok().and_then(|(_, pps_id)| self.size(pps_id));
                        info.size = info.size.or(size);
                    }
                }
                NAL_SEI => {
                    let rbsp = unescape_rbsp(payload).unwrap_or_default();
                    exact_recovery |= is_exact_recovery_point(&rbsp);
                }
                // As in `Decoder`: units that do not affect the primary pictures.
                _ => {}
            }
        }
        if info.start == Start::No && exact_recovery && is_reference && all_intra == Some(true) {
            info.start = Start::OpenGop;
        }
        Ok(info)
    }

    fn stream(&self) -> StreamFacts {
        StreamFacts::agreed(self.streams.values().copied())
    }
}
