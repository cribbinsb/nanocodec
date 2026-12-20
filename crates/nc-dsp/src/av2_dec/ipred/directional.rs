//! Directional prediction in its three zones: z1 (angles below 90 degrees,
//! from the top and top-right edge), z2 (90 to 180, from top and left) and
//! z3 (above 180, from the left and bottom-left). Luma interpolates with
//! AV2's 4-tap filter, chroma bilinearly. Around them: the intra edge filter
//! (strength by block size, angle and smooth neighbours), multiple reference
//! lines (line `mrl_idx`, or with [`ANGLE_MULTI_MRL_FLAG`] the mean of that
//! line's and line 0's predictions) and intra bi-prediction, which blends z1
//! and z3 predictions of the opposite direction by position.
//!
//! Ported from dav2d `src/ipred_tmpl.c` (`ipred_z{1,2,3}_c`,
//! `get_filter_strength`, `filter_edge`, `ibp_blend`; commit 237229e,
//! BSD-2-Clause, see `docs/licenses/dav2d`). The angle derivatives and the
//! 4-tap filters are AVM's, shared with [`crate::intra::shared::av2`].

use nc_common::{BitDepth, Sample};

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod mixed_word_edges;
#[cfg(target_arch = "aarch64")]
mod z1_word_neon;
#[cfg(target_arch = "x86_64")]
mod z1_word_x86;
#[cfg(target_arch = "aarch64")]
mod z2_word_neon;
#[cfg(target_arch = "x86_64")]
mod z2_word_x86;
#[cfg(target_arch = "aarch64")]
mod z3_word_neon;
#[cfg(target_arch = "x86_64")]
mod z3_word_x86;

use super::ibp::IBP_WEIGHTS;
use super::{
    ANGLE_HAS_LEFT_FLAG, ANGLE_HAS_TOP_FLAG, ANGLE_IBP_FLAG, ANGLE_IS_LUMA, ANGLE_MASK,
    ANGLE_MRL_IDX_SHIFT, ANGLE_MULTI_MRL_FLAG, ANGLE_SMOOTH_LEFT_EDGE_FLAG,
    ANGLE_SMOOTH_TOP_EDGE_FLAG, ANGLE_USE_EDGE_FILTER_FLAG, Block, SampleRef, TMP_LEN, TMP_STRIDE,
    clip_pixel, mrl_idx,
};
use crate::intra::shared::av2::{DERIVATIVE, FOUR_TAP, FOUR_TAP_BITS, TWO_TAP_BITS};

/// Angle of pure vertical prediction (degrees).
const VERTICAL: i32 = 90;
/// Angle of pure horizontal prediction (degrees).
const HORIZONTAL: i32 = 180;
/// Angle opposite pure vertical (degrees), where z3 measures from.
const VERTICAL_DOWN: i32 = 270;
/// Fraction bits of a projected position.
const POSITION_BITS: u32 = 6;
/// One sample step in projected-position units.
const STEP: i32 = 1 << POSITION_BITS;
/// Longest edge run a zone reads: the reference line margin (at most 3),
/// one side, the other side and twice the margin again.
const EDGE_RUN: usize = 3 + 64 + 64 + 2 * 3;
/// Bits of the bi-prediction blend weights (they blend out of 128).
const IBP_BLEND_BITS: u32 = 7;
/// log2 of the bi-prediction weight grid's side (16).
const IBP_GRID_LOG2: u32 = 4;

/// The picture extent from the block (dav2d's `max_width`/`max_height`):
/// the edge filter leaves samples past the picture's edge unfiltered.
#[derive(Debug, Clone, Copy)]
pub(super) struct PictureLimits {
    pub(super) max_width: i32,
    pub(super) max_height: i32,
}

/// One zone's predictor, for the multi-line and bi-prediction passes.
pub(super) type ZoneFn<T> =
    fn(&mut Block<'_, T>, SampleRef<'_, T>, usize, usize, i32, PictureLimits, BitDepth);

/// The edge filter's 5-tap kernels by strength (1..=3), out of 16.
pub(crate) const EDGE_FILTER_TAPS: [[u32; 5]; 3] =
    [[0, 4, 8, 4, 0], [0, 5, 6, 5, 0], [2, 4, 4, 4, 2]];
/// Bits of the edge filter's kernels.
pub(crate) const EDGE_FILTER_BITS: u32 = 4;

/// Edge filter strengths by block size: for each largest `width + height`,
/// the (smallest angle distance, strength) steps, strongest first; below
/// the last step the filter is off.
type StrengthTable = &'static [(usize, &'static [(i32, usize)])];

/// Strengths next to smooth-predicted neighbours.
const SMOOTH_STRENGTH: StrengthTable = &[
    (8, &[(64, 2), (40, 1)]),
    (16, &[(48, 2), (20, 1)]),
    (24, &[(4, 3)]),
    (usize::MAX, &[(i32::MIN, 3)]),
];

/// Strengths next to other neighbours.
const SHARP_STRENGTH: StrengthTable = &[
    (8, &[(56, 1)]),
    (16, &[(40, 1)]),
    (24, &[(32, 3), (16, 2), (8, 1)]),
    (32, &[(32, 3), (4, 2), (i32::MIN, 1)]),
    (usize::MAX, &[(i32::MIN, 3)]),
];

/// Edge filter strength (0 = off, 1..=3 = kernel) for `wh` = width +
/// height and the angle's distance `d` from the edge's axis
/// (`get_filter_strength`); smooth-predicted neighbours filter harder.
pub(crate) fn filter_strength(wh: usize, d: i32, smooth: bool) -> usize {
    let table = if smooth {
        SMOOTH_STRENGTH
    } else {
        SHARP_STRENGTH
    };
    let (_, steps) = table
        .iter()
        .find(|&&(max_wh, _)| wh <= max_wh)
        .expect("last row is unbounded");
    steps
        .iter()
        .find(|&&(min_d, _)| d >= min_d)
        .map_or(0, |&(_, strength)| strength)
}

/// Smooths `input` into `out` with the 5-tap kernel of `strength`
/// (`filter_edge`): only positions in `lim_from..lim_to` are filtered (the
/// rest, past the picture, are copied), and reads clamp to `input`.
fn filter_edge<T: Sample>(out: &mut [T], lim_from: i32, lim_to: i32, input: &[T], strength: usize) {
    let kernel = &EDGE_FILTER_TAPS[strength - 1];
    let last = input.len() as i32 - 1;
    let read = |i: i32| input[i.clamp(0, last) as usize];
    for (i, o) in out.iter_mut().enumerate() {
        let i = i as i32;
        *o = if i < lim_from || i >= lim_to {
            read(i)
        } else {
            let sum: u32 = kernel
                .iter()
                .zip(i - 2..)
                .map(|(&k, j)| k * Into::<u32>::into(read(j)))
                .sum();
            T::from_i32(((sum + (1 << (EDGE_FILTER_BITS - 1))) >> EDGE_FILTER_BITS) as i32)
        };
    }
}

/// The edge `src` copied into `out`, through the edge filter when
/// `strength` is nonzero.
fn load_edge<T: Sample>(out: &mut [T], src: &[T], strength: usize, lim_from: i32, lim_to: i32) {
    if strength > 0 {
        filter_edge(out, lim_from, lim_to, src, strength);
    } else {
        out.copy_from_slice(src);
    }
}

/// One interpolated sample between `taps[1]` and `taps[2]` at 1/32
/// position `shift`: 4-tap for luma, bilinear for chroma; clipped to
/// `depth`.
fn interpolate<T: Sample>(luma: bool, taps: [T; 4], shift: usize, depth: BitDepth) -> T {
    if luma {
        let sum: i32 = FOUR_TAP[shift]
            .iter()
            .zip(taps)
            .map(|(&f, t)| f * t.to_i32())
            .sum();
        clip_pixel((sum + (1 << (FOUR_TAP_BITS - 1))) >> FOUR_TAP_BITS, depth)
    } else {
        let full = 1 << TWO_TAP_BITS;
        let sum = (full - shift as i32) * taps[1].to_i32() + shift as i32 * taps[2].to_i32();
        clip_pixel((sum + (full >> 1)) >> TWO_TAP_BITS, depth)
    }
}

/// The 1/32 interpolation position of a projected position.
fn shift_of(position: i32) -> usize {
    ((position & (STEP - 1)) >> 1) as usize
}

/// Multiple reference lines: the rounded mean of the prediction from line
/// `mrl_idx` and the one from line 0, which follows it in the edge buffer.
/// Neither pass filters edges or bi-predicts (dav2d drops those flags).
fn multi_line<T: Sample>(
    zone: ZoneFn<T>,
    dst: &mut Block<'_, T>,
    edge: SampleRef<'_, T>,
    width: usize,
    height: usize,
    angle: i32,
    mrl: usize,
    limits: PictureLimits,
    depth: BitDepth,
) {
    let line0 = edge.shifted(((width + height) * 2 + mrl * 3 + 1) as isize);
    let mut tmp = [T::default(); TMP_LEN];
    let mut far = Block::new(&mut tmp, 0, TMP_STRIDE);
    let far_flags = angle | ((mrl as i32) << ANGLE_MRL_IDX_SHIFT) | ANGLE_IS_LUMA;
    zone(&mut far, edge, width, height, far_flags, limits, depth);
    zone(
        dst,
        line0,
        width,
        height,
        angle | ANGLE_IS_LUMA,
        limits,
        depth,
    );
    for y in 0..height {
        let far = &tmp[y * TMP_STRIDE..][..width];
        for (out, &f) in dst.row(y, width).iter_mut().zip(far) {
            *out = T::from_i32((f.to_i32() + out.to_i32() + 1) >> 1);
        }
    }
}

/// Intra bi-prediction: blends `dst` with the opposite-direction prediction
/// `tmp` by the position weights of `mode` (`ibp_blend`); `transposed`
/// swaps the weights' axes for z3.
fn ibp_blend<T: Sample>(
    dst: &mut Block<'_, T>,
    tmp: &[T],
    width: usize,
    height: usize,
    transposed: bool,
    mode: usize,
) {
    let weights = &IBP_WEIGHTS[mode];
    let x_shift = width >> (IBP_GRID_LOG2 + 1);
    let y_shift = height >> (IBP_GRID_LOG2 + 1);
    let full = 1 << IBP_BLEND_BITS;
    for y in 0..height {
        let wy = y >> y_shift;
        let other = &tmp[y * TMP_STRIDE..][..width];
        for (x, (out, &o)) in dst.row(y, width).iter_mut().zip(other).enumerate() {
            let wx = x >> x_shift;
            let weight = i32::from(if transposed {
                weights[wx][wy]
            } else {
                weights[wy][wx]
            });
            *out = T::from_i32(
                (o.to_i32() * (full - weight) + out.to_i32() * weight + (full >> 1))
                    >> IBP_BLEND_BITS,
            );
        }
    }
}

/// The angle argument's flags apart from the angle and bi-prediction, which
/// the bi-prediction pass passes on.
fn pass_flags(angle: i32) -> i32 {
    angle & !(ANGLE_MASK | ANGLE_IBP_FLAG)
}

/// Bi-prediction weight set of a z1 angle (dav2d's observed table: 84 -> 0,
/// 73/67/61 -> 1..3, 51/45/39 -> 4..6, wide angles 6).
pub(crate) fn ibp_mode_z1(angle: i32) -> usize {
    (10 - (angle >> 3)).min(6) as usize
}

/// Bi-prediction weight set of a z3 angle (186 -> 0, 197/203/209 -> 1..3,
/// 219/225/231 -> 4..6, wide angles 6).
pub(crate) fn ibp_mode_z3(angle: i32) -> usize {
    ((angle - 183) >> 3).min(6) as usize
}

/// Zone 1: projects each row onto the top edge.
pub(super) fn z1<T: Sample>(
    dst: &mut Block<'_, T>,
    edge: SampleRef<'_, T>,
    width: usize,
    height: usize,
    flags: i32,
    limits: PictureLimits,
    depth: BitDepth,
) {
    z1_prepared::<_, false>(dst, edge, width, height, flags, limits, depth, |_, _, _| {});
}

#[cfg(target_arch = "x86_64")]
pub(super) fn z1_word_x86(
    dst: &mut Block<'_, u16>,
    edge: SampleRef<'_, u16>,
    width: usize,
    height: usize,
    flags: i32,
    limits: PictureLimits,
    depth: BitDepth,
) {
    z1_prepared::<_, true>(
        dst,
        edge,
        width,
        height,
        flags,
        limits,
        depth,
        |dst, above, derivative| {
            z1_word_x86::predict(dst, above, derivative, (width, height), depth);
        },
    );
}

#[cfg(target_arch = "aarch64")]
pub(super) fn z1_word_neon(
    dst: &mut Block<'_, u16>,
    edge: SampleRef<'_, u16>,
    width: usize,
    height: usize,
    flags: i32,
    limits: PictureLimits,
    depth: BitDepth,
) {
    z1_prepared::<_, true>(
        dst,
        edge,
        width,
        height,
        flags,
        limits,
        depth,
        |dst, above, derivative| {
            z1_word_neon::predict(dst, above, derivative, (width, height), depth);
        },
    );
}

fn z1_prepared<T: Sample, const WORD: bool>(
    dst: &mut Block<'_, T>,
    edge: SampleRef<'_, T>,
    width: usize,
    height: usize,
    flags: i32,
    limits: PictureLimits,
    depth: BitDepth,
    rows: impl FnOnce(&mut Block<'_, T>, &[T], i32),
) {
    let angle = flags & ANGLE_MASK;
    let mrl = mrl_idx(flags);
    debug_assert!(angle < VERTICAL);
    debug_assert!(!WORD || (mrl == 0 && flags & ANGLE_IS_LUMA != 0 && flags & ANGLE_IBP_FLAG == 0));
    if flags & ANGLE_MULTI_MRL_FLAG != 0 {
        multi_line(z1, dst, edge, width, height, angle, mrl, limits, depth);
        return;
    }
    let luma = flags & ANGLE_IS_LUMA != 0;
    let dx = DERIVATIVE[angle as usize];
    let max_base_x = (width + height + 2 * mrl) as i32 - 1;

    let use_filter = flags & (ANGLE_USE_EDGE_FILTER_FLAG | ANGLE_HAS_TOP_FLAG)
        == ANGLE_USE_EDGE_FILTER_FLAG | ANGLE_HAS_TOP_FLAG
        && mrl == 0;
    let strength = if use_filter {
        filter_strength(
            width + height,
            VERTICAL - angle,
            flags & ANGLE_SMOOTH_TOP_EDGE_FLAG != 0,
        )
    } else {
        0
    };
    if WORD && strength == 0 {
        rows(dst, edge.slice(0, 1 + width + height), dx);
        return;
    }

    // filt: one sample of left padding, the corner, the line margin, the
    // top and top-right runs, two of right padding; `top` is the first top
    // sample.
    let mut filt = [T::default(); 2 + EDGE_RUN + 2];
    let top = 2 + mrl;
    let sz = 1 + mrl + width + height + 2 * mrl;
    let lim_to = sz as i32 + limits.max_width - width as i32;
    load_edge(&mut filt[1..=sz], edge.slice(0, sz), strength, 1, lim_to);
    filt[0] = filt[1];
    filt[sz + 1] = filt[sz];
    filt[sz + 2] = filt[sz];

    if WORD {
        rows(dst, &filt[top - 1..=top + max_base_x as usize], dx);
        return;
    }

    let last = filt[top + max_base_x as usize];
    for y in 0..height {
        let xpos = dx * (1 + mrl as i32 + y as i32);
        let base = xpos >> POSITION_BITS;
        let row = dst.row(y, width);
        if base > max_base_x {
            row.fill(last);
            continue;
        }
        let shift = shift_of(xpos);
        let reach = ((max_base_x - base + 1) as usize).min(width);
        for (x, out) in row[..reach].iter_mut().enumerate() {
            let at = top + base as usize + x;
            *out = interpolate(
                luma,
                [filt[at - 1], filt[at], filt[at + 1], filt[at + 2]],
                shift,
                depth,
            );
        }
        row[reach..].fill(last);
    }

    if flags & ANGLE_IBP_FLAG != 0 {
        let mut tmp = [T::default(); TMP_LEN];
        let opposite = (HORIZONTAL + angle) | pass_flags(flags);
        z3(
            &mut Block::new(&mut tmp, 0, TMP_STRIDE),
            edge,
            width,
            height,
            opposite,
            limits,
            depth,
        );
        ibp_blend(dst, &tmp, width, height, false, ibp_mode_z1(angle));
    }
}

/// Zone 2: projects each sample onto the top edge, or the left edge where
/// the projection passes the corner.
pub(super) fn z2<T: Sample>(
    dst: &mut Block<'_, T>,
    edge: SampleRef<'_, T>,
    width: usize,
    height: usize,
    flags: i32,
    limits: PictureLimits,
    depth: BitDepth,
) {
    z2_prepared::<_, false>(
        dst,
        edge,
        width,
        height,
        flags,
        limits,
        depth,
        |_, _, _, _| {},
    );
}

#[cfg(target_arch = "x86_64")]
pub(super) fn z2_word_x86(
    dst: &mut Block<'_, u16>,
    edge: SampleRef<'_, u16>,
    width: usize,
    height: usize,
    flags: i32,
    limits: PictureLimits,
    depth: BitDepth,
) {
    z2_prepared::<_, true>(
        dst,
        edge,
        width,
        height,
        flags,
        limits,
        depth,
        |dst, above, left, geometry| {
            z2_word_x86::predict(dst, above, left, geometry, (width, height), depth);
        },
    );
}

#[cfg(target_arch = "aarch64")]
pub(super) fn z2_word_neon(
    dst: &mut Block<'_, u16>,
    edge: SampleRef<'_, u16>,
    width: usize,
    height: usize,
    flags: i32,
    limits: PictureLimits,
    depth: BitDepth,
) {
    z2_prepared::<_, true>(
        dst,
        edge,
        width,
        height,
        flags,
        limits,
        depth,
        |dst, above, left, geometry| {
            z2_word_neon::predict(dst, above, left, geometry, (width, height), depth);
        },
    );
}

#[allow(
    clippy::too_many_lines,
    reason = "keep shared edge preparation and both projected runs in the measured predictor"
)]
fn z2_prepared<T: Sample, const TILES: bool>(
    dst: &mut Block<'_, T>,
    edge: SampleRef<'_, T>,
    width: usize,
    height: usize,
    flags: i32,
    limits: PictureLimits,
    depth: BitDepth,
    tiles: impl FnOnce(&mut Block<'_, T>, &[T], &[T], (T, i32, i32)),
) {
    let angle = flags & ANGLE_MASK;
    let mrl = mrl_idx(flags);
    debug_assert!(angle > VERTICAL && angle < HORIZONTAL);
    debug_assert!(!TILES || (mrl == 0 && flags & ANGLE_IS_LUMA != 0));
    if flags & ANGLE_MULTI_MRL_FLAG != 0 {
        multi_line(z2, dst, edge, width, height, angle, mrl, limits, depth);
        return;
    }
    let luma = flags & ANGLE_IS_LUMA != 0;
    let filter = flags & ANGLE_USE_EDGE_FILTER_FLAG != 0 && mrl == 0;
    let dy = DERIVATIVE[(angle - VERTICAL) as usize];
    let dx = DERIVATIVE[(HORIZONTAL - angle) as usize];
    let wh = width + height;

    let strength_t = if filter && flags & ANGLE_HAS_TOP_FLAG != 0 {
        filter_strength(
            wh,
            angle - VERTICAL,
            flags & ANGLE_SMOOTH_TOP_EDGE_FLAG != 0,
        )
    } else {
        0
    };
    let strength_l = if filter && flags & ANGLE_HAS_LEFT_FLAG != 0 {
        filter_strength(
            wh,
            HORIZONTAL - angle,
            flags & ANGLE_SMOOTH_LEFT_EDGE_FLAG != 0,
        )
    } else {
        0
    };

    if TILES && strength_t == 0 && strength_l == 0 {
        // With neither edge filtered, load_edge would copy these exact
        // samples. Only the vector padding and left reversal remain.
        tiles(
            dst,
            edge.slice(1, width),
            edge.slice(-(height as isize), height),
            (edge.slice(0, 1)[0], dx, dy),
        );
        return;
    }
    // filt: padding, the corner, the line margin, the top run, padding;
    // `filt[top + 1]` is the corner of line mrl_idx.
    let mut filt = [T::default(); 1 + 1 + 3 + 64 + 1];
    let top = mrl;
    let sz_t = 1 + width + mrl;
    let lim_to = sz_t as i32 + limits.max_width - width as i32;
    load_edge(
        &mut filt[1..=sz_t],
        edge.slice(0, sz_t),
        strength_t,
        1,
        lim_to,
    );
    filt[0] = filt[1];
    filt[sz_t + 1] = filt[sz_t];

    // filt2: padding, the left run bottom to top, the line margin and the
    // corner, padding; `filt2[left - (k + 2)]` is left sample k.
    let mut filt2 = [T::default(); 1 + 1 + 3 + 64 + 1];
    let left = height + 2;
    let sz_l = 1 + height + mrl;
    let lim_from = height as i32 - limits.max_height;
    let src = edge.slice(-((height + mrl) as isize), sz_l);
    load_edge(
        &mut filt2[1..=sz_l],
        src,
        strength_l,
        lim_from,
        sz_l as i32 - 1,
    );
    filt2[sz_l + 1] = filt2[sz_l];
    filt2[0] = filt2[1];

    if TILES {
        tiles(
            dst,
            &filt[2..2 + width],
            &filt2[1..=height],
            (filt[1], dx, dy),
        );
        return;
    }

    let margin = 1 + mrl as i32;
    for y in 0..height {
        let row = dst.row(y, width);
        let xpos = -(y as i32 + margin) * dx;
        let left_count = (((-STEP * margin - xpos).max(0) + STEP - 1) >> POSITION_BITS) as usize;
        let left_count = left_count.min(width);
        let (left_row, top_row) = row.split_at_mut(left_count);

        for (x, out) in left_row.iter_mut().enumerate() {
            let ypos = ((y as i32) << POSITION_BITS) - (x as i32 + margin) * dy;
            let base_y = ypos >> POSITION_BITS;
            debug_assert!(base_y >= -margin);
            let at = (left as i32 - base_y) as usize;
            *out = interpolate(
                luma,
                [filt2[at - 1], filt2[at - 2], filt2[at - 3], filt2[at - 4]],
                shift_of(ypos),
                depth,
            );
        }
        if top_row.is_empty() {
            continue;
        }
        // The corner splits the row just once. Every remaining sample
        // advances by one position and has this same fractional phase.
        let xpos = xpos + left_count as i32 * STEP;
        let first = (top as i32 + (xpos >> POSITION_BITS) + 1) as usize;
        let window = &filt[first..first + top_row.len() + 3];
        let shift = shift_of(xpos);
        if luma {
            let [a, b, c, d] = FOUR_TAP[shift];
            for (out, taps) in top_row.iter_mut().zip(window.windows(4)) {
                let sum = a * taps[0].to_i32()
                    + b * taps[1].to_i32()
                    + c * taps[2].to_i32()
                    + d * taps[3].to_i32();
                *out = clip_pixel((sum + (1 << (FOUR_TAP_BITS - 1))) >> FOUR_TAP_BITS, depth);
            }
        } else {
            let full = 1 << TWO_TAP_BITS;
            let b = shift as i32;
            let a = full - b;
            for (out, taps) in top_row
                .iter_mut()
                .zip(window[1..window.len() - 1].windows(2))
            {
                let sum = a * taps[0].to_i32() + b * taps[1].to_i32();
                *out = clip_pixel((sum + (full >> 1)) >> TWO_TAP_BITS, depth);
            }
        }
    }
}

/// Zone 3: projects each column onto the left edge.
pub(super) fn z3<T: Sample>(
    dst: &mut Block<'_, T>,
    edge: SampleRef<'_, T>,
    width: usize,
    height: usize,
    flags: i32,
    limits: PictureLimits,
    depth: BitDepth,
) {
    z3_prepared::<_, false>(dst, edge, width, height, flags, limits, depth, |_, _, _| {});
}

#[cfg(target_arch = "x86_64")]
pub(super) fn z3_word_x86(
    dst: &mut Block<'_, u16>,
    edge: SampleRef<'_, u16>,
    width: usize,
    height: usize,
    flags: i32,
    limits: PictureLimits,
    depth: BitDepth,
) {
    z3_prepared::<_, true>(
        dst,
        edge,
        width,
        height,
        flags,
        limits,
        depth,
        |dst, left, derivative| {
            z3_word_x86::predict(dst, left, derivative, (width, height), depth);
        },
    );
}

#[cfg(target_arch = "aarch64")]
pub(super) fn z3_word_neon(
    dst: &mut Block<'_, u16>,
    edge: SampleRef<'_, u16>,
    width: usize,
    height: usize,
    flags: i32,
    limits: PictureLimits,
    depth: BitDepth,
) {
    z3_prepared::<_, true>(
        dst,
        edge,
        width,
        height,
        flags,
        limits,
        depth,
        |dst, left, derivative| {
            z3_word_neon::predict(dst, left, derivative, (width, height), depth);
        },
    );
}

fn z3_prepared<T: Sample, const WORD: bool>(
    dst: &mut Block<'_, T>,
    edge: SampleRef<'_, T>,
    width: usize,
    height: usize,
    flags: i32,
    limits: PictureLimits,
    depth: BitDepth,
    columns: impl FnOnce(&mut Block<'_, T>, &[T], i32),
) {
    let angle = flags & ANGLE_MASK;
    let mrl = mrl_idx(flags);
    debug_assert!(angle > HORIZONTAL);
    debug_assert!(!WORD || (mrl == 0 && flags & ANGLE_IS_LUMA != 0 && flags & ANGLE_IBP_FLAG == 0));
    if flags & ANGLE_MULTI_MRL_FLAG != 0 {
        multi_line(z3, dst, edge, width, height, angle, mrl, limits, depth);
        return;
    }
    let luma = flags & ANGLE_IS_LUMA != 0;
    let dy = DERIVATIVE[(VERTICAL_DOWN - angle) as usize];
    let max_base_y = (width + height + 2 * mrl) as i32 - 1;

    let use_filter = flags & (ANGLE_USE_EDGE_FILTER_FLAG | ANGLE_HAS_LEFT_FLAG)
        == ANGLE_USE_EDGE_FILTER_FLAG | ANGLE_HAS_LEFT_FLAG
        && mrl == 0;
    let strength = if use_filter {
        filter_strength(
            width + height,
            angle - HORIZONTAL,
            flags & ANGLE_SMOOTH_LEFT_EDGE_FLAG != 0,
        )
    } else {
        0
    };
    let sz = 1 + mrl + width + height + 2 * mrl;
    let lim_from = height as i32 - limits.max_height;
    let src = edge.slice(1 - sz as isize, sz);
    if WORD && strength == 0 {
        columns(dst, src, dy);
        return;
    }
    // filt: two samples of padding, the bottom-left and left runs bottom to
    // top, the line margin and the corner, one of padding; `filt[left - k]`
    // is left sample k.
    let mut filt = [T::default(); 2 + EDGE_RUN + 2];
    let left = 1 + width + height + 2 * mrl;

    load_edge(&mut filt[2..2 + sz], src, strength, lim_from, sz as i32 - 1);
    if WORD {
        columns(dst, &filt[2..2 + sz], dy);
        return;
    }
    filt[0] = filt[2];
    filt[1] = filt[2];
    filt[sz + 2] = filt[sz + 1];

    let last = filt[left - max_base_y as usize];
    for x in 0..width {
        let ypos = dy * (1 + mrl as i32 + x as i32);
        let shift = shift_of(ypos);
        let first = ypos >> POSITION_BITS;
        for y in 0..height {
            let base = first + y as i32;
            let value = if base <= max_base_y {
                let at = (left as i32 - base) as usize;
                interpolate(
                    luma,
                    [filt[at + 1], filt[at], filt[at - 1], filt[at - 2]],
                    shift,
                    depth,
                )
            } else {
                last
            };
            dst.row(y, width)[x] = value;
        }
    }

    if flags & ANGLE_IBP_FLAG != 0 {
        let mut tmp = [T::default(); TMP_LEN];
        let opposite = (angle - HORIZONTAL) | pass_flags(flags);
        z1(
            &mut Block::new(&mut tmp, 0, TMP_STRIDE),
            edge,
            width,
            height,
            opposite,
            limits,
            depth,
        );
        ibp_blend(dst, &tmp, width, height, true, ibp_mode_z3(angle));
    }
}
