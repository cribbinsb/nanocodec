//! General CU modes and residual syntax using the existing CABAC helpers.
use super::{Constraint, DecodeError, Inter, Node, Parser, Reader, Result, Unit, coeff, intra};
impl Parser<'_> {
    pub(super) fn unit(
        &mut self,
        r: &mut Reader<'_>,
        node: Node,
        channel: usize,
        combined: bool,
        constraint: Constraint,
    ) -> Result<()> {
        if node.outside(self.dimensions) {
            return Err(DecodeError::Malformed("VVC coding unit outside picture"));
        }
        let max_transform = 1 << self.sequence.max_transform_log2;
        if node.width >> channel > max_transform || node.height >> channel > max_transform {
            return Err(DecodeError::Unsupported("VVC transform tree split"));
        }
        let mut unit = Unit {
            node,
            channel,
            combined,
            inter: None,
            motion: None,
            skip: false,
            luma_mode: intra::PLANAR,
            chroma_mode: intra::PLANAR,
            joint: 0,
            levels: std::array::from_fn(|_| Vec::new()),
        };
        let intra = self.prediction(r, &mut unit, constraint)?;
        if unit.skip
            || (matches!(unit.inter, Some(Inter::Amvp { .. }))
                && !r.bin(&mut self.contexts.root_cbf)?)
        {
            self.finish_unit(unit);
            return Ok(());
        }
        if intra && channel == 0 {
            let left = self
                .neighbour(node.x.wrapping_sub(1), node.y + node.height - 1, 0)
                .map_or(intra::PLANAR, |u| u.luma_mode);
            let above = if node.y.is_multiple_of(1 << self.sequence.ctu_log2) {
                intra::PLANAR
            } else {
                self.neighbour(node.x + node.width - 1, node.y.wrapping_sub(1), 0)
                    .map_or(intra::PLANAR, |u| u.luma_mode)
            };
            unit.luma_mode = intra::mode(
                r,
                &mut self.contexts,
                intra::mpm(left, above),
                intra::PLANAR,
                // This decoder rejects ISP streams (`sequence.tools.isp`).
                false,
            )?;
        }
        if intra && (channel != 0 || combined) {
            if !combined {
                unit.luma_mode = self
                    .neighbour(node.x + node.width / 2, node.y + node.height / 2, 0)
                    .ok_or(DecodeError::Malformed("VVC missing collocated luma"))?
                    .luma_mode;
            }
            unit.chroma_mode = if self.sequence.tools.cclm && r.bin(&mut self.cclm[0])? {
                // Modes 67/68/69 denote both/left/top cross-component prediction.
                67 + if r.bin(&mut self.cclm[1])? {
                    1 + u8::from(r.bypass()?)
                } else {
                    0
                }
            } else {
                crate::chroma::code(r, &mut self.contexts, unit.luma_mode, unit.luma_mode)?
            };
        }
        let mut cbf = [false; 3];
        if channel != 0 || combined {
            cbf[1] = r.bin(&mut self.contexts.cbf_cb)?;
            cbf[2] = r.bin(&mut self.contexts.cbf_cr[usize::from(cbf[1])])?;
        }
        if channel == 0 {
            cbf[0] = (!intra && !cbf[1] && !cbf[2]) || r.bin(&mut self.contexts.cbf_y)?;
        }
        let mask = 2 * u8::from(cbf[1]) + u8::from(cbf[2]);
        if self.sequence.transforms.joint_cbcr
            && ((intra && mask != 0) || mask == 3)
            && r.bin(&mut self.joint[usize::from(mask - 1)])?
        {
            unit.joint = mask;
        }
        for (plane, present) in cbf.into_iter().enumerate() {
            if present && !(plane == 2 && unit.joint == 3) {
                let channel = usize::from(plane != 0);
                unit.levels[plane] = coeff::read(
                    r,
                    &mut self.coefficients,
                    node.width >> channel,
                    node.height >> channel,
                    channel,
                    self.header.dependent_quant,
                    self.header.sign_hiding,
                )?;
            }
        }
        self.finish_unit(unit);
        Ok(())
    }
    fn finish_unit(&mut self, unit: Unit) {
        let node = unit.node;
        let index = self.units.len();
        for y in (node.y..node.y + node.height).step_by(4) {
            for x in (node.x..node.x + node.width).step_by(4) {
                for channel in if unit.combined {
                    0..2
                } else {
                    unit.channel..unit.channel + 1
                } {
                    self.grid[channel][y / 4 * self.stride + x / 4] = Some(index);
                }
            }
        }
        self.units.push(unit);
    }
}
