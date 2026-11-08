//! AV2 transform types (AVM `TX_TYPE`) and the frame's reduced transform set
//! (`reduced_tx_set_used`), which limits the types each block may signal.
//!
//! Follows AVM v1.0.0 `av2/common/enums.h` (`TX_TYPE`), `common_data.h`
//! (`g_hor_tx_type`, `g_ver_tx_type`), `blockd.h` (`av2_get_ext_tx_set_type`,
//! `get_ext_tx_set`, `av2_num_reduced_tx_set`), `entropymode.h`
//! (`av2_ext_tx_inv`, `av2_md_idx2type`) and `decodemv.c`
//! (`av2_read_tx_type`); see `THIRD_PARTY.md`.
//!
//! Our sequence header disables secondary transforms, forward skip coding,
//! inter DDT and cross-component transforms, and restricts chroma to the DCT
//! (`enable_chroma_dctonly`), so only the primary luma type is coded.

use crate::tx_size::TxSize;
use nc_common::decode::{DecodeError, Result};
use nc_dsp::{Av2Kernel, Av2TxType};

/// A primary transform type, in AVM `TX_TYPE` order. The first word names
/// the vertical kernel, the second the horizontal one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TxType {
    /// `DCT_DCT`.
    DctDct,
    /// `ADST_DCT`.
    AdstDct,
    /// `DCT_ADST`.
    DctAdst,
    /// `ADST_ADST`.
    AdstAdst,
    /// `FLIPADST_DCT`.
    FlipadstDct,
    /// `DCT_FLIPADST`.
    DctFlipadst,
    /// `FLIPADST_FLIPADST`.
    FlipadstFlipadst,
    /// `ADST_FLIPADST`.
    AdstFlipadst,
    /// `FLIPADST_ADST`.
    FlipadstAdst,
    /// `IDTX`.
    Idtx,
    /// `V_DCT`: vertical DCT, horizontal identity.
    VDct,
    /// `H_DCT`: vertical identity, horizontal DCT.
    HDct,
    /// `V_ADST`.
    VAdst,
    /// `H_ADST`.
    HAdst,
    /// `V_FLIPADST`.
    VFlipadst,
    /// `H_FLIPADST`.
    HFlipadst,
}

impl TxType {
    /// Every type, in AVM `TX_TYPE` order.
    pub const ALL: [Self; 16] = [
        Self::DctDct,
        Self::AdstDct,
        Self::DctAdst,
        Self::AdstAdst,
        Self::FlipadstDct,
        Self::DctFlipadst,
        Self::FlipadstFlipadst,
        Self::AdstFlipadst,
        Self::FlipadstAdst,
        Self::Idtx,
        Self::VDct,
        Self::HDct,
        Self::VAdst,
        Self::HAdst,
        Self::VFlipadst,
        Self::HFlipadst,
    ];

    /// The 1-D kernels (AVM `g_ver_tx_type` / `g_hor_tx_type`).
    #[must_use]
    pub const fn kernels(self) -> Av2TxType {
        use Av2Kernel::{Adst, Dct, FlipAdst as Flip, Identity as Id};
        let (vertical, horizontal) = match self {
            Self::DctDct => (Dct, Dct),
            Self::AdstDct => (Adst, Dct),
            Self::DctAdst => (Dct, Adst),
            Self::AdstAdst => (Adst, Adst),
            Self::FlipadstDct => (Flip, Dct),
            Self::DctFlipadst => (Dct, Flip),
            Self::FlipadstFlipadst => (Flip, Flip),
            Self::AdstFlipadst => (Adst, Flip),
            Self::FlipadstAdst => (Flip, Adst),
            Self::Idtx => (Id, Id),
            Self::VDct => (Dct, Id),
            Self::HDct => (Id, Dct),
            Self::VAdst => (Adst, Id),
            Self::HAdst => (Id, Adst),
            Self::VFlipadst => (Flip, Id),
            Self::HFlipadst => (Id, Flip),
        };
        Av2TxType {
            vertical,
            horizontal,
        }
    }
}

/// The frame header's `reduced_tx_set_used` choices our subset codes.
/// Both give inter luma TX4..TX32 the `EXT_TX_SET_DCT_IDTX` set; chroma and
/// TX64 are DCT-only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TxSetMode {
    /// `reduced_tx_set_used = 1`: intra luma TX4..TX16 choose `DCT_DCT` or
    /// `ADST_ADST` (AVM `EXT_NEW_TX_SET` cut to `av2_num_reduced_tx_set[0]`
    /// entries, whose second entry is `ADST_ADST` for every mode).
    IntraDctAdst,
    /// `reduced_tx_set_used = 2`: intra blocks infer `DCT_DCT`.
    IntraDct,
}

/// `reduced_tx_set_used` of [`TxSetMode::IntraDctAdst`].
const HEADER_INTRA_DCT_ADST: u32 = 1;
/// `reduced_tx_set_used` of [`TxSetMode::IntraDct`].
const HEADER_INTRA_DCT: u32 = 2;
/// Bits of `reduced_tx_set_used`.
pub const HEADER_BITS: u32 = 2;
/// Intra types of [`TxSetMode::IntraDctAdst`] by symbol.
const INTRA_REDUCED_TYPES: [TxType; 2] = [TxType::DctDct, TxType::AdstAdst];
/// Inter types of `EXT_TX_SET_DCT_IDTX` by symbol (`av2_ext_tx_inv[1]`).
const INTER_DCT_IDTX_TYPES: [TxType; 2] = [TxType::Idtx, TxType::DctDct];

impl TxSetMode {
    /// The `reduced_tx_set_used` value.
    #[must_use]
    pub const fn header_value(self) -> u32 {
        match self {
            Self::IntraDctAdst => HEADER_INTRA_DCT_ADST,
            Self::IntraDct => HEADER_INTRA_DCT,
        }
    }

    /// The mode a `reduced_tx_set_used` value selects.
    /// # Errors
    /// Rejects the sets our decoder does not implement (0 and 3).
    pub fn from_header(value: u32) -> Result<Self> {
        match value {
            HEADER_INTRA_DCT_ADST => Ok(Self::IntraDctAdst),
            HEADER_INTRA_DCT => Ok(Self::IntraDct),
            _ => Err(DecodeError::Unsupported("AV2 reduced transform set")),
        }
    }

    /// The luma types a lossy block of transform size `tx` may signal, by
    /// symbol; empty when the type is inferred as `DCT_DCT` (AVM: one-entry
    /// sets, intra `reduced_tx_set_used == 2`, TX64). Intra blocks with a
    /// DC-only end of block infer it too ([`Self::signals`]).
    #[must_use]
    pub fn luma_types(self, tx: TxSize, is_inter: bool) -> &'static [TxType] {
        match (is_inter, tx) {
            // TX64 is DCT-only; intra TX32 uses `EXT_TX_SET_DCT_IDTX`, which
            // has no intra entry.
            (_, TxSize::Tx64) | (false, TxSize::Tx32) => &[],
            (true, _) => &INTER_DCT_IDTX_TYPES,
            (false, _) => match self {
                Self::IntraDctAdst => &INTRA_REDUCED_TYPES,
                Self::IntraDct => &[],
            },
        }
    }

    /// Whether a lossy luma block with end of block `eob` (> 0) signals its
    /// type: intra blocks with only a DC coefficient infer `DCT_DCT`
    /// (AVM `av2_read_tx_type`'s `dc_skip`).
    #[must_use]
    pub fn signals(self, tx: TxSize, is_inter: bool, eob: usize) -> bool {
        (is_inter || eob > 1) && !self.luma_types(tx, is_inter).is_empty()
    }
}
