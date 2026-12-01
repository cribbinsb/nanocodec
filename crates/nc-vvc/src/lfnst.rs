//! H.266 low-frequency non-separable transform (LFNST, §8.7.4.2–8.7.4.3)
//! on the encoder side: the `lfnst_idx` syntax (§7.3.11.5, contexts
//! §9.3.4.2), the rule for when it is coded, and the encoder's choice.
//!
//! An intra CU with `lfnst_idx` 1 or 2 codes its luma with the DCT-II and
//! then a secondary transform of the top-left 4x4 or 8x8 coefficients onto
//! 16 (8 in 4x4 and 8x8 blocks) coefficients, chosen from four sets by the
//! intra direction; every other coefficient is zero. The forward and
//! inverse kernels are shared DSP (`Dsp::vvc_forward_lfnst`,
//! `Dsp::vvc_inverse_lfnst`, which our decoder also uses). In a single
//! coding tree chroma keeps the DCT-II, but its levels too must leave
//! `lfnst_idx` codable (no level past the 4x4 group's coded positions).
//!
//! Not yet: LFNST with intra sub-partitions or 64-point transforms (the
//! search skips those CUs). Binarisation and contexts follow `VVenC`
//! `CABACWriter::lfnst_idx` (BSD-3-Clause-Clear; `THIRD_PARTY.md`).
use crate::{
    coeff::{Bins, BitCost},
    contexts::{Context, Contexts},
    mts::Candidate,
    recon,
};
use nc_common::decode::Result;
use nc_dsp::{Dsp, VvcLfnst};
use nc_encoder::Block;

/// `lfnst_idx` contexts: the first bin's in a single tree and in separate
/// trees, then the second bin's.
pub(crate) const LFNST_CONTEXTS: usize = 3;
/// The context of the first bin in a single coding tree.
const SINGLE_TREE: usize = 0;
/// The context of the second bin.
const SECOND_BIN: usize = 2;
/// The largest `lfnst_idx`.
pub(crate) const MAX_INDEX: u8 = 2;
/// The widest and tallest CU the encoder tries (its 64-point transforms
/// code a 32x32 region by other rules).
const MAX_SIDE: usize = 32;
/// The narrowest transform block LFNST covers: both sides at least 4.
const MIN_SIDE: usize = 4;

/// How LFNST is searched (`vvc.lfnst_*`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Search {
    /// Nonzero levels a block's coded DCT-II needs before LFNST is tried:
    /// a block with fewer has too little low-frequency energy for the
    /// secondary transform to compact.
    pub min_levels: usize,
    /// Multiple of the mode-decision λ of the choice.
    pub lambda_scale: f32,
}

/// The coded positions of an LFNST block of `size` (§7.3.11.11
/// `LfnstZeroOutSigCoeffFlag`): 8 in 4x4 and 8x8 blocks, else 16 (the
/// first 4x4 group of the scan).
fn coded_positions((width, height): (usize, usize)) -> usize {
    if width == height && (width == 4 || width == 8) {
        8
    } else {
        16
    }
}

/// The scan index of the last nonzero level of a transform block of
/// `size` (its coded region's levels, raster order); `None` when none is.
fn last_scan(levels: &[i32], size: (usize, usize)) -> Option<usize> {
    let coded = crate::transform_tree::MAX_CODED_SIDE;
    let scan = crate::scan::rect_positions(size.0.min(coded), size.1.min(coded));
    scan.iter().rposition(|&p| levels[p] != 0)
}

/// Whether the levels of intra CU `cu` (4:2:0, a single tree; luma as
/// intra sub-partitions `isp` when split) code `lfnst_idx` (§7.3.11.5): the
/// CU is one transform unit (no side past `MaxTbSizeY`, 2^`max_tb_log2`),
/// its first luma block has sides of 4 or more, no level of a block of
/// such sides lies past its coded positions, and some such block has a
/// level past its DC (`LfnstDcOnly` 0) unless the luma is split.
pub(crate) fn signalled(
    (cu, isp, mip): (&Block, Option<crate::isp::Split>, bool),
    levels: &[Vec<i32>; 3],
    max_tb_log2: u8,
) -> bool {
    let max_side = 1 << max_tb_log2;
    if cu.width() > max_side || cu.height() > max_side || !mip_allows(cu, mip) {
        return false;
    }
    let chroma = (cu.width() / 2, cu.height() / 2);
    let luma = match isp {
        Some(split) => crate::isp::parts(cu, split).map(|part| (part.area(), part)),
        None => [(cu.area(), *cu); crate::isp::PARTS],
    };
    let units = if isp.is_some() { crate::isp::PARTS } else { 1 };
    let first = luma[0].1;
    if first.width() < MIN_SIDE || first.height() < MIN_SIDE {
        return false;
    }
    let luma_blocks = luma[..units]
        .iter()
        .enumerate()
        .map(|(index, &(area, part))| {
            let levels = crate::transform_tree::unit_levels(&levels[0], index, area);
            (levels, (part.width(), part.height()))
        });
    let chroma_blocks = levels[1..].iter().map(|levels| (&levels[..], chroma));
    let mut ac = isp.is_some();
    for (levels, size) in luma_blocks.chain(chroma_blocks) {
        if size.0 < MIN_SIDE || size.1 < MIN_SIDE || levels.is_empty() {
            continue;
        }
        let Some(last) = last_scan(levels, size) else {
            continue;
        };
        if last >= coded_positions(size) {
            return false;
        }
        ac |= last > 0;
    }
    ac
}

/// Zero the transform coefficients of a chroma block of `size` (raster
/// order) past an LFNST CU's coded positions (`signalled`), before its
/// levels are chosen: dropping levels after the choice would break the
/// sign-hiding parity or the dependent-quantisation states it made.
pub(crate) fn zero_out(coefficients: &mut [i16], size: (usize, usize)) {
    if size.0 < MIN_SIDE || size.1 < MIN_SIDE {
        return;
    }
    let scan = crate::scan::rect_positions(size.0, size.1);
    for &p in &scan[coded_positions(size)..] {
        coefficients[p] = 0;
    }
}

/// Whether the luma levels of a CU of `size` code `lfnst_idx` by
/// themselves (`signalled` with every chroma level within its coded
/// positions, as `zero_out` leaves them): a level past the DC, none
/// past the coded positions.
pub(crate) fn codes_alone(levels: &[i32], size: (usize, usize)) -> bool {
    !levels.is_empty()
        && last_scan(levels, size).is_some_and(|last| last > 0 && last < coded_positions(size))
}

/// Whether the encoder tries LFNST on intra CU `cu` (a MIP CU when `mip`).
pub(crate) fn tries(cu: &Block, mip: bool) -> bool {
    let (width, height) = (cu.width(), cu.height());
    width.max(height) <= MAX_SIDE && width.min(height) >= MIN_SIDE && mip_allows(cu, mip)
}

/// The narrowest MIP CU side that codes `lfnst_idx` (§7.3.11.5).
const MIP_MIN_SIDE: usize = 16;

/// Whether a CU (a MIP CU when `mip`) may code `lfnst_idx` as far as MIP
/// goes: a MIP CU only from 16x16.
fn mip_allows(cu: &Block, mip: bool) -> bool {
    !mip || cu.width().min(cu.height()) >= MIP_MIN_SIDE
}

/// The secondary transform of a luma block of `size` predicted in
/// `direction` with `lfnst_idx` `index` (none for 0).
pub(crate) fn transform(index: u8, direction: u8, size: (usize, usize)) -> Option<VvcLfnst> {
    (index != 0).then_some(VvcLfnst {
        index,
        direction,
        prediction_size: size,
    })
}

/// Code `lfnst_idx` `index` of a CU in a single coding tree (§9.3.4.2:
/// truncated unary, two context-coded bins).
pub(crate) fn code(
    io: &mut impl Bins,
    contexts: &mut [Context; LFNST_CONTEXTS],
    index: u8,
) -> Result<u8> {
    if !io.bin(&mut contexts[SINGLE_TREE], index != 0)? {
        return Ok(0);
    }
    Ok(1 + u8::from(io.bin(&mut contexts[SECOND_BIN], index == MAX_INDEX)?))
}

/// The `lfnst_idx` of intra CU `block` predicted in `direction`: 0, or the
/// index whose exact luma RD cost (plain quantiser, its `lfnst_idx` bins
/// included) beats every other's. Only luma is weighed; chroma keeps the
/// DCT-II and only loses coefficients past its coded positions (`zero_out`).
pub(crate) fn choose(
    dsp: &Dsp,
    block: &Candidate<'_>,
    direction: u8,
    contexts: &Contexts,
    scratch: &mut recon::QuantScratch,
) -> u8 {
    let size = (block.cu.width(), block.cu.height());
    let cost = |index: u8, scratch: &mut recon::QuantScratch| {
        let quant = if index == 0 {
            block.quant
        } else {
            recon::Quant {
                transform: crate::mts::Selection::Dct2,
                secondary: transform(index, direction, size),
                ..block.quant
            }
        };
        crate::mts::luma_cost(dsp, block, quant, contexts, scratch, |levels| {
            // The luma alone must code `lfnst_idx` for the CU to: chroma
            // coefficients may still be zeroed (`zero_out`), not relied on.
            let present = codes_alone(levels, size);
            if index > 0 && !present {
                return None;
            }
            let mut bits = BitCost::default();
            if present {
                let mut lfnst = contexts.lfnst_idx;
                code(&mut bits, &mut lfnst, index).expect("valid lfnst_idx");
            }
            Some(bits.0)
        })
    };
    let mut best = (0, cost(0, scratch).unwrap_or(f32::INFINITY));
    for index in 1..=MAX_INDEX {
        if let Some(c) = cost(index, scratch)
            && c < best.1
        {
            best = (index, c);
        }
    }
    best.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coded_positions_follow_the_zero_out_rule() {
        assert_eq!(coded_positions((4, 4)), 8);
        assert_eq!(coded_positions((8, 8)), 8);
        assert_eq!(coded_positions((16, 16)), 16);
        assert_eq!(coded_positions((4, 8)), 16);
        assert_eq!(coded_positions((8, 4)), 16);
    }

    #[test]
    fn lfnst_idx_round_trips_through_its_bins() {
        for index in 0..=MAX_INDEX {
            let mut writer = crate::cabac::CabacWriter::new();
            let mut contexts = Contexts::new(32, false).lfnst_idx;
            code(&mut writer, &mut contexts, index).unwrap();
            writer.encode_terminate(true);
            let mut bits = writer.finish();
            bits.trailing_bits();
            let bytes = bits.into_bytes();
            let mut reader = crate::decoder_cabac::Reader::new(&bytes).unwrap();
            let mut contexts = Contexts::new(32, false).lfnst_idx;
            assert_eq!(code(&mut reader, &mut contexts, 0).unwrap(), index);
        }
    }

    #[test]
    fn signalled_needs_an_ac_level_and_none_past_the_coded_positions() {
        let cu = Block::square(0, 0, 3);
        let scan = crate::scan::rect_positions(8, 8);
        let at = |index: usize| {
            let mut levels = vec![0; 64];
            levels[scan[index]] = 1;
            levels
        };
        let signalled = |levels: &[Vec<i32>; 3]| signalled((&cu, None, false), levels, 5);
        assert!(!signalled(&[at(0), Vec::new(), Vec::new()]));
        assert!(signalled(&[at(7), Vec::new(), Vec::new()]));
        assert!(!signalled(&[at(8), Vec::new(), Vec::new()]));
        let mut chroma = vec![0; 16];
        chroma[crate::scan::rect_positions(4, 4)[9]] = 1;
        assert!(!signalled(&[at(3), chroma.clone(), Vec::new()]));
        let mut coefficients = vec![0i16; 16];
        coefficients[crate::scan::rect_positions(4, 4)[9]] = 1;
        coefficients[crate::scan::rect_positions(4, 4)[7]] = 1;
        zero_out(&mut coefficients, (4, 4));
        let chroma: Vec<i32> = coefficients.iter().map(|&c| i32::from(c)).collect();
        assert!(signalled(&[at(3), chroma, Vec::new()]));
        let large = Block::square(0, 0, 6);
        let levels = [at(3), Vec::new(), Vec::new()];
        assert!(!super::signalled((&large, None, false), &levels, 5));
        // A MIP CU codes `lfnst_idx` only from 16x16.
        assert!(!super::signalled((&cu, None, true), &levels, 5));
    }
}
