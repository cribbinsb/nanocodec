//! H.266 intra and predicted coding trees, using the shared CABAC and intra-mode syntax.
//! General-tree syntax follows BSD-Clear `VVdeC`; see `THIRD_PARTY.md`.
mod cclm;
mod coeff;
mod deblock;
pub(super) use deblock::apply as deblock;
mod reconstruct;
mod references;
pub(super) use reconstruct::reconstruct;
mod inter_syntax;
mod intra_syntax;
mod motion;
pub(super) use motion::derive as derive_motion;
mod transform;
mod transform_units;
use transform_units::Transform;
mod tree;
mod unit;
use inter_syntax::Inter;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Constraint {
    Any,
    Intra,
    Inter,
}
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
    combined: bool,
    inter: Option<Inter>,
    motion: Option<motion::Motion>,
    skip: bool,
    bdpcm: [u8; 2],
    mip: Option<(u8, bool)>,
    reference_line: u8,
    luma_mode: u8,
    chroma_mode: u8,
    transforms: Vec<Transform>,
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
    intra_models: intra_syntax::Models,
    joint: [Context; 3],
    constraint: [Context; 2],
    ref_index: [Context; 2],
}

/// Decode supported general I/P syntax before reconstruction. Unsupported tools
/// are rejected before their conditionally present CABAC bins can be misread.
pub(super) fn parse(
    bytes: &[u8],
    s: &Sequence,
    p: &PictureParameters,
    h: &SliceHeader,
) -> Result<Vec<Unit>> {
    if h.kind == 0
        || h.cabac_init
        || (h.kind != 2
            && (s.tools.temporal_mvp
                || s.tools.affine
                || s.tools.amvr
                || s.tools.mmvd
                || s.tools.ciip
                || s.tools.gpm
                || s.tools.sbt
                || s.tools.weighted.contains(&true)
                || s.tools.wraparound))
        || !h.picture.output
        || h.picture.gdr
        || !s.tools.ladf.is_empty()
        || h.picture.boundaries.iter().any(|v| !v.is_empty())
        || s.ctu_log2 > 7
        || !s.chroma
        || !s.dual_tree
        || s.tools.isp
        || s.tools.palette
        || s.tools.ibc
        || (s.transforms.skip_log2.is_some() && !h.ts_residual_disabled)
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
    let inter = h.kind != 2;
    let mut parser = Parser {
        sequence: s,
        header: h,
        dimensions,
        stride,
        grid: [vec![None; cells], vec![None; cells]],
        units: Vec::new(),
        contexts: Contexts::new(qp, inter),
        trees: tree::Models::new(qp, inter),
        coefficients: coeff::Models::new(qp, inter),
        intra_models: intra_syntax::Models::new(qp, inter),
        constraint: [Context::new(25, 1, qp), Context::new(12, 0, qp)],
        ref_index: [Context::new(20, 0, qp), Context::new(35, 4, qp)],
        cclm: [
            Context::new(if inter { 34 } else { 59 }, 4, qp),
            Context::new(27, 9, qp),
        ],
        joint: std::array::from_fn(|i| {
            Context::new(
                (if inter { [27, 36, 45] } else { [12, 21, 35] })[i],
                [1, 1, 0][i],
                qp,
            )
        }),
    };
    let mut reader = Reader::new(
        bytes
            .get(h.payload_offset..)
            .ok_or(DecodeError::Truncated)?,
    )?;
    let ctu = 1 << s.ctu_log2;
    for y in (0..dimensions[1]).step_by(ctu) {
        for x in (0..dimensions[0]).step_by(ctu) {
            if inter {
                parser.tree(&mut reader, Node::root(x, y, ctu), 0, true, Constraint::Any)?;
            } else {
                parser.intra_ctu(&mut reader, Node::root(x, y, ctu))?;
            }
        }
    }
    if !reader.terminate()? {
        return Err(DecodeError::Malformed("VVC slice CABAC termination"));
    }
    Ok(parser.units)
}
impl Parser<'_> {
    fn intra_ctu(&mut self, reader: &mut Reader<'_>, node: Node) -> Result<()> {
        if node.x >= self.dimensions[0] || node.y >= self.dimensions[1] {
            return Ok(());
        }
        // Dual-tree chroma follows luma independently within each 64x64 region.
        if node.width > 64 {
            for child in node.children(Split::Quad, true) {
                self.intra_ctu(reader, child)?;
            }
        } else {
            for channel in 0..2 {
                self.tree(reader, node, channel, false, Constraint::Intra)?;
            }
        }
        Ok(())
    }
    fn neighbour(&self, x: usize, y: usize, channel: usize) -> Option<&Unit> {
        if x >= self.dimensions[0] || y >= self.dimensions[1] {
            return None;
        }
        self.grid[channel][y / 4 * self.stride + x / 4].map(|index| &self.units[index])
    }
    fn tree(
        &mut self,
        r: &mut Reader<'_>,
        node: Node,
        channel: usize,
        combined: bool,
        constraint: Constraint,
    ) -> Result<()> {
        if node.x >= self.dimensions[0] || node.y >= self.dimensions[1] {
            return Ok(());
        }
        if node.width < 4 || node.height < 4 || node.qt_depth + node.mtt_depth > 16 {
            return Err(DecodeError::Malformed("VVC coding tree depth/size"));
        }
        // A local chroma tree contains the unsplit parent of constrained luma children.
        if channel == 1 && self.header.kind != 2 {
            return self.unit(r, node, channel, false, Constraint::Intra);
        }
        let partition = &self.header.picture.partitions[if self.header.kind != 2 {
            1
        } else if channel == 0 {
            0
        } else {
            2
        }];
        let limits = tree::Limits {
            min_qt: 1 << partition.min_qt_log2,
            min_cb: 1 << self.sequence.min_cb_log2,
            max_bt: 1 << partition.max_bt_log2,
            max_tt: 1 << partition.max_tt_log2,
            max_depth: partition.mtt_depth,
            chroma: channel != 0,
            dual: self.header.kind == 2,
            inter_only: constraint == Constraint::Inter,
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
            return self.unit(r, node, channel, combined, constraint);
        }
        let child_constraint = self.mode_constraint(r, node, split, combined, constraint)?;
        let separate_chroma =
            combined && constraint == Constraint::Any && child_constraint == Constraint::Intra;
        for child in node.children(split, node.outside(self.dimensions)) {
            self.tree(
                r,
                child,
                channel,
                combined && !separate_chroma,
                child_constraint,
            )?;
        }
        if separate_chroma {
            self.tree(r, node, 1, false, Constraint::Intra)?;
        }
        Ok(())
    }

    fn mode_constraint(
        &mut self,
        r: &mut Reader<'_>,
        node: Node,
        split: Split,
        combined: bool,
        parent: Constraint,
    ) -> Result<Constraint> {
        if !combined || parent != Constraint::Any {
            return Ok(parent);
        }
        let divisor = if matches!(
            split,
            Split::Quad | Split::TripleHorizontal | Split::TripleVertical
        ) {
            4
        } else {
            2
        };
        let area = node.width * node.height / divisor;
        let narrow = (node.width == 8 && split == Split::Vertical)
            || (node.width == 16 && split == Split::TripleVertical);
        if area >= 64 && !narrow {
            return Ok(parent);
        }
        if area < 32 {
            return Ok(Constraint::Intra);
        }
        let context = usize::from(
            [
                self.neighbour(node.x.wrapping_sub(1), node.y, 0),
                self.neighbour(node.x, node.y.wrapping_sub(1), 0),
            ]
            .iter()
            .any(|u| u.is_some_and(|u| u.inter.is_none())),
        );
        Ok(if r.bin(&mut self.constraint[context])? {
            Constraint::Intra
        } else {
            Constraint::Inter
        })
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod inter_tests;

#[cfg(test)]
mod extended_tests;
