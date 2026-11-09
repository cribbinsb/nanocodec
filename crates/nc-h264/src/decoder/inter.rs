//! Inter prediction of P macroblocks (§8.4.2): fractional sample
//! interpolation through the nc-dsp H.264 kernels and explicit weighted
//! prediction (§8.4.2.3.2).
//!
//! Interpolation is a per-sample process, so a partition is predicted as
//! any tiling of square blocks with its vector: the whole macroblock when
//! all its vectors and references agree, else each 8x8 block whole or as
//! four 4x4 blocks. The prediction is written straight into the picture,
//! where the residual is then added.

use nc_common::{Picture, Plane, PlaneIndex, PlaneView};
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

/// The reference list of a slice and its weights.
pub(super) struct InterContext<'a> {
    pub kernels: &'a InterKernels,
    pub refs: &'a [Option<RefPicture>],
    pub weights: Option<&'a WeightTable>,
    pub monochrome: bool,
}

impl InterContext<'_> {
    /// Predict the P macroblock `mb` at macroblock position (`mx`, `my`).
    pub fn predict(&self, picture: &mut Picture, mb: &MbState, mx: usize, my: usize) -> Result<()> {
        let uniform = mb.mvs.iter().all(|&mv| mv == mb.mvs[0])
            && mb.ref_idx.iter().all(|&r| r == mb.ref_idx[0]);
        if uniform {
            return self.block(picture, mb.mvs[0], mb.ref_idx[0], (mx * 16, my * 16), 0);
        }
        for b8 in 0..4 {
            let (x4, y4) = ((b8 % 2) * 2, (b8 / 2) * 2);
            let ref_idx = mb.ref_idx[b8];
            let corner = mb.mvs[y4 * 4 + x4];
            let same = [(1, 0), (0, 1), (1, 1)]
                .iter()
                .all(|&(dx, dy)| mb.mvs[(y4 + dy) * 4 + x4 + dx] == corner);
            if same {
                self.block(
                    picture,
                    corner,
                    ref_idx,
                    (mx * 16 + x4 * 4, my * 16 + y4 * 4),
                    1,
                )?;
                continue;
            }
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let mv = mb.mvs[(y4 + dy) * 4 + x4 + dx];
                let pos = (mx * 16 + (x4 + dx) * 4, my * 16 + (y4 + dy) * 4);
                self.block(picture, mv, ref_idx, pos, 2)?;
            }
        }
        Ok(())
    }

    /// One square luma block of side `SIDES[size]` at (`x`, `y`) and its
    /// chroma, from reference `ref_idx` displaced by `mv`.
    fn block(
        &self,
        picture: &mut Picture,
        mv: Mv,
        ref_idx: i8,
        (x, y): (usize, usize),
        size: usize,
    ) -> Result<()> {
        let reference = usize::try_from(ref_idx)
            .ok()
            .and_then(|r| self.refs.get(r).cloned().flatten())
            .ok_or(DecodeError::Malformed("inter prediction from no picture"))?;
        let reference = &reference.picture;
        let side = SIDES[size];
        let weight = self
            .weights
            .filter(|w| !w.is_identity(ref_idx as usize))
            .map(|w| (w, w.weights[ref_idx as usize]));
        let luma = (
            reference.plane(PlaneIndex::Y),
            picture.plane_mut(PlaneIndex::Y),
        );
        interpolate(
            &self.kernels.luma[size],
            Filter::H264Luma,
            LUMA_FRAC_BITS,
            luma.0,
            luma.1,
            (x, y),
            side,
            mv,
        );
        if let Some((table, w)) = weight {
            apply_weight(
                picture.plane_mut(PlaneIndex::Y),
                (x, y),
                side,
                w[0],
                table.luma_log2_denom,
            );
        }
        if self.monochrome {
            return Ok(());
        }
        let chroma_side = side / 2;
        for (comp, plane) in [PlaneIndex::U, PlaneIndex::V].into_iter().enumerate() {
            let pos = (x / 2, y / 2);
            let source = reference.plane(plane);
            if chroma_side >= MIN_KERNEL_SIDE {
                interpolate(
                    &self.kernels.chroma[size],
                    Filter::H264Chroma,
                    CHROMA_FRAC_BITS,
                    source,
                    picture.plane_mut(plane),
                    pos,
                    chroma_side,
                    mv,
                );
            } else {
                // 2x2: the top-left corner of a 4x4 prediction.
                let mut block = [0u8; MIN_KERNEL_SIDE * MIN_KERNEL_SIDE];
                predict(
                    &self.kernels.chroma[size],
                    Filter::H264Chroma,
                    CHROMA_FRAC_BITS,
                    source,
                    pos,
                    MIN_KERNEL_SIDE,
                    mv,
                    &mut block,
                    MIN_KERNEL_SIDE,
                );
                let mut dst = picture
                    .plane_mut(plane)
                    .region_mut(pos.0 as isize, pos.1 as isize, chroma_side, chroma_side)
                    .expect("block inside the picture");
                for row in 0..chroma_side {
                    dst.row_mut(row).copy_from_slice(
                        &block[row * MIN_KERNEL_SIDE..row * MIN_KERNEL_SIDE + chroma_side],
                    );
                }
            }
            if let Some((table, w)) = weight {
                apply_weight(
                    picture.plane_mut(plane),
                    pos,
                    chroma_side,
                    w[1 + comp],
                    table.chroma_log2_denom,
                );
            }
        }
        Ok(())
    }
}

/// Interpolate the `side` block at (`x`, `y`) of `dst` from `source`.
#[allow(clippy::too_many_arguments)]
fn interpolate(
    kernel: &H264Predictor,
    filter: Filter,
    frac_bits: i32,
    source: &Plane,
    dst: &mut Plane,
    (x, y): (usize, usize),
    side: usize,
    mv: Mv,
) {
    let mut block = dst
        .region_mut(x as isize, y as isize, side, side)
        .expect("block inside the picture");
    let stride = block.stride();
    predict(
        kernel,
        filter,
        frac_bits,
        source,
        (x, y),
        side,
        mv,
        block.data_mut(),
        stride,
    );
}

/// Predict the `side` block at (`x`, `y`) displaced by `mv` (`frac_bits`
/// fractional bits) into `out` (`out_stride`). Reference samples outside
/// the picture are clamped to its edge (eqs. 8-228..8-231): the padded
/// border is an edge extension, and windows beyond it are copied clamped.
#[allow(clippy::too_many_arguments)]
fn predict(
    kernel: &H264Predictor,
    filter: Filter,
    frac_bits: i32,
    source: &Plane,
    (x, y): (usize, usize),
    side: usize,
    mv: Mv,
    out: &mut [u8],
    out_stride: usize,
) {
    let (mvx, mvy) = (i32::from(mv.x), i32::from(mv.y));
    let mask = (1 << frac_bits) - 1;
    let window = side + filter.taps() - 1;
    let left = x as isize + (mvx >> frac_bits) as isize - filter.before() as isize;
    let top = y as isize + (mvy >> frac_bits) as isize - filter.before() as isize;
    let (fx, fy) = ((mvx & mask) as usize, (mvy & mask) as usize);
    // A whole-sample vector predicts the reference block itself (phase 0
    // of every filter is the identity, eqs. 8-241, 8-266): copied directly
    // when it lies inside the padded reference.
    if (fx, fy) == (0, 0)
        && let Some(block) = source.region(
            left + filter.before() as isize,
            top + filter.before() as isize,
            side,
            side,
        )
    {
        match side {
            16 => copy_block::<16>(&block, out, out_stride),
            8 => copy_block::<8>(&block, out, out_stride),
            _ => copy_block::<4>(&block, out, out_stride),
        }
        return;
    }
    if let Some(view) = source.region(left, top, window, window) {
        kernel.predict(view.data(), view.stride(), fx, fy, out, out_stride);
    } else {
        let mut buf = [0u8; MAX_WINDOW * MAX_WINDOW];
        let view = clamped_window(source, left, top, window, &mut buf);
        kernel.predict(view.data(), view.stride(), fx, fy, out, out_stride);
    }
}

/// Copy the `N` x `N` `block` into `out` (fixed-size row moves, no
/// per-row length arithmetic).
fn copy_block<const N: usize>(block: &PlaneView<'_>, out: &mut [u8], out_stride: usize) {
    for row in 0..N {
        let src: &[u8; N] = block.row(row)[..N].try_into().expect("row of N samples");
        let dst: &mut [u8; N] = (&mut out[row * out_stride..row * out_stride + N])
            .try_into()
            .expect("row of N samples");
        *dst = *src;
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
    plane: &mut Plane,
    (x, y): (usize, usize),
    side: usize,
    w: Weight,
    log2_denom: u32,
) {
    let mut block = plane
        .region_mut(x as isize, y as isize, side, side)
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
