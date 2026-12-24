//! The decoder's analysis records (feature `analysis`) for pictures of our
//! own streams (the canonical path, `decoder.rs` `decode_slice`): per coding
//! unit (H.266 §7.3.11.5) one coding record, one prediction record and one
//! transform record per transform unit, pushed into [`StreamStats`]. The
//! general path's units are recorded by `decoder_blocks::analysis`. Without
//! the feature these modules and every hook are compiled out, so the decoder
//! contains no analysis code.
//!
//! VVC in the codec-neutral records: `qp` is `QpY`; vectors are in 1/16
//! sample (an affine CU records its first control point); merge and
//! sub-block merge CUs are `Merge` (`Skip` without residual), AMVP and
//! affine AMVP CUs `Inter`, and `mode` holds the merge index or the
//! predictor index (list 0's of a pair); intra `mode` is `IntraPredModeY` (0 planar, 1 DC,
//! angular 2..=66).

use nc_common::stream_stats::{
    BlockRecord, IntraClass, Pred, RecordKind, StreamStats, facts, flags,
};
use nc_encoder::Block;

use crate::contexts::SliceKind;
use crate::intra::{DC, PLANAR};
use crate::motion::{Motion, Mv16};
use crate::syntax::{Coding, Inter, InterSyntax};
use crate::transform_tree::CodedUnits;

/// VVC vectors are in 1/16 sample.
const MV_UNITS_PER_SAMPLE: i64 = 16;
/// `slice_type` facts: intra pictures, and P and B ones alike.
const KEY: i64 = 2;
const INTER: i64 = 0;

/// Start a picture's records with its facts: `slice_qp` is `SliceQpY`,
/// `slice_bytes` the slice data's.
pub(crate) fn picture_facts(s: &mut StreamStats, inter: bool, qp: u32, bytes: usize) {
    s.begin_frame();
    s.fact(facts::MV_UNITS_PER_SAMPLE, MV_UNITS_PER_SAMPLE, 0);
    s.fact("slice_type", if inter { INTER } else { KEY }, 0);
    s.fact("slice_qp", i64::from(qp), 0);
    s.fact("slice_bytes", 0, bytes as u64);
}

/// The neutral class of an `IntraPredModeY`.
pub(crate) fn intra_class(mode: u8) -> IntraClass {
    match mode {
        PLANAR => IntraClass::Planar,
        DC => IntraClass::Dc,
        _ => IntraClass::Angular,
    }
}

/// A vector as `[x, y]`, saturated to the record's range.
pub(crate) fn vector(mv: Mv16) -> [i16; 2] {
    let clamp = |v: i32| v.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
    [clamp(mv.x), clamp(mv.y)]
}

/// A record of `kind` placed on `block`.
fn placed(kind: RecordKind, block: &Block, qp: u32) -> BlockRecord {
    BlockRecord {
        kind,
        x: block.x as u16,
        y: block.y as u16,
        w: 1 << block.log2_width,
        h: 1 << block.log2_height,
        qp: qp as i16,
        ..BlockRecord::default()
    }
}

/// The reference index and vector per list of a CU in a `kind` slice; -1 marks an
/// unused list. In a B slice `Inter::ref_idx` is the list, each of one active entry.
fn motion_per_list(kind: SliceKind, inter: &Inter) -> ([i8; 2], [[i16; 2]; 2]) {
    let single = |mv| match (kind, inter.ref_idx) {
        (SliceKind::Bi, 0) => ([0, -1], [vector(mv), [0, 0]]),
        (SliceKind::Bi, _) => ([-1, 0], [[0, 0], vector(mv)]),
        (_, index) => ([index as i8, -1], [vector(mv), [0, 0]]),
    };
    match inter.motion {
        Motion::Vector(mv) => single(mv),
        Motion::Affine(model) => single(model.cp[0]),
        Motion::Pair(mvs) => ([0, 0], mvs.map(vector)),
    }
}

/// The records of one coding unit of our own streams, in a `kind` slice: `coding`
/// its syntax, `qp` its `QpY`, `units` its transform units.
pub(crate) fn coding_unit(
    s: &mut StreamStats,
    kind: SliceKind,
    block: &Block,
    coding: &Coding,
    qp: u32,
    units: &CodedUnits,
) {
    let coded = units.any();
    let (pred, mode, (ref_idx, mv)) = match &coding.inter {
        None => (Pred::Intra, coding.intra_mode, ([-1; 2], [[0; 2]; 2])),
        Some(inter) => {
            let (explicit, index) = match inter.syntax {
                InterSyntax::Merge(index) | InterSyntax::SubblockMerge(index) => (false, index),
                InterSyntax::AffineAmvp { mvp, .. } | InterSyntax::Amvp { mvp, .. } => (true, mvp),
                InterSyntax::PairAmvp { mvp, .. } => (true, mvp[0]),
            };
            let pred = match (explicit, coded) {
                (true, _) => Pred::Inter,
                (false, true) => Pred::Merge,
                (false, false) => Pred::Skip,
            };
            (pred, index as u8, motion_per_list(kind, inter))
        }
    };
    let mut coded_flags = 0;
    for (_, planes) in units.as_slice() {
        for (plane, &plane_coded) in planes.iter().enumerate() {
            if plane_coded {
                coded_flags |= 1 << plane;
            }
        }
    }
    if coding.qp_delta.is_some() {
        coded_flags |= flags::QP_DELTA_CODED;
    }
    s.push(BlockRecord {
        pred,
        flags: coded_flags,
        qp_delta: coding.qp_delta.unwrap_or(0) as i8,
        ..placed(RecordKind::Coding, block, qp)
    });
    let intra = pred == Pred::Intra;
    s.push(BlockRecord {
        pred,
        mode,
        mode2: if intra { coding.chroma_mode } else { 0 },
        class: if intra { intra_class(mode) as u8 } else { 0 },
        flags: if ref_idx.contains(&-1) { 0 } else { flags::BI },
        ref_idx,
        mv,
        ..placed(RecordKind::Prediction, block, qp)
    });
    let residual_of = if intra { Pred::Intra } else { Pred::Inter };
    for (unit, planes) in units.as_slice() {
        s.push(BlockRecord {
            pred: residual_of,
            flags: u8::from(planes[0]) * flags::CODED_Y,
            ..placed(RecordKind::Transform, unit, qp)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shape_tests::{config, shearing};
    use crate::{Decoder, VvcBackend};
    use nc_common::RawFrame;
    use nc_encoder::{EncodedFrame, Encoder, TemporalPattern};

    const FRAMES: usize = 25;

    /// `record` as both paths tell it: the general path resolves no CU's QP
    /// and no tree depth is known here, and it flags a coded CU, not its planes.
    fn comparable(record: &BlockRecord) -> BlockRecord {
        let coded = flags::CODED_Y | flags::CODED_CB | flags::CODED_CR;
        let any_coded = u8::from(record.flags & coded != 0) * flags::CODED_Y;
        BlockRecord {
            depth: 0,
            qp: 0,
            qp_delta: 0,
            flags: record.flags & flags::BI | any_coded,
            ..*record
        }
    }

    fn cu_records(s: &StreamStats) -> Vec<BlockRecord> {
        let of_cu = |r: &&BlockRecord| r.kind != RecordKind::Transform;
        s.records().iter().filter(of_cu).map(comparable).collect()
    }

    /// The records of the picture `encoder` coded last, from its own syntax, checked
    /// against those of the general path, which decodes `frame`. Returned.
    fn check(
        encoder: &Encoder<VvcBackend>,
        decoder: &mut Decoder,
        frame: &EncodedFrame,
    ) -> Vec<BlockRecord> {
        let (kind, codings) = encoder.backend().coded_units();
        let mut own = StreamStats::default();
        picture_facts(&mut own, kind != SliceKind::Intra, 0, 0);
        for (coding, units) in codings {
            coding_unit(&mut own, kind, &coding.cu, coding, 0, &units);
        }
        for unit in nc_common::decode::annex_b_units(&frame.data).unwrap() {
            decoder.push_nal(unit).unwrap();
        }
        let general = decoder.stats().unwrap();
        let input = frame.metadata.input;
        let slice_type = |s: &StreamStats| s.frames.last().unwrap().tallies["slice_type"].clone();
        own.finish();
        assert_eq!(slice_type(&own), slice_type(general), "input {input}");
        let (own, general) = (cu_records(&own), cu_records(general));
        assert_eq!(own.len(), general.len(), "input {input}");
        for (ours, theirs) in own.iter().zip(&general) {
            assert_eq!(ours, theirs, "input {input}");
        }
        own
    }

    /// The records of a stream in pairs, coded with `debug.random_decisions` at
    /// `random`, each picture checked.
    fn checked_records(random: f32) -> Vec<BlockRecord> {
        let params = [
            ("structure.delay_frames", 1.),
            (
                "structure.pattern",
                f32::from(TemporalPattern::Pairs.code()),
            ),
            ("debug.random_decisions", random),
        ];
        let mut encoder = Encoder::<VvcBackend>::new_delayed(config(1., &params)).unwrap();
        let mut decoder = Decoder::new();
        decoder.collect_stats(StreamStats::default());
        let mut records = Vec::new();
        for input in 0..FRAMES {
            let raw = shearing(input);
            let first = encoder.encode_delayed(&RawFrame::from_picture(&raw), None);
            if let Some(frame) = first.unwrap() {
                records.extend(check(&encoder, &mut decoder, &frame));
            }
            if let Some(frame) = encoder.encode_waiting() {
                records.extend(check(&encoder, &mut decoder, &frame));
            }
        }
        records
    }

    /// Vectors and reference indices of list 0, list 1 and both, merged and coded,
    /// are recorded as the general path derives them. Random decisions reach
    /// the pairs with coded vectors.
    #[test]
    fn records_of_b_slices_are_the_general_paths() {
        let mut records = checked_records(0.);
        records.extend(checked_records(1.));
        for lists in [[0, -1], [-1, 0], [0, 0]] {
            for explicit in [true, false] {
                let used = |r: &BlockRecord| {
                    r.kind == RecordKind::Prediction
                        && r.ref_idx == lists
                        && (r.pred == Pred::Inter) == explicit
                };
                assert!(records.iter().any(used), "{lists:?}, AMVP {explicit}");
            }
        }
    }
}
