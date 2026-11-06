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

use nc_common::PlaneView;

use crate::block::BlockSize;
use crate::cpu::Isa;
use crate::pixel::{self, PixelFns};

/// Pixel kernels for one ISA. Cheap to copy; create one per encoder or
/// decoder instance.
#[derive(Debug, Clone, Copy)]
pub struct Dsp {
    isa: Isa,
    pixel: PixelFns,
}

impl Default for Dsp {
    fn default() -> Self {
        Self::new()
    }
}

impl Dsp {
    /// Kernels for the fastest ISA this CPU and build support.
    #[must_use]
    pub fn new() -> Self {
        Self::with_isa(Isa::best()).expect("Isa::best() is always supported")
    }

    /// Kernels for a specific ISA, or `None` if it cannot run here.
    #[must_use]
    pub fn with_isa(isa: Isa) -> Option<Self> {
        if !isa.is_supported() {
            return None;
        }
        let pixel = match isa {
            Isa::Scalar => pixel::scalar::pixel_fns(),
            #[cfg(target_arch = "x86_64")]
            // SAFETY: AVX2 support was checked just above.
            Isa::Avx2 => unsafe { pixel::avx2::pixel_fns() },
            #[cfg(target_arch = "aarch64")]
            Isa::Neon => pixel::neon::pixel_fns(),
            #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
            Isa::Simd128 => pixel::simd128::pixel_fns(),
            #[allow(unreachable_patterns)]
            _ => unreachable!("is_supported() is false for ISAs not compiled in"),
        };
        Some(Self { isa, pixel })
    }

    /// The ISA these kernels use.
    #[must_use]
    pub fn isa(&self) -> Isa {
        self.isa
    }

    /// Sum of absolute differences between the top-left `size` blocks of
    /// `src` and `rf`.
    ///
    /// # Panics
    ///
    /// If either view is smaller than `size`.
    #[must_use]
    pub fn sad(&self, size: BlockSize, src: &PlaneView<'_>, rf: &PlaneView<'_>) -> u32 {
        check_covers(size, src, "source");
        check_covers(size, rf, "reference");
        let kernel = self.pixel.sad[size.width_class()];
        // SAFETY: both views cover the block (checked above) and the table
        // matches a supported ISA (checked in `with_isa`).
        unsafe {
            kernel(
                src.data(),
                src.stride(),
                rf.data(),
                rf.stride(),
                size.height(),
            )
        }
    }

    /// SAD of the `src` block against four candidate blocks, which must
    /// share a stride (they come from the same reference plane).
    ///
    /// # Panics
    ///
    /// If any view is smaller than `size`, or the candidates' strides differ.
    #[must_use]
    pub fn sad_x4(
        &self,
        size: BlockSize,
        src: &PlaneView<'_>,
        refs: &[PlaneView<'_>; 4],
    ) -> [u32; 4] {
        check_covers(size, src, "source");
        let ref_stride = refs[0].stride();
        for rf in refs {
            check_covers(size, rf, "reference");
            assert_eq!(
                rf.stride(),
                ref_stride,
                "sad_x4 candidates must share a stride"
            );
        }
        let kernel = self.pixel.sad_x4[size.width_class()];
        let ref_data = refs.map(|rf| rf.data());
        // SAFETY: all views cover the block and share `ref_stride` (checked
        // above); the table matches a supported ISA.
        unsafe {
            kernel(
                src.data(),
                src.stride(),
                ref_data,
                ref_stride,
                size.height(),
            )
        }
    }

    /// Sum of absolute Hadamard-transformed differences (see the `pixel`
    /// module docs for tiling and normalisation).
    ///
    /// # Panics
    ///
    /// If either view is smaller than `size`.
    #[must_use]
    pub fn satd(&self, size: BlockSize, src: &PlaneView<'_>, rf: &PlaneView<'_>) -> u32 {
        check_covers(size, src, "source");
        check_covers(size, rf, "reference");
        let (w, h) = (size.width(), size.height());
        let kernel = if w >= 8 && h >= 8 {
            self.pixel.satd_8x8
        } else {
            self.pixel.satd_4x4
        };
        // SAFETY: both views cover the block (checked above) and the table
        // matches a supported ISA (checked in `with_isa`).
        unsafe { kernel(src.data(), src.stride(), rf.data(), rf.stride(), w, h) }
    }
}

fn check_covers(size: BlockSize, view: &PlaneView<'_>, what: &str) {
    assert!(
        view.width() >= size.width() && view.height() >= size.height(),
        "{what} view {}x{} is smaller than the {}x{} block",
        view.width(),
        view.height(),
        size.width(),
        size.height()
    );
}

#[cfg(test)]
mod tests {
    use nc_common::PlaneView;

    use super::Dsp;
    use crate::{BlockSize, Isa};

    #[test]
    fn best_isa_matches_scalar_on_a_simple_block() {
        let src: Vec<u8> = (0..64 * 64).map(|i| (i * 7 % 251) as u8).collect();
        let rf: Vec<u8> = (0..64 * 64).map(|i| (i * 13 % 241) as u8).collect();
        let s = PlaneView::new(&src, 64, 64, 64).unwrap();
        let r = PlaneView::new(&rf, 64, 64, 64).unwrap();
        let scalar = Dsp::with_isa(Isa::Scalar).unwrap();
        let best = Dsp::new();
        for size in BlockSize::all() {
            assert_eq!(
                best.sad(size, &s, &r),
                scalar.sad(size, &s, &r),
                "sad {size:?}"
            );
            assert_eq!(
                best.satd(size, &s, &r),
                scalar.satd(size, &s, &r),
                "satd {size:?}"
            );
        }
    }

    #[test]
    #[should_panic(expected = "smaller than")]
    fn undersized_view_panics() {
        let data = [0u8; 16];
        let v = PlaneView::new(&data, 4, 4, 4).unwrap();
        let _ = Dsp::new().sad(BlockSize::new(8, 8).unwrap(), &v, &v);
    }
}
