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
    references: &[&Picture],
    dsp: &Dsp,
) -> Result<Picture> {
    let mut picture = Picture::new(dimensions[0], dimensions[1], 0)
        .map_err(|_| DecodeError::Malformed("VVC picture dimensions"))?;
    let mut available = Availability::new(dimensions);
    for unit in units {
        for transform in &unit.transforms {
            let mut mixed = [Vec::new(), Vec::new()];
            if transform.joint != 0 {
                let coded = &transform.levels[if transform.joint == 1 { 2 } else { 1 }];
                let mut cb = vec![0; coded.len()];
                let mut cr = cb.clone();
                nc_dsp::vvc_joint_chroma(coded, transform.joint, joint_sign, &mut cb, &mut cr);
                mixed = [cb, cr];
            }
            for index in if unit.combined {
                0..3
            } else if unit.channel == 0 {
                0..1
            } else {
                1..3
            } {
                let plane = [PlaneIndex::Y, PlaneIndex::U, PlaneIndex::V][index];
                let n = transform.block;
                let shift = usize::from(index != 0);
                let (x, y, width, height) = (
                    n.x >> shift,
                    n.y >> shift,
                    n.width() >> shift,
                    n.height() >> shift,
                );
                let mut prediction = predict(
                    unit,
                    transform.block,
                    index,
                    &picture,
                    &available,
                    sequence,
                    references,
                    dsp,
                );
                let residual = if transform.joint != 0 && index != 0 {
                    &mixed[index - 1]
                } else {
                    &transform.levels[index]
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
            available.mark(unit, transform.block);
        }
    }
    Ok(picture)
}

// Shared interpolation accepts blocks of at least four samples. Predicting a
// padded chroma block preserves the requested samples and its filter support.
fn inter_prediction(
    dsp: &Dsp,
    reference: &nc_common::Plane,
    position: (usize, usize),
    size: (usize, usize),
    vector: crate::motion::Mv16,
    luma: bool,
    out: &mut [u8],
) {
    let predict = if luma {
        crate::inter::predict_luma
    } else {
        crate::inter::predict_chroma
    };
    if size.0 >= 4 && size.1 >= 4 {
        predict(dsp, reference, position, size, vector, out);
    } else {
        let padded = (size.0.max(4), size.1.max(4));
        let mut samples = vec![0; padded.0 * padded.1];
        predict(dsp, reference, position, padded, vector, &mut samples);
        for (dest, source) in out
            .chunks_exact_mut(size.0)
            .zip(samples.chunks_exact(padded.0))
        {
            dest.copy_from_slice(&source[..size.0]);
        }
    }
}

fn predict(
    unit: &Unit,
    block: nc_encoder::Block,
    index: usize,
    picture: &Picture,
    available: &Availability,
    sequence: &Sequence,
    references: &[&Picture],
    dsp: &Dsp,
) -> Vec<u8> {
    let plane = [PlaneIndex::Y, PlaneIndex::U, PlaneIndex::V][index];
    let shift = usize::from(index != 0);
    let node = block;
    let (x, y, width, height) = (
        node.x >> shift,
        node.y >> shift,
        node.width() >> shift,
        node.height() >> shift,
    );
    let direction = if index == 0 {
        unit.luma_mode
    } else {
        unit.chroma_mode
    };
    let mut prediction = vec![0; width * height];
    if let Some(motion) = unit.motion {
        let reference = references[usize::from(motion.reference)].plane(plane);
        inter_prediction(
            dsp,
            reference,
            (x, y),
            (width, height),
            motion.vector,
            index == 0,
            &mut prediction,
        );
    } else if index == 0 && unit.reference_line != 0 {
        let refs = References::gather_mrl(
            picture,
            available,
            (x, y, width, height),
            unit.reference_line,
        );
        dsp.vvc_mrl_predict(
            (width, height),
            direction,
            unit.reference_line,
            &refs.top,
            &refs.left,
            refs.corner,
            &mut prediction,
        );
    } else if unit.bdpcm[shift] != 0 || (index == 0 && unit.mip.is_some()) {
        let refs = References::gather(picture, available, plane, (x, y, width, height), false);
        if unit.bdpcm[shift] != 0 {
            dsp.vvc_bdpcm_predict(
                (width, height),
                unit.bdpcm[shift] == 2,
                &refs.top,
                &refs.left,
                &mut prediction,
            );
        } else if let Some((mode, transpose)) = unit.mip {
            dsp.vvc_mip_predict(
                (width, height),
                mode,
                transpose,
                &refs.top,
                &refs.left,
                &mut prediction,
            );
        }
    } else if direction >= 67 {
        cclm::predict(
            picture,
            available,
            sequence,
            unit,
            block,
            plane,
            &mut prediction,
        );
    } else {
        let smooth = index == 0 && nc_dsp::vvc_intra_filter_references((width, height), direction);
        let refs = References::gather(picture, available, plane, (x, y, width, height), smooth);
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
    prediction
}
