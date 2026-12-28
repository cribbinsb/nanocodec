//! [`Dsp`] whole-plane and block copies and colour conversion: RGBA / I420,
//! chroma deinterleave, block copies and plane copies.

use super::Dsp;
use crate::convert::DisplayMatrix;
use nc_common::{PlaneView, PlaneViewMut};

impl Dsp {
    /// Convert packed RGBA rows (`4 * luma.width()` bytes each, alpha
    /// ignored) into limited-range BT.601 I420: every luma sample, and the
    /// chroma of each whole 2x2 group (`convert` module docs).
    ///
    /// # Panics
    ///
    /// If `rgba` is not exactly `4 * width * height` bytes, the chroma
    /// windows differ in stride or do not cover `width / 2` by `height / 2`.
    pub fn rgba_to_i420(
        &self,
        rgba: &[u8],
        luma: &mut PlaneViewMut<'_>,
        cb: &mut PlaneViewMut<'_>,
        cr: &mut PlaneViewMut<'_>,
    ) {
        let (w, h) = (luma.width(), luma.height());
        assert_eq!(rgba.len(), 4 * w * h, "rgba_to_i420: RGBA buffer size");
        assert!(
            cb.stride() == cr.stride()
                && cb.width() >= w / 2
                && cr.width() >= w / 2
                && cb.height() >= h / 2
                && cr.height() >= h / 2,
            "rgba_to_i420: chroma windows do not cover {w}x{h} luma"
        );
        if w == 0 || h == 0 {
            return;
        }
        let (luma_stride, chroma_stride) = (luma.stride(), cb.stride());
        // SAFETY: the views cover the regions the kernel contract requires
        // (checked above and by the view constructors) and the table matches
        // a supported ISA.
        unsafe {
            (self.convert.rgba_to_i420)(
                rgba,
                luma.data_mut(),
                luma_stride,
                cb.data_mut(),
                cr.data_mut(),
                chroma_stride,
                w,
                h,
            );
        }
    }
}

impl Dsp {
    /// Split a semi-planar (NV12) chroma window of interleaved Cb, Cr pairs
    /// into the Cb window `u` and the Cr window `v` (`convert` module docs).
    ///
    /// # Panics
    ///
    /// If `u` and `v` differ in size or `src` is not exactly `2 * u.width()`
    /// bytes by `u.height()` rows.
    pub fn deinterleave_uv(
        &self,
        src: &PlaneView<'_>,
        u: &mut PlaneViewMut<'_>,
        v: &mut PlaneViewMut<'_>,
    ) {
        let (w, h) = (u.width(), u.height());
        assert!(
            (v.width(), v.height()) == (w, h) && (src.width(), src.height()) == (2 * w, h),
            "deinterleave_uv: {}x{} source for {w}x{h} and {}x{} planes",
            src.width(),
            src.height(),
            v.width(),
            v.height()
        );
        if w == 0 || h == 0 {
            return;
        }
        let (u_stride, v_stride) = (u.stride(), v.stride());
        // SAFETY: the views cover the source and destination regions
        // (checked above and by the view constructors) and the table matches
        // a supported ISA.
        unsafe {
            (self.convert.deinterleave_uv)(
                src.data(),
                src.stride(),
                u.data_mut(),
                u_stride,
                v.data_mut(),
                v_stride,
                w,
                h,
            );
        }
    }
}

impl Dsp {
    /// Convert a decoded 4:2:0 picture (`luma` and its half-size `cb`, `cr`
    /// planes) into packed, opaque RGBA rows of `4 * luma.width()` bytes
    /// with `matrix` (`convert` module docs).
    ///
    /// # Panics
    ///
    /// If the chroma planes do not cover `luma.width().div_ceil(2)` by
    /// `luma.height().div_ceil(2)` samples, or `rgba` is not exactly
    /// `4 * luma.width() * luma.height()` bytes.
    pub fn i420_to_rgba(
        &self,
        matrix: DisplayMatrix,
        luma: &PlaneView<'_>,
        cb: &PlaneView<'_>,
        cr: &PlaneView<'_>,
        rgba: &mut [u8],
    ) {
        let (w, h) = (luma.width(), luma.height());
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        assert!(
            cb.width() >= cw && cr.width() >= cw && cb.height() >= ch && cr.height() >= ch,
            "i420_to_rgba: chroma planes do not cover {w}x{h} luma"
        );
        assert_eq!(rgba.len(), 4 * w * h, "i420_to_rgba: RGBA buffer size");
        if w == 0 {
            return;
        }
        // Row pairs share one chroma row; an odd last row goes alone.
        for (pair, out) in rgba.chunks_mut(8 * w).enumerate() {
            let (top, bottom) = out.split_at_mut(4 * w);
            let bottom_luma = if bottom.is_empty() {
                &[][..]
            } else {
                luma.row(2 * pair + 1)
            };
            self.i420_to_rgba_rows(
                matrix,
                [luma.row(2 * pair), bottom_luma],
                [cb.row(pair), cr.row(pair)],
                [top, bottom],
            );
        }
    }

    /// [`Self::i420_to_rgba`] for one row pair, which shares the chroma rows
    /// `[cb, cr]`; `luma[1]` and `rgba[1]` are empty for a lone last row.
    ///
    /// # Panics
    ///
    /// If `luma[1]` has another length than `luma[0]` but none, a chroma row does
    /// not cover the pixels, or an `rgba` row is not exactly 4 bytes a pixel.
    pub fn i420_to_rgba_rows(
        &self,
        matrix: DisplayMatrix,
        luma: [&[u8]; 2],
        [cb, cr]: [&[u8]; 2],
        rgba: [&mut [u8]; 2],
    ) {
        let w = luma[0].len();
        let cw = w.div_ceil(2);
        assert!(
            w > 0
                && (luma[1].is_empty() || luma[1].len() == w)
                && cb.len() >= cw
                && cr.len() >= cw
                && rgba[0].len() == 4 * w
                && rgba[1].len() == 4 * luma[1].len(),
            "i420_to_rgba_rows: row lengths"
        );
        // SAFETY: the rows have the lengths the kernel contract requires
        // (checked above) and the table matches a supported ISA.
        unsafe { (self.convert.i420_to_rgba_rows)(matrix, luma, &cb[..cw], &cr[..cw], rgba) }
    }

    /// The R, G and B of each pixel of `rgba`, packed into three bytes.
    ///
    /// # Panics
    ///
    /// If `rgba` is not 4 bytes a pixel, or `rgb` not exactly 3.
    pub fn rgba_to_rgb(&self, rgba: &[u8], rgb: &mut [u8]) {
        assert!(
            rgba.len().is_multiple_of(4) && rgb.len() == rgba.len() / 4 * 3,
            "rgba_to_rgb: {} bytes into {}",
            rgba.len(),
            rgb.len()
        );
        // SAFETY: the lengths are the kernel contract's (checked above) and the
        // table matches a supported ISA.
        unsafe { (self.convert.rgba_to_rgb)(rgba, rgb) }
    }
}

impl Dsp {
    /// Copy-family dispatch for a decoder-owned prediction workspace.
    #[must_use]
    #[inline]
    pub const fn block_copies(&self) -> crate::BlockCopy {
        self.copies
    }

    /// Copy the source's top-left rectangle covering the destination.
    ///
    /// # Panics
    /// If the source is smaller than the destination.
    #[inline]
    pub fn copy_plane(&self, src: &PlaneView<'_>, dst: &mut PlaneViewMut<'_>) {
        let (w, h, ds) = (dst.width(), dst.height(), dst.stride());
        assert!(
            src.width() >= w && src.height() >= h,
            "copy source too small"
        );
        if w == 0 || h == 0 {
            return;
        }
        let kernel = self.copies.plain_kernel(w);
        // SAFETY: both validated views cover the rectangle and the ISA was checked.
        unsafe { kernel(src.data(), src.stride(), dst.data_mut(), ds, w, h) };
    }
}
