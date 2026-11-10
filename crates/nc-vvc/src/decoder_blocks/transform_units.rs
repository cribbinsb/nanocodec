//! General transform-unit geometry and residual syntax, using shared block/tiling helpers.
use super::{DecodeError, Node, Parser, Reader, Result, Unit, coeff};
use nc_encoder::Block;

#[derive(Debug)]
pub(super) struct Transform {
    pub block: Block,
    pub joint: u8,
    pub skip: [bool; 3],
    pub levels: [Vec<i32>; 3],
}
impl Transform {
    fn empty(block: Block) -> Self {
        Self {
            block,
            joint: 0,
            skip: [false; 3],
            levels: std::array::from_fn(|_| Vec::new()),
        }
    }
}

/// Preserve CU geometry for contexts while tiling coefficient storage separately.
/// Up to 64x64 uses the same transform partitioner as our encoder/subset decoder.
pub(super) fn empty_units(node: Node, channel: usize, max_log2: u8) -> Result<Vec<Transform>> {
    let block = Block::rect(
        node.x,
        node.y,
        node.width.ilog2() as u8,
        node.height.ilog2() as u8,
    );
    if max_log2 == 6 {
        if node.width >> channel > 32 || node.height >> channel > 32 {
            return Err(DecodeError::Unsupported("VVC general 64-point transform"));
        }
        return Ok(vec![Transform::empty(block)]);
    }
    if max_log2 != crate::transform_tree::MAX_TB_LOG2 {
        return Err(DecodeError::Unsupported("VVC general transform size"));
    }
    let mut units = Vec::new();
    // A 128-wide CU's transform order visits each 64x64 quadrant before the
    // next. The shared helper handles the remaining halves/quadrants exactly.
    for y in (node.y..node.y + node.height).step_by(64) {
        for x in (node.x..node.x + node.width).step_by(64) {
            let region = Block::rect(x, y, block.log2_width.min(6), block.log2_height.min(6));
            units.extend(crate::transform_tree::units(&region).map(Transform::empty));
        }
    }
    Ok(units)
}

impl Parser<'_> {
    pub(super) fn residuals(&mut self, reader: &mut Reader<'_>, unit: &mut Unit) -> Result<()> {
        let mut transforms = std::mem::take(&mut unit.transforms);
        let split = transforms.len() != 1;
        for transform in &mut transforms {
            self.residual_unit(reader, unit, transform, split)?;
        }
        unit.transforms = transforms;
        Ok(())
    }
    fn residual_unit(
        &mut self,
        reader: &mut Reader<'_>,
        unit: &Unit,
        transform: &mut Transform,
        split: bool,
    ) -> Result<()> {
        let intra = unit.inter.is_none();
        let mut cbf = [false; 3];
        if unit.channel != 0 || unit.combined {
            cbf[1] = self.coded_flag(reader, unit, 1, false)?;
            cbf[2] = self.coded_flag(reader, unit, 2, cbf[1])?;
        }
        if unit.channel == 0 {
            cbf[0] = (!intra && !split && !cbf[1] && !cbf[2])
                || self.coded_flag(reader, unit, 0, false)?;
        }
        let mask = 2 * u8::from(cbf[1]) + u8::from(cbf[2]);
        if self.sequence.transforms.joint_cbcr
            && ((intra && mask != 0) || mask == 3)
            && reader.bin(&mut self.joint[usize::from(mask - 1)])?
        {
            transform.joint = mask;
        }
        for (plane, present) in cbf.into_iter().enumerate() {
            if present && !(plane == 2 && transform.joint == 3) {
                self.transform_skip(reader, unit, transform, plane)?;
                let channel = usize::from(plane != 0);
                transform.levels[plane] = coeff::read(
                    reader,
                    &mut self.coefficients,
                    transform.block.width() >> channel,
                    transform.block.height() >> channel,
                    channel,
                    self.header.dependent_quant,
                    self.header.sign_hiding,
                )?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn transforms_visit_64_regions_in_normative_order() {
        let units = empty_units(Node::root(0, 0, 128), 0, 5).unwrap();
        let positions: Vec<_> = units
            .iter()
            .map(|u| (u.block.x / 32, u.block.y / 32))
            .collect();
        assert_eq!(
            positions,
            [
                (0, 0),
                (1, 0),
                (0, 1),
                (1, 1),
                (2, 0),
                (3, 0),
                (2, 1),
                (3, 1),
                (0, 2),
                (1, 2),
                (0, 3),
                (1, 3),
                (2, 2),
                (3, 2),
                (2, 3),
                (3, 3)
            ]
        );
        assert!(
            units
                .iter()
                .all(|u| u.block.width() == 32 && u.block.height() == 32)
        );
    }
    #[test]
    fn chroma_splits_follow_luma_transform_limit() {
        let node = Node::root(0, 0, 64);
        assert_eq!(empty_units(node, 1, 5).unwrap().len(), 4);
        assert_eq!(empty_units(node, 1, 6).unwrap().len(), 1);
        assert!(empty_units(node, 0, 6).is_err());
    }
}
