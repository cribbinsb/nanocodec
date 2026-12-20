//! Kernels at any bit depth: one generic entry point, [`Dsp::at`], for the
//! decoders' sample-type-generic code (`docs/handoff/high-bit-depth.md`).
//!
//! A decoder written once over `T: Pixel` (`u8` or `u16`, monomorphised
//! twice, as dav1d builds its `bitdepth` templates) calls
//! `dsp.at(depth).kernel(...)`:
//!
//! - for `u8` the call is the 8-bit [`Dsp`] method itself, with its SIMD
//!   tiers: the 8-bit instance compiles to exactly the code it had before
//!   high bit depth existed (`depth` is always 8 there and unused);
//! - for `u16` it is this module's table, [`HighFns`], whose entries are the
//!   same scalar references the 8-bit tables use, instantiated at `u16`
//!   (the `*_at` functions of each kernel family, generic over
//!   [`nc_common::Sample`] with the depth as a runtime [`BitDepth`]), until
//!   an ISA installs a vector kernel for a measured hot path.
//!
//! Every entry here validates its views exactly as the 8-bit method does,
//! so a vector kernel installed later inherits a sound contract.
//!
//! Adding a codec: give its kernel family `*_at` scalar references generic
//! over the sample type (keep the 8-bit SIMD kernels as they are), add the
//! `u16` entry to [`HighFns`], and the routing method to [`Pixel`] and
//! [`DepthKernels`].

#![allow(unsafe_code)]

pub(crate) mod av1;
mod h264;
pub(crate) mod vp9;
mod vvc_filter;
mod vvc_recon;

pub use h264::H264Pixel;
pub use vvc_recon::VvcReconPixel;

use crate::block::BlockSize;
use crate::deblock::HevcEdge;
use crate::intra::hevc::PlanarEdges;
use crate::mc::hevc_weight::HevcWeights;
use crate::mc::{Filter, SubBlockMotion, VvcRprFilter, VvcScaledBlock};
use crate::sao::Rect;
use crate::txfm::h26x::HevcTransform;
use crate::{Dsp, Isa, VvcGeometric};
use nc_common::{BitDepth, PlaneView, PlaneViewMut, Sample};

mod eight_bit;
mod high_bit;

/// Uni-prediction of a block of one width class from a window of `u16`
/// samples (`crate::mc::ConvolveFn` with the depth).
pub(crate) type Convolve16Fn =
    unsafe fn(&[u16], usize, &mut [u16], usize, usize, (usize, usize), BitDepth);
/// Centred 14-bit prediction (`crate::mc::PrepFn` with the depth).
pub(crate) type Prep16Fn =
    unsafe fn(&[u16], usize, &mut [i16], usize, usize, (usize, usize), BitDepth);
/// Default bi-prediction (`crate::mc::BiFn` with the depth).
pub(crate) type Bi16Fn =
    unsafe fn(&[u16], usize, (&[i16], usize), &mut [u16], usize, usize, (usize, usize), BitDepth);
/// HEVC weighted sample prediction (`crate::mc::hevc_weight::WeightFn` with the depth).
pub(crate) type Weight16Fn =
    unsafe fn(&HevcWeights, &[i16], &[i16], usize, usize, &mut [u16], usize, BitDepth);
/// HEVC angular intra lines (`crate::intra::hevc::AngularFn` at `u16`).
pub(crate) type Angular16Fn = unsafe fn(&[u16], usize, i32, &mut [u16]);
/// HEVC planar intra (`crate::intra::hevc::PlanarFn` at `u16`).
pub(crate) type Planar16Fn = unsafe fn(&PlanarEdges<'_, u16>, usize, &mut [u16]);
/// HEVC inverse transform to the residual at a depth (`20 − BitDepth`);
/// the extent (rows, columns) covers every nonzero coefficient.
pub(crate) type Inverse16Fn = unsafe fn(&[i16], &mut [i16], (usize, usize), BitDepth);
/// Fused HEVC inverse transform and clipped `u16` reconstruction at a stride.
pub(crate) type InverseAdd16Fn = unsafe fn(&[i16], (usize, usize), &mut [u16], usize, BitDepth);
/// Add an `n`x`n` residual to the samples at a stride, clipping to the depth.
pub(crate) type AddResidual16Fn = unsafe fn(&[i16], usize, &mut [u16], usize, BitDepth);
/// HEVC deblocking of one edge (`crate::deblock::HevcEdgeFn` with the depth).
pub(crate) type Edge16Fn = unsafe fn(&mut [u16], &HevcEdge, BitDepth);
/// SAO edge-offset application (`crate::sao::ApplyFn` with the depth).
pub(crate) type SaoApply16Fn =
    unsafe fn(&[u16], usize, &mut [u16], usize, (isize, isize), [i16; 4], Rect, BitDepth);
/// SAO band-offset application (`crate::sao::BandFn` with the depth).
pub(crate) type SaoBand16Fn = unsafe fn(&mut [u16], usize, Rect, u8, [i16; 4], &[bool], BitDepth);
/// The fixed taps of an unscaled AV1 prediction: horizontal, vertical.
pub(crate) type Av1Taps<'t> = (&'t [i16; 8], &'t [i16; 8]);
/// Unscaled AV1 prediction of a block of one width class at final
/// precision (`mc::av1::convolve::unscaled_put_at`): window and stride,
/// destination and stride, height (at most 64), taps, depth.
pub(crate) type Av1Put16Fn =
    for<'t> unsafe fn((&[u16], usize), (&mut [u16], usize), usize, Av1Taps<'t>, BitDepth);
/// VP9 prediction of a block of one width class (`mc::vp9::rows_at`):
/// window and stride, destination and stride, height (at most 64), the
/// phases' taps, averaging, depth.
pub(crate) type Vp9Mc16Fn =
    unsafe fn((&[u16], usize), (&mut [u16], usize), usize, (&[i16; 8], &[i16; 8]), bool, BitDepth);
/// VP9 deblocking of `lines` lines of one edge (`vp9_deblock::
/// filter_lines_at`): samples, (edge, step, along), lines, width, limits at
/// 8 bits, depth. The caller validates the footprint at the selected width.
pub(crate) type Vp9Filter16Fn = unsafe fn(
    &mut [u16],
    (usize, usize, usize),
    usize,
    crate::Vp9FilterWidth,
    crate::Vp9FilterLimits,
    BitDepth,
);
/// [`Av1Put16Fn`] at compound precision (`unscaled_prep_at`).
pub(crate) type Av1Prep16Fn =
    for<'t> unsafe fn((&[u16], usize), (&mut [i16], usize), usize, Av1Taps<'t>, BitDepth);

/// HEVC/VVC prediction kept at six fractional bits
/// (`Dsp::predict_high_precision` with the depth).
pub(crate) type HighPrecision16Fn = unsafe fn(
    Filter,
    (usize, usize),
    &PlaneView<'_, u16>,
    (usize, usize),
    bool,
    &mut [i16],
    BitDepth,
);
/// VVC geometric-partition blend (`Dsp::vvc_geometric_blend` with the depth).
pub(crate) type GeometricBlend16Fn = unsafe fn(
    VvcGeometric,
    (usize, usize),
    (usize, usize),
    (usize, usize),
    (&[i16], &[i16]),
    &mut [u16],
    BitDepth,
);
/// VVC DMVR bilinear prediction (`Dsp::vvc_dmvr_bilinear` with the depth).
pub(crate) type DmvrBilinear16Fn =
    unsafe fn((usize, usize), &PlaneView<'_, u16>, (usize, usize), &mut [i16], BitDepth);
/// VVC BDOF (`Dsp::vvc_bdof` with the depth).
pub(crate) type Bdof16Fn = unsafe fn((usize, usize), [&[i16]; 2], &mut [u16], BitDepth);
/// VVC BDOF border assembly (`Dsp::vvc_bdof_pad` with the depth).
pub(crate) type BdofPad16Fn =
    unsafe fn((usize, usize), &PlaneView<'_, u16>, &[i16], &mut [i16], BitDepth);
/// VVC scaled reference prediction (`vvc_predict_scaled` at `u16`).
pub(crate) type ScaledPredict16Fn = unsafe fn(
    &PlaneView<'_, u16>,
    &VvcScaledBlock,
    [VvcRprFilter; 2],
    (bool, bool),
    BitDepth,
    &mut [i16],
);

/// Kernels per width class (4, 8, 16, 32, 64).
const WIDTH_CLASSES: usize = 5;
/// The separable 14-bit interpolation families (`SeparableTaps` tables:
/// HEVC luma and chroma, VVC luma, affine luma and chroma), which share
/// HEVC's and VVC's intermediate precision (`shift1 = Min(4, BitDepth −
/// 8)`, `shift2 = 6`, `shift3 = Max(2, 14 − BitDepth)`).
const FAMILIES: usize = 5;

/// The `u16` kernels of one ISA.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HighFns {
    /// Uni-prediction by family ([`family`]) and width class.
    pub predict: [[Convolve16Fn; WIDTH_CLASSES]; FAMILIES],
    /// Centred prediction by family and width class.
    pub prep: [[Prep16Fn; WIDTH_CLASSES]; FAMILIES],
    /// Default bi-prediction by family and width class.
    pub bi: [[Bi16Fn; WIDTH_CLASSES]; FAMILIES],
    pub hevc_weight: Weight16Fn,
    pub hevc_angular: Angular16Fn,
    pub hevc_planar: Planar16Fn,
    /// By [`HevcTransform`].
    pub hevc_inverse: [Inverse16Fn; 5],
    pub hevc_inverse_add: [InverseAdd16Fn; 5],
    pub add_residual: AddResidual16Fn,
    pub hevc_deblock_luma: Edge16Fn,
    pub hevc_deblock_chroma: Edge16Fn,
    pub sao_apply: SaoApply16Fn,
    pub sao_band: SaoBand16Fn,
    pub high_precision: HighPrecision16Fn,
    pub vvc_geometric_blend: GeometricBlend16Fn,
    pub vvc_dmvr_bilinear: DmvrBilinear16Fn,
    pub vvc_bdof: Bdof16Fn,
    pub vvc_bdof_pad: BdofPad16Fn,
    pub vvc_predict_scaled: ScaledPredict16Fn,
    /// VVC deblocking and ALF (`vvc_filter`).
    pub vvc_filter: vvc_filter::VvcFilterFns,
    pub vvc_recon: vvc_recon::VvcReconFns,
    /// High-bit-depth AV1 motion compensation, warp, and compound blends.
    pub av1_mc: crate::mc::av1::high_mc::HighAv1McFns,
    /// High-bit-depth AV1 inverse transforms (10- and 12-bit).
    pub av1_inverse: crate::txfm::av1_inverse::high_simd::HighAv1InverseFns,
    /// High-bit-depth AV1 loop restoration (Wiener and Self-Guided).
    pub av1_lr: crate::restoration::high_lr::HighLrFns,
    /// High-bit-depth AV1 loop filter (deblocking) runs.
    pub av1_deblock_runs: crate::deblock::av1_high::Av1Runs16Fn,
    /// High-bit-depth and shared rectangular AV1 intra + `CfL` kernels.
    pub av1_intra: crate::intra::av1::high::HighAv1IntraFns,
    /// High-bit-depth AV1 film grain row kernels.
    pub av1_grain: crate::film_grain::high_simd::HighAv1GrainFns,
    /// High-bit-depth CDEF kernels (direction search, interior, edge, dual chroma).
    pub cdef: crate::cdef::HighCdefFns,
    /// H.264 MC and deblocking.
    pub h264: h264::H264Fns,
    /// VP9 intra prediction from the gathered edges.
    pub vp9_intra: crate::intra::vp9::PredictHighFn,
    /// VP9 inter prediction (written or averaged) by width class.
    pub vp9_mc: [Vp9Mc16Fn; WIDTH_CLASSES],
    /// VP9 deblocking of the lines of one edge.
    pub vp9_filter: Vp9Filter16Fn,
    /// VP9 inverse transform + clipped sample add.
    pub vp9_inverse: crate::txfm::vp9::inverse::high_simd::Vp9InverseAdd16Fn,
}

/// One kernel per width class (4, 8, 16, 32, 64) of `$kernel` generic over
/// the sample type and the width.
macro_rules! av1_widths {
    ($($kernel:ident)::+) => {
        [
            $($kernel)::+::<4>,
            $($kernel)::+::<8>,
            $($kernel)::+::<16>,
            $($kernel)::+::<32>,
            $($kernel)::+::<64>,
        ]
    };
}
pub(crate) use av1_widths;

/// The kernels of one filter family by width class (`$kernel` generic
/// over the taps, the tap count and the width).
macro_rules! by_width {
    ($($kernel:ident)::+, $taps:ty, $n:literal) => {
        [
            $($kernel)::+::<$taps, $n, 4>,
            $($kernel)::+::<$taps, $n, 8>,
            $($kernel)::+::<$taps, $n, 16>,
            $($kernel)::+::<$taps, $n, 32>,
            $($kernel)::+::<$taps, $n, 64>,
        ]
    };
}

/// One kernel for every family, in [`family`] order.
macro_rules! families {
    ($($kernel:ident)::+) => {
        [
            $crate::high_depth::by_width!($($kernel)::+, $crate::mc::HevcLumaTaps, 8),
            $crate::high_depth::by_width!($($kernel)::+, $crate::mc::HevcChromaTaps, 4),
            $crate::high_depth::by_width!($($kernel)::+, $crate::mc::VvcLumaTaps, 8),
            $crate::high_depth::by_width!($($kernel)::+, $crate::mc::VvcAffineLumaTaps, 8),
            $crate::high_depth::by_width!($($kernel)::+, $crate::mc::VvcChromaTaps, 4),
        ]
    };
}
pub(crate) use by_width;
// The ISA tables (`vector`) name this by path.
#[cfg(any(
    target_arch = "x86_64",
    target_arch = "aarch64",
    all(target_arch = "wasm32", target_feature = "simd128")
))]
pub(crate) use families;

/// The scalar `u16` instances of the MC references, by taps and width.
mod scalar {
    use nc_common::BitDepth;

    use crate::mc::SeparableTaps;
    use crate::mc::scalar::{hevc_bi_at, hevc_prep_at, separable_at};

    pub(super) fn predict<T: SeparableTaps<N>, const N: usize, const W: usize>(
        src: &[u16],
        ss: usize,
        dst: &mut [u16],
        ds: usize,
        h: usize,
        frac: (usize, usize),
        depth: BitDepth,
    ) {
        separable_at::<u16, T, N, W>(src, ss, dst, ds, h, frac, depth);
    }

    pub(super) fn prep<T: SeparableTaps<N>, const N: usize, const W: usize>(
        src: &[u16],
        ss: usize,
        dst: &mut [i16],
        ds: usize,
        h: usize,
        frac: (usize, usize),
        depth: BitDepth,
    ) {
        hevc_prep_at::<u16, T, N, W>(src, ss, dst, ds, h, frac, depth);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn bi<T: SeparableTaps<N>, const N: usize, const W: usize>(
        src: &[u16],
        ss: usize,
        first: (&[i16], usize),
        dst: &mut [u16],
        ds: usize,
        h: usize,
        frac: (usize, usize),
        depth: BitDepth,
    ) {
        hevc_bi_at::<u16, T, N, W>(src, ss, first, dst, ds, h, frac, depth);
    }
}

impl HighFns {
    #[cfg(all(target_arch = "aarch64", target_os = "linux"))]
    pub(crate) fn install_sve2_mc(&mut self) {
        self.sao_apply = crate::sao::apply_high_sve2;
        self.prep[family(Filter::HevcLuma)] =
            crate::mc::separable_u16_simd::tiers::sve2::HEVC_LUMA_PREP;
        self.av1_grain = crate::film_grain::high_simd::HighAv1GrainFns::for_isa(Isa::Sve2);
        self.high_precision = crate::mc::precision_simd::sve2::high_precision;
    }

    /// Replace the inherited AVX2 kernels that have an AVX-512 version
    /// (`Dsp::avx512` starts from the AVX2 table, as for every other table).
    #[cfg(target_arch = "x86_64")]
    pub(crate) fn install_avx512(&mut self) {
        self.predict = crate::mc::separable_u16_simd::tiers::avx512::PREDICT;
        self.prep = crate::mc::separable_u16_simd::tiers::avx512::PREP;
        self.bi = crate::mc::separable_u16_simd::tiers::avx512::BI;
        self.hevc_weight = crate::mc::hevc_weight::kernel_u16(Isa::Avx512);
        self.hevc_angular = crate::intra::hevc::high_simd::avx512::angular;
        self.hevc_planar = crate::intra::hevc::high_simd::avx512::planar;
        self.hevc_inverse = crate::txfm::h26x::hevc_high::kernels(Isa::Avx512);
        self.hevc_inverse_add = crate::txfm::h26x::hevc_high::add_kernels(Isa::Avx512);
        self.add_residual = crate::recon::vvc::high_simd::avx512::add_residual_strided;
        self.hevc_deblock_luma = crate::deblock::hevc_high::luma_kernel(Isa::Avx512);
        self.hevc_deblock_chroma = crate::deblock::hevc_high::chroma_kernel(Isa::Avx512);
        self.sao_apply = crate::sao::high_simd::apply_icl;
        self.sao_band = crate::sao::high_simd::band_icl;
        self.high_precision = crate::mc::precision_simd::avx512::high_precision;
        self.vvc_geometric_blend = crate::mc::vvc::geo::high_simd::avx512::blend;
        self.vvc_dmvr_bilinear = crate::mc::vvc::refinement::avx512::bilinear_u16;
        self.vvc_bdof = crate::mc::vvc::refinement::avx512::bdof_u16;
        self.vvc_bdof_pad = crate::mc::vvc::refinement::avx512::bdof_pad_u16;
        self.vvc_predict_scaled = crate::mc::rpr_simd::avx512::predict_scaled_u16;
        self.vp9_mc = crate::mc::vp9::high::kernels(Isa::Avx512);
        self.vp9_filter = crate::deblock::vp9_high::vp9_filter(Isa::Avx512);
        self.vp9_inverse = crate::txfm::vp9::inverse::high_simd::add_kernel(Isa::Avx512);
        crate::cdef::avx512::install_high(&mut self.cdef);
        self.vvc_filter = vvc_filter::VvcFilterFns::for_isa(Isa::Avx512);
        self.vvc_recon = vvc_recon::VvcReconFns::for_isa(Isa::Avx512);
        self.av1_mc = crate::mc::av1::high_mc::HighAv1McFns::for_isa(Isa::Avx512);
        self.av1_inverse =
            crate::txfm::av1_inverse::high_simd::HighAv1InverseFns::for_isa(Isa::Avx512);
        self.av1_lr = crate::restoration::high_lr::HighLrFns::for_isa(Isa::Avx512);
        self.av1_deblock_runs = crate::deblock::av1_high::av1_runs(Isa::Avx512);
        self.av1_intra = crate::intra::av1::high::HighAv1IntraFns::for_isa(Isa::Avx512);
        self.av1_grain = crate::film_grain::high_simd::HighAv1GrainFns::for_isa(Isa::Avx512);
    }

    /// The table for `isa`: the scalar references, and the ISA's vector
    /// kernels where one exists (see the module docs for adding one).
    /// AVX-512 and SVE2 never come here: `Dsp::with_isa` builds them from
    /// the AVX2 and NEON tables and installs their kernels on top
    /// ([`Self::install_avx512`], [`Self::install_sve2_mc`]).
    pub(crate) fn for_isa(isa: Isa) -> Self {
        #[cfg_attr(
            not(any(
                target_arch = "x86_64",
                target_arch = "aarch64",
                all(target_arch = "wasm32", target_feature = "simd128")
            )),
            allow(unused_mut, reason = "only vector ISA builds install vector kernels")
        )]
        let mut table = Self {
            predict: families!(scalar::predict),
            prep: families!(scalar::prep),
            bi: families!(scalar::bi),
            hevc_weight: crate::mc::hevc_weight::kernel_u16(isa),
            hevc_angular: crate::intra::hevc::reference::angular::<u16>,
            hevc_planar: crate::intra::hevc::reference::planar::<u16>,
            hevc_inverse: crate::txfm::h26x::hevc_high::kernels(isa),
            hevc_inverse_add: crate::txfm::h26x::hevc_high::add_kernels(isa),
            add_residual: add_residual::<u16>,
            hevc_deblock_luma: crate::deblock::hevc_high::luma_kernel(isa),
            hevc_deblock_chroma: crate::deblock::hevc_high::chroma_kernel(isa),
            sao_apply: crate::sao::scalar::apply_at::<u16>,
            sao_band: crate::sao::scalar::band_at::<u16>,
            high_precision: crate::mc::precision::high_precision_at::<u16>,
            vvc_geometric_blend: crate::mc::vvc::geo::blend_at::<u16>,
            vvc_dmvr_bilinear: crate::mc::vvc::dmvr::bilinear_at::<u16>,
            vvc_bdof: crate::mc::vvc::bdof::scalar_at::<u16>,
            vvc_bdof_pad: crate::mc::vvc::bdof::pad_scalar_at::<u16>,
            vvc_predict_scaled: crate::mc::vvc_predict_scaled::<u16>,
            vvc_filter: vvc_filter::VvcFilterFns::for_isa(isa),
            vvc_recon: vvc_recon::VvcReconFns::for_isa(isa),
            av1_mc: crate::mc::av1::high_mc::HighAv1McFns::for_isa(isa),
            av1_inverse: crate::txfm::av1_inverse::high_simd::HighAv1InverseFns::for_isa(isa),
            av1_lr: crate::restoration::high_lr::HighLrFns::for_isa(isa),
            av1_deblock_runs: crate::deblock::av1_high::av1_runs(isa),
            av1_intra: crate::intra::av1::high::HighAv1IntraFns::for_isa(isa),
            av1_grain: crate::film_grain::high_simd::HighAv1GrainFns::for_isa(isa),
            vp9_intra: crate::intra::vp9::kernel_high(isa),
            vp9_mc: crate::mc::vp9::high::kernels(isa),
            vp9_filter: crate::deblock::vp9_high::vp9_filter(isa),
            vp9_inverse: crate::txfm::vp9::inverse::high_simd::add_kernel(isa),
            cdef: crate::cdef::HighCdefFns::SCALAR,
            h264: h264::H264Fns::for_isa(isa),
        };
        match isa {
            #[cfg(target_arch = "x86_64")]
            Isa::Avx2 => table.install_avx2(),
            #[cfg(target_arch = "aarch64")]
            Isa::Neon => table.install_neon(),
            #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
            Isa::Simd128 => table.install_simd128(),
            _ => {}
        }
        table
    }

    #[cfg(target_arch = "x86_64")]
    fn install_avx2(&mut self) {
        self.predict = crate::mc::separable_u16_simd::tiers::avx2::PREDICT;
        self.prep = crate::mc::separable_u16_simd::tiers::avx2::PREP;
        self.bi = crate::mc::separable_u16_simd::tiers::avx2::BI;
        self.hevc_angular = crate::intra::hevc::high_simd::avx2::angular;
        self.hevc_planar = crate::intra::hevc::high_simd::avx2::planar;
        self.add_residual = crate::recon::vvc::high_simd::avx2::add_residual_strided;
        self.sao_apply = crate::sao::high_simd::avx2::apply;
        self.sao_band = crate::sao::high_simd::avx2::band;
        self.high_precision = crate::mc::precision_simd::avx2::high_precision;
        self.vvc_geometric_blend = crate::mc::vvc::geo::high_simd::avx2::blend;
        self.vvc_dmvr_bilinear = crate::mc::vvc::refinement::avx2::bilinear_u16;
        self.vvc_bdof = crate::mc::vvc::refinement::avx2::bdof_u16;
        self.vvc_bdof_pad = crate::mc::vvc::refinement::avx2::bdof_pad_u16;
        self.vvc_predict_scaled = crate::mc::rpr_simd::avx2::predict_scaled_u16;
        self.cdef = crate::cdef::avx2::HIGH_FNS;
    }

    #[cfg(target_arch = "aarch64")]
    fn install_neon(&mut self) {
        self.predict = crate::mc::separable_u16_simd::tiers::neon::PREDICT;
        self.predict[family(Filter::HevcLuma)] = crate::mc::separable_u16_simd::neon_luma::HEVC;
        self.predict[family(Filter::VvcLuma)] = crate::mc::separable_u16_simd::neon_luma::VVC;
        self.prep = crate::mc::separable_u16_simd::tiers::neon::PREP;
        self.prep[family(Filter::HevcLuma)] = crate::mc::separable_u16_simd::neon_luma::HEVC_PREP;
        self.bi = crate::mc::separable_u16_simd::tiers::neon::BI;
        self.hevc_angular = crate::intra::hevc::high_simd::neon::angular;
        self.hevc_planar = crate::intra::hevc::high_simd::neon::planar;
        self.add_residual = crate::recon::vvc::high_simd::neon::add_residual_strided;
        self.sao_apply = crate::sao::high_simd::neon::apply;
        self.sao_band = crate::sao::high_simd::neon::band;
        self.high_precision = crate::mc::precision_simd::neon::high_precision;
        self.vvc_geometric_blend = crate::mc::vvc::geo::high_simd::neon::blend;
        self.vvc_dmvr_bilinear = crate::mc::vvc::refinement::neon::bilinear_u16;
        self.vvc_bdof = crate::mc::vvc::refinement::neon::bdof_u16;
        self.vvc_bdof_pad = crate::mc::vvc::refinement::neon::bdof_pad_u16;
        self.vvc_predict_scaled = crate::mc::rpr_simd::neon::predict_scaled_u16;
        self.cdef = crate::cdef::neon::HIGH_FNS;
    }

    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    fn install_simd128(&mut self) {
        self.predict = crate::mc::separable_u16_simd::tiers::simd128::PREDICT;
        self.prep = crate::mc::separable_u16_simd::tiers::simd128::PREP;
        self.bi = crate::mc::separable_u16_simd::tiers::simd128::BI;
        self.hevc_angular = crate::intra::hevc::high_simd::simd128::angular;
        self.hevc_planar = crate::intra::hevc::high_simd::simd128::planar;
        self.add_residual = crate::recon::vvc::high_simd::simd128::add_residual_strided;
        self.sao_apply = crate::sao::high_simd::simd128::apply;
        self.sao_band = crate::sao::high_simd::simd128::band;
        self.high_precision = crate::mc::precision_simd::simd128::high_precision;
        self.vvc_geometric_blend = crate::mc::vvc::geo::high_simd::simd128::blend;
        self.vvc_dmvr_bilinear = crate::mc::vvc::refinement::simd128::bilinear_u16;
        self.vvc_bdof = crate::mc::vvc::refinement::simd128::bdof_u16;
        self.vvc_bdof_pad = crate::mc::vvc::refinement::simd128::bdof_pad_u16;
        self.vvc_predict_scaled = crate::mc::rpr_simd::simd128::predict_scaled_u16;
        self.cdef = crate::cdef::simd128::HIGH_FNS;
    }
}

/// Add the `n`x`n` residual (row-major) to `dst` at `stride` with `Clip1`
/// to `depth`: the reconstruction of every block-based codec
/// (`recSamples = Clip1(predSamples + resSamples)`, HEVC eq. 8-262, VVC
/// eq. 8-1012, AV1 §7.13.3 with its own `Round2`s done beforehand).
pub(crate) fn add_residual<T: Sample>(
    residual: &[i16],
    n: usize,
    dst: &mut [T],
    stride: usize,
    depth: BitDepth,
) {
    // Folds to the constant 8 in the 8-bit instance.
    let depth = depth.of::<T>();
    for (row, line) in residual[..n * n].chunks_exact(n).enumerate() {
        for (s, &r) in dst[row * stride..row * stride + n].iter_mut().zip(line) {
            *s = depth.clip_to(s.to_i32() + i32::from(r));
        }
    }
}

/// A sample type with kernels: `u8` (the 8-bit [`Dsp`] methods) or `u16`
/// ([`HighFns`]). The decoders' generic code is written over `T: Pixel`
/// and calls the kernels through [`DepthKernels`]; these methods are the
/// routing behind it, one per kernel (a kernel family with many methods
/// keeps its routing in a supertrait beside it: `vvc_filter::VvcFilterPixel`,
/// [`VvcReconPixel`]).
#[allow(clippy::too_many_arguments)]
pub trait Pixel:
    Sample + vvc_filter::VvcFilterPixel + VvcReconPixel + av1::Av1Pixel + vp9::Vp9Pixel + H264Pixel
{
    #[doc(hidden)]
    fn predict(
        kernels: DepthKernels<'_>,
        filter: Filter,
        size: BlockSize,
        window: &PlaneView<'_, Self>,
        frac: (usize, usize),
        dst: &mut PlaneViewMut<'_, Self>,
    );
    #[doc(hidden)]
    fn predict_compound(
        kernels: DepthKernels<'_>,
        filter: Filter,
        size: BlockSize,
        window: &PlaneView<'_, Self>,
        frac: (usize, usize),
        dst: &mut [i16],
        dst_stride: usize,
    );
    #[doc(hidden)]
    fn hevc_predict_bi(
        kernels: DepthKernels<'_>,
        filter: Filter,
        size: BlockSize,
        window: &PlaneView<'_, Self>,
        frac: (usize, usize),
        first: (&[i16], usize),
        dst: &mut PlaneViewMut<'_, Self>,
    );
    #[doc(hidden)]
    fn predict_sub_blocks(
        kernels: DepthKernels<'_>,
        filter: Filter,
        size: BlockSize,
        window: &PlaneView<'_, Self>,
        motion: &[SubBlockMotion],
        per_row: usize,
        dst: &mut PlaneViewMut<'_, Self>,
    );
    #[doc(hidden)]
    fn predict_high_precision(
        kernels: DepthKernels<'_>,
        filter: Filter,
        size: (usize, usize),
        window: &PlaneView<'_, Self>,
        phases: (usize, usize),
        alternate_half: bool,
        out: &mut [i16],
    );
    #[doc(hidden)]
    fn hevc_weighted_prediction(
        kernels: DepthKernels<'_>,
        weights: HevcWeights,
        a: &[i16],
        b: &[i16],
        dst: &mut PlaneViewMut<'_, Self>,
    );
    #[doc(hidden)]
    fn vvc_geometric_blend(
        kernels: DepthKernels<'_>,
        mask: VvcGeometric,
        origin: (usize, usize),
        size: (usize, usize),
        subsampling: (usize, usize),
        sources: (&[i16], &[i16]),
        out: &mut [Self],
    );
    #[doc(hidden)]
    fn vvc_dmvr_bilinear(
        kernels: DepthKernels<'_>,
        size: (usize, usize),
        input: &PlaneView<'_, Self>,
        phases: (usize, usize),
        out: &mut [i16],
    );
    #[doc(hidden)]
    fn vvc_bdof(
        kernels: DepthKernels<'_>,
        size: (usize, usize),
        inputs: [&[i16]; 2],
        out: &mut [Self],
    );
    #[doc(hidden)]
    fn vvc_bdof_pad(
        kernels: DepthKernels<'_>,
        size: (usize, usize),
        window: &PlaneView<'_, Self>,
        interior: &[i16],
        out: &mut [i16],
    );
    #[doc(hidden)]
    fn vvc_predict_scaled(
        kernels: DepthKernels<'_>,
        reference: &PlaneView<'_, Self>,
        block: &VvcScaledBlock,
        filters: [VvcRprFilter; 2],
        flags: (bool, bool),
        out: &mut [i16],
    );
    #[doc(hidden)]
    fn hevc_weighted_prediction_centered(
        kernels: DepthKernels<'_>,
        weights: HevcWeights,
        a: &[i16],
        b: &[i16],
        dst: &mut PlaneViewMut<'_, Self>,
    );
    #[doc(hidden)]
    fn hevc_intra_angular(
        kernels: DepthKernels<'_>,
        refs: &[Self],
        n: usize,
        angle: i32,
        out: &mut [Self],
    );
    #[doc(hidden)]
    fn hevc_intra_planar(
        kernels: DepthKernels<'_>,
        edges: &PlanarEdges<'_, Self>,
        n: usize,
        out: &mut [Self],
    );
    #[doc(hidden)]
    fn hevc_inverse_add(
        kernels: DepthKernels<'_>,
        transform: HevcTransform,
        coeffs: &[i16],
        extent: (usize, usize),
        dst: &mut PlaneViewMut<'_, Self>,
    );
    #[doc(hidden)]
    fn hevc_deblock_luma_edge(
        kernels: DepthKernels<'_>,
        dst: &mut PlaneViewMut<'_, Self>,
        at: (usize, usize),
        vertical: bool,
        tc: [i16; 2],
        beta: i16,
    );
    #[doc(hidden)]
    fn hevc_deblock_luma_pieces(
        kernels: DepthKernels<'_>,
        dst: &mut PlaneViewMut<'_, Self>,
        vertical: bool,
        pieces: &[crate::HevcLumaPiece],
    );
    #[doc(hidden)]
    fn hevc_deblock_chroma_edge(
        kernels: DepthKernels<'_>,
        dst: &mut PlaneViewMut<'_, Self>,
        at: (usize, usize),
        vertical: bool,
        lines: usize,
        tc: [i16; 4],
    );
    #[doc(hidden)]
    fn sao_band_apply_masked(
        kernels: DepthKernels<'_>,
        position: u8,
        offsets: [i16; 4],
        plane: &mut PlaneViewMut<'_, Self>,
        rect: (usize, usize, usize, usize),
        exempt: &[bool],
    );
    #[doc(hidden)]
    fn sao_edge_apply(
        kernels: DepthKernels<'_>,
        class: u8,
        offsets: [i16; 4],
        input: &PlaneView<'_, Self>,
        out: &mut PlaneViewMut<'_, Self>,
        rect: (usize, usize, usize, usize),
    );
}

/// The kernels of a [`Dsp`] at one bit depth ([`Dsp::at`]).
#[derive(Debug, Clone, Copy)]
pub struct DepthKernels<'a> {
    dsp: &'a Dsp,
    depth: BitDepth,
}

impl Dsp {
    /// This table's kernels at `depth`, for code generic over the sample
    /// type (module docs of `high_depth`). With `u8` samples `depth` must
    /// be 8.
    #[must_use]
    #[inline]
    pub fn at(&self, depth: BitDepth) -> DepthKernels<'_> {
        DepthKernels { dsp: self, depth }
    }
}

/// SAO offsets at 8 bits (`sao_offset_abs` <= 7, HEVC §7.4.9.3.2).
fn eight_offsets(offsets: [i16; 4]) -> [i8; 4] {
    offsets.map(|v| i8::try_from(v).expect("8-bit SAO offset"))
}

/// The kernels' width class (4, 8, 16, 32, 64 → 0..5).
fn width_class(size: BlockSize) -> usize {
    size.width_class()
}

/// The [`HighFns`] family index of a separable 14-bit filter.
///
/// # Panics
/// For the other filters (AV1, VP9; H.264 has its own table,
/// `h264::H264Fns`), which have no family here.
fn family(filter: Filter) -> usize {
    match filter {
        Filter::HevcLuma => 0,
        Filter::HevcChroma => 1,
        Filter::VvcLuma => 2,
        Filter::VvcAffineLuma => 3,
        Filter::VvcChroma => 4,
        other => panic!("{other:?} has no high-bit-depth kernel"),
    }
}

/// Check a prediction window and sub-sample offsets, as the 8-bit methods do.
fn check_window<T: Sample>(
    filter: Filter,
    size: BlockSize,
    window: &PlaneView<'_, T>,
    (frac_x, frac_y): (usize, usize),
) {
    let extra = filter.taps() - 1;
    assert!(
        window.width() >= size.width() + extra && window.height() >= size.height() + extra,
        "{filter:?} prediction window {}x{} is smaller than {}x{}",
        window.width(),
        window.height(),
        size.width() + extra,
        size.height() + extra
    );
    assert!(
        frac_x < filter.positions() && frac_y < filter.positions(),
        "{filter:?} sub-sample offsets ({frac_x}, {frac_y}) out of range"
    );
}

impl DepthKernels<'_> {
    /// The depth these kernels clip to.
    #[must_use]
    pub fn depth(&self) -> BitDepth {
        self.depth
    }

    /// [`Dsp::predict`] at this depth (HEVC and VVC filters only beyond 8
    /// bits).
    ///
    /// # Panics
    /// As [`Dsp::predict`].
    pub fn predict<T: Pixel>(
        self,
        filter: Filter,
        size: BlockSize,
        window: &PlaneView<'_, T>,
        frac: (usize, usize),
        dst: &mut PlaneViewMut<'_, T>,
    ) {
        T::predict(self, filter, size, window, frac, dst);
    }

    /// [`Dsp::predict_compound`] at this depth: `predSamplesLX − 8192`,
    /// 14-bit at every depth (HEVC and VVC filters only beyond 8 bits).
    ///
    /// # Panics
    /// As [`Dsp::predict_compound`].
    pub fn predict_compound<T: Pixel>(
        self,
        filter: Filter,
        size: BlockSize,
        window: &PlaneView<'_, T>,
        frac: (usize, usize),
        dst: &mut [i16],
        dst_stride: usize,
    ) {
        T::predict_compound(self, filter, size, window, frac, dst, dst_stride);
    }

    /// [`Dsp::hevc_predict_bi`] at this depth.
    ///
    /// # Panics
    /// As [`Dsp::hevc_predict_bi`].
    pub fn hevc_predict_bi<T: Pixel>(
        self,
        filter: Filter,
        size: BlockSize,
        window: &PlaneView<'_, T>,
        frac: (usize, usize),
        first: (&[i16], usize),
        dst: &mut PlaneViewMut<'_, T>,
    ) {
        T::hevc_predict_bi(self, filter, size, window, frac, first, dst);
    }

    /// [`Dsp::predict_sub_blocks`] at this depth (HEVC and VVC filters
    /// only beyond 8 bits): each sub-block rounded to samples as
    /// [`Self::predict`].
    ///
    /// # Panics
    /// As [`Dsp::predict_sub_blocks`].
    pub fn predict_sub_blocks<T: Pixel>(
        self,
        filter: Filter,
        size: BlockSize,
        window: &PlaneView<'_, T>,
        motion: &[SubBlockMotion],
        per_row: usize,
        dst: &mut PlaneViewMut<'_, T>,
    ) {
        T::predict_sub_blocks(self, filter, size, window, motion, per_row, dst);
    }

    /// [`Dsp::predict_high_precision`] at this depth: `predSamplesLX` of
    /// H.266 §8.5.6.3.2, uncentred, with `shift1 = Min(4, BitDepth − 8)`,
    /// `shift2 = 6`, `shift3 = Max(2, 14 − BitDepth)` (14-bit for depths up
    /// to 12, so it fits `i16`).
    ///
    /// # Panics
    /// As [`Dsp::predict_high_precision`].
    pub fn predict_high_precision<T: Pixel>(
        self,
        filter: Filter,
        size: (usize, usize),
        window: &PlaneView<'_, T>,
        phases: (usize, usize),
        alternate_half: bool,
        out: &mut [i16],
    ) {
        T::predict_high_precision(self, filter, size, window, phases, alternate_half, out);
    }

    /// [`Dsp::hevc_weighted_prediction`] (uncentred predictions, the form
    /// VVC uses) at this depth: the codec folds the depth into `weights`
    /// (H.266 §8.5.6.6.2 default and BCW weighting, `shift2 = 15 −
    /// BitDepth`; §8.5.6.6.3 explicit, `shift1 = 14 − BitDepth`, offsets `<<
    /// (BitDepth − 8)`); the clip is this depth's.
    ///
    /// # Panics
    /// As [`Dsp::hevc_weighted_prediction`].
    pub fn hevc_weighted_prediction<T: Pixel>(
        self,
        weights: HevcWeights,
        a: &[i16],
        b: &[i16],
        dst: &mut PlaneViewMut<'_, T>,
    ) {
        T::hevc_weighted_prediction(self, weights, a, b, dst);
    }

    /// [`Dsp::vvc_geometric_blend`] at this depth (H.266 §8.5.7.3: `shift1 =
    /// Max(5, 17 − BitDepth)`, clipped to the depth).
    ///
    /// # Panics
    /// As [`Dsp::vvc_geometric_blend`].
    pub fn vvc_geometric_blend<T: Pixel>(
        self,
        mask: VvcGeometric,
        origin: (usize, usize),
        size: (usize, usize),
        subsampling: (usize, usize),
        sources: (&[i16], &[i16]),
        out: &mut [T],
    ) {
        T::vvc_geometric_blend(self, mask, origin, size, subsampling, sources, out);
    }

    /// [`Dsp::vvc_dmvr_bilinear`] at this depth (H.266 §8.5.3.2.2: `shift1 =
    /// BitDepth − 6`): 10-bit output at every depth, so [`Dsp::vvc_dmvr`]
    /// searches it unchanged.
    ///
    /// # Panics
    /// As [`Dsp::vvc_dmvr_bilinear`].
    pub fn vvc_dmvr_bilinear<T: Pixel>(
        self,
        size: (usize, usize),
        input: &PlaneView<'_, T>,
        phases: (usize, usize),
        out: &mut [i16],
    ) {
        T::vvc_dmvr_bilinear(self, size, input, phases, out);
    }

    /// [`Dsp::vvc_bdof`] at this depth (H.266 §8.5.6.5: `shift4 = Max(3, 15
    /// − BitDepth)`, clipped to the depth; the flow arithmetic on the 14-bit
    /// inputs is the same at every depth).
    ///
    /// # Panics
    /// As [`Dsp::vvc_bdof`].
    pub fn vvc_bdof<T: Pixel>(self, size: (usize, usize), inputs: [&[i16]; 2], out: &mut [T]) {
        T::vvc_bdof(self, size, inputs, out);
    }

    /// [`Dsp::vvc_bdof_pad`] at this depth (`shift3 = Max(2, 14 - BitDepth)`).
    ///
    /// # Panics
    /// As [`Dsp::vvc_bdof_pad`].
    pub fn vvc_bdof_pad<T: Pixel>(
        self,
        size: (usize, usize),
        window: &PlaneView<'_, T>,
        interior: &[i16],
        out: &mut [i16],
    ) {
        T::vvc_bdof_pad(self, size, window, interior, out);
    }

    /// [`crate::vvc_predict_scaled`] at this depth.
    ///
    /// # Panics
    /// As [`crate::vvc_predict_scaled`].
    pub fn vvc_predict_scaled<T: Pixel>(
        self,
        reference: &PlaneView<'_, T>,
        block: &VvcScaledBlock,
        filters: [VvcRprFilter; 2],
        flags: (bool, bool),
        out: &mut [i16],
    ) {
        T::vvc_predict_scaled(self, reference, block, filters, flags, out);
    }

    /// [`Dsp::vvc_dmvr`]: the search reads the 10-bit bilinear output of
    /// [`Self::vvc_dmvr_bilinear`], the same at every depth.
    ///
    /// # Panics
    /// As [`Dsp::vvc_dmvr`].
    #[must_use]
    pub fn vvc_dmvr(self, size: (usize, usize), inputs: [&[i16]; 2]) -> ([i32; 2], bool) {
        self.dsp.vvc_dmvr(size, inputs)
    }

    /// [`Dsp::vvc_prof_refine`]: 14-bit samples in and out at every depth up
    /// to 12 (`dILimit = 1 << Max(13, BitDepth + 1)` is 8192, H.266
    /// §8.5.6.4).
    ///
    /// # Panics
    /// As [`Dsp::vvc_prof_refine`].
    pub fn vvc_prof_refine(
        self,
        samples: &[i16; 36],
        corrections: &[[i8; 2]; 16],
        out: &mut [i16; 16],
    ) {
        self.dsp.vvc_prof_refine(samples, corrections, out);
    }

    /// [`Dsp::hevc_weighted_prediction_centered`] at this depth (the codec
    /// folds `14 − BitDepth` into `weights.shift`; the clip is this depth's).
    ///
    /// # Panics
    /// As [`Dsp::hevc_weighted_prediction`].
    pub fn hevc_weighted_prediction_centered<T: Pixel>(
        self,
        weights: HevcWeights,
        a: &[i16],
        b: &[i16],
        dst: &mut PlaneViewMut<'_, T>,
    ) {
        T::hevc_weighted_prediction_centered(self, weights, a, b, dst);
    }

    /// [`Dsp::hevc_intra_angular`] for any sample type.
    ///
    /// # Panics
    /// As [`Dsp::hevc_intra_angular`].
    pub fn hevc_intra_angular<T: Pixel>(self, refs: &[T], n: usize, angle: i32, out: &mut [T]) {
        T::hevc_intra_angular(self, refs, n, angle, out);
    }

    /// [`Dsp::hevc_intra_planar`] for any sample type.
    ///
    /// # Panics
    /// As [`Dsp::hevc_intra_planar`].
    pub fn hevc_intra_planar<T: Pixel>(self, edges: &PlanarEdges<'_, T>, n: usize, out: &mut [T]) {
        T::hevc_intra_planar(self, edges, n, out);
    }

    /// [`Dsp::hevc_inverse_add`] at this depth: the second inverse pass
    /// shifts by `20 − BitDepth` (HEVC §8.6.4.2) and the sum is clipped to
    /// the depth.
    ///
    /// # Panics
    /// As [`Dsp::hevc_inverse_add`].
    pub fn hevc_inverse_add<T: Pixel>(
        self,
        transform: HevcTransform,
        coeffs: &[i16],
        extent: (usize, usize),
        dst: &mut PlaneViewMut<'_, T>,
    ) {
        T::hevc_inverse_add(self, transform, coeffs, extent, dst);
    }

    /// [`Dsp::hevc_inverse`] at this depth: the residual of a whole block,
    /// the second pass shifting by `20 − BitDepth` (HEVC §8.6.4.2, VVC's
    /// square DCT-II), for decoders that change the residual before adding
    /// it (HEVC cross-component prediction and RDPCM).
    ///
    /// # Panics
    /// As [`Dsp::hevc_inverse`].
    pub fn hevc_inverse(self, transform: HevcTransform, coeffs: &[i16], out: &mut [i16]) {
        if self.depth == BitDepth::EIGHT {
            self.dsp.hevc_inverse(transform, coeffs, out);
        } else {
            crate::txfm::h26x::hevc_high::whole_block(self.dsp, transform, coeffs, out, self.depth);
        }
    }

    /// [`Dsp::hevc_deblock_luma_edge`] at this depth, `tc` and `beta`
    /// already scaled to it (at 8 bits they fit `u8`).
    ///
    /// # Panics
    /// As [`Dsp::hevc_deblock_luma_edge`].
    pub fn hevc_deblock_luma_edge<T: Pixel>(
        self,
        dst: &mut PlaneViewMut<'_, T>,
        at: (usize, usize),
        vertical: bool,
        tc: [i16; 2],
        beta: i16,
    ) {
        T::hevc_deblock_luma_edge(self, dst, at, vertical, tc, beta);
    }

    /// Filter non-exempt 8-line HEVC luma pieces in `dst`, batching disjoint
    /// 8x8 footprints on wide ISAs (`16` lines on AVX2, `32` on AVX-512).
    ///
    /// # Panics
    /// As [`Self::hevc_deblock_luma_edge`] on any piece.
    pub fn hevc_deblock_luma_pieces<T: Pixel>(
        self,
        dst: &mut PlaneViewMut<'_, T>,
        vertical: bool,
        pieces: &[crate::HevcLumaPiece],
    ) {
        T::hevc_deblock_luma_pieces(self, dst, vertical, pieces);
    }

    /// [`Dsp::hevc_deblock_chroma_edge`] at this depth, `tc` scaled to it.
    ///
    /// # Panics
    /// As [`Dsp::hevc_deblock_chroma_edge`].
    pub fn hevc_deblock_chroma_edge<T: Pixel>(
        self,
        dst: &mut PlaneViewMut<'_, T>,
        at: (usize, usize),
        vertical: bool,
        lines: usize,
        tc: [i16; 4],
    ) {
        T::hevc_deblock_chroma_edge(self, dst, at, vertical, lines, tc);
    }

    /// [`Dsp::sao_band_apply_masked`] at this depth: bands of `2^(BitDepth
    /// − 5)` values, `SaoOffsetVal` offsets (scaled to the depth).
    ///
    /// # Panics
    /// As [`Dsp::sao_band_apply_masked`].
    pub fn sao_band_apply_masked<T: Pixel>(
        self,
        position: u8,
        offsets: [i16; 4],
        plane: &mut PlaneViewMut<'_, T>,
        rect: (usize, usize, usize, usize),
        exempt: &[bool],
    ) {
        T::sao_band_apply_masked(self, position, offsets, plane, rect, exempt);
    }

    /// [`Dsp::sao_edge_apply`] at this depth (`SaoOffsetVal` offsets).
    ///
    /// # Panics
    /// As [`Dsp::sao_edge_apply`].
    pub fn sao_edge_apply<T: Pixel>(
        self,
        class: u8,
        offsets: [i16; 4],
        input: &PlaneView<'_, T>,
        out: &mut PlaneViewMut<'_, T>,
        rect: (usize, usize, usize, usize),
    ) {
        T::sao_edge_apply(self, class, offsets, input, out, rect);
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod vvc_tests;
