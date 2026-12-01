//! Intra transform types (AV1 §5.11.47, §6.10.19): the type an intra
//! prediction mode implies (`Mode_To_Txfm`, which the decoder applies to
//! chroma), and the luma types the encoder may code on an intra block.
//!
//! The encoder codes only types of transform class 2D (`DCT_DCT`,
//! `ADST_DCT`, `DCT_ADST`, `ADST_ADST`, `IDTX`): they share `DCT_DCT`'s scan
//! and coefficient contexts (`coeff.rs`), and all five are in both intra
//! sets (`TX_SET_INTRA_1` below 16x16, `TX_SET_INTRA_2` at 16x16). 32x32
//! and larger intra transforms are `DCT_DCT` only.

use nc_dsp::Av1TxType;

use crate::transform::TxSize;

/// The intra types the encoder may code on a luma block up to 16x16.
const CODED_INTRA_TYPES: [Av1TxType; 5] = [
    Av1TxType::DctDct,
    Av1TxType::AdstAdst,
    Av1TxType::AdstDct,
    Av1TxType::DctAdst,
    Av1TxType::Idtx,
];
/// Largest intra transform side with a choice of type (16).
const MAX_TYPED_LOG2: u8 = 4;

/// The transform type of an intra block's chroma (`Mode_To_Txfm`, libaom
/// `intra_mode_to_tx_type`), by `UVMode` (`UV_CFL_PRED` as `DC_PRED`), and
/// the encoder's mode-dependent luma default.
pub(crate) fn intra_mode_tx_type(mode: usize) -> Av1TxType {
    use Av1TxType::{AdstAdst, AdstDct, DctAdst, DctDct};
    const BY_MODE: [Av1TxType; 13] = [
        DctDct, AdstDct, DctAdst, DctDct, AdstAdst, AdstDct, DctAdst, DctAdst, AdstDct, AdstAdst,
        AdstDct, DctAdst, AdstAdst,
    ];
    BY_MODE.get(mode).copied().unwrap_or(DctDct)
}

/// The transform type of an intra block's chroma transform `tx` predicted
/// with `UVMode` `uv` (§5.11.47 `compute_tx_type`, chroma): the mode's own
/// type where the intra set of `tx` holds it (sides up to 16), `DCT_DCT`
/// above, as the decoder derives it.
pub(crate) fn chroma_tx_type(tx: TxSize, uv: usize) -> Av1TxType {
    if tx.square_up_log2() > MAX_TYPED_LOG2 {
        Av1TxType::DctDct
    } else {
        intra_mode_tx_type(uv)
    }
}

/// Most luma types an intra block may code.
pub(crate) const CODED_INTRA_TYPE_COUNT: usize = CODED_INTRA_TYPES.len();

/// An ordered list of the luma types an intra block may code: at most the
/// five coded ones, kept in place (a key frame builds one per block).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct IntraLumaTypes {
    types: [Av1TxType; CODED_INTRA_TYPE_COUNT],
    len: usize,
}

impl IntraLumaTypes {
    const EMPTY: Self = Self {
        types: [Av1TxType::DctDct; CODED_INTRA_TYPE_COUNT],
        len: 0,
    };

    /// The list holding `kind` alone.
    pub(crate) fn one(kind: Av1TxType) -> Self {
        let mut list = Self::EMPTY;
        list.push(kind);
        list
    }

    /// Append `kind`.
    ///
    /// # Panics
    ///
    /// If the list already holds every coded type.
    pub(crate) fn push(&mut self, kind: Av1TxType) {
        self.types[self.len] = kind;
        self.len += 1;
    }
}

impl FromIterator<Av1TxType> for IntraLumaTypes {
    fn from_iter<I: IntoIterator<Item = Av1TxType>>(kinds: I) -> Self {
        let mut list = Self::EMPTY;
        for kind in kinds {
            list.push(kind);
        }
        list
    }
}

impl IntoIterator for IntraLumaTypes {
    type Item = Av1TxType;
    type IntoIter = std::iter::Take<std::array::IntoIter<Av1TxType, CODED_INTRA_TYPE_COUNT>>;

    fn into_iter(self) -> Self::IntoIter {
        self.types.into_iter().take(self.len)
    }
}

impl std::ops::Deref for IntraLumaTypes {
    type Target = [Av1TxType];

    fn deref(&self) -> &[Av1TxType] {
        &self.types[..self.len]
    }
}

/// The luma types an intra block of mode `mode` (its `YMode` symbol) may
/// code at `tx`, in the encoder's order: its own choice first (`DCT_DCT`,
/// or with `mode_default` the type `mode` implies), then the type the mode
/// implies, then the rest. A single `DCT_DCT` above 16x16.
pub(crate) fn intra_luma_types(tx: TxSize, mode: usize, mode_default: bool) -> IntraLumaTypes {
    if tx.square_up_log2() > MAX_TYPED_LOG2 {
        return IntraLumaTypes::one(Av1TxType::DctDct);
    }
    let implied = intra_mode_tx_type(mode);
    let first = if mode_default {
        implied
    } else {
        Av1TxType::DctDct
    };
    let mut types = IntraLumaTypes::one(first);
    for kind in std::iter::once(implied).chain(CODED_INTRA_TYPES) {
        if !types.contains(&kind) {
            types.push(kind);
        }
    }
    types
}

/// How many types [`intra_luma_types`] lists at `tx`.
pub(crate) fn intra_luma_type_count(tx: TxSize) -> usize {
    if tx.square_up_log2() > MAX_TYPED_LOG2 {
        1
    } else {
        CODED_INTRA_TYPES.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_mode_lists_each_coded_type_once_with_its_choice_first() {
        for tx in [TxSize::TX_8X8, TxSize::TX_16X16] {
            for mode in 0..13 {
                for mode_default in [false, true] {
                    let types = intra_luma_types(tx, mode, mode_default);
                    assert_eq!(types.len(), intra_luma_type_count(tx));
                    assert!(CODED_INTRA_TYPES.iter().all(|kind| types.contains(kind)));
                    let first = if mode_default {
                        intra_mode_tx_type(mode)
                    } else {
                        Av1TxType::DctDct
                    };
                    assert_eq!(types[0], first);
                }
            }
        }
        assert_eq!(
            *intra_luma_types(TxSize::TX_32X32, 4, true),
            [Av1TxType::DctDct]
        );
    }
}
