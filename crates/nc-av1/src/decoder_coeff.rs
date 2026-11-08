//! Independent inverse coefficient syntax; contexts follow AV1 §5.11.39.
use super::{
    CoeffCdfs, EOB_GROUP_START, EOB_OFFSET_BITS, LevelMap, MAX_BASE_BR_RANGE, NUM_BASE_LEVELS,
    PlaneType, TxSize, TxbContext, base_eob_context, nz_map_ctx_offset, scan,
};
use crate::decoder_range::SymbolReader;
use nc_common::decode::DecodeError;

/// Longest Golomb code (prefix zeros plus the leading one) of a coefficient
/// remainder (AV1 §5.11.39 `read_golomb`). libaom rejects longer codes, so
/// conformant streams stay within it; the dequantiser (§7.12.3) wraps and
/// clips any level this admits, so no smaller "subset" cap is needed.
const MAX_GOLOMB_LENGTH: u32 = 20;

impl CoeffCdfs {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn read(
        &mut self,
        r: &mut SymbolReader<'_>,
        tx: TxSize,
        plane: PlaneType,
        inter: bool,
        mode: usize,
        ctx: TxbContext,
        levels: &mut [i32],
    ) -> Result<usize, DecodeError> {
        levels.fill(0);
        let t = tx.index();
        let p = plane as usize;
        if r.boolean(&mut self.txb_skip[t][ctx.skip])? {
            return Ok(0);
        }
        if plane == PlaneType::Luma {
            self.read_tx_type(r, tx, inter, mode)?;
        }
        let eob = self.read_eob(r, tx, p)?;
        let order = scan(tx);
        let n = tx.coded_size();
        if eob > order.len() {
            return Err(DecodeError::Malformed("AV1 EOB exceeds transform"));
        }
        let nz_offsets = nz_map_ctx_offset(tx);
        let mut map = LevelMap::new();
        for c in (0..eob).rev() {
            let pos = usize::from(order[c]);
            let row = pos & (n - 1);
            let col = pos >> tx.coded_log2();
            let at = LevelMap::index(row, col);
            let (base_sum, br_sum) = map.neighbour_sums(at);
            let mut level = if c == eob - 1 {
                r.symbol(&mut self.base_eob[t][p][base_eob_context(c, n)], 3)? as i32 + 1
            } else {
                r.symbol(
                    &mut self.base[t][p][LevelMap::base_context(pos, base_sum, nz_offsets[pos])],
                    4,
                )? as i32
            };
            if level > NUM_BASE_LEVELS {
                let cdf = &mut self.br[t.min(3)][p][LevelMap::br_context(pos, row, col, br_sum)];
                for _ in 0..4 {
                    let extra = r.symbol(cdf, 4)? as i32;
                    level += extra;
                    if extra < 3 {
                        break;
                    }
                }
            }
            map.set(at, level);
            levels[pos] = level;
        }
        for (c, &position) in order[..eob].iter().enumerate() {
            let position = usize::from(position);
            let level = &mut levels[position];
            if *level == 0 {
                continue;
            }
            let negative = if c == 0 {
                r.boolean(&mut self.dc_sign[p][ctx.dc_sign])?
            } else {
                r.literal(1)? != 0
            };
            if *level >= MAX_BASE_BR_RANGE {
                let mut zeros = 0;
                while r.literal(1)? == 0 {
                    zeros += 1;
                    if zeros >= MAX_GOLOMB_LENGTH {
                        return Err(DecodeError::Malformed("AV1 coefficient magnitude"));
                    }
                }
                let extra = (1u32 << zeros) + r.literal(zeros)? - 1;
                *level += extra as i32;
            }
            if negative {
                *level = -*level;
            }
        }
        Ok(eob)
    }
    fn read_eob(
        &mut self,
        r: &mut SymbolReader<'_>,
        tx: TxSize,
        p: usize,
    ) -> Result<usize, DecodeError> {
        let point = 1 + match tx {
            TxSize::Tx4x4 => r.symbol(&mut self.eob_pt_16[p][0], 5)?,
            TxSize::Tx8x8 => r.symbol(&mut self.eob_pt_64[p][0], 7)?,
            TxSize::Tx16x16 => r.symbol(&mut self.eob_pt_256[p][0], 9)?,
            _ => r.symbol(&mut self.eob_pt_1024[p][0], 11)?,
        };
        let bits = EOB_OFFSET_BITS[point];
        let mut extra = 0;
        if bits > 0 {
            extra = usize::from(r.boolean(&mut self.eob_extra[tx.index()][p][point - 3])?)
                << (bits - 1);
            extra |= r.literal(bits - 1)? as usize;
        }
        Ok(EOB_GROUP_START[point] + extra)
    }
    fn read_tx_type(
        &mut self,
        r: &mut SymbolReader<'_>,
        tx: TxSize,
        inter: bool,
        mode: usize,
    ) -> Result<(), DecodeError> {
        let (symbol, expected) = if inter {
            let (set, expected, n) = match tx {
                TxSize::Tx64x64 => return Ok(()),
                TxSize::Tx32x32 => (3, 1, 2),
                TxSize::Tx16x16 => (2, 3, 12),
                _ => (1, 7, 16),
            };
            (
                r.symbol(&mut self.inter_tx_type[set][tx.index()], n)?,
                expected,
            )
        } else {
            let (set, n) = match tx {
                TxSize::Tx64x64 | TxSize::Tx32x32 => return Ok(()),
                TxSize::Tx16x16 => (2, 5),
                _ => (1, 7),
            };
            (
                r.symbol(&mut self.intra_tx_type[set][tx.index()][mode], n)?,
                1,
            )
        };
        if symbol != expected {
            return Err(DecodeError::Unsupported("AV1 non-DCT transform"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coeff::end_of_block;
    use crate::range_coder::SymbolWriter;
    #[test]
    fn all_sizes_levels_and_adaptation_roundtrip() {
        for q in 0..4 {
            for tx in [
                TxSize::Tx4x4,
                TxSize::Tx8x8,
                TxSize::Tx16x16,
                TxSize::Tx32x32,
                TxSize::Tx64x64,
            ] {
                let mut encoder = CoeffCdfs::new(q);
                let mut decoder = encoder.clone();
                for inter in [false, true] {
                    for pattern in 0..4 {
                        let n = tx.coded_size() * tx.coded_size();
                        let mut levels = vec![0; n];
                        for (i, v) in levels.iter_mut().enumerate() {
                            *v = match pattern {
                                0 => 0,
                                1 => {
                                    if i == 0 {
                                        -32_768
                                    } else {
                                        0
                                    }
                                }
                                2 => {
                                    if i % 7 == 0 {
                                        (i % 39) as i32 - 19
                                    } else {
                                        0
                                    }
                                }
                                _ => {
                                    if i % 3 == 0 {
                                        1 << 19
                                    } else {
                                        -17
                                    }
                                }
                            };
                        }
                        let eob = end_of_block(tx, &levels);
                        let ctx = TxbContext {
                            skip: 0,
                            dc_sign: 1,
                        };
                        let mut writer = SymbolWriter::new();
                        encoder.write(
                            &mut writer,
                            tx,
                            PlaneType::Luma,
                            inter,
                            0,
                            ctx,
                            &levels,
                            eob,
                        );
                        let bytes = writer.finish();
                        let mut reader = SymbolReader::new(&bytes).unwrap();
                        let mut actual = vec![0; n];
                        assert_eq!(
                            decoder
                                .read(&mut reader, tx, PlaneType::Luma, inter, 0, ctx, &mut actual)
                                .unwrap(),
                            eob
                        );
                        assert_eq!(actual, levels);
                    }
                }
            }
        }
    }
}
