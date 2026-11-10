//! H.266 §8.4.5.2 prediction of one intra sub-partition (ISP: a coding
//! unit's luma coded as two or four rectangular transform blocks, each
//! predicted from the reconstruction of the one before). Differences from
//! the square path: rectangular planar/DC/PDPC (§8.4.5.2.11-12, §8.4.5.2.15),
//! unfiltered references (§8.4.5.2.8 filterFlag 0), the cubic filter for
//! every fractional direction (§8.4.5.2.13 filterFlag 0), and wide-angle
//! remapping by the coding unit's shape (§8.4.5.2.7 nCbW / nCbH: our ISP
//! coding units are square, so none).
//!
//! Scalar only: ISP blocks are a small share of the intra work. Equations
//! follow `VVdeC` `IntraPrediction` (BSD-3-Clause-Clear; `THIRD_PARTY.md`).
use super::angular::{ANGLES, CUBIC, INVERSE};

/// Largest sub-partition side (`MaxTbSizeY` 32).
const MAX_SIDE: usize = 32;
/// Reference samples kept per edge: the longest reference (twice a side)
/// plus the negative extension and interpolation taps, padded by repetition.
const EDGE: usize = 4 * MAX_SIDE + 4;
/// Index of the corner sample in the main reference.
const ORIGIN: usize = MAX_SIDE + 1;

/// Predict the `width` x `height` luma sub-partition in direction
/// `direction` (0-66) into `out` (raster order). `top[i]` is the sample at
/// (x + i, y − 1), `left[i]` at (x − 1, y + i), already substituted:
/// `refW` and `refH` samples (§8.4.5.2: nCbW + nTbW and nCbH + nTbH for
/// ISP), at least `width + height` and at most twice the largest side; the
/// prediction reads past them as their last sample repeated. `corner` is
/// (x − 1, y − 1).
/// # Panics
/// If a side is not a power of two in 4..=32, the direction is above 66, or
/// a buffer is short.
pub fn vvc_isp_predict(
    (width, height): (usize, usize),
    direction: u8,
    top: &[i32],
    left: &[i32],
    corner: i32,
    out: &mut [u8],
) {
    let supported = |side: usize| side.is_power_of_two() && (4..=MAX_SIDE).contains(&side);
    assert!(supported(width) && supported(height) && direction <= 66);
    let length = |edge: &[i32]| (width + height..=2 * MAX_SIDE).contains(&edge.len());
    assert!(length(top) && length(left));
    assert!(out.len() >= width * height);
    match direction {
        0 | 1 => smooth((width, height), direction == 0, top, left, out),
        18 | 50 => axis((width, height), direction == 50, top, left, corner, out),
        _ => angular((width, height), direction, top, left, corner, out),
    }
}

/// Planar (`planar`) or DC, then PDPC (§8.4.5.2.15, nScale from both sides).
// Keep the existing ISP call inlined when the general decoder also uses
// these equations; sharing must not change the own-stream prediction path.
#[allow(clippy::inline_always)]
#[inline(always)]
pub(super) fn smooth(
    (width, height): (usize, usize),
    planar: bool,
    top: &[i32],
    left: &[i32],
    out: &mut [u8],
) {
    let (log2_w, log2_h) = (width.ilog2(), height.ilog2());
    // §8.4.5.2.12: a rectangle averages its longer side only.
    let dc = match width.cmp(&height) {
        std::cmp::Ordering::Equal => {
            (top[..width].iter().chain(&left[..height]).sum::<i32>() + width as i32) >> (log2_w + 1)
        }
        std::cmp::Ordering::Greater => {
            (top[..width].iter().sum::<i32>() + (width as i32 >> 1)) >> log2_w
        }
        std::cmp::Ordering::Less => {
            (left[..height].iter().sum::<i32>() + (height as i32 >> 1)) >> log2_h
        }
    };
    let scale = (log2_w + log2_h - 2) >> 2;
    let (top_right, bottom_left) = (top[width], left[height]);
    for y in 0..height {
        let wt = 32 >> ((2 * y) >> scale).min(31);
        for x in 0..width {
            let wl = 32 >> ((2 * x) >> scale).min(31);
            let value = if planar {
                let vertical =
                    ((height - 1 - y) as i32 * top[x] + (y + 1) as i32 * bottom_left) << log2_w;
                let horizontal =
                    ((width - 1 - x) as i32 * left[y] + (x + 1) as i32 * top_right) << log2_h;
                (vertical + horizontal + (width * height) as i32) >> (log2_w + log2_h + 1)
            } else {
                dc
            };
            out[y * width + x] =
                (value + ((wl * (left[y] - value) + wt * (top[x] - value) + 32) >> 6)) as u8;
        }
    }
}

/// Pure vertical (`vertical`) or horizontal with PDPC towards the side edge.
fn axis(
    (width, height): (usize, usize),
    vertical: bool,
    top: &[i32],
    left: &[i32],
    corner: i32,
    out: &mut [u8],
) {
    let scale = (width.ilog2() + height.ilog2() - 2) >> 2;
    for y in 0..height {
        for x in 0..width {
            let value = if vertical {
                let wl = 32 >> ((2 * x) >> scale).min(31);
                top[x] + ((wl * (left[y] - corner) + 32) >> 6)
            } else {
                let wt = 32 >> ((2 * y) >> scale).min(31);
                left[y] + ((wt * (top[x] - corner) + 32) >> 6)
            };
            out[y * width + x] = value.clamp(0, 255) as u8;
        }
    }
}

/// Angular directions other than the axes, computed along the main
/// reference (top for vertical directions, left for horizontal ones, whose
/// block is produced transposed and stored back) as §8.4.5.2.13.
fn angular(
    (width, height): (usize, usize),
    direction: u8,
    top: &[i32],
    left: &[i32],
    corner: i32,
    out: &mut [u8],
) {
    let vertical = direction >= 34;
    let mode = if vertical {
        i32::from(direction) - 50
    } else {
        18 - i32::from(direction)
    };
    let magnitude = mode.unsigned_abs() as usize;
    let (angle, inverse) = (ANGLES[magnitude] * mode.signum(), INVERSE[magnitude]);
    // Along the main reference: `across` samples per row, `rows` rows.
    let (across, rows, main_edge, side_edge) = if vertical {
        (width, height, top, left)
    } else {
        (height, width, left, top)
    };
    let mut main = [main_edge[main_edge.len() - 1]; EDGE];
    main[ORIGIN] = corner;
    main[ORIGIN + 1..ORIGIN + 1 + main_edge.len()].copy_from_slice(main_edge);
    let mut side = [side_edge[side_edge.len() - 1]; EDGE];
    side[0] = corner;
    side[1..=side_edge.len()].copy_from_slice(side_edge);
    if angle < 0 {
        // §8.4.5.2.13: the main reference extends backwards through the
        // side reference along the inverse angle.
        for distance in 1..=rows {
            let index = ((distance as i32 * inverse + 256) >> 9).min(rows as i32) as usize;
            main[ORIGIN - distance] = side[index];
        }
    }
    // PDPC (§8.4.5.2.15) for positive angles whose weights reach the block.
    let pdpc_scale = (angle > 0)
        .then(|| (rows.ilog2() as i32 - ((3 * inverse - 2).ilog2() as i32 - 8)).min(2))
        .filter(|&scale| scale >= 0)
        .map(|scale| scale as u32);
    for y in 0..rows {
        let position = (y as i32 + 1) * angle;
        let start = (ORIGIN as i32 + (position >> 5)) as usize;
        let phase = (position & 31) as usize;
        for x in 0..across {
            let at = start + x;
            let mut value = if angle % 32 == 0 {
                main[at + 1]
            } else {
                let taps = CUBIC[phase];
                let sum: i32 = (0..4).map(|tap| taps[tap] * main[at + tap]).sum();
                ((sum + 32) >> 6).clamp(0, 255)
            };
            if let Some(scale) = pdpc_scale
                && x < (3 << scale).min(across)
            {
                let weight = 32 >> ((2 * x) >> scale);
                let reach = ((256 + (x as i32 + 1) * inverse) >> 9) as usize;
                value += (weight * (side[y + reach + 1] - value) + 32) >> 6;
            }
            let index = if vertical {
                y * width + x
            } else {
                x * width + y
            };
            out[index] = value as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A square sub-partition predicts as the square kernel does with
    /// unfiltered references, except the size-dependent Gaussian choice:
    /// at 4x4 every non-diagonal direction uses the cubic filter on both.
    #[test]
    fn a_square_block_matches_the_square_kernel() {
        let top: Vec<i32> = (0..64).map(|i| i * 37 % 251).collect();
        let left: Vec<i32> = (0..64).map(|i| i * 53 % 239).collect();
        let corner = 77;
        for direction in 0..=66u8 {
            let mut square = [0u8; 16];
            let mut isp = [0u8; 16];
            let mode = match direction {
                0 => crate::VvcIntraMode::Planar,
                1 => crate::VvcIntraMode::Dc,
                18 => crate::VvcIntraMode::Horizontal,
                50 => crate::VvcIntraMode::Vertical,
                _ => crate::VvcIntraMode::Angular {
                    direction,
                    luma: true,
                },
            };
            super::super::scalar(4, mode, &top, &left, corner, false, &mut square);
            vvc_isp_predict((4, 4), direction, &top[..8], &left[..8], corner, &mut isp);
            assert_eq!(square, isp, "direction {direction}");
        }
    }

    #[test]
    fn rectangles_average_their_longer_side() {
        let top = [100; 40];
        let left = [20; 40];
        let mut out = [0u8; 32 * 8];
        vvc_isp_predict((32, 8), 1, &top, &left, 100, &mut out);
        // Far from the edges PDPC no longer pulls towards the left samples.
        assert_eq!(out[7 * 32 + 31], 100);
        vvc_isp_predict((8, 32), 1, &top, &left, 100, &mut out);
        assert_eq!(out[31 * 8 + 7], 20);
    }
}
