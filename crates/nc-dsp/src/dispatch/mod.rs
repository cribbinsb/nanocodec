//! [`Dsp`]: a per-instance table of kernel implementations behind safe methods.
//!
//! Soundness rests on two checks, both made here and nowhere else:
//!
//! 1. A table for an ISA is only built after [`Isa::is_supported`] confirms
//!    the CPU can run it ([`Dsp::with_isa`]).
//! 2. Every call validates its views against the block size before calling
//!    a kernel, which is what the kernel contract (`pixel` module docs)
//!    requires.

#![allow(unsafe_code)]

use crate::block::BlockSize;
use crate::cdef::{self, CdefFns};
use crate::convert::{self, ConvertFns};
use crate::cpu::Isa;
use crate::deblock::{self, DeblockFns};
use crate::diff::{self, DiffFns};
use crate::mc::{self, Filter, McFns};
use crate::pixel::{self, PixelFns};
use crate::sample::{self, SampleFns};
use crate::sao::{self, SaoFns};
use crate::txfm::av2::typed_lanes::Av2TypedFns;
use crate::txfm::av2::{self, Av2TxfmFns};
use crate::txfm::h26x::{self, CodecTxfmFns};
use crate::txfm::{self, TxfmFns};
use nc_common::PlaneView;

mod av1_transforms;
mod codec_transforms;
mod deblocking;
mod inter;
mod intra;
mod metrics;
mod planes;
mod post_filters;
mod residual;
pub use av1_transforms::{av1_inverse_add_i16_dav1d_reference, av1_inverse_has_dav1d_model};
pub(crate) use deblocking::{
    deblock_edge, h264_chroma_edge, hevc_edge_at, vvc_chroma_edge_at, vvc_luma_edge_at,
};
pub use inter::H264Predictor;
pub use metrics::{ScanBest, WindowVariance};
pub(crate) use post_filters::{CdefPlane, sao_offsets, sao_rect};

/// Pixel kernels for one ISA. Cheap to copy; create one per encoder or
/// decoder instance.
///
/// Not every kernel goes through this table: the AV1 symbol-decoder
/// kernels ([`crate::entropy::av1_symbol`]) run once per decoded symbol, where an
/// indirect call would cost more than they save, so they use each target's
/// baseline vector unit (SSE2, NEON, SIMD128), chosen at compile time.
#[derive(Debug, Clone, Copy)]
pub struct Dsp {
    isa: Isa,
    pixel: PixelFns,
    sample: SampleFns,
    txfm: TxfmFns,
    codec_txfm: CodecTxfmFns,
    av2_txfm: Av2TxfmFns,
    av2_typed: Av2TypedFns,
    mc: McFns,
    diff: DiffFns,
    cfl_sse: crate::intra::cfl::CflSseFns,
    constant_add: crate::constant_add::AddFn,
    end_of_block: crate::txfm::end_of_block::EobFn,
    end_of_block_wide: crate::txfm::end_of_block::WideEobFn,
    last_nonzero_wide: crate::txfm::end_of_block::WideEobFn,
    vvc_dep_quant: crate::txfm::h26x::vvc_dep_quant::DepQuantFn,
    intra_estimate: crate::intra::estimate::StatsFn,
    analysis_stats: crate::analysis_stats::StatsFn,
    copies: crate::BlockCopy,
    cdef: CdefFns,
    sao: SaoFns,
    deblock: DeblockFns,
    convert: ConvertFns,
    vp9_mc: crate::mc::vp9::simd::ConvolveFn,
    vp9_inverse: crate::txfm::vp9::inverse::Kernel,
    vp9_inverse_add: crate::txfm::vp9::inverse::AddKernel,
    vp9_inverse_add4: crate::txfm::vp9::inverse::Add4Kernel,
    av1_inverse: crate::txfm::av1_inverse::Av1InverseFns,
    av1_forward: crate::txfm::av1_forward::Av1ForwardFn,
    vp9_filter: crate::deblock::vp9_packed::FilterFn,
    vp9_line: crate::deblock::vp9_packed::LineFn,
    av2_intra: crate::intra::av2::Av2IntraFns,
    av1_filter_intra: crate::intra::av1::FilterPatchesFn,
    av1_directional: crate::intra::av1::DirectionalFn,
    av1_smooth_paeth: crate::intra::av1::SmoothPaethFn,
    vp9_largest_magnitude: crate::txfm::vp9::quant::MagnitudeFn,
    vp9_magnitude_limit: crate::txfm::vp9::quant::MagnitudeLimitFn,
    vp9_intra: crate::intra::vp9::PredictFn,
    h264_intra_4x4: crate::intra::h264::four::Kernels,
    h264_intra_8x8: crate::intra::h264::PredictFn,
    h264_intra_8x8_satd: crate::intra::h264::satd::SatdFn,
    hevc_intra: crate::intra::hevc::HevcIntraFns,
    hevc_weight: crate::mc::hevc_weight::WeightFn,
    high_precision: crate::mc::precision::HighPrecision8Fn,
    vvc_intra: crate::intra::vvc::PredictFn,
    vvc_deblock: crate::deblock::vvc::Kernels,
    vvc_alf: &'static crate::alf::Kernels,
    gram_rows: crate::gram::GramRowsFn,
    vvc_refinement: crate::mc::vvc::refinement::Kernels,
    av1_grain: crate::film_grain::kernels::Kernels,
    av1_scaled: crate::mc::av1::scaled::Kernels,
    resample: crate::resample::kernels::Kernels,
    av1_lr: crate::restoration::kernels::Kernels,
    av1_warp: crate::mc::av1::warp_kernels::WarpFn,
    av1_mask_blend: crate::mc::av1::mask_kernels::MaskBlendFn,
    pub(crate) vvc_mts: crate::txfm::h26x::vvc_mts::Kernels,
    pub(crate) vvc_tx64: crate::txfm::h26x::vvc_tx64::HalveFn,
    /// The network inference kernels (`crate::nn`).
    pub(crate) nn: crate::nn::Kernels,
    /// The `u16` kernels of [`Dsp::at`] (`crate::high_depth`).
    pub(crate) high: crate::high_depth::HighFns,
}

impl Default for Dsp {
    fn default() -> Self {
        Self::new()
    }
}

/// The samples of the largest rectangular VVC intra prediction (64x64),
/// and of the size classes below it (up to 32x8, up to 32x32).
const RECT_PREDICTION_SAMPLES: usize = 64 * 64;
const SMALL_RECT_SAMPLES: usize = 256;
const MEDIUM_RECT_SAMPLES: usize = 1024;

impl Dsp {
    /// Kernels for the fastest ISA this CPU and build support.
    /// `NC_DSP_ISA` may force `scalar`, `avx2`, `avx512`, `neon`, `sve2` or `simd128`;
    /// absent or `auto` selects the fastest supported tier. The environment
    /// is read once per table, never in a kernel. [`Self::with_isa`] ignores it.
    ///
    /// # Panics
    ///
    /// If the override is unknown or unsupported; a forced comparison must
    /// never silently measure a different ISA.
    #[must_use]
    pub fn new() -> Self {
        let isa = match std::env::var("NC_DSP_ISA") {
            Ok(value) if value == "auto" => Isa::best(),
            Ok(value) => value
                .parse()
                .expect("NC_DSP_ISA must name a DSP ISA or auto"),
            Err(std::env::VarError::NotPresent) => Isa::best(),
            Err(error) => panic!("invalid NC_DSP_ISA: {error}"),
        };
        Self::with_isa(isa).expect("requested NC_DSP_ISA is not supported by this CPU/build")
    }

    /// Kernels for a specific ISA, or `None` if it cannot run here.
    #[must_use]
    #[allow(clippy::too_many_lines, reason = "one table entry per kernel family")]
    pub fn with_isa(isa: Isa) -> Option<Self> {
        if !isa.is_supported() {
            return None;
        }
        #[cfg(target_arch = "x86_64")]
        if isa == Isa::Avx512 {
            return Self::avx512();
        }
        #[cfg(all(target_arch = "aarch64", target_os = "linux"))]
        if isa == Isa::Sve2 {
            let mut dsp = Self::with_isa(Isa::Neon)?;
            dsp.isa = isa;
            pixel::neon::install_sve2(&mut dsp.pixel);
            diff::neon::install_sve2(&mut dsp.diff);
            txfm::neon::install_sve2(&mut dsp.txfm);
            dsp.high.av1_mc = crate::mc::av1::high_mc::HighAv1McFns::for_isa(isa);
            dsp.high.vp9_mc = crate::mc::vp9::high::kernels(isa);
            dsp.high.install_sve2_mc();
            return Some(dsp);
        }
        let (pixel, sample, txfm, mc, diff) = match isa {
            Isa::Scalar => (
                pixel::scalar::pixel_fns(),
                sample::scalar::sample_fns(),
                txfm::scalar::txfm_fns(),
                mc::scalar::mc_fns(),
                diff::scalar::diff_fns(),
            ),
            #[cfg(target_arch = "x86_64")]
            // SAFETY: AVX2 support was checked just above.
            Isa::Avx2 => unsafe {
                (
                    pixel::avx2::pixel_fns(),
                    sample::avx2::sample_fns(),
                    txfm::avx2::txfm_fns(),
                    mc::avx2::mc_fns(),
                    diff::avx2::diff_fns(),
                )
            },
            #[cfg(target_arch = "aarch64")]
            Isa::Neon => (
                pixel::neon::pixel_fns(),
                sample::neon::sample_fns(),
                txfm::neon::txfm_fns(),
                mc::neon::mc_fns(),
                diff::neon::diff_fns(),
            ),
            #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
            Isa::Simd128 => (
                pixel::simd128::pixel_fns(),
                sample::simd128::sample_fns(),
                txfm::simd128::txfm_fns(),
                mc::simd128::mc_fns(),
                diff::simd128::diff_fns(),
            ),
            #[allow(unreachable_patterns)]
            _ => unreachable!("is_supported() is false for ISAs not compiled in"),
        };
        // SAFETY: support for `isa` was checked above.
        let cdef = unsafe { cdef_fns(isa) };
        // SAFETY: support for `isa` was checked above.
        let sao = unsafe { sao_fns(isa) };
        // SAFETY: support for `isa` was checked above.
        let deblock = unsafe { deblock::kernels(isa) };
        // SAFETY: support for `isa` was checked above.
        let convert = unsafe { convert_fns(isa) };
        Some(Self {
            isa,
            pixel,
            sample,
            txfm,
            codec_txfm: codec_txfm_fns(isa),
            av2_txfm: av2_txfm_fns(isa),
            av2_typed: av2_typed_fns(isa),
            mc,
            diff,
            cfl_sse: crate::intra::cfl::kernels(isa),
            constant_add: crate::constant_add::kernel(isa),
            end_of_block: crate::txfm::end_of_block::kernel(isa),
            end_of_block_wide: crate::txfm::end_of_block::wide_kernel::<true>(isa),
            last_nonzero_wide: crate::txfm::end_of_block::wide_kernel::<false>(isa),
            vvc_dep_quant: crate::txfm::h26x::vvc_dep_quant::kernel(isa),
            intra_estimate: crate::intra::estimate::kernel(isa),
            analysis_stats: crate::analysis_stats::kernel(isa),
            copies: crate::BlockCopy::with_isa(isa).expect("supported copy ISA"),
            cdef,
            sao,
            deblock,
            convert,
            vp9_filter: crate::deblock::vp9_packed::kernel(isa),
            vp9_line: crate::deblock::vp9_packed::line_kernel(isa),
            vp9_mc: crate::mc::vp9::simd::kernel(isa),
            vp9_inverse: crate::txfm::vp9::inverse::kernel(isa),
            vp9_inverse_add: crate::txfm::vp9::inverse::add_kernel(isa),
            vp9_inverse_add4: crate::txfm::vp9::inverse::add4_kernel(isa),
            av1_inverse: crate::txfm::av1_inverse::kernels::for_isa(isa),
            av1_forward: crate::txfm::av1_forward::kernel(isa),
            av2_intra: crate::intra::av2::dispatch_fns(isa),
            av1_filter_intra: crate::intra::av1::filter_patches(isa),
            av1_directional: crate::intra::av1::directional(isa),
            av1_smooth_paeth: crate::intra::av1::smooth_paeth(isa),
            vp9_largest_magnitude: crate::txfm::vp9::quant::magnitude_kernel(isa),
            vp9_magnitude_limit: crate::txfm::vp9::quant::magnitude_limit_kernel(isa),
            vp9_intra: crate::intra::vp9::kernel(isa),
            h264_intra_4x4: crate::intra::h264::four::Kernels::for_isa(isa),
            h264_intra_8x8: crate::intra::h264::kernel(isa),
            h264_intra_8x8_satd: crate::intra::h264::satd::kernel(isa),
            hevc_intra: crate::intra::hevc::kernels(isa),
            hevc_weight: crate::mc::hevc_weight::kernel(isa),
            high_precision: crate::mc::precision::kernel(isa),
            vvc_intra: crate::intra::vvc::kernel(isa),
            vvc_deblock: crate::deblock::vvc::kernels(isa),
            vvc_alf: crate::alf::kernels(isa),
            gram_rows: crate::gram::kernel(isa),
            vvc_refinement: crate::mc::vvc::refinement::kernels(isa),
            av1_grain: crate::film_grain::kernels::kernels(isa),
            av1_scaled: crate::mc::av1::scaled::kernels(isa),
            resample: crate::resample::kernels::kernels(isa),
            av1_lr: crate::restoration::kernels::kernels(isa),
            av1_warp: crate::mc::av1::warp_kernels::kernel(isa),
            av1_mask_blend: crate::mc::av1::mask_kernels::kernel(isa),
            vvc_mts: crate::txfm::h26x::vvc_mts::kernels(isa),
            vvc_tx64: crate::txfm::h26x::vvc_tx64::kernel(isa),
            nn: crate::nn::kernels(isa),
            high: crate::high_depth::HighFns::for_isa(isa),
        })
    }

    /// Inherit every fallback before replacing independently tuned kernels.
    #[cfg(target_arch = "x86_64")]
    fn avx512() -> Option<Self> {
        let mut dsp = Self::with_isa(Isa::Avx2)?;
        dsp.isa = Isa::Avx512;
        dsp.analysis_stats = crate::analysis_stats::kernel(Isa::Avx512);
        dsp.copies = crate::BlockCopy::with_isa(Isa::Avx512)?;
        let granite = crate::cpu::granite_rapids();
        deblock::avx512::install(&mut dsp.deblock, granite);
        dsp.vp9_filter = crate::deblock::vp9_packed::kernel(Isa::Avx512);
        dsp.vp9_line = crate::deblock::vp9_packed::line_kernel(Isa::Avx512);
        dsp.vp9_inverse = crate::txfm::vp9::inverse::kernel(Isa::Avx512);
        dsp.vp9_mc = crate::mc::vp9::simd::kernel(Isa::Avx512);
        dsp.vp9_magnitude_limit = crate::txfm::vp9::quant::magnitude_limit_kernel(Isa::Avx512);
        dsp.vp9_inverse_add = crate::txfm::vp9::inverse::add_kernel(Isa::Avx512);
        cdef::avx512::install(&mut dsp.cdef);
        sao::avx512::install(&mut dsp.sao);
        pixel::avx512::install(&mut dsp.pixel);
        sample::avx512::install(&mut dsp.sample);
        crate::mc::avx512::install(&mut dsp.mc);
        diff::avx512::install(&mut dsp.diff);
        txfm::avx512::install(&mut dsp.txfm);
        h26x::avx512::install(&mut dsp.codec_txfm);
        crate::txfm::av1_inverse::avx512::install(&mut dsp.av1_inverse);
        dsp.av1_forward = if granite {
            crate::txfm::av1_forward_simd::avx512_granite
        } else {
            crate::txfm::av1_forward::kernel(Isa::Avx512)
        };
        dsp.cfl_sse = crate::intra::cfl::kernels(Isa::Avx512);
        av2::avx512::install(&mut dsp.av2_txfm);
        av2::avx512::install_typed(&mut dsp.av2_typed);
        dsp.end_of_block = crate::txfm::end_of_block::kernel(Isa::Avx512);
        dsp.av1_grain = crate::film_grain::kernels::kernels(Isa::Avx512);
        dsp.av1_lr = crate::restoration::kernels::kernels(Isa::Avx512);
        dsp.vvc_alf = &crate::alf::AVX512;
        dsp.hevc_weight = crate::mc::hevc_weight::kernel(Isa::Avx512);
        dsp.high_precision = crate::mc::precision::kernel(Isa::Avx512);
        dsp.vvc_intra = crate::intra::vvc::kernel(Isa::Avx512);
        dsp.vvc_deblock = crate::deblock::vvc::kernels(Isa::Avx512);
        dsp.vvc_refinement = crate::mc::vvc::refinement::kernels(Isa::Avx512);
        dsp.vvc_mts = crate::txfm::h26x::vvc_mts::kernels(Isa::Avx512);
        dsp.h264_intra_8x8 = crate::intra::h264::kernel(Isa::Avx512);
        dsp.h264_intra_8x8_satd = crate::intra::h264::satd::kernel(Isa::Avx512);
        dsp.av1_directional = crate::intra::av1::directional(Isa::Avx512);
        dsp.av1_smooth_paeth = crate::intra::av1::smooth_paeth(Isa::Avx512);
        dsp.nn = crate::nn::kernels(Isa::Avx512);
        dsp.high.install_avx512();
        Some(dsp)
    }

    /// The ISA these kernels use.
    #[must_use]
    pub fn isa(&self) -> Isa {
        self.isa
    }
}

/// Panics unless an `i16` slice of `len` covers `n` rows of `n` at `stride`.
fn check_square_i16(n: usize, len: usize, stride: usize) {
    assert!(
        crate::bounds::covers_rect(len, stride, n, n),
        "residual of {len} values at stride {stride} does not cover {n}x{n}"
    );
}

/// Panics unless `len` holds an `n`x`n` block of coefficients.
fn check_coeffs(n: usize, len: usize) {
    assert!(len >= n * n, "{len} coefficients for a {n}x{n} block");
}

/// The data of four `size` blocks at `positions` inside `reference`, each
/// slice covering its block at the reference stride.
fn candidate_slices<'a>(
    size: BlockSize,
    reference: &PlaneView<'a>,
    positions: [(usize, usize); 4],
) -> [&'a [u8]; 4] {
    positions.map(|position| block_slice(size, reference, position))
}

/// The data of the `size` block at `position` inside `reference`, covering
/// the block at the reference stride.
fn block_slice<'a>(size: BlockSize, reference: &PlaneView<'a>, (x, y): (usize, usize)) -> &'a [u8] {
    // Checked additions: a huge position must not wrap around and pass.
    let fits = x
        .checked_add(size.width())
        .is_some_and(|end| end <= reference.width())
        && y.checked_add(size.height())
            .is_some_and(|end| end <= reference.height());
    assert!(
        fits,
        "block at ({x}, {y}) leaves the {}x{} reference",
        reference.width(),
        reference.height()
    );
    &reference.data()[y * reference.stride() + x..]
}

/// A row of `blocks` 8x8 blocks must fit in `view`.
#[allow(
    clippy::inline_always,
    reason = "per-call bounds check; out of line it showed as a separate hot function in callgrind"
)]
#[inline(always)]
fn check_covers_row(blocks: usize, view: &PlaneView<'_>, what: &str) {
    assert!(
        view.width() / 8 >= blocks && view.height() >= 8,
        "{what} view {}x{} is smaller than a row of {blocks} 8x8 blocks",
        view.width(),
        view.height()
    );
}

/// Whether sample buffers (length, stride) of a window and a destination
/// cover a `filter` prediction of `size` (the window and the block), with
/// offsets in range: [`Dsp::predict_samples`]'s one check.
#[inline]
fn sample_buffers_cover(
    filter: Filter,
    size: BlockSize,
    (src_len, src_stride): (usize, usize),
    (frac_x, frac_y): (usize, usize),
    (dst_len, dst_stride): (usize, usize),
) -> bool {
    let (w, h) = (size.width(), size.height());
    let extra = filter.taps() - 1;
    let covers = |len: usize, stride: usize, (w, h): (usize, usize)| {
        // The product can fit usize while adding the final row wraps it.
        // Validate the entire exclusive tail before entering raw kernels.
        crate::bounds::covers_rect(len, stride, w, h)
    };
    covers(src_len, src_stride, (w + extra, h + extra))
        && covers(dst_len, dst_stride, (w, h))
        && frac_x < filter.positions()
        && frac_y < filter.positions()
}

/// An `i16` buffer of `len` values at `stride` must cover the block.
#[allow(
    clippy::inline_always,
    reason = "per-call bounds check; out of line it showed as a separate hot function in callgrind"
)]
#[inline(always)]
pub(crate) fn check_covers_i16(size: BlockSize, len: usize, stride: usize, what: &str) {
    let (w, h) = (size.width(), size.height());
    assert!(
        crate::bounds::covers_rect(len, stride, w, h),
        "{what} buffer of {len} values at stride {stride} does not cover {w}x{h}"
    );
}

/// A source/reference view pair as a kernel's slices and strides.
#[allow(
    clippy::inline_always,
    reason = "per-macroblock checks; out of line they measured ~87 instructions a call (callgrind 2026-11-30)"
)]
#[inline(always)]
fn macroblock_pairs<'a>(
    luma: (&PlaneView<'a>, &PlaneView<'a>),
    [u, v]: [(&PlaneView<'a>, &PlaneView<'a>); 2],
) -> (pixel::BlockPair<'a>, [pixel::BlockPair<'a>; 2]) {
    let size = BlockSize::new(16, 16).expect("16x16 is a block size");
    check_covers(size, luma.0, "source");
    check_covers(size, luma.1, "reference");
    for view in [u.0, u.1, v.0, v.1] {
        check_covers_row(1, view, "chroma");
    }
    (pair(luma), [pair(u), pair(v)])
}

fn pair<'a>((src, rf): (&PlaneView<'a>, &PlaneView<'a>)) -> crate::pixel::BlockPair<'a> {
    (src.data(), src.stride(), rf.data(), rf.stride())
}

/// The checks of [`Dsp::predict_sub_blocks`], for samples of any type:
/// every sub-block's window lies inside `window` with its offsets in range,
/// and `dst` holds the whole batch.
#[inline]
pub(crate) fn check_sub_blocks<T: nc_common::Sample>(
    filter: Filter,
    size: BlockSize,
    window: &PlaneView<'_, T>,
    motion: &[crate::SubBlockMotion],
    per_row: usize,
    dst: &PlaneView<'_, T>,
) {
    let (w, h) = (size.width(), size.height());
    let extra = filter.taps() - 1;
    assert!(
        per_row > 0 && motion.len().is_multiple_of(per_row),
        "{} sub-blocks do not fill rows of {per_row}",
        motion.len()
    );
    for m in motion {
        assert!(
            usize::from(m.x) + w + extra <= window.width()
                && usize::from(m.y) + h + extra <= window.height(),
            "{filter:?} sub-block window at ({}, {}) leaves the {}x{} window",
            m.x,
            m.y,
            window.width(),
            window.height()
        );
        assert!(
            usize::from(m.frac_x) < filter.positions()
                && usize::from(m.frac_y) < filter.positions(),
            "{filter:?} sub-sample offsets ({}, {}) out of range",
            m.frac_x,
            m.frac_y
        );
    }
    let rows = motion.len() / per_row;
    assert!(
        dst.width() >= w * per_row && dst.height() >= h * rows,
        "destination {}x{} is smaller than {per_row}x{rows} sub-blocks of {w}x{h}",
        dst.width(),
        dst.height()
    );
}

#[allow(
    clippy::inline_always,
    reason = "per-call bounds check; out of line it showed as a separate hot function in callgrind"
)]
#[inline(always)]
pub(crate) fn check_covers<T: nc_common::Sample>(
    size: BlockSize,
    view: &PlaneView<'_, T>,
    what: &str,
) {
    assert!(
        view.width() >= size.width() && view.height() >= size.height(),
        "{what} view {}x{} is smaller than the {}x{} block",
        view.width(),
        view.height(),
        size.width(),
        size.height()
    );
}

/// The typed AV2 transform table of `isa` (as [`av2_txfm_fns`]).
fn av2_typed_fns(isa: Isa) -> Av2TypedFns {
    match isa {
        Isa::Scalar => av2::typed_lanes::scalar_fns(),
        #[cfg(target_arch = "x86_64")]
        Isa::Avx2 => av2::avx2::av2_typed_fns(),
        #[cfg(target_arch = "aarch64")]
        Isa::Neon => av2::neon::av2_typed_fns(),
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Simd128 => av2::simd128::av2_typed_fns(),
        #[allow(unreachable_patterns)]
        _ => unreachable!("is_supported() is false for ISAs not compiled in"),
    }
}

/// The AV2 transform table of `isa`. Calling its kernels needs `isa`'s
/// support, which [`Dsp::with_isa`] checks before building a table.
fn av2_txfm_fns(isa: Isa) -> Av2TxfmFns {
    match isa {
        Isa::Scalar => av2::scalar::av2_txfm_fns(),
        #[cfg(target_arch = "x86_64")]
        Isa::Avx2 => av2::avx2::av2_txfm_fns(),
        #[cfg(target_arch = "aarch64")]
        Isa::Neon => {
            let mut table = av2::neon::av2_txfm_fns();
            av2::neon::install(&mut table);
            table
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Simd128 => av2::simd128::av2_txfm_fns(),
        #[allow(unreachable_patterns)]
        _ => unreachable!("is_supported() is false for ISAs not compiled in"),
    }
}

/// The CDEF kernels of `isa`.
///
/// # Safety
///
/// `isa` must be supported by this CPU ([`Isa::is_supported`]).
unsafe fn cdef_fns(isa: Isa) -> CdefFns {
    match isa {
        Isa::Scalar => cdef::scalar::cdef_fns(),
        #[cfg(target_arch = "x86_64")]
        // SAFETY: guaranteed by the caller.
        Isa::Avx2 => unsafe { cdef::avx2::cdef_fns() },
        #[cfg(target_arch = "aarch64")]
        Isa::Neon => cdef::neon::cdef_fns(),
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Simd128 => cdef::simd128::cdef_fns(),
        #[allow(unreachable_patterns)]
        _ => unreachable!("is_supported() is false for ISAs not compiled in"),
    }
}

/// The SAO kernels of `isa`.
///
/// # Safety
///
/// `isa` must be supported by this CPU ([`Isa::is_supported`]).
unsafe fn sao_fns(isa: Isa) -> SaoFns {
    match isa {
        Isa::Scalar => sao::scalar::sao_fns(),
        #[cfg(target_arch = "x86_64")]
        // SAFETY: guaranteed by the caller.
        Isa::Avx2 => unsafe { sao::avx2::sao_fns() },
        #[cfg(target_arch = "aarch64")]
        Isa::Neon => sao::neon::sao_fns(),
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Simd128 => sao::simd128::sao_fns(),
        #[allow(unreachable_patterns)]
        _ => unreachable!("is_supported() is false for ISAs not compiled in"),
    }
}

/// The conversion kernel table for `isa`.
///
/// # Safety
///
/// `isa` must be supported by this CPU ([`Isa::is_supported`]).
unsafe fn convert_fns(isa: Isa) -> ConvertFns {
    match isa {
        Isa::Scalar => convert::scalar::convert_fns(),
        #[cfg(target_arch = "x86_64")]
        // SAFETY: guaranteed by the caller.
        Isa::Avx2 => unsafe { convert::avx2::convert_fns() },
        #[cfg(target_arch = "aarch64")]
        Isa::Neon => convert::neon::convert_fns(),
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Simd128 => convert::simd128::convert_fns(),
        #[allow(unreachable_patterns)]
        _ => unreachable!("is_supported() is false for ISAs not compiled in"),
    }
}

// The caller has checked ISA support before selecting these kernel tables.
fn codec_txfm_fns(isa: Isa) -> CodecTxfmFns {
    match isa {
        Isa::Scalar => h26x::scalar::codec_txfm_fns(),
        #[cfg(target_arch = "x86_64")]
        Isa::Avx2 => h26x::avx2::codec_txfm_fns(),
        #[cfg(target_arch = "aarch64")]
        Isa::Neon => h26x::neon::codec_txfm_fns(),
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Simd128 => h26x::simd128::codec_txfm_fns(),
        #[allow(unreachable_patterns)]
        _ => unreachable!("is_supported() is false for ISAs not compiled in"),
    }
}

#[cfg(test)]
mod tests;
