//! Per-cell SADs of an input against a reconstruction, at full resolution:
//! frame hold's test of whether showing a reconstruction instead of coding
//! an input changes what the viewer sees (`nc-encoder` `hold.rs`, "Near
//! repeats").
//!
//! A hold shows the reconstruction of the last frame coded from its own
//! input. For an input to be held near-repeat, every cell's SAD against
//! that reconstruction may exceed the shown frame's own SAD against it (its
//! coding error) by no more than a bound: the viewer then sees the input
//! about as well as the shown frame was seen. A SAD sums the absolute
//! difference of every sample at its position, so no change cancels in it:
//! the half-level screen that comes first averages 2x2 samples, and a fine
//! pattern shifted by a sample, or colour moving within an 8x8 cell, leaves
//! those averages unchanged (review 2026-12-05: stripes inverting phase and
//! swapped U columns were held at QP 12). Where coding lost the detail (a
//! coarse step), the input's SAD stays the shown frame's, as coding it
//! again would leave it. Nothing of the shown frame's pixels is kept (owner,
//! 2026-12-02): only its SADs, one `u16` a cell, taken when it is coded.
//!
//! Cells are 8x8 samples of the luma and of each 4:2:0 chroma plane; a cell
//! at the right or bottom edge covers only the visible samples.

use nc_common::{Picture, PlaneIndex, PlaneView, RawFrame, StoredChroma};
use nc_dsp::Dsp;

/// Side of a cell, in samples of its plane.
pub const CELL: usize = 8;

/// One frame's cell SADs against a reconstruction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellSads {
    /// The visible luma size.
    size: (usize, usize),
    /// Per plane (Y, U, V): each cell's SAD, `row * cols + col`.
    sads: [Vec<u16>; 3],
}

/// The most a cell's SAD may exceed the shown frame's, per sample of the
/// cell, in luma and in chroma ([`CellSads::exceeds`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Slack {
    /// Per luma sample.
    pub luma: f64,
    /// Per chroma sample.
    pub chroma: f64,
}

impl Slack {
    /// No growth at all: what an exact repeat leaves.
    pub const NONE: Self = Self {
        luma: 0.,
        chroma: 0.,
    };
}

impl CellSads {
    /// The cell SADs of the visible part of `input` against `recon` (at
    /// least the input's size; a codec's padded picture).
    #[must_use]
    pub fn of(dsp: &Dsp, input: RawFrame<'_>, recon: &Picture) -> Self {
        let (width, height) = (input.width(), input.height());
        let rec = |plane| recon.plane(plane).view();
        let chroma = match input.stored_chroma() {
            StoredChroma::Planar { u, v } => [
                plane_sads(dsp, &u, (1, 0), &rec(PlaneIndex::U)),
                plane_sads(dsp, &v, (1, 0), &rec(PlaneIndex::V)),
            ],
            StoredChroma::Interleaved(uv) => [
                plane_sads(dsp, &uv, (2, 0), &rec(PlaneIndex::U)),
                plane_sads(dsp, &uv, (2, 1), &rec(PlaneIndex::V)),
            ],
        };
        let [u, v] = chroma;
        Self {
            size: (width, height),
            sads: [
                plane_sads(dsp, &input.luma(), (1, 0), &rec(PlaneIndex::Y)),
                u,
                v,
            ],
        }
    }

    /// Whether any cell's SAD exceeds `shown`'s (the same picture size,
    /// measured against the same reconstruction) by more than `slack` per
    /// sample of the cell; true for another size.
    #[must_use]
    pub fn exceeds(&self, shown: &Self, slack: Slack) -> bool {
        if self.size != shown.size {
            return true;
        }
        self.sads
            .iter()
            .zip(&shown.sads)
            .zip(self.planes(slack))
            .any(|((ours, theirs), (size, per_sample))| {
                plane_exceeds(ours, theirs, size, per_sample)
            })
    }

    /// Whether every cell's SAD is at most `slack` per sample of the cell.
    #[must_use]
    pub fn within(&self, slack: Slack) -> bool {
        let nothing = Self {
            size: self.size,
            sads: self.sads.each_ref().map(|plane| vec![0; plane.len()]),
        };
        !self.exceeds(&nothing, slack)
    }

    /// Each plane's size and slack per sample.
    fn planes(&self, slack: Slack) -> [((usize, usize), f64); 3] {
        let (width, height) = self.size;
        let chroma = ((width.div_ceil(2), height.div_ceil(2)), slack.chroma);
        [((width, height), slack.luma), chroma, chroma]
    }
}

/// Whether a cell of a `size` plane has a SAD in `ours` beyond `theirs` by
/// more than `per_sample` per sample of the cell.
fn plane_exceeds(
    ours: &[u16],
    theirs: &[u16],
    (width, height): (usize, usize),
    per_sample: f64,
) -> bool {
    let cols = width.div_ceil(CELL);
    let span = |at: usize, size: usize| (size - at * CELL).min(CELL);
    ours.iter().zip(theirs).enumerate().any(|(cell, (&a, &b))| {
        let samples = span(cell % cols, width) * span(cell / cols, height);
        // At most 64 samples: exact in f64.
        #[allow(clippy::cast_precision_loss)]
        let bound = f64::from(b) + per_sample * samples as f64;
        f64::from(a) > bound
    })
}

/// The cell SADs of a plane stored in `source` every `stride`-th sample
/// from `offset` (1 and 0 for a plane of its own; 2 and 0 or 1 for NV12's
/// U or V) against the same plane of a reconstruction, over the source
/// plane's visible size: the whole cells of a plane of its own by the
/// dispatched 8x8 SAD kernel, a band at a time, the rest sample by sample.
fn plane_sads(
    dsp: &Dsp,
    source: &PlaneView<'_>,
    (stride, offset): (usize, usize),
    recon: &PlaneView<'_>,
) -> Vec<u16> {
    let (width, height) = (source.width() / stride, source.height());
    let cols = width.div_ceil(CELL);
    let mut sads = vec![0u16; cols * height.div_ceil(CELL)];
    let whole = if stride == 1 { width / CELL } else { 0 };
    for (band, cells) in sads.chunks_mut(cols).enumerate() {
        let (y0, rows) = (band * CELL, (height - band * CELL).min(CELL));
        let kernel = (rows == CELL && whole > 0)
            .then(|| {
                source
                    .sub_view(0, y0, whole * CELL, CELL)
                    .zip(recon.sub_view(0, y0, whole * CELL, CELL))
            })
            .flatten();
        let done = match kernel {
            Some((ours, theirs)) => {
                dsp.sad_8x8_row(&ours, &theirs, &mut cells[..whole]);
                whole * CELL
            }
            None => 0,
        };
        for y in y0..y0 + rows {
            let (ours, theirs) = (source.row(y), recon.row(y));
            for x in done..width {
                cells[x / CELL] += u16::from(ours[x * stride + offset].abs_diff(theirs[x]));
            }
        }
    }
    sads
}

#[cfg(test)]
mod tests {
    use super::{CellSads, Slack};
    use nc_common::{Picture, PlaneIndex, RawFrame};
    use nc_dsp::Dsp;

    const W: usize = 20;
    const H: usize = 12;
    const SLACK: Slack = Slack {
        luma: 0.5,
        chroma: 0.5,
    };

    /// A picture whose `plane` is `fill(x, y)` and every other plane 128.
    fn picture(plane: PlaneIndex, fill: impl Fn(usize, usize) -> u8) -> Picture {
        let mut picture = Picture::new(W, H, 0).unwrap();
        for each in PlaneIndex::ALL {
            let mut view = picture.plane_mut(each).view_mut();
            for y in 0..view.height() {
                for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                    *v = if each == plane { fill(x, y) } else { 128 };
                }
            }
        }
        picture
    }

    fn sads(input: &Picture, recon: &Picture) -> CellSads {
        CellSads::of(&Dsp::new(), RawFrame::from_picture(input), recon)
    }

    #[test]
    fn a_shift_that_keeps_every_average_is_seen() {
        // Stripes one sample wide, and the same stripes inverted: every
        // 2x2 mean is equal, every sample differs.
        let stripes = |phase: usize| {
            picture(PlaneIndex::Y, move |x, _| {
                if (x + phase).is_multiple_of(2) {
                    40
                } else {
                    200
                }
            })
        };
        let (shown, inverted) = (stripes(0), stripes(1));
        let anchor = sads(&shown, &shown);
        assert!(!sads(&shown, &shown).exceeds(&anchor, SLACK));
        assert!(sads(&inverted, &shown).exceeds(&anchor, SLACK));
    }

    #[test]
    fn colour_moving_within_a_cell_is_seen() {
        // Two U columns swapped inside one 8x8 cell: the cell's mean is
        // unchanged.
        let column =
            |at: usize| picture(PlaneIndex::U, move |x, _| if x == at { 220 } else { 100 });
        let (shown, moved) = (column(1), column(5));
        let anchor = sads(&shown, &shown);
        assert!(sads(&moved, &shown).exceeds(&anchor, SLACK));
    }

    #[test]
    fn noise_within_the_slack_is_not_a_change() {
        let shown = picture(PlaneIndex::Y, |x, y| (60 + x * 5 + y * 3) as u8);
        let noisy = picture(PlaneIndex::Y, |x, y| {
            (60 + x * 5 + y * 3 + usize::from((x + y).is_multiple_of(7))) as u8
        });
        let anchor = sads(&shown, &shown);
        assert!(!sads(&noisy, &shown).exceeds(&anchor, SLACK));
        // The edge cells (4 wide, 4 high) count only their own samples.
        assert!(!sads(&noisy, &shown).exceeds(
            &anchor,
            Slack {
                luma: 0.2,
                chroma: 0.5
            }
        ));
    }
}
