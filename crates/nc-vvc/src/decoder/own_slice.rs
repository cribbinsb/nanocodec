//! The own-stream fast path's slice decoding: the slice's references and the
//! coding-tree walk that parses and reconstructs each block of our subset.

use super::own_headers::{OwnPicture, OwnSliceHeader, parse_slice_header, poc_lsb};
use super::{ALF_APS_IDS, REFERENCE_BORDER};
use crate::chroma_qp::ChromaQpTable;
use crate::contexts::Contexts;
use crate::decoder_cabac::Reader;
use crate::motion::MotionGrid;
use crate::quant_group::{QpMap, QuantGroup};
use crate::{coding_tree, decoder_syntax, headers, recon};
use nc_common::decode::{DecodeError, Result};
use nc_common::{Picture, PictureRecycler, PlaneIndex};
use nc_dsp::Dsp;

pub(super) fn decode_slice(
    bytes: &[u8],
    geometry: &headers::Geometry,
    chroma_qp: &ChromaQpTable,
    (tools, pps): (headers::Tools, headers::PpsTools),
    inter_frame: bool,
    (dpb, motion): (&[(u16, &Picture)], &mut MotionGrid),
    alf_banks: &[Option<Box<crate::alf_aps::SignalledFilters>>; ALF_APS_IDS],
    latest_poc: Option<u16>,
    dsp: &Dsp,
    pictures: &mut PictureRecycler,
    #[cfg(feature = "analysis")] mut stats: Option<&mut nc_common::stream_stats::StreamStats>,
) -> Result<OwnPicture> {
    let (header, data) = parse_slice_header(bytes, (tools, pps), inter_frame, alf_banks)?;
    #[cfg(feature = "analysis")]
    if let Some(s) = stats.as_deref_mut() {
        crate::analysis::picture_facts(s, inter_frame, header.qp, data.len());
    }
    let (listed, references) = slice_references(&header, inter_frame, latest_poc, dpb)?;
    let OwnSliceHeader {
        poc,
        qp,
        chroma_qp_offset,
        alf,
        bank,
        temporal_mvp,
        references: rpl,
    } = header;
    let chroma_qp = &chroma_qp.offset_by(chroma_qp_offset);
    let mut reader = Reader::new(data)?;
    let mut contexts = Contexts::new(qp, inter_frame).with_dependent_quantization(tools.dep_quant);
    let (cw, ch) = (geometry.coded_width, geometry.coded_height);
    let ctu = geometry.ctu_size();
    // Keep all-intra decoding on the original unpadded allocation path.
    // A recycled picture's stale samples are safe: every coded sample is
    // reconstructed before it is read, and the border is extended before
    // this picture serves as a reference.
    let mut picture = pictures.take(cw, ch, if inter_frame { REFERENCE_BORDER } else { 0 })?;
    motion.select_references(0, rpl.active_references(), None);
    motion.reset(temporal_mvp == Some(true));
    let mut sao = Vec::new();
    let mut alf_decisions: Vec<crate::alf::CtbAlf> = Vec::new();
    let mut slice = SliceDecoder {
        reader: &mut reader,
        contexts: &mut contexts,
        motion: &mut *motion,
        picture: &mut picture,
        inter_frame,
        references,
        active_references: rpl.active,
        dsp,
        qp: [qp, chroma_qp.map(qp)],
        partitioning: geometry.partitioning,
        tools,
        block_qp: pps.block_qp.then(|| {
            let mut map = QpMap::default();
            map.reset(cw, ch, qp);
            (QuantGroup::new(qp), map)
        }),
        slice_qp: qp,
        chroma_qp,
        #[cfg(feature = "analysis")]
        stats,
    };
    let columns = cw.div_ceil(ctu);
    for y in (0..ch).step_by(ctu) {
        for x in (0..cw).step_by(ctu) {
            let left = (x > 0).then(|| sao[sao.len() - 1]);
            let up = (y > 0).then(|| sao[sao.len() - columns]);
            sao.push(crate::sao::code(
                slice.reader,
                slice.contexts,
                (crate::sao::CtbSao::default(), crate::sao::Signal::Explicit),
                left,
                up,
            )?);
            if matches!(alf, Some(headers::SliceAlf::On { .. })) {
                let index = alf_decisions.len();
                let left = (x > 0).then(|| alf_decisions[index - 1]);
                let up = (y > 0).then(|| alf_decisions[index - columns]);
                alf_decisions.push(crate::alf::code(
                    slice.reader,
                    slice.contexts,
                    None,
                    (left, up),
                    bank.is_some(),
                )?);
            }
            slice.motion.begin_ctu(x);
            if let Some((group, map)) = slice.block_qp.as_mut() {
                group.begin_group(crate::quant_group::row_start_prediction(map, x, y));
            }
            slice.node(coding_tree::Node {
                block: nc_encoder::Block::square(x, y, geometry.ctu_log2),
                mtt_depth: 0,
            })?;
        }
    }
    let block_qp_map = slice.block_qp.map(|(_, map)| map);
    if !reader.terminate()? {
        return Err(DecodeError::Malformed("missing VVC end of slice"));
    }
    reader.finish_slice()?;
    let deblock_qp = crate::filter::DeblockQp {
        frame: [qp, chroma_qp.map(qp)],
        blocks: block_qp_map.as_ref().map(|map| (map, chroma_qp)),
        offsets: pps.deblock,
    };
    crate::filter::apply(dsp, &mut picture, motion, &deblock_qp);
    crate::sao::apply(dsp, &mut picture, &sao, ctu);
    if alf_decisions.iter().any(Option::is_some) {
        crate::alf::Analysis::new((dsp, nc_common::BitDepth::EIGHT), &picture, ctu, |ctb| {
            alf_decisions[ctb].is_some()
        })
        .apply(&mut picture, &alf_decisions, bank);
    }
    Ok(OwnPicture::new(picture, poc, listed))
}

/// The POCs of the pictures the RPL0 of slice `header` lists (none for an
/// intra picture), each found in `dpb` (§8.3.2), and those pictures by
/// reference index; a P picture must follow the latest picture
/// (`latest_poc`) in POC order.
#[allow(clippy::type_complexity, reason = "the POCs and their pictures")]
fn slice_references<'a>(
    header: &OwnSliceHeader<'_>,
    inter_frame: bool,
    latest_poc: Option<u16>,
    dpb: &[(u16, &'a Picture)],
) -> Result<(
    Vec<u16>,
    [Option<&'a Picture>; crate::motion::MAX_ACTIVE_REFERENCES],
)> {
    let mut references = [None; crate::motion::MAX_ACTIVE_REFERENCES];
    if !inter_frame {
        return Ok((Vec::new(), references));
    }
    let rpl = &header.references;
    // POC distances of a coded video sequence stay below half the LSB
    // range (§8.3.1); a gap is pictures the receiver lost (or never got).
    let ahead = |latest: u16| {
        u32::from(poc_lsb(
            u32::from(header.poc).wrapping_sub(u32::from(latest)),
            rpl.poc_bits,
        ))
    };
    if !latest_poc.is_some_and(|latest| (1..1 << (rpl.poc_bits - 1)).contains(&ahead(latest))) {
        return Err(DecodeError::Malformed("out-of-order VVC picture"));
    }
    let listed: Vec<u16> = rpl.distances[..rpl.count]
        .iter()
        .map(|&distance| poc_lsb(u32::from(header.poc).wrapping_sub(distance), rpl.poc_bits))
        .collect();
    for (index, &listed_poc) in listed.iter().enumerate() {
        let picture = dpb
            .iter()
            .find(|(held, _)| *held == listed_poc)
            .map(|(_, picture)| *picture)
            .ok_or(DecodeError::Malformed("missing VVC reference"))?;
        if let Some(reference) = references.get_mut(index) {
            *reference = Some(picture);
        }
    }
    Ok((listed, references))
}

struct SliceDecoder<'a, 'b> {
    reader: &'a mut Reader<'b>,
    contexts: &'a mut Contexts,
    motion: &'a mut MotionGrid,
    picture: &'a mut Picture,
    inter_frame: bool,
    /// The pictures RPL0 lists (the first `active_references` active).
    references: [Option<&'a Picture>; crate::motion::MAX_ACTIVE_REFERENCES],
    /// `NumRefIdxActive[0]`.
    active_references: usize,
    dsp: &'a Dsp,
    /// Luma and chroma QP.
    qp: [u32; 2],
    /// The coding-tree constraints of both slice types.
    partitioning: coding_tree::Partitioning,
    /// The SPS's optional tools.
    tools: headers::Tools,
    /// The quantization groups and `QpY` map, when the PPS enables
    /// `cu_qp_delta`.
    block_qp: Option<(QuantGroup, QpMap)>,
    slice_qp: u32,
    chroma_qp: &'a ChromaQpTable,
    /// Where analysis records go, when they are collected.
    #[cfg(feature = "analysis")]
    stats: Option<&'a mut nc_common::stream_stats::StreamStats>,
}

impl SliceDecoder<'_, '_> {
    /// §7.3.11.4 `coding_tree` of `node`: nodes crossing the picture's
    /// right or bottom edge split (by quadtree in our streams), nodes wholly
    /// outside it are absent; a shape's leaves are coding units.
    fn node(&mut self, node: coding_tree::Node) -> Result<()> {
        let block = node.block;
        let (width, height) = (self.picture.width(), self.picture.height());
        if block.x >= width || block.y >= height {
            return Ok(());
        }
        let limits = self.partitioning.slice(self.inter_frame);
        let allowed = coding_tree::Allowed::of(&node, limits, (width, height));
        let contexts = self.motion.split_contexts(&node, allowed);
        let split = coding_tree::code(
            self.reader,
            &mut self.contexts.tree,
            allowed,
            contexts,
            coding_tree::TreeSplit::None,
        )?;
        match split {
            coding_tree::TreeSplit::None => self.coding_unit(block),
            coding_tree::TreeSplit::Quad => {
                for child in block.quadrants() {
                    self.node(coding_tree::Node {
                        block: child,
                        mtt_depth: 0,
                    })?;
                }
                Ok(())
            }
            coding_tree::TreeSplit::Shape(shape) => {
                // Our streams split across the picture edge by quadtree,
                // and never into leaves below 8 a side (which would bring
                // §7.3.11.4's mode constraints).
                if !block.is_inside(width, height)
                    || shape.log2_min_side(block.log2_size()) < headers::MIN_QT_LOG2
                {
                    return Err(DecodeError::Unsupported("VVC multi-type split"));
                }
                let parts = shape.parts(&block);
                for part in parts.into_iter().take(shape.part_count()) {
                    self.node(coding_tree::Node {
                        block: part,
                        mtt_depth: node.mtt_depth + 1,
                    })?;
                }
                Ok(())
            }
        }
    }

    /// Decode and reconstruct coding unit `block`.
    fn coding_unit(&mut self, block: nc_encoder::Block) -> Result<()> {
        let p = self.motion.predictors(&block, 0);
        let pending = self
            .block_qp
            .as_ref()
            .is_some_and(|(group, _)| group.delta_pending());
        let coding = decoder_syntax::block(
            self.reader,
            self.contexts,
            (self.inter_frame, self.active_references, self.tools),
            (self.motion, &p),
            block,
            pending,
        )?;
        let qp_y = match self.block_qp.as_mut() {
            Some((group, map)) => {
                let qp_y = group.finish_decoded(coding.qp_delta);
                map.record(&block, qp_y);
                qp_y
            }
            None => self.slice_qp,
        };
        self.qp = [qp_y, self.chroma_qp.map(qp_y)];
        for plane in PlaneIndex::ALL {
            match coding.isp {
                Some(split) if plane == PlaneIndex::Y => {
                    self.reconstruct_isp(&block, &coding, split);
                }
                _ => self.reconstruct(&block, &coding, plane)?,
            }
        }
        let units = crate::transform_tree::coded_units(
            &block,
            coding.isp,
            &coding.levels,
            self.tools.max_tb_log2(),
        );
        #[cfg(feature = "analysis")]
        if let Some(s) = self.stats.as_deref_mut() {
            // This path decodes no B slices.
            let kind = if self.inter_frame {
                crate::contexts::SliceKind::Predicted
            } else {
                crate::contexts::SliceKind::Intra
            };
            crate::analysis::coding_unit(s, kind, &block, &coding, self.qp[0], &units);
        }
        let motion = coding.inter.map(|inter| inter.motion);
        let ref_idx = coding.inter.map_or(0, |inter| inter.ref_idx);
        self.motion.record(
            &block,
            motion.as_ref(),
            ref_idx,
            coding.skip,
            coding.intra_mode,
            &units,
        );
        Ok(())
    }

    /// Predict and reconstruct the luma of CU `cu` coded with intra
    /// sub-partitions `split`, one after the other.
    fn reconstruct_isp(
        &mut self,
        cu: &nc_encoder::Block,
        coding: &crate::syntax::Coding,
        split: crate::isp::Split,
    ) {
        let references =
            crate::intra::References::new(self.picture, Some(self.motion), PlaneIndex::Y, cu, cu);
        let mut predictor = crate::isp::Predictor::new(&references, cu, split, coding.intra_mode);
        for (index, part) in crate::isp::parts(cu, split).into_iter().enumerate() {
            let pred = predictor.predict(self.dsp, index, |region| {
                crate::isp::previous_in(self.picture, cu, split, region)
            });
            recon::store(
                self.dsp,
                self.picture,
                PlaneIndex::Y,
                (part.x, part.y, part.width()),
                &pred,
                crate::transform_tree::unit_levels(&coding.levels[0], index, part.area()),
                recon::Scaling {
                    qp: self.qp[0],
                    dependent: self.tools.dep_quant,
                    transform: crate::mts::luma(self.tools.mts, true, true, 0),
                    secondary: None,
                },
            );
        }
    }

    /// Predict and reconstruct `plane` of CU `cu`, transform unit by
    /// transform unit (intra prediction reads the units before it).
    fn reconstruct(
        &mut self,
        cu: &nc_encoder::Block,
        coding: &crate::syntax::Coding,
        plane: PlaneIndex,
    ) -> Result<()> {
        let shift = usize::from(plane != PlaneIndex::Y);
        let scaling = recon::Scaling {
            qp: self.qp[shift],
            dependent: self.tools.dep_quant,
            transform: if plane == PlaneIndex::Y {
                crate::mts::luma(self.tools.mts, coding.inter.is_none(), false, coding.mts)
            } else {
                crate::mts::Selection::Dct2
            },
            // Our own streams with `lfnst_idx` take the general path.
            secondary: None,
        };
        let levels = &coding.levels[plane as usize];
        let units = crate::transform_tree::units(cu, self.tools.max_tb_log2());
        let Some(inter) = coding.inter else {
            for (index, tu) in units.enumerate() {
                let samples = crate::transform_tree::plane_samples(&tu, plane as usize);
                let pred = crate::intra::prediction(
                    self.dsp,
                    self.picture,
                    Some(self.motion),
                    plane,
                    (&tu, cu),
                    if plane == PlaneIndex::Y {
                        coding.intra_mode
                    } else {
                        coding.chroma_mode
                    },
                );
                recon::store(
                    self.dsp,
                    self.picture,
                    plane,
                    (tu.x >> shift, tu.y >> shift, tu.width() >> shift),
                    &pred,
                    crate::transform_tree::unit_levels(levels, index, samples),
                    scaling,
                );
            }
            return Ok(());
        };
        // Inter prediction reads only the reference: the whole CU is
        // predicted straight into the picture, then each unit's residual is
        // added in place.
        let reference = self
            .references
            .get(usize::from(inter.ref_idx))
            .copied()
            .flatten()
            .ok_or(DecodeError::Malformed("VVC inter CU without reference"))?;
        let mut prediction = block_region(self.picture, plane, cu);
        crate::inter::predict_cu_view(
            self.dsp,
            reference,
            plane,
            cu,
            &inter.motion,
            &mut prediction,
        );
        if levels.is_empty() {
            return Ok(());
        }
        for (index, tu) in units.enumerate() {
            let samples = crate::transform_tree::plane_samples(&tu, plane as usize);
            let unit = crate::transform_tree::unit_levels(levels, index, samples);
            recon::add(
                self.dsp,
                &mut block_region(self.picture, plane, &tu),
                unit,
                scaling,
            );
        }
        Ok(())
    }
}

/// The samples of `plane` of `picture` that luma block `block` covers.
fn block_region<'a>(
    picture: &'a mut Picture,
    plane: PlaneIndex,
    block: &nc_encoder::Block,
) -> nc_common::PlaneViewMut<'a> {
    let shift = usize::from(plane != PlaneIndex::Y);
    let (x, y) = (block.x >> shift, block.y >> shift);
    let (w, h) = (block.width() >> shift, block.height() >> shift);
    picture
        .plane_mut(plane)
        .region_mut(x as isize, y as isize, w, h)
        .expect("coded blocks lie inside the picture")
}
