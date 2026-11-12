//! Per-macroblock state kept for the whole picture: what later macroblocks
//! (context selection, intra and motion vector prediction) and the
//! deblocking filter read from their neighbours, and the neighbour
//! availability rules of §6.4 for frames without slice groups.
//!
//! Blocks are addressed by their 4x4 position (`x4`, `y4`) inside the
//! macroblock; luma arrays are raster order (`y4 * 4 + x4`), chroma arrays
//! raster order of the 2x2 4x4 blocks of each component.

use nc_encoder::Mv;

/// Intra 4x4 / 8x8 prediction mode used where a neighbour has none
/// (`Intra_4x4_DC`, §8.3.1.1).
pub(super) const DC_PRED_MODE: u8 = 2;
/// `total_coeff` assumed for an `I_PCM` neighbour (§9.2.1: `nN` = 16).
pub(super) const PCM_TOTAL_COEFF: u8 = 16;
/// `CodedBlockPattern` of an `I_PCM` macroblock as context selection reads it:
/// every luma 8x8 block and chroma DC + AC coded (§9.3.3.1.1.4).
pub(super) const PCM_CBP: u8 = 0x2f;
/// Mask of `CodedBlockPatternLuma` in `cbp`; chroma is `cbp >> 4`.
pub(super) const CBP_LUMA_MASK: u8 = 0x0f;
pub(super) const CBP_CHROMA_SHIFT: u8 = 4;

/// Inter partitioning of a P macroblock (Table 7-13).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Partition {
    P16x16,
    P16x8,
    P8x16,
    P8x8,
}

/// Sub-macroblock partitioning of one 8x8 block of `P_8x8` (Table 7-17).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SubPartition {
    P8x8,
    P8x4,
    P4x8,
    P4x4,
}

impl SubPartition {
    pub fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            0 => Self::P8x8,
            1 => Self::P8x4,
            2 => Self::P4x8,
            3 => Self::P4x4,
            _ => return None,
        })
    }

    /// Size in 4x4 blocks.
    pub fn size4(self) -> (usize, usize) {
        match self {
            Self::P8x8 => (2, 2),
            Self::P8x4 => (2, 1),
            Self::P4x8 => (1, 2),
            Self::P4x4 => (1, 1),
        }
    }

    pub fn count(self) -> usize {
        let (w, h) = self.size4();
        4 / (w * h)
    }
}

/// The macroblock type, by prediction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MbKind {
    /// `I_NxN` with 4x4 or (`transform_size_8x8_flag`) 8x8 prediction.
    IntraNxN,
    /// `Intra_16x16` with its prediction mode (Table 7-11).
    Intra16x16(u8),
    IPcm,
    Inter(Partition),
    PSkip,
}

/// The state of one decoded macroblock.
#[derive(Debug, Clone, Copy)]
pub(super) struct MbState {
    /// 1 + the index of its slice in the picture; 0 before it is decoded.
    pub slice: u32,
    pub kind: MbKind,
    pub transform_8x8: bool,
    /// `CodedBlockPatternLuma | CodedBlockPatternChroma << 4`.
    pub cbp: u8,
    /// `QP_Y`.
    pub qp: u8,
    /// `intra_chroma_pred_mode` (0 for non-intra macroblocks).
    pub chroma_pred_mode: u8,
    /// Intra 4x4 / 8x8 prediction modes per 4x4 block (8x8 modes repeated);
    /// [`DC_PRED_MODE`] for other macroblocks.
    pub intra_modes: [u8; 16],
    /// `TotalCoeff(coeff_token)` (CAVLC) or the coded-block flag (CABAC) of
    /// each luma 4x4 block (AC only for `Intra_16x16`).
    pub total_coeff: [u8; 16],
    /// Likewise for the chroma AC blocks of Cb and Cr.
    pub chroma_total_coeff: [[u8; 4]; 2],
    /// CABAC `coded_block_flag` of the luma DC, Cb DC and Cr DC blocks.
    pub dc_coded: [bool; 3],
    /// Luma 4x4 blocks with non-zero coefficients for the deblocking filter
    /// (bit `y4 * 4 + x4`; all four of an 8x8 transform block).
    pub nonzero: u16,
    /// Motion vector of each 4x4 block.
    pub mvs: [Mv; 16],
    /// `ref_idx_l0` of each 8x8 block (-1: intra).
    pub ref_idx: [i8; 4],
    /// Identity of the picture each 8x8 block predicts from.
    pub ref_pic: [u32; 4],
    /// CABAC: absolute motion vector differences of each 4x4 block,
    /// saturated (only sums up to 33 matter, §9.3.3.1.1.7).
    pub abs_mvd: [[u8; 2]; 16],
    /// An inter macroblock whose 4x4 blocks all share one vector and
    /// reference (one prediction block; set by the macroblock layer).
    pub single_motion: bool,
}

impl MbState {
    /// A not-yet-decoded macroblock.
    pub const EMPTY: Self = Self {
        slice: 0,
        kind: MbKind::PSkip,
        transform_8x8: false,
        cbp: 0,
        qp: 0,
        chroma_pred_mode: 0,
        intra_modes: [DC_PRED_MODE; 16],
        total_coeff: [0; 16],
        chroma_total_coeff: [[0; 4]; 2],
        dc_coded: [false; 3],
        nonzero: 0,
        mvs: [Mv::ZERO; 16],
        ref_idx: [-1; 4],
        ref_pic: [0; 4],
        abs_mvd: [[0; 2]; 16],
        single_motion: false,
    };

    pub fn is_intra(&self) -> bool {
        matches!(
            self.kind,
            MbKind::IntraNxN | MbKind::Intra16x16(_) | MbKind::IPcm
        )
    }

    pub fn is_skip(&self) -> bool {
        self.kind == MbKind::PSkip
    }

    pub fn cbp_luma(&self) -> u8 {
        self.cbp & CBP_LUMA_MASK
    }

    pub fn cbp_chroma(&self) -> u8 {
        self.cbp >> CBP_CHROMA_SHIFT
    }

    /// Motion vector and reference index of the 4x4 block (`x4`, `y4`).
    pub fn motion(&self, x4: usize, y4: usize) -> (Mv, i8) {
        (self.mvs[y4 * 4 + x4], self.ref_idx[(y4 / 2) * 2 + x4 / 2])
    }
}

/// The available neighbouring macroblocks of the current one (§6.4.9:
/// inside the picture and in the same slice): A left, B above, C above
/// right, D above left.
#[derive(Debug, Clone, Copy)]
pub(super) struct Neighbours<'a> {
    pub a: Option<&'a MbState>,
    pub b: Option<&'a MbState>,
    pub c: Option<&'a MbState>,
    pub d: Option<&'a MbState>,
}

impl<'a> Neighbours<'a> {
    /// The neighbours of macroblock `addr` of slice `slice` in `mbs`
    /// (`width_mbs` per row).
    pub fn of(mbs: &'a [MbState], width_mbs: usize, addr: usize, slice: u32) -> Self {
        let x = addr % width_mbs;
        let (left, right, up) = (x > 0, x + 1 < width_mbs, addr >= width_mbs);
        let at = |available: bool, index: usize| -> Option<&'a MbState> {
            if !available {
                return None;
            }
            let mb = &mbs[index];
            (mb.slice == slice).then_some(mb)
        };
        // The indices are only formed (and read) where the neighbour lies
        // inside the picture.
        let above = addr.wrapping_sub(width_mbs);
        Self {
            a: at(left, addr.wrapping_sub(1)),
            b: at(up, above),
            c: at(up && right, above.wrapping_add(1)),
            d: at(up && left, above.wrapping_sub(1)),
        }
    }

    /// The macroblock and block position of the 4x4 block left of
    /// (`x4`, `y4`) of `current` (§6.4.11.4), if available.
    pub fn left<'b>(
        &self,
        current: &'b MbState,
        x4: usize,
        y4: usize,
    ) -> Option<(&'b MbState, usize, usize)>
    where
        'a: 'b,
    {
        if x4 > 0 {
            Some((current, x4 - 1, y4))
        } else {
            self.a.map(|mb| (mb, 3, y4))
        }
    }

    /// The 4x4 block above (`x4`, `y4`) of `current`, if available.
    pub fn above<'b>(
        &self,
        current: &'b MbState,
        x4: usize,
        y4: usize,
    ) -> Option<(&'b MbState, usize, usize)>
    where
        'a: 'b,
    {
        if y4 > 0 {
            Some((current, x4, y4 - 1))
        } else {
            self.b.map(|mb| (mb, x4, 3))
        }
    }

    /// The 4x4 block at offset (`x4`, `y4`) from the current macroblock,
    /// which may lie in A, B, C or D (`-1 <= x4 <= 4`, `-1 <= y4 <= 3`).
    /// Blocks of the current macroblock are available only when decoded
    /// before `before` (the first 4x4 block of the partition being
    /// predicted), in decoding order (§6.4.11.7).
    pub fn block<'b>(
        &self,
        current: &'b MbState,
        x4: isize,
        y4: isize,
        before: (usize, usize),
    ) -> Option<(&'b MbState, usize, usize)>
    where
        'a: 'b,
    {
        let wrap = |v: isize| (v.rem_euclid(4)) as usize;
        match (x4, y4) {
            (-1, -1) => self.d.map(|mb| (mb, 3, 3)),
            (4, -1) => self.c.map(|mb| (mb, 0, 3)),
            (4, _) => None,
            (_, -1) => self.b.map(|mb| (mb, wrap(x4), 3)),
            (-1, _) => self.a.map(|mb| (mb, 3, wrap(y4))),
            _ => {
                let (x, y) = (x4 as usize, y4 as usize);
                (decode_index(x, y) < decode_index(before.0, before.1)).then_some((current, x, y))
            }
        }
    }
}

/// The decoding order index of a 4x4 block (`luma4x4BlkIdx`, §6.4.3).
pub(super) fn decode_index(x4: usize, y4: usize) -> usize {
    (y4 / 2) * 8 + (x4 / 2) * 4 + (y4 % 2) * 2 + x4 % 2
}

/// The (`x4`, `y4`) position of 4x4 block `luma4x4BlkIdx` (eq. 6-17, 6-18).
pub(super) fn block_position(index: usize) -> (usize, usize) {
    let (b8, b4) = (index / 4, index % 4);
    ((b8 % 2) * 2 + b4 % 2, (b8 / 2) * 2 + b4 / 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoding_order_round_trips() {
        for index in 0..16 {
            let (x, y) = block_position(index);
            assert_eq!(decode_index(x, y), index);
        }
    }

    #[test]
    fn later_blocks_of_the_current_macroblock_are_unavailable() {
        let current = MbState::EMPTY;
        let nb = Neighbours {
            a: None,
            b: None,
            c: None,
            d: None,
        };
        // Above right of block 3 (1, 1) is block 4 (2, 0): not yet decoded.
        assert!(nb.block(&current, 2, 0, (1, 1)).is_none());
        // Above right of block 2 (0, 1) is block 1 (1, 0): decoded.
        assert!(nb.block(&current, 1, 0, (0, 1)).is_some());
    }
}
