//! Soundness checks of the safe entry points that hand raw pointers to
//! SIMD kernels: on every ISA this machine runs, a stride or coordinate
//! whose footprint wraps `usize` (and so would pass an unchecked length
//! test with a short slice) must panic before any kernel runs, and a CDEF
//! block list that repeats a block must not reach the two-block kernel
//! with aliased destinations.

use std::panic::{AssertUnwindSafe, catch_unwind};

use nc_common::{PlaneView, PlaneViewMut};
use nc_dsp::{
    Av1TxSize, Av1TxType, BlockSize, CDEF_PADDING, CdefBlock, CdefSource, Dsp, Filter, Isa,
};

/// A stride whose product with 12 wraps to 0: a 13-row footprint of width
/// `w` then computes as just `w`.
const STRIDE_WRAPPING_AT_12: usize = 1 << (usize::BITS - 2);

/// A stride `s` with `rows_minus_one * s` wrapping to `tail`, for odd
/// `rows_minus_one`: `tail` times its inverse modulo 2^64 (Newton's
/// iteration doubles the correct low bits each step).
fn wrapping_stride(rows_minus_one: usize, tail: usize) -> usize {
    assert_eq!(rows_minus_one % 2, 1);
    let mut inverse = rows_minus_one;
    for _ in 0..6 {
        inverse = inverse.wrapping_mul(2_usize.wrapping_sub(rows_minus_one.wrapping_mul(inverse)));
    }
    assert_eq!(rows_minus_one.wrapping_mul(inverse), 1);
    tail.wrapping_mul(inverse)
}

fn supported() -> impl Iterator<Item = Dsp> {
    Isa::ALL.into_iter().filter_map(Dsp::with_isa)
}

fn panics(call: impl FnOnce()) -> bool {
    catch_unwind(AssertUnwindSafe(call)).is_err()
}

#[test]
fn av1_forward_rejects_a_wrapping_stride() {
    let tx = Av1TxSize {
        width_log2: 2,
        height_log2: 2,
    };
    for dsp in supported() {
        let residual = [0_i16; 16];
        let mut out = [0_i16; 16];
        // Footprint 3 * stride + 4 wraps to 8.
        let stride = wrapping_stride(3, 4);
        assert!(
            panics(|| dsp.av1_forward(tx, Av1TxType::DctDct, &residual, stride, &mut out)),
            "{:?}",
            dsp.isa()
        );
    }
}

#[test]
fn h264_forward_rejects_a_wrapping_stride() {
    for dsp in supported() {
        let residual = [0_i16; 16];
        let mut out = [[0_i16; 16]; 2];
        // Two rows of one block: 8 residual rows, footprint 7 * stride + 4,
        // which wraps to 8.
        let stride = wrapping_stride(7, 4);
        assert!(
            panics(|| dsp.h264_forward_4x4(&residual, stride, 1, &mut out)),
            "{:?}",
            dsp.isa()
        );
    }
}

#[test]
fn h264_prediction_rejects_wrapping_strides() {
    let size = BlockSize::new(8, 8).expect("8x8");
    for dsp in supported() {
        let predictor = dsp.h264_predictor(Filter::H264Luma, size);
        let window = [0_u8; 13 * 13];
        let mut dst = [0_u8; 64];
        assert!(
            panics(|| predictor.predict(&window, STRIDE_WRAPPING_AT_12, 2, 2, &mut dst, 8)),
            "window {:?}",
            dsp.isa()
        );
        // Destination footprint 7 * stride + 8 wraps to 16.
        let stride = wrapping_stride(7, 8);
        assert!(
            panics(|| predictor.predict(&window, 13, 2, 2, &mut dst, stride)),
            "destination {:?}",
            dsp.isa()
        );
    }
}

/// A 32x32 plane of a ramp, as CDEF's source and destination.
fn cdef_plane() -> (Vec<u8>, CdefSource) {
    const SIDE: usize = 32;
    let pixels: Vec<u8> = (0..SIDE * SIDE).map(|i| (i * 7 % 251) as u8).collect();
    let mut source = CdefSource::new();
    source.fill_from(&PlaneView::new(&pixels, SIDE, SIDE, SIDE).expect("plane"));
    (pixels, source)
}

#[test]
fn cdef_rejects_wrapping_block_positions() {
    for dsp in supported() {
        let (mut pixels, source) = cdef_plane();
        let mut dst = PlaneViewMut::new(&mut pixels, 32, 32, 32).expect("plane");
        // `x + 4 + reach` wraps to a small column; paired with an interior
        // block of the same strength it would reach the two-block kernel.
        let x = usize::MAX - 2;
        let at = |x| CdefBlock {
            x,
            y: CDEF_PADDING,
            pri: 4,
            dir: 1,
        };
        let blocks = [at(x), at(8)];
        assert!(
            panics(|| dsp.cdef_filter_blocks(4, &source, &blocks, 1, 3, &mut dst)),
            "blocks {:?}",
            dsp.isa()
        );
        let interior = PlaneView::new(&pixels, 32, 32, 32).expect("plane");
        let mut out = vec![0_u8; 32 * 32];
        let mut out = PlaneViewMut::new(&mut out, 32, 32, 32).expect("plane");
        assert!(
            panics(|| dsp.cdef_filter_interior(
                4,
                &interior,
                (x, CDEF_PADDING),
                (4, 1),
                1,
                3,
                &mut out
            )),
            "interior {:?}",
            dsp.isa()
        );
    }
}

/// Filtering a list that repeats an interior block gives what filtering
/// each listed block in turn gives (the two-block kernel never sees the
/// same destination twice).
#[test]
fn cdef_block_lists_may_repeat_a_block() {
    let at = |x, y, dir| CdefBlock { x, y, pri: 6, dir };
    let blocks = [at(8, 8, 2), at(8, 8, 5), at(12, 8, 0), at(16, 12, 7)];
    for dsp in supported() {
        let (pixels, source) = cdef_plane();
        let mut listed = pixels.clone();
        dsp.cdef_filter_blocks(
            4,
            &source,
            &blocks,
            2,
            3,
            &mut PlaneViewMut::new(&mut listed, 32, 32, 32).expect("plane"),
        );
        let mut each = pixels;
        for block in &blocks {
            dsp.cdef_filter(
                4,
                &source,
                (block.x, block.y),
                (block.pri, 2),
                block.dir,
                3,
                &mut PlaneViewMut::new(&mut each, 32, 32, 32).expect("plane"),
            );
        }
        assert_eq!(listed, each, "{:?}", dsp.isa());
    }
}
