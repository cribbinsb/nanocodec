//! Affine PROF reference padding; interpolation and refinement use shared DSP.
use super::{
    inter_prediction::{combine, precision},
    motion::Motion,
};
use nc_common::{Picture, PlaneIndex};
use nc_dsp::Dsp;

pub(super) fn predict(
    dsp: &Dsp,
    references: [&[&Picture]; 2],
    motion: Motion,
    fields: [Option<crate::affine::Field>; 2],
    position: (usize, usize),
    out: &mut [u8; 16],
) {
    let mut samples = [[0i16; 16]; 2];
    for list in 0..2 {
        let Some(vector) = motion.lists[list] else {
            continue;
        };
        let reference = references[list][usize::from(vector.reference)].plane(PlaneIndex::Y);
        precision(
            dsp,
            reference,
            position,
            (4, 4),
            vector.vector,
            (true, false, true),
            &mut samples[list],
        );
        let Some(corrections) = fields[list].and_then(|f| f.refinement()) else {
            continue;
        };
        let view = reference.view();
        let (x, y) = (
            position.0 as i32 + (vector.vector.x >> 4),
            position.1 as i32 + (vector.vector.y >> 4),
        );
        let (dx, dy) = ((vector.vector.x & 15) >> 3, (vector.vector.y & 15) >> 3);
        let mut padded = std::array::from_fn(|i| {
            let sx = (x + dx + (i % 6) as i32 - 1).clamp(0, view.width() as i32 - 1) as usize;
            let sy = (y + dy + (i / 6) as i32 - 1).clamp(0, view.height() as i32 - 1) as usize;
            i16::from(view.row(sy)[sx]) << 6
        });
        for row in 0..4 {
            padded[(row + 1) * 6 + 1..(row + 1) * 6 + 5]
                .copy_from_slice(&samples[list][row * 4..row * 4 + 4]);
        }
        dsp.vvc_prof_refine(&padded, &corrections, &mut samples[list]);
    }
    combine(dsp, motion, &samples[0], &samples[1], (4, 4), out);
}

/// Reject only pictures that actually require an unimplemented refinement.
/// Same-direction bi-prediction does not use BDOF or DMVR (§8.5.6).
pub(crate) fn validate_refinement(
    units: &[super::Unit],
    header: &super::SliceHeader,
    poc: i32,
    references: [&[i32]; 2],
) -> super::Result<()> {
    if header.picture.motion.bdof_disabled && header.picture.motion.dmvr_disabled {
        return Ok(());
    }
    for unit in units {
        if unit.node.width < 8
            || unit.node.height < 8
            || unit.node.width * unit.node.height < 128
            || unit.affine_models.iter().any(Option::is_some)
            || !unit.subblocks.is_empty()
            || matches!(
                unit.inter,
                Some(super::Inter::Ciip(_) | super::Inter::Geometric { .. })
            )
        {
            continue;
        }
        let Some(motion) = unit.motion else {
            continue;
        };
        let [Some(first), Some(second)] = motion.lists else {
            continue;
        };
        if motion.weight == 0
            && poc - references[0][usize::from(first.reference)]
                == references[1][usize::from(second.reference)] - poc
        {
            return Err(super::DecodeError::Unsupported(
                "VVC BDOF/DMVR reconstruction",
            ));
        }
    }
    Ok(())
}
