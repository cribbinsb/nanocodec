//! Packed byte smooth intra for four- and eight-wide AV1 predictions.
//! The grouped byte-pair layout and biased average follow dav1d 1.5.4
//! `src/x86/ipred_avx2.asm` (BSD-2-Clause, see `THIRD_PARTY.md`).

use core::arch::x86_64::{
    _mm_cvtsi32_si128, _mm_cvtsi128_si32, _mm_extract_epi32, _mm_insert_epi8, _mm_loadl_epi64,
    _mm_loadu_si128, _mm_set1_epi8, _mm_set1_epi32, _mm_setr_epi8, _mm_storel_epi64,
    _mm_unpacklo_epi8, _mm256_add_epi16, _mm256_avg_epu16, _mm256_broadcastsi128_si256,
    _mm256_castsi256_si128, _mm256_extracti128_si256, _mm256_loadu_si256, _mm256_maddubs_epi16,
    _mm256_set1_epi8, _mm256_set1_epi16, _mm256_set1_epi32, _mm256_set1_epi64x,
    _mm256_setzero_si256, _mm256_shuffle_epi8, _mm256_xor_si256,
};

use nc_common::PlaneViewMut;

use super::{
    SMOOTH_WEIGHTS,
    av1_block::{BlockEdges, IntraKind},
};

const BOTH: u8 = 0;
const VERTICAL: u8 = 1;
const HORIZONTAL: u8 = 2;

const fn paired_weights() -> [u16; SMOOTH_WEIGHTS.len()] {
    let mut result = [0; SMOOTH_WEIGHTS.len()];
    let mut i = 0;
    while i < result.len() {
        let weight = SMOOTH_WEIGHTS[i] as u16;
        result[i] = weight | ((256 - weight) << 8);
        i += 1;
    }
    result
}

static WEIGHTS: [u16; SMOOTH_WEIGHTS.len()] = paired_weights();

const fn vertical_order(width: usize) -> [u8; 32] {
    let mut order = [0; 32];
    let mut i = 0;
    while i < order.len() {
        order[i] = ((i / (2 * width)) * 2 + i % 2) as u8;
        i += 1;
    }
    order
}

const fn horizontal_order(width: usize) -> [u8; 32] {
    let mut order = [0; 32];
    let rows = 16 / width;
    let mut i = 0;
    while i < order.len() {
        let row = i / (2 * width);
        order[i] = (if i % 2 == 0 { row } else { rows }) as u8;
        i += 1;
    }
    order
}

#[target_feature(enable = "avx2")]
#[inline(never)]
unsafe fn write<const WIDTH: usize, const MODE: u8>(
    dst: *mut u8,
    stride: usize,
    height: usize,
    top: *const u8,
    left: *const u8,
) {
    // SAFETY: legal heights are multiples of four. Each source edge and
    // each complete destination row cover the dimensions of the block.
    unsafe {
        let vertical_order = const { vertical_order(WIDTH) };
        let horizontal_order = const { horizontal_order(WIDTH) };
        let vertical_order = _mm256_loadu_si256(vertical_order.as_ptr().cast());
        let horizontal_order = _mm256_loadu_si256(horizontal_order.as_ptr().cast());
        let upper_byte = _mm256_broadcastsi128_si256(_mm_setr_epi8(
            1, 3, 5, 7, 9, 11, 13, 15, -1, -1, -1, -1, -1, -1, -1, -1,
        ));
        let center = _mm256_set1_epi8(-128);
        let zero = _mm256_setzero_si256();
        let above = if MODE == HORIZONTAL {
            zero
        } else {
            let top = if WIDTH == 4 {
                _mm_set1_epi32(top.cast::<i32>().read_unaligned())
            } else {
                _mm_loadl_epi64(top.cast())
            };
            let bottom = _mm_set1_epi8(*left.add(height - 1) as i8);
            let pairs = _mm256_broadcastsi128_si256(_mm_unpacklo_epi8(top, bottom));
            _mm256_xor_si256(pairs, center)
        };
        let right = if MODE == VERTICAL {
            0
        } else {
            i32::from(*top.add(WIDTH - 1))
        };
        let weights = WEIGHTS.as_ptr().add(WIDTH - 4);
        let horizontal = if MODE == VERTICAL {
            zero
        } else if WIDTH == 4 {
            _mm256_set1_epi64x(weights.cast::<i64>().read_unaligned())
        } else {
            _mm256_broadcastsi128_si256(_mm_loadu_si128(weights.cast()))
        };
        let vertical = WEIGHTS.as_ptr().add(height - 4);
        let rows = 16 / WIDTH;
        for y in (0..height).step_by(rows) {
            // pmaddubsw multiplies unsigned weights by signed samples.
            // After centering, each pair is in -32768..=32512.
            let v = if MODE == HORIZONTAL {
                zero
            } else {
                let weights = vertical.add(y);
                let weights = if WIDTH == 4 {
                    _mm256_set1_epi64x(weights.cast::<i64>().read_unaligned())
                } else {
                    _mm256_set1_epi32(weights.cast::<i32>().read_unaligned())
                };
                _mm256_maddubs_epi16(_mm256_shuffle_epi8(weights, vertical_order), above)
            };
            let h = if MODE == VERTICAL {
                zero
            } else {
                let p = left.add(y);
                let edge = if WIDTH == 4 {
                    _mm_insert_epi8::<4>(_mm_cvtsi32_si128(p.cast::<i32>().read_unaligned()), right)
                } else {
                    let bits = i32::from(p.cast::<u16>().read_unaligned()) | (right << 16);
                    _mm_cvtsi32_si128(bits)
                };
                let pairs =
                    _mm256_shuffle_epi8(_mm256_broadcastsi128_si256(edge), horizontal_order);
                _mm256_maddubs_epi16(horizontal, _mm256_xor_si256(pairs, center))
            };
            let sum = match MODE {
                VERTICAL => _mm256_add_epi16(v, _mm256_set1_epi16(0x8080_u16 as i16)),
                HORIZONTAL => _mm256_add_epi16(h, _mm256_set1_epi16(0x8080_u16 as i16)),
                // Restore the unsigned origin, then add 255 to one
                // operand. The averaging round adds the remaining 1.
                _ => _mm256_avg_epu16(
                    _mm256_add_epi16(v, _mm256_set1_epi16(0x80ff_u16 as i16)),
                    _mm256_xor_si256(h, _mm256_set1_epi16(i16::MIN)),
                ),
            };
            let packed = _mm256_shuffle_epi8(sum, upper_byte);
            let lo = _mm256_castsi256_si128(packed);
            let hi = _mm256_extracti128_si256::<1>(packed);
            let row = dst.add(y * stride);
            if WIDTH == 4 {
                row.cast::<i32>().write_unaligned(_mm_cvtsi128_si32(lo));
                row.add(stride)
                    .cast::<i32>()
                    .write_unaligned(_mm_extract_epi32::<1>(lo));
                row.add(2 * stride)
                    .cast::<i32>()
                    .write_unaligned(_mm_cvtsi128_si32(hi));
                row.add(3 * stride)
                    .cast::<i32>()
                    .write_unaligned(_mm_extract_epi32::<1>(hi));
            } else {
                _mm_storel_epi64(row.cast(), lo);
                _mm_storel_epi64(row.add(stride).cast(), hi);
            }
        }
    }
}

/// Predict a prepared AV1 byte block four or eight pixels wide.
///
/// # Safety
/// The CPU supports AVX2. The edges cover the dimensions of the checked
/// destination, and the height is 4, 8, 16, 32 or 64.
#[target_feature(enable = "avx2")]
pub(crate) unsafe fn predict(top: &[u8], left: &[u8], kind: IntraKind, dst: &mut PlaneViewMut<'_>) {
    let (width, height, stride) = (dst.width(), dst.height(), dst.stride());
    let dst = dst.data_mut().as_mut_ptr();
    // SAFETY: the prepared edges and destination cover each complete row.
    unsafe {
        match (width, kind) {
            (4, IntraKind::Smooth) => {
                write::<4, BOTH>(dst, stride, height, top.as_ptr(), left.as_ptr());
            }
            (4, IntraKind::SmoothVertical) => {
                write::<4, VERTICAL>(dst, stride, height, top.as_ptr(), left.as_ptr());
            }
            (4, IntraKind::SmoothHorizontal) => {
                write::<4, HORIZONTAL>(dst, stride, height, top.as_ptr(), left.as_ptr());
            }
            (8, IntraKind::Smooth) => {
                write::<8, BOTH>(dst, stride, height, top.as_ptr(), left.as_ptr());
            }
            (8, IntraKind::SmoothVertical) => {
                write::<8, VERTICAL>(dst, stride, height, top.as_ptr(), left.as_ptr());
            }
            (8, IntraKind::SmoothHorizontal) => {
                write::<8, HORIZONTAL>(dst, stride, height, top.as_ptr(), left.as_ptr());
            }
            _ => unreachable!("narrow smooth prediction"),
        }
    }
}

#[target_feature(enable = "avx2")]
pub(crate) unsafe fn block(edges: &BlockEdges, kind: IntraKind, dst: &mut PlaneViewMut<'_>) {
    assert_eq!(edges.shape(), (dst.width(), dst.height()));
    let (top, left, _) = edges.edges();
    // SAFETY: the prepared edges cover the checked destination shape.
    unsafe { predict(top, left, kind, dst) };
}
