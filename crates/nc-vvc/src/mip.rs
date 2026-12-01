//! H.266 matrix-based intra prediction (MIP, §8.4.5.2.2) on the encoder
//! side: the `intra_mip_flag`, `intra_mip_transposed_flag` and
//! `intra_mip_mode` syntax (§7.3.11.5, contexts §9.3.4.2.2), and the
//! prediction of a mode from a block's unfiltered references through the
//! shared kernel our decoder also uses (`Dsp::vvc_mip_predict`).
//!
//! A MIP CU counts as planar for its neighbours' MPM lists (§8.4.2) and for
//! the derived chroma direction of 4:2:0 (§8.4.3); with LFNST it takes
//! planar's kernel set, and only from 16x16 (§7.3.11.5); it codes no intra
//! sub-partitions, and implicit MTS leaves it the DCT-II (§8.7.4.1).
//!
//! The encoder ranks every MIP prediction of a CU by the same SATD proxy as
//! the directions and prices the best `vvc.mip_rd_candidates` of them in
//! full RD beside the shortlisted directions.
use crate::{coeff::Bins, contexts::Context};
use nc_common::decode::Result;
use nc_encoder::Block;

/// `intra_mip_flag` contexts: by the number of MIP neighbours (left,
/// above) of a CU of aspect ratio at most 2, else the last.
pub(crate) const MIP_CONTEXTS: usize = 4;
/// The context of an elongated CU's flag.
const ELONGATED: usize = 3;

/// How MIP is searched on one CU (`vvc.mip_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Search {
    /// The CU's `intra_mip_flag` context.
    pub ctx: usize,
    /// MIP predictions, the cheapest by the SATD proxy, priced in full RD.
    pub rd_candidates: usize,
}

/// The largest CU side searched: one transform unit (the MIP mode count
/// follows the CU, the prediction each transform block).
const MAX_SIDE: usize = 1 << crate::transform_tree::MAX_TB_LOG2;

impl Search {
    /// Whether CU `cu` is searched.
    pub(crate) fn tries(self, cu: &Block) -> bool {
        self.rd_candidates > 0 && cu.width().max(cu.height()) <= MAX_SIDE
    }
}

/// The MIP modes of a `width` x `height` CU (§8.4.5.2.2 `numModes`): 16
/// for 4x4, 8 for 4xN, Nx4 and 8x8, else 6.
pub(crate) fn mode_count((width, height): (usize, usize)) -> u8 {
    if width == 4 && height == 4 {
        16
    } else if width == 4 || height == 4 || (width == 8 && height == 8) {
        8
    } else {
        6
    }
}

/// The `intra_mip_flag` context of CU `cu` whose left and above
/// neighbours use MIP (`neighbours`).
pub(crate) fn flag_context(cu: &Block, neighbours: [bool; 2]) -> usize {
    let (width, height) = (cu.width(), cu.height());
    if width > 2 * height || height > 2 * width {
        ELONGATED
    } else {
        neighbours.into_iter().filter(|&n| n).count()
    }
}

/// A MIP prediction: its mode and whether its matrix input is transposed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Mip {
    pub mode: u8,
    pub transposed: bool,
}

/// The first of the luma "directions" that stand for MIP predictions
/// (`2 · mode + transposed` above it), past the 67 intra directions: a CU's
/// luma mode is one byte through the search, the syntax and the grid.
const FIRST: u8 = 128;

impl Mip {
    /// The luma mode standing for this prediction.
    pub(crate) fn direction(self) -> u8 {
        FIRST + 2 * self.mode + u8::from(self.transposed)
    }

    /// The MIP prediction luma mode `direction` stands for, if any.
    pub(crate) fn of(direction: u8) -> Option<Self> {
        let index = direction.checked_sub(FIRST)?;
        Some(Self {
            mode: index / 2,
            transposed: index % 2 == 1,
        })
    }

    /// Every MIP prediction of a CU of `size`.
    pub(crate) fn all(size: (usize, usize)) -> impl Iterator<Item = Self> {
        (0..mode_count(size))
            .flat_map(|mode| [false, true].map(|transposed| Self { mode, transposed }))
    }
}

/// The intra direction luma mode `direction` counts as for its neighbours'
/// MPMs, LFNST's kernel set and the derived chroma direction: planar for a
/// MIP prediction (§8.4.2, §8.4.3, §8.7.4.2 in 4:2:0), else itself.
pub(crate) fn as_direction(direction: u8) -> u8 {
    if Mip::of(direction).is_some() {
        crate::intra::PLANAR
    } else {
        direction
    }
}

/// Code CU `cu`'s `intra_mip_flag` in context `ctx` and, for a MIP CU
/// (`mip`), its transposed flag and mode (truncated binary of the size's
/// [`mode_count`]); returns what it coded or read.
pub(crate) fn code<B: Bins>(
    io: &mut B,
    contexts: &mut [Context; MIP_CONTEXTS],
    (cu, ctx): (&Block, usize),
    mip: Option<Mip>,
) -> Result<Option<Mip>> {
    if !io.bin(&mut contexts[ctx], mip.is_some())? {
        return Ok(None);
    }
    let mip = mip.unwrap_or(Mip {
        mode: 0,
        transposed: false,
    });
    let transposed = io.bypass(u32::from(mip.transposed), 1)? != 0;
    let count = u32::from(mode_count((cu.width(), cu.height())));
    let bits = count.ilog2();
    // Truncated binary (§9.3.3.4): the first `threshold` values in `bits`
    // bits, the rest in one more.
    let threshold = (1 << (bits + 1)) - count;
    let wanted = u32::from(mip.mode);
    let mode = if B::READS {
        let mode = io.bypass(0, bits)?;
        if mode < threshold {
            mode
        } else {
            2 * mode + io.bypass(0, 1)? - threshold
        }
    } else if wanted < threshold {
        io.bypass(wanted, bits)?
    } else {
        let code = wanted + threshold;
        io.bypass(code >> 1, bits)?;
        io.bypass(code & 1, 1)?;
        wanted
    };
    Ok(Some(Mip {
        mode: mode as u8,
        transposed,
    }))
}

/// The bypass bins of a MIP CU of `size` after its flag: the transposed
/// flag and the truncated-binary mode `mode`.
pub(crate) fn mode_bins(size: (usize, usize), mode: u8) -> f32 {
    let count = u32::from(mode_count(size));
    let bits = count.ilog2();
    let threshold = (1 << (bits + 1)) - count;
    let mode_bits = if u32::from(mode) < threshold {
        bits
    } else {
        bits + 1
    };
    (1 + mode_bits) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_mode_of_every_size_round_trips() {
        for (log2_width, log2_height) in [(2, 2), (2, 4), (4, 2), (3, 3), (4, 4), (5, 3), (6, 6)] {
            let cu = Block::rect(0, 0, log2_width, log2_height);
            let size = (cu.width(), cu.height());
            for mode in 0..mode_count(size) {
                for transposed in [false, true] {
                    let mip = Mip { mode, transposed };
                    let mut writer = crate::cabac::CabacWriter::new();
                    let mut contexts = crate::contexts::Contexts::new(32, false).mip;
                    code(&mut writer, &mut contexts, (&cu, 1), Some(mip)).unwrap();
                    writer.encode_terminate(true);
                    let mut bits = writer.finish();
                    bits.trailing_bits();
                    let bytes = bits.into_bytes();
                    let mut reader = crate::decoder_cabac::Reader::new(&bytes).unwrap();
                    let mut contexts = crate::contexts::Contexts::new(32, false).mip;
                    let read = code(&mut reader, &mut contexts, (&cu, 1), None).unwrap();
                    assert_eq!(read, Some(mip), "{size:?}");
                    let mut priced = crate::coeff::BitCost::default();
                    let mut contexts = crate::contexts::Contexts::new(32, false).mip;
                    code(&mut priced, &mut contexts, (&cu, 1), Some(mip)).unwrap();
                    let flag = crate::contexts::Contexts::new(32, false).mip[1].bits(true);
                    assert!((priced.0 - flag - mode_bins(size, mode)).abs() < 1e-4);
                }
            }
        }
    }
}
