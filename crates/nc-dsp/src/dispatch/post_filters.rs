//! [`Dsp`] in-loop and post filters other than deblocking: CDEF (direction
//! search and the per-plane filter), SAO statistics and application, AV1 loop
//! restoration and film grain, and the VVC adaptive loop filter.

use super::Dsp;
use crate::cdef::{CdefArgs, CdefBlock, CdefFns, CdefSource};
#[cfg(target_arch = "x86_64")]
use crate::cpu::Isa;
use crate::mc::Filter;
use crate::sao::{Rect, SAO_EO_NEIGHBOURS, SaoStats};
use crate::{cdef, sao};
use nc_common::{BitDepth, PlaneView, PlaneViewMut};

/// Geometry and kernels shared by the blocks of one CDEF plane.
pub(crate) struct CdefPlane<'a> {
    source: &'a CdefSource,
    size: usize,
    width: usize,
    height: usize,
    filled_rows: usize,
    destination_stride: usize,
    interior: cdef::CdefFn8,
    edge: cdef::CdefFn,
    border: Option<cdef::CdefBorderFn8>,
}

impl<'a> CdefPlane<'a> {
    #[inline]
    pub(crate) fn new(
        dsp: &Dsp,
        size: usize,
        source: &'a CdefSource,
        dst: &PlaneViewMut<'_>,
    ) -> Self {
        let (interior, edge, index) = match size {
            8 => (dsp.cdef.block8_interior, dsp.cdef.block8, 1),
            4 => (dsp.cdef.block4_interior, dsp.cdef.block4, 0),
            _ => panic!("CDEF blocks are 8x8 or 4x4, not {size}"),
        };
        let (width, height) = (source.width(), source.height());
        assert!(
            width >= size && height >= size,
            "CDEF source smaller than a block"
        );
        assert!(
            dst.width() >= width && dst.height() >= height,
            "CDEF destination smaller than the plane"
        );
        Self {
            source,
            size,
            width,
            height,
            filled_rows: source.filled_rows(),
            destination_stride: dst.stride(),
            interior,
            edge,
            border: dsp.cdef.border.map(|kernels| kernels[index]),
        }
    }

    #[inline]
    pub(crate) fn filter(&self, (x, y): (usize, usize), args: &CdefArgs, dst: &mut [u8]) {
        let reach = crate::CDEF_PADDING;
        assert!(
            x <= self.width - self.size && y <= self.height - self.size,
            "CDEF block outside the plane"
        );
        let (right, bottom) = (x + self.size, y + self.size);
        assert!(
            (bottom + reach).min(self.height) <= self.filled_rows,
            "CDEF block reads source rows not copied yet"
        );
        let stride = self.destination_stride;
        let out = &mut dst[y * stride + x..];
        if x >= reach && y >= reach && right + reach <= self.width && bottom + reach <= self.height
        {
            // SAFETY: the table matches this CPU. The checks above keep
            // every tap inside the plane and its filled rows; index and
            // the kernel's window check catch dropped rows. The
            // destination covers the source plane (checked in new).
            unsafe {
                (self.interior)(
                    self.source.samples(),
                    self.width,
                    self.source.index(x, y),
                    args,
                    out,
                    stride,
                );
            }
        } else if let Some(filter) = self.border {
            // SAFETY: the block and the available source halo are covered
            // above. The selected table matches the current ISA.
            unsafe { filter(self.source, (x, y), args, out, stride) };
        } else {
            let side = self.size + 2 * reach;
            let window = self.source.padded_window(x, y, self.size);
            // SAFETY: as above; the padded window holds the full block
            // plus the filter's reach on each side.
            unsafe {
                (self.edge)(
                    &window[..side * side],
                    side,
                    reach * side + reach,
                    args,
                    out,
                    stride,
                );
            }
        }
    }
}

impl Dsp {
    /// AV1 CDEF direction search (§7.15.1, libaom `cdef_find_dir`) on the
    /// 8x8 block of `plane` whose top-left sample is (`x`, `y`): the
    /// block's direction (0..=7) and its directional contrast (`var`, the
    /// input of libaom's `adjust_strength`).
    ///
    /// # Panics
    ///
    /// If the block does not lie inside `plane`.
    #[must_use]
    pub fn cdef_find_dir(&self, plane: &PlaneView<'_>, (x, y): (usize, usize)) -> (u8, i32) {
        const SIDE: usize = 8;
        assert!(
            x + SIDE <= plane.width() && y + SIDE <= plane.height(),
            "CDEF direction block outside the plane"
        );
        let stride = plane.stride();
        // SAFETY: the table matches this CPU (built after `is_supported`);
        // the kernel indexes its slice, which starts at the block.
        unsafe { (self.cdef.find_dir)(&plane.data()[y * stride + x..], stride) }
    }

    /// Visit the directions of coded CDEF units in the input order.
    /// Adjacent units in one row share a 16-byte load on Ice Lake.
    ///
    /// # Panics
    ///
    /// If any 8×8 unit lies outside the plane.
    pub fn cdef_visit_directions<T>(
        &self,
        plane: &PlaneView<'_>,
        units: impl IntoIterator<Item = ((usize, usize), T)>,
        mut visit: impl FnMut((usize, usize), T, (u8, i32)),
    ) {
        #[cfg(target_arch = "x86_64")]
        if self.isa == Isa::Avx512 {
            let mut units = units.into_iter().peekable();
            let last_x = plane.width().checked_sub(16);
            let last_y = plane.height().checked_sub(8);
            while let Some(((x, y), entry)) = units.next() {
                if last_x.is_some_and(|last| x <= last)
                    && last_y.is_some_and(|last| y <= last)
                    && let Some((next, other)) = units.next_if(|(next, _)| *next == (x + 8, y))
                {
                    let stride = plane.stride();
                    // SAFETY: supported Ice Lake table. The checked geometry
                    // covers sixteen bytes across eight rows.
                    let [a, b] = unsafe {
                        crate::cdef::direction_avx2::avx512::find_pair(
                            &plane.data()[y * stride + x..],
                            stride,
                        )
                    };
                    visit((x, y), entry, a);
                    visit(next, other, b);
                } else {
                    visit((x, y), entry, self.cdef_find_dir(plane, (x, y)));
                }
            }
            return;
        }
        for (origin, entry) in units {
            visit(origin, entry, self.cdef_find_dir(plane, origin));
        }
    }

    /// AV1 CDEF (§7.15.2) on the `size` x `size` block (`size` 8 for luma,
    /// 4 for 4:2:0 chroma) whose top-left sample is (`x`, `y`): read from the
    /// unfiltered `src`, written to the same position of `dst`, which views
    /// the whole plane. `pri` is the (luma-adjusted) primary strength
    /// (0..=15), `sec` the secondary strength (0, 1, 2 or 4), `dir` the
    /// block's direction (0..=7) and `damping` the plane's damping
    /// (`CdefDamping`, one less for chroma). Bit-exact with libaom.
    ///
    /// # Panics
    ///
    /// If `size` is not 4 or 8, a strength is out of range, the block does
    /// not lie inside `src`, or `dst` is smaller than `src`.
    #[allow(clippy::too_many_arguments)]
    pub fn cdef_filter(
        &self,
        size: usize,
        src: &CdefSource,
        (x, y): (usize, usize),
        (pri, sec): (u8, u8),
        dir: u8,
        damping: u8,
        dst: &mut PlaneViewMut<'_>,
    ) {
        assert!(
            pri <= 15 && matches!(sec, 0 | 1 | 2 | 4),
            "CDEF strength out of range"
        );
        let args = CdefArgs::new(pri, sec, dir, damping);
        CdefPlane::new(self, size, src, dst).filter((x, y), &args, dst.data_mut());
    }

    /// [`Dsp::cdef_filter`] on every block of `blocks`, which share `size`,
    /// the secondary strength and the damping: one call per plane, so the
    /// argument checks and strength set-up are paid once. Where the ISA has
    /// a two-block 4x4 kernel, interior 4x4 blocks of equal primary strength
    /// are filtered two at a time (each block is independent: it reads only
    /// `src` and writes only its own samples).
    ///
    /// # Panics
    ///
    /// As [`Dsp::cdef_filter`], for any block.
    pub fn cdef_filter_blocks(
        &self,
        size: usize,
        src: &CdefSource,
        blocks: &[CdefBlock],
        sec: u8,
        damping: u8,
        dst: &mut PlaneViewMut<'_>,
    ) {
        match self.cdef.block4_interior_pair {
            Some(pair) if size == 4 => {
                self.cdef_filter_block_pairs(pair, src, blocks, sec, damping, dst);
            }
            _ => self.cdef_filter_each_block(size, src, blocks, sec, damping, dst),
        }
    }

    /// [`Dsp::cdef_filter_blocks`] of 4x4 blocks with the two-block kernel
    /// `pair`: consecutive interior blocks of equal primary strength go
    /// through it; edge blocks and any left without a partner go one at a
    /// time.
    fn cdef_filter_block_pairs(
        &self,
        pair: cdef::CdefPairFn8,
        src: &CdefSource,
        blocks: &[CdefBlock],
        sec: u8,
        damping: u8,
        dst: &mut PlaneViewMut<'_>,
    ) {
        const SIZE: usize = 4;
        assert!(matches!(sec, 0 | 1 | 2 | 4), "CDEF strength out of range");
        if blocks.is_empty() {
            return;
        }
        // Checks the destination covers the plane, and filters the blocks
        // that do not go through `pair`, one at a time as they come.
        let plane = CdefPlane::new(self, SIZE, src, dst);
        let reach = crate::CDEF_PADDING;
        let (width, height) = (src.width(), src.height());
        let filled_rows = src.filled_rows();
        let dst_stride = dst.stride();
        let mut by_strength: [Option<CdefArgs>; 16] = [None; 16];
        let mut waiting: Option<CdefBlock> = None;
        let dst_data = dst.data_mut();
        let filter_single =
            |block: CdefBlock, by_strength: &mut [Option<CdefArgs>; 16], dst_data: &mut [u8]| {
                assert!(block.pri <= 15, "CDEF strength out of range");
                let args = by_strength[usize::from(block.pri)]
                    .get_or_insert_with(|| CdefArgs::new(block.pri, sec, 0, damping))
                    .with_dir(block.dir);
                plane.filter((block.x, block.y), &args, dst_data);
            };
        for &block in blocks {
            let (x, y) = (block.x, block.y);
            // Overflow-checked: a block near `usize::MAX` is not interior.
            let interior = x >= reach
                && y >= reach
                && crate::bounds::span_within(x, SIZE + reach, width)
                && crate::bounds::span_within(y, SIZE + reach, height);
            if !interior {
                filter_single(block, &mut by_strength, dst_data);
                continue;
            }
            match waiting.take() {
                // The pair kernel writes through two pointers at once, so
                // the two blocks must not overlap (a list may repeat one).
                Some(first)
                    if first.pri == block.pri
                        && (first.x.abs_diff(x) >= SIZE || first.y.abs_diff(y) >= SIZE) =>
                {
                    assert!(block.pri <= 15, "CDEF strength out of range");
                    assert!(
                        first.y.max(y) + SIZE + reach <= filled_rows,
                        "CDEF block reads source rows not copied yet"
                    );
                    let args = by_strength[usize::from(block.pri)]
                        .get_or_insert_with(|| CdefArgs::new(block.pri, sec, 0, damping));
                    let base = dst_data.as_mut_ptr();
                    // SAFETY: the table matches this CPU (built after
                    // `is_supported`); both blocks are interior, so every
                    // tap lies inside the plane rows `src.samples()` holds
                    // (checked above, and by the kernel's window checks).
                    // Both blocks lie inside the plane `dst_data` views
                    // (`dst` is at least the source's size, checked by
                    // `CdefPlane::new`) and are at least 4 apart in a
                    // coordinate (the match guard), so the two
                    // destinations do not overlap and `dst_data` is not
                    // otherwise used during the call.
                    unsafe {
                        pair(
                            [src.samples(); 2],
                            width,
                            [src.index(first.x, first.y), src.index(x, y)],
                            args,
                            [usize::from(first.dir), usize::from(block.dir)],
                            [
                                base.add(first.y * dst_stride + first.x),
                                base.add(y * dst_stride + x),
                            ],
                            dst_stride,
                        );
                    }
                }
                unpaired => {
                    if let Some(first) = unpaired {
                        filter_single(first, &mut by_strength, dst_data);
                    }
                    waiting = Some(block);
                }
            }
        }
        if let Some(last) = waiting {
            filter_single(last, &mut by_strength, dst_data);
        }
    }

    /// [`Dsp::cdef_filter_blocks`] one block at a time.
    fn cdef_filter_each_block(
        &self,
        size: usize,
        src: &CdefSource,
        blocks: &[CdefBlock],
        sec: u8,
        damping: u8,
        dst: &mut PlaneViewMut<'_>,
    ) {
        assert!(matches!(sec, 0 | 1 | 2 | 4), "CDEF strength out of range");
        if blocks.is_empty() {
            return;
        }
        let plane = CdefPlane::new(self, size, src, dst);
        let out = dst.data_mut();
        // Strength-derived arguments, by primary strength.
        let mut by_strength: [Option<CdefArgs>; 16] = [None; 16];
        for block in blocks {
            assert!(block.pri <= 15, "CDEF strength out of range");
            let args = by_strength[usize::from(block.pri)]
                .get_or_insert_with(|| CdefArgs::new(block.pri, sec, 0, damping))
                .with_dir(block.dir);
            plane.filter((block.x, block.y), &args, out);
        }
    }

    /// The CDEF kernels of this instance's ISA.
    pub(crate) fn cdef_kernels(&self) -> &CdefFns {
        &self.cdef
    }

    /// CDEF of the `size` x `size` block (8 or 4) at (`x`, `y`) of `dst`
    /// from its unfiltered rows in `src`, with resolved arguments `args`:
    /// the 8-bit kernel when every tap is inside the plane, the padded
    /// 16-bit one otherwise.
    ///
    /// # Panics
    ///
    /// If `size` is not 4 or 8, the block is not inside the plane, `src`
    /// does not hold the rows it reads, or `dst` is smaller than `src`.
    #[inline]
    pub(crate) fn cdef_filter_block_at(
        &self,
        size: usize,
        src: &CdefSource,
        (x, y): (usize, usize),
        args: &CdefArgs,
        dst: &mut PlaneViewMut<'_>,
    ) {
        CdefPlane::new(self, size, src, dst).filter((x, y), args, dst.data_mut());
    }

    /// [`Dsp::cdef_filter`] reading the unfiltered 8-bit plane `src`
    /// directly, for a block whose taps all lie inside it: at least
    /// [`crate::CDEF_PADDING`] samples from every edge of `src`. Bit-exact
    /// with [`Dsp::cdef_filter`] on such blocks.
    ///
    /// # Panics
    ///
    /// If `size` is not 4 or 8, a strength is out of range, the block is
    /// closer than [`crate::CDEF_PADDING`] to an edge of `src`, or `dst` is
    /// smaller than `src`.
    #[allow(clippy::too_many_arguments)]
    pub fn cdef_filter_interior(
        &self,
        size: usize,
        src: &PlaneView<'_>,
        (x, y): (usize, usize),
        (pri, sec): (u8, u8),
        dir: u8,
        damping: u8,
        dst: &mut PlaneViewMut<'_>,
    ) {
        let kernel = match size {
            8 => self.cdef.block8_interior,
            4 => self.cdef.block4_interior,
            _ => panic!("CDEF blocks are 8x8 or 4x4, not {size}"),
        };
        assert!(
            pri <= 15 && matches!(sec, 0 | 1 | 2 | 4),
            "CDEF strength out of range"
        );
        let reach = crate::CDEF_PADDING;
        assert!(
            x >= reach
                && y >= reach
                && crate::bounds::span_within(x, size + reach, src.width())
                && crate::bounds::span_within(y, size + reach, src.height()),
            "CDEF block within {reach} samples of the plane's edge"
        );
        assert!(
            dst.width() >= src.width() && dst.height() >= src.height(),
            "CDEF destination smaller than the plane"
        );
        let args = CdefArgs::new(pri, sec, dir, damping);
        let dst_stride = dst.stride();
        let dst_data = &mut dst.data_mut()[y * dst_stride + x..];
        // SAFETY: the table matches this CPU (built after `is_supported`);
        // every tap of the block lies inside `src` (checked above), and
        // `dst_data` starts at the block, which lies inside the plane `dst`
        // views.
        unsafe {
            kernel(
                src.data(),
                src.stride(),
                y * src.stride() + x,
                &args,
                dst_data,
                dst_stride,
            );
        }
    }

    /// HEVC SAO edge-offset statistics (`sao` module docs) of class `class`
    /// (0..=3) over the samples `x0..x1` x `y0..y1` of the reconstruction
    /// `rec`, against `src`. Both views are whole planes of equal size.
    ///
    /// # Panics
    ///
    /// If the views differ in size, `class > 3`, or a sample of the
    /// rectangle has a neighbour outside the plane.
    #[must_use]
    pub fn sao_edge_stats(
        &self,
        class: u8,
        src: &PlaneView<'_>,
        rec: &PlaneView<'_>,
        (x0, y0, x1, y1): (usize, usize, usize, usize),
    ) -> SaoStats {
        assert!(
            src.width() == rec.width() && src.height() == rec.height(),
            "SAO planes differ in size"
        );
        let rect = sao_rect(class, rec.width(), rec.height(), (x0, y0, x1, y1));
        let offs = sao_offsets(class, rec.stride());
        // SAFETY: the table matches this CPU; `sao_rect` checked that the
        // rectangle and every neighbour lie inside both planes.
        unsafe {
            (self.sao.stats)(
                src.data(),
                src.stride(),
                rec.data(),
                rec.stride(),
                offs,
                rect,
            )
        }
    }

    /// Estimate SAO statistics from one row per group, weighted by group size.
    /// Neighbours retain their original row positions, so vertical and diagonal
    /// edge classification is unchanged. A step of1 processes every sample.
    ///
    /// # Panics
    /// As [`Self::sao_edge_stats`], or if `row_step` is outside 1..=4.
    #[must_use]
    pub fn sao_edge_stats_sampled(
        &self,
        class: u8,
        src: &PlaneView<'_>,
        rec: &PlaneView<'_>,
        bounds: (usize, usize, usize, usize),
        row_step: usize,
    ) -> SaoStats {
        assert!((1..=4).contains(&row_step));
        assert!(src.width() == rec.width() && src.height() == rec.height());
        let mut rect = sao_rect(class, rec.width(), rec.height(), bounds);
        rect.row_step = row_step;
        let end = rect.y1;
        let remainder = (end - rect.y0) % row_step;
        rect.y1 -= remainder;
        let offs = sao_offsets(class, rec.stride());
        // SAFETY: the CPU table matches this machine and sao_rect validated
        // every neighbour. Sampling visits a subset of that checked rectangle.
        let mut out = unsafe {
            (self.sao.stats)(
                src.data(),
                src.stride(),
                rec.data(),
                rec.stride(),
                offs,
                rect,
            )
        };
        for c in 0..4 {
            out.sum[c] *= row_step as i64;
            out.count[c] *= row_step as i64;
        }
        if remainder != 0 {
            rect.y0 = rect.y1;
            rect.y1 = rect.y0 + 1;
            // SAFETY: this final sampled row is inside the same checked window.
            let last = unsafe {
                (self.sao.stats)(
                    src.data(),
                    src.stride(),
                    rec.data(),
                    rec.stride(),
                    offs,
                    rect,
                )
            };
            for c in 0..4 {
                out.sum[c] += last.sum[c] * remainder as i64;
                out.count[c] += last.count[c] * remainder as i64;
            }
        }
        out
    }

    /// SAO band-offset statistics (`sao::band_stats`): per band, the sum of
    /// `src − rec` and the count over `x0..x1` x `y0..y1`, from every
    /// `row_step`-th row weighted back to the full count (as
    /// [`Self::sao_edge_stats_sampled`]). One scalar kernel serves every ISA:
    /// the statistics are a histogram, which does not vectorise (the
    /// module's docs).
    ///
    /// # Panics
    ///
    /// If the views differ in size, the rectangle lies outside them, it
    /// covers more than [`crate::MAX_BAND_SAMPLES`] samples, or `row_step`
    /// is outside 1..=4.
    #[must_use]
    pub fn sao_band_stats_sampled(
        &self,
        src: &PlaneView<'_>,
        rec: &PlaneView<'_>,
        (x0, y0, x1, y1): (usize, usize, usize, usize),
        row_step: usize,
    ) -> crate::SaoBandStats {
        assert!((1..=4).contains(&row_step));
        assert!(
            src.width() == rec.width() && src.height() == rec.height(),
            "SAO planes differ in size"
        );
        assert!(x1 <= rec.width() && y1 <= rec.height());
        sao::band_stats(
            (src.data(), src.stride()),
            (rec.data(), rec.stride()),
            (x0, y0, x1.max(x0), y1.max(y0)),
            row_step,
        )
    }

    /// Apply four signed SAO band offsets over an exclusive-end rectangle.
    /// Shared 8-bit HEVC/VVC arithmetic with a wrapping five-bit band index.
    /// # Panics
    /// If the band position or rectangle is out of range.
    pub fn sao_band_apply(
        &self,
        position: u8,
        offsets: [i8; 4],
        plane: &mut PlaneViewMut<'_>,
        bounds: (usize, usize, usize, usize),
    ) {
        self.sao_band_apply_masked(position, offsets, plane, bounds, &[]);
    }

    /// Apply SAO band offsets while leaving PCM-exempt samples unchanged.
    /// `exempt` is empty or tightly packed in rectangle row order; true skips
    /// a sample. The rectangle uses exclusive end points.
    /// # Panics
    /// If the position, rectangle, or exemption mask length is invalid.
    pub fn sao_band_apply_masked(
        &self,
        position: u8,
        offsets: [i8; 4],
        plane: &mut PlaneViewMut<'_>,
        (x0, y0, x1, y1): (usize, usize, usize, usize),
        exempt: &[bool],
    ) {
        assert!(
            position < 32 && x0 <= x1 && x1 <= plane.width() && y0 <= y1 && y1 <= plane.height()
        );
        assert!(exempt.is_empty() || exempt.len() == (x1 - x0) * (y1 - y0));
        let stride = plane.stride();
        let rect = Rect {
            x0,
            y0,
            x1,
            y1,
            row_step: 1,
        };
        // SAFETY: plane construction validates backing storage and stride;
        // the rectangle and packed mask are checked above, ISA by dispatch.
        unsafe {
            (self.sao.band)(plane.data_mut(), stride, rect, position, offsets, exempt);
        }
    }

    /// Apply HEVC SAO edge offsets of class `class` (0..=3) to the samples
    /// `x0..x1` x `y0..y1`: classify from `input` (the deblocked plane) and
    /// write `clamp(sample + offsets[category - 1])` to `out`. Both views are
    /// whole planes of equal size.
    ///
    /// # Panics
    ///
    /// As [`Self::sao_edge_stats`].
    pub fn sao_edge_apply(
        &self,
        class: u8,
        offsets: [i8; 4],
        input: &PlaneView<'_>,
        out: &mut PlaneViewMut<'_>,
        (x0, y0, x1, y1): (usize, usize, usize, usize),
    ) {
        assert!(
            input.width() == out.width() && input.height() == out.height(),
            "SAO planes differ in size"
        );
        let rect = sao_rect(class, input.width(), input.height(), (x0, y0, x1, y1));
        let offs = sao_offsets(class, input.stride());
        let out_stride = out.stride();
        // SAFETY: as for `sao_edge_stats`.
        unsafe {
            (self.sao.apply)(
                input.data(),
                input.stride(),
                out.data_mut(),
                out_stride,
                offs,
                offsets,
                rect,
            );
        }
    }
}

/// Check an SAO rectangle against class `class`'s neighbours in a
/// `width` x `height` plane.
pub(crate) fn sao_rect(
    class: u8,
    width: usize,
    height: usize,
    (x0, y0, x1, y1): (usize, usize, usize, usize),
) -> Rect {
    assert!(class < 4, "SAO edge-offset class {class} out of range");
    let [(ax, ay), (bx, by)] = SAO_EO_NEIGHBOURS[usize::from(class)];
    let reach = |a: isize, b: isize| (usize::from(a < 0 || b < 0), usize::from(a > 0 || b > 0));
    let (left, right) = reach(ax, bx);
    let (top, bottom) = reach(ay, by);
    let empty = x0 >= x1 || y0 >= y1;
    assert!(
        empty || (x0 >= left && x1 + right <= width && y0 >= top && y1 + bottom <= height),
        "SAO rectangle or its neighbours outside the plane"
    );
    Rect {
        x0,
        y0,
        x1: x1.max(x0),
        y1: y1.max(y0),
        row_step: 1,
    }
}

/// Index offsets of class `class`'s two neighbours at row stride `stride`.
pub(crate) fn sao_offsets(class: u8, stride: usize) -> (isize, isize) {
    let [(ax, ay), (bx, by)] = SAO_EO_NEIGHBOURS[usize::from(class)];
    let stride = stride as isize;
    (ay * stride + ax, by * stride + bx)
}

impl Dsp {
    /// One block row (four rows) of the H.266 luma ALF (`vvc_alf` module
    /// docs): `rows[r]` are the seven rows the taps of `out[r]` read (`dy`
    /// −3..=3), each starting [`VVC_ALF_REACH`](crate::VVC_ALF_REACH)
    /// columns left of `out[r][0]`; `coefficients[i]` filters columns
    /// `4i..4i + 4` of every row; row `r`'s tap sum is rounded by
    /// `shifts[r]`. Coefficients must lie within −128..=127 (§7.4.3.18
    /// `AlfCoeffL`); kernels may narrow them to bytes.
    /// # Panics
    /// If the output rows differ in length, a row is shorter than their
    /// length + 6, the coefficients do not cover them in 4-sample blocks, or
    /// a shift is outside 1..=16.
    pub fn vvc_alf_filter_block_row(
        &self,
        rows: &[[&[u8]; 7]; crate::VVC_ALF_BLOCK],
        coefficients: &[[i16; crate::VVC_ALF_TAPS]],
        shifts: &[u32; crate::VVC_ALF_BLOCK],
        out: &mut [&mut [u8]; crate::VVC_ALF_BLOCK],
    ) {
        crate::vvc_alf::check_filter_block_row(rows, coefficients, shifts, out);
        // SAFETY: the table matches this CPU; the lengths are checked above.
        unsafe { (self.vvc_alf.filter_block_row)(rows, coefficients, shifts, out) }
    }

    /// Four-row block row of [`Self::vvc_alf_filter_clipped_row`], sharing
    /// each 4x4 block's expanded coefficients and `AlfClip` limits across its
    /// four rows.
    ///
    /// # Panics
    /// As [`Self::vvc_alf_filter_clipped_row`].
    pub fn vvc_alf_filter_clipped_block_row(
        &self,
        rows: &[[&[u8]; 7]; crate::VVC_ALF_BLOCK],
        coefficients: &[[i16; crate::VVC_ALF_TAPS]],
        limits: &[[i16; crate::VVC_ALF_TAPS]],
        shifts: &[u32; crate::VVC_ALF_BLOCK],
        out: &mut [&mut [u8]; crate::VVC_ALF_BLOCK],
    ) {
        crate::vvc_alf::check_clipped_block_row(
            rows,
            coefficients,
            limits,
            shifts,
            out,
            BitDepth::EIGHT,
        );
        // SAFETY: the table matches this CPU; shape checks ran above and the
        // kernel validates coefficients and limits.
        unsafe {
            (self.vvc_alf.clipped_block_row)(
                rows,
                coefficients,
                limits,
                shifts,
                out,
                BitDepth::EIGHT,
            );
        }
    }

    /// Filter an 8-bit luma row with individually clipped tap differences.
    /// Rows are prepared by the shared ALF boundary/edge-extension controller;
    /// each block of four samples selects twelve coefficients and clip limits
    /// (`AlfClip` at 8 bits, [`crate::vvc_alf_clip_value`]).
    ///
    /// # Panics
    /// If rows/tables are short, limits are invalid, or shift is not seven/ten.
    pub fn vvc_alf_filter_clipped_row(
        &self,
        rows: &[&[u8]; 7],
        coefficients: &[[i16; crate::VVC_ALF_TAPS]],
        limits: &[[i16; crate::VVC_ALF_TAPS]],
        shift: u32,
        out: &mut [u8],
    ) {
        crate::vvc_alf::check_clipped_row(rows, coefficients, limits, shift, out, BitDepth::EIGHT);
        // SAFETY: the table matches this CPU; lengths and ranges are checked above.
        unsafe {
            (self.vvc_alf.clipped_row)(rows, coefficients, limits, shift, out, BitDepth::EIGHT);
        }
    }

    /// Filter an 8-bit chroma row with the six symmetric 5x5 ALF taps.
    /// Rows use the luma kernel's three-sample padding and boundary preparation.
    ///
    /// # Panics
    /// If rows are short, coefficients/limits are invalid, or shift is not 7/10.
    pub fn vvc_alf_filter_chroma_row(
        &self,
        rows: &[&[u8]; 7],
        coefficients: [i16; 6],
        limits: [i16; 6],
        shift: u32,
        out: &mut [u8],
    ) {
        crate::vvc_alf::check_chroma_row(rows, coefficients, limits, shift, out, BitDepth::EIGHT);
        // SAFETY: the table matches this CPU; lengths and ranges are checked above.
        unsafe {
            (self.vvc_alf.chroma_row)(rows, coefficients, limits, shift, out, BitDepth::EIGHT);
        }
    }

    /// Apply seven luma differences to a chroma row, with 8-bit correction clipping.
    /// Rows are ordered y−1, y, y+1, y+2 and have one horizontal padding sample.
    /// The codec prepares virtual-boundary row substitutions before this call.
    ///
    /// # Panics
    /// If rows are short or coefficients exceed the normative ±64 range.
    pub fn vvc_alf_cross_row(&self, rows: &[&[u8]; 4], coefficients: [i16; 7], out: &mut [u8]) {
        crate::vvc_alf::check_cross_row(rows, coefficients, out);
        // SAFETY: the table matches this CPU; lengths and ranges are checked above.
        unsafe { (self.vvc_alf.cross_row)(rows, coefficients, out, BitDepth::EIGHT) }
    }

    /// Interpolate an 8-bit rectangle into signed samples with six fractional bits.
    /// The source starts at the filter window's upper-left, as for `predict`
    /// ([`crate::DepthKernels::predict_high_precision`] for deeper samples).
    ///
    /// # Panics
    /// If the filter is not HEVC/VVC, dimensions are outside 2..=64, phases
    /// are invalid, the alternate half filter is selected outside VVC luma,
    /// or either buffer is too small.
    pub fn predict_high_precision(
        &self,
        filter: Filter,
        size: (usize, usize),
        window: &PlaneView<'_>,
        phases: (usize, usize),
        alternate_half: bool,
        out: &mut [i16],
    ) {
        crate::mc::precision::check_high_precision(filter, size, window, phases, alternate_half);
        // SAFETY: the table matches this CPU; `check_high_precision` validated
        // `filter`, `size`, `window`, and `phases`, and the kernel slices `out`.
        unsafe {
            (self.high_precision)(
                filter,
                size,
                window,
                phases,
                alternate_half,
                out,
                BitDepth::EIGHT,
            );
        }
    }

    /// The Laplacian sums of one ALF classification grid row (`vvc_alf`
    /// module docs): `rows` are the rows above, at, below and two below
    /// it, each starting 3 columns left of column 0 (group `q` covers
    /// columns `4q − 2 ..= 4q + 1`);
    /// `out[q]` is group `q`'s `[vertical, horizontal, diagonal 0,
    /// diagonal 1]`.
    /// # Panics
    /// If a row is shorter than `4 * out.len() + 2`.
    pub fn vvc_alf_laplacians(&self, rows: &[&[u8]; 4], out: &mut [[u16; 4]]) {
        crate::vvc_alf::check_laplacians(rows, out);
        // SAFETY: the table matches this CPU; the lengths are checked above.
        unsafe { (self.vvc_alf.laplacians)(rows, out) }
    }

    /// The ALF encoder's statistics samples at columns `4i`, `i < count`:
    /// sample `i` holds, at lane `VVC_ALF_TRANSPOSES[transposes[i]][k]`,
    /// the tap sum `a + b − 2c` of tap `k`, at lane 12 the error `c −
    /// source[4i]`, zeros after. `rows` as one row's for [`Self::vvc_alf_filter_block_row`];
    /// `source` the original row from column 0.
    /// # Panics
    /// If `count` exceeds [`VVC_ALF_SAMPLES`](crate::VVC_ALF_SAMPLES), a
    /// row is shorter than `4 * count + 6`, `source` does not reach column
    /// `4 * (count − 1)`, or a transpose index exceeds 3.
    pub fn vvc_alf_samples(
        &self,
        rows: &[&[u8]; 7],
        source: &[u8],
        transposes: &[u8; crate::VVC_ALF_SAMPLES],
        count: usize,
        out: &mut [[i16; crate::VVC_ALF_SAMPLE_LANES]; crate::VVC_ALF_SAMPLES],
    ) {
        use crate::vvc_alf::{VVC_ALF_REACH, VVC_ALF_SAMPLE_STEP, VVC_ALF_SAMPLES};
        assert!(count <= VVC_ALF_SAMPLES);
        assert!(
            rows.iter()
                .all(|row| row.len() >= VVC_ALF_SAMPLE_STEP * count + 2 * VVC_ALF_REACH)
        );
        assert!(count == 0 || source.len() > VVC_ALF_SAMPLE_STEP * (count - 1));
        assert!(transposes.iter().all(|&t| t < 4));
        // SAFETY: the table matches this CPU; the lengths are checked above.
        unsafe { (self.vvc_alf.samples)(rows, source, transposes, count, out) }
    }

    /// Add the Gram matrix of `rows` into `out`: `Σ_x rows[i][x] ·
    /// rows[j][x]` into `out[gram_index(n, i, j)]` for every `i ≤ j < n`
    /// (`crate::gram`). The statistics of least-squares filter design (the
    /// AV1 Wiener restoration search).
    ///
    /// # Panics
    ///
    /// If there are more than [`GRAM_MAX_ROWS`](crate::GRAM_MAX_ROWS) rows,
    /// their lengths differ or are not a multiple of
    /// [`GRAM_ROW_ALIGN`](crate::GRAM_ROW_ALIGN) up to
    /// [`GRAM_ROW_MAX_LEN`](crate::GRAM_ROW_MAX_LEN), or `out` is shorter
    /// than [`gram_terms`](crate::gram_terms)`(n)`. Values beyond
    /// ±[`GRAM_MAX_MAGNITUDE`](crate::GRAM_MAX_MAGNITUDE) may wrap.
    pub fn gram_rows(&self, rows: &[&[i16]], out: &mut [i64]) {
        use crate::gram::{GRAM_MAX_ROWS, GRAM_ROW_ALIGN, GRAM_ROW_MAX_LEN, gram_terms};
        let len = rows.first().map_or(0, |row| row.len());
        assert!(rows.len() <= GRAM_MAX_ROWS && out.len() >= gram_terms(rows.len()));
        assert!(len.is_multiple_of(GRAM_ROW_ALIGN) && len <= GRAM_ROW_MAX_LEN);
        assert!(rows.iter().all(|row| row.len() == len));
        // SAFETY: the table matches this CPU; the lengths are checked above.
        unsafe { (self.gram_rows)(rows, out) }
    }

    /// The packed upper triangle (`out[vvc_alf_gram_index(i, j)]`, `i ≤
    /// j`; the rest of `out` zero) of the Gram matrix `Σ_n samples[n][i] ·
    /// samples[n][j]` of ALF statistics samples (tap sums, then the error)
    /// over their first
    /// [`VVC_ALF_GRAM_COLUMNS`](crate::VVC_ALF_GRAM_COLUMNS) lanes. Values
    /// must lie within
    /// ±[`VVC_ALF_GRAM_MAX_MAGNITUDE`](crate::VVC_ALF_GRAM_MAX_MAGNITUDE);
    /// beyond it the sums may wrap.
    /// # Panics
    /// If the number of samples is odd (pad with a zero sample) or exceeds
    /// [`VVC_ALF_GRAM_MAX_SAMPLES`](crate::VVC_ALF_GRAM_MAX_SAMPLES).
    pub fn vvc_alf_gram(
        &self,
        samples: &[[i16; crate::VVC_ALF_SAMPLE_LANES]],
        out: &mut [i32; crate::VVC_ALF_DOT_LANES],
    ) {
        use crate::vvc_alf::{VVC_ALF_GRAM_ALIGN, VVC_ALF_GRAM_MAX_SAMPLES};
        assert!(
            samples.len().is_multiple_of(VVC_ALF_GRAM_ALIGN)
                && samples.len() <= VVC_ALF_GRAM_MAX_SAMPLES
        );
        // SAFETY: the table matches this CPU; the length is checked above.
        unsafe { (self.vvc_alf.gram)(samples, out) }
    }

    /// `Σ a[k] · b[k]` in 64 bits (wrapping): the ALF decision's
    /// squared-error change of one filter on one class's statistics.
    #[must_use]
    pub fn vvc_alf_dot(
        &self,
        a: &[i32; crate::VVC_ALF_DOT_LANES],
        b: &[i32; crate::VVC_ALF_DOT_LANES],
    ) -> i64 {
        // SAFETY: the table matches this CPU; the arrays have fixed sizes.
        unsafe { (self.vvc_alf.dot)(a, b) }
    }

    /// The ALF classes (§8.8.5.3) of a row of 4x4 blocks: `out[b] =
    /// [class index, transpose index]` from the sums of Laplacian groups
    /// `b` and `b + 1` ([`Self::vvc_alf_laplacians`] summed over the block
    /// row's grid rows); `boundary`: three grid rows next to a virtual
    /// boundary (the activity scales by 96 instead of 64).
    /// Each group sum must be at most
    /// [`VVC_ALF_MAX_GROUP_SUM`](crate::VVC_ALF_MAX_GROUP_SUM).
    /// # Panics
    /// If `groups.len() != out.len() + 1`.
    pub fn vvc_alf_classify(&self, groups: &[[u16; 4]], boundary: bool, out: &mut [[u8; 2]]) {
        crate::vvc_alf::check_classify(groups, out, nc_common::BitDepth::EIGHT);
        // SAFETY: the table matches this CPU; the lengths are checked above.
        unsafe { (self.vvc_alf.classify)(groups, boundary, out) }
    }
}

impl Dsp {
    /// The AV1 loop restoration row kernels (driven by
    /// [`crate::av1_restoration::Av1LoopRestoration::apply`]).
    pub(crate) fn av1_lr(&self) -> &crate::av1_restoration::kernels::Kernels {
        &self.av1_lr
    }

    pub(crate) fn av1_grain(&self) -> crate::av1_film_grain::kernels::Kernels {
        self.av1_grain
    }

    /// Apply AV1 grain to a luma row (8-bit grain, `GrainMin..=GrainMax`);
    /// `scaling` is the plane's scaling function. Writes exactly `source.len()` pixels.
    ///
    /// # Panics
    /// Panics for short buffers or reversed clipping bounds.
    pub fn av1_grain_luma_row(
        &self,
        source: &[u8],
        grain: &[i8],
        scaling: &crate::av1_film_grain::Av1GrainScaling,
        bounds: [u8; 2],
        out: &mut [u8],
    ) {
        assert!(grain.len() >= source.len() && out.len() >= source.len());
        assert!(bounds[0] <= bounds[1]);
        // SAFETY: table is selected for this CPU; buffers checked, and the
        // scaling's shift and range by its constructor.
        unsafe {
            (self.av1_grain.luma)(source, grain, scaling, bounds, &mut out[..source.len()]);
        }
    }

    /// Apply AV1 grain to a 4:2:0 chroma row, using pairs of colocated luma
    /// samples (an odd final luma sample is duplicated). Coefficients are
    /// centered `[mult, luma_mult, offset]`; `[0, 64, 0]` scales from luma.
    /// Grain and scaling obey the luma-row contract.
    ///
    /// # Panics
    /// Panics for short buffers or reversed clipping bounds.
    #[allow(clippy::too_many_arguments)]
    pub fn av1_grain_chroma_row(
        &self,
        source: &[u8],
        luma: &[u8],
        grain: &[i8],
        scaling: &crate::av1_film_grain::Av1GrainScaling,
        bounds: [u8; 2],
        coefficients: [i16; 3],
        out: &mut [u8],
    ) {
        assert!(grain.len() >= source.len() && out.len() >= source.len());
        assert!(luma.len() >= source.len().saturating_mul(2).saturating_sub(1));
        assert!(bounds[0] <= bounds[1]);
        // SAFETY: as for `av1_grain_luma_row`.
        unsafe {
            (self.av1_grain.chroma)(
                source,
                luma,
                grain,
                scaling,
                bounds,
                coefficients,
                &mut out[..source.len()],
            );
        }
    }

    /// Blend 8-bit grain overlap samples with AV1's weights:
    /// `[27, 17]`, `[17, 27]`, or `[23, 22]`.
    ///
    /// # Panics
    /// Panics if `old` is shorter than `new`, or weights are invalid.
    pub fn av1_grain_blend_row(&self, old: &[i8], new: &mut [i8], weights: [i16; 2]) {
        assert!(old.len() >= new.len());
        assert!(matches!(weights, [27, 17] | [17, 27] | [23, 22]));
        // SAFETY: table is selected for this CPU and buffers checked.
        unsafe { (self.av1_grain.blend)(old, new, weights) }
    }
}
