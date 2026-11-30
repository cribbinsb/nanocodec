//! AV1 super-resolution with 16-output packets. The negative byte taps
//! and packed dot products follow dav1d 1.5.4's resize kernels
//! (BSD-2-Clause). A contiguous source load and permutations replace
//! the sample gathers, including at the clamped frame edges.

use core::arch::x86_64::{
    __m512i, _bzhi_u32, _mm256_loadu_si256, _mm512_add_epi8, _mm512_add_epi16, _mm512_add_epi32,
    _mm512_and_si512, _mm512_castsi256_si512, _mm512_dpbusd_epi32, _mm512_dpwssd_epi32,
    _mm512_i32gather_epi32, _mm512_loadu_si512, _mm512_mask_cvtepi32_storeu_epi16,
    _mm512_mask_cvtusepi32_storeu_epi8, _mm512_max_epi8, _mm512_max_epi16, _mm512_max_epi32,
    _mm512_min_epi8, _mm512_min_epi16, _mm512_min_epi32, _mm512_mullo_epi32, _mm512_or_si512,
    _mm512_permutexvar_epi8, _mm512_permutexvar_epi16, _mm512_set1_epi8, _mm512_set1_epi16,
    _mm512_set1_epi32, _mm512_setr_epi32, _mm512_setzero_si512, _mm512_slli_epi32,
    _mm512_srai_epi32, _mm512_sub_epi32, _mm512_xor_si512,
};
use core::slice::{from_raw_parts, from_raw_parts_mut};

use nc_common::{BitDepth, Sample};

use super::{EXTRA_BITS, FILTER_BITS, SCALE_BITS, TAPS_BEFORE, UPSCALE_FILTERS, UPSCALE_POSITIONS};

const LANES: usize = 16;
pub(super) const SOURCE_WINDOW: usize = 32;
const LAST_SAMPLE: i32 = SOURCE_WINDOW as i32 - 1;
const PHASE_MASK: i32 = UPSCALE_POSITIONS as i32 - 1;
const ROUND: i32 = 1 << (FILTER_BITS - 1);

const fn negative_taps() -> [[i8; 8]; UPSCALE_POSITIONS] {
    let mut taps = [[0; 8]; UPSCALE_POSITIONS];
    let mut phase = 0;
    while phase < taps.len() {
        let mut k = 0;
        while k < taps[phase].len() {
            // Negation represents the normative +128 tap as signed −128.
            taps[phase][k] = (-UPSCALE_FILTERS[phase][k]) as i8;
            k += 1;
        }
        phase += 1;
    }
    taps
}

// Both tables are gathered as dword pairs. The wrapper preserves the
// contiguous tap layout and gives each gather base dword alignment.
#[repr(C, align(4))]
struct Aligned<T>(T);

static BYTE_TAPS: Aligned<[[i8; 8]; UPSCALE_POSITIONS]> = Aligned(negative_taps());
static WORD_TAPS: Aligned<[[i16; 8]; UPSCALE_POSITIONS]> = Aligned(UPSCALE_FILTERS);

const fn expand_first_bytes() -> [u8; 64] {
    let mut bytes = [0; 64];
    let mut i = 0;
    while i < bytes.len() {
        bytes[i] = (i & !3) as u8;
        i += 1;
    }
    bytes
}

static SAMPLE_EXPAND: [u8; 64] = expand_first_bytes();

struct Packet {
    source: usize,
    edge: bool,
    offsets: __m512i,
    phases: __m512i,
}

struct Axis {
    position: i32,
    positions: __m512i,
    step: i32,
    advance: __m512i,
    last_load: i32,
}

impl Axis {
    #[inline]
    #[target_feature(enable = "avx512f")]
    fn new(position: i32, step: i32, len: usize) -> Self {
        let columns = _mm512_setr_epi32(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15);
        let positions = _mm512_add_epi32(
            _mm512_set1_epi32(position),
            _mm512_mullo_epi32(columns, _mm512_set1_epi32(step)),
        );
        let step = LANES as i32 * step;
        Self {
            position,
            positions,
            step,
            advance: _mm512_set1_epi32(step),
            last_load: (len - SOURCE_WINDOW) as i32,
        }
    }

    #[inline]
    #[target_feature(enable = "avx512f")]
    fn next(&mut self) -> Packet {
        let origin = (self.position >> SCALE_BITS) - TAPS_BEFORE as i32;
        let source = origin.max(0).min(self.last_load);
        let edge = source != origin;
        let offsets = _mm512_sub_epi32(
            _mm512_srai_epi32::<SCALE_BITS>(self.positions),
            _mm512_set1_epi32(source + TAPS_BEFORE as i32),
        );
        // The leftmost tap starts at −4. At the right edge cap the offset
        // before narrowing it, including callers with short padded input.
        let offsets = if edge {
            _mm512_min_epi32(offsets, _mm512_set1_epi32(LAST_SAMPLE))
        } else {
            offsets
        };
        let phases = _mm512_and_si512(
            _mm512_srai_epi32::<EXTRA_BITS>(self.positions),
            _mm512_set1_epi32(PHASE_MASK),
        );
        self.position += self.step;
        self.positions = _mm512_add_epi32(self.positions, self.advance);
        Packet {
            source: source as usize,
            edge,
            offsets,
            phases,
        }
    }
}

#[inline]
#[target_feature(enable = "bmi2")]
fn tail_mask(len: usize) -> u16 {
    _bzhi_u32(u32::from(u16::MAX), len as u32) as u16
}

/// The caller validated the width, phase arithmetic and minimum source
/// extent. The Ice Lake tier supplies VBMI and VNNI.
#[target_feature(enable = "bmi2,avx2,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vnni")]
pub(super) unsafe fn row<T: Sample>(
    src: &[T],
    dst: &mut [T],
    initial: i32,
    step: i32,
    depth: BitDepth,
) {
    // SAFETY: Sample is sealed to exactly u8 and u16. The byte width
    // selects the corresponding slice representation without changing its
    // length, lifetime or uniqueness.
    unsafe {
        if T::BYTES == 1 {
            let src = from_raw_parts(src.as_ptr().cast::<u8>(), src.len());
            let dst = from_raw_parts_mut(dst.as_mut_ptr().cast::<u8>(), dst.len());
            byte_row(src, dst, initial, step);
        } else {
            let src = from_raw_parts(src.as_ptr().cast::<u16>(), src.len());
            let dst = from_raw_parts_mut(dst.as_mut_ptr().cast::<u16>(), dst.len());
            word_row(src, dst, initial, step, depth.max());
        }
    }
}

#[inline]
#[target_feature(enable = "bmi2,avx2,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vnni")]
unsafe fn byte_row(src: &[u8], dst: &mut [u8], initial: i32, step: i32) {
    let mut axis = Axis::new(initial, step, src.len());
    let taps = core::ptr::from_ref(&BYTE_TAPS).cast::<i32>();
    // SAFETY: axis bounds every source origin and all 64 table phases.
    // Full stores require a full packet, and masked stores cover the tail.
    unsafe {
        let expand = _mm512_loadu_si512(SAMPLE_EXPAND.as_ptr().cast());
        for out in dst.chunks_mut(LANES) {
            let packet = axis.next();
            let row =
                _mm512_castsi256_si512(_mm256_loadu_si256(src.as_ptr().add(packet.source).cast()));
            let first = _mm512_add_epi8(
                _mm512_permutexvar_epi8(expand, packet.offsets),
                _mm512_set1_epi32(0x0302_0100),
            );
            let second = _mm512_add_epi8(first, _mm512_set1_epi8(4));
            let clamp = |v| {
                _mm512_min_epi8(
                    _mm512_max_epi8(v, _mm512_setzero_si512()),
                    _mm512_set1_epi8(LAST_SAMPLE as i8),
                )
            };
            let (first, second) = if packet.edge {
                (clamp(first), clamp(second))
            } else {
                (first, second)
            };
            let low = _mm512_permutexvar_epi8(first, row);
            let high = _mm512_permutexvar_epi8(second, row);
            let a = _mm512_i32gather_epi32::<8>(packet.phases, taps);
            let b = _mm512_i32gather_epi32::<8>(packet.phases, taps.add(1));
            let sum = _mm512_dpbusd_epi32(_mm512_setzero_si512(), low, a);
            let sum = _mm512_dpbusd_epi32(sum, high, b);
            let rounded =
                _mm512_srai_epi32::<FILTER_BITS>(_mm512_sub_epi32(_mm512_set1_epi32(ROUND), sum));
            let pixels = _mm512_max_epi32(rounded, _mm512_setzero_si512());
            _mm512_mask_cvtusepi32_storeu_epi8(
                out.as_mut_ptr().cast(),
                tail_mask(out.len()),
                pixels,
            );
        }
    }
}

#[inline]
#[target_feature(enable = "bmi2,avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
unsafe fn word_row(src: &[u16], dst: &mut [u16], initial: i32, step: i32, max: i32) {
    let mut axis = Axis::new(initial, step, src.len());
    let taps = core::ptr::from_ref(&WORD_TAPS).cast::<i32>();
    let high = _mm512_set1_epi32(max);
    // SAFETY: all reads follow the same validated extents as byte_row.
    unsafe {
        for out in dst.chunks_mut(LANES) {
            let packet = axis.next();
            let src = _mm512_loadu_si512(src.as_ptr().add(packet.source).cast());
            // A signed dot works for the entire u16 range by subtracting
            // 32768 from each sample. Every phase sums to 128, so an exact
            // constant restores the unsigned interpretation.
            let row = _mm512_xor_si512(src, _mm512_set1_epi16(i16::MIN));
            let offsets = packet.offsets;
            let pair = _mm512_or_si512(
                _mm512_slli_epi32::<16>(_mm512_add_epi32(offsets, _mm512_set1_epi32(1))),
                _mm512_and_si512(offsets, _mm512_set1_epi32(0xffff)),
            );
            let phases = _mm512_slli_epi32::<1>(packet.phases);
            let mut sum = _mm512_set1_epi32((1 << (FILTER_BITS + 15)) + ROUND);
            for tap in 0..4 {
                let indices = _mm512_add_epi16(pair, _mm512_set1_epi16(tap * 2));
                let indices = if packet.edge {
                    _mm512_min_epi16(
                        _mm512_max_epi16(indices, _mm512_setzero_si512()),
                        _mm512_set1_epi16(LAST_SAMPLE as i16),
                    )
                } else {
                    indices
                };
                let pixels = _mm512_permutexvar_epi16(indices, row);
                let weights = _mm512_i32gather_epi32::<8>(phases, taps.add(tap as usize));
                sum = _mm512_dpwssd_epi32(sum, pixels, weights);
            }
            let rounded = _mm512_srai_epi32::<FILTER_BITS>(sum);
            let pixels = _mm512_min_epi32(_mm512_max_epi32(rounded, _mm512_setzero_si512()), high);
            _mm512_mask_cvtepi32_storeu_epi16(
                out.as_mut_ptr().cast(),
                tail_mask(out.len()),
                pixels,
            );
        }
    }
}
