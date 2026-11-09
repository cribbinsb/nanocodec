//! H.266 §7.3.10 independent chroma intra direction syntax and RD selection.
//! The four explicit modes follow `VVenC` (BSD-3-Clause-Clear; `THIRD_PARTY.md`).
//! Derived chroma remains a candidate; pixels, transforms and distortion use DSP.
use crate::{
    coeff::{Bins, BitCost},
    contexts::Contexts,
    intra,
    motion::MotionGrid,
    recon,
};
use nc_common::{Picture, PlaneIndex, PlaneViewMut, decode::Result};
use nc_dsp::Dsp;
use nc_encoder::Block;

pub(crate) fn candidates(luma: u8) -> [u8; 4] {
    [intra::PLANAR, intra::VERTICAL, intra::HORIZONTAL, intra::DC]
        .map(|direction| if direction == luma { 66 } else { direction })
}

/// The luma direction itself represents derived mode; explicit candidates
/// substitute direction 66 when a fixed candidate would duplicate luma.
pub(crate) fn code(
    io: &mut impl Bins,
    contexts: &mut Contexts,
    luma: u8,
    selected: u8,
) -> Result<u8> {
    if !io.bin(&mut contexts.chroma_mode, selected != luma)? {
        return Ok(luma);
    }
    let choices = candidates(luma);
    let index = choices.iter().position(|&m| m == selected).unwrap_or(0);
    Ok(choices[io.bypass(index as u32, 2)? as usize])
}

/// Refine chroma after luma selection, as in the other codec-local intra searches.
/// Every legal chroma candidate receives full reconstructed-distortion/bit costing.
pub(crate) fn choose(
    dsp: &Dsp,
    source: &Picture,
    picture: &Picture,
    grid: Option<&MotionGrid>,
    block: &Block,
    contexts: &Contexts,
    quantizers: &recon::Quantizers,
    lambda: f32,
    luma: u8,
    scratch: &mut [recon::QuantScratch; 2],
) -> (u8, f32) {
    // As `intra::choose`: a CU of several transform units is priced on its first.
    let cu = block;
    let block = &crate::transform_tree::units(cu)
        .next()
        .expect("a CU has a transform unit");
    let planes = [PlaneIndex::U, PlaneIndex::V];
    let references = planes.map(|plane| intra::References::new(picture, grid, plane, block, cu));
    let (x, y, n) = (block.x / 2, block.y / 2, block.size() / 2);
    nc_encoder::with_neighbours([luma], candidates(luma))
        .into_iter()
        .map(|selected| {
            let mut snapshot = contexts.clone();
            let mut bits = BitCost::default();
            code(&mut bits, &mut snapshot, luma, selected).expect("valid chroma mode");
            let mut distortion = 0u64;
            let mut levels: [&[i32]; 2] = [&[]; 2];
            for ((index, plane), scratch) in planes.into_iter().enumerate().zip(scratch.iter_mut())
            {
                let mut buffer = [0u8; 256];
                let pred = &mut buffer[..n * n];
                references[index].predict(dsp, selected, pred);
                let quant = quantizers.plane(plane, true);
                let quantized =
                    recon::quantize(dsp, source, plane, x, y, pred, quant, None, scratch);
                let mut predicted = PlaneViewMut::new(pred, n, n, n).unwrap();
                recon::add(dsp, &mut predicted, quantized, quant.qp);
                let original = source
                    .plane(plane)
                    .region(x as isize, y as isize, n, n)
                    .unwrap();
                distortion += u64::from(
                    dsp.variance(
                        nc_dsp::BlockSize::new(n, n).unwrap(),
                        &original,
                        &predicted.as_view(),
                    )
                    .sse,
                );
                levels[index] = quantized;
            }
            let present = levels.each_ref().map(|c| c.iter().any(|&v| v != 0));
            bits.bin(&mut snapshot.cbf_cb, present[0])
                .expect("bit cost");
            bits.bin(&mut snapshot.cbf_cr[usize::from(present[0])], present[1])
                .expect("bit cost");
            for (coefficients, present) in levels.iter().zip(present) {
                if present {
                    crate::coeff::code(&mut bits, &mut snapshot.coeff, coefficients, n, 1)
                        .expect("valid coefficients");
                }
            }
            (selected, distortion as f32 + lambda * bits.0)
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chroma_direction_can_differ_from_luma() {
        let dsp = Dsp::new();
        let mut source = Picture::new(64, 64, 0).unwrap();
        for plane in [PlaneIndex::U, PlaneIndex::V] {
            let mut view = source.plane_mut(plane).view_mut();
            for y in 0..view.height() {
                view.row_mut(y).fill(40 + (y / 4 % 2) as u8 * 160);
            }
        }
        let block = Block {
            x: 16,
            y: 16,
            log2_size: 4,
        };
        let choice = choose(
            &dsp,
            &source,
            &source,
            None,
            &block,
            &Contexts::new(22, false),
            &recon::Quantizers::defaults(22),
            5.7,
            intra::VERTICAL,
            &mut Default::default(),
        );
        assert_eq!(choice.0, intra::HORIZONTAL);
    }

    #[test]
    fn explicit_chroma_candidates_never_duplicate_derived() {
        for luma in 0..67 {
            let explicit = candidates(luma);
            assert!(!explicit.contains(&luma));
            let mut sorted = explicit;
            sorted.sort_unstable();
            assert!(sorted.windows(2).all(|pair| pair[0] != pair[1]));
        }
    }
}
