//! Independent AV1 signed motion-difference parsing (AV1 §5.11.32
//! `read_mv`, §5.11.33 `read_mv_component`).
use super::{Av1Mv, ComponentCdfs, MvCdfs};
use crate::decoder_range::SymbolReader;
use nc_common::decode::DecodeError;

/// `mv_class` symbols.
const MV_CLASSES: usize = 11;
/// `mv_class0_fr` / `mv_fr` symbols (quarter samples).
const MV_FR_SYMBOLS: usize = 4;
/// `mv_fr` of a vector coded in whole samples (`force_integer_mv`).
const INTEGER_FR: i32 = 3;

/// The precision differences are coded at (§5.11.32 `MvCtx` aside).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MvPrecision {
    /// `force_integer_mv`: whole samples, no fraction coded.
    Integer,
    /// Quarter samples (`allow_high_precision_mv` 0).
    Quarter,
    /// Eighth samples.
    Eighth,
}

impl MvCdfs {
    /// `read_mv`: a difference at `precision` added to `pred`.
    pub(crate) fn read(
        &mut self,
        r: &mut SymbolReader<'_>,
        pred: Av1Mv,
        precision: MvPrecision,
    ) -> Result<Av1Mv, DecodeError> {
        let joint = r.symbol(&mut self.joint, 4)?;
        let row = if joint & 2 != 0 {
            self.components[0].read(r, precision)?
        } else {
            0
        };
        let col = if joint & 1 != 0 {
            self.components[1].read(r, precision)?
        } else {
            0
        };
        Av1Mv::checked(i32::from(pred.row) + row, i32::from(pred.col) + col)
            .ok_or(DecodeError::Malformed("AV1 motion vector range"))
    }
}

impl ComponentCdfs {
    fn read(
        &mut self,
        r: &mut SymbolReader<'_>,
        precision: MvPrecision,
    ) -> Result<i32, DecodeError> {
        let negative = r.boolean(&mut self.sign)?;
        let class = r.symbol(&mut self.class, MV_CLASSES)?;
        let class0 = class == 0;
        let integer = if class0 {
            i32::from(r.boolean(&mut self.class0)?)
        } else {
            let mut integer = 0;
            for i in 0..class {
                integer |= i32::from(r.boolean(&mut self.bits[i])?) << i;
            }
            integer
        };
        let (fraction, high) = if precision == MvPrecision::Integer {
            (INTEGER_FR, 1)
        } else {
            let fr = if class0 {
                &mut self.class0_fr[integer as usize]
            } else {
                &mut self.fr
            };
            let fraction = r.symbol(fr, MV_FR_SYMBOLS)? as i32;
            // Without high precision the eighth bit is inferred as 1.
            let high = if precision == MvPrecision::Eighth {
                let hp = if class0 {
                    &mut self.class0_hp
                } else {
                    &mut self.hp
                };
                i32::from(r.boolean(hp)?)
            } else {
                1
            };
            (fraction, high)
        };
        let base = if class0 { 0 } else { 2 << (class + 2) };
        let magnitude = base + ((integer << 3) | (fraction << 1) | high) + 1;
        Ok(if negative { -magnitude } else { magnitude })
    }
}
