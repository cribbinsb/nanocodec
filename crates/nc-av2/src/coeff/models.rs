//! Probability-model selection for each coefficient syntax element.
//!
//! Every function names one AVM model family and indexes the fixed table
//! (`coeff_tables`, used without adaptation) and the adaptive tile model
//! (`TileCdfs`) identically, so the two never select different identities.
//! Families and axes follow AVM v1.0.0 `av2/common/entropymode.h`
//! (`txb_skip_cdf`, `eob_flag_cdf*`, `coeff_base*_cdf`, `coeff_br*_cdf`,
//! `dc_sign_cdf`, `inter_ext_tx_cdf`, `intra_ext_tx_cdf`).
use super::levels::Region;
use super::symbols::SymbolCoder;
use super::{Block, PLANE_V, PLANE_Y, TxSize};
use crate::coeff_tables as t;
use nc_common::decode::Result;

/// End-of-block plane contexts: intra luma, inter luma, chroma
/// (AVM `get_eob_plane_ctx`).
const EOB_CHROMA_CONTEXT: usize = 2;
/// Lossless inter TX4 flag without adaptation: probability one half.
const LOSSLESS_INTER_TX: [u16; 2] = [16384, 0];

/// All-zero flag. Y and U share the per-size models; V has its own.
pub(super) fn all_zero<C: SymbolCoder>(
    coder: &mut C,
    symbol: usize,
    block: Block,
) -> Result<usize> {
    let (q, skip) = (block.q, usize::from(block.ctx.skip));
    if block.ctx.plane == PLANE_V {
        return coder.code_model(symbol, &t::V_SKIP[q][skip], |m| &mut m.v_skip[skip]);
    }
    let (inter, tx) = (usize::from(block.ctx.is_inter), block.tx.index());
    coder.code_model(symbol, &t::SKIP[q][inter][tx][skip], |m| {
        &mut m.skip[inter][tx][skip]
    })
}

/// End-of-block class minus one. Larger sizes cap the model at eight
/// symbols (`EOB_MAX_SYMS - 3`); the caller codes the overflow bits.
pub(super) fn eob_class<C: SymbolCoder>(
    coder: &mut C,
    symbol: usize,
    block: Block,
) -> Result<usize> {
    let q = block.q;
    let p = if block.ctx.plane == PLANE_Y {
        usize::from(block.ctx.is_inter)
    } else {
        EOB_CHROMA_CONTEXT
    };
    match block.tx {
        TxSize::Tx4 => coder.code_model(symbol, &t::EOB16[q][p], |m| &mut m.eob16[p]),
        TxSize::Tx8 => coder.code_model(symbol, &t::EOB64[q][p], |m| &mut m.eob64[p]),
        TxSize::Tx16 => coder.code_model(symbol, &t::EOB256[q][p], |m| &mut m.eob256[p]),
        TxSize::Tx32 | TxSize::Tx64 => {
            coder.code_model(symbol, &t::EOB1024[q][p], |m| &mut m.eob1024[p])
        }
    }
}

/// Most significant end-of-block offset bit.
pub(super) fn eob_extra<C: SymbolCoder>(coder: &mut C, symbol: usize, q: usize) -> Result<usize> {
    coder.code_model(symbol, &t::EXTRA[q], |m| &mut m.extra)
}

/// Inter luma transform type for TX4..TX32, by EOB context and size: AVM's
/// `EXT_TX_SET_DCT_IDTX` models (inter set index 3).
pub(super) fn inter_tx_type<C: SymbolCoder>(
    coder: &mut C,
    symbol: usize,
    tx: TxSize,
    eob_context: usize,
) -> Result<usize> {
    let size = tx.index();
    coder.code_model(symbol, &t::INTER_TX[eob_context][size], |m| {
        &mut m.inter_tx[eob_context][size]
    })
}

/// Intra luma transform type for TX4..TX16 under `reduced_tx_set_used`
/// 1 or 3, by size: AVM's `intra_ext_tx_cdf[2]` (two symbols).
pub(super) fn intra_tx_type<C: SymbolCoder>(
    coder: &mut C,
    symbol: usize,
    tx: TxSize,
) -> Result<usize> {
    let size = tx.index();
    coder.code_model(symbol, &t::INTRA_TX[size], |m| &mut m.intra_tx[size])
}

/// Lossless inter TX4: WHT (0) or IDTX (1).
pub(super) fn lossless_inter_tx_type<C: SymbolCoder>(
    coder: &mut C,
    symbol: usize,
) -> Result<usize> {
    coder.code_model(symbol, &LOSSLESS_INTER_TX, |m| &mut m.lossless_inter_tx)
}

/// Base symbol. Luma models are per transform size; chroma models are shared
/// by all sizes. The last coefficient has its own (zero-free) families.
pub(super) fn base<C: SymbolCoder>(
    coder: &mut C,
    symbol: usize,
    block: Block,
    region: Region,
    last: bool,
    ctx: usize,
) -> Result<usize> {
    let (q, tx) = (block.q, block.tx.index());
    match (region, last) {
        (Region::LumaLow, true) => coder.code_model(symbol, &t::BASE_LF_EOB[q][tx][ctx], |m| {
            &mut m.base_lf_eob[tx][ctx]
        }),
        (Region::LumaDefault, true) => coder.code_model(symbol, &t::BASE_EOB[q][tx][ctx], |m| {
            &mut m.base_eob[tx][ctx]
        }),
        (Region::ChromaLow, true) => coder.code_model(symbol, &t::UV_BASE_LF_EOB[q][ctx], |m| {
            &mut m.uv_base_lf_eob[ctx]
        }),
        (Region::ChromaDefault, true) => {
            coder.code_model(symbol, &t::UV_BASE_EOB[q][ctx], |m| &mut m.uv_base_eob[ctx])
        }
        (Region::LumaLow, false) => {
            coder.code_model(symbol, &t::BASE_LF[q][tx][ctx], |m| &mut m.base_lf[tx][ctx])
        }
        (Region::LumaDefault, false) => {
            coder.code_model(symbol, &t::BASE[q][tx][ctx], |m| &mut m.base[tx][ctx])
        }
        (Region::ChromaLow, false) => {
            coder.code_model(symbol, &t::UV_BASE_LF[q][ctx], |m| &mut m.uv_base_lf[ctx])
        }
        (Region::ChromaDefault, false) => {
            coder.code_model(symbol, &t::UV_BASE[q][ctx], |m| &mut m.uv_base[ctx])
        }
    }
}

/// Low-range increment; shared by all sizes. Chroma DC has none.
pub(super) fn low_range<C: SymbolCoder>(
    coder: &mut C,
    symbol: usize,
    q: usize,
    region: Region,
    ctx: usize,
) -> Result<usize> {
    match region {
        Region::LumaLow => coder.code_model(symbol, &t::BR_LF[q][ctx], |m| &mut m.br_lf[ctx]),
        Region::LumaDefault => coder.code_model(symbol, &t::BR[q][ctx], |m| &mut m.br[ctx]),
        Region::ChromaLow | Region::ChromaDefault => {
            coder.code_model(symbol, &t::UV_BR[q][ctx], |m| &mut m.uv_br[ctx])
        }
    }
}

/// Luma DC sign (luma plane type, no hidden parity).
pub(super) fn dc_sign<C: SymbolCoder>(coder: &mut C, symbol: usize, block: Block) -> Result<usize> {
    let ctx = usize::from(block.ctx.dc_sign);
    coder.code_model(symbol, &t::SIGN[block.q][ctx], |m| &mut m.sign[0][ctx])
}
