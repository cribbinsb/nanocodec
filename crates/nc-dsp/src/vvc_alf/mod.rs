//! H.266 §8.8.5 adaptive loop filter (ALF) kernels for 8-bit luma: the 7x7
//! diamond filter of one row (§8.8.5.2), the subsampled Laplacians that
//! classify 4x4 blocks (§8.8.5.3), and the Gram matrix of the encoder's
//! filter statistics.
//!
//! Control stays in the codec (`nc-vvc` `alf`): it pads the picture, picks
//! the rows a filter or Laplacian reads (virtual boundaries), classifies
//! blocks from the Laplacian sums and chooses coefficients. These kernels
//! see only rows of samples, so the encoder's reconstruction and our
//! decoder share them.
//!
//! Clipping (§8.8.5.2 `Clip3(−c, c, ·)` of each neighbour difference) is
//! the identity for clipping index 0, the only one a fixed filter set
//! uses (`c = 2^BitDepth`, and 8-bit differences are below it), so the
//! filter kernel takes the unclipped symmetric sums. Signalled filters
//! with other clipping indices need a clipped variant.
//!
//! Arithmetic follows `VVenC` `AdaptiveLoopFilter` (BSD-3-Clause-Clear;
//! `THIRD_PARTY.md`).
//!
//! # Kernel contract
//!
//! Kernels are `unsafe fn`s called only from [`crate::Dsp`], which checks
//! the CPU and the slice lengths documented on each type below. Loads and
//! stores index their slices, so a broken contract panics rather than reads
//! out of bounds.

#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
mod avx2;
#[cfg(target_arch = "aarch64")]
#[allow(unsafe_code)]
mod neon;
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[allow(unsafe_code)]
mod simd128;

use crate::Isa;

/// Coefficients of the 7x7 luma diamond besides the centre; each weights
/// a symmetric pair of samples.
pub const VVC_ALF_TAPS: usize = 12;

/// `(dx, dy)` of the first sample of each tap's pair; the second is at
/// `(−dx, −dy)`. Coefficient `k` of a filter weights tap `k`.
pub const VVC_ALF_TAP_OFFSETS: [(isize, isize); VVC_ALF_TAPS] = [
    (0, 3),
    (1, 2),
    (0, 2),
    (-1, 2),
    (2, 1),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-2, 1),
    (3, 0),
    (2, 0),
    (1, 0),
];

/// Columns the filter reads on each side of an output sample (and rows
/// above and below it).
pub const VVC_ALF_REACH: usize = 3;

/// Filter and classification block side: one coefficient set and one
/// class per 4x4 block.
pub const VVC_ALF_BLOCK: usize = 4;

/// Statistics samples of one [`TapSumsFn`] call: every
/// [`VVC_ALF_SAMPLE_STEP`]th column of a 64-sample CTB row.
pub const VVC_ALF_SAMPLES: usize = 16;

/// Columns between the encoder's statistics samples on a row.
pub const VVC_ALF_SAMPLE_STEP: usize = 4;

/// Lanes of a statistics sample: the twelve tap sums, the reconstruction
/// error (lane [`VVC_ALF_TAPS`]), then zeros (one 256-bit vector).
pub const VVC_ALF_SAMPLE_LANES: usize = 16;

/// Values of a statistics sample that the Gram matrix covers: the tap
/// sums and the error.
pub const VVC_ALF_GRAM_COLUMNS: usize = VVC_ALF_TAPS + 1;

/// Gram kernels take samples in pairs; callers pad with a zero sample,
/// which adds nothing to the sums.
pub const VVC_ALF_GRAM_ALIGN: usize = 2;

/// Most samples one Gram call may take: with every value within
/// [`VVC_ALF_GRAM_MAX_MAGNITUDE`], every entry (at most 2^12 products of
/// at most 2^18) fits 32 bits.
pub const VVC_ALF_GRAM_MAX_SAMPLES: usize = 4096;

/// Largest magnitude of a statistics value: an 8-bit tap sum
/// (`a + b − 2c`, at most 510) or error (at most 255).
pub const VVC_ALF_GRAM_MAX_MAGNITUDE: i16 = 512;

/// One row of the luma filter: `rows` are the seven rows the taps read
/// (`dy` −3..=3, already mirrored at any virtual boundary), each starting
/// [`VVC_ALF_REACH`] columns left of `out[0]` and at least
/// `out.len() + 2 * VVC_ALF_REACH` long; `coefficients[i]` filters
/// `out[4i..4i + 4]`; the sum is rounded by `shift` (1..=16).
pub(crate) type FilterRowFn =
    unsafe fn(rows: &[&[u8]; 7], coefficients: &[[i16; VVC_ALF_TAPS]], shift: u32, out: &mut [u8]);

/// Laplacian sums of one classification grid row (see [`laplacians`]):
/// `rows` are the rows above, at, below and two below the grid row, each
/// starting 3 columns left of column 0 (group 0 covers columns −2..=1) and
/// at least `4 * out.len() + 2` long.
pub(crate) type LaplacianFn = unsafe fn(rows: &[&[u8]; 4], out: &mut [[u16; 4]]);

/// Classes of a row of 4x4 blocks from the Laplacian group sums summed over
/// the block row's grid rows (see [`classify`]): `out[b] = [class index,
/// transpose index]` of block `b` from groups `b` and `b + 1`
/// (`groups.len() == out.len() + 1`); `boundary`: three grid rows next to
/// a virtual boundary.
pub(crate) type ClassifyFn = unsafe fn(groups: &[[u16; 4]], boundary: bool, out: &mut [[u8; 2]]);

/// The filter's tap sums `a + b − 2c` (unweighted, in tap order) at
/// columns `VVC_ALF_SAMPLE_STEP · i`, `i < count ≤ VVC_ALF_SAMPLES`, into
/// lanes `0..VVC_ALF_TAPS` of `out[i]`, the other lanes zero: `rows` as
/// for [`FilterRowFn`], each at least
/// `VVC_ALF_SAMPLE_STEP * count + 2 * VVC_ALF_REACH` long.
pub(crate) type TapSumsFn = unsafe fn(
    rows: &[&[u8]; 7],
    count: usize,
    out: &mut [[i16; VVC_ALF_SAMPLE_LANES]; VVC_ALF_SAMPLES],
);

/// Gram matrix `out[i][j] = Σ_n samples[n][i] · samples[n][j]` over the
/// first [`VVC_ALF_GRAM_COLUMNS`] lanes of the samples (a multiple of
/// [`VVC_ALF_GRAM_ALIGN`], at most [`VVC_ALF_GRAM_MAX_SAMPLES`], values
/// within [`VVC_ALF_GRAM_MAX_MAGNITUDE`]).
pub(crate) type GramFn = unsafe fn(
    samples: &[[i16; VVC_ALF_SAMPLE_LANES]],
    out: &mut [[i32; VVC_ALF_GRAM_COLUMNS]; VVC_ALF_GRAM_COLUMNS],
);

/// Length of the encoder decision's dot products: the 78 distinct tap
/// products and 12 tap-error products of a class's Gram matrix, padded
/// with zeros to whole vectors.
pub const VVC_ALF_DOT_LANES: usize = 96;

/// `Σ a[k] · b[k]` in 64 bits (wrapping, which no ALF decision reaches).
pub(crate) type DotFn =
    unsafe fn(a: &[i32; VVC_ALF_DOT_LANES], b: &[i32; VVC_ALF_DOT_LANES]) -> i64;

/// The ALF kernels of one ISA.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Kernels {
    pub filter_row: FilterRowFn,
    pub laplacians: LaplacianFn,
    pub classify: ClassifyFn,
    pub tap_sums: TapSumsFn,
    pub gram: GramFn,
    pub dot: DotFn,
}

pub(crate) fn kernels(isa: Isa) -> Kernels {
    match isa {
        Isa::Scalar => Kernels {
            filter_row,
            laplacians,
            classify,
            tap_sums,
            gram,
            dot,
        },
        #[cfg(target_arch = "x86_64")]
        Isa::Avx2 => Kernels {
            filter_row: avx2::filter_row,
            laplacians: avx2::laplacians,
            classify: avx2::classify,
            tap_sums: avx2::tap_sums,
            gram: avx2::gram,
            dot: avx2::dot,
        },
        #[cfg(target_arch = "aarch64")]
        Isa::Neon => Kernels {
            filter_row: neon::filter_row,
            laplacians: neon::laplacians,
            classify: neon::classify,
            tap_sums: neon::tap_sums,
            gram: neon::gram,
            dot: neon::dot,
        },
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Simd128 => Kernels {
            filter_row: simd128::filter_row,
            laplacians: simd128::laplacians,
            classify: simd128::classify,
            tap_sums: simd128::tap_sums,
            gram: simd128::gram,
            dot: simd128::dot,
        },
        #[allow(unreachable_patterns)]
        _ => unreachable!("unsupported ISA"),
    }
}

/// Scalar [`FilterRowFn`]: `centre + round(Σ c_k (a_k + b_k − 2·centre))`,
/// clamped to 8 bits (§8.8.5.2, equation 1427 with clipping index 0).
fn filter_row(rows: &[&[u8]; 7], coefficients: &[[i16; VVC_ALF_TAPS]], shift: u32, out: &mut [u8]) {
    let sample = |dy: isize, x: usize, dx: isize| {
        i32::from(rows[(3 + dy) as usize][(x as isize + VVC_ALF_REACH as isize + dx) as usize])
    };
    for (x, out) in out.iter_mut().enumerate() {
        let centre = sample(0, x, 0);
        let sum: i32 = VVC_ALF_TAP_OFFSETS
            .iter()
            .zip(&coefficients[x / VVC_ALF_BLOCK])
            .map(|(&(dx, dy), &c)| {
                i32::from(c) * (sample(dy, x, dx) + sample(-dy, x, -dx) - 2 * centre)
            })
            .sum();
        *out = (centre + ((sum + (1 << (shift - 1))) >> shift)).clamp(0, 255) as u8;
    }
}

/// Scalar [`LaplacianFn`]. §8.8.5.3 evaluates the vertical, horizontal and
/// two diagonal Laplacians `|2c − a − b|` at the 2x2-subsampled positions
/// (x, y) and (x + 1, y + 1) of each grid point, with x and y even. Along
/// grid row y this is a checkerboard: even columns centred on row y, odd
/// columns on row y + 1. Group `q` sums the columns `4q − 2 .. 4q + 1` (two
/// grid points) into `[vertical, horizontal, diagonal 0, diagonal 1]`; a
/// 4x4 block at column 4b reads groups b and b + 1.
fn laplacians(rows: &[&[u8]; 4], out: &mut [[u16; 4]]) {
    for (q, out) in out.iter_mut().enumerate() {
        let mut sums = [0; 4];
        for k in 0..4 {
            // Column 4q − 2 + k, at index 4q + 1 + k of rows starting at −3.
            let i = 4 * q + 1 + k;
            let [up, centre, down] = if k % 2 == 0 {
                [rows[0], rows[1], rows[2]]
            } else {
                [rows[1], rows[2], rows[3]]
            };
            let laplacian = |a: u8, b: u8| {
                (2 * i32::from(centre[i]) - i32::from(a) - i32::from(b)).unsigned_abs()
            };
            let terms = [
                laplacian(up[i], down[i]),
                laplacian(centre[i - 1], centre[i + 1]),
                laplacian(up[i - 1], down[i + 1]),
                laplacian(down[i - 1], up[i + 1]),
            ];
            for (sum, term) in sums.iter_mut().zip(terms) {
                *sum += term as u16;
            }
        }
        *out = sums;
    }
}

/// Activity quantisation (§8.8.5.3: `ac`, 8-bit `BitDepth + 4` shift),
/// scaled by 64, or 96 for the three Laplacian rows next to a virtual
/// boundary.
const ACTIVITY_SHIFT: u32 = 12;
const ACTIVITY_SCALE: u32 = 64;
const BOUNDARY_ACTIVITY_SCALE: u32 = 96;
const MAX_ACTIVITY: u32 = 15;
const ACTIVITY_CLASS: [u8; 16] = [0, 1, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3, 4];
/// The transpose index of a block by its main and secondary directions.
const TRANSPOSE: [u8; 8] = [0, 1, 0, 2, 2, 3, 1, 3];
/// Directional classes add this many activity classes per step.
const ACTIVITY_CLASSES: u8 = 5;

/// One block's `[class index, transpose index]` (§8.8.5.3) from its
/// Laplacian sums `[vertical, horizontal, diagonal 0, diagonal 1]`.
fn class(sums: [u32; 4], boundary: bool) -> [u8; 2] {
    let [vertical, horizontal, diagonal0, diagonal1] = sums;
    let scale = if boundary {
        BOUNDARY_ACTIVITY_SCALE
    } else {
        ACTIVITY_SCALE
    };
    let activity = (((vertical + horizontal) * scale) >> ACTIVITY_SHIFT).min(MAX_ACTIVITY);
    let mut index = ACTIVITY_CLASS[activity as usize];
    let (hv1, hv0, hv_direction) = if vertical > horizontal {
        (vertical, horizontal, 1)
    } else {
        (horizontal, vertical, 3)
    };
    let (d1, d0, d_direction) = if diagonal0 > diagonal1 {
        (diagonal0, diagonal1, 0)
    } else {
        (diagonal1, diagonal0, 2)
    };
    let diagonal_wins = d1 * hv0 > hv1 * d0;
    let (strong, weak, main, secondary) = if diagonal_wins {
        (d1, d0, d_direction, hv_direction)
    } else {
        (hv1, hv0, hv_direction, d_direction)
    };
    let strength = if strong * 2 > 9 * weak {
        2
    } else {
        u8::from(strong > 2 * weak)
    };
    if strength > 0 {
        index += (((main & 1) << 1) + strength) * ACTIVITY_CLASSES;
    }
    [index, TRANSPOSE[usize::from(main * 2 + (secondary >> 1))]]
}

/// Largest Laplacian group sum over a block row's grid rows: four grid
/// rows of a group's four Laplacians (two points, two subsampled positions
/// each, each at most 510). Block sums (two groups) stay below 2^15, so
/// every product in [`class`] fits 32 bits.
pub const VVC_ALF_MAX_GROUP_SUM: u16 = 4 * 4 * 510;

/// Scalar [`ClassifyFn`].
fn classify(groups: &[[u16; 4]], boundary: bool, out: &mut [[u8; 2]]) {
    for (out, pair) in out.iter_mut().zip(groups.windows(2)) {
        *out = class(
            std::array::from_fn(|d| u32::from(pair[0][d]) + u32::from(pair[1][d])),
            boundary,
        );
    }
}

/// The [`ClassifyFn`] arguments from block `start` on.
#[cfg_attr(
    not(any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        all(target_arch = "wasm32", target_feature = "simd128")
    )),
    allow(dead_code)
)]
fn classify_from(groups: &[[u16; 4]], boundary: bool, out: &mut [[u8; 2]], start: usize) {
    if start < out.len() {
        classify(&groups[start..], boundary, &mut out[start..]);
    }
}

/// Scalar [`TapSumsFn`].
fn tap_sums(
    rows: &[&[u8]; 7],
    count: usize,
    out: &mut [[i16; VVC_ALF_SAMPLE_LANES]; VVC_ALF_SAMPLES],
) {
    for (i, out) in out[..count].iter_mut().enumerate() {
        let x = VVC_ALF_SAMPLE_STEP * i + VVC_ALF_REACH;
        let sample =
            |dy: isize, dx: isize| i16::from(rows[(3 + dy) as usize][(x as isize + dx) as usize]);
        let centre = sample(0, 0);
        *out = [0; VVC_ALF_SAMPLE_LANES];
        for (out, &(dx, dy)) in out.iter_mut().zip(&VVC_ALF_TAP_OFFSETS) {
            *out = sample(dy, dx) + sample(-dy, -dx) - 2 * centre;
        }
    }
}

/// Scalar [`DotFn`].
fn dot(a: &[i32; VVC_ALF_DOT_LANES], b: &[i32; VVC_ALF_DOT_LANES]) -> i64 {
    a.iter().zip(b).fold(0i64, |sum, (&a, &b)| {
        sum.wrapping_add(i64::from(a) * i64::from(b))
    })
}

/// Scalar [`GramFn`].
fn gram(
    samples: &[[i16; VVC_ALF_SAMPLE_LANES]],
    out: &mut [[i32; VVC_ALF_GRAM_COLUMNS]; VVC_ALF_GRAM_COLUMNS],
) {
    for i in 0..VVC_ALF_GRAM_COLUMNS {
        for j in i..VVC_ALF_GRAM_COLUMNS {
            let sum = samples
                .iter()
                .map(|v| i32::from(v[i]) * i32::from(v[j]))
                .sum();
            out[i][j] = sum;
            out[j][i] = sum;
        }
    }
}

/// The [`FilterRowFn`] arguments from `start` on (a multiple of
/// [`VVC_ALF_BLOCK`]): what a SIMD kernel hands the scalar code for the
/// samples after its last whole vector.
#[cfg_attr(
    not(any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        all(target_arch = "wasm32", target_feature = "simd128")
    )),
    allow(dead_code)
)]
fn filter_row_from(
    rows: &[&[u8]; 7],
    coefficients: &[[i16; VVC_ALF_TAPS]],
    shift: u32,
    out: &mut [u8],
    start: usize,
) {
    if start < out.len() {
        filter_row(
            &rows.map(|row| &row[start..]),
            &coefficients[start / VVC_ALF_BLOCK..],
            shift,
            &mut out[start..],
        );
    }
}

/// The [`LaplacianFn`] arguments from group `start` on.
#[cfg_attr(
    not(any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        all(target_arch = "wasm32", target_feature = "simd128")
    )),
    allow(dead_code)
)]
fn laplacians_from(rows: &[&[u8]; 4], out: &mut [[u16; 4]], start: usize) {
    if start < out.len() {
        laplacians(&rows.map(|row| &row[4 * start..]), &mut out[start..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Dsp;

    fn noise(seed: u32, len: usize) -> Vec<u8> {
        let mut state = seed;
        (0..len)
            .map(|_| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
                (state >> 16) as u8
            })
            .collect()
    }

    #[test]
    fn filter_of_a_flat_area_is_the_identity() {
        let row = vec![77u8; 70];
        let rows = [row.as_slice(); 7];
        let coefficients = vec![[5i16; VVC_ALF_TAPS]; 16];
        let mut out = vec![0; 64];
        filter_row(&rows, &coefficients, 7, &mut out);
        assert!(out.iter().all(|&v| v == 77));
    }

    #[test]
    fn laplacians_of_an_impulse() {
        // One bright sample at column 0 of the centre row (index 3).
        let flat = vec![0u8; 16];
        let mut centre = flat.clone();
        centre[3] = 10;
        let rows = [
            flat.as_slice(),
            centre.as_slice(),
            flat.as_slice(),
            flat.as_slice(),
        ];
        let mut out = [[0; 4]; 2];
        laplacians(&rows, &mut out);
        // Column 0 is even (centred on the row): every Laplacian sees 2·10
        // there; its odd neighbours (centred one row down) see the impulse
        // only diagonally, and group 0 holds columns −2..1.
        assert_eq!(out[0], [20, 20, 30, 30]);
        assert_eq!(out[1], [0, 0, 0, 0]);
    }

    #[test]
    fn every_isa_matches_the_scalar_kernels() {
        let scalar = Dsp::with_isa(Isa::Scalar).expect("scalar");
        let best = Dsp::new();
        for width in [4, 8, 12, 16, 20, 28, 64, 68] {
            let data: Vec<Vec<u8>> = (0..7).map(|r| noise(r + width as u32, width + 6)).collect();
            let rows: [&[u8]; 7] = std::array::from_fn(|r| data[r].as_slice());
            let coefficients: Vec<[i16; VVC_ALF_TAPS]> = (0..width.div_ceil(4))
                .map(|b| std::array::from_fn(|k| (b * 7 + k * 13) as i16 % 41 - 20))
                .collect();
            for shift in [7, 10] {
                let run = |dsp: &Dsp| {
                    let mut out = vec![0; width];
                    dsp.vvc_alf_filter_row(&rows, &coefficients, shift, &mut out);
                    out
                };
                assert_eq!(
                    run(&best),
                    run(&scalar),
                    "filter width {width} shift {shift}"
                );
            }
            let count = (width / VVC_ALF_SAMPLE_STEP).min(VVC_ALF_SAMPLES);
            let run = |dsp: &Dsp| {
                let mut out = [[0; VVC_ALF_SAMPLE_LANES]; VVC_ALF_SAMPLES];
                dsp.vvc_alf_tap_sums(&rows, count, &mut out);
                out
            };
            assert_eq!(run(&best), run(&scalar), "tap sums width {width}");
            // Rows of width + 6 samples hold width / 4 + 1 groups.
            let groups = width / 4 + 1;
            let lrows: [&[u8]; 4] = std::array::from_fn(|r| data[r].as_slice());
            let run = |dsp: &Dsp| {
                let mut out = vec![[0; 4]; groups];
                dsp.vvc_alf_laplacians(&lrows, &mut out);
                out
            };
            assert_eq!(run(&best), run(&scalar), "laplacians width {width}");
            let groups: Vec<[u16; 4]> = data[0]
                .chunks(4)
                .map(|c| std::array::from_fn(|d| u16::from(c[d % c.len()]) * 16))
                .collect();
            for boundary in [false, true] {
                let run = |dsp: &Dsp| {
                    let mut out = vec![[0; 2]; groups.len() - 1];
                    dsp.vvc_alf_classify(&groups, boundary, &mut out);
                    out
                };
                assert_eq!(run(&best), run(&scalar), "classify width {width}");
            }
        }
        let values = noise(9, VVC_ALF_SAMPLE_LANES * 64);
        for len in [0, 2, 4, 32, 64] {
            let samples: Vec<[i16; VVC_ALF_SAMPLE_LANES]> = (0..len)
                .map(|n| {
                    std::array::from_fn(|c| {
                        (i16::from(values[n * VVC_ALF_SAMPLE_LANES + c]) - 128) * 4
                    })
                })
                .collect();
            let run = |dsp: &Dsp| {
                let mut out = [[0; VVC_ALF_GRAM_COLUMNS]; VVC_ALF_GRAM_COLUMNS];
                dsp.vvc_alf_gram(&samples, &mut out);
                out
            };
            assert_eq!(run(&best), run(&scalar), "gram length {len}");
        }
        let a: [i32; VVC_ALF_DOT_LANES] = std::array::from_fn(|k| (k as i32 * 7919 % 4051) - 2025);
        let b: [i32; VVC_ALF_DOT_LANES] =
            std::array::from_fn(|k| (k as i32 * 104_729 % 1_000_003) * 1000 - 500_000_000);
        assert_eq!(best.vvc_alf_dot(&a, &b), scalar.vvc_alf_dot(&a, &b));
    }
}
