//! The picture being coded, read in place from the caller's memory.
//!
//! A [`Source`] presents the three planes of an 8-bit input frame at the
//! coded size the encoder works on, in frame coordinates. It is the
//! encoder's zero-copy input: the caller's frame (a [`RawFrame`], any
//! strides, no border) is read where it lies for the duration of one encode
//! call, and nothing of it is kept afterwards.
//!
//! The engine fetches the source of each area it processes (a superblock
//! with the margin its readers need) once, through [`SourceFetch`]: an area
//! inside the input of a plane read in place is a view of the caller's
//! samples, no copy. Only two cases copy, into a small local buffer of the
//! area's size: an edge area (the partial last superblock row or column when
//! the coded size exceeds the input), edge-extended there, and NV12 chroma,
//! which exists only interleaved and is split for each fetch, never for a
//! whole frame. The code that reads a fetched source never sees edges or
//! layouts: it reads blocks ([`SourcePlane::block`]) in frame coordinates
//! inside the area it was given.
//!
//! A [`Picture`] converts for free ([`Source::from_picture`]): its planes
//! are read whole, so code that takes a `Source` also serves owned pictures
//! (tests, a resampled input, a reconstruction).
//!
//! [`RawFrame`]: crate::RawFrame

mod fetch;

pub use fetch::{DeinterleaveFn, SOURCE_BAND, SourceBuffers, SourceFetch, plane_rows};

use core::ops::Range;

use crate::picture::{ChromaFormat, Picture, PlaneIndex};
use crate::view::PlaneView;

/// One plane of a [`Source`]: the samples of the area it answers for.
#[derive(Debug, Clone, Copy)]
pub struct SourcePlane<'a> {
    /// The samples, whose top-left one is plane sample `origin`: the
    /// caller's whole plane (origin (0, 0)), or an area copied into a local
    /// buffer.
    samples: PlaneView<'a>,
    origin: (usize, usize),
    /// The size the plane is coded at.
    width: usize,
    height: usize,
}

impl<'a> SourcePlane<'a> {
    /// `view` read whole, at its own size.
    fn whole_view(view: PlaneView<'a>) -> Self {
        Self {
            samples: view,
            origin: (0, 0),
            width: view.width(),
            height: view.height(),
        }
    }

    /// A plane area `samples` whose top-left sample is at `origin`, inside a
    /// plane coded at `(width, height)`.
    #[must_use]
    pub fn from_area(
        samples: PlaneView<'a>,
        origin: (usize, usize),
        width: usize,
        height: usize,
    ) -> Self {
        Self {
            samples,
            origin,
            width,
            height,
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

    /// The columns and rows this plane holds samples for.
    #[must_use]
    pub fn area(&self) -> (Range<usize>, Range<usize>) {
        let (x, y) = self.origin;
        (x..x + self.samples.width(), y..y + self.samples.height())
    }

    /// The `width` x `height` block whose top-left sample is at (`x`, `y`),
    /// or `None` if it reaches outside the samples held ([`Self::area`]).
    /// Inline: codecs read every block through it, and out of line it cost
    /// ~54 instructions a call (H.264 veryfast +2.5 % instructions, callgrind
    /// 2026-12-02).
    #[must_use]
    #[inline]
    pub fn region(&self, x: usize, y: usize, width: usize, height: usize) -> Option<PlaneView<'a>> {
        let (x, y) = (x.checked_sub(self.origin.0)?, y.checked_sub(self.origin.1)?);
        self.samples.sub_view(x, y, width, height)
    }

    /// [`Self::region`] for a block the caller knows lies inside the area.
    ///
    /// # Panics
    ///
    /// If it does not.
    #[must_use]
    #[inline]
    pub fn block(&self, x: usize, y: usize, width: usize, height: usize) -> PlaneView<'a> {
        self.region(x, y, width, height).unwrap_or_else(|| {
            panic!("source block {width}x{height} at ({x}, {y}) outside the fetched area")
        })
    }

    /// The whole plane at its coded size as one view, when the samples held
    /// cover it (a picture, or a caller's plane coded at its own size).
    #[must_use]
    pub fn whole(&self) -> Option<PlaneView<'a>> {
        self.region(0, 0, self.width, self.height)
    }

    /// [`Self::whole`], as [`Plane::view`](crate::Plane::view) gives it.
    ///
    /// # Panics
    ///
    /// If the samples held do not cover the whole coded plane; read it by
    /// [`Self::block`] then.
    #[must_use]
    pub fn view(&self) -> PlaneView<'a> {
        self.whole()
            .expect("a fetched area of the source is read by block")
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
