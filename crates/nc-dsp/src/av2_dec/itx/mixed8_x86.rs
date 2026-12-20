//! Column-major 8-bit mixed AV2 inverse and add for eight-point axes.
//!
//! The signed-word pairs follow dav2d `IDST8_1D_PACKED` in
//! `src/x86/itx_avx2.asm` (237229e; Copyright © 2018-2026 `VideoLAN` and
//! dav2d authors, BSD-2-Clause, see `docs/licenses/dav2d`). Each lane
//! transforms one line. DCT uses the shared AV2 paired butterfly.

#![allow(clippy::inline_always)]

use core::arch::x86_64::{_mm256_and_si256, _mm256_setr_epi32};

use super::super::itx_kernels::{ADST8, DDT8};
use super::{Block, Tx1d};
use crate::simd::avx2::{I32x8, transpose_i32x8};
use crate::simd::{I32Lanes, WordPairLanes, packed_pair};
use crate::txfm::av2::paired::{add_pair_dot, inverse_dct};

const SIDE: usize = 8;
const AREA: usize = SIDE * SIDE;
const PAIRS: [(usize, usize); 4] = [(0, 2), (1, 3), (4, 6), (5, 7)];
type Weights = [[i32; 4]; SIDE];

const fn weights(matrix: &[i8; AREA], flip: bool) -> Weights {
    let mut out = [[0; 4]; SIDE];
    let mut row = 0;
    while row < SIDE {
        let source = if flip { SIDE - 1 - row } else { row };
        let mut pair = 0;
        while pair < PAIRS.len() {
            let (a, b) = PAIRS[pair];
            out[row][pair] = packed_pair(
                matrix[source * SIDE + a] as i16,
                matrix[source * SIDE + b] as i16,
            );
            pair += 1;
        }
        row += 1;
    }
    out
}

const ADST: Weights = weights(&ADST8, false);
const FLIP_ADST: Weights = weights(&ADST8, true);
const DDT: Weights = weights(&DDT8, false);
const FLIP_DDT: Weights = weights(&DDT8, true);

#[derive(Clone, Copy)]
enum Axis {
    Dct,
    Dense(&'static Weights),
}

impl Axis {
    fn get(kind: Tx1d) -> Option<Self> {
        Some(match kind {
            Tx1d::Dct => Self::Dct,
            Tx1d::Adst => Self::Dense(&ADST),
            Tx1d::FlipAdst => Self::Dense(&FLIP_ADST),
            Tx1d::Ddt => Self::Dense(&DDT),
            Tx1d::FlipDdt => Self::Dense(&FLIP_DDT),
            _ => return None,
        })
    }
}

#[inline(always)]
fn transformed(input: &[I32x8; SIDE], axis: Axis) -> [I32x8; SIDE] {
    let mut out = [I32x8::splat(0); SIDE];
    match axis {
        Axis::Dct => inverse_dct(input, SIDE, &mut out, add_pair_dot),
        Axis::Dense(weights) => {
            let [
                (left0, right0),
                (left1, right1),
                (left2, right2),
                (left3, right3),
            ] = PAIRS;
            let p0 = input[left0].word_pairs(input[right0]);
            let p1 = input[left1].word_pairs(input[right1]);
            let p2 = input[left2].word_pairs(input[right2]);
            let p3 = input[left3].word_pairs(input[right3]);
            for (dst, &[w0, w1, w2, w3]) in out.iter_mut().zip(weights) {
                *dst = I32x8::pair_dot(p0, w0)
                    .add(I32x8::pair_dot(p1, w1))
                    .add(I32x8::pair_dot(p2, w2))
                    .add(I32x8::pair_dot(p3, w3));
            }
        }
    }
    out
}

/// Run the selected pair of axes when both are supported.
///
/// # Safety
/// AVX2 must be enabled. The block and coefficient layout are exactly 8×8
/// and the coefficients are stored by column. The scan has four or eight
/// active rows. On unsupported pairs this leaves both buffers untouched.
#[target_feature(enable = "avx2")]
#[allow(
    clippy::needless_pass_by_value,
    reason = "the caller transfers the validated output block"
)]
pub(super) unsafe fn try_add(
    block: Block<'_, u8>,
    coeffs: &mut [i16],
    axes: (Tx1d, Tx1d),
    rows: usize,
) -> bool {
    let (Some(horizontal), Some(vertical)) = (Axis::get(axes.0), Axis::get(axes.1)) else {
        return false;
    };
    let coeffs = &mut coeffs[..AREA];

    // The scalar driver ignores rows beyond EOB even if a caller supplied
    // values there. The first group of four is always live for a 2-D scan.
    let upper = -i32::from(rows == SIDE);
    let mask = _mm256_setr_epi32(-1, -1, -1, -1, upper, upper, upper, upper);
    let mut columns = [I32x8::splat(0); SIDE];
    for (out, source) in columns.iter_mut().zip(coeffs.as_chunks::<SIDE>().0) {
        let coeff = I32x8::load_i16(source);
        *out = I32x8(_mm256_and_si256(coeff.0, mask));
    }
    coeffs.fill(0);

    let intermediate = transformed(&columns, horizontal).map(|col| col.round_shift(7).clamp16());
    let rows = transpose_i32x8(&intermediate);
    for (y, row) in transformed(&rows, vertical).into_iter().enumerate() {
        let start = block.offset + y * block.stride;
        row.round_shift(11)
            .add_to_u8(&mut block.dst[start..][..SIDE]);
    }
    true
}
