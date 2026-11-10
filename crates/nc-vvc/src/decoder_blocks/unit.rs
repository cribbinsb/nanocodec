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
        if node.width > max_transform || node.height > max_transform {
            return Err(DecodeError::Unsupported("VVC transform tree split"));
        }
        if node.width >> channel > 32 || node.height >> channel > 32 {
            return Err(DecodeError::Unsupported("VVC general 64-point transform"));
        }
        let mut unit = Unit {
            node,
            channel,
            combined,
            inter: None,
            motion: None,
            skip: false,
            bdpcm: [0; 2],
            mip: None,
            reference_line: 0,
            skip_transform: [false; 3],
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
            self.luma_prediction(r, &mut unit)?;
        }
        if intra && (channel != 0 || combined) {
            self.chroma_prediction(r, &mut unit)?;
        }
        let mut cbf = [false; 3];
        if channel != 0 || combined {
            cbf[1] = self.coded_flag(r, &unit, 1, false)?;
            cbf[2] = self.coded_flag(r, &unit, 2, cbf[1])?;
        }
        if channel == 0 {
            cbf[0] = (!intra && !cbf[1] && !cbf[2]) || self.coded_flag(r, &unit, 0, false)?;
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
                self.transform_skip(r, &mut unit, plane)?;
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
