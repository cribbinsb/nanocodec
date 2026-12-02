//! [`SourceInput`]: one caller frame ([`RawFrame`]) read as [`Source`]s
//! for the duration of one encode call.
//!
//! Planar input (I420, YV12) is read in place: the whole frame
//! ([`SourceInput::whole`]) or any window of rows ([`SourceInput::rows`]),
//! with the luma and chroma edge strips filled once per frame. NV12 luma is
//! read the same way; its chroma exists only interleaved, so each window
//! deinterleaves its own chroma rows (edges replicated) into a small buffer
//! ([`SourceBuffers`]), and there is no whole-frame source. Every stage that
//! reads chroma walks the frame by windows; a window's chroma is converted
//! again each time a stage asks for it (half the luma's samples, read where
//! the stage reads next, so the working set stays one superblock row).

use core::ops::Range;

use super::{Source, SourcePlane};
use crate::picture::{ChromaFormat, PlaneIndex};
use crate::raw_frame::{NV12_CHROMA_BYTES, RawFrame};
use crate::view::{PlaneView, PlaneViewMut};

/// The NV12 chroma split: interleaved Cb, Cr pairs (`2 * w` samples a row)
/// into the two `w`-wide planes (nc-dsp's `Dsp::deinterleave_uv`, passed
/// in because nc-common sits below the kernels).
pub type DeinterleaveFn<'k> =
    &'k dyn Fn(&PlaneView<'_>, &mut PlaneViewMut<'_>, &mut PlaneViewMut<'_>);

/// The buffers of [`SourceInput`]s, reused frame to frame: per plane the
/// right and bottom edge strips, and a window's NV12 chroma.
#[derive(Debug, Default)]
pub struct SourceBuffers {
    /// Per plane: right strip, bottom strip (row-major, tightly packed).
    strips: [[Vec<u8>; 2]; 3],
    /// Cb, Cr of the current NV12 window (padded width, tightly packed).
    chroma: [Vec<u8>; 2],
}

impl SourceBuffers {
    /// Empty buffers; they grow to one frame's strips and one window.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

/// Geometry of one plane's strips.
#[derive(Debug, Clone, Copy)]
struct StripLayout {
    /// The visible size.
    width: usize,
    height: usize,
    /// The size the plane is coded at (at least the visible size).
    coded_width: usize,
    coded_height: usize,
    /// The size reads may reach: whole blocks covering the coded size.
    padded_width: usize,
    padded_height: usize,
    /// First column of the right strip, first row of the bottom strip.
    right_x: usize,
    bottom_y: usize,
}

impl StripLayout {
    fn new((width, height): (usize, usize), coded: (usize, usize), align: usize) -> Self {
        let (coded_width, coded_height) = (coded.0.max(width), coded.1.max(height));
        Self {
            width,
            height,
            coded_width,
            coded_height,
            padded_width: coded_width.next_multiple_of(align),
            padded_height: coded_height.next_multiple_of(align),
            right_x: width / align * align,
            bottom_y: height / align * align,
        }
    }

    fn right_width(&self) -> usize {
        self.padded_width - self.right_x
    }

    fn bottom_height(&self) -> usize {
        self.padded_height - self.bottom_y
    }

    fn needs_right(&self) -> bool {
        self.padded_width > self.width
    }

    fn needs_bottom(&self) -> bool {
        self.padded_height > self.height
    }
}

/// One caller frame, read in place for one encode call.
pub struct SourceInput<'a> {
    frame: RawFrame<'a>,
    layouts: [StripLayout; 3],
    buffers: &'a mut SourceBuffers,
    deinterleave: DeinterleaveFn<'a>,
}

impl core::fmt::Debug for SourceInput<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SourceInput")
            .field("frame", &self.frame)
            .field("layouts", &self.layouts)
            .finish_non_exhaustive()
    }
}

impl<'a> SourceInput<'a> {
    /// `frame` (a 4:2:0 frame of the visible size) coded at `coded` luma
    /// size. `align` (luma; chroma takes half) is the largest block any read
    /// covers, a power of two; windows start on a multiple of it. The edge
    /// strips of the planes read in place are filled here, once.
    ///
    /// # Panics
    ///
    /// If `align` is not a power of two of at least 2.
    pub fn new(
        frame: RawFrame<'a>,
        coded: (usize, usize),
        align: usize,
        buffers: &'a mut SourceBuffers,
        deinterleave: DeinterleaveFn<'a>,
    ) -> Self {
        assert!(align >= 2 && align.is_power_of_two(), "alignment {align}");
        let visible = (frame.width(), frame.height());
        let layouts = PlaneIndex::ALL.map(|index| {
            let plane_align = if index.is_subsampled() {
                align / 2
            } else {
                align
            };
            StripLayout::new(
                ChromaFormat::Yuv420.plane_size(index, visible),
                ChromaFormat::Yuv420.plane_size(index, coded),
                plane_align,
            )
        });
        let input = Self {
            frame,
            layouts,
            buffers,
            deinterleave,
        };
        for index in PlaneIndex::ALL {
            if let Some(plane) = input.in_place(index) {
                let layout = &input.layouts[index as usize];
                let [right, bottom] = &mut input.buffers.strips[index as usize];
                if layout.needs_right() {
                    fill_right(right, &plane, layout);
                }
                if layout.needs_bottom() {
                    fill_bottom(bottom, &plane, layout);
                }
            }
        }
        input
    }

    /// The coded luma size.
    #[must_use]
    pub fn coded_size(&self) -> (usize, usize) {
        let luma = &self.layouts[0];
        (luma.coded_width, luma.coded_height)
    }

    /// The whole frame, read in place; `None` for NV12, whose chroma is
    /// read by window ([`SourceInput::rows`]).
    #[must_use]
    pub fn whole(&self) -> Option<Source<'_>> {
        match self.frame {
            RawFrame::I420 { .. } => Some(self.window(None)),
            RawFrame::Nv12 { .. } => None,
        }
    }

    /// The source for a stage working on luma rows `rows` (frame
    /// coordinates). Every plane read in place (luma, planar chroma)
    /// answers for all its rows; NV12 chroma is deinterleaved into the
    /// window buffer now and answers only for the chroma rows `rows`
    /// cover.
    ///
    /// # Panics
    ///
    /// If `rows` is empty, past the padded picture, or its start or (before
    /// the picture's end) its end is not a multiple of two.
    pub fn rows(&mut self, rows: Range<usize>) -> Source<'_> {
        let luma = self.layouts[0];
        assert!(
            rows.start < rows.end
                && rows.end <= luma.padded_height
                && rows.start.is_multiple_of(2)
                && (rows.end.is_multiple_of(2) || rows.end == luma.padded_height),
            "source window {rows:?} of {} rows",
            luma.padded_height
        );
        let chroma = match self.frame {
            RawFrame::I420 { .. } => None,
            RawFrame::Nv12 { uv, .. } => {
                let chroma_rows =
                    rows.start / 2..rows.end.div_ceil(2).min(self.layouts[1].padded_height);
                self.convert_chroma(&uv, chroma_rows.clone());
                Some(chroma_rows)
            }
        };
        self.window(chroma.as_ref())
    }

    /// Plane `index` as the caller holds it, when it is read in place.
    fn in_place(&self, index: PlaneIndex) -> Option<PlaneView<'a>> {
        match (self.frame, index) {
            (RawFrame::I420 { y, .. } | RawFrame::Nv12 { y, .. }, PlaneIndex::Y) => Some(y),
            (RawFrame::I420 { u, .. }, PlaneIndex::U) => Some(u),
            (RawFrame::I420 { v, .. }, PlaneIndex::V) => Some(v),
            (RawFrame::Nv12 { .. }, _) => None,
        }
    }

    /// The source: planes read in place whole, chroma from the window
    /// buffer when `converted` names the chroma rows it holds.
    fn window(&self, converted: Option<&Range<usize>>) -> Source<'_> {
        let planes = PlaneIndex::ALL.map(|index| {
            let layout = self.layouts[index as usize];
            match (self.in_place(index), converted) {
                (Some(view), _) => self.in_place_plane(index, view, (0, layout.padded_height)),
                (None, Some(chroma_rows)) => {
                    let buffer = &self.buffers.chroma[index as usize - 1];
                    let width = layout.padded_width;
                    let view = PlaneView::new(buffer, width, width, chroma_rows.len())
                        .expect("the window buffer holds its rows");
                    SourcePlane {
                        inner: view,
                        inner_row: chroma_rows.start,
                        rows: (chroma_rows.start, chroma_rows.end),
                        width: layout.coded_width,
                        height: layout.coded_height,
                        right: None,
                        right_x: width,
                        bottom: None,
                        bottom_y: layout.padded_height,
                    }
                }
                (None, None) => unreachable!("NV12 chroma is read by window"),
            }
        });
        Source {
            planes,
            format: ChromaFormat::Yuv420,
            visible: (self.frame.width(), self.frame.height()),
            picture: None,
        }
    }

    /// Plane `index` read in place over `rows`, with its edge strips.
    fn in_place_plane(
        &self,
        index: PlaneIndex,
        view: PlaneView<'a>,
        rows: (usize, usize),
    ) -> SourcePlane<'_> {
        let layout = self.layouts[index as usize];
        let [right, bottom] = &self.buffers.strips[index as usize];
        SourcePlane {
            inner: view,
            inner_row: 0,
            rows,
            width: layout.coded_width,
            height: layout.coded_height,
            right: layout.needs_right().then(|| {
                PlaneView::new(
                    right,
                    layout.right_width(),
                    layout.right_width(),
                    layout.padded_height,
                )
                .expect("the right strip holds its rows")
            }),
            right_x: layout.right_x,
            bottom: layout.needs_bottom().then(|| {
                PlaneView::new(
                    bottom,
                    layout.padded_width,
                    layout.padded_width,
                    layout.bottom_height(),
                )
                .expect("the bottom strip holds its rows")
            }),
            bottom_y: layout.bottom_y,
        }
    }

    /// Deinterleave NV12 chroma rows `rows` (padded coordinates) into the
    /// window buffers, replicating the last column and row past the picture.
    fn convert_chroma(&mut self, uv: &PlaneView<'_>, rows: Range<usize>) {
        let layout = self.layouts[PlaneIndex::U as usize];
        let (width, padded) = (layout.width, layout.padded_width);
        let [cb, cr] = &mut self.buffers.chroma;
        for buffer in [&mut *cb, &mut *cr] {
            buffer.clear();
            buffer.resize(padded * rows.len(), 0);
        }
        // A window wholly below the picture converts the picture's last row
        // and replicates it down.
        let inside = rows.start.min(layout.height - 1)..rows.end.min(layout.height);
        let source = uv
            .sub_view(0, inside.start, NV12_CHROMA_BYTES * width, inside.len())
            .expect("the chroma rows lie in the frame");
        let mut cb_view = PlaneViewMut::new(cb, padded, width, inside.len())
            .expect("the window buffer holds its rows");
        let mut cr_view = PlaneViewMut::new(cr, padded, width, inside.len())
            .expect("the window buffer holds its rows");
        (self.deinterleave)(&source, &mut cb_view, &mut cr_view);
        for buffer in [cb, cr] {
            replicate_window_edges(buffer, padded, width, inside.len());
        }
    }
}

/// In a window buffer of rows of `stride` samples whose first `filled`
/// rows hold `width` converted samples: fill each row's columns past
/// `width` with its last sample, and the rows past `filled` with the last
/// filled row.
fn replicate_window_edges(buffer: &mut [u8], stride: usize, width: usize, filled: usize) {
    for row in buffer.chunks_exact_mut(stride).take(filled) {
        let last = row[width - 1];
        row[width..].fill(last);
    }
    let last = (filled - 1) * stride;
    for y in filled..buffer.len() / stride {
        buffer.copy_within(last..last + stride, y * stride);
    }
}

/// Fill `strip` with the plane's columns from `right_x` on, every padded
/// row, replicating the last column and row.
fn fill_right(strip: &mut Vec<u8>, plane: &PlaneView<'_>, layout: &StripLayout) {
    let width = layout.right_width();
    strip.clear();
    strip.resize(width * layout.padded_height, 0);
    for (y, row) in strip.chunks_exact_mut(width).enumerate() {
        let src = plane.row(y.min(layout.height - 1));
        let inside = layout.width - layout.right_x;
        row[..inside].copy_from_slice(&src[layout.right_x..layout.width]);
        row[inside..].fill(src[layout.width - 1]);
    }
}

/// Fill `strip` with the plane's rows from `bottom_y` on, every padded
/// column, replicating the last column and row.
fn fill_bottom(strip: &mut Vec<u8>, plane: &PlaneView<'_>, layout: &StripLayout) {
    let width = layout.padded_width;
    strip.clear();
    strip.resize(width * layout.bottom_height(), 0);
    for (i, row) in strip.chunks_exact_mut(width).enumerate() {
        let src = plane.row((layout.bottom_y + i).min(layout.height - 1));
        row[..layout.width].copy_from_slice(src);
        row[layout.width..].fill(src[layout.width - 1]);
    }
}

#[cfg(test)]
mod tests {
    use super::{SourceBuffers, SourceInput};
    use crate::view::{PlaneView, PlaneViewMut};
    use crate::{Picture, PlaneIndex, RawFrame};

    /// The scalar NV12 chroma split.
    fn deinterleave(uv: &PlaneView<'_>, cb: &mut PlaneViewMut<'_>, cr: &mut PlaneViewMut<'_>) {
        for y in 0..uv.height() {
            for (x, &[b, r]) in uv.row(y).as_chunks::<2>().0.iter().enumerate() {
                cb.row_mut(y)[x] = b;
                cr.row_mut(y)[x] = r;
            }
        }
    }

    /// A 4:2:0 picture of `width` x `height` with distinct samples.
    fn picture(width: usize, height: usize) -> Picture {
        let mut p = Picture::new(width, height, 0).unwrap();
        for (k, plane) in PlaneIndex::ALL.into_iter().enumerate() {
            let mut v = p.plane_mut(plane).view_mut();
            for y in 0..v.height() {
                for (x, s) in v.row_mut(y).iter_mut().enumerate() {
                    *s = ((x * 7 + y * 13 + k * 50) % 251) as u8;
                }
            }
        }
        p
    }

    /// `p` with its borders extended: what a bordered copy would hold.
    fn bordered(p: &Picture) -> Picture {
        let mut bordered = Picture::new(p.width(), p.height(), 64).unwrap();
        for i in PlaneIndex::ALL {
            bordered
                .plane_mut(i)
                .view_mut()
                .copy_from(&p.plane(i).view());
        }
        bordered.extend_borders();
        bordered
    }

    /// `p` as tightly packed NV12.
    fn nv12(p: &Picture) -> Vec<u8> {
        let (y, cb, cr) = (
            p.plane(PlaneIndex::Y).view(),
            p.plane(PlaneIndex::U).view(),
            p.plane(PlaneIndex::V).view(),
        );
        let luma = y.rows().flatten().copied();
        let chroma = (0..cb.height())
            .flat_map(|y| cb.row(y).iter().zip(cr.row(y)).flat_map(|(&b, &r)| [b, r]));
        luma.chain(chroma).collect()
    }

    /// Every aligned block of `source`'s planes in luma rows `rows` reads as
    /// the bordered copy.
    fn assert_blocks_match(source: &super::Source<'_>, want: &Picture, block: usize) {
        for i in PlaneIndex::ALL {
            let plane = source.plane(i);
            let size = if i.is_subsampled() { block / 2 } else { block };
            let rows = plane.rows();
            for by in (rows.start..rows.end).step_by(size) {
                for bx in (0..plane.width()).step_by(size) {
                    let got = plane.block(bx, by, size, size);
                    let want = want
                        .plane(i)
                        .region(bx as isize, by as isize, size, size)
                        .unwrap();
                    assert!(got.rows().eq(want.rows()), "plane {i:?} block ({bx}, {by})");
                }
            }
        }
    }

    #[test]
    fn edge_blocks_read_as_extended_borders() {
        let p = picture(100, 72);
        let want = bordered(&p);
        let mut buffers = SourceBuffers::new();
        let input = SourceInput::new(
            RawFrame::from_picture(&p),
            (112, 80),
            16,
            &mut buffers,
            &deinterleave,
        );
        let source = input.whole().expect("planar input reads whole");
        assert_eq!((source.width(), source.height()), (112, 80));
        assert_blocks_match(&source, &want, 16);
        assert!(source.plane(PlaneIndex::Y).whole().is_none());
    }

    #[test]
    fn a_picture_of_whole_blocks_is_read_in_place() {
        let p = picture(64, 32);
        let mut buffers = SourceBuffers::new();
        let input = SourceInput::new(
            RawFrame::from_picture(&p),
            (64, 32),
            16,
            &mut buffers,
            &deinterleave,
        );
        let source = input.whole().unwrap();
        let luma = source.plane(PlaneIndex::Y);
        assert_eq!(
            luma.view().data().as_ptr(),
            p.plane(PlaneIndex::Y).view().data().as_ptr()
        );
        assert!(luma.region(56, 0, 16, 16).is_none(), "past the plane");
    }

    #[test]
    fn a_partial_superblock_overhangs_into_strips_only() {
        // 720 rows coded as is, read in 64-row superblocks: the coded plane
        // is one view, the last superblock's overhang comes from a strip.
        let p = picture(128, 72);
        let mut buffers = SourceBuffers::new();
        let input = SourceInput::new(
            RawFrame::from_picture(&p),
            (128, 72),
            64,
            &mut buffers,
            &deinterleave,
        );
        let source = input.whole().unwrap();
        assert_eq!(source.plane(PlaneIndex::Y).view().height(), 72);
        assert_blocks_match(&source, &bordered(&p), 64);
    }

    #[test]
    fn nv12_windows_read_as_planar_windows() {
        let p = picture(100, 72);
        let want = bordered(&p);
        let packed = nv12(&p);
        let frame = RawFrame::packed_nv12(&packed, 100, 72).unwrap();
        let mut buffers = SourceBuffers::new();
        let mut input = SourceInput::new(frame, (112, 80), 16, &mut buffers, &deinterleave);
        assert!(input.whole().is_none(), "NV12 chroma is read by window");
        for first in (0..80).step_by(16) {
            let window = input.rows(first..first + 16);
            assert_eq!(window.plane(PlaneIndex::U).rows(), first / 2..first / 2 + 8);
            assert_blocks_match(&window, &want, 16);
        }
    }

    #[test]
    fn only_nv12_chroma_is_limited_to_the_window() {
        let p = picture(64, 64);
        let mut buffers = SourceBuffers::new();
        let packed = nv12(&p);
        let frame = RawFrame::packed_nv12(&packed, 64, 64).unwrap();
        let mut input = SourceInput::new(frame, (64, 64), 16, &mut buffers, &deinterleave);
        let window = input.rows(16..32);
        let (luma, cb) = (window.plane(PlaneIndex::Y), window.plane(PlaneIndex::U));
        assert_eq!(luma.rows(), 0..64, "luma is read in place, every row");
        assert!(luma.whole().is_some());
        assert_eq!(cb.rows(), 8..16);
        assert!(cb.region(0, 8, 8, 8).is_some());
        assert!(cb.region(0, 0, 8, 8).is_none());
        assert!(cb.region(0, 12, 8, 8).is_none());
        assert!(
            cb.whole().is_none(),
            "a chroma window is not the whole plane"
        );
    }
}
