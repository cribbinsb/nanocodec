//! [`FrameSource`] and [`SourceFetch`]: one caller frame ([`RawFrame`])
//! fetched area by area as [`Source`]s for the duration of one encode call.
//!
//! Nothing inside the input is copied: a plane the caller holds (luma;
//! I420/YV12 chroma) is read where it lies, whatever area is fetched. The
//! one copy is the padding of the input to the block size: where a fetched
//! area reaches past the input (the coded size, or the analysis' whole
//! superblocks, exceeds it), the blocks ([`EDGE_BLOCK`] or the codec's
//! larger superblock) of the partial last block column and row in which
//! it does are copied, the input's last samples
//! repeated, into [`SourceBuffers`] ([`PlaneEdges::pad`], the one place).
//! An edge block is built the first time a fetch of the frame reaches it
//! and kept for the rest of the frame: every later fetch, of any pass,
//! reads that copy. The part of an area before the edge blocks stays in
//! place, and a reader of the whole area takes it in parts
//! ([`SourcePlane::parts`]). An input that is a multiple of the block size
//! copies nothing ([`SourceCopies::padded`]).
//!
//! The edge blocks belong to one frame: [`SourceBuffers::frame`] starts a
//! frame (forgetting the last one's) and is the only way to a
//! [`SourceFetch`] of a caller's frame, so no fetch can read another
//! frame's blocks.
//!
//! NV12 chroma exists only interleaved: it is split a band of rows at a
//! time across the coded width into two small buffers, and a band is kept
//! from fetch to fetch until rows outside it are asked for
//! ([`SourceCopies::split`] counts it apart: a layout conversion). Bands
//! are aligned and carry their lead-in row from the band before, so a pass
//! down the frame splits each chroma sample once.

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

/// The smallest luma side of the blocks an input's luma is padded in
/// ([`SourcePadding`]): the analysis' superblock and a frame pass's band.
pub const EDGE_BLOCK: usize = SOURCE_BAND;

/// Luma samples an edge block holds before its first column and row (one
/// chroma sample): the row above and the column left that an intra
/// estimate, an edge classifier or a blur reads around a block, so that a
/// block of the edge with that margin is one piece too.
const EDGE_LEAD_IN: usize = 2;

/// How a frame is padded to the sizes the encoder works at: in blocks, the
/// largest a reader takes as one piece at a multiple of its size, so that
/// each such block lies inside the input or inside the edge blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourcePadding {
    /// Luma block side (a power of two, at least [`EDGE_BLOCK`]): luma is
    /// read up to the frame's size in whole blocks.
    pub luma: usize,
    /// Chroma block side (a power of two): the codec's largest block in a
    /// chroma plane.
    pub chroma: usize,
    /// The coded luma size: chroma is read up to its chroma size (only
    /// the coding reads chroma).
    pub coded: (usize, usize),
}

impl SourcePadding {
    /// The analysis' padding of a frame of `size` that no coding reads:
    /// luma in [`EDGE_BLOCK`]s, chroma not at all.
    #[must_use]
    pub fn luma_only(size: (usize, usize)) -> Self {
        Self {
            luma: EDGE_BLOCK,
            chroma: EDGE_BLOCK / 2,
            coded: size,
        }
    }

    /// Plane `index` of `input` samples: its block side and padded size.
    fn of_plane(&self, index: PlaneIndex, input: (usize, usize)) -> (usize, (usize, usize)) {
        if index == PlaneIndex::Y {
            let padded = |size: usize| size.next_multiple_of(self.luma);
            (self.luma, (padded(input.0), padded(input.1)))
        } else {
            let coded = ChromaFormat::Yuv420.plane_size(index, self.coded);
            (self.chroma, (coded.0.max(input.0), coded.1.max(input.1)))
        }
    }
}

/// The rows of `plane` (`height` of them) that luma rows `luma` cover.
#[must_use]
pub fn plane_rows(plane: PlaneIndex, luma: &Range<usize>, height: usize) -> Range<usize> {
    let shift = usize::from(plane.is_subsampled());
    (luma.start >> shift).min(height)..luma.end.div_ceil(1 << shift).min(height)
}

/// The samples the buffers have written since they were made.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SourceCopies {
    /// Samples copied into edge blocks: the padding of inputs to the block
    /// size. None for an input that is a multiple of it.
    pub padded: u64,
    /// NV12 chroma samples split into the band buffers (both planes).
    pub split: u64,
}

/// What reading caller frames needs of the encoder's memory, reused frame
/// to frame: the edge blocks built of the frame being read and its NV12
/// chroma band.
#[derive(Debug, Default)]
pub struct SourceBuffers {
    edges: [PlaneEdges; 3],
    band: ChromaBand,
    padded: u64,
}

impl SourceBuffers {
    /// Empty buffers; they grow to the largest frame padded or split.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Heap bytes these buffers hold between frames: the edge blocks of
    /// each plane and the NV12 chroma band.
    #[must_use]
    pub fn allocated_bytes(&self) -> usize {
        let edges = self
            .edges
            .iter()
            .map(|plane| plane.right.samples.capacity() + plane.bottom.samples.capacity());
        let band = self.band.planes.iter().map(Vec::capacity);
        edges.chain(band).sum()
    }

    /// Start reading `frame` (8-bit 4:2:0), padded as `padding` says: the
    /// edge blocks and the chroma band of the frame read before are
    /// forgotten, and those built of this one stay borrowed with it, so
    /// every fetch of the frame (each pass takes its own,
    /// [`FrameSource::fetch`]) reads this frame's and shares them.
    ///
    /// # Panics
    ///
    /// If the frame is empty or a block side is not such a size.
    pub fn frame<'a>(
        &'a mut self,
        frame: RawFrame<'a>,
        padding: SourcePadding,
        deinterleave: DeinterleaveFn<'a>,
    ) -> FrameSource<'a> {
        assert!(
            frame.width() > 0 && frame.height() > 0,
            "an empty source frame"
        );
        assert!(
            padding.luma.is_power_of_two()
                && padding.luma >= EDGE_BLOCK
                && padding.chroma.is_power_of_two(),
            "edge blocks of {} and {} samples",
            padding.luma,
            padding.chroma
        );
        for index in PlaneIndex::ALL {
            let edges = &mut self.edges[index as usize];
            match in_place(frame, index) {
                Some(plane) => {
                    let input = (plane.width(), plane.height());
                    let (block, padded) = padding.of_plane(index, input);
                    let shift = usize::from(index.is_subsampled());
                    let piece = block.max(EDGE_BLOCK >> shift);
                    edges.start(input, padded, (block, EDGE_LEAD_IN >> shift, piece));
                }
                None => edges.start((0, 0), (0, 0), (padding.chroma, 0, padding.chroma)),
            }
        }
        self.band.rows = None;
        FrameSource {
            frame,
            buffers: self,
            deinterleave,
        }
    }

    /// The samples written so far (tests and diagnostics: the padding and
    /// the NV12 conversion a run cost).
    #[must_use]
    pub fn copies(&self) -> SourceCopies {
        SourceCopies {
            padded: self.padded,
            split: self.band.split,
        }
    }
}

/// One caller frame for the duration of an encode call, started on the
/// encoder's buffers ([`SourceBuffers::frame`]): each pass over the frame
/// takes its [`SourceFetch`] from here.
pub struct FrameSource<'a> {
    frame: RawFrame<'a>,
    buffers: &'a mut SourceBuffers,
    deinterleave: DeinterleaveFn<'a>,
}

impl core::fmt::Debug for FrameSource<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FrameSource")
            .field("frame", &self.frame)
            .finish_non_exhaustive()
    }
}

impl<'a> FrameSource<'a> {
    /// The frame.
    #[must_use]
    pub fn frame(&self) -> RawFrame<'a> {
        self.frame
    }

    /// The frame coded at `coded` luma size (at least the frame's, at most
    /// what it is padded to), for one pass.
    pub fn fetch(&mut self, coded: (usize, usize)) -> SourceFetch<'_> {
        let frame = self.frame;
        let coded = (coded.0.max(frame.width()), coded.1.max(frame.height()));
        let resident = match frame {
            RawFrame::I420 { .. } => Some(Source {
                planes: PlaneIndex::ALL.map(|index| {
                    plane_in_place(frame, index, coded, None)
                        .expect("planar planes are read in place")
                }),
                format: ChromaFormat::Yuv420,
                visible: (frame.width(), frame.height()),
            }),
            RawFrame::Nv12 { .. } => None,
        };
        SourceFetch {
            input: Input::Frame {
                frame,
                resident,
                buffers: &mut *self.buffers,
                deinterleave: self.deinterleave,
            },
            coded,
        }
    }
}

/// The padding of one plane read in place, for one frame: its partial
/// last block column down the padded height and its partial last block
/// row across the padded width (the corner block is in both), each with
/// the lead-in before it, built a block at a time as fetches reach them.
/// Either is absent where the padded size is the input's.
#[derive(Debug, Default)]
pub(super) struct PlaneEdges {
    right: EdgeStrip,
    bottom: EdgeStrip,
    /// The size of the plane the edges continue.
    input: (usize, usize),
    /// The first column and row of the plane's edge blocks.
    first: (usize, usize),
    /// The side of the pieces the edges are built in along their length:
    /// the plane's block, or the plane's [`EDGE_BLOCK`] where that is
    /// larger (a codec of small blocks fetches each: a piece per fetch of
    /// a few samples a row cost more than the samples).
    piece: usize,
}

/// One edge of a plane: `size` samples from plane sample `origin`, in
/// blocks along its length.
#[derive(Debug, Default)]
struct EdgeStrip {
    samples: Vec<u8>,
    origin: (usize, usize),
    size: (usize, usize),
    /// Whether each block along the strip holds this frame's samples.
    built: Vec<bool>,
    /// The blocks built from the strip's first one without a gap.
    prefix: usize,
    /// Blocks run down the strip (the right edge), not along it.
    vertical: bool,
}

impl EdgeStrip {
    /// An unbuilt strip of `size` samples from `origin`, in `blocks`.
    fn start(&mut self, origin: (usize, usize), size: (usize, usize), blocks: usize) {
        self.origin = origin;
        self.size = size;
        self.built.clear();
        self.built.resize(blocks, false);
        self.prefix = 0;
        // Every block is written when built, so nothing is cleared.
        area_buffer(&mut self.samples, size.0 * size.1);
    }

    /// The blocks of side `block` that strip samples `span` (along the
    /// strip's length) lie in.
    fn blocks(span: &Range<usize>, block: usize) -> Range<usize> {
        span.start / block..span.end.div_ceil(block)
    }

    /// Build the blocks (of side `block`, from strip sample 0 along its
    /// length) not built yet that plane columns `columns` and rows `rows`
    /// touch, from `plane`, its last column and row repeated; the samples
    /// copied.
    fn build(
        &mut self,
        plane: &PlaneView<'_>,
        (columns, rows): (&Range<usize>, &Range<usize>),
        block: usize,
    ) -> u64 {
        let (width, height) = self.size;
        let clip = |area: &Range<usize>, origin: usize, size: usize| {
            area.start.saturating_sub(origin).min(size)..area.end.saturating_sub(origin).min(size)
        };
        let (x, y) = (
            clip(columns, self.origin.0, width),
            clip(rows, self.origin.1, height),
        );
        if x.is_empty() || y.is_empty() {
            return 0;
        }
        let (vertical, (ox, oy)) = (self.vertical, self.origin);
        let blocks = Self::blocks(if vertical { &y } else { &x }, block);
        let (mut index, mut copied) = (blocks.start, 0);
        while index < blocks.end {
            if self.built[index] {
                index += 1;
                continue;
            }
            // A run of blocks to build is one copy: whole rows of the run,
            // not a row of each block.
            let first = index;
            while index < blocks.end && !self.built[index] {
                self.built[index] = true;
                index += 1;
            }
            let length = if vertical { height } else { width };
            let span = first * block..(index * block).min(length);
            let (x, y) = if vertical {
                (0..width, span)
            } else {
                (span, 0..height)
            };
            let mut strip = PlaneViewMut::new(&mut self.samples, width, width, height)
                .expect("the strip's buffer holds it");
            let mut out = strip
                .sub_view_mut(x.start, y.start, x.len(), y.len())
                .expect("blocks of the strip");
            copy_extended(
                &mut out,
                plane,
                &(ox + x.start..ox + x.end),
                &(oy + y.start..oy + y.end),
            );
            copied += (x.len() * y.len()) as u64;
        }
        while self.built.get(self.prefix) == Some(&true) {
            self.prefix += 1;
        }
        copied
    }

    /// The block at plane sample (`x`, `y`), if it lies inside this edge's
    /// built blocks (of side `block`).
    fn region(
        &self,
        (x, y): (usize, usize),
        (width, height): (usize, usize),
        block: usize,
    ) -> Option<PlaneView<'_>> {
        let (x, y) = (x.checked_sub(self.origin.0)?, y.checked_sub(self.origin.1)?);
        let (w, h) = self.size;
        if x + width > w || y + height > h {
            return None;
        }
        let along = if self.vertical {
            y..y + height
        } else {
            x..x + width
        };
        let built = self.built.get(Self::blocks(&along, block))?;
        // A window of the strip (tightly packed, `w` a row), checked above.
        built
            .iter()
            .all(|&built| built)
            .then(|| PlaneView::from_validated(&self.samples[y * w + x..], w, width, height))
    }
}

impl PlaneEdges {
    /// Start a frame whose plane is `input` samples, read up to `padded`
    /// in blocks of `block` with `lead_in` samples before them and built
    /// in pieces of `piece`: no edge block is built (a plane not read in
    /// place has none: all zero).
    fn start(
        &mut self,
        input: (usize, usize),
        padded: (usize, usize),
        (block, lead_in, piece): (usize, usize, usize),
    ) {
        let first = (input.0 / block * block, input.1 / block * block);
        (self.input, self.first, self.piece) = (input, first, piece);
        // An edge exists where the plane is padded: from its lead-in to
        // the padded size, across the whole other dimension.
        let from = |first: usize, input: usize, padded: usize| {
            if padded > input {
                first.saturating_sub(lead_in)
            } else {
                padded
            }
        };
        let left = from(first.0, input.0, padded.0);
        let top = from(first.1, input.1, padded.1);
        self.right.vertical = true;
        self.right.start(
            (left, 0),
            (padded.0 - left, padded.1),
            padded.1.div_ceil(piece),
        );
        self.bottom.vertical = false;
        self.bottom.start(
            (0, top),
            (padded.0, padded.1 - top),
            padded.0.div_ceil(piece),
        );
    }

    /// Make the padding of `columns` x `rows` of `plane` available: build
    /// the edge blocks not built yet in this frame that the area needs,
    /// those of the partial block column it touches when it reaches past
    /// the plane's width and those of the partial block row when it
    /// reaches past its height; nothing otherwise. Returns the samples
    /// copied. The one place the source is copied.
    fn pad(&mut self, plane: &PlaneView<'_>, area: (&Range<usize>, &Range<usize>)) -> u64 {
        let mut copied = 0;
        if area.0.end > self.input.0 {
            copied += self.right.build(plane, area, self.piece);
        }
        if area.1.end > self.input.1 {
            copied += self.bottom.build(plane, area, self.piece);
        }
        copied
    }

    /// The bottom edge as one view from its first column, when columns up
    /// to `columns_end` of it are built and `first_row` lies in it: the
    /// view and the plane row of its first row. A reader of the partial
    /// block row then reads every block of the row as it reads the
    /// caller's plane, at no cost per block.
    fn bottom_rows(&self, columns_end: usize, first_row: usize) -> Option<(PlaneView<'_>, usize)> {
        let (width, height) = self.bottom.size;
        let top = self.bottom.origin.1;
        let built = (self.bottom.prefix * self.piece).min(width);
        (height > 0 && first_row >= top && columns_end <= built).then(|| {
            let view = PlaneView::from_validated(&self.bottom.samples, width, built, height);
            (view, top)
        })
    }

    /// The size of the plane the edges continue.
    pub(super) fn input_size(&self) -> (usize, usize) {
        self.input
    }

    /// The first column and row of the plane's edge blocks.
    pub(super) fn first(&self) -> (usize, usize) {
        self.first
    }

    /// The block at (`x`, `y`), if it lies inside the built blocks of one
    /// edge.
    pub(super) fn region(
        &self,
        x: usize,
        y: usize,
        width: usize,
        height: usize,
    ) -> Option<PlaneView<'_>> {
        self.right
            .region((x, y), (width, height), self.piece)
            .or_else(|| self.bottom.region((x, y), (width, height), self.piece))
    }
}

/// The NV12 chroma rows held split, across the coded chroma width.
#[derive(Debug, Default)]
struct ChromaBand {
    planes: [Vec<u8>; 2],
    /// The chroma rows the buffers hold.
    rows: Option<Range<usize>>,
    /// The width of the rows held.
    width: usize,
    /// Samples split since the buffers were made.
    split: u64,
}

/// Chroma rows of one NV12 band: a superblock row of the largest
/// superblock, so the fetches of one row (each superblock, its frame passes)
/// split each sample once rather than once per fetch (H.264 fetches every
/// 16x16 macroblock). Bands are aligned to it, whatever row a fetch starts
/// at, so that a pass down the frame splits each row once.
const NV12_BAND_ROWS: usize = SOURCE_BAND / 2;

/// Chroma rows a band holds before its first: the line above a superblock
/// that coding's reach reads ([`EDGE_LEAD_IN`] in chroma). Carried over
/// from the band before when it holds them, so not split again.
const NV12_LEAD_IN: usize = EDGE_LEAD_IN / 2;

impl ChromaBand {
    /// Hold chroma `rows` of `uv` across the whole coded chroma width
    /// (`size`), edges repeated: kept when they are held already (at that
    /// width: the frame's passes may differ in coded size), else the
    /// aligned band of [`NV12_BAND_ROWS`] whose lead-in holds `rows.start`,
    /// stretched to `rows.end` when they reach past it. Rows the last band
    /// held at the start of the new one are moved to the top of the
    /// buffers, not split again: a pass down the frame splits each row once.
    fn hold(
        &mut self,
        deinterleave: DeinterleaveFn<'_>,
        uv: &PlaneView<'_>,
        (width, height): (usize, usize),
        rows: Range<usize>,
    ) {
        let held = self.rows.clone().filter(|_| self.width == width);
        if held
            .as_ref()
            .is_some_and(|held| held.start <= rows.start && rows.end <= held.end)
        {
            return;
        }
        let aligned = (rows.start + NV12_LEAD_IN) / NV12_BAND_ROWS * NV12_BAND_ROWS;
        let band = aligned.saturating_sub(NV12_LEAD_IN)
            ..(aligned + NV12_BAND_ROWS).max(rows.end).min(height);
        let carried = held
            .filter(|held| held.start <= band.start && band.start < held.end)
            .map_or(0, |held| {
                let from = (band.start - held.start) * width;
                let carried = held.end.min(band.end) - band.start;
                for plane in &mut self.planes {
                    plane.copy_within(from..from + carried * width, 0);
                }
                carried
            });
        let len = width * band.len();
        let [cb, cr] = &mut self.planes;
        let (cb, cr) = (area_buffer(cb, len), area_buffer(cr, len));
        let split = band.start + carried..band.end;
        if !split.is_empty() {
            let kept = carried * width;
            let planes = (&mut cb[kept..], &mut cr[kept..]);
            split_extended(deinterleave, planes, uv, &(0..width), &split);
            self.split += 2 * (len - kept) as u64;
        }
        self.width = width;
        self.rows = Some(band);
    }

    /// Chroma plane `index` of the rows held, in a plane coded at `coded`.
    fn plane(&self, index: PlaneIndex, coded: (usize, usize)) -> SourcePlane<'_> {
        let rows = self.rows.clone().expect("a band is held");
        let buffer = &self.planes[index as usize - 1];
        let samples = PlaneView::new(buffer, self.width, self.width, rows.len())
            .expect("the buffer holds the band");
        SourcePlane::from_rows(samples, rows.start, coded.0, coded.1)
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
    /// A caller's frame.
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

/// The source of a frame's fetches that lie inside the input
/// ([`SourceFetch::in_place`]): such a fetch hands out exactly
/// [`InPlace::source`], so a caller that tests [`InPlace::holds`] first
/// needs no fetch for it.
#[derive(Debug, Clone, Copy)]
pub struct InPlace<'a> {
    source: Source<'a>,
    /// The input's luma size.
    input: (usize, usize),
    /// The coded luma size fetched areas are clipped to.
    coded: (usize, usize),
}

impl<'a> InPlace<'a> {
    /// The planes read in place.
    #[must_use]
    #[inline]
    pub fn source(&self) -> &Source<'a> {
        &self.source
    }

    /// Whether every fetch hands out [`Self::source`]: the coded size is
    /// the input's, so no area reaches past it.
    #[must_use]
    #[inline]
    pub fn is_every_fetch(&self) -> bool {
        self.input == self.coded
    }

    /// Whether a fetch of an area ending before luma column `x_end` and row
    /// `y_end` (its chroma area within its luma one) hands out
    /// [`Self::source`]: the area, clipped to the coded size, lies inside
    /// the input ([`SourceFetch::fetch_split`]'s test).
    #[must_use]
    #[inline]
    pub fn holds(&self, x_end: usize, y_end: usize) -> bool {
        x_end.min(self.coded.0) <= self.input.0 && y_end.min(self.coded.1) <= self.input.1
    }
}

/// Plane `index` of `frame`, read in place in a plane coded at the size
/// `coded` gives it, continued by `edges`.
fn plane_in_place<'a>(
    frame: RawFrame<'a>,
    index: PlaneIndex,
    coded: (usize, usize),
    edges: Option<&'a PlaneEdges>,
) -> Option<SourcePlane<'a>> {
    let size = ChromaFormat::Yuv420.plane_size(index, coded);
    in_place(frame, index).map(|samples| SourcePlane {
        samples,
        first_row: 0,
        width: size.0,
        height: size.1,
        edges,
    })
}

impl<'a> SourceFetch<'a> {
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

    /// The source a fetch hands out without further work when its area
    /// lies inside the input ([`InPlace::holds`]), if there is one: a whole
    /// source, or a planar frame's planes read in place. A caller that
    /// fetches once per small area (H.264: every macroblock) takes it once
    /// and fetches only the areas past the input's edge, which at 540 lines
    /// (coded at 544) are one macroblock row in 34.
    #[must_use]
    pub fn in_place(&self) -> Option<InPlace<'a>> {
        match &self.input {
            Input::Whole(source) => Some(InPlace {
                source: *source,
                input: self.coded,
                coded: self.coded,
            }),
            Input::Frame {
                frame, resident, ..
            } => resident.map(|source| InPlace {
                source,
                input: (frame.width(), frame.height()),
                coded: self.coded,
            }),
        }
    }

    /// The source every fetch hands out whatever its (nonempty) area, if
    /// there is one: a whole source, or a planar frame at the coded size.
    /// A frame coded larger than the input has none (its edge fetches are
    /// padded); see [`Self::in_place`] for the areas inside the input.
    #[must_use]
    pub fn every_fetch(&self) -> Option<Source<'a>> {
        self.in_place()
            .filter(InPlace::is_every_fetch)
            .map(|in_place| in_place.source)
    }

    /// Whether a reader of the input's chroma reads it in place (a whole
    /// source or a planar frame): NV12 chroma is split into planes one band
    /// at a time, once, for the coding pass, and a second reader would split
    /// it again.
    #[must_use]
    pub fn chroma_in_place(&self) -> bool {
        match &self.input {
            Input::Whole(_) => true,
            Input::Frame { frame, .. } => !frame.is_nv12(),
        }
    }

    /// `(x, y)` clipped to the coded size.
    ///
    /// # Panics
    ///
    /// If nothing is left.
    fn clip(&self, (x, y): (Range<usize>, Range<usize>)) -> (Range<usize>, Range<usize>) {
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
    }

    /// The source of luma columns `x` and rows `y` (frame coordinates,
    /// clipped to the coded size; chroma: the samples they cover), for a
    /// superblock with the margin its readers need. Planes read in place
    /// are the caller's, continued by the area's edge blocks where it
    /// reaches past the input; NV12 chroma holds at least the area's rows.
    ///
    /// # Panics
    ///
    /// If the clipped area is empty.
    pub fn fetch(&mut self, x: Range<usize>, y: Range<usize>) -> Source<'_> {
        self.fetch_split((x.clone(), y.clone()), (x, y))
    }

    /// [`Self::fetch`] of the `luma` area `(x, y)` for the luma plane and of
    /// the `chroma` area (in luma coordinates) for the chroma planes: a
    /// reader that reaches further in luma than in chroma pads and converts
    /// no more chroma than it reads.
    ///
    /// # Panics
    ///
    /// If either clipped area is empty.
    pub fn fetch_split(
        &mut self,
        luma: (Range<usize>, Range<usize>),
        chroma: (Range<usize>, Range<usize>),
    ) -> Source<'_> {
        let (luma, chroma) = (self.clip(luma), self.clip(chroma));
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
                // `InPlace::holds` is the same test, for callers that skip the fetch.
                if let Some(source) = (*resident).filter(|_| inside(&luma) && inside(&chroma)) {
                    return source;
                }
                (*frame, &mut **buffers, *deinterleave)
            }
        };
        for index in PlaneIndex::ALL {
            let (x, y) = if index == PlaneIndex::Y {
                &luma
            } else {
                &chroma
            };
            let (columns, rows) = plane_area(index, x, y);
            match (in_place(frame, index), frame) {
                (Some(plane), _) => {
                    let edges = &mut buffers.edges[index as usize];
                    buffers.padded += edges.pad(&plane, (&columns, &rows));
                }
                (None, RawFrame::Nv12 { uv, .. }) => {
                    let size = ChromaFormat::Yuv420.plane_size(index, coded);
                    buffers.band.hold(deinterleave, &uv, size, rows);
                }
                (None, RawFrame::I420 { .. }) => unreachable!("planar planes are read in place"),
            }
        }
        let buffers = &*buffers;
        let planes = PlaneIndex::ALL.map(|index| {
            let edges = &buffers.edges[index as usize];
            let Some(mut plane) = plane_in_place(frame, index, coded, Some(edges)) else {
                let size = ChromaFormat::Yuv420.plane_size(index, coded);
                return buffers.band.plane(index, size);
            };
            // An area in the partial block row reads the bottom edge as
            // its plane (the superblocks of that row, block by block).
            let (x, y) = if index == PlaneIndex::Y {
                &luma
            } else {
                &chroma
            };
            let (columns, rows) = plane_area(index, x, y);
            if let Some((samples, first_row)) = edges.bottom_rows(columns.end, rows.start) {
                (plane.samples, plane.first_row) = (samples, first_row);
            }
            plane
        });
        Source {
            planes,
            format: ChromaFormat::Yuv420,
            visible: (frame.width(), frame.height()),
        }
    }

    /// The luma plane for a reader of columns `x` and rows `y` alone (frame
    /// coordinates, clipped to the coded size): the caller's luma (planar
    /// in every layout), continued by the area's edge blocks where it
    /// reaches past the input. For luma-only measurements, which then
    /// convert no chroma; an area that may reach past the input is read
    /// by [`SourcePlane::parts`].
    ///
    /// # Panics
    ///
    /// If the clipped area is empty.
    pub fn fetch_luma(&mut self, x: Range<usize>, y: Range<usize>) -> SourcePlane<'_> {
        let (x, y) = self.clip((x, y));
        let coded = self.coded;
        match &mut self.input {
            Input::Whole(source) => *source.plane(PlaneIndex::Y),
            Input::Frame { frame, buffers, .. } => {
                let luma = frame.luma();
                let edges = if x.end <= luma.width() && y.end <= luma.height() {
                    None
                } else {
                    let edges = &mut buffers.edges[PlaneIndex::Y as usize];
                    buffers.padded += edges.pad(&luma, (&x, &y));
                    Some(&*edges)
                };
                plane_in_place(*frame, PlaneIndex::Y, coded, edges)
                    .expect("luma is planar in every layout")
            }
        }
    }

    /// Plane `index` for a reader of that plane alone, over luma columns
    /// `x` and rows `y` (frame coordinates, clipped to the coded size):
    /// luma through [`Self::fetch_luma`], so a luma reader splits no NV12
    /// chroma, and a chroma plane through [`Self::fetch`].
    ///
    /// # Panics
    ///
    /// If the clipped area is empty.
    pub fn fetch_plane(
        &mut self,
        index: PlaneIndex,
        x: Range<usize>,
        y: Range<usize>,
    ) -> SourcePlane<'_> {
        if index == PlaneIndex::Y {
            self.fetch_luma(x, y)
        } else {
            *self.fetch(x, y).plane(index)
        }
    }

    /// [`Self::fetch_plane`] of luma rows `y` across the whole coded width.
    pub fn fetch_plane_rows(&mut self, index: PlaneIndex, y: Range<usize>) -> SourcePlane<'_> {
        self.fetch_plane(index, 0..self.coded.0, y)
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

/// Copy `columns` x `rows` of `plane` into `out` (of that size), repeating
/// the last column and row past the plane.
fn copy_extended(
    out: &mut PlaneViewMut<'_>,
    plane: &PlaneView<'_>,
    columns: &Range<usize>,
    rows: &Range<usize>,
) {
    let cols = inside(columns, plane.width());
    for (y, row) in rows.clone().enumerate() {
        let out = &mut out.row_mut(y)[..columns.len()];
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
    use core::ops::Range;

    use super::{EDGE_BLOCK, SourceBuffers, SourceCopies, SourcePadding};
    use crate::view::{PlaneView, PlaneViewMut};
    use crate::{Picture, PlaneIndex, RawFrame, Source, SourcePlane};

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

    /// Every sample of `source`'s fetched area, read in parts, is the
    /// bordered copy's.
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
            assert_plane_matches(source.plane(i), want.plane(i), (x0..x1, y0..y1));
        }
    }

    /// `plane`'s `area`, read in parts that tile it, is `want`'s.
    fn assert_plane_matches(
        plane: &SourcePlane<'_>,
        want: &crate::Plane,
        (x, y): (Range<usize>, Range<usize>),
    ) {
        let mut samples = 0;
        for part in plane.parts(x.clone(), y.clone()) {
            let (w, h) = (part.view.width(), part.view.height());
            let want = want.region(part.x as isize, part.y as isize, w, h).unwrap();
            assert!(part.view.rows().eq(want.rows()), "area {x:?} x {y:?}");
            assert!(x.start <= part.x && part.x + w <= x.end);
            assert!(y.start <= part.y && part.y + h <= y.end);
            samples += w * h;
        }
        assert_eq!(samples, x.len() * y.len(), "parts tile {x:?} x {y:?}");
    }

    #[test]
    fn an_area_inside_the_input_is_read_in_place() {
        let p = picture(128, 72);
        let mut buffers = SourceBuffers::new();
        let mut source = buffers.frame(RawFrame::from_picture(&p), PADDING, &deinterleave);
        let mut fetch = source.fetch((128, 72));
        let source = fetch.fetch(63..129, 0..65);
        for i in PlaneIndex::ALL {
            assert_eq!(
                source.plane(i).view().data().as_ptr(),
                p.plane(i).view().data().as_ptr(),
                "plane {i:?} in place"
            );
        }
        assert_eq!(buffers.copies(), SourceCopies::default());
    }

    /// The planes `in_place` hands out are those of every fetch it holds:
    /// all areas at the coded size, the areas inside the input at a larger
    /// coded size (and none past it); NV12 has none. `every_fetch` is them
    /// only at the coded size.
    #[test]
    fn in_place_is_what_the_fetches_it_holds_hand_out() {
        let p = picture(128, 72);
        // The same planes: the same samples for the fetched 16x16 luma block
        // at (112, 56) and the 8x8 chroma blocks it covers, at the same size.
        let same = |a: &Source<'_>, b: &Source<'_>| {
            PlaneIndex::ALL.iter().all(|&i| {
                let (first, second) = (a.plane(i), b.plane(i));
                let (column, row, side) = if i == PlaneIndex::Y {
                    (112, 56, 16)
                } else {
                    (56, 28, 8)
                };
                let at =
                    |plane: &SourcePlane<'_>| plane.block(column, row, side, side).row(0).as_ptr();
                at(first) == at(second)
                    && (first.width(), first.height()) == (second.width(), second.height())
            })
        };
        let mut buffers = SourceBuffers::new();
        let mut source = buffers.frame(RawFrame::from_picture(&p), PADDING, &deinterleave);
        let mut fetch = source.fetch((128, 72));
        let whole = fetch.in_place().expect("planar");
        assert!(whole.is_every_fetch() && whole.holds(200, 200));
        assert!(same(
            &fetch.every_fetch().expect("planar at the coded size"),
            whole.source()
        ));
        assert!(same(whole.source(), &fetch.fetch(112..128, 56..72)));
        let mut buffers = SourceBuffers::new();
        let mut source = buffers.frame(RawFrame::from_picture(&p), PADDING, &deinterleave);
        let mut larger = source.fetch((128, 80));
        let inside = larger.in_place().expect("planar");
        assert!(!inside.is_every_fetch() && larger.every_fetch().is_none());
        assert!(inside.holds(128, 72) && !inside.holds(128, 73));
        assert!(same(inside.source(), &larger.fetch(112..200, 56..72)));
        let packed = nv12(&p);
        let frame = RawFrame::packed_nv12(&packed, 128, 72).unwrap();
        let mut buffers = SourceBuffers::new();
        let mut source = buffers.frame(frame, PADDING, &deinterleave);
        let nv12 = source.fetch((128, 72));
        assert!(nv12.in_place().is_none() && nv12.every_fetch().is_none());
    }

    /// The padding of the 100x72 test frames coded at 112x80: luma edge
    /// blocks from column and row 64 to 128, chroma (50x36, coded 56x40)
    /// from 32.
    const PADDING: SourcePadding = SourcePadding {
        luma: EDGE_BLOCK,
        chroma: EDGE_BLOCK / 2,
        coded: (112, 80),
    };
    /// The samples of a luma edge block: 64x64 and its 2-sample lead-in.
    const LUMA_BLOCK: u64 = 64 * 66;
    /// The samples of both chroma planes' edge blocks in the partial block
    /// column (25 wide with the lead-in: rows 0..32, then 32..40) and in
    /// the partial block row (9 high: columns 0..32, then 32..56).
    const CHROMA_COLUMN: [u64; 2] = [2 * 25 * 32, 2 * 25 * 8];
    const CHROMA_ROW: [u64; 2] = [2 * 32 * 9, 2 * 24 * 9];

    /// An area past the input is the caller's samples up to the edge
    /// blocks and a copy only from there: the blocks copied are those of
    /// the partial last block column and row in which the area leaves the
    /// input, no more.
    #[test]
    fn only_the_edge_blocks_an_area_needs_are_copied() {
        let p = picture(100, 72);
        let want = bordered(&p);
        let chroma_all: u64 = CHROMA_COLUMN.iter().chain(&CHROMA_ROW).sum();
        // (area, its luma edge blocks, its chroma edge samples)
        for (x, y, luma, chroma) in [
            // The top block of the partial block column.
            ((0, 112), (0, 64), 1, CHROMA_COLUMN[0]),
            // The first block of the partial block row.
            ((0, 64), (64, 80), 1, CHROMA_ROW[0]),
            // Both blocks of the column and both of the row (the corner
            // block is in each).
            ((0, 112), (62, 80), 4, chroma_all),
            // The corner block, in the column and in the row.
            ((95, 112), (70, 80), 2, CHROMA_COLUMN[1] + CHROMA_ROW[1]),
            // Inside the input, though inside its partial blocks: nothing.
            ((60, 100), (60, 72), 0, 0),
        ] {
            let mut buffers = SourceBuffers::new();
            let mut source = buffers.frame(RawFrame::from_picture(&p), PADDING, &deinterleave);
            let mut fetch = source.fetch((112, 80));
            let source = fetch.fetch(x.0..x.1, y.0..y.1);
            assert_area_matches(&source, &want, x, y);
            // Up to the edge blocks the planes are the caller's (an area
            // wholly in the partial block row reads that row's edge alone).
            for i in PlaneIndex::ALL.into_iter().filter(|_| y.0 < 62) {
                assert_eq!(
                    source.plane(i).block(0, 0, 16, 16).data().as_ptr(),
                    p.plane(i).view().data().as_ptr(),
                    "plane {i:?} in place"
                );
            }
            assert_eq!(
                buffers.copies().padded,
                luma * LUMA_BLOCK + chroma,
                "area {x:?} x {y:?}"
            );
        }
    }

    /// A block is one piece inside the input or inside the edge blocks,
    /// never across: such an area is read in parts.
    #[test]
    fn a_block_across_the_edge_blocks_is_read_in_parts() {
        let p = picture(100, 72);
        let mut buffers = SourceBuffers::new();
        let mut source = buffers.frame(RawFrame::from_picture(&p), PADDING, &deinterleave);
        let mut fetch = source.fetch((112, 80));
        let luma = fetch.fetch_luma(0..112, 0..80);
        assert!(luma.region(0, 0, 100, 72).is_some(), "the input");
        assert!(luma.region(64, 0, 48, 80).is_some(), "the right edge");
        assert!(luma.region(0, 64, 64, 16).is_some(), "the bottom edge");
        assert!(luma.region(61, 0, 51, 8).is_none(), "across the right edge");
        assert!(
            luma.region(0, 61, 8, 19).is_none(),
            "across the bottom edge"
        );
        // An edge block with the row above and the column left of it.
        assert!(luma.region(63, 31, 33, 33).is_some(), "the lead-in");
        assert!(luma.region(31, 63, 33, 17).is_some(), "the lead-in");
        assert!(luma.region(64, 0, 49, 8).is_none(), "past the coded size");
        assert!(luma.whole().is_none());
        assert_eq!(luma.real_size(), (100, 72));
        let parts: Vec<_> = luma
            .parts(0..112, 0..80)
            .into_iter()
            .map(|part| (part.x, part.y, part.view.width(), part.view.height()))
            .collect();
        assert_eq!(parts, [(0, 0, 64, 64), (64, 0, 48, 80), (0, 64, 64, 16)]);
    }

    /// Every fetch of a frame, of any pass and coded size, in any order,
    /// reads the edge blocks the frame's first reach built: each is copied
    /// once per frame.
    #[test]
    fn an_edge_block_is_copied_once_per_frame() {
        let p = picture(100, 72);
        let want = bordered(&p);
        let areas = [
            ((0, 128), (64, 128)),
            ((62, 112), (0, 80)),
            ((0, 64), (62, 80)),
            ((64, 128), (64, 128)),
        ];
        let mut buffers = SourceBuffers::new();
        let frames = 3;
        for frame in 0..frames {
            let mut source = buffers.frame(RawFrame::from_picture(&p), PADDING, &deinterleave);
            // The analysis' size (luma alone), then the codec's, as the
            // engine's passes.
            for (pass, coded) in [(128, 128), (112, 80), (128, 128)].into_iter().enumerate() {
                let mut fetch = source.fetch(coded);
                for k in 0..areas.len() {
                    let (x, y) = areas[(k + pass + frame) % areas.len()];
                    let (x, y) = ((x.0, x.1.min(coded.0)), (y.0, y.1.min(coded.1)));
                    if coded == PADDING.coded {
                        assert_area_matches(&fetch.fetch(x.0..x.1, y.0..y.1), &want, x, y);
                    }
                    let luma = fetch.fetch_luma(x.0..x.1, y.0..y.1);
                    assert_plane_matches(&luma, want.plane(PlaneIndex::Y), (x.0..x.1, y.0..y.1));
                }
            }
        }
        // Both blocks of the partial block column and both of the partial
        // block row, in each plane.
        let chroma: u64 = CHROMA_COLUMN.iter().chain(&CHROMA_ROW).sum();
        assert_eq!(
            buffers.copies().padded,
            frames as u64 * (4 * LUMA_BLOCK + chroma)
        );
    }

    /// The edge blocks are one frame's: the next frame through the same
    /// buffers reads its own samples there. (A fetch of a caller's frame
    /// exists only through `SourceBuffers::frame`, which starts the frame.)
    #[test]
    fn a_new_frame_never_reads_the_last_frames_edge_blocks() {
        let first = picture(100, 72);
        let mut second = picture(100, 72);
        for index in PlaneIndex::ALL {
            let mut view = second.plane_mut(index).view_mut();
            for y in 0..view.height() {
                for sample in view.row_mut(y) {
                    *sample = !*sample;
                }
            }
        }
        let mut buffers = SourceBuffers::new();
        for p in [&first, &second, &first] {
            let want = bordered(p);
            let mut source = buffers.frame(RawFrame::from_picture(p), PADDING, &deinterleave);
            let mut fetch = source.fetch((112, 80));
            // The corner alone, then all: the blocks built of this frame.
            for (x, y) in [((64, 112), (64, 80)), ((0, 112), (0, 80))] {
                assert_area_matches(&fetch.fetch(x.0..x.1, y.0..y.1), &want, x, y);
            }
            // A block no fetch of this frame reached is not handed out,
            // though the last frame built it.
            let mut source = buffers.frame(RawFrame::from_picture(p), PADDING, &deinterleave);
            let mut fetch = source.fetch((112, 80));
            let luma = fetch.fetch_luma(64..112, 64..80);
            assert!(luma.region(64, 64, 48, 16).is_some());
            assert!(luma.region(64, 0, 48, 64).is_none(), "not built yet");
        }
    }

    #[test]
    fn luma_alone_is_read_in_place_or_padded() {
        let p = picture(100, 72);
        let want = bordered(&p);
        let packed = nv12(&p);
        let frame = RawFrame::packed_nv12(&packed, 100, 72).unwrap();
        let mut buffers = SourceBuffers::new();
        let mut source = buffers.frame(frame, PADDING, &deinterleave);
        let mut fetch = source.fetch((112, 80));
        let inside = fetch.fetch_luma(0..100, 8..72).block(0, 8, 100, 64);
        assert_eq!(inside.data().as_ptr(), packed[800..].as_ptr());
        for (x, y) in [(0..112, 64..80), (90..112, 0..80)] {
            let luma = fetch.fetch_luma(x.clone(), y.clone());
            assert_plane_matches(&luma, want.plane(PlaneIndex::Y), (x, y));
        }
        let copies = buffers.copies();
        // The corner block (in the column and in the row) and the row's
        // other block, then the column's other block.
        assert_eq!(copies.padded, 4 * LUMA_BLOCK);
        assert_eq!(copies.split, 0, "luma alone converts no chroma");
    }

    #[test]
    fn nv12_chroma_is_split_a_band_at_a_time() {
        let p = picture(100, 72);
        let want = bordered(&p);
        let packed = nv12(&p);
        let frame = RawFrame::packed_nv12(&packed, 100, 72).unwrap();
        let mut buffers = SourceBuffers::new();
        let mut source = buffers.frame(frame, PADDING, &deinterleave);
        let mut fetch = source.fetch((112, 80));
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
        // Chroma rows 0..32 (twice: the third area's band replaced them)
        // and 32..40 (row 31 of that band is carried from the first), both
        // planes across the coded chroma width.
        assert_eq!(buffers.copies().split, 2 * 56 * (32 + 8 + 32));
    }

    /// Macroblock rows fetched down the frame with the line above each
    /// (coding's reach), as H.264 codes: each chroma row is split once,
    /// the lead-in row of a band carried from the band before.
    #[test]
    fn a_pass_down_the_frame_splits_each_chroma_row_once() {
        let (width, height) = (96, 200);
        let p = picture(width, height);
        let want = bordered(&p);
        let packed = nv12(&p);
        let frame = RawFrame::packed_nv12(&packed, width, height).unwrap();
        let coded = (width, height.next_multiple_of(16));
        let padding = SourcePadding { coded, ..PADDING };
        let mut buffers = SourceBuffers::new();
        let mut source = buffers.frame(frame, padding, &deinterleave);
        let mut fetch = source.fetch(coded);
        for top in (0..coded.1).step_by(16) {
            for left in (0..width).step_by(16) {
                let (x, y) = (
                    left.saturating_sub(2)..left + 16,
                    top.saturating_sub(2)..top + 16,
                );
                let area = fetch.fetch(x.clone(), y.clone());
                assert_area_matches(&area, &want, (x.start, x.end), (y.start, y.end));
            }
        }
        let chroma = (width / 2) * (coded.1 / 2);
        assert_eq!(buffers.copies().split, 2 * chroma as u64);
    }
}
