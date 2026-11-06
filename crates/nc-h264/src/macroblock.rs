//! Macroblock signal path: prediction, transform, quantisation and
//! reconstruction for `I_16x16` (DC) and `P_L0_16x16` / `P_Skip`
//! macroblocks.
//!
//! Intra: 16 4x4 core transforms plus the 4x4 Hadamard of their DC terms
//! (H.264 §8.5.2). Inter: 16 plain 4x4 transforms (§8.5.12) or four 8x8
//! transforms (§8.5.13, `transform_size_8x8_flag`), `CodedBlockPatternLuma`
//! per 8x8 either way. Chroma (both): 4 transforms per component plus the
//! 2x2 DC transform (§8.5.11). Reconstruction uses the normative scaling and
//! inverse transforms, so it is exactly what a decoder sees.

use nc_common::{Picture, Plane, PlaneIndex, PlaneView};
use nc_dsp::{BlockSize, Dsp, H264Quantizer};
use nc_encoder::Mv;

use crate::mc::{predict_chroma, predict_chroma_8x8, predict_luma, predict_luma_16x16};
use crate::predict::{Availability, ChromaMode, Intra16x16Mode, chroma_8x8, luma_16x16};
use crate::tables::{ZIGZAG_4X4, ZIGZAG_8X8, chroma_qp};

/// Luma macroblock size and its 4:2:0 chroma block size.
const MB: usize = 16;
const MB_CHROMA: usize = 8;

/// `CodedBlockPatternLuma` with all four 8x8 blocks coded.
pub const CBP_LUMA_ALL: u8 = 15;
/// `CodedBlockPatternChroma` values (§7.4.5).
pub const CBP_CHROMA_NONE: u8 = 0;
pub const CBP_CHROMA_DC: u8 = 1;
pub const CBP_CHROMA_AC: u8 = 2;

/// The prediction of one macroblock.
#[derive(Debug, Clone)]
pub struct Prediction {
    /// 16x16 luma, raster.
    pub luma: [u8; 256],
    /// 8x8 Cb and Cr, raster.
    pub chroma: [[u8; 64]; 2],
}

/// The intra modes chosen for an `I_16x16` macroblock.
#[derive(Debug, Clone, Copy)]
pub struct IntraModes {
    pub luma: Intra16x16Mode,
    pub chroma: ChromaMode,
    /// SATD of the chosen `Intra_16x16` luma prediction.
    pub luma_satd: u32,
}

/// Intra prediction of the macroblock at `(x, y)` from the (unfiltered)
/// reconstruction of the current picture: the `Intra_16x16` mode and the
/// chroma mode with the lowest SATD against the source, among those whose
/// neighbours exist (§8.3.3, §8.3.4). Ties keep the earlier mode, DC first.
pub fn predict_intra(
    dsp: &Dsp,
    source: &Picture,
    recon: &Picture,
    x: usize,
    y: usize,
) -> (Prediction, IntraModes) {
    let avail = Availability::at(x, y);
    let recon_y = recon.plane(PlaneIndex::Y).view();
    let src_y = source
        .plane(PlaneIndex::Y)
        .region(x as isize, y as isize, MB, MB)
        .expect("macroblock inside the picture");
    let size_16 = BlockSize::new(MB, MB).expect("16x16 is a kernel size");
    let (luma_mode, luma, luma_satd) = Intra16x16Mode::usable(avail)
        .map(|mode| {
            let pred = luma_16x16(&recon_y, x, y, mode);
            let view = PlaneView::new(&pred, MB, MB, MB).expect("prediction covers the macroblock");
            (mode, pred, dsp.satd(size_16, &src_y, &view))
        })
        .min_by_key(|&(_, _, satd)| satd)
        .expect("DC is always usable");

    let size_8 = BlockSize::new(MB_CHROMA, MB_CHROMA).expect("8x8 is a kernel size");
    let (cx, cy) = (x / 2, y / 2);
    let planes = [PlaneIndex::U, PlaneIndex::V];
    let (chroma_mode, chroma) = ChromaMode::usable(avail)
        .map(|mode| {
            (
                mode,
                planes.map(|p| chroma_8x8(&recon.plane(p).view(), cx, cy, mode)),
            )
        })
        .min_by_key(|(_, preds)| {
            planes
                .iter()
                .zip(preds)
                .map(|(&p, pred)| {
                    let src = source
                        .plane(p)
                        .region(cx as isize, cy as isize, MB_CHROMA, MB_CHROMA)
                        .expect("macroblock inside the picture");
                    let view = PlaneView::new(pred, MB_CHROMA, MB_CHROMA, MB_CHROMA)
                        .expect("prediction covers the block");
                    dsp.satd(size_8, &src, &view)
                })
                .sum::<u32>()
        })
        .expect("DC is always usable");

    let modes = IntraModes {
        luma: luma_mode,
        chroma: chroma_mode,
        luma_satd,
    };
    (Prediction { luma, chroma }, modes)
}

/// Motion-compensated prediction from `reference` (§8.4.2.2), one vector
/// per 8x8 quadrant (raster). Interpolation is per sample, so predicting by
/// quadrant gives exactly the samples of any partitioning they encode.
pub fn predict_inter(
    dsp: &Dsp,
    reference: &Picture,
    x: usize,
    y: usize,
    mvs: &[Mv; 4],
) -> Prediction {
    let mut luma = [0u8; 256];
    let mut chroma = [[0u8; 64]; 2];
    let planes = [PlaneIndex::U, PlaneIndex::V];
    if mvs.iter().all(|&mv| mv == mvs[0]) {
        predict_luma_16x16(dsp, reference.plane(PlaneIndex::Y), x, y, mvs[0], &mut luma);
        for (out, plane) in chroma.iter_mut().zip(planes) {
            predict_chroma_8x8(dsp, reference.plane(plane), x / 2, y / 2, mvs[0], out);
        }
        return Prediction { luma, chroma };
    }
    for (q, &mv) in mvs.iter().enumerate() {
        let (qx, qy) = (8 * (q % 2), 8 * (q / 2));
        let mut block = [0u8; 64];
        predict_luma(
            dsp,
            reference.plane(PlaneIndex::Y),
            (x + qx, y + qy),
            8,
            mv,
            &mut block,
        );
        for (r, row) in block.as_chunks::<8>().0.iter().enumerate() {
            luma[(qy + r) * MB + qx..][..8].copy_from_slice(row);
        }
        for (out, plane) in chroma.iter_mut().zip(planes) {
            let mut block = [0u8; 16];
            let (cx, cy) = (x / 2 + qx / 2, y / 2 + qy / 2);
            predict_chroma(dsp, reference.plane(plane), (cx, cy), 4, mv, &mut block);
            for (r, row) in block.as_chunks::<4>().0.iter().enumerate() {
                out[(qy / 2 + r) * MB_CHROMA + qx / 2..][..4].copy_from_slice(row);
            }
        }
    }
    Prediction { luma, chroma }
}

/// Which parts of an inter macroblock's residual are proven to quantise to
/// all zeros with 4x4 transforms, decided from SADs alone (no transform):
/// see [`inter_residual_proven_zero`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProvenZero {
    /// Every luma 4x4 block.
    pub luma: bool,
    /// Every 4x4 block and the DC block of each chroma component.
    pub chroma: [bool; 2],
}

impl ProvenZero {
    /// Nothing at all needs coding.
    pub fn all(self) -> bool {
        self.luma && self.chroma[0] && self.chroma[1]
    }
}

/// Test which parts of the inter residual `source - pred` of the macroblock
/// at `(x, y)` would quantise to all zeros with 4x4 transforms: luma when
/// every 4x4 block's SAD is within
/// [`H264Quantizer::zero_sad_threshold_4x4`], a chroma component when its
/// 4x4 blocks are within that bound and its 8x8 SAD within the chroma DC
/// bound. Well-predicted macroblocks (and components) pass and need no
/// transform, quantisation or reconstruction. With the 8x8 transform the
/// encoder still codes proven-zero luma as zero: the 4x4 transform would.
pub fn inter_residual_proven_zero(
    dsp: &Dsp,
    source: &Picture,
    pred: &Prediction,
    x: usize,
    y: usize,
    quantizers: &MbQuantizers,
) -> ProvenZero {
    let (luma_q, chroma_q) = quantizers.for_kind(ResidualKind::Inter);
    // The 4x4 SADs of a `size` x `size` block, a row of 8x8 blocks at a
    // time (one kernel call yields every 4x4 SAD of the row). `None` as
    // soon as one exceeds `limit`, else the total.
    let within = |plane: PlaneIndex, pos: (usize, usize), pred: &[u8], size: usize, limit: u32| {
        let src = source
            .plane(plane)
            .region(pos.0 as isize, pos.1 as isize, size, size)
            .expect("block inside the picture");
        let pred = PlaneView::new(pred, size, size, size).expect("prediction covers the block");
        let mut quads = [[0u32; 4]; MB / 8];
        let quads = &mut quads[..size / 8];
        let mut total = 0;
        for by in (0..size).step_by(8) {
            let s = src.sub_view(0, by, size, 8).expect("row inside the block");
            let p = pred.sub_view(0, by, size, 8).expect("row inside the block");
            dsp.sad_quads_8x8_row(&s, &p, quads);
            for &sad in quads.iter().flatten() {
                if sad > limit {
                    return None;
                }
                total += sad;
            }
        }
        Some(total)
    };
    let luma = within(
        PlaneIndex::Y,
        (x, y),
        &pred.luma,
        MB,
        luma_q.zero_sad_threshold_4x4(),
    )
    .is_some();
    let (ac_limit, dc_limit) = (
        chroma_q.zero_sad_threshold_4x4(),
        chroma_q.zero_sad_threshold_chroma_dc(),
    );
    let chroma = [0, 1].map(|c| {
        let plane = [PlaneIndex::U, PlaneIndex::V][c];
        within(plane, (x / 2, y / 2), &pred.chroma[c], MB_CHROMA, ac_limit)
            .is_some_and(|total| total <= dc_limit)
    });
    ProvenZero { luma, chroma }
}

/// Choose the luma transform of an inter macroblock: the 8x8 transform when
/// the residual's 8x8-Hadamard cost is no higher than its 4x4-Hadamard
/// cost. Hadamard energy compaction tracks that of the matching integer
/// transform, so the cheaper SATD predicts the cheaper residual (the x264
/// heuristic: smooth residual favours 8x8, detailed residual 4x4).
pub fn choose_inter_transform(
    dsp: &Dsp,
    source: &Picture,
    pred: &Prediction,
    x: usize,
    y: usize,
) -> ResidualKind {
    let src = source
        .plane(PlaneIndex::Y)
        .region(x as isize, y as isize, MB, MB)
        .expect("macroblock inside the picture");
    let pred = PlaneView::new(&pred.luma, MB, MB, MB).expect("prediction covers the macroblock");
    let size_16 = BlockSize::new(MB, MB).expect("16x16 is a kernel size");
    let satd_8x8 = dsp.satd(size_16, &src, &pred);
    let satd_4x4 = dsp.satd_4x4_tiles(size_16, &src, &pred);
    if satd_8x8 <= satd_4x4 {
        ResidualKind::Inter8x8
    } else {
        ResidualKind::Inter
    }
}

/// How the residual is coded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResidualKind {
    /// `I_16x16`: separate luma DC, AC in the 4x4 blocks.
    Intra16x16,
    /// Inter: plain 4x4 luma blocks.
    Inter,
    /// Inter with `transform_size_8x8_flag`: four 8x8 luma blocks.
    Inter8x8,
    /// `I_NxN` with 4x4 transforms: 16 luma 4x4 blocks, each predicted and
    /// reconstructed in turn (`intra4x4`).
    Intra4x4,
}

impl ResidualKind {
    /// True for the inter kinds (inter rounding, coefficient elimination).
    pub fn is_inter(self) -> bool {
        matches!(self, Self::Inter | Self::Inter8x8)
    }
}

/// Quantised levels of a macroblock, raster order within each block.
#[derive(Debug, Clone)]
pub struct Residual {
    /// What the levels mean.
    pub kind: ResidualKind,
    /// `Intra16x16`: luma DC levels, raster over the 4x4 grid of blocks.
    pub luma_dc: [i32; 16],
    /// Luma levels per 4x4 block (index `by * 4 + bx`); position 0 unused
    /// for `Intra16x16`, all zero for `Inter8x8`.
    pub luma: [[i32; 16]; 16],
    /// `Inter8x8`: luma levels per 8x8 block (raster quadrants), raster
    /// within the block; all zero otherwise.
    pub luma_8x8: [[i32; 64]; 4],
    /// Chroma DC levels per component, raster over its 2x2 blocks.
    pub chroma_dc: [[i32; 4]; 2],
    /// Chroma AC levels per component and 4x4 block (index `by * 2 + bx`).
    pub chroma_ac: [[[i32; 16]; 4]; 2],
    /// `CodedBlockPatternLuma`.
    pub cbp_luma: u8,
    /// `CodedBlockPatternChroma`.
    pub cbp_chroma: u8,
}

impl Residual {
    /// Prepare to hold a macroblock of `kind`, with nothing coded yet.
    ///
    /// Only the fields read regardless of the coded block patterns are
    /// cleared (the DC levels and the patterns); the block arrays are
    /// overwritten by whatever codes them, and readers (syntax,
    /// reconstruction) only look at blocks the patterns mark as coded. This
    /// keeps a reused `Residual` from being zeroed (2.6 KB) per macroblock.
    pub fn reset(&mut self, kind: ResidualKind) {
        self.kind = kind;
        self.luma_dc = [0; 16];
        self.chroma_dc = [[0; 4]; 2];
        self.cbp_luma = 0;
        self.cbp_chroma = CBP_CHROMA_NONE;
    }

    /// A residual of `kind` with nothing coded.
    pub fn empty(kind: ResidualKind) -> Self {
        Self {
            kind,
            luma_dc: [0; 16],
            luma: [[0; 16]; 16],
            luma_8x8: [[0; 64]; 4],
            chroma_dc: [[0; 4]; 2],
            chroma_ac: [[[0; 16]; 4]; 2],
            cbp_luma: 0,
            cbp_chroma: CBP_CHROMA_NONE,
        }
    }

    /// True if nothing at all is coded (a `P_Skip` candidate).
    pub fn is_empty(&self) -> bool {
        self.cbp_luma == 0
            && self.cbp_chroma == CBP_CHROMA_NONE
            && self.luma_dc.iter().all(|&c| c == 0)
    }
}

/// The quantisers of one QP: luma and chroma (`QPc`), each with the intra
/// (1/3) and inter (1/6) rounding offsets of the reference encoder.
#[derive(Debug, Clone, Copy)]
pub struct MbQuantizers {
    luma: [H264Quantizer; 2],
    chroma: [H264Quantizer; 2],
}

impl MbQuantizers {
    /// Quantisers for luma QP `qp`.
    pub fn new(qp: u8) -> Self {
        let qpc = chroma_qp(qp);
        Self {
            luma: [H264Quantizer::new(qp, true), H264Quantizer::new(qp, false)],
            chroma: [
                H264Quantizer::new(qpc, true),
                H264Quantizer::new(qpc, false),
            ],
        }
    }

    /// The luma quantiser with intra rounding.
    pub fn luma_intra(&self) -> &H264Quantizer {
        &self.luma[0]
    }

    fn for_kind(&self, kind: ResidualKind) -> (&H264Quantizer, &H264Quantizer) {
        let i = usize::from(kind.is_inter());
        (&self.luma[i], &self.chroma[i])
    }
}

/// Forward transform and quantise `source - pred` for the macroblock at
/// luma position `(x, y)` into `out`.
#[allow(clippy::too_many_arguments)]
pub fn transform_macroblock(
    dsp: &Dsp,
    source: &Picture,
    pred: &Prediction,
    x: usize,
    y: usize,
    kind: ResidualKind,
    quantizers: &MbQuantizers,
    zero: ProvenZero,
    out: &mut Residual,
) {
    debug_assert_ne!(kind, ResidualKind::Intra4x4, "see intra_4x4_residual");
    out.reset(kind);
    let (luma_q, chroma_q) = quantizers.for_kind(kind);
    out.cbp_chroma = transform_chroma(dsp, source, pred, (x, y), kind, chroma_q, zero.chroma, out);
    if zero.luma {
        return;
    }
    let luma_residual = residual_of(dsp, source.plane(PlaneIndex::Y), (x, y), &pred.luma, MB);
    if kind == ResidualKind::Inter8x8 {
        for (b8, block) in out.luma_8x8.iter_mut().enumerate() {
            let offset = (b8 / 2) * 8 * MB + (b8 % 2) * 8;
            dsp.h264_forward_8x8(&luma_residual[offset..], MB, block);
        }
    } else {
        dsp.h264_forward_4x4(&luma_residual, MB, MB / 4, &mut out.luma);
    }

    out.cbp_luma = match kind {
        ResidualKind::Intra16x16 => {
            // DC: 4x4 Hadamard over the blocks' DC terms, halved (reference
            // encoder convention), quantised with one more bit of precision.
            let luma = &mut out.luma;
            let dc_in: [i32; 16] = core::array::from_fn(|blk| luma[blk][0]);
            let mut dc = dsp.h264_hadamard_4x4(&dc_in).map(|v| v >> 1);
            dsp.h264_quantize_dc(&mut dc, luma_q);
            out.luma_dc = dc;
            dsp.h264_quantize_4x4(luma, luma_q);
            for block in luma.iter_mut() {
                block[0] = 0; // the DC is coded in Intra16x16DCLevel
            }
            let any_ac = !all_zero(luma.as_flattened());
            if any_ac { CBP_LUMA_ALL } else { 0 }
        }
        ResidualKind::Inter => {
            dsp.h264_quantize_4x4(&mut out.luma, luma_q);
            eliminate_sparse_luma(&mut out.luma)
        }
        ResidualKind::Inter8x8 => {
            for block in &mut out.luma_8x8 {
                dsp.h264_quantize_8x8(block, luma_q);
            }
            eliminate_sparse_luma_8x8(&mut out.luma_8x8)
        }
        ResidualKind::Intra4x4 => unreachable!("Intra4x4 luma is coded block by block"),
    };
}

/// The residual of an `I_NxN` macroblock whose luma was already coded block
/// by block (`levels`, from [`crate::intra4x4::code_intra_4x4`]), into
/// `out`; its chroma is transformed here like any other intra macroblock's.
#[allow(clippy::too_many_arguments)]
pub fn intra_4x4_residual(
    dsp: &Dsp,
    source: &Picture,
    pred: &Prediction,
    x: usize,
    y: usize,
    quantizers: &MbQuantizers,
    levels: &[[i32; 16]; 16],
    out: &mut Residual,
) {
    out.reset(ResidualKind::Intra4x4);
    let (_, chroma_q) = quantizers.for_kind(ResidualKind::Intra4x4);
    out.cbp_chroma = transform_chroma(
        dsp,
        source,
        pred,
        (x, y),
        ResidualKind::Intra4x4,
        chroma_q,
        [false; 2],
        out,
    );
    out.cbp_luma = (0..4).fold(0u8, |cbp, b8| {
        let nonzero = blocks_of_8x8(b8).iter().any(|&blk| !all_zero(&levels[blk]));
        cbp | (u8::from(nonzero) << b8)
    });
    out.luma = *levels;
}

/// Chroma DC and AC levels per component of the macroblock at luma `(x, y)`
/// (§8.5.11), written into `out` (whose chroma DC must be cleared); returns
/// `CodedBlockPatternChroma`. Components in `proven_zero` are known to
/// quantise to zero and are not transformed.
#[allow(clippy::too_many_arguments)]
fn transform_chroma(
    dsp: &Dsp,
    source: &Picture,
    pred: &Prediction,
    (x, y): (usize, usize),
    kind: ResidualKind,
    chroma_q: &H264Quantizer,
    proven_zero: [bool; 2],
    out: &mut Residual,
) -> u8 {
    for (c, plane) in [PlaneIndex::U, PlaneIndex::V].into_iter().enumerate() {
        let ac = &mut out.chroma_ac[c];
        if proven_zero[c] {
            // Read (as zeros) if the other component codes AC.
            *ac = [[0; 16]; 4];
            continue;
        }
        let residual = residual_of(
            dsp,
            source.plane(plane),
            (x / 2, y / 2),
            &pred.chroma[c],
            MB_CHROMA,
        );
        dsp.h264_forward_4x4(
            &residual[..MB_CHROMA * MB_CHROMA],
            MB_CHROMA,
            MB_CHROMA / 4,
            ac,
        );
        let mut dc = hadamard_2x2(&core::array::from_fn(|blk| ac[blk][0]));
        dsp.h264_quantize_dc(&mut dc, chroma_q);
        out.chroma_dc[c] = dc;
        dsp.h264_quantize_4x4(ac, chroma_q);
        for block in ac.iter_mut() {
            block[0] = 0; // coded in ChromaDCLevel
        }
    }
    if kind.is_inter() {
        eliminate_sparse_chroma_ac(&mut out.chroma_ac);
    }
    let any_ac = !all_zero(out.chroma_ac.as_flattened().as_flattened());
    let any_dc = !all_zero(out.chroma_dc.as_flattened());
    if any_ac {
        CBP_CHROMA_AC
    } else if any_dc {
        CBP_CHROMA_DC
    } else {
        CBP_CHROMA_NONE
    }
}

/// Write `pred + residual` (normative scaling and inverse transforms,
/// §8.5.10–8.5.12) into `recon` for the macroblock at `(x, y)`.
pub fn reconstruct_macroblock(
    dsp: &Dsp,
    recon: &mut Picture,
    pred: &Prediction,
    x: usize,
    y: usize,
    res: &Residual,
    quantizers: &MbQuantizers,
) {
    let (luma_q, chroma_q) = quantizers.for_kind(res.kind);
    if res.kind == ResidualKind::Intra4x4 {
        // Already reconstructed block by block while it was coded.
    } else if res.kind.is_inter() && res.cbp_luma == 0 {
        // No luma levels: the reconstruction is the prediction.
        copy_prediction(recon.plane_mut(PlaneIndex::Y), (x, y), &pred.luma, MB);
    } else if res.kind == ResidualKind::Inter8x8 {
        let mut residual = [0i16; MB * MB];
        for (b8, levels) in res.luma_8x8.iter().enumerate() {
            let mut scaled = [0i32; 64];
            let mut block = [0i32; 64];
            dsp.h264_dequantize_8x8(levels, luma_q, &mut scaled);
            dsp.h264_inverse_8x8(&scaled, &mut block);
            let (bx, by) = (8 * (b8 % 2), 8 * (b8 / 2));
            for (i, &v) in block.iter().enumerate() {
                residual[(by + i / 8) * MB + bx + i % 8] = v as i16;
            }
        }
        add_residual(
            dsp,
            recon.plane_mut(PlaneIndex::Y),
            (x, y),
            &pred.luma,
            MB,
            &residual,
        );
    } else {
        let mut scaled = [[0i32; 16]; 16];
        dsp.h264_dequantize_4x4(&res.luma, luma_q, &mut scaled);
        if res.kind == ResidualKind::Intra16x16 {
            let dc = dsp.h264_dequantize_luma_dc(&res.luma_dc, luma_q);
            for (block, &d) in scaled.iter_mut().zip(&dc) {
                block[0] = d;
            }
        }
        inverse_and_add(
            dsp,
            recon.plane_mut(PlaneIndex::Y),
            (x, y),
            &pred.luma,
            MB,
            &scaled,
        );
    }
    for (c, plane) in [PlaneIndex::U, PlaneIndex::V].into_iter().enumerate() {
        if res.cbp_chroma == CBP_CHROMA_NONE {
            // No chroma levels: the reconstruction is the prediction.
            copy_prediction(
                recon.plane_mut(plane),
                (x / 2, y / 2),
                &pred.chroma[c],
                MB_CHROMA,
            );
            continue;
        }
        let mut scaled = [[0i32; 16]; 4];
        dsp.h264_dequantize_4x4(&res.chroma_ac[c], chroma_q, &mut scaled);
        let dc = dsp.h264_dequantize_chroma_dc(&res.chroma_dc[c], chroma_q);
        for (block, &d) in scaled.iter_mut().zip(&dc) {
            block[0] = d;
        }
        inverse_and_add(
            dsp,
            recon.plane_mut(plane),
            (x / 2, y / 2),
            &pred.chroma[c],
            MB_CHROMA,
            &scaled,
        );
    }
}

/// Residual `source - pred` of the `size` x `size` block at `pos`, raster
/// with stride `size` (the first `size * size` entries are used).
fn residual_of(
    dsp: &Dsp,
    source: &Plane,
    pos: (usize, usize),
    pred: &[u8],
    size: usize,
) -> [i16; MB * MB] {
    let block = BlockSize::new(size, size).expect("macroblock sizes are kernel sizes");
    let src = source
        .region(pos.0 as isize, pos.1 as isize, size, size)
        .expect("block inside the picture");
    let pred = PlaneView::new(pred, size, size, size).expect("prediction covers the block");
    let mut residual = [0i16; MB * MB];
    dsp.residual(block, &src, &pred, &mut residual, size);
    residual
}

/// Inverse transform the scaled 4x4 blocks (raster order over the block) and
/// write `pred + residual` into the `size` x `size` block of `plane` at `pos`.
fn inverse_and_add(
    dsp: &Dsp,
    plane: &mut Plane,
    pos: (usize, usize),
    pred: &[u8],
    size: usize,
    scaled: &[[i32; 16]],
) {
    let mut blocks = [[0i32; 16]; 16];
    let blocks = &mut blocks[..scaled.len()];
    dsp.h264_inverse_4x4(scaled, blocks);
    // Lay the 4x4 residual blocks out as one size x size raster.
    let mut residual = [0i16; MB * MB];
    let per_row = size / 4;
    for (blk, block) in blocks.iter().enumerate() {
        let (bx, by) = (4 * (blk % per_row), 4 * (blk / per_row));
        for (i, &v) in block.iter().enumerate() {
            residual[(by + i / 4) * size + bx + i % 4] = v as i16;
        }
    }
    add_residual(dsp, plane, pos, pred, size, &residual);
}

/// Write `pred + residual` (raster, stride `size`) into the `size` x `size`
/// block of `plane` at `pos`.
fn add_residual(
    dsp: &Dsp,
    plane: &mut Plane,
    pos: (usize, usize),
    pred: &[u8],
    size: usize,
    residual: &[i16],
) {
    copy_prediction(plane, pos, pred, size);
    let mut dst = plane
        .region_mut(pos.0 as isize, pos.1 as isize, size, size)
        .expect("block inside the picture");
    let block = BlockSize::new(size, size).expect("macroblock sizes are kernel sizes");
    dsp.add_residual(block, &mut dst, &residual[..size * size], size);
}

/// Copy the `size` x `size` prediction (raster, stride `size`) into the
/// block of `plane` at `pos`.
fn copy_prediction(plane: &mut Plane, pos: (usize, usize), pred: &[u8], size: usize) {
    let mut dst = plane
        .region_mut(pos.0 as isize, pos.1 as isize, size, size)
        .expect("block inside the picture");
    for r in 0..size {
        dst.row_mut(r)
            .copy_from_slice(&pred[r * size..(r + 1) * size]);
    }
}

/// 2x2 Hadamard transform of a chroma DC block (H.264 eq. 8-328; the same
/// matrix serves the encoder's forward transform).
fn hadamard_2x2(c: &[i32; 4]) -> [i32; 4] {
    [
        c[0] + c[1] + c[2] + c[3],
        c[0] - c[1] + c[2] - c[3],
        c[0] + c[1] - c[2] - c[3],
        c[0] - c[1] - c[2] + c[3],
    ]
}

/// Copy the prediction into `recon` unchanged (`P_Skip`).
pub fn write_prediction(recon: &mut Picture, pred: &Prediction, x: usize, y: usize) {
    let mut out = recon.plane_mut(PlaneIndex::Y).view_mut();
    for r in 0..16 {
        out.row_mut(y + r)[x..x + 16].copy_from_slice(&pred.luma[r * 16..r * 16 + 16]);
    }
    for (c, plane) in [PlaneIndex::U, PlaneIndex::V].into_iter().enumerate() {
        let mut out = recon.plane_mut(plane).view_mut();
        for r in 0..8 {
            out.row_mut(y / 2 + r)[x / 2..x / 2 + 8]
                .copy_from_slice(&pred.chroma[c][r * 8..r * 8 + 8]);
        }
    }
}

/// Coefficient elimination thresholds of the reference encoder (JM
/// `_LUMA_COEFF_COST_`, `_LUMA_MB_COEFF_COST_`, `_CHROMA_COEFF_COST_`):
/// an inter 8x8 luma block whose levels cost less than `LUMA_8X8` is dropped,
/// all luma is dropped if the macroblock total is below `LUMA_MB`, and chroma
/// AC below `CHROMA_AC`. Sparse ±1 levels cost more bits (cbp, significance
/// map, contexts) than the distortion they remove, especially at low rates.
const ELIMINATE_LUMA_8X8: u32 = 4;
const ELIMINATE_LUMA_MB: u32 = 6;
const ELIMINATE_CHROMA_AC: u32 = 4;
/// Cost of a lone ±1 level by the number of zeros before it in scan order
/// (JM `COEFF_COST4x4`); any level beyond ±1 makes the block "expensive".
const COEFF_COST_BY_RUN: [u32; 16] = [3, 2, 2, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const EXPENSIVE_COEFF_COST: u32 = 9;

/// The elimination cost of one 4x4 block's levels (raster), skipping the
/// first `first` scan positions.
fn coefficient_cost(levels: &[i32; 16], first: usize) -> u32 {
    if all_zero(levels) {
        return 0;
    }
    let mut cost = 0;
    let mut run = 0usize;
    for &pos in &ZIGZAG_4X4[first..] {
        match levels[pos].unsigned_abs() {
            0 => run += 1,
            1 => {
                cost += COEFF_COST_BY_RUN[run];
                run = 0;
            }
            _ => return EXPENSIVE_COEFF_COST,
        }
    }
    cost
}

/// Drop cheap, sparse inter luma residual (per 8x8, then the whole
/// macroblock) and return `CodedBlockPatternLuma`.
fn eliminate_sparse_luma(levels: &mut [[i32; 16]; 16]) -> u8 {
    let mut total = 0;
    for b8 in 0..4 {
        let blocks = blocks_of_8x8(b8);
        let cost: u32 = blocks
            .iter()
            .map(|&blk| coefficient_cost(&levels[blk], 0))
            .sum();
        if cost < ELIMINATE_LUMA_8X8 {
            for blk in blocks {
                levels[blk] = [0; 16];
            }
        } else {
            total += cost;
        }
    }
    if total < ELIMINATE_LUMA_MB {
        *levels = [[0; 16]; 16];
    }
    (0..4).fold(0u8, |cbp, b8| {
        let nonzero = blocks_of_8x8(b8).iter().any(|&blk| !all_zero(&levels[blk]));
        cbp | (u8::from(nonzero) << b8)
    })
}

/// Cost of a lone ±1 level in an 8x8 block by the number of zeros before it
/// in scan order (JM `COEFF_COST8x8`, frame scan).
const COEFF_COST_8X8_BY_RUN: [u32; 24] = [
    3, 3, 3, 3, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
];

/// The elimination cost of one 8x8 block's levels (raster).
fn coefficient_cost_8x8(levels: &[i32; 64]) -> u32 {
    if all_zero(levels) {
        return 0;
    }
    let mut cost = 0;
    let mut run = 0usize;
    for &pos in &ZIGZAG_8X8 {
        match levels[pos].unsigned_abs() {
            0 => run += 1,
            1 => {
                cost += COEFF_COST_8X8_BY_RUN.get(run).copied().unwrap_or(0);
                run = 0;
            }
            _ => return EXPENSIVE_COEFF_COST,
        }
    }
    cost
}

/// [`eliminate_sparse_luma`] for 8x8 transform blocks, with the same
/// per-8x8 and per-macroblock thresholds.
fn eliminate_sparse_luma_8x8(levels: &mut [[i32; 64]; 4]) -> u8 {
    let mut total = 0;
    for block in levels.iter_mut() {
        let cost = coefficient_cost_8x8(block);
        if cost < ELIMINATE_LUMA_8X8 {
            *block = [0; 64];
        } else {
            total += cost;
        }
    }
    if total < ELIMINATE_LUMA_MB {
        *levels = [[0; 64]; 4];
    }
    (0..4).fold(0u8, |cbp, b8| {
        cbp | (u8::from(!all_zero(&levels[b8])) << b8)
    })
}

/// Drop cheap, sparse inter chroma AC residual (both components together).
fn eliminate_sparse_chroma_ac(ac: &mut [[[i32; 16]; 4]; 2]) {
    let cost: u32 = ac
        .iter()
        .flatten()
        .map(|block| coefficient_cost(block, 1))
        .sum();
    if cost < ELIMINATE_CHROMA_AC {
        *ac = [[[0; 16]; 4]; 2];
    }
}

/// True if every level is zero. Written as an OR-reduction rather than
/// `iter().any(..)` so it vectorises (no early exit per element); most
/// blocks at video bitrates are all zero, so this is the common test.
pub fn all_zero(levels: &[i32]) -> bool {
    levels.iter().fold(0, |acc, &c| acc | c) == 0
}

/// The four 4x4 blocks (`by * 4 + bx`) of 8x8 block `b8` (raster quadrants).
pub fn blocks_of_8x8(b8: usize) -> [usize; 4] {
    let (x, y) = (2 * (b8 % 2), 2 * (b8 / 2));
    [
        y * 4 + x,
        y * 4 + x + 1,
        (y + 1) * 4 + x,
        (y + 1) * 4 + x + 1,
    ]
}
