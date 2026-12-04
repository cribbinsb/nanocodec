//! The picture being coded, read in place from the caller's memory.
//!
//! A [`Source`] presents the three planes of an 8-bit input frame at the
//! coded size the encoder works on, in frame coordinates. It is the
//! encoder's zero-copy input: the caller's frame (a [`RawFrame`], any
//! strides, no border) is read where it lies for the duration of one encode
//! call, and nothing of it is kept afterwards.
//!
//! Every block inside the input is a view of the caller's samples. The one
//! copy is the padding of the input to the block size: where a fetched
//! area reaches past the input (the size the encoder works at exceeds it),
//! the blocks ([`EDGE_BLOCK`] or the codec's larger superblock) of the
//! partial last block column and row in which it does are copied, the input's last samples repeated, the first time
//! the frame's fetches reach them, and a block that lies there is a view
//! of that copy ([`SourceFetch`]). A reader of a wider area takes it in
//! parts ([`SourcePlane::parts`]: the part in place and the parts in the
//! edge blocks); a block that starts before the edge blocks and crosses
//! the input's edge is not one piece of memory. NV12 chroma, which exists
//! only interleaved, is split a band of rows at a time, never a whole
//! frame. The code that reads a source never sees layouts: it reads
//! blocks ([`SourcePlane::block`]) in frame coordinates.
//!
//! A [`Picture`] converts for free ([`Source::from_picture`]): its planes
//! are read whole, so code that takes a `Source` also serves owned pictures
//! (tests, a resampled input, a reconstruction).
//!
//! [`RawFrame`]: crate::RawFrame

mod fetch;

use fetch::PlaneEdges;
pub use fetch::{
    DeinterleaveFn, EDGE_BLOCK, FrameSource, SOURCE_BAND, SourceBuffers, SourceCopies, SourceFetch,
    SourcePadding, StoredChroma, plane_rows,
};

use core::ops::Range;

use crate::picture::{ChromaFormat, Picture, PlaneIndex};
use crate::view::PlaneView;

/// One plane of a [`Source`]: the samples of the area it answers for.
#[derive(Debug, Clone, Copy)]
pub struct SourcePlane<'a> {
    /// The samples, from the plane's first column and its row `first_row`:
    /// the caller's whole plane (row 0), or a band of NV12 chroma rows
    /// split into a local buffer.
    samples: PlaneView<'a>,
    first_row: usize,
    /// The size the plane is coded at.
    width: usize,
    height: usize,
    /// The edge blocks that continue a caller's plane past its own size:
    /// those the frame's fetches have built.
    edges: Option<&'a PlaneEdges>,
}

/// One part of an area read by [`SourcePlane::parts`]: `view`, whose
/// top-left sample is plane sample (`x`, `y`).
#[derive(Debug, Clone, Copy)]
pub struct SourcePart<'a> {
    /// Plane column of the part's first sample.
    pub x: usize,
    /// Plane row of the part's first sample.
    pub y: usize,
    /// The part's samples.
    pub view: PlaneView<'a>,
}

/// The parts an area is read in ([`SourcePlane::parts`]): one for an area
/// inside the input, at most three.
#[derive(Debug, Clone, Copy)]
pub struct SourceParts<'a> {
    parts: [SourcePart<'a>; 3],
    len: usize,
}

impl<'a> SourceParts<'a> {
    /// The parts, in order.
    #[must_use]
    #[inline]
    pub fn as_slice(&self) -> &[SourcePart<'a>] {
        &self.parts[..self.len]
    }
}

impl<'a> IntoIterator for SourceParts<'a> {
    type Item = SourcePart<'a>;
    type IntoIter = core::iter::Take<core::array::IntoIter<SourcePart<'a>, 3>>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.parts.into_iter().take(self.len)
    }
}

impl<'a> SourcePlane<'a> {
    /// `view` read whole, at its own size.
    fn whole_view(view: PlaneView<'a>) -> Self {
        Self {
            samples: view,
            first_row: 0,
            width: view.width(),
            height: view.height(),
            edges: None,
        }
    }

    /// Rows of a plane coded at `(width, height)`: `samples`, from the
    /// plane's first column and its row `first_row`.
    #[must_use]
    pub fn from_rows(
        samples: PlaneView<'a>,
        first_row: usize,
        width: usize,
        height: usize,
    ) -> Self {
        Self {
            samples,
            first_row,
            width,
            height,
            edges: None,
        }
    }

    /// Width the plane is coded at.
    #[must_use]
    pub fn width(&self) -> usize {
        self.width
    }

    /// Height the plane is coded at.
    #[must_use]
    pub fn height(&self) -> usize {
        self.height
    }

    /// The size of the plane's own samples where edge blocks continue it:
    /// the input's, past which every row repeats its last sample and every
    /// column its last. A reader whose block lies inside it clamps there
    /// what it reads around the block, and gets the samples it would read
    /// further out. Without edge blocks, the coded size.
    #[must_use]
    pub fn real_size(&self) -> (usize, usize) {
        self.edges
            .map_or((self.width, self.height), PlaneEdges::input_size)
    }

    /// The `width` x `height` block whose top-left sample is at (`x`, `y`),
    /// or `None` if it is not one piece of memory: outside the coded plane
    /// or the NV12 rows held, or crossing the input's edge from before the
    /// edge blocks (read such an area by [`Self::parts`]).
    /// Inline: codecs read every block through it, and out of line it cost
    /// ~54 instructions a call (H.264 veryfast +2.5 % instructions, callgrind
    /// 2026-12-02). The edge blocks are looked at only once the caller's
    /// plane has refused the block, out of line.
    #[must_use]
    #[inline]
    pub fn region(&self, x: usize, y: usize, width: usize, height: usize) -> Option<PlaneView<'a>> {
        if let Some(row) = y.checked_sub(self.first_row)
            && let Some(view) = self.samples.sub_view(x, row, width, height)
        {
            return Some(view);
        }
        self.edge_region(x, y, width, height)
    }

    /// [`Self::region`] of a block the caller's plane does not hold: the
    /// view of it in the edge blocks, when it lies inside them and the
    /// coded plane.
    #[cold]
    #[inline(never)]
    fn edge_region(
        &self,
        x: usize,
        y: usize,
        width: usize,
        height: usize,
    ) -> Option<PlaneView<'a>> {
        if x + width > self.width || y + height > self.height {
            return None;
        }
        self.edges?.region(x, y, width, height)
    }

    /// Columns `x` and rows `y` in at most three parts, each one piece of
    /// memory: the part before the edge blocks in place, then the part in
    /// the right edge blocks (every row of `y`), then the part in the
    /// bottom edge blocks (the columns before the right part). An area
    /// that is one piece (inside the input, or inside one edge) is one
    /// part. The cuts fall on the edge blocks' first column and row,
    /// multiples of the plane's block size ([`SourcePadding`]), so a reader
    /// that works in aligned cells up to that size reads whole cells in
    /// every part; sums over the parts are the area's.
    ///
    /// # Panics
    ///
    /// If the area reaches outside the coded plane, the edge blocks
    /// fetched or the NV12 rows held.
    #[must_use]
    #[inline]
    pub fn parts(&self, x: Range<usize>, y: Range<usize>) -> SourceParts<'a> {
        if let Some(view) = self.region(x.start, y.start, x.len(), y.len()) {
            let whole = SourcePart {
                x: x.start,
                y: y.start,
                view,
            };
            return SourceParts {
                parts: [whole; 3],
                len: 1,
            };
        }
        self.edge_parts(x, y)
    }

    /// [`Self::parts`] of an area that is not one piece.
    #[cold]
    #[inline(never)]
    fn edge_parts(&self, x: Range<usize>, y: Range<usize>) -> SourceParts<'a> {
        let (input, first) = self.edges.map_or(((self.width, self.height), (0, 0)), |e| {
            (e.input_size(), e.first())
        });
        let cut = |range: &Range<usize>, input: usize, first: usize| {
            if range.end > input {
                first.clamp(range.start, range.end)
            } else {
                range.end
            }
        };
        let (cx, cy) = (cut(&x, input.0, first.0), cut(&y, input.1, first.1));
        let areas = [
            (x.start..cx, y.start..cy),
            (cx..x.end, y.clone()),
            (x.start..cx, cy..y.end),
        ];
        let mut found = areas
            .into_iter()
            .filter(|(x, y)| !x.is_empty() && !y.is_empty())
            .map(|(x, y)| SourcePart {
                x: x.start,
                y: y.start,
                view: self.block(x.start, y.start, x.len(), y.len()),
            });
        let first = found.next().expect("a nonempty source area");
        let mut parts = SourceParts {
            parts: [first; 3],
            len: 1,
        };
        for part in found {
            parts.parts[parts.len] = part;
            parts.len += 1;
        }
        parts
    }

    /// [`Self::region`] for a block the caller knows is one piece.
    /// Inline, as [`Self::region`]; all that is not the caller's plane
    /// (the edge blocks, the panic and its message) is out of line, so a
    /// reader of many blocks stays small enough to inline itself.
    ///
    /// # Panics
    ///
    /// If it is not.
    #[must_use]
    #[inline]
    pub fn block(&self, x: usize, y: usize, width: usize, height: usize) -> PlaneView<'a> {
        if let Some(row) = y.checked_sub(self.first_row)
            && let Some(view) = self.samples.sub_view(x, row, width, height)
        {
            return view;
        }
        self.edge_block(x, y, width, height)
    }

    /// [`Self::block`] of a block the caller's plane does not hold.
    #[cold]
    #[inline(never)]
    fn edge_block(&self, x: usize, y: usize, width: usize, height: usize) -> PlaneView<'a> {
        self.edge_region(x, y, width, height).unwrap_or_else(|| {
            panic!("source block {width}x{height} at ({x}, {y}) is not one piece of the source")
        })
    }

    /// The whole plane at its coded size as one view, when it is one piece
    /// of memory (a picture, or a caller's plane coded at its own size).
    #[must_use]
    pub fn whole(&self) -> Option<PlaneView<'a>> {
        self.region(0, 0, self.width, self.height)
    }

    /// [`Self::whole`], as [`Plane::view`](crate::Plane::view) gives it.
    ///
    /// # Panics
    ///
    /// If the coded plane is not one piece of memory; read it by
    /// [`Self::block`] or [`Self::parts`] then.
    #[must_use]
    pub fn view(&self) -> PlaneView<'a> {
        self.whole()
            .expect("a padded or banded source plane is read by block")
    }
}

/// The picture being coded: three planes at the coded size.
#[derive(Debug, Clone, Copy)]
pub struct Source<'a> {
    planes: [SourcePlane<'a>; 3],
    format: ChromaFormat,
    visible: (usize, usize),
}

impl<'a> Source<'a> {
    /// The visible area of `picture`, read whole: coded at the picture's
    /// own size.
    #[must_use]
    pub fn from_picture(picture: &'a Picture) -> Self {
        Self {
            planes: PlaneIndex::ALL
                .map(|index| SourcePlane::whole_view(picture.plane(index).view())),
            format: picture.chroma_format(),
            visible: (picture.width(), picture.height()),
        }
    }

    /// A bordered `picture` read whole up to its extended `coded` luma size
    /// (for each plane, `coded` clamped to `plane.width() + plane.border_x()`
    /// and `plane.height() + plane.border_y()`).
    #[must_use]
    pub fn from_bordered_picture(picture: &'a Picture, coded: (usize, usize)) -> Self {
        let format = picture.chroma_format();
        Self {
            planes: PlaneIndex::ALL.map(|index| {
                let plane = picture.plane(index);
                let (cw, ch) = format.plane_size(index, coded);
                let w = cw.min(plane.width() + plane.border_x());
                let h = ch.min(plane.height() + plane.border_y());
                let view = plane
                    .region(0, 0, w, h)
                    .expect("bordered plane covers its extended size");
                SourcePlane::whole_view(view)
            }),
            format,
            visible: (picture.width(), picture.height()),
        }
    }

    /// Plane `index`.
    #[must_use]
    #[inline]
    pub fn plane(&self, index: PlaneIndex) -> &SourcePlane<'a> {
        &self.planes[index as usize]
    }

    /// Coded luma width.
    #[must_use]
    pub fn width(&self) -> usize {
        self.planes[0].width
    }

    /// Coded luma height.
    #[must_use]
    pub fn height(&self) -> usize {
        self.planes[0].height
    }

    /// The picture's visible luma size (the caller's frame).
    #[must_use]
    pub fn visible_size(&self) -> (usize, usize) {
        self.visible
    }

    /// The chroma format.
    #[must_use]
    pub fn chroma_format(&self) -> ChromaFormat {
        self.format
    }
}

impl<'a> From<&'a Picture> for Source<'a> {
    fn from(picture: &'a Picture) -> Self {
        Self::from_picture(picture)
    }
}

#[cfg(test)]
mod tests {
    use super::Source;
    use crate::{Picture, PlaneIndex};

    #[test]
    fn a_picture_reads_whole_in_place() {
        let p = Picture::new(40, 24, 8).unwrap();
        let source = Source::from(&p);
        assert_eq!((source.width(), source.height()), (40, 24));
        assert_eq!(source.visible_size(), (40, 24));
        for i in PlaneIndex::ALL {
            let (got, want) = (source.plane(i).view(), p.plane(i).view());
            assert_eq!(got.data().as_ptr(), want.data().as_ptr());
            assert_eq!(
                (got.width(), got.height(), got.stride()),
                (want.width(), want.height(), want.stride())
            );
        }
        let luma = source.plane(PlaneIndex::Y);
        assert!(luma.region(32, 16, 8, 8).is_some());
        assert!(luma.region(36, 16, 8, 8).is_none(), "past the plane");
    }
}
