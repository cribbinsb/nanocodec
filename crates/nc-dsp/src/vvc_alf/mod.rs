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

/// Columns of a statistics sample: the twelve tap sums, then the
/// reconstruction error.
pub const VVC_ALF_GRAM_COLUMNS: usize = VVC_ALF_TAPS + 1;

/// Statistics columns are processed in whole groups of this many samples;
/// callers pad them with zeros, which add nothing to the sums.
pub const VVC_ALF_GRAM_ALIGN: usize = 16;

/// Most samples one Gram call may take: with every value within
/// [`VVC_ALF_GRAM_MAX_MAGNITUDE`], every entry (at most 2^12 products of
/// at most 2^18) fits the kernels' 32-bit sums.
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

/// The filter's tap sums `a + b − 2c` (unweighted, in tap order) at
/// columns `VVC_ALF_SAMPLE_STEP · i`, `i < count ≤ VVC_ALF_SAMPLES`, into
/// `out[tap][i]`: `rows` as for [`FilterRowFn`], each at least
/// `VVC_ALF_SAMPLE_STEP * count + 2 * VVC_ALF_REACH` long.
pub(crate) type TapSumsFn =
    unsafe fn(rows: &[&[u8]; 7], count: usize, out: &mut [[i16; VVC_ALF_SAMPLES]; VVC_ALF_TAPS]);

/// Gram matrix of [`VVC_ALF_GRAM_COLUMNS`] equally long columns (a
/// multiple of [`VVC_ALF_GRAM_ALIGN`], at most
/// [`VVC_ALF_GRAM_MAX_SAMPLES`], values within
/// [`VVC_ALF_GRAM_MAX_MAGNITUDE`]).
pub(crate) type GramFn = unsafe fn(
    columns: &[&[i16]; VVC_ALF_GRAM_COLUMNS],
    out: &mut [[i64; VVC_ALF_GRAM_COLUMNS]; VVC_ALF_GRAM_COLUMNS],
);

/// The ALF kernels of one ISA.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Kernels {
    pub filter_row: FilterRowFn,
    pub laplacians: LaplacianFn,
    pub tap_sums: TapSumsFn,
    pub gram: GramFn,
}

pub(crate) fn kernels(isa: Isa) -> Kernels {
    match isa {
        Isa::Scalar => Kernels {
            filter_row,
            laplacians,
            tap_sums,
            gram,
        },
        #[cfg(target_arch = "x86_64")]
        Isa::Avx2 => Kernels {
            filter_row: avx2::filter_row,
            laplacians: avx2::laplacians,
            tap_sums: avx2::tap_sums,
            gram: avx2::gram,
        },
        #[cfg(target_arch = "aarch64")]
        Isa::Neon => Kernels {
            filter_row: neon::filter_row,
            laplacians: neon::laplacians,
            tap_sums: neon::tap_sums,
            gram: neon::gram,
        },
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Simd128 => Kernels {
            filter_row: simd128::filter_row,
            laplacians: simd128::laplacians,
            tap_sums: simd128::tap_sums,
            gram: simd128::gram,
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

/// Scalar [`TapSumsFn`].
fn tap_sums(rows: &[&[u8]; 7], count: usize, out: &mut [[i16; VVC_ALF_SAMPLES]; VVC_ALF_TAPS]) {
    for i in 0..count {
        let x = VVC_ALF_SAMPLE_STEP * i + VVC_ALF_REACH;
        let sample =
            |dy: isize, dx: isize| i16::from(rows[(3 + dy) as usize][(x as isize + dx) as usize]);
        let centre = sample(0, 0);
        for (out, &(dx, dy)) in out.iter_mut().zip(&VVC_ALF_TAP_OFFSETS) {
            out[i] = sample(dy, dx) + sample(-dy, -dx) - 2 * centre;
        }
    }
}

/// Scalar [`GramFn`]: `out[i][j] = Σ_n columns[i][n] · columns[j][n]`.
fn gram(
    columns: &[&[i16]; VVC_ALF_GRAM_COLUMNS],
    out: &mut [[i64; VVC_ALF_GRAM_COLUMNS]; VVC_ALF_GRAM_COLUMNS],
) {
    for i in 0..VVC_ALF_GRAM_COLUMNS {
        for j in i..VVC_ALF_GRAM_COLUMNS {
            let sum: i64 = columns[i]
                .iter()
                .zip(columns[j])
                .map(|(&a, &b)| i64::from(a) * i64::from(b))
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

/// The Gram matrix's upper triangle as rows `i` with four columns `j ≥ i`
/// each; a row's last block repeats column 12 where fewer than four
/// remain, so every block is four wide.
#[cfg_attr(
    not(any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        all(target_arch = "wasm32", target_feature = "simd128")
    )),
    allow(dead_code)
)]
fn gram_blocks() -> impl Iterator<Item = (usize, [usize; 4])> {
    (0..VVC_ALF_GRAM_COLUMNS).flat_map(|i| {
        (i..VVC_ALF_GRAM_COLUMNS).step_by(4).map(move |j| {
            (
                i,
                std::array::from_fn(|k| (j + k).min(VVC_ALF_GRAM_COLUMNS - 1)),
            )
        })
    })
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
                let mut out = [[0; VVC_ALF_SAMPLES]; VVC_ALF_TAPS];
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
        }
        let values = noise(9, 2 * VVC_ALF_GRAM_COLUMNS * 64);
        for len in [0, 16, 32, 64] {
            let data: Vec<Vec<i16>> = (0..VVC_ALF_GRAM_COLUMNS)
                .map(|c| {
                    (0..len)
                        .map(|n| (i16::from(values[c * 64 + n]) - 128) * 4)
                        .collect()
                })
                .collect();
            let columns: [&[i16]; VVC_ALF_GRAM_COLUMNS] = std::array::from_fn(|c| &data[c][..]);
            let run = |dsp: &Dsp| {
                let mut out = [[0; VVC_ALF_GRAM_COLUMNS]; VVC_ALF_GRAM_COLUMNS];
                dsp.vvc_alf_gram(&columns, &mut out);
                out
            };
            assert_eq!(run(&best), run(&scalar), "gram length {len}");
        }
    }
}
