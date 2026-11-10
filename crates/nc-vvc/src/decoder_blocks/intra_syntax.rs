//! General intra tools and transform-skip flags (§7.3.11), sharing ordinary MPM syntax.
//! Contexts and conditional syntax checked against BSD-Clear `VVdeC`.
use super::{Context, DecodeError, Parser, Reader, Result, Split, Transform, Unit, intra};

pub(super) struct Models {
    bdpcm: [Context; 4],
    mip: [Context; 4],
    reference_line: [Context; 2],
    skip: [Context; 2],
    bdpcm_cbf: [Context; 3],
}
impl Models {
    pub fn new(qp: u32, inter: bool) -> Self {
        let bank = |intra: [u8; 4], predicted: [u8; 4], windows: [u8; 4]| {
            std::array::from_fn(|i| {
                Context::new(if inter { predicted[i] } else { intra[i] }, windows[i], qp)
            })
        };
        Self {
            bdpcm: bank([19, 35, 1, 27], [40, 36, 0, 13], [1, 4, 1, 0]),
            mip: bank([33, 49, 50, 25], [41, 57, 58, 26], [9, 10, 9, 6]),
            reference_line: [
                Context::new(25, 5, qp),
                Context::new(if inter { 58 } else { 60 }, 8, qp),
            ],
            skip: [Context::new(25, 1, qp), Context::new(9, 1, qp)],
            bdpcm_cbf: [
                Context::new(if inter { 5 } else { 12 }, 1, qp),
                Context::new(if inter { 28 } else { 21 }, 0, qp),
                Context::new(if inter { 45 } else { 36 }, 0, qp),
            ],
        }
    }
}
impl Parser<'_> {
    fn bdpcm(&mut self, r: &mut Reader<'_>, unit: &mut Unit, channel: usize) -> Result<()> {
        let Some(log2) = self.sequence.transforms.skip_log2 else {
            return Ok(());
        };
        let node = unit.node;
        if self.sequence.transforms.bdpcm
            && node.width >> channel <= 1 << log2
            && node.height >> channel <= 1 << log2
            && r.bin(&mut self.intra_models.bdpcm[2 * channel])?
        {
            unit.bdpcm[channel] =
                1 + u8::from(r.bin(&mut self.intra_models.bdpcm[2 * channel + 1])?);
        }
        Ok(())
    }
    pub(super) fn luma_prediction(&mut self, r: &mut Reader<'_>, unit: &mut Unit) -> Result<()> {
        self.bdpcm(r, unit, 0)?;
        if unit.bdpcm[0] != 0 {
            unit.luma_mode = if unit.bdpcm[0] == 2 {
                intra::VERTICAL
            } else {
                intra::HORIZONTAL
            };
            return Ok(());
        }
        let node = unit.node;
        if self.sequence.tools.mip {
            let context = if node.width > 2 * node.height || node.height > 2 * node.width {
                3
            } else {
                [
                    (node.x.wrapping_sub(1), node.y),
                    (node.x, node.y.wrapping_sub(1)),
                ]
                .into_iter()
                .filter(|&(x, y)| self.neighbour(x, y, 0).is_some_and(|u| u.mip.is_some()))
                .count()
            };
            if r.bin(&mut self.intra_models.mip[context])? {
                let transpose = r.bypass()?;
                let count: u32 = if node.width == 4 && node.height == 4 {
                    16
                } else if node.width == 4
                    || node.height == 4
                    || (node.width == 8 && node.height == 8)
                {
                    8
                } else {
                    6
                };
                let bits = count.ilog2();
                let threshold = (1 << (bits + 1)) - count;
                let mut mode = r.bypass_bits(bits)?;
                if mode >= threshold {
                    mode = 2 * mode + u32::from(r.bypass()?) - threshold;
                }
                unit.mip = Some((mode as u8, transpose));
                return Ok(());
            }
        }
        if self.sequence.tools.mrl
            && !node.y.is_multiple_of(1 << self.sequence.ctu_log2)
            && r.bin(&mut self.intra_models.reference_line[0])?
        {
            unit.reference_line = if r.bin(&mut self.intra_models.reference_line[1])? {
                2
            } else {
                1
            };
        }
        let left = self
            .neighbour(node.x.wrapping_sub(1), node.y + node.height - 1, 0)
            .map_or(intra::PLANAR, |u| u.luma_mode);
        let above = if node.y.is_multiple_of(1 << self.sequence.ctu_log2) {
            intra::PLANAR
        } else {
            self.neighbour(node.x + node.width - 1, node.y.wrapping_sub(1), 0)
                .map_or(intra::PLANAR, |u| u.luma_mode)
        };
        let candidates = intra::mpm(left, above);
        unit.luma_mode = if unit.reference_line == 0 {
            intra::mode(r, &mut self.contexts, candidates, intra::PLANAR, false)?
        } else {
            let mut index = 1;
            while index < 5 && r.bypass()? {
                index += 1;
            }
            candidates[index]
        };
        Ok(())
    }
    pub(super) fn chroma_prediction(&mut self, r: &mut Reader<'_>, unit: &mut Unit) -> Result<()> {
        self.bdpcm(r, unit, 1)?;
        if unit.bdpcm[1] != 0 {
            unit.chroma_mode = if unit.bdpcm[1] == 2 {
                intra::VERTICAL
            } else {
                intra::HORIZONTAL
            };
            return Ok(());
        }
        let node = unit.node;
        if !unit.combined {
            unit.luma_mode = self
                .neighbour(node.x + node.width / 2, node.y + node.height / 2, 0)
                .ok_or(DecodeError::Malformed("VVC missing collocated luma"))?
                .luma_mode;
        }
        unit.chroma_mode =
            if self.sequence.tools.cclm && self.cclm_allowed(unit) && r.bin(&mut self.cclm[0])? {
                67 + if r.bin(&mut self.cclm[1])? {
                    1 + u8::from(r.bypass()?)
                } else {
                    0
                }
            } else {
                crate::chroma::code(r, &mut self.contexts, unit.luma_mode, unit.luma_mode)?
            };
        Ok(())
    }
    fn cclm_allowed(&self, unit: &Unit) -> bool {
        if self.header.kind != 2 || self.sequence.ctu_log2 <= 5 {
            return true;
        }
        let [first, second] = unit.node.cclm_splits;
        let chroma = first == Split::Quad
            || first == Split::None
            || (first == Split::Horizontal && matches!(second, Split::None | Split::Vertical));
        let depth = self.sequence.ctu_log2 - 6;
        let luma = self
            .neighbour(unit.node.x, unit.node.y, 0)
            .is_some_and(|u| u.node.qt_depth > depth || u.node.mtt_depth == 0);
        chroma && luma
    }
    pub(super) fn coded_flag(
        &mut self,
        r: &mut Reader<'_>,
        unit: &Unit,
        plane: usize,
        previous: bool,
    ) -> Result<bool> {
        let channel = usize::from(plane != 0);
        let context = if unit.bdpcm[channel] != 0 {
            &mut self.intra_models.bdpcm_cbf[plane]
        } else {
            match plane {
                0 => &mut self.contexts.cbf_y,
                1 => &mut self.contexts.cbf_cb,
                _ => &mut self.contexts.cbf_cr[usize::from(previous)],
            }
        };
        r.bin(context)
    }
    pub(super) fn transform_skip(
        &mut self,
        r: &mut Reader<'_>,
        unit: &Unit,
        transform: &mut Transform,
        plane: usize,
    ) -> Result<()> {
        let channel = usize::from(plane != 0);
        transform.skip[plane] = unit.bdpcm[channel] != 0;
        if !transform.skip[plane]
            && self.sequence.transforms.skip_log2.is_some_and(|log2| {
                transform.block.width() >> channel <= 1 << log2
                    && transform.block.height() >> channel <= 1 << log2
            })
        {
            transform.skip[plane] = r.bin(&mut self.intra_models.skip[channel])?;
        }
        Ok(())
    }
}
