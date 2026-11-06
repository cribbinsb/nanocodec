//! AV1 CDEF block filter (AV1 §7.15.2), bit-exact with libaom's
//! `cdef_filter_block_internal` for 8-bit video.
//!
//! The filter reads a **padded 16-bit copy** of the unfiltered plane rather
//! than the plane itself: every sample outside the frame holds
//! [`CDEF_UNAVAILABLE`], `i16::MIN` (`0x8000`; libaom uses
//! `CDEF_VERY_LARGE` and tests for it). Like dav1d's padding, that value
//! can never influence the result, with no test:
//!
//! - `constrain(p - x)` is zero for it: the 16-bit difference wraps to
//!   `0x8000 - x`, whose magnitude shifted by `shift <= 6` is at least 500
//!   as an unsigned value, so the saturating `strength - (|d| >> shift)` is
//!   zero;
//! - as an unsigned value (32768) it never wins the clipping minimum;
//! - as a signed value it never wins the clipping maximum.
//!
//! So the kernels need no per-sample bounds tests, and every tap of a row is
//! one contiguous load. The caller supplies a copy padded by at least
//! [`CDEF_PADDING`] samples on every side.
//!
//! The SIMD kernels take the block's direction as a constant parameter, so
//! every tap is a fixed row and column of a `(n + 4)`-square window that is
//! bounds-checked once per block; AVX2 holds two 8-sample rows per vector
//! and every ISA two 4-sample rows.
//!
//! The direction search (AV1 §7.15.1, libaom `cdef_find_dir`) reads the
//! 8-bit plane directly; see the `direction` module.
//!
//! # Kernel contract
//!
//! Kernels are `unsafe fn`s called only from [`crate::Dsp`], which checks the
//! CPU, that the padded source covers the block plus [`CDEF_PADDING`] on every
//! side, and that the destination covers the block. Loads and stores index
//! their slices, so a broken contract panics rather than reads out of bounds.

#[allow(unsafe_code)]
pub(crate) mod direction;
#[allow(unsafe_code)]
pub(crate) mod generic;
pub(crate) mod scalar;

#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
pub(crate) mod avx2;

#[cfg(target_arch = "aarch64")]
#[allow(unsafe_code)]
pub(crate) mod neon;

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[allow(unsafe_code)]
pub(crate) mod simd128;

/// Value of padded samples outside the frame (module docs).
pub const CDEF_UNAVAILABLE: i16 = i16::MIN;
/// Samples of padding the 16-bit source needs on every side of a block: the
/// filter taps reach two rows and two columns away.
pub const CDEF_PADDING: usize = 2;

/// Filter directions (AV1 `Cdef_Directions`): (row, column) steps of the two
/// primary taps for each of the 8 directions.
pub(crate) const DIRECTIONS: [[(isize, isize); 2]; 8] = [
    [(-1, 1), (-2, 2)],
    [(0, 1), (-1, 2)],
    [(0, 1), (0, 2)],
    [(0, 1), (1, 2)],
    [(1, 1), (2, 2)],
    [(1, 0), (2, 1)],
    [(1, 0), (2, 0)],
    [(1, 0), (2, -1)],
];
/// Primary taps by the parity of the (adjusted) primary strength.
pub(crate) const PRI_TAPS: [[i16; 2]; 2] = [[4, 2], [3, 3]];
/// Secondary taps.
pub(crate) const SEC_TAPS: [i16; 2] = [2, 1];

/// One block's filter, resolved to what the kernels need: strengths, the
/// constraint shifts, the primary taps and the direction.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CdefArgs {
    /// Primary strength (already adjusted for luma); 0 disables the
    /// primary taps.
    pub pri: i16,
    /// Secondary strength (0, 1, 2 or 4); 0 disables the secondary taps.
    pub sec: i16,
    /// `max(0, damping - floor(log2(pri)))`.
    pub pri_shift: u32,
    /// `max(0, damping - floor(log2(sec)))`.
    pub sec_shift: u32,
    /// Primary taps for this strength's parity.
    pub pri_taps: [i16; 2],
    /// Filter direction (0..=7): primary taps along it, secondary taps
    /// along `dir + 2` and `dir + 6`.
    pub dir: usize,
}

impl CdefArgs {
    /// Resolve a block's parameters.
    pub(crate) fn new(pri: u8, sec: u8, dir: u8, damping: u8) -> Self {
        let shift = |strength: u8| -> u32 {
            if strength == 0 {
                0
            } else {
                (u32::from(damping)).saturating_sub(strength.ilog2())
            }
        };
        Self {
            pri: i16::from(pri),
            sec: i16::from(sec),
            pri_shift: shift(pri),
            sec_shift: shift(sec),
            pri_taps: PRI_TAPS[usize::from(pri & 1)],
            dir: usize::from(dir & 7),
        }
    }
}

/// A CDEF kernel: filter the `n`x`n` block whose top-left sample is at
/// `src[origin]` (row stride `stride`) into `dst` (row stride `dst_stride`).
pub(crate) type CdefFn = unsafe fn(
    src: &[i16],
    stride: usize,
    origin: usize,
    args: &CdefArgs,
    dst: &mut [u8],
    dst_stride: usize,
);

/// A direction-search kernel: libaom `cdef_find_dir` on the 8x8 block of
/// 8-bit samples at the start of `src` (row stride `stride`), giving the
/// direction (0..=7) and the directional contrast (`var`).
pub(crate) type FindDirFn = unsafe fn(src: &[u8], stride: usize) -> (u8, i32);

/// The CDEF kernels of one ISA.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CdefFns {
    /// Direction search of 8x8 luma blocks.
    pub find_dir: FindDirFn,
    /// 8x8 blocks (luma).
    pub block8: CdefFn,
    /// 4x4 blocks (4:2:0 chroma).
    pub block4: CdefFn,
}

/// A plane's unfiltered samples as 16-bit values, padded by
/// [`CDEF_PADDING`] samples of [`CDEF_UNAVAILABLE`] on every side: the input
/// [`crate::Dsp::cdef_filter`] reads. Reusable across frames.
#[derive(Debug, Clone, Default)]
pub struct CdefSource {
    data: Vec<i16>,
    stride: usize,
    width: usize,
    height: usize,
}

impl CdefSource {
    /// An empty source; fill it with [`Self::fill_from`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Copy `plane` in, padded. Every element is written (padding
    /// included), so the buffer is reused without clearing it first.
    pub fn fill_from(&mut self, plane: &nc_common::PlaneView<'_>) {
        let (width, height) = (plane.width(), plane.height());
        let stride = width + 2 * CDEF_PADDING;
        let rows = height + 2 * CDEF_PADDING;
        self.data.resize(stride * rows, CDEF_UNAVAILABLE);
        let (top, rest) = self.data.split_at_mut(CDEF_PADDING * stride);
        top.fill(CDEF_UNAVAILABLE);
        let (body, bottom) = rest.split_at_mut(height * stride);
        bottom.fill(CDEF_UNAVAILABLE);
        for (line, row) in body.chunks_exact_mut(stride).zip(plane.rows()) {
            let (left, inner) = line.split_at_mut(CDEF_PADDING);
            let (inner, right) = inner.split_at_mut(width);
            left.fill(CDEF_UNAVAILABLE);
            right.fill(CDEF_UNAVAILABLE);
            for (d, &s) in inner.iter_mut().zip(row) {
                *d = i16::from(s);
            }
        }
        (self.stride, self.width, self.height) = (stride, width, height);
    }

    /// Plane width in samples.
    #[must_use]
    pub fn width(&self) -> usize {
        self.width
    }

    /// Plane height in samples.
    #[must_use]
    pub fn height(&self) -> usize {
        self.height
    }

    /// The unfiltered sample at (`x`, `y`), which must lie inside the plane.
    #[must_use]
    pub fn sample(&self, x: usize, y: usize) -> u8 {
        assert!(
            x < self.width && y < self.height,
            "sample outside the plane"
        );
        self.data[(y + CDEF_PADDING) * self.stride + x + CDEF_PADDING] as u8
    }

    pub(crate) fn data(&self) -> &[i16] {
        &self.data
    }

    pub(crate) fn stride(&self) -> usize {
        self.stride
    }

    /// Index of the sample at (`x`, `y`).
    pub(crate) fn index(&self, x: usize, y: usize) -> usize {
        (y + CDEF_PADDING) * self.stride + x + CDEF_PADDING
    }
}
