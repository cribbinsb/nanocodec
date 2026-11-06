//! What later macroblocks (and the deblocking filter) need to know about a
//! coded macroblock, and the neighbourhood of the macroblock being coded.

use nc_encoder::Mv;

use crate::predict::ChromaMode;

/// How a macroblock was coded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MbKind {
    /// `I_16x16`.
    Intra16x16,
    /// `P_L0_16x16`: one vector, reference index 0.
    Inter,
    /// `P_Skip`: predicted vector, no residual.
    Skip,
}

/// Per-macroblock state kept for the rest of the picture.
#[derive(Debug, Clone, Copy)]
pub struct MbInfo {
    /// How the macroblock was coded.
    pub kind: MbKind,
    /// `CodedBlockPatternLuma`: bit `b8` set if that 8x8 block has residual.
    pub cbp_luma: u8,
    /// `CodedBlockPatternChroma` (0, 1 or 2).
    pub cbp_chroma: u8,
    /// `coded_block_flag` of the `Intra16x16DCLevel` block.
    pub luma_dc_coded: bool,
    /// `coded_block_flag` of each luma 4x4 block (AC for `I_16x16`), bit
    /// `by * 4 + bx`. With the 8x8 transform each 4x4 block takes the flag
    /// of its 8x8 block (§9.3.3.1.1.9). For inter macroblocks this is also
    /// "has non-zero coefficients", which the deblocking filter needs.
    pub luma_coded: u16,
    /// `coded_block_flag` of the two chroma DC blocks.
    pub chroma_dc_coded: [bool; 2],
    /// `coded_block_flag` of each chroma AC 4x4 block, bit `by * 2 + bx`.
    pub chroma_ac_coded: [u8; 2],
    /// The motion vector (zero for intra).
    pub mv: Mv,
    /// `|mvd|` per component, for the mvd context of later blocks (zero for
    /// skipped and intra macroblocks, §9.3.3.1.1.7).
    pub abs_mvd: [u16; 2],
    /// `transform_size_8x8_flag` (0 where it is not coded).
    pub transform_8x8: bool,
    /// `intra_chroma_pred_mode` (DC for inter and skipped macroblocks).
    pub chroma_pred_mode: ChromaMode,
}

impl MbInfo {
    /// True for intra macroblocks.
    pub fn is_intra(&self) -> bool {
        self.kind == MbKind::Intra16x16
    }

    /// True for `P_Skip`.
    pub fn is_skip(&self) -> bool {
        self.kind == MbKind::Skip
    }

    /// Whether the luma 4x4 block at `(bx, by)` was coded.
    pub fn luma_block_coded(&self, bx: usize, by: usize) -> bool {
        (self.luma_coded >> (by * 4 + bx)) & 1 != 0
    }
}

/// The macroblocks around the current one, `None` where unavailable
/// (outside the picture; there is one slice, so nothing else is).
#[derive(Debug, Clone, Copy, Default)]
pub struct Neighbours<'a> {
    /// A: left.
    pub left: Option<&'a MbInfo>,
    /// B: above.
    pub above: Option<&'a MbInfo>,
    /// C: above right.
    pub above_right: Option<&'a MbInfo>,
    /// D: above left.
    pub above_left: Option<&'a MbInfo>,
}

impl<'a> Neighbours<'a> {
    /// The neighbourhood of macroblock `(col, row)` in a picture `cols` wide,
    /// from the already coded macroblocks in `mbs` (raster order).
    pub fn of(mbs: &'a [Option<MbInfo>], cols: usize, col: usize, row: usize) -> Self {
        let get = |c: Option<usize>, r: Option<usize>| match (c, r) {
            (Some(c), Some(r)) if c < cols => mbs[r * cols + c].as_ref(),
            _ => None,
        };
        let above_row = row.checked_sub(1);
        Self {
            left: get(col.checked_sub(1), Some(row)),
            above: get(Some(col), above_row),
            above_right: get(Some(col + 1), above_row),
            above_left: get(col.checked_sub(1), above_row),
        }
    }
}
