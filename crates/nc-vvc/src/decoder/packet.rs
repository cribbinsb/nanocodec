//! What an access unit's headers say without decoding it (NAL unit types, the
//! first fields of picture headers, the parameter sets' sizes).

use std::collections::BTreeMap;

use nc_common::decode::{DecodeError, Result, unescape_rbsp};
use nc_common::{ChromaSampling, Droppable, PacketFacts, PacketInfo, Start, StreamFacts};

use super::general::CRA_NUT;
use super::layers::{LayerFilter, VPS_NUT};
use super::{EOB_NUT, EOS_NUT, FIRST_NON_VCL_NUT, PH_NUT};
use crate::decoder_headers::{PictureHeader, PictureParameters, Reader, Sequence};
use crate::decoder_metadata::{PREFIX_SEI, validate};
use crate::headers::{IDR_N_LP, PPS_NUT, SPS_NUT};

/// `nal_unit_type` of IDR pictures that may have leading ones (Table 5).
const IDR_W_RADL: u8 = 7;
/// `nal_unit_type` of APSs that follow their picture.
pub(super) const SUFFIX_APS_NUT: u8 = 18;
/// Bytes of a slice or picture header NAL unit that hold its fields up to
/// `ph_pic_parameter_set_id`: the two-byte header, then at most 5 flags and a
/// 13-bit code, with room for an emulation prevention byte.
const HEAD_BYTES: usize = 8;

/// The picture header fields a slice belongs to: `ph_pic_parameter_set_id` and
/// `ph_non_ref_pic_flag`.
type PictureFields = (u8, bool);

/// Reads the facts about VVC packets ([`PacketFacts`]).
#[derive(Debug, Default)]
pub struct PacketParser {
    layers: LayerFilter,
    sequences: BTreeMap<u8, Sequence>,
    /// The PPSs seen, whose syntax depends on the SPS they name.
    pictures: BTreeMap<u8, Vec<u8>>,
}

impl PacketParser {
    fn sequence_parameters(&mut self, payload: &[u8]) {
        match unescape_rbsp(payload).and_then(|rbsp| Sequence::parse(&rbsp)) {
            Ok(sequence) => {
                self.sequences.insert(sequence.id, sequence);
            }
            // Whichever it replaces no longer holds.
            Err(_) => self.sequences.clear(),
        }
    }

    fn picture_parameters(&mut self, payload: &[u8]) -> Result<()> {
        let rbsp = unescape_rbsp(payload)?;
        // pps_pic_parameter_set_id u(6).
        let id = rbsp.first().ok_or(DecodeError::Truncated)? >> 2;
        self.pictures.insert(id, rbsp);
        Ok(())
    }

    /// The visible size pictures of PPS `id` have, and its SPS.
    fn picture(&self, id: u8) -> Option<((usize, usize), &Sequence)> {
        let rbsp = self.pictures.get(&id)?;
        let [first, second, ..] = **rbsp else {
            return None;
        };
        // pps_pic_parameter_set_id u(6), then pps_seq_parameter_set_id u(4).
        let sequence = self.sequences.get(&((first & 3) << 2 | second >> 6))?;
        let size = PictureParameters::visible_size(rbsp, sequence).ok()?;
        Some((size, sequence))
    }
}

/// The picture header at the start of slice `unit`, if it embeds one.
fn embedded(unit: &[u8]) -> Result<Option<PictureFields>> {
    let rbsp = unescape_rbsp(&unit[2..unit.len().min(HEAD_BYTES)])?;
    if PictureHeader::embedded(&rbsp)? {
        PictureHeader::peek(Reader::after_flag(&rbsp)?).map(Some)
    } else {
        Ok(None)
    }
}

/// Whether the access unit `units` is one no later picture depends on: a frame
/// marked `ph_non_ref_pic_flag` (no anchor of a later POC either, §8.3.1), with
/// no parameter set. A field is not: the other one of its frame may come in a
/// packet that is wanted.
pub(super) fn leaves_nothing(units: &[&[u8]], layers: &LayerFilter) -> bool {
    let field = |unit: &&[u8]| {
        unit.len() > 2
            && unit[1] >> 3 == PREFIX_SEI
            && !matches!(
                unescape_rbsp(&unit[2..]).and_then(|rbsp| validate(PREFIX_SEI, &rbsp)),
                Ok(None)
            )
    };
    let mut parser = PacketParser {
        layers: layers.clone(),
        ..PacketParser::default()
    };
    parser
        .read(units)
        .is_ok_and(|info| info.droppable == Droppable::Yes)
        && !units.iter().any(field)
}

fn start(nal_type: u8) -> Start {
    match nal_type {
        IDR_W_RADL | IDR_N_LP => Start::Key,
        CRA_NUT => Start::OpenGop,
        _ => Start::No,
    }
}

impl PacketFacts for PacketParser {
    fn read(&mut self, units: &[&[u8]]) -> Result<PacketInfo> {
        let mut info = PacketInfo::EMPTY;
        let mut picture = None;
        let mut starts = None;
        // The picture is one field of a frame, which comes out whole.
        let mut is_field = false;
        for unit in units {
            // As in `Decoder`: one layer's units, without reserved ones.
            if !self.layers.keeps(unit)? {
                continue;
            }
            let nal_type = unit[1] >> 3;
            match nal_type {
                SPS_NUT => self.sequence_parameters(&unit[2..]),
                PPS_NUT => self.picture_parameters(&unit[2..])?,
                PREFIX_SEI => {
                    // As in `Decoder`, which refuses a damaged one.
                    is_field |= validate(nal_type, &unescape_rbsp(&unit[2..])?)?.is_some();
                }
                PH_NUT => {
                    let head = unescape_rbsp(&unit[2..unit.len().min(HEAD_BYTES)])?;
                    picture = Some(PictureHeader::peek(Reader::new(&head))?);
                }
                0..FIRST_NON_VCL_NUT => {
                    picture = embedded(unit)?.or(picture);
                    // Subpictures may differ in type
                    // (pps_mixed_nalu_types_in_pic_flag): that is no start.
                    let slice = start(nal_type);
                    let all = *starts.get_or_insert(slice);
                    info.start = if all == slice { slice } else { Start::No };
                    starts = Some(info.start);
                    let droppable = match picture {
                        Some((_, true)) => Droppable::Yes,
                        Some((_, false)) => Droppable::No,
                        None => Droppable::Unknown,
                    };
                    info.droppable = info.droppable.and(droppable);
                    info.size = info.size.or_else(|| Some(self.picture(picture?.0)?.0));
                }
                _ => {}
            }
            // Parameter sets, and the ends of a sequence, matter to what follows.
            if matches!(nal_type, VPS_NUT..=SUFFIX_APS_NUT | EOS_NUT | EOB_NUT) {
                info.droppable = Droppable::No;
            }
        }
        if picture.is_some() && starts.is_none() {
            // A picture header alone: its slices need it.
            info.droppable = Droppable::No;
        }
        if is_field {
            info.size = info.size.map(|(width, height)| (width, 2 * height));
        }
        Ok(info)
    }

    fn stream(&self) -> StreamFacts {
        StreamFacts::agreed(self.pictures.keys().filter_map(|&id| {
            let (size, sequence) = self.picture(id)?;
            let facts = StreamFacts {
                size: Some(size),
                bits: Some(sequence.depth.bits() as u8),
                chroma: Some(ChromaSampling::from(
                    sequence.chroma.then_some(sequence.format),
                )),
                ..StreamFacts::default()
            };
            Some(facts.with_signal(sequence.signal))
        }))
    }
}
