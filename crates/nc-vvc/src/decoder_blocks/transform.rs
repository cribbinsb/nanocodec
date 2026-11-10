//! H.266 decoder QP derivation and rectangular inverse residuals via shared DSP.
use super::{Sequence, SliceHeader, Unit};
use nc_dsp::Dsp;

pub(crate) fn inverse_residuals(
    units: &mut [Unit],
    sequence: &Sequence,
    header: &SliceHeader,
    dsp: &Dsp,
) {
    for unit in units {
        for (plane, levels) in unit
            .levels
            .iter_mut()
            .enumerate()
            .filter(|(_, v)| !v.is_empty())
        {
            let channel = usize::from(plane != 0);
            let qp = qp(unit.joint, plane, sequence, header);
            let mut residual = vec![0; levels.len()];
            if unit.skip_transform[plane] {
                dsp.vvc_inverse_skip(
                    (unit.node.width >> channel, unit.node.height >> channel),
                    levels,
                    qp.max(4 + 6 * sequence.tools.min_qp_ts),
                    unit.bdpcm[channel],
                    &mut residual,
                );
            } else {
                dsp.vvc_inverse_dct(
                    unit.node.width >> channel,
                    unit.node.height >> channel,
                    levels,
                    qp,
                    header.dependent_quant,
                    &mut residual,
                );
            }
            *levels = residual;
        }
    }
}

pub(super) fn qp(joint: u8, plane: usize, sequence: &Sequence, header: &SliceHeader) -> u8 {
    (if plane == 0 {
        header.qp
    } else {
        // Joint mode 3 codes one Cb residual at the joint CbCr QP.
        // The other joint modes retain the coded component's QP.
        let index = if joint == 3 { 2 } else { plane - 1 };
        let tables = &sequence.transforms.qp_tables;
        let mapped = tables[if tables.len() == 1 { 0 } else { index }][header.qp as usize];
        // SliceHeader stores the sum of PPS and slice offsets.
        (i32::from(mapped) + i32::from(header.chroma_offsets[index])).clamp(0, 63)
    }) as u8
}
