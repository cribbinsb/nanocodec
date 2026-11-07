//! Independent AV1 signed motion-difference parsing (AV1 §5.11.32–33).
use super::{Av1Mv, ComponentCdfs, MvCdfs};
use crate::decoder_range::SymbolReader;
use nc_common::decode::DecodeError;
impl MvCdfs {
    pub(crate) fn read(
        &mut self,
        r: &mut SymbolReader<'_>,
        pred: Av1Mv,
    ) -> Result<Av1Mv, DecodeError> {
        let joint = r.symbol(&mut self.joint, 4)?;
        let row = if joint & 2 != 0 {
            self.components[0].read(r)?
        } else {
            0
        };
        let col = if joint & 1 != 0 {
            self.components[1].read(r)?
        } else {
            0
        };
        let mv = Av1Mv {
            row: pred.row + row,
            col: pred.col + col,
        };
        if mv.row.abs() > 32768 || mv.col.abs() > 32768 {
            return Err(DecodeError::Malformed("AV1 motion vector range"));
        }
        Ok(mv)
    }
}
impl ComponentCdfs {
    fn read(&mut self, r: &mut SymbolReader<'_>) -> Result<i32, DecodeError> {
        let negative = r.boolean(&mut self.sign)?;
        let class = r.symbol(&mut self.class, 11)?;
        let (integer, fraction) = if class == 0 {
            let integer = usize::from(r.boolean(&mut self.class0)?);
            (
                integer as i32,
                r.symbol(&mut self.class0_fr[integer], 4)? as i32,
            )
        } else {
            let mut integer = 0;
            for i in 0..class {
                integer |= i32::from(r.boolean(&mut self.bits[i])?) << i;
            }
            (integer, r.symbol(&mut self.fr, 4)? as i32)
        };
        let base = if class == 0 { 0 } else { 2 << (class + 2) };
        let magnitude = base + (integer << 3) + (fraction << 1) + 2;
        Ok(if negative { -magnitude } else { magnitude })
    }
}
