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

/// The luma lines of one band of a frame pass's fetches ([`SourceFetch::bands`]):
/// a row of the largest superblock, so every band holds whole superblocks.
pub const SOURCE_BAND: usize = 64;

/// The rows of `plane` (`height` of them) that luma rows `luma` cover.
#[must_use]
pub fn plane_rows(plane: PlaneIndex, luma: &Range<usize>, height: usize) -> Range<usize> {
    let shift = usize::from(plane.is_subsampled());
    (luma.start >> shift).min(height)..luma.end.div_ceil(1 << shift).min(height)
}

/// The per-plane buffers of copied areas, reused fetch to fetch.
#[derive(Debug, Default)]
pub struct SourceBuffers {
    planes: [Vec<u8>; 3],
    /// NV12 input: the chroma rows the chroma buffers hold, split across
    /// the whole coded width ([`NV12_BAND_ROWS`] at a time).
    band: Option<Range<usize>>,
}

/// Chroma rows an NV12 fetch splits at a time when its area is not held
/// yet: a superblock row of the largest superblock, so the fetches of one
/// row (each superblock, its frame passes) split each sample about once
/// rather than once per fetch (H.264 fetches every 16x16 macroblock).
const NV12_BAND_ROWS: usize = SOURCE_BAND / 2;

impl SourceBuffers {
    /// Empty buffers; they grow to the largest area fetched.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

/// The source of one encode call, fetched area by area: a caller's frame,
/// or a whole [`Source`] (an owned picture) every fetch hands out as it is.
pub struct SourceFetch<'a> {
    input: Input<'a>,
    coded: (usize, usize),
}

/// What a [`SourceFetch`] reads.
enum Input<'a> {
    /// A source already whole at the coded size: every fetch is all of it.
    Whole(Source<'a>),
    /// A caller's frame, copied where an area cannot be read in place.
    Frame {
        frame: RawFrame<'a>,
        /// A planar frame's planes read in place, handed out whole by every
        /// fetch inside the input (most of them) without further work.
        resident: Option<Source<'a>>,
        buffers: &'a mut SourceBuffers,
        deinterleave: DeinterleaveFn<'a>,
    },
}

impl core::fmt::Debug for SourceFetch<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let mut out = f.debug_struct("SourceFetch");
        match &self.input {
            Input::Whole(source) => out.field("whole", source),
            Input::Frame { frame, .. } => out.field("frame", frame),
        };
        out.field("coded", &self.coded).finish_non_exhaustive()
    }
}

impl<'a> SourceFetch<'a> {
    /// `frame` (8-bit 4:2:0, the visible size) coded at `coded` luma size
    /// (at least the frame's).
    ///
    /// # Panics
    ///
    /// If the frame is empty.
    pub fn new(
        frame: RawFrame<'a>,
        coded: (usize, usize),
        buffers: &'a mut SourceBuffers,
        deinterleave: DeinterleaveFn<'a>,
    ) -> Self {
        assert!(
            frame.width() > 0 && frame.height() > 0,
            "an empty source frame"
        );
        buffers.band = None;
        let coded = (coded.0.max(frame.width()), coded.1.max(frame.height()));
        let resident = match frame {
            RawFrame::I420 { .. } => Some(Source {
                planes: PlaneIndex::ALL.map(|index| {
                    let size = ChromaFormat::Yuv420.plane_size(index, coded);
                    SourcePlane {
                        samples: in_place(frame, index).expect("planar planes are read in place"),
                        origin: (0, 0),
                        width: size.0,
                        height: size.1,
                    }
                }),
                format: ChromaFormat::Yuv420,
                visible: (frame.width(), frame.height()),
            }),
            RawFrame::Nv12 { .. } => None,
        };
        Self {
            input: Input::Frame {
                frame,
                resident,
                buffers,
                deinterleave,
            },
            coded,
        }
    }

    /// `source` (whole at its coded size, e.g. an owned picture), handed out
    /// as it is by every fetch: no copy.
    #[must_use]
    pub fn whole(source: Source<'a>) -> Self {
        Self {
            coded: (source.width(), source.height()),
            input: Input::Whole(source),
        }
    }

    /// The coded luma size.
    #[must_use]
    pub fn coded_size(&self) -> (usize, usize) {
        self.coded
    }

    /// The source every fetch hands out whatever its (nonempty) area, if
    /// there is one: a whole source, or a planar frame at the coded size
    /// (every clipped area then lies inside it and is read in place). A
    /// caller that fetches once per small area (H.264: every macroblock)
    /// takes it once instead.
    #[must_use]
    pub fn every_fetch(&self) -> Option<Source<'a>> {
        match &self.input {
            Input::Whole(source) => Some(*source),
            Input::Frame {
                frame, resident, ..
            } => resident.filter(|_| self.coded == (frame.width(), frame.height())),
        }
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
        self.fetch_split((x.clone(), y.clone()), (x, y))
    }

    /// [`Self::fetch`] of the `luma` area `(x, y)` for the luma plane and of
    /// the `chroma` area (in luma coordinates) for the chroma planes: a
    /// reader that reaches further in luma than in chroma converts no more
    /// NV12 chroma than it reads.
    ///
    /// # Panics
    ///
    /// If either clipped area is empty.
    pub fn fetch_split(
        &mut self,
        luma: (Range<usize>, Range<usize>),
        chroma: (Range<usize>, Range<usize>),
    ) -> Source<'_> {
        let clip = |(x, y): (Range<usize>, Range<usize>)| {
            let area = (
                x.start..x.end.min(self.coded.0),
                y.start..y.end.min(self.coded.1),
            );
            assert!(
                !area.0.is_empty() && !area.1.is_empty(),
                "empty source area {:?} x {:?}",
                area.0,
                area.1
            );
            area
        };
        let (luma, chroma) = (clip(luma), clip(chroma));
        let coded = self.coded;
        let (frame, buffers, deinterleave) = match &mut self.input {
            Input::Whole(source) => return *source,
            Input::Frame {
                frame,
                resident,
                buffers,
                deinterleave,
            } => {
                let inside = |(x, y): &(Range<usize>, Range<usize>)| {
                    x.end <= frame.width() && y.end <= frame.height()
                };
                // Chroma rows and columns are covered by the luma ones (4:2:0).
                if let Some(source) = (*resident).filter(|_| inside(&luma) && inside(&chroma)) {
                    return source;
                }
                (*frame, &mut **buffers, *deinterleave)
            }
        };
        let mut copied = [None, None, None];
        for index in PlaneIndex::ALL {
            let (x, y) = if index == PlaneIndex::Y {
                &luma
            } else {
                &chroma
            };
            let area = plane_area(index, x, y);
            let inside = in_place(frame, index)
                .is_some_and(|plane| area.0.end <= plane.width() && area.1.end <= plane.height());
            if !(inside || frame.is_nv12() && index.is_subsampled()) {
                copied[index as usize] = Some(area);
            }
        }
        copy_areas(frame, buffers, &copied);
        let chroma_size = ChromaFormat::Yuv420.plane_size(PlaneIndex::U, coded);
        if let RawFrame::Nv12 { uv, .. } = frame {
            let rows = plane_area(PlaneIndex::U, &chroma.0, &chroma.1).1;
            split_band(deinterleave, buffers, &uv, chroma_size, rows);
        }
        let planes = PlaneIndex::ALL.map(|index| {
            let coded = ChromaFormat::Yuv420.plane_size(index, coded);
            match &copied[index as usize] {
                None if frame.is_nv12() && index.is_subsampled() => {
                    let band = buffers.band.clone().expect("the band was split");
                    SourcePlane {
                        samples: PlaneView::new(
                            &buffers.planes[index as usize],
                            coded.0,
                            coded.0,
                            band.len(),
                        )
                        .expect("the buffer holds the band"),
                        origin: (0, band.start),
                        width: coded.0,
                        height: coded.1,
                    }
                }
                None => SourcePlane {
                    samples: in_place(frame, index).expect("an area read in place"),
                    origin: (0, 0),
                    width: coded.0,
                    height: coded.1,
                },
                Some((columns, rows)) => SourcePlane {
                    samples: PlaneView::new(
                        &buffers.planes[index as usize],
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
            visible: (frame.width(), frame.height()),
        }
    }

    /// Luma columns `x` and rows `y` alone (frame coordinates, clipped to
    /// the coded size): a view of the caller's luma (planar in every layout)
    /// where the area lies inside the input, else the area copied, edges
    /// replicated. For luma-only measurements, which then convert no chroma.
    ///
    /// # Panics
    ///
    /// If the clipped area is empty.
    pub fn fetch_luma(&mut self, x: Range<usize>, y: Range<usize>) -> PlaneView<'_> {
        let (x, y) = (
            x.start..x.end.min(self.coded.0),
            y.start..y.end.min(self.coded.1),
        );
        assert!(
            !x.is_empty() && !y.is_empty(),
            "empty luma area {x:?} x {y:?}"
        );
        match &mut self.input {
            Input::Whole(source) => {
                source
                    .plane(PlaneIndex::Y)
                    .block(x.start, y.start, x.len(), y.len())
            }
            Input::Frame { frame, buffers, .. } => {
                let luma = frame.luma();
                if let Some(view) = luma.sub_view(x.start, y.start, x.len(), y.len()) {
                    return view;
                }
                let buffer = &mut buffers.planes[PlaneIndex::Y as usize];
                copy_extended(area_buffer(buffer, x.len() * y.len()), &luma, &x, &y);
                PlaneView::new(buffer, x.len(), x.len(), y.len())
                    .expect("the buffer holds the area")
            }
        }
    }

    /// The luma rows of each [`SOURCE_BAND`] of the coded picture, top
    /// down: the bands a frame pass fetches ([`Self::fetch_rows`]).
    pub fn bands(&self) -> impl Iterator<Item = Range<usize>> + use<> {
        let height = self.coded.1;
        (0..height)
            .step_by(SOURCE_BAND)
            .map(move |y| y..(y + SOURCE_BAND).min(height))
    }

    /// [`Self::fetch`] of luma rows `y` across the whole coded width: a
    /// frame pass's band (a superblock row with its margin).
    pub fn fetch_rows(&mut self, y: Range<usize>) -> Source<'_> {
        self.fetch(0..self.coded.0, y)
    }
}

/// Plane `index` of `frame` as the caller holds it, when it is read in place.
fn in_place(frame: RawFrame<'_>, index: PlaneIndex) -> Option<PlaneView<'_>> {
    match (frame, index) {
        (RawFrame::I420 { y, .. } | RawFrame::Nv12 { y, .. }, PlaneIndex::Y) => Some(y),
        (RawFrame::I420 { u, .. }, PlaneIndex::U) => Some(u),
        (RawFrame::I420 { v, .. }, PlaneIndex::V) => Some(v),
        (RawFrame::Nv12 { .. }, _) => None,
    }
}

/// Copy the `copied` area of each plane read in place of `frame` into its
/// buffer, edges replicated past the input.
fn copy_areas(
    frame: RawFrame<'_>,
    buffers: &mut SourceBuffers,
    copied: &[Option<(Range<usize>, Range<usize>)>; 3],
) {
    for index in PlaneIndex::ALL {
        let (Some((columns, rows)), Some(plane)) =
            (&copied[index as usize], in_place(frame, index))
        else {
            continue;
        };
        let buffer = area_buffer(
            &mut buffers.planes[index as usize],
            columns.len() * rows.len(),
        );
        copy_extended(buffer, &plane, columns, rows);
    }
}

/// Make the NV12 chroma buffers hold chroma `rows` across the whole coded
/// chroma width (`size`), edges replicated: kept when they already do,
/// else split from `rows.start` for at least [`NV12_BAND_ROWS`] rows.
fn split_band(
    deinterleave: DeinterleaveFn<'_>,
    buffers: &mut SourceBuffers,
    uv: &PlaneView<'_>,
    (width, height): (usize, usize),
    rows: Range<usize>,
) {
    if buffers
        .band
        .as_ref()
        .is_some_and(|band| band.start <= rows.start && rows.end <= band.end)
    {
        return;
    }
    let band = rows.start..(rows.start + NV12_BAND_ROWS).max(rows.end).min(height);
    let len = width * band.len();
    let [_, cb, cr] = &mut buffers.planes;
    let planes = (area_buffer(cb, len), area_buffer(cr, len));
    split_extended(deinterleave, planes, uv, &(0..width), &band);
    buffers.band = Some(band);
}

/// The first `len` samples of `buffer`, which only grows: every sample of
/// an area is written by its copy, so none is cleared first.
fn area_buffer(buffer: &mut Vec<u8>, len: usize) -> &mut [u8] {
    if buffer.len() < len {
        buffer.resize(len, 0);
    }
    &mut buffer[..len]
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

    /// A planar frame at the coded size hands out its whole planes for every
    /// area, as every fetch does; a larger coded size or NV12 does not.
    #[test]
    fn every_fetch_is_the_whole_input_only_at_the_coded_size() {
        let p = picture(128, 72);
        let mut buffers = SourceBuffers::new();
        let mut fetch = SourceFetch::new(
            RawFrame::from_picture(&p),
            (128, 72),
            &mut buffers,
            &deinterleave,
        );
        let whole = fetch.every_fetch().expect("planar at the coded size");
        let fetched = fetch.fetch(112..128, 56..72);
        for i in PlaneIndex::ALL {
            assert_eq!(
                whole.plane(i).view().data().as_ptr(),
                fetched.plane(i).view().data().as_ptr(),
                "plane {i:?}"
            );
        }
        let mut buffers = SourceBuffers::new();
        let larger = SourceFetch::new(
            RawFrame::from_picture(&p),
            (128, 80),
            &mut buffers,
            &deinterleave,
        );
        assert!(larger.every_fetch().is_none());
        let packed = nv12(&p);
        let frame = RawFrame::packed_nv12(&packed, 128, 72).unwrap();
        let mut buffers = SourceBuffers::new();
        let nv12 = SourceFetch::new(frame, (128, 72), &mut buffers, &deinterleave);
        assert!(nv12.every_fetch().is_none());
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
    fn luma_alone_is_read_in_place_or_extended() {
        let p = picture(100, 72);
        let want = bordered(&p);
        let packed = nv12(&p);
        let frame = RawFrame::packed_nv12(&packed, 100, 72).unwrap();
        let mut buffers = SourceBuffers::new();
        let mut fetch = SourceFetch::new(frame, (112, 80), &mut buffers, &deinterleave);
        let inside = fetch.fetch_luma(0..100, 8..72);
        assert_eq!(inside.data().as_ptr(), packed[800..].as_ptr());
        for (x, y) in [((0, 112), (64, 80)), ((90, 112), (0, 80))] {
            let got = fetch.fetch_luma(x.0..x.1, y.0..y.1);
            let want = want
                .plane(PlaneIndex::Y)
                .region(x.0 as isize, y.0 as isize, x.1 - x.0, y.1 - y.0)
                .unwrap();
            assert!(got.rows().eq(want.rows()), "luma {x:?} x {y:?}");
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
