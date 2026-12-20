//! [`Dsp`] AV1-family transforms and quantization: AV1 forward and inverse
//! transforms (DCT fast paths, the dav1d-model inverse, WHT), AV1
//! quantization, AV2 transforms, and VP9's inverse transforms and quantizer.

use super::{Dsp, check_coeffs, check_square_i16};
use crate::cpu::Isa;
use crate::txfm;
use crate::txfm::av1_inverse::{Av1TxSize, Av1TxType};
use crate::txfm::av2::Av2TxSize;
use crate::txfm::av2::typed::Av2TxType;
use crate::txfm::{Av1Quantizer, DctSize};
use nc_common::{BitDepth, PlaneViewMut};

impl Dsp {
    /// [`Self::vp9_inverse_transform`] added to the prediction in the
    /// block at the start of `dst` (rows `dst_stride` apart), clipped to 8
    /// bits; `log2` 2..=5 (4x4 to 32x32). The free `vp9_inverse_add` is the
    /// scalar oracle of 8x8 and larger. `nonzero`
    /// is `(rows, columns)`: every coefficient at or past row `rows` or
    /// column `columns` must be zero (the decoder knows where its tokens
    /// went). The kernels pick their zero-region variant from it: DC only,
    /// a top-left 4x4/8x8/16x16 corner, or the whole block (libvpx's eob
    /// classes).
    ///
    /// # Panics
    ///
    /// As [`Self::vp9_inverse_transform`], if a coefficient outside the
    /// extent is nonzero (debug builds), or if `dst` is too small.
    // Keep the checked dispatch outside the decoder's reconstruction loop.
    #[inline(never)]
    pub fn vp9_inverse_add(
        &self,
        log2: u8,
        (columns, rows): (crate::Vp9Pass, crate::Vp9Pass),
        input: &[i16],
        nonzero: (usize, usize),
        (dst, dst_stride): (&mut [u8], usize),
    ) {
        assert!((2..=5).contains(&log2), "VP9 transform size outside 4..=32");
        assert!(
            log2 != 5 || (columns == crate::Vp9Pass::Dct && rows == crate::Vp9Pass::Dct),
            "VP9 32-point ADST is unsupported"
        );
        let side = 1_usize << log2;
        let input = &input[..side * side];
        debug_assert!(
            input
                .iter()
                .enumerate()
                .all(|(i, &c)| c == 0 || (i / side < nonzero.0 && i % side < nonzero.1))
        );
        assert!(
            dst_stride >= side
                && (side - 1)
                    .checked_mul(dst_stride)
                    .and_then(|last| last.checked_add(side))
                    .is_some_and(|end| end <= dst.len())
        );
        // SAFETY: the table matches the checked CPU ISA; the slices cover the
        // validated transform and destination block.
        unsafe {
            if log2 == 2 {
                (self.vp9_inverse_add4)(
                    columns,
                    rows,
                    input.first_chunk().expect("checked 4x4 coefficients"),
                    nonzero,
                    dst,
                    dst_stride,
                );
            } else {
                (self.vp9_inverse_add)(log2, columns, rows, input, nonzero, dst, dst_stride);
            }
        }
    }

    /// VP9 inverse DCT/ADST with normative i16 stage wrapping. Inputs
    /// (16-bit dequantized coefficients, §8.6.2) and outputs (residuals)
    /// are packed raster blocks; `log2` is 3..=5, with DCT only at 5.
    /// The free `vp9_inverse_transform` function remains the scalar oracle.
    ///
    /// # Panics
    /// If the size/pass combination is invalid or either slice is too short.
    pub fn vp9_inverse_transform(
        &self,
        log2: u8,
        columns: crate::Vp9Pass,
        rows: crate::Vp9Pass,
        input: &[i16],
        output: &mut [i16],
    ) {
        assert!((3..=5).contains(&log2), "VP9 transform size outside 8..=32");
        assert!(
            log2 != 5 || (columns == crate::Vp9Pass::Dct && rows == crate::Vp9Pass::Dct),
            "VP9 32-point ADST is unsupported"
        );
        let samples = 1_usize << (2 * log2);
        let input = &input[..samples];
        let output = &mut output[..samples];
        // SAFETY: the table matches the checked CPU ISA; both slices cover
        // the validated transform and every stage uses its specified wrap.
        unsafe {
            (self.vp9_inverse)(log2, columns, rows, input, output);
        }
    }
}

impl Dsp {
    /// AV1 forward 2-D `DCT_DCT` (libaom `fwd_txfm2d`) of the `n`x`n`
    /// residual at `residual` (row-major, `stride`), into `out` in libaom's
    /// column-major coefficient layout (`txfm` module docs), each
    /// coefficient in 16 bits. Residuals must be differences of 8-bit
    /// samples (`|r| <= 255`; the coefficients then fit `i16` exactly);
    /// larger values give unspecified (but memory-safe) results.
    ///
    /// # Panics
    ///
    /// If `stride < n`, `residual` does not cover `n` rows, or
    /// `out.len() < n * n`.
    pub fn av1_forward_dct(&self, size: DctSize, residual: &[i16], stride: usize, out: &mut [i16]) {
        let n = size.side();
        assert!(
            crate::bounds::covers_rect(residual.len(), stride, n, n),
            "residual of {} values at stride {stride} does not cover {n}x{n}",
            residual.len()
        );
        assert!(
            out.len() >= n * n,
            "{} coefficients for a {n}x{n} block",
            out.len()
        );
        // SAFETY: the table matches a supported ISA and the slices cover
        // every residual row and the coefficient block.
        unsafe { (self.txfm.forward_dct[size as usize])(residual, stride, out) }
    }

    /// Low-frequency forward DCT of the `side`x`side` residual (16, 32 or
    /// 64; row-major at `stride`) into column-major `out` of the coded
    /// square (`side`², 32² for 64): the [`crate::av1_low_keep`] lowest
    /// frequencies per dimension, as [`Self::av1_forward_dct`] (or
    /// [`Self::av1_forward_dct_64`]) computes them, and zeros elsewhere. An
    /// encoder-side approximation: the decoder inverts what was coded.
    ///
    /// # Panics
    ///
    /// If `side` is not 16, 32 or 64, or the slices do not cover the block.
    pub fn av1_forward_dct_low(
        &self,
        side: usize,
        residual: &[i16],
        stride: usize,
        out: &mut [i16],
    ) {
        let index = match side {
            16 => 0,
            32 => 1,
            64 => 2,
            _ => panic!("low-frequency forward of a {side}x{side} block"),
        };
        let coded = side.min(32);
        assert!(
            crate::bounds::covers_rect(residual.len(), stride, side, side)
                && out.len() >= coded * coded,
            "AV1 forward DCT slices do not cover {side}x{side}"
        );
        if let Some(low) = self.txfm.forward_dct_low[index] {
            // SAFETY: the table matches a supported ISA; the slices cover
            // the block (checked above).
            unsafe { low(residual, stride, out) };
            return;
        }
        match DctSize::from_side(side) {
            Some(size) => self.av1_forward_dct(size, residual, stride, out),
            None => self.av1_forward_dct_64(residual, stride, out),
        }
        zero_high_frequencies(&mut out[..coded * coded], coded, crate::av1_low_keep(side));
    }

    /// [`Self::av1_forward_dct_raster`] of a 16x16 or 32x32 block with a
    /// proven-zero test between the passes: false (leaving `out` untouched)
    /// when every coefficient provably has magnitude at most `zero_limit`
    /// (each row output is at most its input line's L1 norm plus the row
    /// graph's rounding), else true with the exact raster coefficients.
    ///
    /// # Panics
    ///
    /// If `size` is not 16 or 32, or the slices do not cover the block.
    pub fn av1_forward_dct_raster_unless_zero(
        &self,
        size: DctSize,
        residual: &[i16],
        stride: usize,
        zero_limit: u32,
        out: &mut [i16],
    ) -> bool {
        let index = match size {
            DctSize::N16 => 0,
            DctSize::N32 => 1,
            _ => panic!("bounded forward of {size:?}"),
        };
        let n = size.side();
        assert!(
            crate::bounds::covers_rect(residual.len(), stride, n, n) && out.len() >= n * n,
            "AV1 forward DCT slices do not cover {n}x{n}"
        );
        // SAFETY: the table matches a supported ISA; the slices cover the
        // block (checked above).
        unsafe { (self.txfm.forward_dct_raster_bounded[index])(residual, stride, zero_limit, out) }
    }

    /// [`Self::av1_forward_dct_low`] of a 16x16 or 32x32 block with raster
    /// coefficients (as [`Self::av1_forward_dct_raster`]; VP9).
    ///
    /// # Panics
    ///
    /// If `side` is not 16 or 32, or the slices do not cover the block.
    pub fn av1_forward_dct_raster_low(
        &self,
        side: usize,
        residual: &[i16],
        stride: usize,
        out: &mut [i16],
    ) {
        let (index, size) = match side {
            16 => (0, DctSize::N16),
            32 => (1, DctSize::N32),
            _ => panic!("raster low-frequency forward of a {side}x{side} block"),
        };
        assert!(
            crate::bounds::covers_rect(residual.len(), stride, side, side)
                && out.len() >= side * side,
            "AV1 forward DCT slices do not cover {side}x{side}"
        );
        if let Some(low) = self.txfm.forward_dct_raster_low[index] {
            // SAFETY: the table matches a supported ISA; the slices cover
            // the block (checked above).
            unsafe { low(residual, stride, out) };
            return;
        }
        self.av1_forward_dct_raster(size, residual, stride, out);
        zero_high_frequencies(&mut out[..side * side], side, crate::av1_low_keep(side));
    }

    /// [`Self::av1_forward_dct`] with raster (row-major) coefficients, the
    /// layout VP9 uses.
    ///
    /// # Panics
    ///
    /// As [`Self::av1_forward_dct`].
    pub fn av1_forward_dct_raster(
        &self,
        size: DctSize,
        residual: &[i16],
        stride: usize,
        out: &mut [i16],
    ) {
        let n = size.side();
        assert!(
            crate::bounds::covers_rect(residual.len(), stride, n, n) && out.len() >= n * n,
            "AV1 forward DCT slices do not cover {n}x{n}"
        );
        // SAFETY: the table matches a supported ISA; the slices cover the
        // block (as `av1_forward_dct`).
        unsafe { (self.txfm.forward_dct_raster[size as usize])(residual, stride, out) }
    }

    /// AV1 inverse 2-D `DCT_DCT` of `coeffs` (dequantised, 16-bit as AV1
    /// §7.12.3 clamps them, libaom layout), added to the prediction in the
    /// top-left `n`x`n` of `dst` with 8-bit clipping; bit-exact with AV1
    /// §7.13.3.
    ///
    /// # Panics
    ///
    /// If `coeffs.len() < n * n` or `dst` is smaller than `n`x`n`.
    pub fn av1_inverse_dct_add(&self, size: DctSize, coeffs: &[i16], dst: &mut PlaneViewMut<'_>) {
        let n = size.side();
        assert!(
            coeffs.len() >= n * n,
            "{} coefficients for a {n}x{n} block",
            coeffs.len()
        );
        assert!(
            dst.width() >= n && dst.height() >= n,
            "destination {}x{} is smaller than {n}x{n}",
            dst.width(),
            dst.height()
        );
        let stride = dst.stride();
        // SAFETY: as for `av1_forward_dct`.
        unsafe { (self.txfm.inverse_dct_add[size as usize])(coeffs, dst.data_mut(), stride) }
    }

    /// AV1 inverse transform of any size and type (AV1 §7.13.3), added to
    /// the prediction in the top-left `width`x`height` of `dst` with 8-bit
    /// clipping; bit-exact with libaom `inv_txfm2d_add_c` (`av1_inverse`
    /// module docs).
    ///
    /// `coeffs` holds the coded area column-major (coefficient (row `r`,
    /// column `c`) at `c * tx.coded_height() + r`) and `eob` is the
    /// end-of-block of the scan (0 adds nothing). Square `DCT_DCT` runs the
    /// tuned DCT kernels, using `eob` to pick the EOB-sparse 16/32/64 graphs.
    ///
    /// # Panics
    ///
    /// If `kind` does not fit `tx` ([`Av1TxType::fits`]), `coeffs` is
    /// shorter than `tx.coded_area()` or `dst` is smaller than the block.
    pub fn av1_inverse_add(
        &self,
        tx: Av1TxSize,
        kind: Av1TxType,
        coeffs: &[i32],
        eob: usize,
        dst: &mut PlaneViewMut<'_>,
    ) {
        assert!(kind.fits(tx), "{kind:?} is not defined for {tx:?}");
        let (width, height) = (tx.width(), tx.height());
        assert!(
            coeffs.len() >= tx.coded_area(),
            "{} coefficients for a {width}x{height} transform",
            coeffs.len()
        );
        assert!(
            dst.width() >= width && dst.height() >= height,
            "destination {}x{} is smaller than {width}x{height}",
            dst.width(),
            dst.height()
        );
        if eob == 0 {
            return;
        }
        if kind == Av1TxType::DctDct && eob == 1 {
            let stride = dst.stride();
            // SAFETY: supported ISA and validated destination; DC is clamped
            // identically to the full graph before either transform pass.
            unsafe { (self.av1_inverse.dc)(tx, coeffs[0], dst.data_mut(), stride) };
            return;
        }
        if kind == Av1TxType::Idtx && eob == 1 {
            let res =
                crate::txfm::av1_inverse::generic::idtx_dc_residual(tx, coeffs[0], BitDepth::EIGHT);
            let p0 = &mut dst.data_mut()[0];
            *p0 = (i32::from(*p0) + res).clamp(0, 255) as u8;
            return;
        }
        // Preserve the tuned square kernels, especially the guarded narrow
        // NEON/SIMD128 graphs. Replacing them with the generic sparse graph
        // is not uniformly faster (AVX2 8x8 measured +11% instructions).
        // They take 16-bit coefficients: saturating here is exact, as the
        // inverse's first step clamps its input to 16 bits (§7.13.3).
        if kind == Av1TxType::DctDct && width == height {
            let mut narrow = [0_i16; AV1_MAX_CODED_AREA];
            let narrow = &mut narrow[..tx.coded_area()];
            for (n, &c) in narrow.iter_mut().zip(coeffs) {
                *n = crate::simd::saturate_i16(c);
            }
            match DctSize::from_side(width) {
                Some(size) if width <= 8 => self.av1_inverse_dct_add(size, narrow, dst),
                // 16x16 with eob <= 36 runs the low-8 graph: half the row
                // transforms and half the inputs of each 1-D transform.
                _ => self.av1_inverse_dct_add_sparse(
                    width,
                    narrow,
                    crate::txfm::av1_inverse::av1_dct_nonzero_side(eob).min(width),
                    dst,
                ),
            }
            return;
        }
        // Four-high SIMD transforms cannot omit a lane group. Full-EOB
        // transforms also need no scan-bound calculation.
        let nonzero_rows = if height == 4 || eob >= tx.coded_area() {
            tx.coded_height()
        } else {
            crate::txfm::av1_inverse::av1_inverse_nonzero_rows(tx, kind, eob)
        };
        let index = tx.index().expect("valid size (checked by fits)");
        let (vertical, horizontal) = kind.kernels();
        let stride = dst.stride();
        // SAFETY: the table was built for this CPU's ISA (`with_isa`); the
        // lengths were checked above (the kernels also index with checks).
        unsafe {
            (self.av1_inverse.add[index])(
                vertical,
                horizontal,
                coeffs,
                nonzero_rows,
                dst.data_mut(),
                stride,
            );
        }
    }

    /// [`Dsp::av1_inverse_add`] on 16-bit coefficients, the 8-bit decoder's
    /// storage (§7.12.3 clamps dequantised values to `BitDepth + 8` bits).
    /// The coefficients may be zeroed. `eob` must cover every nonzero
    /// coefficient of the scan (as decoded), since the kernels skip by it.
    ///
    /// Where [`Dsp::av1_inverse_i16_is_dav1d`] (NEON), dav1d's assembly runs
    /// it: equal to libaom on every conformant block (§7.13.3), dav1d's
    /// 16-bit saturation otherwise ([`av1_inverse_add_i16_dav1d_reference`]).
    /// Elsewhere it equals [`Dsp::av1_inverse_add`] for the same values.
    ///
    /// # Panics
    ///
    /// As [`Dsp::av1_inverse_add`].
    pub fn av1_inverse_add_i16(
        &self,
        tx: Av1TxSize,
        kind: Av1TxType,
        coeffs: &mut [i16],
        eob: usize,
        dst: &mut PlaneViewMut<'_>,
    ) {
        assert!(kind.fits(tx), "{kind:?} is not defined for {tx:?}");
        let (width, height) = (tx.width(), tx.height());
        assert!(
            coeffs.len() >= tx.coded_area(),
            "{} coefficients for a {width}x{height} transform",
            coeffs.len()
        );
        assert!(
            dst.width() >= width && dst.height() >= height,
            "destination {}x{} is smaller than {width}x{height}",
            dst.width(),
            dst.height()
        );
        if eob == 0 {
            return;
        }
        let stride = dst.stride();
        let index = tx.index().expect("valid size (checked by fits)");
        // Only AArch64 tables hold direct functions: elsewhere the lookup
        // is not compiled (it ran for every block).
        #[cfg(target_arch = "aarch64")]
        if let Some(direct) = self.av1_inverse.direct_i16[index][kind as usize] {
            let last = i32::try_from(eob.min(tx.coded_area()) - 1).expect("at most 1024");
            // SAFETY: the table holds dav1d's NEON functions only on AArch64
            // NEON. Their contract: `dst` addresses `height` rows of `width`
            // writable bytes at `stride` (checked above for the view),
            // `coeffs` holds the coded area column-major and is read and
            // zeroed only inside it (length checked above; NEON loads need
            // no alignment), and `last` is a scan index inside the area.
            unsafe {
                direct(
                    dst.data_mut().as_mut_ptr(),
                    stride as isize,
                    coeffs.as_mut_ptr(),
                    last,
                );
            }
            return;
        }
        if kind == Av1TxType::DctDct && eob == 1 {
            // SAFETY: supported ISA and validated destination; DC is clamped
            // identically to the full graph before either transform pass.
            unsafe { (self.av1_inverse.dc)(tx, i32::from(coeffs[0]), dst.data_mut(), stride) };
            return;
        }
        if kind == Av1TxType::Idtx && eob == 1 {
            let res = crate::txfm::av1_inverse::generic::idtx_dc_residual(
                tx,
                i32::from(coeffs[0]),
                BitDepth::EIGHT,
            );
            let p0 = &mut dst.data_mut()[0];
            *p0 = (i32::from(*p0) + res).clamp(0, 255) as u8;
            return;
        }
        // A square DCT_DCT passes the side of its nonzero low square (the
        // table's contract), other transforms their nonzero rows.
        let nonzero_rows = if kind == Av1TxType::DctDct && width == height {
            if cfg!(target_arch = "x86_64") && width == 8 {
                #[cfg(target_arch = "x86_64")]
                if eob <= 10
                    && let Some(sparse) = self.av1_inverse.dct8_low4
                {
                    // SAFETY: the first ten diagonal positions have
                    // row + col < 4. The table and views were checked above.
                    unsafe { sparse(coeffs, dst.data_mut(), stride) };
                    return;
                }
                8
            } else {
                crate::txfm::av1_inverse::av1_dct_nonzero_side(eob).min(tx.coded_height())
            }
        } else if height == 4 || eob >= tx.coded_area() {
            tx.coded_height()
        } else {
            crate::txfm::av1_inverse::av1_inverse_nonzero_rows(tx, kind, eob)
        };
        let (vertical, horizontal) = kind.kernels();
        // SAFETY: the table was built for this CPU's ISA (`with_isa`); the
        // lengths were checked above (the kernels also index with checks).
        unsafe {
            (self.av1_inverse.add_i16[index])(
                vertical,
                horizontal,
                coeffs,
                nonzero_rows,
                dst.data_mut(),
                stride,
            );
        }
    }

    /// Whether [`Dsp::av1_inverse_add_i16`] runs dav1d's assembly for `kind`
    /// at `tx` (so [`av1_inverse_add_i16_dav1d_reference`] is its
    /// reference).
    #[must_use]
    pub fn av1_inverse_i16_is_dav1d(&self, tx: Av1TxSize, kind: Av1TxType) -> bool {
        tx.index()
            .is_some_and(|index| self.av1_inverse.direct_i16[index][kind as usize].is_some())
    }

    /// AV1 lossless inverse 4x4 Walsh–Hadamard transform (§7.13.2.10) of
    /// column-major `coeffs` (as [`Self::av1_inverse_add`]), added to the
    /// top-left 4x4 of `dst` with 8-bit clipping. Coefficients are
    /// dequantised values (16 bits, §7.12.3).
    ///
    /// # Panics
    ///
    /// If `dst` is smaller than 4x4.
    pub fn av1_inverse_wht_add(&self, coeffs: &[i32; 16], dst: &mut PlaneViewMut<'_>) {
        assert!(
            dst.width() >= 4 && dst.height() >= 4,
            "WHT destination below 4x4"
        );
        crate::txfm::av1_inverse::wht::inverse_wht_add(coeffs, dst, nc_common::BitDepth::EIGHT);
    }

    /// AV1 forward transform of any size and type (`av1_forward` module):
    /// the `tx.width() x tx.height()` residual (row-major at `stride`,
    /// 8-bit residuals) into the coded area of column-major `out`
    /// (coefficient (row `r`, column `c`) at `c * tx.coded_height() + r`),
    /// at libaom's scale. Square `DCT_DCT` runs the tuned DCT kernels
    /// ([`Self::av1_forward_dct`]); every other size and type dispatches to
    /// the active ISA's SIMD driver (`av1_forward_simd`) or scalar reference.
    ///
    /// # Panics
    ///
    /// If `kind` does not fit `tx` ([`Av1TxType::fits`]), `residual` does not
    /// cover the block at `stride` or `out` is shorter than
    /// `tx.coded_area()`.
    pub fn av1_forward(
        &self,
        tx: Av1TxSize,
        kind: Av1TxType,
        residual: &[i16],
        stride: usize,
        out: &mut [i16],
    ) {
        assert!(kind.fits(tx), "{kind:?} is not defined for {tx:?}");
        let (width, height) = (tx.width(), tx.height());
        assert!(
            crate::bounds::covers_rect(residual.len(), stride, width, height),
            "residual of {} values at stride {stride} does not cover {width}x{height}",
            residual.len()
        );
        assert!(
            out.len() >= tx.coded_area(),
            "{} coefficients for a {width}x{height} transform",
            out.len()
        );
        if kind == Av1TxType::DctDct && width == height {
            match DctSize::from_side(width) {
                Some(size) => self.av1_forward_dct(size, residual, stride, out),
                None => self.av1_forward_dct_64(residual, stride, out),
            }
            return;
        }
        // SAFETY: `self.av1_forward` was chosen for `self.isa` (verified on
        // the CPU), `kind.fits(tx)` holds, and the slices cover the block.
        unsafe { (self.av1_forward)(tx, kind, residual, stride, out) };
    }

    /// AV1 forward 64x64 `DCT_DCT` of `residual` (row-major at `stride`),
    /// keeping the top-left 32x32 coefficients, column-major, in
    /// `out[..1024]` (libaom `fwd_txfm2d_c` with `TX_64X64`).
    ///
    /// # Panics
    ///
    /// If `residual` does not cover 64x64 at `stride` or `out` is shorter
    /// than 1024.
    pub fn av1_forward_dct_64(&self, residual: &[i16], stride: usize, out: &mut [i16]) {
        assert!(
            crate::bounds::covers_rect(residual.len(), stride, 64, 64),
            "residual of {} values at stride {stride} does not cover 64x64",
            residual.len()
        );
        assert!(out.len() >= 32 * 32, "{} coefficients for 32x32", out.len());
        // SAFETY: as for `av1_forward_dct`.
        unsafe { (self.txfm.forward_dct_64)(residual, stride, out) }
    }

    /// AV1 inverse 64x64 `DCT_DCT` of the top-left 32x32 column-major
    /// 16-bit `coeffs` (the rest zero), added to the prediction in the
    /// top-left 64x64 of `dst` with 8-bit clipping; bit-exact with AV1
    /// §7.13.3.
    ///
    /// # Panics
    ///
    /// If `coeffs` is shorter than 1024 or `dst` smaller than 64x64.
    pub fn av1_inverse_dct_add_64(&self, coeffs: &[i16], dst: &mut PlaneViewMut<'_>) {
        assert!(
            coeffs.len() >= 32 * 32,
            "{} coefficients for 32x32",
            coeffs.len()
        );
        assert!(
            dst.width() >= 64 && dst.height() >= 64,
            "destination {}x{} is smaller than 64x64",
            dst.width(),
            dst.height()
        );
        let stride = dst.stride();
        // SAFETY: as for `av1_forward_dct`.
        unsafe { (self.txfm.inverse_dct_add_64)(coeffs, dst.data_mut(), stride) }
    }

    /// AV1 inverse `DCT_DCT` with EOB-proven structural zeros. `side` is 16,
    /// 32 or 64; `nonzero_side` is 8, 16 or 32 (at most the coded side), and
    /// coefficients outside that square must be zero. This is a semantic promise for matching the full inverse,
    /// not a memory-safety precondition: all coefficient values remain safe.
    /// Full inverse methods remain available without this promise.
    ///
    /// # Panics
    /// If sizes or buffers do not satisfy the stated transform dimensions.
    pub fn av1_inverse_dct_add_sparse(
        &self,
        side: usize,
        coeffs: &[i16],
        nonzero_side: usize,
        dst: &mut PlaneViewMut<'_>,
    ) {
        assert!(matches!(side, 16 | 32 | 64));
        let coded = side.min(crate::AV1_MAX_CODED_SIDE);
        assert!(matches!(nonzero_side, 8 | 16 | 32) && nonzero_side <= coded);
        assert!(coeffs.len() >= coded * coded && dst.width() >= side && dst.height() >= side);
        let stride = dst.stride();
        // The table starts at the 16x16: index log2(side / 16).
        let index = (side / 16).trailing_zeros() as usize;
        // SAFETY: ISA checked at table installation; dimensions validated above.
        unsafe {
            (self.txfm.inverse_dct_add_sparse[index])(coeffs, dst.data_mut(), stride, nonzero_side);
        }
    }

    /// Exact transform-domain distortion gain numerator, `sum(2*c*d-d*d)`,
    /// of 16-bit forward coefficients `original` and 16-bit dequantized
    /// values. Negative gains are retained.
    ///
    /// # Panics
    /// If slice lengths differ or exceed 1024 (or bounds fail in debug builds).
    #[must_use]
    pub fn av1_coefficient_gain(&self, original: &[i16], dequantized: &[i16]) -> i64 {
        assert_eq!(original.len(), dequantized.len());
        assert!(original.len() <= 1024, "AV1 coded coefficient extent");
        // SAFETY: ISA checked at dispatch installation; buffer lengths checked.
        unsafe { (self.txfm.coefficient_gain)(original, dequantized) }
    }

    /// AV1 quantisation of the 16-bit coefficients `coeffs` in place into
    /// 16-bit levels (`txfm` module docs; `max_level` is capped at
    /// `i16::MAX`); returns the number of non-zero levels. Coefficient 0
    /// uses the DC step.
    ///
    /// # Panics
    ///
    /// If a step is not positive.
    pub fn av1_quantize(&self, coeffs: &mut [i16], q: &Av1Quantizer) -> u32 {
        let q = txfm::QuantTerms::from(&narrow_quantizer(q));
        // SAFETY: as for `av1_forward_dct`.
        unsafe { (self.txfm.quantize)(coeffs, &q) }
    }

    /// [`Self::av1_quantize`] of `coeffs` into `out`, keeping `coeffs` (the
    /// RD paths need the unquantised coefficients): no copy first.
    ///
    /// # Panics
    ///
    /// If `out` is shorter than `coeffs` or a step is zero.
    pub fn av1_quantize_from(&self, coeffs: &[i16], q: &Av1Quantizer, out: &mut [i16]) -> u32 {
        let q = txfm::QuantTerms::from(&narrow_quantizer(q));
        assert!(
            out.len() >= coeffs.len(),
            "quantise output shorter than input"
        );
        // SAFETY: as for `av1_forward_dct`; `out` covers `coeffs`.
        unsafe { (self.txfm.quantize_from)(coeffs, &q, out) }
    }

    /// [`Self::av1_quantize_from`] on 32-bit coefficients and levels, for
    /// AV2's larger range (its 64x64 coefficients and 20-bit levels do not
    /// fit 16 bits): the same kernel with 32-bit loads and stores.
    ///
    /// # Panics
    ///
    /// If `out` is shorter than `coeffs` or a step is zero.
    pub fn av1_quantize_from_wide(&self, coeffs: &[i32], q: &Av1Quantizer, out: &mut [i32]) -> u32 {
        self.quantize_from_wide_with_dc_rounding(coeffs, q, q.rounding_q7, out)
    }

    /// Quantize 32-bit coefficients with a separate DC rounding offset.
    /// Both rounding offsets are in 1/128 of a step, in 0..128.
    ///
    /// # Panics
    ///
    /// If the output is shorter than the coefficients or a step is nonpositive.
    pub fn quantize_from_wide_with_dc_rounding(
        &self,
        coeffs: &[i32],
        q: &Av1Quantizer,
        dc_rounding_q7: i32,
        out: &mut [i32],
    ) -> u32 {
        assert!(
            q.dc_step > 0 && q.ac_step > 0,
            "quantiser steps must be positive"
        );
        assert!(
            out.len() >= coeffs.len(),
            "quantise output shorter than input"
        );
        let q = txfm::QuantTerms::with_dc_rounding(q, dc_rounding_q7);
        // SAFETY: as for `av1_forward_dct`; `out` covers `coeffs`.
        unsafe { (self.txfm.quantize_from_wide)(coeffs, &q, out) }
    }

    /// Quantize 32-bit coefficients and return the end of block. `scan`
    /// is a raster-to-scan-position-plus-one table with DC at position one.
    ///
    /// # Panics
    ///
    /// If the slices differ in length, the scan does not start with DC, or
    /// a quantizer step is nonpositive.
    pub fn quantize_wide_eob(
        &self,
        coeffs: &[i32],
        q: &Av1Quantizer,
        dc_rounding_q7: i32,
        out: &mut [i32],
        scan: &[u16],
    ) -> usize {
        assert_eq!(out.len(), coeffs.len(), "quantise output length");
        assert_eq!(scan.len(), coeffs.len(), "scan table length");
        assert!(scan.first().is_none_or(|&dc| dc == 1));
        assert!(
            q.dc_step > 0 && q.ac_step > 0,
            "quantiser steps must be positive"
        );
        let q = txfm::QuantTerms::with_dc_rounding(q, dc_rounding_q7);
        #[cfg(target_arch = "aarch64")]
        if self.isa != Isa::Scalar {
            // SAFETY: the ISA and every slice's extent were checked above.
            return unsafe { txfm::neon::quantize_wide_eob(coeffs, &q, out, scan) };
        }
        #[cfg(target_arch = "x86_64")]
        if self.isa == Isa::Avx512 && coeffs.len() >= 64 && coeffs.len().is_multiple_of(16) {
            // SAFETY: the slices hold the same whole packets and the ISA is checked.
            return unsafe { txfm::avx512_quant::quantize_wide_eob(coeffs, &q, out, scan) };
        }
        if self.isa == Isa::Scalar {
            return txfm::scalar::quantize_wide_eob(coeffs, &q, out, scan);
        }
        // SAFETY: the selected ISA is supported, and output covers input.
        let count = unsafe { (self.txfm.quantize_from_wide)(coeffs, &q, out) };
        match count {
            0 => 0,
            1 if out[0] != 0 => 1,
            _ => self.last_nonzero_wide(out, scan),
        }
    }

    /// AV1 dequantisation (AV1 §7.12.3) of `levels` into `out`, which holds
    /// the 16-bit clamped values (the inverse transform's input,
    /// [`Self::av1_inverse_add_i16`]).
    ///
    /// # Panics
    ///
    /// If `out` is shorter than `levels`.
    pub fn av1_dequantize(&self, levels: &[i16], q: &Av1Quantizer, out: &mut [i16]) {
        assert!(
            out.len() >= levels.len(),
            "dequantise output shorter than input"
        );
        // SAFETY: as for `av1_forward_dct`.
        unsafe { (self.txfm.dequantize)(levels, q, out) }
    }
}

/// AV2 (AVM v1.0.0) square transforms (`av2_txfm` module docs for the exact
/// definitions and input ranges).
impl Dsp {
    /// AV2 forward DCT (AVM's encoder scaling) of the `n`x`n` residual at
    /// `residual` (row-major, `stride`) into the coded row-major coefficients
    /// (`size.coded_area()`; a 64x64 transform keeps the top-left 32x32).
    /// Residuals must be differences of 8-bit samples (`|r| <= 255`).
    ///
    /// # Panics
    ///
    /// If `residual` does not cover `n` rows at `stride >= n`, or
    /// `out.len() < size.coded_area()`.
    pub fn av2_forward(&self, size: Av2TxSize, residual: &[i16], stride: usize, out: &mut [i32]) {
        check_square_i16(size.side(), residual.len(), stride);
        check_coeffs(size.coded_side(), out.len());
        // SAFETY: the table matches a supported ISA. The checked span covers
        // every input row and the output covers the coded square.
        unsafe { (self.av2_txfm.forward[size as usize])(residual, stride, out) }
    }

    /// AV2 normative inverse DCT (AVM `inv_txfm_c`) of the coded row-major
    /// 16-bit `coeffs` into the row-major `n`x`n` residual `out`, each
    /// sample within `-256..=255`.
    ///
    /// # Panics
    ///
    /// If `coeffs.len() < size.coded_area()` or `out.len() < n * n`.
    pub fn av2_inverse(&self, size: Av2TxSize, coeffs: &[i16], out: &mut [i16]) {
        self.av2_inverse_corner(size, coeffs, size.coded_side(), out);
    }

    /// [`Self::av2_inverse`] of coefficients that are zero in every row and
    /// column from `nonzero` on (a low-rate block's end of block bounds
    /// them), which the kernels may skip. Only the top-left square of side
    /// [`Av2TxSize::inverse_read_side`] is read: the rest of `coeffs` may
    /// hold anything.
    ///
    /// # Panics
    ///
    /// As [`Self::av2_inverse`], and if `nonzero` exceeds the coded side.
    pub fn av2_inverse_corner(
        &self,
        size: Av2TxSize,
        coeffs: &[i16],
        nonzero: usize,
        out: &mut [i16],
    ) {
        check_coeffs(size.coded_side(), coeffs.len());
        check_coeffs(size.side(), out.len());
        assert!(
            nonzero <= size.coded_side(),
            "nonzero corner beyond the coded side"
        );
        let read = size.inverse_read_side(nonzero);
        debug_assert!(
            coeffs[..size.coded_side() * read]
                .chunks_exact(size.coded_side())
                .enumerate()
                .all(|(r, row)| row[..read]
                    .iter()
                    .enumerate()
                    .all(|(k, &c)| c == 0 || (r < nonzero && k < nonzero))),
            "coefficients outside the nonzero corner"
        );
        // SAFETY: as for `av2_forward`; the corner bound only lets the
        // kernel skip rows it would compute as zeros.
        unsafe { (self.av2_txfm.inverse[size as usize])(coeffs, nonzero, out) }
    }

    /// [`Self::av2_forward`] of any transform type: `DCT_DCT` takes the DCT
    /// kernels, every other type the scalar matrix products of
    /// `txfm::av2::typed` (AVM `fwd_txfm_c`).
    ///
    /// # Panics
    ///
    /// As [`Self::av2_forward`], and if `tx_type` does not exist at `size`
    /// ([`Av2TxType::supports`]; only `DCT_DCT` exists at 64x64).
    pub fn av2_forward_typed(
        &self,
        size: Av2TxSize,
        tx_type: Av2TxType,
        residual: &[i16],
        stride: usize,
        out: &mut [i32],
    ) {
        if tx_type == Av2TxType::DCT {
            self.av2_forward(size, residual, stride, out);
        } else {
            check_square_i16(size.side(), residual.len(), stride);
            check_coeffs(size.coded_side(), out.len());
            // SAFETY: the table matches a supported ISA; `tx_type` exists at
            // `size` (which excludes 64x64) and the slices were checked above.
            unsafe { (self.av2_typed.forward[size as usize])(tx_type, residual, stride, out) }
        }
    }

    /// [`Self::av2_inverse`] of any transform type (AVM `inv_txfm_c`).
    ///
    /// # Panics
    ///
    /// As [`Self::av2_inverse`] and [`Self::av2_forward_typed`].
    pub fn av2_inverse_typed(
        &self,
        size: Av2TxSize,
        tx_type: Av2TxType,
        coeffs: &[i16],
        out: &mut [i16],
    ) {
        self.av2_inverse_typed_corner(size, tx_type, coeffs, size.coded_side(), out);
    }

    /// [`Self::av2_inverse_typed`] with a nonzero corner bound as for
    /// [`Self::av2_inverse_corner`] (only the DCT kernels use it).
    ///
    /// # Panics
    ///
    /// As [`Self::av2_inverse_typed`] and [`Self::av2_inverse_corner`].
    pub fn av2_inverse_typed_corner(
        &self,
        size: Av2TxSize,
        tx_type: Av2TxType,
        coeffs: &[i16],
        nonzero: usize,
        out: &mut [i16],
    ) {
        if tx_type == Av2TxType::DCT {
            self.av2_inverse_corner(size, coeffs, nonzero, out);
        } else {
            check_coeffs(size.coded_side(), coeffs.len());
            check_coeffs(size.side(), out.len());
            // SAFETY: as for `av2_forward_typed`.
            unsafe { (self.av2_typed.inverse[size as usize])(tx_type, coeffs, out) }
        }
    }
}

/// Check and describe an H.264 deblocking edge: `reach` samples on each
/// Zero every coefficient of the `side`x`side` block `coeffs` outside its
/// top-left `keep`x`keep` square (the same in column-major and raster order).
/// Coefficients of the largest coded AV1 transform block (32x32).
const AV1_MAX_CODED_AREA: usize = crate::AV1_MAX_CODED_SIDE * crate::AV1_MAX_CODED_SIDE;

/// `q` for 16-bit levels: positive steps (asserted) and `max_level` capped
/// at `i16::MAX`. The cap changes no level of a 16-bit coefficient: with
/// AV1's smallest step (4) and largest `log_scale` (2), `|c| << log_scale /
/// step` stays within `|c|`.
fn narrow_quantizer(q: &Av1Quantizer) -> Av1Quantizer {
    assert!(
        q.dc_step > 0 && q.ac_step > 0,
        "quantiser steps must be positive"
    );
    Av1Quantizer {
        max_level: q.max_level.min(i32::from(i16::MAX)),
        ..*q
    }
}

fn zero_high_frequencies(coeffs: &mut [i16], side: usize, keep: usize) {
    for (line, values) in coeffs.chunks_exact_mut(side).enumerate() {
        let start = if line < keep { keep } else { 0 };
        values[start..].fill(0);
    }
}

impl Dsp {
    /// VP9 quantization of the 16-bit `coefficients` into `levels`: index 0
    /// at `dc`, the rest at `ac` (`vp9_quant` module docs), by the shared
    /// quantiser of the AV1 family (`txfm` module docs). Returns whether any
    /// level is nonzero.
    ///
    /// # Panics
    ///
    /// If the slices differ in length.
    pub fn vp9_quantize(
        &self,
        coefficients: &[i16],
        dc: &crate::Vp9QuantStep,
        ac: &crate::Vp9QuantStep,
        levels: &mut [i32],
    ) -> bool {
        assert_eq!(
            coefficients.len(),
            levels.len(),
            "VP9 quantize lengths differ"
        );
        let q = crate::txfm::vp9::quant::terms(dc, ac);
        // SAFETY: the table matches the checked CPU ISA; `levels` covers
        // `coefficients`.
        unsafe { (self.txfm.quantize_from_widening)(coefficients, &q, levels) != 0 }
    }

    /// The largest magnitude `max |c|` of `coefficients` (0 when empty): the
    /// VP9 encoder's test for blocks that certainly quantize to zero.
    #[must_use]
    pub fn vp9_largest_magnitude(&self, coefficients: &[i16]) -> u32 {
        // SAFETY: the table matches the checked CPU ISA; kernels read only
        // within the slice.
        unsafe { (self.vp9_largest_magnitude)(coefficients) }
    }

    /// Whether all VP9 transform coefficients have magnitude at most `limit`.
    #[must_use]
    pub fn vp9_coefficients_within_limit(&self, coefficients: &[i16], limit: u32) -> bool {
        let limit = limit.min(u32::from(u16::MAX)) as u16;
        // SAFETY: the table matches the checked CPU ISA; the kernel reads
        // only within the slice.
        unsafe { (self.vp9_magnitude_limit)(coefficients, limit) }
    }
}

/// Whether dav1d's NEON assembly, and so its scalar model
/// ([`av1_inverse_add_i16_dav1d_reference`]), has `kind` at `tx`.
#[must_use]
pub fn av1_inverse_has_dav1d_model(tx: Av1TxSize, kind: Av1TxType) -> bool {
    crate::txfm::av1_inverse::dav1d_model::supports(tx, kind)
}

/// The scalar reference of dav1d's NEON inverse transforms (the
/// [`Dsp::av1_inverse_add_i16`] path where [`Dsp::av1_inverse_i16_is_dav1d`]):
/// the same result on every input, conformant or not, and the same
/// coefficients zeroed.
///
/// # Panics
///
/// If dav1d has no such transform, `eob` is 0, or a buffer is too small.
pub fn av1_inverse_add_i16_dav1d_reference(
    tx: Av1TxSize,
    kind: Av1TxType,
    coeffs: &mut [i16],
    eob: usize,
    dst: &mut PlaneViewMut<'_>,
) {
    assert!(dst.width() >= tx.width() && dst.height() >= tx.height());
    let stride = dst.stride();
    crate::txfm::av1_inverse::dav1d_model::inverse_add(
        tx,
        kind,
        coeffs,
        eob,
        dst.data_mut(),
        stride,
    );
}
