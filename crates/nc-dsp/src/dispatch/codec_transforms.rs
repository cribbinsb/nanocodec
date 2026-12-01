//! [`Dsp`] H.264, HEVC and VVC transforms and quantization: forward and inverse
//! transforms, (de)quantization with scaling lists, H.264 macroblock
//! forward-quantize paths and coefficient elimination.

use super::{Dsp, check_coeffs, check_covers, check_square_i16};
use crate::block::BlockSize;
use crate::codec_txfm;
use crate::codec_txfm::{
    H264_MAX_LEVEL, H264Quantizer, HEVC_MAX_LEVEL, HevcForwardMode, HevcQuantizer, HevcTransform,
    LEVEL_SCALE_4X4, MAX_MASK_LEVELS, QUANT_MF_4X4_POS, h264_scale_level,
};
#[cfg(target_arch = "x86_64")]
use crate::cpu::Isa;
use crate::simd::saturate_i16;
use nc_common::{BitDepth, PlaneView, PlaneViewMut};

/// HEVC and H.264 transforms and quantisers (`codec_txfm` module docs for
/// the exact definitions and input ranges). Every method is bit-exact with
/// the scalar code of `nc-hevc` / `nc-h264`.
impl Dsp {
    /// HEVC forward transform (HM scaling) of the `n`x`n` residual at
    /// `residual` (row-major, `stride`) into row-major coefficients
    /// (`out[v * n + u]`), clamped to 16 bits. Residuals must be
    /// differences of 8-bit samples (`|r| <= 255`).
    ///
    /// # Panics
    ///
    /// If `residual` does not cover `n` rows at `stride >= n`, or
    /// `out.len() < n * n`.
    pub fn hevc_forward(
        &self,
        transform: HevcTransform,
        residual: &[i16],
        stride: usize,
        out: &mut [i16],
    ) {
        let n = transform.side();
        check_square_i16(n, residual.len(), stride);
        check_coeffs(n, out.len());
        // SAFETY: the table matches a supported ISA (checked in `with_isa`);
        // the kernel bounds-checks its slices.
        unsafe { (self.codec_txfm.hevc_forward[transform as usize])(residual, stride, out) }
    }

    /// Forward DCT, omitting the second pass when all coefficients provably
    /// have magnitude <= `zero_limit`. False leaves out untouched; true gives
    /// exactly the usual forward transform, including raw coefficients.
    /// Residuals must be differences of 8-bit samples.
    ///
    /// # Panics
    /// If the transform is DST, input/output do not cover the block, or stride is too short.
    pub fn hevc_forward_unless_zero(
        &self,
        transform: HevcTransform,
        residual: &[i16],
        stride: usize,
        zero_limit: u32,
        out: &mut [i16],
    ) -> bool {
        assert!(
            transform != HevcTransform::Dst4,
            "bounded transform requires a DCT"
        );
        let n = transform.side();
        check_square_i16(n, residual.len(), stride);
        check_coeffs(n, out.len());
        // SAFETY: supported ISA, slices checked above.
        unsafe {
            (self.codec_txfm.hevc_forward_bounded[usize::from(transform.log2() - 2)])(
                residual,
                stride,
                zero_limit,
                out,
                HevcForwardMode::EXACT,
            )
        }
    }

    /// Encoder-only forward in a non-exact [`HevcForwardMode`] (staged rows,
    /// or rows and columns, and/or skipping proven-zero column groups of the
    /// exact column pass) with the usual proven-zero certificate between the
    /// passes. True writes the mode's raw coefficients (staging keeps an
    /// exact DC row and column; skipped groups are zero); false leaves output
    /// untouched.
    ///
    /// # Panics
    /// If the transform is not DCT16/32, `mode` is
    /// [`HevcForwardMode::EXACT`], or slices do not cover the block.
    pub fn hevc_forward_staged_unless_zero(
        &self,
        transform: HevcTransform,
        residual: &[i16],
        stride: usize,
        zero_limit: u32,
        mode: HevcForwardMode,
        out: &mut [i16],
    ) -> bool {
        let n = transform.side();
        assert!(matches!(n, 16 | 32), "staged passes require DCT16/32");
        assert!(
            mode != HevcForwardMode::EXACT,
            "the exact forward is hevc_forward_unless_zero"
        );
        check_square_i16(n, residual.len(), stride);
        check_coeffs(n, out.len());
        // SAFETY: supported ISA and checked slices; only 16/32-point DCTs.
        unsafe {
            (self.codec_txfm.hevc_forward_bounded[usize::from(transform.log2() - 2)])(
                residual, stride, zero_limit, out, mode,
            )
        }
    }

    /// HEVC inverse transform and clipped addition to the prediction.
    /// Coefficients are row-major and clamped to i16 on load, as in
    /// [`Self::hevc_inverse`]. Every nonzero coefficient must lie in the
    /// first `rows` rows and `columns` columns of `extent` (a decoder knows
    /// them from the parse; a larger extent is exact, only slower): the
    /// passes skip what lies outside, all-zero blocks return at once and a
    /// DCT extent of (1, 1) adds the DC constant. Nonzero coefficients
    /// outside the extent give unspecified (but memory-safe) results.
    /// SIMD adapters add directly where profitable; other paths reuse the
    /// bounded inverse.
    ///
    /// # Panics
    /// If coefficients or destination do not cover the transform block, or
    /// the extent exceeds it.
    pub fn hevc_inverse_add(
        &self,
        transform: HevcTransform,
        coeffs: &[i16],
        extent: (usize, usize),
        dst: &mut PlaneViewMut<'_>,
    ) {
        let n = transform.side();
        check_coeffs(n, coeffs.len());
        assert!(
            extent.0 <= n && extent.1 <= n,
            "extent {extent:?} beyond the {n}x{n} transform"
        );
        assert!(
            dst.width() >= n && dst.height() >= n,
            "destination smaller than HEVC transform"
        );
        let stride = dst.stride();
        // SAFETY: supported ISA and validated input/output extents.
        unsafe {
            (self.codec_txfm.hevc_inverse_add[transform as usize])(
                coeffs,
                extent,
                dst.data_mut(),
                stride,
            );
        }
    }

    /// HEVC normative inverse transform (§8.6.4.2) of row-major 16-bit
    /// `coeffs` (the scaling process's range, §8.6.3) into the row-major
    /// residual `out`, which always fits 16 bits (the first pass clamps;
    /// `codec_txfm::generic` module docs).
    ///
    /// # Panics
    ///
    /// If `coeffs` or `out` is shorter than `n * n`.
    pub fn hevc_inverse(&self, transform: HevcTransform, coeffs: &[i16], out: &mut [i16]) {
        let n = transform.side();
        check_coeffs(n, coeffs.len());
        check_coeffs(n, out.len());
        // SAFETY: as for `hevc_forward`.
        unsafe { (self.codec_txfm.hevc_inverse[transform as usize])(coeffs, out) }
    }

    /// HEVC (HM) quantisation of 16-bit `coeffs` in place; returns the
    /// number of non-zero levels (at most 32767 in magnitude).
    pub fn hevc_quantize(&self, coeffs: &mut [i16], q: &HevcQuantizer) -> u32 {
        let mf = [q.scale; 16];
        // SAFETY: as for `hevc_forward`.
        unsafe {
            if coeffs.len().is_multiple_of(16) {
                (self.codec_txfm.quantize)(coeffs, &mf, q.offset, q.qbits, HEVC_MAX_LEVEL)
            } else {
                (self.codec_txfm.quantize)(coeffs, &mf[..1], q.offset, q.qbits, HEVC_MAX_LEVEL)
            }
        }
    }

    /// HEVC quantisation of 16-bit `coeffs` into `out`, preserving raw
    /// `coeffs` for sign hiding. Returns the number of non-zero levels (at
    /// most 32767 in magnitude, `CoeffMax` at 8 bits).
    ///
    /// # Panics
    ///
    /// If `out` is shorter than `coeffs`.
    pub fn hevc_quantize_from(&self, coeffs: &[i16], q: &HevcQuantizer, out: &mut [i16]) -> u32 {
        assert!(out.len() >= coeffs.len());
        // SAFETY: inputs have the same coefficient bounds as hevc_quantize.
        unsafe { (self.codec_txfm.hevc_quantize_from)(coeffs, q, out) }
    }

    /// HEVC scaling (§8.6.3, eq. 8-309, flat scaling lists) of `levels`
    /// into `out`, clamped to 16 bits.
    ///
    /// # Panics
    ///
    /// If `out` is shorter than `levels`.
    pub fn hevc_dequantize(&self, levels: &[i16], q: &HevcQuantizer, out: &mut [i16]) {
        assert!(
            out.len() >= levels.len(),
            "dequantise output shorter than input"
        );
        // SAFETY: as for `hevc_forward`.
        unsafe { (self.codec_txfm.hevc_dequantize)(levels, q, out) }
    }

    /// HEVC quantisation of 16-bit `coeffs` into `out` under a scaling list
    /// (`scaling`, made for `q`), by the shared per-position quantiser:
    /// `(|c| · forward[p] + offset) >> qbits`. Returns the number of
    /// non-zero levels.
    ///
    /// # Panics
    ///
    /// If `coeffs`, `out` and `scaling` differ in length.
    pub fn hevc_quantize_scaled(
        &self,
        coeffs: &[i16],
        q: &HevcQuantizer,
        scaling: &codec_txfm::HevcScaling,
        out: &mut [i16],
    ) -> u32 {
        let forward = scaling.forward();
        assert!(
            coeffs.len() == forward.len() && out.len() == forward.len(),
            "scaled quantisation of a block of another size"
        );
        // SAFETY: as for `hevc_forward`. The factors cover the block and are at
        // most the flat multiplier, so the products keep `hevc_quantize`'s bound.
        unsafe { (self.codec_txfm.hevc_quantize_scaled_from)(coeffs, q, forward, out) }
    }

    /// HEVC scaling (§8.6.3, eq. 8-309) of `levels` into `out` under a
    /// scaling list (`scaling`, made for `q`), by the shared per-position
    /// scaling: `level · m[p] · levelScale` shifted by `qP / 6 − bdShift`
    /// (left, or right with rounding: equal to eq. 8-309's shift left by
    /// `qP / 6` then rounded right by `bdShift`), clamped to 16 bits. The
    /// 32-bit product holds for the encoder's levels, which are those of
    /// 16-bit coefficients (their scaled values come back near them).
    ///
    /// # Panics
    ///
    /// If `levels`, `out` and `scaling` differ in length.
    pub fn hevc_dequantize_scaled(
        &self,
        levels: &[i16],
        q: &HevcQuantizer,
        scaling: &codec_txfm::HevcScaling,
        out: &mut [i16],
    ) {
        let inverse = scaling.inverse();
        assert!(
            levels.len() == inverse.len() && out.len() == inverse.len(),
            "scaled dequantisation of a block of another size"
        );
        let shift = q.per as i32 - q.bd_shift as i32;
        // SAFETY: as for `hevc_forward`.
        unsafe { (self.codec_txfm.h264_dequantize)(levels, inverse, shift, out) }
    }

    /// VVC independent quantization with nearest rounding of 16-bit
    /// coefficients in place. Returns nonzero count.
    pub fn vvc_quantize(&self, coeffs: &mut [i16], q: &crate::VvcQuantizer) -> u32 {
        self.hevc_quantize(coeffs, &q.0)
    }

    /// [`Self::vvc_quantize`] into `out`, keeping `coeffs` (for sign hiding
    /// and the trellis). Returns the nonzero count.
    ///
    /// # Panics
    ///
    /// If `out` is shorter than `coeffs`.
    pub fn vvc_quantize_from(
        &self,
        coeffs: &[i16],
        q: &crate::VvcQuantizer,
        out: &mut [i32],
    ) -> u32 {
        assert!(out.len() >= coeffs.len());
        // SAFETY: as for `hevc_quantize_from`.
        unsafe { (self.codec_txfm.vvc_quantize_from)(coeffs, &q.0, out) }
    }

    /// VVC inverse scaling, clamped to signed 16 bits. The shared HEVC
    /// kernels implement the same scaling, including VVC's extended QP range.
    /// # Panics
    /// If `out` is shorter than `levels`.
    pub fn vvc_dequantize(&self, levels: &[i32], q: &crate::VvcQuantizer, out: &mut [i16]) {
        self.vvc_scale(levels, &q.0, out);
    }

    /// [`Self::hevc_dequantize`] of 32-bit levels (VVC's).
    pub(crate) fn vvc_scale(&self, levels: &[i32], q: &HevcQuantizer, out: &mut [i16]) {
        assert!(
            out.len() >= levels.len(),
            "dequantise output shorter than input"
        );
        // SAFETY: as for `hevc_forward`.
        unsafe { (self.codec_txfm.vvc_dequantize)(levels, q, out) }
    }

    /// VVC 8-bit inverse scaling and rectangular DCT-II, using the shared
    /// HEVC scaling and inverse-transform kernels. Explicit scaling lists and
    /// transform skip are excluded; dependent quantization is supported.
    /// # Panics
    /// If either dimension is not 2/4/8/16/32, QP exceeds 63, or a slice is
    /// shorter than `width * height` samples.
    pub fn vvc_inverse_dct(
        &self,
        width: usize,
        height: usize,
        levels: &[i32],
        qp: u8,
        dependent: bool,
        out: &mut [i16],
    ) {
        crate::codec_txfm::vvc_inverse::inverse(
            self,
            (width, height),
            levels,
            (qp, dependent),
            out,
            BitDepth::EIGHT,
        );
    }

    /// VVC 8-bit forward DCT-II of a `width` x `height` residual (row-major,
    /// `width` per row) into row-major coefficients, scaled for
    /// [`crate::VvcQuantizer::rect`]. Exact shared transform kernels for the
    /// encoder's rectangular blocks; square blocks equal
    /// [`Self::hevc_forward`] and should use it.
    /// # Panics
    /// If a side is not a power of two up to 32, the area is below 16,
    /// or a slice is shorter than the block.
    pub fn vvc_forward_dct(&self, width: usize, height: usize, residual: &[i16], out: &mut [i16]) {
        crate::codec_txfm::vvc_forward::check(width, height, residual.len(), out.len());
        // SAFETY: the validated block covers each exact transform pass;
        // the table matches this instance's ISA.
        unsafe { (self.codec_txfm.vvc_forward_dct)(width, height, residual, out) };
    }

    /// H.264 forward 4x4 core transform (`Cf · X · Cfᵀ`, unscaled) of every
    /// 4x4 block of a residual region (row-major at `stride`, 8-bit
    /// residuals): `out` holds the blocks in raster order, `blocks_wide` per
    /// row of blocks, each in raster order (`row * 4 + column`), in 16 bits
    /// (at most 9180).
    ///
    /// # Panics
    ///
    /// If `blocks_wide` is 0 or does not divide `out.len()`, or `residual`
    /// does not cover the region.
    pub fn h264_forward_4x4(
        &self,
        residual: &[i16],
        stride: usize,
        blocks_wide: usize,
        out: &mut [[i16; 16]],
    ) {
        assert!(
            blocks_wide > 0 && out.len().is_multiple_of(blocks_wide),
            "{} blocks are not rows of {blocks_wide}",
            out.len()
        );
        let (w, h) = (4 * blocks_wide, 4 * (out.len() / blocks_wide));
        if h > 0 {
            assert!(
                crate::bounds::covers_rect(residual.len(), stride, w, h),
                "residual of {} values at stride {stride} does not cover {w}x{h}",
                residual.len()
            );
        }
        // SAFETY: as for `hevc_forward`.
        unsafe { (self.codec_txfm.h264_forward_4x4)(residual, stride, blocks_wide, out) }
    }

    /// H.264 inverse 4x4 transform (§8.5.12.2, including `(x + 32) >> 6`)
    /// of each scaled block of `coeffs` into residual blocks `out`.
    ///
    /// # Panics
    ///
    /// If `out` is shorter than `coeffs`.
    pub fn h264_inverse_4x4(&self, coeffs: &[[i32; 16]], out: &mut [[i32; 16]]) {
        assert!(out.len() >= coeffs.len(), "fewer output blocks than input");
        // SAFETY: as for `hevc_forward`.
        unsafe { (self.codec_txfm.h264_inverse_4x4)(coeffs, out) }
    }

    /// The 4x4 Hadamard transform of H.264 eq. 8-320 (Intra16x16 luma DC;
    /// its own inverse up to a factor of 16).
    #[must_use]
    pub fn h264_hadamard_4x4(&self, block: &[i32; 16]) -> [i32; 16] {
        let mut out = [[0; 16]];
        // SAFETY: as for `hevc_forward`.
        unsafe { (self.codec_txfm.h264_hadamard_4x4)(core::slice::from_ref(block), &mut out) };
        out[0]
    }

    /// H.264 forward 8x8 transform, `(F · X · Fᵀ + 32) >> 6` with `F` 8
    /// times the inverse basis (`codec_txfm` module docs), of the 8-bit
    /// residual at `residual` (row-major, `stride`); coefficients in raster
    /// order, in 16 bits (at most 16320).
    ///
    /// # Panics
    ///
    /// If `residual` does not cover 8 rows at `stride >= 8`.
    pub fn h264_forward_8x8(&self, residual: &[i16], stride: usize, out: &mut [i16; 64]) {
        check_square_i16(8, residual.len(), stride);
        // SAFETY: as for `hevc_forward`.
        unsafe { (self.codec_txfm.h264_forward_8x8)(residual, stride, out) }
    }

    /// Transform the difference between the top-left 8x8 source block and
    /// its raster-order predictor.
    ///
    /// # Panics
    ///
    /// If `src` is smaller than 8x8.
    pub fn h264_forward_8x8_pixels(
        &self,
        src: &PlaneView<'_>,
        pred: &[u8; 64],
        out: &mut [i16; 64],
    ) {
        #[cfg(target_arch = "x86_64")]
        if matches!(self.isa, Isa::Avx2 | Isa::Avx512) {
            assert!(
                src.width() >= 8 && src.height() >= 8,
                "short H.264 8x8 source"
            );
            // SAFETY: the source extent and the ISA have been checked.
            unsafe { codec_txfm::avx2_h264::h264_forward_8x8_pixels(src, pred, out) };
            return;
        }
        #[cfg(target_arch = "aarch64")]
        if self.isa.has_neon() {
            assert!(
                src.width() >= 8 && src.height() >= 8,
                "short H.264 8x8 source"
            );
            // SAFETY: the source extent and the ISA have been checked.
            unsafe { codec_txfm::neon::h264_forward_8x8_pixels(src, pred, out) };
            return;
        }
        self.h264_forward_8x8_pixels_split(src, pred, out);
    }

    /// Keep the portable residual scratch outside the SIMD path.
    #[inline(never)]
    fn h264_forward_8x8_pixels_split(
        &self,
        src: &PlaneView<'_>,
        pred: &[u8; 64],
        out: &mut [i16; 64],
    ) {
        let size = BlockSize::new(8, 8).expect("valid H.264 transform size");
        let pred = PlaneView::new(pred, 8, 8, 8).expect("8x8 predictor");
        let mut residual = [0; 64];
        self.residual(size, src, &pred, &mut residual, 8);
        self.h264_forward_8x8(&residual, 8, out);
    }

    /// H.264 inverse 8x8 transform (§8.5.13.2, including `(x + 32) >> 6`).
    pub fn h264_inverse_8x8(&self, coeffs: &[i32; 64], out: &mut [i32; 64]) {
        // SAFETY: as for `hevc_forward`.
        unsafe { (self.codec_txfm.h264_inverse_8x8)(coeffs, out) }
    }

    /// H.264 quantisation of 4x4 blocks in place (all 16 positions; an
    /// Intra16x16 or chroma block's DC is quantised separately with
    /// [`Self::h264_quantize_dc`] and overwritten by the caller); returns
    /// the number of non-zero levels.
    pub fn h264_quantize_4x4(&self, blocks: &mut [[i16; 16]], q: &H264Quantizer) -> u32 {
        #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
        {
            // SAFETY: as for `hevc_forward`.
            unsafe { (self.codec_txfm.h264_quantize_luma)(blocks, q) }
        }
        #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
        {
            let (qbits, offset) = q.forward_terms(0);
            let mf = &QUANT_MF_4X4_POS[q.rem];
            // SAFETY: as for `hevc_forward`.
            unsafe {
                (self.codec_txfm.quantize)(
                    blocks.as_flattened_mut(),
                    mf,
                    offset,
                    qbits,
                    H264_MAX_LEVEL,
                )
            }
        }
    }

    /// Quantize the sixteen H.264 luma 4×4 transforms into the final level
    /// buffer, retaining the original coefficients for trellis and rate trimming.
    pub fn h264_quantize_luma_from(
        &self,
        input: &[[i16; 16]; 16],
        out: &mut [[i16; 16]; 16],
        q: &H264Quantizer,
    ) {
        // SAFETY: as for `hevc_forward`.
        unsafe { (self.codec_txfm.h264_quantize_luma_from)(input, out, q) }
    }

    /// H.264 quantisation of a Hadamard-transformed DC block in place (luma
    /// after the caller's halving, at most 32640 for 8-bit residuals, or
    /// 2x2 chroma): one more bit than AC.
    pub fn h264_quantize_dc(&self, coeffs: &mut [i16], q: &H264Quantizer) -> u32 {
        let (qbits, offset) = q.forward_terms(1);
        let mf = [QUANT_MF_4X4_POS[q.rem][0]; 16];
        let period = if coeffs.len().is_multiple_of(16) {
            16
        } else {
            1
        };
        // SAFETY: as for `hevc_forward`.
        unsafe { (self.codec_txfm.quantize)(coeffs, &mf[..period], offset, qbits, H264_MAX_LEVEL) }
    }

    /// Eliminate sparse H.264 inter luma levels in 4×4 transform blocks.
    /// Limits apply per 8×8 quadrant and then to the whole macroblock.
    /// Returns the coded quadrant pattern of the retained levels.
    #[must_use]
    pub fn h264_eliminate_luma_4x4(&self, levels: &mut [[i16; 16]; 16], limits: (u32, u32)) -> u8 {
        // SAFETY: the fixed array covers the macroblock and this instance
        // only installs kernels for instructions its CPU supports.
        unsafe { (self.codec_txfm.h264_eliminate_luma_4x4)(levels, limits) }
    }

    /// Eliminate sparse H.264 inter luma levels in 8×8 transform blocks.
    /// Positive counts must match the quantized nonzero levels. A zero count
    /// skips the quadrant even if its storage still holds old levels.
    /// Limits apply per quadrant and then to the whole macroblock.
    /// Returns the coded quadrant pattern of the retained levels.
    #[must_use]
    pub fn h264_eliminate_luma_8x8(
        &self,
        levels: &mut [[i16; 64]; 4],
        counts: [u32; 4],
        limits: (u32, u32),
    ) -> u8 {
        // SAFETY: the fixed array covers the macroblock and this instance
        // only installs kernels for instructions its CPU supports.
        unsafe { (self.codec_txfm.h264_eliminate_luma_8x8)(levels, counts, limits) }
    }

    /// Bit `i` set where `levels[i]` is non-zero.
    ///
    /// # Panics
    ///
    /// If there are more than 64 levels.
    #[must_use]
    pub fn nonzero_mask(&self, levels: &[i16]) -> u64 {
        assert!(
            levels.len() <= MAX_MASK_LEVELS,
            "nonzero_mask of {} levels",
            levels.len()
        );
        // SAFETY: at most 64 levels (checked above); the table matches a
        // supported ISA (checked in `with_isa`).
        unsafe { (self.codec_txfm.nonzero_mask)(levels) }
    }

    /// Bit `i` set when the coefficient at H.264 4×4 frame scan index
    /// `i` is non-zero. The input block is in raster order.
    #[must_use]
    pub fn h264_scan_mask_4x4(&self, levels: &[i16; 16]) -> u16 {
        // SAFETY: the fixed array covers the full coefficient block and
        // the table matches the CPU's supported ISA.
        unsafe { (self.codec_txfm.h264_scan_mask_4x4)(levels) }
    }

    /// H.264 quantisation of an 8x8 block in place (`qbits = 16 + qP / 6`).
    pub fn h264_quantize_8x8(&self, coeffs: &mut [i16; 64], q: &H264Quantizer) -> u32 {
        // SAFETY: as for `hevc_forward`.
        unsafe { (self.codec_txfm.h264_quantize_8x8)(coeffs, q) }
    }

    /// Transform and quantise the four raster-order 8x8 blocks of a 16x16
    /// residual in one dispatch. A set bit in `zero_mask` skips that quadrant
    /// and writes zero levels. Returns each block's non-zero level count.
    ///
    /// # Panics
    ///
    /// If `residual` does not cover 16x16 samples at `stride`.
    pub fn h264_forward_quantize_mb(
        &self,
        residual: &[i16],
        stride: usize,
        zero_mask: u8,
        q: &H264Quantizer,
        out: &mut [[i16; 64]; 4],
    ) -> [u32; 4] {
        check_square_i16(16, residual.len(), stride);
        // SAFETY: the complete macroblock is checked above, and dispatch
        // selects kernels only for an available ISA.
        unsafe { (self.codec_txfm.h264_forward_quantize_mb)(residual, stride, zero_mask, q, out) }
    }

    /// Quantize a 16x16 raster of 8-bit pixel differences and replace it
    /// with unquantized coefficients in raster 8x8 quadrant order. Masked
    /// quadrants are zero in both outputs.
    pub fn h264_forward_quantize_mb_retaining(
        &self,
        input: &mut [[i16; 64]; 4],
        zero_mask: u8,
        q: &H264Quantizer,
        out: &mut [[i16; 64]; 4],
    ) -> [u32; 4] {
        const STRIDE: usize = 16;
        #[cfg(target_arch = "x86_64")]
        if self.isa == Isa::Avx512 && zero_mask == 0 {
            // SAFETY: the selected ISA is available and both arrays cover the block.
            return unsafe {
                codec_txfm::avx512_h264::forward_quantize_mb_retaining(input, q, out)
            };
        }
        let residual = input.as_flattened();
        for (i, block) in out.iter_mut().enumerate() {
            if zero_mask & (1 << i) != 0 {
                block.fill(0);
                continue;
            }
            let start = (i / 2) * 8 * STRIDE + (i % 2) * 8;
            self.h264_forward_8x8(&residual[start..], STRIDE, block);
        }
        *input = *out;
        let mut counts = [0; 4];
        for (i, block) in out.iter_mut().enumerate() {
            if zero_mask & (1 << i) == 0 {
                counts[i] = self.h264_quantize_8x8(block, q);
            }
        }
        counts
    }

    /// H.264 transform and quantisation of one 4:2:0 chroma component's 8x8
    /// residual (at `stride`): the four 4x4 forward transforms, the 2x2
    /// Hadamard of their DCs quantised as [`Self::h264_quantize_dc`], and the
    /// AC levels in `ac` (raster blocks, position 0 zero) quantised as
    /// [`Self::h264_quantize_4x4`]. Returns the DC levels and the number of
    /// non-zero AC levels.
    ///
    /// # Panics
    ///
    /// If `residual` does not cover 8x8 samples at `stride`.
    pub fn h264_forward_quantize_chroma(
        &self,
        residual: &[i16],
        stride: usize,
        q: &H264Quantizer,
        ac: &mut [[i16; 16]; 4],
    ) -> ([i16; 4], u32) {
        check_square_i16(8, residual.len(), stride);
        // SAFETY: the 8x8 block is checked above; the table matches a
        // supported ISA.
        unsafe { (self.codec_txfm.h264_forward_quantize_chroma)(residual, stride, q, ac) }
    }

    /// Subtract a raster-packed 4x4 predictor and transform the difference.
    ///
    /// # Panics
    /// If the source view is smaller than 4x4.
    pub fn h264_forward_4x4_pixels(
        &self,
        src: &PlaneView<'_>,
        pred: &[u8; 16],
        out: &mut [i16; 16],
    ) {
        #[cfg(target_arch = "x86_64")]
        if matches!(self.isa, Isa::Avx2 | Isa::Avx512) {
            assert!(
                src.width() >= 4 && src.height() >= 4,
                "short H.264 4x4 source"
            );
            // SAFETY: the source region and the ISA are checked above.
            unsafe { crate::codec_txfm::avx2_h264::h264_forward_4x4_pixels(src, pred, out) };
            return;
        }
        #[cfg(target_arch = "aarch64")]
        if self.isa.has_neon() {
            assert!(
                src.width() >= 4 && src.height() >= 4,
                "short H.264 4x4 source"
            );
            // SAFETY: the source region and the ISA are checked above.
            unsafe { crate::codec_txfm::neon::h264_forward_4x4_pixels(src, pred, out) };
            return;
        }
        self.h264_forward_4x4_pixels_split(src, pred, out);
    }

    /// Keep the fallback's residual scratch out of the fused path's frame.
    #[inline(never)]
    fn h264_forward_4x4_pixels_split(
        &self,
        src: &PlaneView<'_>,
        pred: &[u8; 16],
        out: &mut [i16; 16],
    ) {
        let size = BlockSize::new(4, 4).expect("valid H.264 transform size");
        let pred = PlaneView::new(pred, 4, 4, 4).expect("4x4 predictor");
        let mut residual = [0_i16; 16];
        self.residual(size, src, &pred, &mut residual, 4);
        self.h264_forward_4x4(&residual, 4, 1, core::slice::from_mut(out));
    }

    /// Transform the sixteen raster-order 4x4 blocks of a luma macroblock.
    ///
    /// # Panics
    /// If either pixel view is smaller than 16x16.
    pub fn h264_forward_luma_pixels(
        &self,
        src: &PlaneView<'_>,
        pred: &PlaneView<'_>,
        out: &mut [[i16; 16]; 16],
    ) {
        let size = BlockSize::new(16, 16).expect("valid H.264 macroblock size");
        check_covers(size, src, "source");
        check_covers(size, pred, "prediction");
        #[cfg(target_arch = "x86_64")]
        if matches!(self.isa, Isa::Avx2 | Isa::Avx512) {
            // SAFETY: both pixel regions and the ISA are checked.
            unsafe { crate::codec_txfm::avx2_h264::h264_forward_luma_pixels(src, pred, out) };
            return;
        }
        #[cfg(target_arch = "aarch64")]
        if self.isa.has_neon() {
            // SAFETY: both pixel regions and the ISA are checked.
            unsafe { crate::codec_txfm::neon::h264_forward_luma_pixels(src, pred, out) };
            return;
        }
        self.h264_forward_luma_split(src, pred, out);
    }

    /// Keep the portable residual scratch out of the fused call frame.
    #[inline(never)]
    fn h264_forward_luma_split(
        &self,
        src: &PlaneView<'_>,
        pred: &PlaneView<'_>,
        out: &mut [[i16; 16]; 16],
    ) {
        let size = BlockSize::new(16, 16).expect("valid H.264 macroblock size");
        let mut residual = [0; 16 * 16];
        self.residual(size, src, pred, &mut residual, 16);
        self.h264_forward_4x4(&residual, 16, 4, out);
    }

    /// Transform the four raster-order 4x4 blocks of an 8x8 pixel
    /// difference. The split residual and transform fallback uses the first
    /// 64 entries of `scratch`.
    ///
    /// # Panics
    /// If either view is smaller than 8x8 or the fallback scratch is short.
    pub fn h264_forward_chroma_pixels(
        &self,
        src: &PlaneView<'_>,
        pred: &PlaneView<'_>,
        scratch: &mut [i16],
        out: &mut [[i16; 16]; 4],
    ) {
        let size = BlockSize::new(8, 8).expect("valid H.264 chroma block");
        #[cfg(target_arch = "x86_64")]
        if matches!(self.isa, Isa::Avx2 | Isa::Avx512) {
            check_covers(size, src, "source");
            check_covers(size, pred, "prediction");
            // SAFETY: both pixel regions and AVX2 support are checked.
            unsafe { crate::codec_txfm::avx2_h264::h264_forward_chroma_pixels(src, pred, out) };
            return;
        }
        #[cfg(target_arch = "aarch64")]
        if self.isa.has_neon() {
            check_covers(size, src, "source");
            check_covers(size, pred, "prediction");
            // SAFETY: both pixel regions and the ISA are checked above.
            unsafe { crate::codec_txfm::neon::h264_forward_chroma_pixels(src, pred, out) };
            return;
        }
        self.residual(size, src, pred, scratch, 8);
        self.h264_forward_4x4(scratch, 8, 2, out);
    }

    /// Transform and quantise the 8x8 difference of two pixel views, with
    /// the outputs of [`Self::h264_forward_quantize_chroma`]. The split
    /// residual and transform fallback uses the first 64 entries of `scratch`.
    ///
    /// # Panics
    /// If either view is smaller than 8x8 or the fallback scratch is short.
    pub fn h264_forward_quantize_chroma_pixels(
        &self,
        src: &PlaneView<'_>,
        pred: &PlaneView<'_>,
        scratch: &mut [i16],
        q: &H264Quantizer,
        ac: &mut [[i16; 16]; 4],
    ) -> ([i16; 4], u32) {
        let size = BlockSize::new(8, 8).expect("valid H.264 chroma block");
        #[cfg(target_arch = "x86_64")]
        if self.isa == Isa::Avx512 {
            check_covers(size, src, "source");
            check_covers(size, pred, "prediction");
            // SAFETY: both pixel regions and AVX-512 support are checked.
            return unsafe {
                crate::codec_txfm::avx512_h264::h264_forward_quantize_chroma_pixels(
                    src, pred, q, ac,
                )
            };
        }
        #[cfg(target_arch = "x86_64")]
        if self.isa == Isa::Avx2 {
            check_covers(size, src, "source");
            check_covers(size, pred, "prediction");
            // SAFETY: both pixel regions and AVX2 support are checked.
            return unsafe {
                crate::codec_txfm::avx2_h264::h264_forward_quantize_chroma_pixels(src, pred, q, ac)
            };
        }
        #[cfg(target_arch = "aarch64")]
        if self.isa.has_neon() {
            check_covers(size, src, "source");
            check_covers(size, pred, "prediction");
            // SAFETY: both pixel regions and the ISA are checked above.
            return unsafe {
                crate::codec_txfm::neon::h264_forward_quantize_chroma_pixels(src, pred, q, ac)
            };
        }
        self.residual(size, src, pred, scratch, 8);
        self.h264_forward_quantize_chroma(scratch, 8, q, ac)
    }

    /// H.264 scaling of 4x4 blocks (§8.5.12.1, flat weights), every
    /// position, saturated into 16 bits as our decoder clamps them;
    /// Intra16x16 and chroma callers replace position 0 with the separately
    /// scaled DC.
    ///
    /// # Panics
    ///
    /// If `out` is shorter than `levels`.
    pub fn h264_dequantize_4x4(
        &self,
        levels: &[[i16; 16]],
        q: &H264Quantizer,
        out: &mut [[i16; 16]],
    ) {
        assert!(out.len() >= levels.len(), "fewer output blocks than input");
        let shift = q.per as i32 - 4;
        // SAFETY: as for `hevc_forward`.
        unsafe {
            (self.codec_txfm.h264_dequantize)(
                levels.as_flattened(),
                &LEVEL_SCALE_4X4[q.rem],
                shift,
                &mut out.as_flattened_mut()[..16 * levels.len()],
            );
        }
    }

    /// Intra16x16 luma DC: inverse Hadamard (in 32 bits: its sums exceed
    /// 16), then scaling (§8.5.10), saturated into 16 bits as our decoder
    /// clamps the scaled values.
    #[must_use]
    pub fn h264_dequantize_luma_dc(&self, levels: &[i16; 16], q: &H264Quantizer) -> [i16; 16] {
        let f = self.h264_hadamard_4x4(&levels.map(i32::from));
        let ls = LEVEL_SCALE_4X4[q.rem][0];
        f.map(|v| saturate_i16(h264_scale_level(v, ls, q.per as i32 - 6)))
    }

    /// 4:2:0 chroma DC: inverse 2x2 transform, then scaling (§8.5.11.1–2,
    /// eq. 8-330), saturated into 16 bits as our decoder clamps the scaled
    /// values. Four values: plain scalar code on every ISA.
    #[must_use]
    pub fn h264_dequantize_chroma_dc(&self, levels: &[i16; 4], q: &H264Quantizer) -> [i16; 4] {
        let c = levels.map(i32::from);
        let f = [
            c[0] + c[1] + c[2] + c[3],
            c[0] - c[1] + c[2] - c[3],
            c[0] + c[1] - c[2] - c[3],
            c[0] - c[1] - c[2] + c[3],
        ];
        let scale = LEVEL_SCALE_4X4[q.rem][0];
        f.map(|v| saturate_i16(((v * scale) << q.per) >> 5))
    }

    /// H.264 reconstruction of the 4x4 blocks of a region in place: each
    /// block of `levels` (raster order, `blocks_wide` per row of blocks) is
    /// scaled (§8.5.12.1, flat weights), its position 0 replaced by `dc[b]`
    /// (Intra16x16 and chroma DCs, scaled by
    /// [`Self::h264_dequantize_luma_dc`] / [`Self::h264_dequantize_chroma_dc`])
    /// when `dc` is given, inverse transformed (§8.5.12.2) and added to
    /// `dst`, which holds the prediction, clamped to 8 bits. Blocks without
    /// levels are left as they are, DC-only blocks get their constant
    /// inverse without a transform: the result is that of
    /// [`Self::h264_dequantize_4x4`], [`Self::h264_inverse_4x4`] and
    /// [`Self::add_residual`].
    ///
    /// # Panics
    ///
    /// If `blocks_wide` is 0 or does not divide `levels.len()`, `dc` is
    /// shorter than `levels`, or `dst` does not cover the region.
    pub fn h264_add_inverse_4x4(
        &self,
        levels: &[[i16; 16]],
        dc: Option<&[i16]>,
        q: &H264Quantizer,
        blocks_wide: usize,
        dst: &mut PlaneViewMut<'_>,
    ) {
        assert!(
            blocks_wide > 0 && levels.len().is_multiple_of(blocks_wide),
            "{} blocks are not rows of {blocks_wide}",
            levels.len()
        );
        let dc = dc.unwrap_or(&[]);
        assert!(
            dc.is_empty() || dc.len() >= levels.len(),
            "fewer DCs than blocks"
        );
        let (w, h) = (4 * blocks_wide, 4 * (levels.len() / blocks_wide));
        assert!(
            dst.width() >= w && dst.height() >= h,
            "destination smaller than {w}x{h}"
        );
        let stride = dst.stride();
        let scale = (&LEVEL_SCALE_4X4[q.rem], q.per as i32 - 4);
        // SAFETY: `dst` covers the region (checked above); the table matches
        // a supported ISA.
        unsafe {
            (self.codec_txfm.h264_add_inverse_4x4)(
                levels,
                dc,
                scale,
                blocks_wide,
                dst.data_mut(),
                stride,
            );
        }
    }

    /// H.264 reconstruction of an 8x8 block in place: `levels` scaled
    /// (§8.5.13.1, flat weights) into 16 bits by
    /// [`Self::h264_dequantize_8x8`], then inverse transformed (§8.5.13.2)
    /// and added to `dst`, which holds the prediction, by the decoder's
    /// 16-bit inverse [`Self::h264_add_scaled_8x8`] (zero and DC-only
    /// blocks as there).
    ///
    /// # Panics
    ///
    /// If `dst` is smaller than 8x8.
    pub fn h264_add_inverse_8x8(
        &self,
        levels: &[i16; 64],
        q: &H264Quantizer,
        dst: &mut PlaneViewMut<'_>,
    ) {
        if let Some(add_inverse) = self.codec_txfm.h264_add_inverse_8x8 {
            assert!(
                dst.width() >= 8 && dst.height() >= 8,
                "destination smaller than 8x8"
            );
            let stride = dst.stride();
            // SAFETY: dst covers an 8x8 region and the native table is supported.
            unsafe { add_inverse(levels, q, dst.data_mut(), stride) };
            return;
        }
        let mut scaled = [0; 64];
        self.h264_dequantize_8x8(levels, q, &mut scaled);
        self.h264_add_scaled_8x8(&scaled, dst);
    }

    /// H.264 reconstruction of 4x4 blocks whose coefficients are already
    /// scaled (a decoder scales them with the active scaling matrices as it
    /// parses): each block of `coeffs` (raster order, `blocks_wide` per row
    /// of blocks) is inverse transformed (§8.5.12.2) and added to `dst`,
    /// which holds the prediction, clamped to 8 bits. Zero blocks leave
    /// their samples as they are and DC-only blocks add their constant
    /// inverse without a transform: [`Self::h264_add_inverse_4x4`] with unit
    /// scale factors, without its scaling pass.
    ///
    /// # Panics
    ///
    /// If `blocks_wide` is 0 or does not divide `coeffs.len()`, or `dst`
    /// does not cover the region.
    pub fn h264_add_scaled_4x4(
        &self,
        coeffs: &[[i16; 16]],
        blocks_wide: usize,
        dst: &mut PlaneViewMut<'_>,
    ) {
        assert!(
            blocks_wide > 0 && coeffs.len().is_multiple_of(blocks_wide),
            "{} blocks are not rows of {blocks_wide}",
            coeffs.len()
        );
        let (w, h) = (4 * blocks_wide, 4 * (coeffs.len() / blocks_wide));
        assert!(
            dst.width() >= w && dst.height() >= h,
            "destination smaller than {w}x{h}"
        );
        let stride = dst.stride();
        // SAFETY: as for `h264_add_inverse_4x4`.
        unsafe {
            (self.codec_txfm.h264_add_scaled_4x4)(coeffs, blocks_wide, dst.data_mut(), stride);
        }
    }

    /// [`Self::h264_add_scaled_4x4`] for the 16 luma 4x4 blocks of a
    /// macroblock (raster order) whose coded blocks (`coded`, bit `b` for
    /// block `b`) and blocks with AC coefficients (`ac`) the caller knows:
    /// uncoded blocks are skipped and coded ones without AC get their DC's
    /// constant inverse, without scanning the coefficients. A coded block
    /// without its `ac` bit must have zero AC coefficients.
    ///
    /// # Panics
    ///
    /// If `dst` is smaller than 16x16.
    pub fn h264_add_scaled_mb(
        &self,
        coeffs: &[[i16; 16]; 16],
        coded: u16,
        ac: u16,
        dst: &mut PlaneViewMut<'_>,
    ) {
        assert!(
            dst.width() >= 16 && dst.height() >= 16,
            "destination smaller than 16x16"
        );
        let stride = dst.stride();
        // SAFETY: as for `h264_add_inverse_4x4`.
        unsafe {
            (self.codec_txfm.h264_add_scaled_mb)(coeffs, (coded, ac), dst.data_mut(), stride);
        }
    }

    /// [`Self::h264_add_scaled_4x4`] for one 8x8 block (§8.5.13.2).
    ///
    /// # Panics
    ///
    /// If `dst` is smaller than 8x8.
    pub fn h264_add_scaled_8x8(&self, coeffs: &[i16; 64], dst: &mut PlaneViewMut<'_>) {
        assert!(
            dst.width() >= 8 && dst.height() >= 8,
            "destination smaller than 8x8"
        );
        let stride = dst.stride();
        // SAFETY: as for `h264_add_inverse_4x4`.
        unsafe {
            (self.codec_txfm.h264_add_scaled_8x8)(coeffs, dst.data_mut(), stride);
        }
    }

    /// H.264 scaling of an 8x8 block (§8.5.13.1, flat weights), saturated
    /// into 16 bits as our decoder clamps the scaled values.
    pub fn h264_dequantize_8x8(&self, levels: &[i16; 64], q: &H264Quantizer, out: &mut [i16; 64]) {
        // SAFETY: as for `hevc_forward`.
        unsafe {
            (self.codec_txfm.h264_dequantize)(levels, q.level_scale_8x8(), q.per as i32 - 6, out);
        }
    }
}
