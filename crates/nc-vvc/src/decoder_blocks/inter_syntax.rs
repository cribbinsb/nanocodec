//! General P-CU motion signalling; arithmetic decoding is shared with our subset.
use super::{Constraint, DecodeError, Parser, Reader, Result, Unit};

#[derive(Debug, Clone, Copy)]
pub(super) enum Inter {
    Merge(u8),
    Amvp {
        reference: u8,
        mvp: bool,
        mvd: [i32; 2],
    },
}
impl Parser<'_> {
    pub(super) fn prediction(
        &mut self,
        r: &mut Reader<'_>,
        unit: &mut Unit,
        constraint: Constraint,
    ) -> Result<bool> {
        if self.header.kind == 2
            || constraint == Constraint::Intra
            || unit.channel == 1
            || unit.node.width * unit.node.height == 16
        {
            return Ok(true);
        }
        let n = unit.node;
        let neighbours = [
            self.neighbour(n.x.wrapping_sub(1), n.y, 0),
            self.neighbour(n.x, n.y.wrapping_sub(1), 0),
        ];
        let skip_context = neighbours
            .iter()
            .filter(|u| u.is_some_and(|u| u.skip))
            .count();
        let intra_context = usize::from(
            neighbours
                .iter()
                .any(|u| u.is_some_and(|u| u.inter.is_none())),
        );
        unit.skip = r.bin(&mut self.contexts.skip[skip_context])?;
        if !unit.skip
            && constraint != Constraint::Inter
            && r.bin(&mut self.contexts.intra[intra_context])?
        {
            return Ok(true);
        }
        unit.inter = Some(if unit.skip || r.bin(&mut self.contexts.merge)? {
            let maximum = self.sequence.tools.max_merge;
            let mut index = 0;
            if maximum > 1 && r.bin(&mut self.contexts.merge_idx)? {
                index = 1;
                while index + 1 < maximum && r.bypass()? {
                    index += 1;
                }
            }
            Inter::Merge(index)
        } else {
            let count = self.header.active[0];
            if count == 0 {
                return Err(DecodeError::Malformed("VVC empty active P reference list"));
            }
            let mut reference = 0;
            if count > 1 && r.bin(&mut self.ref_index[0])? {
                reference = 1;
                if count > 2 && r.bin(&mut self.ref_index[1])? {
                    reference = 2;
                    while reference + 1 < count && r.bypass()? {
                        reference += 1;
                    }
                }
            }
            let mvd = crate::decoder_syntax::read_mvd(r, &mut self.contexts)?;
            let mvp = r.bin(&mut self.contexts.mvp)?;
            Inter::Amvp {
                reference,
                mvp,
                mvd,
            }
        });
        Ok(false)
    }
}
