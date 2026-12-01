//! The picture being coded, read in place from the caller's memory.
//!
//! A [`Source`] borrows the three planes of an 8-bit 4:2:0 input frame
//! (any strides, no border) and presents them at the coded size the encoder
//! works on. Nothing in the encoder reads the input outside its picture
//! except a block that overhangs the right or bottom edge (a partial
//! superblock, or a coded size rounded up past the picture): such reads
//! are served from small edge strips ([`SourceEdges`]), the last partial
//! block column and row with their edge samples replicated, so the input
//! is never copied as a whole. Every read is a block: [`SourcePlane::region`]
//! returns a view that lies wholly in the caller's samples or wholly in one
//! strip.
//!
//! Strips are aligned to the largest block a read can cover (`align`,
//! [`SourceEdges::source`]): a block aligned to its own size and no larger
//! never straddles a strip's first row or column.

use crate::picture::{ChromaFormat, PlaneIndex};
use crate::view::PlaneView;

/// One plane of a [`Source`]: the caller's samples plus its edge strips.
#[derive(Debug, Clone, Copy)]
pub struct SourcePlane<'a> {
    /// The caller's samples (the picture's visible area).
    visible: PlaneView<'a>,
    /// The size the plane is read at (the coded size, rounded up to whole
    /// blocks where the strips reach further).
    width: usize,
    height: usize,
    /// Columns from `right_x` on, every row, edge replicated.
    right: Option<PlaneView<'a>>,
    right_x: usize,
    /// Rows from `bottom_y` on, every column, edge replicated.
    bottom: Option<PlaneView<'a>>,
    bottom_y: usize,
}

impl<'a> SourcePlane<'a> {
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

    /// The caller's samples: the picture's visible area, which may be
    /// smaller than the coded size.
    #[must_use]
    pub fn visible(&self) -> PlaneView<'a> {
        self.visible
    }

    /// The `width` x `height` block whose top-left sample is at (`x`, `y`),
    /// in the caller's samples or, where it overhangs the picture's right or
    /// bottom edge, in an edge strip. `None` if the block reaches past the
    /// strips or straddles a strip's first column or row (a block larger
    /// than the alignment, or misaligned to its size).
    #[must_use]
    pub fn region(&self, x: usize, y: usize, width: usize, height: usize) -> Option<PlaneView<'a>> {
        let (inside_x, inside_y) = (
            x + width <= self.visible.width(),
            y + height <= self.visible.height(),
        );
        match (inside_x, inside_y) {
            (true, true) => self.visible.sub_view(x, y, width, height),
            (false, _) => self
                .right?
                .sub_view(x.checked_sub(self.right_x)?, y, width, height),
            (true, false) => self
                .bottom?
                .sub_view(x, y.checked_sub(self.bottom_y)?, width, height),
        }
    }

    /// [`Self::region`] for a block the caller knows lies inside the plane's
    /// strips.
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
    /// by side (`(first column, view)`): the caller's samples (or the bottom
    /// strip) left of the right strip, then the right strip. A pass over
    /// whole rows (pre-analysis, the pyramid's half level) calls its row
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

    /// The whole plane at its coded size, when that is the caller's own
    /// samples (no strip is needed): frame-wide passes take it as one view.
    #[must_use]
    pub fn whole(&self) -> Option<PlaneView<'a>> {
        (self.width == self.visible.width() && self.height == self.visible.height())
            .then_some(self.visible)
    }
}

/// The picture being coded: three borrowed planes at the coded size.
#[derive(Debug, Clone, Copy)]
pub struct Source<'a> {
    planes: [SourcePlane<'a>; 3],
    format: ChromaFormat,
}

impl<'a> Source<'a> {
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
        let luma = &self.planes[0].visible;
        (luma.width(), luma.height())
    }

    /// The chroma format (always 4:2:0 for coded input).
    #[must_use]
    pub fn chroma_format(&self) -> ChromaFormat {
        self.format
    }
}

/// The edge strips of [`Source`]s, reused frame to frame: per plane, the
/// last partial block column and row of the picture, padded out to whole
/// blocks with the edge samples replicated.
#[derive(Debug, Default)]
pub struct SourceEdges {
    /// Per plane: right strip, bottom strip (row-major, tightly packed).
    strips: [[Vec<u8>; 2]; 3],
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

impl SourceEdges {
    /// No strips yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The source over `planes` (Y, Cb, Cr: the caller's visible samples of
    /// a 4:2:0 frame) coded at `coded` luma size, its strips (re)filled from
    /// the planes' edges. `align` (luma; chroma takes half) is the largest
    /// block any read covers, a power of two.
    ///
    /// # Panics
    ///
    /// If `align` is not a power of two of at least 2.
    pub fn source<'a>(
        &'a mut self,
        planes: [PlaneView<'a>; 3],
        coded: (usize, usize),
        align: usize,
    ) -> Source<'a> {
        assert!(align >= 2 && align.is_power_of_two(), "alignment {align}");
        let format = ChromaFormat::Yuv420;
        let layouts: [StripLayout; 3] = core::array::from_fn(|i| {
            let index = PlaneIndex::ALL[i];
            let plane_align = if index.is_subsampled() {
                align / 2
            } else {
                align
            };
            StripLayout::new(
                (planes[i].width(), planes[i].height()),
                format.plane_size(index, coded),
                plane_align,
            )
        });
        for ((strips, layout), plane) in self.strips.iter_mut().zip(&layouts).zip(&planes) {
            let [right, bottom] = strips;
            if layout.needs_right() {
                fill_right(right, plane, layout);
            }
            if layout.needs_bottom() {
                fill_bottom(bottom, plane, layout);
            }
        }
        let planes = core::array::from_fn(|i| {
            let layout = layouts[i];
            let [right, bottom] = &self.strips[i];
            SourcePlane {
                visible: planes[i],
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
        });
        Source { planes, format }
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
    use super::*;
    use crate::Picture;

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

    fn views(p: &Picture) -> [PlaneView<'_>; 3] {
        PlaneIndex::ALL.map(|i| p.plane(i).view())
    }

    /// The source reads as the picture with its borders extended, inside
    /// whole blocks: the samples a bordered copy would have held.
    #[test]
    fn edge_blocks_read_as_extended_borders() {
        let (width, height) = (100, 72);
        let p = picture(width, height);
        let mut bordered = Picture::new(width, height, 64).unwrap();
        for i in PlaneIndex::ALL {
            bordered
                .plane_mut(i)
                .view_mut()
                .copy_from(&p.plane(i).view());
        }
        bordered.extend_borders();
        let mut edges = SourceEdges::new();
        let source = edges.source(views(&p), (112, 80), 16);
        for i in PlaneIndex::ALL {
            let plane = source.plane(i);
            let block = if i.is_subsampled() { 8 } else { 16 };
            for by in (0..plane.height()).step_by(block) {
                for bx in (0..plane.width()).step_by(block) {
                    let got = plane.block(bx, by, block, block);
                    let want = bordered
                        .plane(i)
                        .region(bx as isize, by as isize, block, block)
                        .unwrap();
                    assert!(got.rows().eq(want.rows()), "plane {i:?} block ({bx}, {by})");
                }
            }
        }
        assert_eq!((source.width(), source.height()), (112, 80));
        assert!(source.plane(PlaneIndex::Y).whole().is_none());
    }

    #[test]
    fn a_picture_of_whole_blocks_is_read_in_place() {
        let p = picture(64, 32);
        let mut edges = SourceEdges::new();
        let source = edges.source(views(&p), (64, 32), 16);
        let luma = source.plane(PlaneIndex::Y);
        assert_eq!(
            luma.whole().unwrap().data().as_ptr(),
            p.plane(PlaneIndex::Y).view().data().as_ptr()
        );
        assert!(luma.region(56, 0, 16, 16).is_none(), "past the plane");
    }

    #[test]
    fn row_segments_split_at_the_right_strip() {
        let p = picture(100, 40);
        let mut edges = SourceEdges::new();
        let source = edges.source(views(&p), (104, 40), 16);
        let luma = source.plane(PlaneIndex::Y);
        let parts: Vec<_> = luma.row_segments(8, 8, 104).collect();
        assert_eq!(
            parts
                .iter()
                .map(|(x, v)| (*x, v.width()))
                .collect::<Vec<_>>(),
            [(0, 96), (96, 8)]
        );
        assert_eq!(
            parts[1].1.row(0)[4..],
            [p.plane(PlaneIndex::Y).view().row(8)[99]; 4]
        );
    }
}
