//! [`SourceFetch`]: one caller frame ([`RawFrame`]) fetched area by area as
//! [`Source`]s for the duration of one encode call.
//!
//! A plane read in place (luma; I420/YV12 chroma) whose requested area lies
//! inside the input is a view of the caller's whole plane: no copy, and
//! neighbour reads past the area just work. The rest is copied into a small
//! per-plane buffer of the area's size ([`SourceBuffers`]): an area that
//! overhangs the input (coded size larger than the frame) with its edge
//! samples replicated, and NV12 chroma, deinterleaved for each fetch.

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

/// The per-plane buffers of copied areas, reused fetch to fetch.
#[derive(Debug, Default)]
pub struct SourceBuffers {
    planes: [Vec<u8>; 3],
}

impl SourceBuffers {
    /// Empty buffers; they grow to the largest area fetched.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

/// One caller frame, fetched area by area for one encode call.
pub struct SourceFetch<'a> {
    frame: RawFrame<'a>,
    coded: (usize, usize),
    buffers: &'a mut SourceBuffers,
    deinterleave: DeinterleaveFn<'a>,
}

impl core::fmt::Debug for SourceFetch<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SourceFetch")
            .field("frame", &self.frame)
            .field("coded", &self.coded)
            .finish_non_exhaustive()
    }
}

impl<'a> SourceFetch<'a> {
    /// `frame` (8-bit 4:2:0, the visible size) coded at `coded` luma size
    /// (at least the frame's).
    pub fn new(
        frame: RawFrame<'a>,
        coded: (usize, usize),
        buffers: &'a mut SourceBuffers,
        deinterleave: DeinterleaveFn<'a>,
    ) -> Self {
        let coded = (coded.0.max(frame.width()), coded.1.max(frame.height()));
        Self {
            frame,
            coded,
            buffers,
            deinterleave,
        }
    }

    /// The coded luma size.
    #[must_use]
    pub fn coded_size(&self) -> (usize, usize) {
        self.coded
    }

    /// The source of luma columns `x` and rows `y` (frame coordinates,
    /// clipped to the coded size; chroma: the samples they cover), for a
    /// superblock with the margin its readers need. Each plane holds at
    /// least that area: the caller's whole plane where it is read in place
    /// and the area lies inside the input, else a copy of the area.
    ///
    /// # Panics
    ///
    /// If the clipped area is empty.
    pub fn fetch(&mut self, x: Range<usize>, y: Range<usize>) -> Source<'_> {
        let (x, y) = (
            x.start..x.end.min(self.coded.0),
            y.start..y.end.min(self.coded.1),
        );
        assert!(
            !x.is_empty() && !y.is_empty(),
            "empty source area {x:?} x {y:?}"
        );
        let mut copied = [None, None, None];
        for index in PlaneIndex::ALL {
            let area = plane_area(index, &x, &y);
            let in_place = self
                .in_place(index)
                .filter(|plane| area.0.end <= plane.width() && area.1.end <= plane.height());
            if in_place.is_none() {
                copied[index as usize] = Some(area);
            }
        }
        self.copy_areas(&copied);
        let planes = PlaneIndex::ALL.map(|index| {
            let coded = ChromaFormat::Yuv420.plane_size(index, self.coded);
            match &copied[index as usize] {
                None => SourcePlane {
                    samples: self.in_place(index).expect("an area read in place"),
                    origin: (0, 0),
                    width: coded.0,
                    height: coded.1,
                },
                Some((columns, rows)) => SourcePlane {
                    samples: PlaneView::new(
                        &self.buffers.planes[index as usize],
                        columns.len(),
                        columns.len(),
                        rows.len(),
                    )
                    .expect("the buffer holds the area"),
                    origin: (columns.start, rows.start),
                    width: coded.0,
                    height: coded.1,
                },
            }
        });
        Source {
            planes,
            format: ChromaFormat::Yuv420,
            visible: (self.frame.width(), self.frame.height()),
            picture: None,
        }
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

    /// Copy the `copied` area of each plane into its buffer, edges
    /// replicated past the input.
    fn copy_areas(&mut self, copied: &[Option<(Range<usize>, Range<usize>)>; 3]) {
        for index in PlaneIndex::ALL {
            let Some((columns, rows)) = &copied[index as usize] else {
                continue;
            };
            let len = columns.len() * rows.len();
            match (self.in_place(index), self.frame) {
                (Some(plane), _) => {
                    let buffer = &mut self.buffers.planes[index as usize];
                    buffer.clear();
                    buffer.resize(len, 0);
                    copy_extended(buffer, &plane, columns, rows);
                }
                // Both NV12 chroma planes are split together, on Cb's turn.
                (None, RawFrame::Nv12 { uv, .. }) if index == PlaneIndex::U => {
                    let [_, cb, cr] = &mut self.buffers.planes;
                    for buffer in [&mut *cb, &mut *cr] {
                        buffer.clear();
                        buffer.resize(len, 0);
                    }
                    split_extended(self.deinterleave, (cb, cr), &uv, columns, rows);
                }
                (None, _) => {}
            }
        }
    }
}

/// The area of `plane` covering luma columns `x` and rows `y`.
fn plane_area(
    plane: PlaneIndex,
    x: &Range<usize>,
    y: &Range<usize>,
) -> (Range<usize>, Range<usize>) {
    if plane.is_subsampled() {
        (
            x.start / 2..x.end.div_ceil(2),
            y.start / 2..y.end.div_ceil(2),
        )
    } else {
        (x.clone(), y.clone())
    }
}

/// The part of `area` inside `size` samples (at least the last one, for an
/// area wholly past the edge, whose samples all repeat it).
fn inside(area: &Range<usize>, size: usize) -> Range<usize> {
    area.start.min(size - 1)..area.end.min(size).max(area.start.min(size - 1) + 1)
}

/// Copy `columns` x `rows` of `plane` into `buffer` (`columns.len()` a
/// row), repeating the last column and row past the plane.
fn copy_extended(
    buffer: &mut [u8],
    plane: &PlaneView<'_>,
    columns: &Range<usize>,
    rows: &Range<usize>,
) {
    let cols = inside(columns, plane.width());
    for (row, out) in rows.clone().zip(buffer.chunks_exact_mut(columns.len())) {
        let src = &plane.row(row.min(plane.height() - 1))[cols.clone()];
        let skip = columns.start.saturating_sub(cols.start).min(src.len() - 1);
        let taken = (src.len() - skip).min(out.len());
        out[..taken].copy_from_slice(&src[skip..skip + taken]);
        let last = src[src.len() - 1];
        out[taken..].fill(last);
    }
}

/// Deinterleave `columns` x `rows` of NV12 chroma `uv` into `cb` and `cr`
/// (`columns.len()` a row), repeating the last column and row past it.
fn split_extended(
    deinterleave: DeinterleaveFn<'_>,
    (cb, cr): (&mut [u8], &mut [u8]),
    uv: &PlaneView<'_>,
    columns: &Range<usize>,
    rows: &Range<usize>,
) {
    let (width, height) = (uv.width() / NV12_CHROMA_BYTES, uv.height());
    let stride = columns.len();
    let (cols, inner) = (inside(columns, width), inside(rows, height));
    let rows_inside = inner.len();
    let source = uv
        .sub_view(
            NV12_CHROMA_BYTES * cols.start,
            inner.start,
            NV12_CHROMA_BYTES * cols.len(),
            rows_inside,
        )
        .expect("the chroma area lies in the frame");
    let taken = cols.len().min(stride);
    let mut cb_view = PlaneViewMut::new(cb, stride, taken, rows_inside).expect("the area buffer");
    let mut cr_view = PlaneViewMut::new(cr, stride, taken, rows_inside).expect("the area buffer");
    deinterleave(&source, &mut cb_view, &mut cr_view);
    for buffer in [cb, cr] {
        for row in buffer.chunks_exact_mut(stride).take(rows_inside) {
            let last = row[taken - 1];
            row[taken..].fill(last);
        }
        let last = (rows_inside - 1) * stride;
        for y in rows_inside..rows.len() {
            buffer.copy_within(last..last + stride, y * stride);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SourceBuffers, SourceFetch};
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

    /// `p` with its borders extended: what an edge-extended copy holds.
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

    /// Every sample of `source`'s fetched area reads as the bordered copy.
    fn assert_area_matches(
        source: &super::Source<'_>,
        want: &Picture,
        x: (usize, usize),
        y: (usize, usize),
    ) {
        for i in PlaneIndex::ALL {
            let shift = usize::from(i.is_subsampled());
            let (x0, x1, y0, y1) = (
                x.0 >> shift,
                x.1.div_ceil(1 << shift),
                y.0 >> shift,
                y.1.div_ceil(1 << shift),
            );
            let got = source.plane(i).block(x0, y0, x1 - x0, y1 - y0);
            let want = want
                .plane(i)
                .region(x0 as isize, y0 as isize, x1 - x0, y1 - y0)
                .unwrap();
            assert!(got.rows().eq(want.rows()), "plane {i:?} area {x:?} x {y:?}");
        }
    }

    #[test]
    fn an_area_inside_the_input_is_read_in_place() {
        let p = picture(128, 72);
        let mut buffers = SourceBuffers::new();
        let mut fetch = SourceFetch::new(
            RawFrame::from_picture(&p),
            (128, 72),
            &mut buffers,
            &deinterleave,
        );
        let source = fetch.fetch(63..129, 0..65);
        for i in PlaneIndex::ALL {
            assert_eq!(
                source.plane(i).view().data().as_ptr(),
                p.plane(i).view().data().as_ptr(),
                "plane {i:?} in place"
            );
        }
    }

    #[test]
    fn an_edge_area_is_copied_and_extended() {
        let p = picture(100, 72);
        let want = bordered(&p);
        let mut buffers = SourceBuffers::new();
        let mut fetch = SourceFetch::new(
            RawFrame::from_picture(&p),
            (112, 80),
            &mut buffers,
            &deinterleave,
        );
        for (x, y) in [
            ((63, 112), (15, 80)),
            ((95, 112), (63, 80)),
            ((0, 64), (64, 80)),
        ] {
            let source = fetch.fetch(x.0..x.1, y.0..y.1);
            assert_area_matches(&source, &want, x, y);
            assert!(source.plane(PlaneIndex::Y).whole().is_none());
        }
    }

    #[test]
    fn nv12_chroma_is_split_per_area() {
        let p = picture(100, 72);
        let want = bordered(&p);
        let packed = nv12(&p);
        let frame = RawFrame::packed_nv12(&packed, 100, 72).unwrap();
        let mut buffers = SourceBuffers::new();
        let mut fetch = SourceFetch::new(frame, (112, 80), &mut buffers, &deinterleave);
        for (x, y) in [
            ((0, 64), (0, 64)),
            ((31, 97), (15, 49)),
            ((63, 112), (63, 80)),
        ] {
            let source = fetch.fetch(x.0..x.1, y.0..y.1);
            assert_area_matches(&source, &want, x, y);
        }
        let interior = fetch.fetch(0..64, 0..64);
        assert_eq!(
            interior
                .plane(PlaneIndex::Y)
                .block(0, 0, 64, 64)
                .data()
                .as_ptr(),
            packed.as_ptr(),
            "NV12 luma inside the input is read in place"
        );
    }
}
