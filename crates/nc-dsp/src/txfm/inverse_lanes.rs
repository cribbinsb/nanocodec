//! Arithmetic policy for the shared AV1/VP9 eight-point inverse butterfly.
//!
//! AV1 clamps intermediate sums to 16 bits; VP9 wraps them. The topology stays
//! generated once, while the codec adapter supplies its normative arithmetic.
use crate::simd::I32Lanes;

pub(crate) trait InverseLanes: Copy {
    fn splat(value: i32) -> Self;
    fn add(self, other: Self) -> Self;
    fn sub(self, other: Self) -> Self;
    fn half_btf(w0: i32, a: Self, w1: i32, b: Self, bit: u32) -> Self;
    fn clamp16(self) -> Self;
}
impl<V: I32Lanes> InverseLanes for V {
    fn splat(value: i32) -> Self {
        V::splat(value)
    }
    fn add(self, other: Self) -> Self {
        I32Lanes::add(self, other)
    }
    fn sub(self, other: Self) -> Self {
        I32Lanes::sub(self, other)
    }
    fn half_btf(w0: i32, a: Self, w1: i32, b: Self, bit: u32) -> Self {
        V::half_btf(w0, a, w1, b, bit)
    }
    fn clamp16(self) -> Self {
        I32Lanes::clamp16(self)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn av1_policy_matches_original_libaom_inverse8() {
        // Original libaom v3.15.3 av1_idct8, cos_bit=12, stage_range=16.
        // Full i16 inputs exercise clamps that must not become VP9 wrapping.
        let mut state = 17u32;
        let mut hash = 14_695_981_039_346_656_037u64;
        for _ in 0..200 {
            let input = std::array::from_fn(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state & 65535) as i32 - 32768
            });
            let mut output = [0; 8];
            crate::txfm::dct::idct8(&input, &mut output, &crate::txfm::COSPI_12, 12);
            for value in output {
                for byte in value.to_le_bytes() {
                    hash = (hash ^ u64::from(byte)).wrapping_mul(1_099_511_628_211);
                }
            }
        }
        assert_eq!(hash, 0x4d22_0565_b03a_1ed4);
    }
}
