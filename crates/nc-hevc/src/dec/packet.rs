//! What an access unit's headers say without decoding it (NAL unit types,
//! temporal sub-layers, the parameter sets' sizes).

use std::collections::BTreeMap;

use nc_common::decode::{BitReader, DecodeError, unescape_rbsp};
use nc_common::{ChromaSampling, Droppable, PacketFacts, PacketInfo, Start, StreamFacts};

use super::core::HEAD_BYTES;
use super::params::{MAX_PPS, MAX_SPS, Sps};
use super::slice::{self, nal};

/// `forbidden_zero_bit`, in the header's first byte.
const FORBIDDEN_ZERO_BIT: u8 = 0x80;
/// The highest type of the pictures that are no IRAP pictures; those after it
/// are reserved up to the first IRAP type.
const LAST_LEADING: u8 = nal::RASL_R;

/// What later packets need to know of an SPS.
#[derive(Debug, Clone, Copy)]
struct Sequence {
    facts: StreamFacts,
    /// The highest `TemporalId` its pictures may have.
    top_sub_layer: u8,
}

/// Reads the facts about HEVC packets ([`PacketFacts`]).
#[derive(Debug, Default)]
pub struct PacketParser {
    sequences: BTreeMap<usize, Sequence>,
    /// The SPS each PPS names.
    pictures: BTreeMap<usize, usize>,
}

impl PacketParser {
    fn sequence_parameters(&mut self, payload: &[u8]) {
        match unescape_rbsp(payload).and_then(|rbsp| Sps::parse(&rbsp)) {
            Ok((id, sps)) => {
                let [left, right, top, bottom] = sps.crop;
                let width = sps.width.checked_sub(left + right);
                let height = sps.height.checked_sub(top + bottom);
                let sequence = Sequence {
                    facts: StreamFacts {
                        size: width.zip(height),
                        bits: Some(sps.depths.luma.bits() as u8),
                        chroma: Some(ChromaSampling::from(sps.chroma)),
                        ..StreamFacts::default()
                    }
                    .with_signal(sps.signal),
                    top_sub_layer: sps.max_sub_layers as u8 - 1,
                };
                self.sequences.insert(id, sequence);
            }
            // Whichever it replaces no longer holds.
            Err(_) => self.sequences.clear(),
        }
    }

    fn picture_parameters(&mut self, payload: &[u8]) {
        let ids = || -> Result<(usize, usize), DecodeError> {
            let rbsp = unescape_rbsp(payload)?;
            let mut r = BitReader::new(&rbsp);
            Ok((r.read_ue()? as usize, r.read_ue()? as usize))
        };
        match ids() {
            Ok((id, sequence)) if id < MAX_PPS && sequence < MAX_SPS => {
                self.pictures.insert(id, sequence);
            }
            _ => self.pictures.clear(),
        }
    }

    /// The sequence of the picture a slice segment NAL unit belongs to.
    fn sequence(&self, unit: &[u8], nal_type: u8) -> Option<Sequence> {
        let head = unescape_rbsp(&unit[2..unit.len().min(HEAD_BYTES)]).ok()?;
        let (_, pps) = slice::first_and_pps(&head, nal_type).ok()?;
        self.sequences.get(self.pictures.get(&pps)?).copied()
    }
}

/// Whether a picture may be left out. No picture of its own sub-layer refers to
/// a sub-layer non-reference one (the even types, Table 7-1), but those of
/// higher sub-layers may (§7.4.2.2), so it must be in the highest.
fn droppable(nal_type: u8, temporal_id: u8, sequence: Option<Sequence>) -> Droppable {
    if nal_type > LAST_LEADING || nal_type % 2 == 1 {
        return Droppable::No;
    }
    match sequence {
        Some(sequence) if temporal_id >= sequence.top_sub_layer => Droppable::Yes,
        _ => Droppable::Unknown,
    }
}

impl PacketFacts for PacketParser {
    fn read(&mut self, units: &[&[u8]]) -> Result<PacketInfo, DecodeError> {
        let mut info = PacketInfo::EMPTY;
        for unit in units {
            let [first, second, payload @ ..] = *unit else {
                return Err(DecodeError::Truncated);
            };
            if first & FORBIDDEN_ZERO_BIT != 0 {
                return Err(DecodeError::Malformed("forbidden_zero_bit"));
            }
            let nal_type = (first >> 1) & 63;
            let layer = ((first & 1) << 5) | (second >> 3);
            let temporal_id = (second & 7)
                .checked_sub(1)
                .ok_or(DecodeError::Malformed("nuh_temporal_id_plus1"))?;
            // As in `Decoder`: the base layer's units, without reserved ones.
            if layer != 0 {
                continue;
            }
            match nal_type {
                nal::SPS => {
                    self.sequence_parameters(payload);
                    info.droppable = Droppable::No;
                }
                nal::PPS => {
                    self.picture_parameters(payload);
                    info.droppable = Droppable::No;
                }
                // What follows starts a new sequence because of it.
                nal::EOS | nal::EOB => info.droppable = Droppable::No,
                0..=LAST_LEADING | nal::BLA_W_LP..=nal::CRA => {
                    let sequence = self.sequence(unit, nal_type);
                    let picture = droppable(nal_type, temporal_id, sequence);
                    info.droppable = info.droppable.and(picture);
                    info.size = info.size.or(sequence.and_then(|s| s.facts.size));
                    match nal_type {
                        nal::BLA_W_LP..=nal::IDR_N_LP => info.start = Start::Key,
                        nal::CRA => info.start = Start::OpenGop,
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        Ok(info)
    }

    fn stream(&self) -> StreamFacts {
        StreamFacts::agreed(self.sequences.values().map(|sequence| sequence.facts))
    }
}
