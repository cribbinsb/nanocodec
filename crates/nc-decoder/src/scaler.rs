//! A region of a decoded picture at the size a caller wants, as I420 or RGB
//! in the caller's memory: [`RegionScaler`].
//!
//! The scaling is `nc_dsp`'s Lanczos-3 filter, which also low-passes when it
//! makes smaller; the conversion to RGB is its [`DisplayMatrix`]. This module
//! checks what the caller asks for, maps the region onto each plane of any
//! chroma format and keeps the filter tables and the scratch between calls.

use std::fmt;

use nc_common::{
    ChromaFormat, ColourInfo, PlaneIndex, PlaneView, PlaneViewMut, Sample, ShownFrame, ShownPicture,
};
use nc_dsp::{DisplayMatrix, Dsp, PlaneResampler, Span};

/// Longest side of an output: well past any display, and it bounds the scratch.
const MAX_OUTPUT_SIDE: usize = 1 << 14;

/// A rectangle of a picture, in luma samples from its top-left corner. Any
/// position and size inside the picture will do, odd ones too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    /// First column.
    pub x: usize,
    /// First row.
    pub y: usize,
    /// Columns.
    pub width: usize,
    /// Rows.
    pub height: usize,
}

impl Region {
    /// All of a picture of `size`.
    #[must_use]
    pub const fn whole((width, height): (usize, usize)) -> Self {
        Self {
            x: 0,
            y: 0,
            width,
            height,
        }
    }

    fn is_inside(&self, (width, height): (usize, usize)) -> bool {
        let fits = |start: usize, length: usize, whole: usize| {
            length > 0 && start.checked_add(length).is_some_and(|end| end <= whole)
        };
        fits(self.x, self.width, width) && fits(self.y, self.height, height)
    }
}

/// How the bytes of a pixel lie in an RGB output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RgbLayout {
    /// R, G, B.
    Rgb,
    /// R, G, B and an opaque alpha of 255.
    Rgba,
}

impl RgbLayout {
    /// Bytes of a pixel.
    #[must_use]
    pub const fn pixel_bytes(self) -> usize {
        match self {
            Self::Rgb => 3,
            Self::Rgba => 4,
        }
    }
}

/// The caller's memory for an RGB output of `width` x `height` pixels.
#[derive(Debug)]
pub struct RgbMut<'a> {
    /// The pixels, row after row.
    pub data: &'a mut [u8],
    /// Bytes from one row to the next.
    pub stride: usize,
    /// Pixels in a row.
    pub width: usize,
    /// Rows.
    pub height: usize,
    /// The bytes of a pixel.
    pub layout: RgbLayout,
}

/// Why a region could not be given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ScaleError {
    /// The region is empty or leaves the picture.
    Region,
    /// The output is empty or longer than 16384 on a side, its planes are not
    /// those of an I420 picture, or its memory does not hold it.
    Output,
    /// The stream signals a colour matrix that is not converted to RGB: neither
    /// BT.601, BT.709 nor BT.2020.
    Matrix,
}

impl fmt::Display for ScaleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Region => "the region is empty or leaves the picture",
            Self::Output => "the output's size, planes or memory do not fit",
            Self::Matrix => "the stream's colour matrix is not converted to RGB",
        })
    }
}

impl std::error::Error for ScaleError {}

/// What the filter tables depend on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Geometry {
    picture: (usize, usize),
    format: ChromaFormat,
    region: Region,
    output: (usize, usize),
}

/// Gives regions of decoded pictures at any size.
///
/// ```no_run
/// use nc_decoder::{Region, RegionScaler, RgbLayout, RgbMut, TimedPicture};
///
/// # fn picture() -> TimedPicture<'static> { unimplemented!() }
/// # fn main() -> Result<(), nc_decoder::ScaleError> {
/// let picture = picture();
/// let mut scaler = RegionScaler::new();
/// let mut rgb = vec![0; 3 * 320 * 180];
/// let region = Region { x: 640, y: 0, width: 640, height: 360 };
/// scaler.to_rgb(
///     &picture.frame,
///     picture.colour,
///     region,
///     RgbMut { data: &mut rgb, stride: 3 * 320, width: 320, height: 180, layout: RgbLayout::Rgb },
/// )?;
/// # Ok(())
/// # }
/// ```
///
/// The filter is Lanczos-3, stretched when it makes smaller so that nothing
/// aliases. At the region's edges it reads the few samples around it that it
/// reaches, so neighbouring regions join without a seam, and reads nothing else
/// of the picture. A region at its own size is copied. Width and height scale
/// independently: the caller keeps the proportions it wants.
///
/// Deeper samples give their top 8 bits. Chroma samples are taken to lie in
/// the middle of the pixels they cover.
///
/// For small pictures of a long recording, give a decoder the key frames alone:
/// [`Decoder::reset`](crate::Decoder::reset), `push` one, `flush`, and scale what
/// `next_picture` gives.
///
/// Keep one for many pictures: the filter tables stay while the region and the
/// sizes do, and the scratch memory (about three bytes a pixel of the output,
/// and the output's width times the region's rows) is used again.
#[derive(Debug)]
pub struct RegionScaler {
    dsp: Dsp,
    plans: Option<(Geometry, [PlaneResampler; 3])>,
    /// Each plane's window at 8 bits, of a deeper picture.
    narrowed: [Vec<u8>; 3],
    /// Each plane at the output's size, on the way to RGB.
    scaled: [Vec<u8>; 3],
    /// Two rows of RGBA, on the way to three bytes a pixel.
    rgba: Vec<u8>,
}

impl Default for RegionScaler {
    fn default() -> Self {
        Self::new()
    }
}

impl RegionScaler {
    /// A scaler; its tables and scratch come with the first picture.
    #[must_use]
    pub fn new() -> Self {
        Self {
            dsp: Dsp::new(),
            plans: None,
            narrowed: Default::default(),
            scaled: Default::default(),
            rgba: Vec::new(),
        }
    }

    /// Write `region` of `frame` into the I420 planes `out` (Y, Cb, Cr), whose
    /// size is the output's; the chroma planes hold half as many columns and rows,
    /// rounded up.
    ///
    /// # Errors
    /// [`ScaleError::Region`] and [`ScaleError::Output`]; nothing is written then.
    pub fn to_i420(
        &mut self,
        frame: &ShownFrame<'_>,
        region: Region,
        mut out: [PlaneViewMut<'_>; 3],
    ) -> Result<(), ScaleError> {
        let output = (out[0].width(), out[0].height());
        let chroma = PlaneIndex::U.size_in(output);
        if out[1..].iter().any(|p| (p.width(), p.height()) != chroma) {
            return Err(ScaleError::Output);
        }
        self.plan(frame, region, output)?;
        let Some((_, plans)) = &mut self.plans else {
            unreachable!("planned above");
        };
        for (plane, ((plan, narrowed), out)) in PlaneIndex::ALL
            .into_iter()
            .zip(plans.iter_mut().zip(&mut self.narrowed).zip(&mut out))
        {
            let window = window(frame, plane, plan, narrowed);
            self.dsp.resample_region(plan, &window, out);
        }
        Ok(())
    }

    /// Write `region` of `frame` into `out` as RGB. `colour` is what the stream
    /// signals ([`TimedPicture::colour`](crate::TimedPicture::colour)): its matrix
    /// and range make the conversion. A stream that signals no matrix is taken as
    /// BT.709 when its pictures are more than 576 rows tall and as BT.601 up to
    /// there, and one that signals no range as limited, as players do.
    ///
    /// Primaries and transfer are left as they are: an HDR or wide-gamut stream
    /// gives its own R, G and B.
    ///
    /// # Errors
    /// Any [`ScaleError`]; nothing is written then.
    pub fn to_rgb(
        &mut self,
        frame: &ShownFrame<'_>,
        colour: ColourInfo,
        region: Region,
        out: RgbMut<'_>,
    ) -> Result<(), ScaleError> {
        let RgbMut {
            data,
            stride,
            width,
            height,
            layout,
        } = out;
        // The side first: it keeps the products small.
        let row_bytes = width.min(MAX_OUTPUT_SIDE) * layout.pixel_bytes();
        let view = PlaneViewMut::new(data, stride, row_bytes, height).ok_or(ScaleError::Output)?;
        let matrix = DisplayMatrix::signalled(colour, frame.size().1).ok_or(ScaleError::Matrix)?;
        self.plan(frame, region, (width, height))?;
        let Some((_, plans)) = &mut self.plans else {
            unreachable!("planned above");
        };
        let mut planes = plans
            .iter_mut()
            .zip(&mut self.narrowed)
            .zip(&mut self.scaled)
            .zip(PlaneIndex::ALL)
            .map(|(((plan, narrowed), scaled), plane)| {
                let window = window(frame, plane, plan, narrowed);
                if plan.is_copy() {
                    return window;
                }
                let (width, height) = plan.out_size();
                scaled.resize(width * height, 0);
                let mut target =
                    PlaneViewMut::new(scaled, width, width, height).expect("sized above");
                self.dsp.resample_region(plan, &window, &mut target);
                PlaneView::new(scaled, width, width, height).expect("sized above")
            });
        let [Some(luma), Some(cb), Some(cr)] = [planes.next(), planes.next(), planes.next()] else {
            unreachable!("three planes");
        };
        convert(
            (&self.dsp, matrix),
            [luma, cb, cr],
            &mut self.rgba,
            (layout, view),
        );
        Ok(())
    }

    /// Check the request and have the filter tables for it.
    fn plan(
        &mut self,
        frame: &ShownFrame<'_>,
        region: Region,
        output: (usize, usize),
    ) -> Result<(), ScaleError> {
        let geometry = Geometry {
            picture: frame.size(),
            format: match frame {
                ShownFrame::Eight(p) => p.chroma_format(),
                ShownFrame::High(p, _) => p.chroma_format(),
            },
            region,
            output,
        };
        if !region.is_inside(geometry.picture) {
            return Err(ScaleError::Region);
        }
        let side = |length: usize| (1..=MAX_OUTPUT_SIDE).contains(&length);
        if !(side(output.0) && side(output.1)) {
            return Err(ScaleError::Output);
        }
        if self.plans.as_ref().is_none_or(|(g, _)| *g != geometry) {
            let planes = PlaneIndex::ALL.map(|plane| geometry.plane(plane));
            self.plans = Some((geometry, planes));
        }
        Ok(())
    }
}

impl Geometry {
    /// The filter of one plane.
    fn plane(&self, plane: PlaneIndex) -> PlaneResampler {
        let (sx, sy) = self.format.plane_subsampling(plane);
        let (out_sx, out_sy) = ChromaFormat::Yuv420.plane_subsampling(plane);
        let (width, height) = plane.size_in(self.output);
        // The output plane's samples cover `covered` pixels, one more than an odd
        // output has: the region it spans grows by as much. One division, so that
        // a region at its own size stays exact.
        let span =
            |start: usize, length: usize, shift: usize, covered: usize, pixels: usize| Span {
                start: start as f64 / f64::from(1u32 << shift),
                length: (length * covered) as f64 / (pixels << shift) as f64,
            };
        let Region { x, y, .. } = self.region;
        PlaneResampler::of_region(
            self.format.plane_size(plane, self.picture),
            [
                span(x, self.region.width, sx, width << out_sx, self.output.0),
                span(y, self.region.height, sy, height << out_sy, self.output.1),
            ],
            (width, height),
        )
    }
}

/// The samples of `plane` that `plan` reads, at 8 bits: the picture's own, or a
/// deeper picture's top bits in `narrowed`.
fn window<'a>(
    frame: &ShownFrame<'a>,
    plane: PlaneIndex,
    plan: &PlaneResampler,
    narrowed: &'a mut Vec<u8>,
) -> PlaneView<'a> {
    fn part<'p, T: Sample>(
        picture: &ShownPicture<'p, T>,
        plane: PlaneIndex,
        plan: &PlaneResampler,
    ) -> PlaneView<'p, T> {
        let ((x, y), (width, height)) = (plan.origin(), plan.in_size());
        picture
            .plane(plane)
            .sub_view(x, y, width, height)
            .expect("the plan's window lies in the plane")
    }
    match frame {
        ShownFrame::Eight(picture) => part(picture, plane, plan),
        ShownFrame::High(picture, depths) => {
            let source = part(picture, plane, plan);
            let shift = depths.plane(plane as usize).above_eight();
            let (width, height) = (source.width(), source.height());
            narrowed.resize(width * height, 0);
            // A loop the compiler vectorises; deep streams are rare here.
            for (out, row) in narrowed.chunks_exact_mut(width).zip(source.rows()) {
                for (out, &sample) in out.iter_mut().zip(row) {
                    *out = (sample >> shift) as u8;
                }
            }
            PlaneView::new(narrowed, width, width, height).expect("sized above")
        }
    }
}

/// Convert I420 `planes` into `out`, two rows at a time, by way of `rgba` for
/// three bytes a pixel.
fn convert(
    (dsp, matrix): (&Dsp, DisplayMatrix),
    [luma, cb, cr]: [PlaneView<'_>; 3],
    rgba: &mut Vec<u8>,
    (layout, mut out): (RgbLayout, PlaneViewMut<'_>),
) {
    let (width, height) = (luma.width(), luma.height());
    let row_bytes = RgbLayout::Rgba.pixel_bytes() * width;
    if layout == RgbLayout::Rgb {
        rgba.resize(2 * row_bytes, 0);
    }
    let (stride, bytes) = (out.stride(), out.width());
    for (pair, rows) in out
        .data_mut()
        .chunks_mut(stride.saturating_mul(2))
        .take(height.div_ceil(2))
        .enumerate()
    {
        let y = 2 * pair;
        let lone = y + 1 == height;
        let (top, bottom) = if lone {
            (&mut rows[..bytes], &mut [][..])
        } else {
            let (top, bottom) = rows.split_at_mut(stride);
            (&mut top[..bytes], &mut bottom[..bytes])
        };
        let luma_rows = [luma.row(y), if lone { &[] } else { luma.row(y + 1) }];
        let chroma = [cb.row(pair), cr.row(pair)];
        match layout {
            RgbLayout::Rgba => dsp.i420_to_rgba_rows(matrix, luma_rows, chroma, [top, bottom]),
            RgbLayout::Rgb => {
                let (first, second) = rgba.split_at_mut(row_bytes);
                let second = if lone { &mut second[..0] } else { second };
                dsp.i420_to_rgba_rows(matrix, luma_rows, chroma, [&mut *first, &mut *second]);
                dsp.rgba_to_rgb(first, top);
                dsp.rgba_to_rgb(second, bottom);
            }
        }
    }
}

#[cfg(test)]
mod tests;
