//! The picture being coded, read in place from the caller's memory.
//!
//! A [`Source`] presents the three planes of an 8-bit input frame at the
//! coded size the encoder works on, in frame coordinates. It is the
//! encoder's zero-copy input: the caller's frame (a [`RawFrame`], any
//! strides, no border) is read where it lies for the duration of one encode
//! call, and nothing of it is kept afterwards ([`SourceInput`]).
//!
//! Nothing reads the input outside its picture except a block that
//! overhangs the right or bottom edge (a partial superblock, or a coded size
//! rounded up past the picture): such reads are served from small edge
//! strips, the last partial block column and row with their edge samples
//! replicated, so the input is never copied as a whole. Every read is a
//! block: [`SourcePlane::region`] returns a view that lies wholly in the
//! caller's samples or wholly in one strip. Strips are aligned to the
//! largest block a read can cover (`align`): a block aligned to its own size
//! and no larger never straddles a strip's first row or column.
//!
//! NV12 chroma exists only interleaved: it is deinterleaved one window of
//! rows at a time into a small buffer ([`SourceInput::rows`]), never a
//! whole frame, and such a chroma plane answers only for its window's rows
//! (still in frame coordinates). A stage that reads chroma walks the frame
//! a window (a superblock row) at a time; luma and planar chroma are read
//! in place and answer for every row.
//!
//! A [`Picture`] converts for free ([`Source::from_picture`]): its planes
//! are read whole, without strips, so code that takes a `Source` also
//! serves owned pictures (tests, a resampled input, a reconstruction).
//!
//! [`RawFrame`]: crate::RawFrame

mod input;

pub use input::{DeinterleaveFn, SourceBuffers, SourceInput};

use core::ops::Range;

use crate::picture::{ChromaFormat, Picture, PlaneIndex};
use crate::view::PlaneView;

/// One plane of a [`Source`]: samples read in place, plus edge strips.
#[derive(Debug, Clone, Copy)]
pub struct SourcePlane<'a> {
    /// Samples read in place: plane rows from `inner_row` on, columns from
    /// 0 (the caller's visible samples, or a window's converted rows).
    inner: PlaneView<'a>,
    inner_row: usize,
    /// The rows this plane answers for (all of them unless a window).
    rows: (usize, usize),
    /// The size the plane is coded at.
    width: usize,
    height: usize,
    /// Columns from `right_x` on, every row from 0, edge replicated.
    right: Option<PlaneView<'a>>,
    right_x: usize,
    /// Rows from `bottom_y` on, every column, edge replicated.
    bottom: Option<PlaneView<'a>>,
    bottom_y: usize,
}

impl<'a> SourcePlane<'a> {
    /// `view` read whole, at its own size, without strips.
    fn whole_view(view: PlaneView<'a>) -> Self {
        Self {
            inner: view,
            inner_row: 0,
            rows: (0, view.height()),
            width: view.width(),
            height: view.height(),
            right: None,
            right_x: view.width(),
            bottom: None,
            bottom_y: view.height(),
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

    /// The rows this plane answers for: every row, or a window's.
    #[must_use]
    pub fn rows(&self) -> Range<usize> {
        self.rows.0..self.rows.1
    }

    /// The `width` x `height` block whose top-left sample is at (`x`, `y`),
    /// read in place or, where it overhangs the picture's right or bottom
    /// edge, from an edge strip. `None` if the block reaches past the
    /// strips or outside the window, or straddles a strip's first column or
    /// row (a block larger than the alignment, or misaligned to its size).
    #[must_use]
    pub fn region(&self, x: usize, y: usize, width: usize, height: usize) -> Option<PlaneView<'a>> {
        if y < self.rows.0 || y + height > self.rows.1 {
            return None;
        }
        let inner_rows = self.inner_row..self.inner_row + self.inner.height();
        if x + width <= self.inner.width()
            && inner_rows.contains(&y)
            && y + height <= inner_rows.end
        {
            return self.inner.sub_view(x, y - self.inner_row, width, height);
        }
        if x >= self.right_x {
            return self.right?.sub_view(x - self.right_x, y, width, height);
        }
        self.bottom?
            .sub_view(x, y.checked_sub(self.bottom_y)?, width, height)
    }

    /// [`Self::region`] for a block the caller knows lies inside the plane.
    ///
    /// # Panics
    ///
    /// If it does not (see [`Self::region`]).
    #[must_use]
    pub fn block(&self, x: usize, y: usize, width: usize, height: usize) -> PlaneView<'a> {
        self.region(x, y, width, height).unwrap_or_else(|| {
            panic!("source block {width}x{height} at ({x}, {y}) outside the plane")
        })
    }

    /// Rows `y..y + height`, columns `0..width`, as at most two blocks side
    /// by side (`(first column, view)`): the samples left of the right
    /// strip, then the right strip. A pass over whole rows calls its row
    /// kernel once per segment; the split falls on an aligned column.
    pub fn row_segments(
        &self,
        y: usize,
        height: usize,
        width: usize,
    ) -> impl Iterator<Item = (usize, PlaneView<'a>)> + '_ {
        let split = if self.right.is_some() && width > self.right_x {
            self.right_x
        } else {
            width
        };
        [(0, split), (split, width)]
            .into_iter()
            .filter(|&(start, end)| end > start)
            .map(move |(start, end)| (start, self.block(start, y, end - start, height)))
    }

    /// The whole plane at its coded size as one view, when the samples read
    /// in place cover it and this is not a window: frame-wide passes take it
    /// as one view. (Strips may still serve blocks overhanging the coded
    /// size, e.g. a partial superblock.)
    #[must_use]
    pub fn whole(&self) -> Option<PlaneView<'a>> {
        let complete = self.inner_row == 0
            && self.rows.0 == 0
            && self.rows.1 >= self.height
            && self.inner.width() >= self.width
            && self.inner.height() >= self.height;
        if complete {
            self.inner.sub_view(0, 0, self.width, self.height)
        } else {
            None
        }
    }

    /// [`Self::whole`], as [`Plane::view`](crate::Plane::view) gives it.
    ///
    /// # Panics
    ///
    /// If the plane has edge strips or is a window; read it by
    /// [`Self::region`] or [`Self::row_segments`] then.
    #[must_use]
    pub fn view(&self) -> PlaneView<'a> {
        self.whole()
            .expect("a source plane with edge strips or a window is read by block")
    }
}

/// The picture being coded: three planes at the coded size.
#[derive(Debug, Clone, Copy)]
pub struct Source<'a> {
    planes: [SourcePlane<'a>; 3],
    format: ChromaFormat,
    visible: (usize, usize),
    /// The picture this source reads, when it was made from one
    /// ([`Source::picture`]).
    picture: Option<&'a Picture>,
}

impl<'a> Source<'a> {
    /// The visible area of `picture`, read whole (no strips): coded at the
    /// picture's own size.
    #[must_use]
    pub fn from_picture(picture: &'a Picture) -> Self {
        Self {
            planes: PlaneIndex::ALL
                .map(|index| SourcePlane::whole_view(picture.plane(index).view())),
            format: picture.chroma_format(),
            visible: (picture.width(), picture.height()),
            picture: Some(picture),
        }
    }

    /// The picture this source was made from ([`Source::from_picture`]),
    /// `None` for a caller's frame read in place. A migration bridge: a
    /// codec not yet reading `Source`s takes its picture at the
    /// `CodecBackend` boundary while the engine still codes from an owned
    /// picture; it goes once every codec reads blocks from the source.
    #[must_use]
    pub fn picture(&self) -> Option<&'a Picture> {
        self.picture
    }

    /// Plane `index`.
    #[must_use]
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
