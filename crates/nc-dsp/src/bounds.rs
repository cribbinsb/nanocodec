//! Overflow-checked buffer footprints: the one bounds check every safe entry
//! point runs before handing a slice to a raw-pointer kernel.
//!
//! A kernel that walks a `w` x `h` rectangle at `stride` through raw
//! pointers is sound only if the rectangle's exclusive end,
//! `(h - 1) * stride + w`, fits its slice. Written out in plain arithmetic
//! that end wraps in release builds, so a huge stride or coordinate passes
//! a length test with a short slice and the kernel then reads or writes
//! outside it. Every such check in this crate goes through this module,
//! where overflow (and an empty rectangle's `h - 1`) counts as "does not
//! fit". `nc_common::PlaneView::new` validates its geometry the same way,
//! so a view's own width, height and stride are already safe; these
//! helpers cover the raw `(slice, stride)` pairs and the positions inside a
//! view.

/// The exclusive end `(h - 1) * stride + w` of a `w` x `h` rectangle at
/// `stride`, or `None` when `h` is zero or the end overflows `usize`.
#[inline]
pub(crate) fn rect_end(stride: usize, w: usize, h: usize) -> Option<usize> {
    h.checked_sub(1)?.checked_mul(stride)?.checked_add(w)
}

/// Whether `len` samples hold a `w` x `h` rectangle (`h > 0`) at `stride`.
/// Rows may overlap (`stride < w`); use [`covers_rect`] where they must not.
#[inline]
pub(crate) fn holds_rect(len: usize, stride: usize, w: usize, h: usize) -> bool {
    rect_end(stride, w, h).is_some_and(|end| end <= len)
}

/// Whether `len` samples hold a `w` x `h` rectangle (`h > 0`) of disjoint
/// rows (`stride >= w`) at `stride`.
#[inline]
pub(crate) fn covers_rect(len: usize, stride: usize, w: usize, h: usize) -> bool {
    stride >= w && holds_rect(len, stride, w, h)
}

/// Whether the span `pos .. pos + extent` lies inside `0..limit`.
#[inline]
pub(crate) fn span_within(pos: usize, extent: usize, limit: usize) -> bool {
    pos.checked_add(extent).is_some_and(|end| end <= limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_end_is_exact_and_rejects_empty_and_overflow() {
        assert_eq!(rect_end(10, 4, 3), Some(24));
        assert_eq!(rect_end(0, 4, 1), Some(4));
        assert_eq!(rect_end(10, 4, 0), None);
        assert_eq!(rect_end(usize::MAX / 2 + 1, 4, 3), None);
        assert_eq!(rect_end(usize::MAX, 1, 2), None);
    }

    /// The wrapped form of these footprints is tiny: unchecked arithmetic
    /// would accept them against a 64-sample slice.
    #[test]
    fn wrapped_footprints_do_not_fit() {
        let stride = usize::MAX / 2 + 1;
        assert_eq!(2_usize.wrapping_mul(stride).wrapping_add(4), 4);
        assert!(!holds_rect(64, stride, 4, 3));
        assert!(!covers_rect(64, stride, 4, 3));
        assert!(!holds_rect(64, 8, 4, 0));
        assert!(!span_within(usize::MAX - 2, 8, 64));
    }

    #[test]
    fn exact_fits_pass_and_one_short_fails() {
        assert!(covers_rect(24, 10, 4, 3));
        assert!(!covers_rect(23, 10, 4, 3));
        assert!(!covers_rect(100, 3, 4, 3));
        assert!(holds_rect(100, 3, 4, 3));
        assert!(span_within(60, 4, 64));
        assert!(!span_within(61, 4, 64));
    }
}
