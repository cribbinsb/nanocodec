//! General intra reconstruction into shared pictures with shared DSP prediction.
use super::{
    Sequence, Unit, cclm,
    references::{Availability, References},
};
use nc_common::{
    Picture, PlaneIndex,
    decode::{DecodeError, Result},
};
use nc_dsp::{Dsp, VvcIntraMode};

pub(crate) fn reconstruct(
    units: &[Unit],
    sequence: &Sequence,
    dimensions: [usize; 2],
    joint_sign: bool,
    dsp: &Dsp,
) -> Result<Picture> {
    let mut picture = Picture::new(dimensions[0], dimensions[1], 0)
        .map_err(|_| DecodeError::Malformed("VVC picture dimensions"))?;
    let mut available = Availability::new(dimensions);
    for unit in units {
        let mut mixed = [Vec::new(), Vec::new()];
        if unit.joint != 0 {
            let coded = &unit.levels[if unit.joint == 1 { 2 } else { 1 }];
            let mut cb = vec![0; coded.len()];
            let mut cr = cb.clone();
            nc_dsp::vvc_joint_chroma(coded, unit.joint, joint_sign, &mut cb, &mut cr);
            mixed = [cb, cr];
        }
        for index in if unit.channel == 0 { 0..1 } else { 1..3 } {
            let plane = [PlaneIndex::Y, PlaneIndex::U, PlaneIndex::V][index];
            let n = &unit.node;
            let (x, y, width, height) = (
                n.x >> unit.channel,
                n.y >> unit.channel,
                n.width >> unit.channel,
                n.height >> unit.channel,
            );
            let direction = if index == 0 {
                unit.luma_mode
            } else {
                unit.chroma_mode
            };
            let mut prediction = vec![0; width * height];
            if direction >= 67 {
                cclm::predict(&picture, &available, sequence, unit, plane, &mut prediction);
            } else {
                let smooth =
                    index == 0 && nc_dsp::vvc_intra_filter_references((width, height), direction);
                let refs =
                    References::gather(&picture, &available, plane, (x, y, width, height), smooth);
                let mode = match direction {
                    0 => VvcIntraMode::Planar,
                    1 => VvcIntraMode::Dc,
                    _ => VvcIntraMode::Angular {
                        direction,
                        luma: index == 0,
                    },
                };
                dsp.vvc_intra_predict_rect(
                    (width, height),
                    mode,
                    &refs.top,
                    &refs.left,
                    refs.corner,
                    &mut prediction,
                );
            }
            let residual = if unit.joint != 0 && index != 0 {
                &mixed[index - 1]
            } else {
                &unit.levels[index]
            };
            if !residual.is_empty() {
                dsp.vvc_add_residual((width, height), &mut prediction, residual);
            }
            let mut view = picture.plane_mut(plane).view_mut();
            for dy in 0..height {
                view.row_mut(y + dy)[x..x + width]
                    .copy_from_slice(&prediction[dy * width..(dy + 1) * width]);
            }
        }
        available.mark(unit);
    }
    Ok(picture)
}
