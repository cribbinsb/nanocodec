//! Motion vector residual syntax: adaptive MVD, the vector precision, the
//! classed and shell-coded residuals and the joint scale.

use super::super::Tile;
use super::super::inter_record::{InterRecord, Reference};
use super::super::motion::Mv;
use super::super::size::BlockSize;
use super::super::syntax::Neighbours;
use super::{
    PRECISION_EIGHTH, PRECISION_INTEGER, REDUCED_PRECISIONS, SHELL_CLASS_BASE, SHELL_LAST_PAIR_SUM,
    ShellModels,
};
use crate::general::sample::Av2Sample;
use nc_common::decode::Result;

/// The inter vectors' shell models.
const INTER_SHELL: ShellModels = ShellModels {
    offset_low: |m, class| &mut m.mv_offset_low[class],
    offset_class2: |m| &mut m.mv_offset_class2,
    offset_high: |m, bit| &mut m.mv_offset_high[bit],
    column_greater: |m, step| &mut m.mv_column_greater[step],
    column_index: |m, context| &mut m.mv_column_index[context],
};

/// Classes 0 and 1 code their offset in one flag, class 2 in a
/// truncated unary of up to three.
const CLASS_TWO: u32 = 2;

const CLASS_TWO_MAX_OFFSET: u32 = 3;

/// Column-index contexts stop at class 3.
const MAX_COLUMN_CONTEXT: u32 = 3;

/// Pair-index steps: the second flag needs a shell index of 4, the
/// uniform remainder of 6.
const PAIR_SECOND_MIN: u32 = 4;

const PAIR_REMAINDER_MIN: u32 = 6;

impl<T: Av2Sample> Tile<'_, '_, T> {
    /// `amvd`: whether the residual is adaptive.
    pub(super) fn amvd(
        &mut self,
        depth: usize,
        neighbours: Neighbours,
        reference: Reference,
        mode_context: usize,
    ) -> Result<bool> {
        let adaptive = |tile: &Self, n: usize| {
            n < neighbours.count && {
                let neighbour = neighbours.at[n].expect("a counted neighbour");
                tile.neighbour_motion(Some(neighbour))[0] == reference
                    && tile.neighbour_value(neighbour, |edge| &edge.amvd) != 0
            }
        };
        let context = usize::from(adaptive(self, 0)) + usize::from(adaptive(self, 1));
        let amvd = self.bool(|m| &mut m.amvd[mode_context][context])?;
        let range = self.reader.range();
        trace!(
            self,
            depth,
            "Post-amvd[ctx={mode_context}|{context},{}]: r={range}",
            u8::from(amvd)
        );
        Ok(amvd)
    }

    /// The residual precision: the frame's, or a reduced one in sequences
    /// with flexible resolution.
    pub(super) fn mv_precision(
        &mut self,
        depth: usize,
        size: BlockSize,
        inter: &InterRecord,
        new_mode: bool,
        precision_context: &mut u8,
    ) -> Result<u8> {
        let mut precision = PRECISION_INTEGER + self.frame.mv_precision;
        if precision > PRECISION_INTEGER
            && !inter.amvd
            && self.sequence.inter.flexible_mv_resolution
            && new_mode
        {
            let [p1, p2] = self.spatial_neighbours(size).map(|neighbour| {
                neighbour.map_or(0, |n| self.neighbour_value(n, |edge| &edge.mv_precision))
            });
            let context = usize::from(p1 & 1) + usize::from(p2 & 1);
            let reduced = !self.bool(|m| &mut m.mv_precision_default[context])?;
            if reduced {
                let rest = usize::from((p1 | p2) >> 1);
                let index = self.symbol(|m| {
                    &mut m.mv_precision[rest][usize::from(precision - PRECISION_INTEGER - 1)]
                })?;
                precision = REDUCED_PRECISIONS[usize::from(precision == PRECISION_EIGHTH)][index];
                *precision_context = 2;
            }
            let range = self.reader.range();
            let (rest, frame) = if reduced {
                (
                    i32::from((p1 | p2) >> 1),
                    i32::from(self.frame.mv_precision) - 1,
                )
            } else {
                (-1, -1)
            };
            trace!(
                self,
                depth, "Post-mv_precision[ctx={context}|{rest}|{frame},{precision}]: r={range}"
            );
        }
        Ok(precision)
    }

    /// An adaptive residual: which components are nonzero, then each
    /// one's magnitude index (dav2d `read_amvd`; signs follow).
    pub(super) fn amvd_residual(&mut self) -> Result<Mv> {
        /// Indices below this step by two from 2; the others are powers
        /// of two.
        const LINEAR_INDICES: usize = 3;
        let joint = self.symbol(|m| &mut m.amvd_joint)?;
        let mut mv = Mv::default();
        let magnitude = |index: usize| {
            if index < LINEAR_INDICES {
                2 + 2 * index as i32
            } else {
                1 << index
            }
        };
        if joint & 2 != 0 {
            mv.y = magnitude(self.symbol(|m| &mut m.amvd_index[0])?);
        }
        if joint & 1 != 0 {
            mv.x = magnitude(self.symbol(|m| &mut m.amvd_index[1])?);
        }
        Ok(mv)
    }

    /// A residual's magnitudes at `precision` (dav2d `read_mv_residual` on
    /// the inter models): the shell class, its offset, the component
    /// split; signs follow.
    pub(super) fn mv_residual(&mut self, precision: u8) -> Result<Mv> {
        let symbols = SHELL_CLASS_BASE + u32::from(precision);
        let lower = symbols >> 1;
        let class = if self.bool(|m| &mut m.mv_shell_set)? {
            let mut class = lower + 1 + self.mv_class_upper(precision)? as u32;
            if u32::from(precision) + class == SHELL_LAST_PAIR_SUM {
                class += u32::from(self.bool(|m| &mut m.mv_shell_last)?);
            }
            class
        } else {
            self.mv_class_lower(precision)? as u32
        };
        self.shell_vector(class, u32::from(precision), &INTER_SHELL)
    }

    /// The lower-half shell class at `precision`.
    fn mv_class_lower(&mut self, precision: u8) -> Result<usize> {
        match precision {
            0 => self.symbol(|m| &mut m.mv_class_low0),
            1 => self.symbol(|m| &mut m.mv_class_low1),
            2 => self.symbol(|m| &mut m.mv_class_low2),
            3 => self.symbol(|m| &mut m.mv_class_low3),
            4 => self.symbol(|m| &mut m.mv_class_low4),
            5 => self.symbol(|m| &mut m.mv_class_low5),
            _ => self.symbol(|m| &mut m.mv_class_low6),
        }
    }

    /// The upper-half shell class at `precision`, from the half's start.
    fn mv_class_upper(&mut self, precision: u8) -> Result<usize> {
        match precision {
            0 => self.symbol(|m| &mut m.mv_class_high0),
            1 => self.symbol(|m| &mut m.mv_class_high1),
            2 => self.symbol(|m| &mut m.mv_class_high2),
            3 => self.symbol(|m| &mut m.mv_class_high3),
            4 => self.symbol(|m| &mut m.mv_class_high4),
            5 => self.symbol(|m| &mut m.mv_class_high5),
            _ => self.symbol(|m| &mut m.mv_class_high6),
        }
    }

    /// A residual's magnitudes from its shell class (dav2d
    /// `read_mv_residual` after the class): the offset in the class, then
    /// how the shell index splits between the components, at
    /// `precision`, in eighth samples.
    pub(in crate::general::block) fn shell_vector(
        &mut self,
        class: u32,
        precision: u32,
        models: &ShellModels,
    ) -> Result<Mv> {
        let offset = match class {
            0 | 1 => u32::from(self.bool(|m| (models.offset_low)(m, class as usize))?),
            CLASS_TWO => {
                let mut offset = u32::from(self.bool(|m| (models.offset_class2)(m))?);
                while offset != 0 && offset < CLASS_TWO_MAX_OFFSET && self.bypass()? {
                    offset += 1;
                }
                offset
            }
            _ => {
                let mut offset = 0;
                for bit in 0..class {
                    offset |=
                        u32::from(self.bool(|m| (models.offset_high)(m, bit as usize))?) << bit;
                }
                offset
            }
        };
        let index = if class == 0 {
            offset
        } else {
            offset + (1 << class)
        };
        if index == 0 {
            return Ok(Mv::default());
        }
        let mut pair = 0;
        if index >= 2 && self.bool(|m| (models.column_greater)(m, 0))? {
            pair = 1;
            if index >= PAIR_SECOND_MIN && self.bool(|m| (models.column_greater)(m, 1))? {
                pair = 2;
                if index >= PAIR_REMAINDER_MIN {
                    pair += self.uniform((index >> 1) - 1)?;
                }
            }
        }
        let shift = u32::from(PRECISION_EIGHTH) - precision;
        let component = |value: u32| (value << shift) as i32;
        if pair * 2 == index {
            let value = component(pair);
            return Ok(Mv { y: value, x: value });
        }
        let context = class.min(MAX_COLUMN_CONTEXT) as usize;
        let row_smaller = self.bool(|m| (models.column_index)(m, context))?;
        let (small, large) = (component(pair), component(index - pair));
        Ok(if row_smaller {
            Mv { y: small, x: large }
        } else {
            Mv { y: large, x: small }
        })
    }
}

/// Scale a joint mode's projected residual (dav2d `jmvd_scale`): adaptive
/// residuals double or halve both components, others one of them.
pub(super) fn joint_scale_residual(mv: &mut Mv, amvd: bool, mode: usize) {
    match (amvd, mode) {
        (true, 1) => {
            mv.y *= 2;
            mv.x *= 2;
        }
        (true, 2) => {
            mv.y /= 2;
            mv.x /= 2;
        }
        (false, 1) => mv.y *= 2,
        (false, 2) => mv.x *= 2,
        (false, 3) => mv.y /= 2,
        (false, 4) => mv.x /= 2,
        _ => {}
    }
}
