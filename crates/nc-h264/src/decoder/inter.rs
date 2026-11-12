//! Inter prediction of P macroblocks (§8.4.2): fractional sample
//! interpolation through the nc-dsp H.264 kernels and explicit weighted
//! prediction (§8.4.2.3.2).
//!
//! Interpolation is a per-sample process, so a partition is predicted as
//! any tiling of square blocks with its vector: the whole macroblock when
//! all its vectors and references agree, else each 8x8 block whole or as
//! four 4x4 blocks. The prediction is written straight into the picture,
//! where the residual is then added.

use nc_common::{Picture, Plane, PlaneIndex, PlaneView, PlaneViewMut};
use nc_dsp::{BlockSize, Dsp, Filter, H264Predictor};
use nc_encoder::Mv;

use super::dpb::RefPicture;
use super::mbstate::MbState;
use super::slice::{Weight, WeightTable};
use super::{DecodeError, Result};

/// Fractional bits of a luma vector (quarter samples) and of the same
/// vector read as a 4:2:0 chroma vector (eighth samples, eq. 8-229).
const LUMA_FRAC_BITS: i32 = 2;
const CHROMA_FRAC_BITS: i32 = 3;
/// Luma block sides with a kernel; chroma blocks are half as wide (a 2x2
/// chroma block is predicted as the corner of a 4x4 one).
const SIDES: [usize; 3] = [16, 8, 4];
/// Largest interpolation window: 16 + 6 - 1 samples square.
const MAX_WINDOW: usize = 21;
/// Smallest kernel block side.
const MIN_KERNEL_SIDE: usize = 4;

/// The interpolation kernels of every square block size, per component.
#[derive(Debug, Clone)]
pub(super) struct InterKernels {
    luma: [H264Predictor; 3],
    chroma: [H264Predictor; 3],
}

impl InterKernels {
    pub fn new(dsp: &Dsp) -> Self {
        let kernel = |filter, side: usize| {
            dsp.h264_predictor(filter, BlockSize::new(side, side).expect("kernel size"))
        };
        Self {
            luma: SIDES.map(|side| kernel(Filter::H264Luma, side)),
            chroma: [8, 4, 4].map(|side| kernel(Filter::H264Chroma, side)),
        }
    }
}

/// One reference plane as the kernels read it: its padded samples and
/// the position of visible sample (0, 0) in them.
#[derive(Clone, Copy)]
struct Source<'a> {
    padded: PlaneView<'a>,
    border: (usize, usize),
    /// The plane itself, for windows beyond the padding.
    plane: &'a Plane,
}

impl<'a> Source<'a> {
    fn new(plane: &'a Plane) -> Self {
        Self {
            padded: plane.padded_view(),
            border: (plane.border_x(), plane.border_y()),
            plane,
        }
    }
}

/// The reference list of a slice and its weights.
pub(super) struct InterContext<'a> {
    kernels: &'a InterKernels,
    /// Planes (Y, U, V) of each list entry's picture.
    refs: Vec<Option<[Source<'a>; 3]>>,
    weights: Option<&'a WeightTable>,
    monochrome: bool,
}

/// A block of one component to predict.
struct Target<'k> {
    kernel: &'k H264Predictor,
    filter: Filter,
    frac_bits: i32,
    /// Position and side in the component's samples.
    pos: (usize, usize),
    side: usize,
}

impl<'a> InterContext<'a> {
    pub fn new(
        kernels: &'a InterKernels,
        refs: &'a [Option<RefPicture>],
        weights: Option<&'a WeightTable>,
        monochrome: bool,
    ) -> Self {
        let refs = refs
            .iter()
            .map(|r| {
                r.as_ref()
                    .map(|r| PlaneIndex::ALL.map(|p| Source::new(r.picture.plane(p))))
            })
            .collect();
        Self {
            kernels,
            refs,
            weights,
            monochrome,
        }
    }

    /// Predict the P macroblock `mb` at macroblock position (`mx`, `my`).
    pub fn predict(&self, picture: &mut Picture, mb: &MbState, mx: usize, my: usize) -> Result<()> {
        let [y, u, v] = picture.planes_mut();
        let mut dst = [y.view_mut(), u.view_mut(), v.view_mut()];
        if mb.single_motion {
            return self.block(&mut dst, mb.mvs[0], mb.ref_idx[0], (mx * 16, my * 16), 0);
        }
        for b8 in 0..4 {
            let (x4, y4) = ((b8 % 2) * 2, (b8 / 2) * 2);
            let ref_idx = mb.ref_idx[b8];
            let corner = mb.mvs[y4 * 4 + x4];
            let same = [(1, 0), (0, 1), (1, 1)]
                .iter()
                .all(|&(dx, dy)| mb.mvs[(y4 + dy) * 4 + x4 + dx] == corner);
            if same {
                let pos = (mx * 16 + x4 * 4, my * 16 + y4 * 4);
                self.block(&mut dst, corner, ref_idx, pos, 1)?;
                continue;
            }
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let mv = mb.mvs[(y4 + dy) * 4 + x4 + dx];
                let pos = (mx * 16 + (x4 + dx) * 4, my * 16 + (y4 + dy) * 4);
                self.block(&mut dst, mv, ref_idx, pos, 2)?;
            }
        }
        Ok(())
    }

    /// One square luma block of side `SIDES[size]` at (`x`, `y`) and its
    /// chroma, from reference `ref_idx` displaced by `mv`, into the picture
    /// planes `dst`.
    fn block(
        &self,
        dst: &mut [PlaneViewMut<'_>; 3],
        mv: Mv,
        ref_idx: i8,
        (x, y): (usize, usize),
        size: usize,
    ) -> Result<()> {
        let sources = usize::try_from(ref_idx)
            .ok()
            .and_then(|r| self.refs.get(r).and_then(Option::as_ref))
            .ok_or(DecodeError::Malformed("inter prediction from no picture"))?;
        let side = SIDES[size];
        let weight = self
            .weights
            .filter(|w| !w.is_identity(ref_idx as usize))
            .map(|w| (w, w.weights[ref_idx as usize]));
        let [luma_dst, cb_dst, cr_dst] = dst;
        let luma = Target {
            kernel: &self.kernels.luma[size],
            filter: Filter::H264Luma,
            frac_bits: LUMA_FRAC_BITS,
            pos: (x, y),
            side,
        };
        interpolate(&luma, &sources[0], luma_dst, mv);
        if let Some((table, w)) = weight {
            apply_weight(luma_dst, (x, y), side, w[0], table.luma_log2_denom);
        }
        if self.monochrome {
            return Ok(());
        }
        let chroma = Target {
            kernel: &self.kernels.chroma[size],
            filter: Filter::H264Chroma,
            frac_bits: CHROMA_FRAC_BITS,
            pos: (x / 2, y / 2),
            side: side / 2,
        };
        for (comp, plane_dst) in [cb_dst, cr_dst].into_iter().enumerate() {
            let source = &sources[1 + comp];
            if chroma.side >= MIN_KERNEL_SIDE {
                interpolate(&chroma, source, plane_dst, mv);
            } else {
                // 2x2: the top-left corner of a 4x4 prediction.
                let corner = Target {
                    side: MIN_KERNEL_SIDE,
                    ..chroma
                };
                let mut block = [0u8; MIN_KERNEL_SIDE * MIN_KERNEL_SIDE];
                predict(&corner, source, mv, &mut block, MIN_KERNEL_SIDE);
                let mut out = plane_dst
                    .sub_view_mut(chroma.pos.0, chroma.pos.1, chroma.side, chroma.side)
                    .expect("block inside the picture");
                for (row, samples) in block
                    .as_chunks::<MIN_KERNEL_SIDE>()
                    .0
                    .iter()
                    .take(chroma.side)
                    .enumerate()
                {
                    out.row_mut(row).copy_from_slice(&samples[..chroma.side]);
                }
            }
            if let Some((table, w)) = weight {
                apply_weight(
                    plane_dst,
                    chroma.pos,
                    chroma.side,
                    w[1 + comp],
                    table.chroma_log2_denom,
                );
            }
        }
        Ok(())
    }
}

/// Predict `target` from `source` straight into the picture plane `dst`.
fn interpolate(target: &Target<'_>, source: &Source<'_>, dst: &mut PlaneViewMut<'_>, mv: Mv) {
    let (x, y) = target.pos;
    assert!(
        x + target.side <= dst.width() && y + target.side <= dst.height(),
        "block inside the picture"
    );
    let stride = dst.stride();
    predict(
        target,
        source,
        mv,
        &mut dst.data_mut()[y * stride + x..],
        stride,
    );
}

/// Predict `target` displaced by `mv` into `out` (`out_stride`). Reference
/// samples outside the picture are clamped to its edge (eqs. 8-228..8-231):
/// the padded border is an edge extension, and windows beyond it are
/// copied clamped. Phase 0 of every filter is the identity (eqs. 8-241,
/// 8-266): the kernels copy whole-sample blocks themselves.
fn predict(target: &Target<'_>, source: &Source<'_>, mv: Mv, out: &mut [u8], out_stride: usize) {
    let (mvx, mvy) = (i32::from(mv.x), i32::from(mv.y));
    let frac_bits = target.frac_bits;
    let mask = (1 << frac_bits) - 1;
    let window = target.side + target.filter.taps() - 1;
    let before = target.filter.before() as isize;
    // Window corner relative to the visible (0, 0).
    let left = target.pos.0 as isize + (mvx >> frac_bits) as isize - before;
    let top = target.pos.1 as isize + (mvy >> frac_bits) as isize - before;
    let (fx, fy) = ((mvx & mask) as usize, (mvy & mask) as usize);
    let padded = &source.padded;
    let (col, row) = (
        left + source.border.0 as isize,
        top + source.border.1 as isize,
    );
    let inside = col >= 0
        && row >= 0
        && col as usize + window <= padded.width()
        && row as usize + window <= padded.height();
    if inside {
        let start = row as usize * padded.stride() + col as usize;
        let kernel_window = &padded.data()[start..];
        target
            .kernel
            .predict(kernel_window, padded.stride(), fx, fy, out, out_stride);
    } else {
        let mut buf = [0u8; MAX_WINDOW * MAX_WINDOW];
        let view = clamped_window(source.plane, left, top, window, &mut buf);
        target
            .kernel
            .predict(view.data(), view.stride(), fx, fy, out, out_stride);
    }
}

fn clamped_window<'a>(
    source: &Plane,
    left: isize,
    top: isize,
    side: usize,
    buf: &'a mut [u8],
) -> PlaneView<'a> {
    let picture = source.view();
    let (w, h) = (picture.width() as isize, picture.height() as isize);
    for (r, row) in buf.chunks_exact_mut(side).take(side).enumerate() {
        let src = picture.row((top + r as isize).clamp(0, h - 1) as usize);
        for (c, v) in row.iter_mut().enumerate() {
            *v = src[(left + c as isize).clamp(0, w - 1) as usize];
        }
    }
    PlaneView::new(&buf[..side * side], side, side, side).expect("window fits the buffer")
}

/// Explicit weighted sample prediction of one list (eqs. 8-270, 8-271)
/// over the `side` block at (`x`, `y`) of `plane`, in place.
fn apply_weight(
    plane: &mut PlaneViewMut<'_>,
    (x, y): (usize, usize),
    side: usize,
    w: Weight,
    log2_denom: u32,
) {
    let mut block = plane
        .sub_view_mut(x, y, side, side)
        .expect("block inside the picture");
    let round = if log2_denom >= 1 {
        1 << (log2_denom - 1)
    } else {
        0
    };
    for row in 0..side {
        for sample in block.row_mut(row) {
            let weighted = ((i32::from(*sample) * w.weight + round) >> log2_denom) + w.offset;
            *sample = weighted.clamp(0, 255) as u8;
        }
    }
}
