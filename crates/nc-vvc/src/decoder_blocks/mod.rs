//! H.266 intra coding trees, using the shared CABAC and intra-mode syntax.
//! General-tree syntax follows BSD-Clear `VVdeC`; see `THIRD_PARTY.md`.
mod cclm;
mod coeff;
mod deblock;
pub(super) use deblock::apply as deblock;
mod reconstruct;
mod references;
pub(super) use reconstruct::reconstruct;
mod transform;
mod tree;
use crate::{
    contexts::{Context, Contexts},
    decoder_cabac::Reader,
    decoder_headers::{PictureParameters, Sequence, SliceHeader},
    intra,
};
use nc_common::decode::{DecodeError, Result};
pub(super) use transform::inverse_residuals;
use tree::{Node, Split};

#[derive(Debug)]
pub(super) struct Unit {
    node: Node,
    channel: usize,
    luma_mode: u8,
    chroma_mode: u8,
    joint: u8,
    levels: [Vec<i32>; 3],
}
struct Parser<'a> {
    sequence: &'a Sequence,
    header: &'a SliceHeader,
    dimensions: [usize; 2],
    stride: usize,
    grid: [Vec<Option<usize>>; 2],
    units: Vec<Unit>,
    contexts: Contexts,
    trees: tree::Models,
    coefficients: coeff::Models,
    cclm: [Context; 2],
    joint: [Context; 3],
}

/// Decode supported general intra syntax before reconstruction. Unsupported tools
/// are rejected before their conditionally present CABAC bins can be misread.
pub(super) fn parse(
    bytes: &[u8],
    s: &Sequence,
    p: &PictureParameters,
    h: &SliceHeader,
) -> Result<Vec<Unit>> {
    if h.kind != 2
        || !h.picture.output
        || h.picture.gdr
        || !s.tools.ladf.is_empty()
        || h.picture.boundaries.iter().any(|v| !v.is_empty())
        || s.ctu_log2 > 5
        || !s.chroma
        || !s.dual_tree
        || s.tools.mip
        || s.tools.mrl
        || s.tools.isp
        || s.tools.palette
        || s.tools.ibc
        || s.transforms.skip_log2.is_some()
        || s.transforms.mts[0]
        || s.transforms.lfnst
        || p.cu_qp_delta
        || h.cu_chroma_offsets
        || h.sao.iter().any(|&v| v)
        || h.alf.enabled.iter().any(|&v| v)
        || h.lmcs
        || h.scaling
        || s.entropy_sync
        || !h.entry_offsets.is_empty()
        || p.partitioning.tiles.iter().any(|v| v.len() != 1)
    {
        return Err(DecodeError::Unsupported("VVC general coding tools"));
    }
    let dimensions = p.dimensions.map(|v| v as usize);
    let stride = dimensions[0].div_ceil(4);
    let cells = stride * dimensions[1].div_ceil(4);
    let qp = h.qp as u32;
    let mut parser = Parser {
        sequence: s,
        header: h,
        dimensions,
        stride,
        grid: [vec![None; cells], vec![None; cells]],
        units: Vec::new(),
        contexts: Contexts::new(qp, false),
        trees: tree::Models::new(qp),
        coefficients: coeff::Models::new(qp, false),
        cclm: [Context::new(59, 4, qp), Context::new(27, 9, qp)],
        joint: std::array::from_fn(|i| Context::new([12, 21, 35][i], [1, 1, 0][i], qp)),
    };
    let mut reader = Reader::new(
        bytes
            .get(h.payload_offset..)
            .ok_or(DecodeError::Truncated)?,
    )?;
    let ctu = 1 << s.ctu_log2;
    for y in (0..dimensions[1]).step_by(ctu) {
        for x in (0..dimensions[0]).step_by(ctu) {
            for channel in 0..2 {
                parser.tree(&mut reader, Node::root(x, y, ctu), channel)?;
            }
        }
    }
    if !reader.terminate()? {
        return Err(DecodeError::Malformed("VVC slice CABAC termination"));
    }
    Ok(parser.units)
}
impl Parser<'_> {
    fn neighbour(&self, x: usize, y: usize, channel: usize) -> Option<&Unit> {
        if x >= self.dimensions[0] || y >= self.dimensions[1] {
            return None;
        }
        self.grid[channel][y / 4 * self.stride + x / 4].map(|index| &self.units[index])
    }
    fn tree(&mut self, r: &mut Reader<'_>, node: Node, channel: usize) -> Result<()> {
        if node.x >= self.dimensions[0] || node.y >= self.dimensions[1] {
            return Ok(());
        }
        if node.width < 4 || node.height < 4 || node.qt_depth + node.mtt_depth > 16 {
            return Err(DecodeError::Malformed("VVC coding tree depth/size"));
        }
        let partition = &self.header.picture.partitions[if channel == 0 { 0 } else { 2 }];
        let limits = tree::Limits {
            min_qt: 1 << partition.min_qt_log2,
            min_cb: 1 << self.sequence.min_cb_log2,
            max_bt: 1 << partition.max_bt_log2,
            max_tt: 1 << partition.max_tt_log2,
            max_depth: partition.mtt_depth,
            chroma: channel != 0,
            dual: true,
        };
        let neighbours = [
            self.neighbour(node.x.wrapping_sub(1), node.y, channel),
            self.neighbour(node.x, node.y.wrapping_sub(1), channel),
        ]
        .map(|u| u.map(|u| u.node));
        let split = self
            .trees
            .read(r, node, limits, self.dimensions, neighbours)?;
        if split == Split::None {
            return self.unit(r, node, channel);
        }
        for child in node.children(split, node.outside(self.dimensions)) {
            self.tree(r, child, channel)?;
        }
        Ok(())
    }
    fn unit(&mut self, r: &mut Reader<'_>, node: Node, channel: usize) -> Result<()> {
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
            luma_mode: intra::PLANAR,
            chroma_mode: intra::PLANAR,
            joint: 0,
            levels: std::array::from_fn(|_| Vec::new()),
        };
        if channel == 0 {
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
        } else {
            unit.luma_mode = self
                .neighbour(node.x + node.width / 2, node.y + node.height / 2, 0)
                .ok_or(DecodeError::Malformed("VVC missing collocated luma"))?
                .luma_mode;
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
        if channel != 0 {
            cbf[1] = r.bin(&mut self.contexts.cbf_cb)?;
            cbf[2] = r.bin(&mut self.contexts.cbf_cr[usize::from(cbf[1])])?;
        } else {
            cbf[0] = r.bin(&mut self.contexts.cbf_y)?;
        }
        let mask = 2 * u8::from(cbf[1]) + u8::from(cbf[2]);
        if self.sequence.transforms.joint_cbcr
            && mask != 0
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
        let index = self.units.len();
        for y in (node.y..node.y + node.height).step_by(4) {
            for x in (node.x..node.x + node.width).step_by(4) {
                self.grid[unit.channel][y / 4 * self.stride + x / 4] = Some(index);
            }
        }
        self.units.push(unit);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
