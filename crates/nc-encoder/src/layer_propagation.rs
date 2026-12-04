//! Layer propagation: per-block modulation of the temporal-layer quantizer
//! ladder on base (T0) frames, from how much of each base block the coded
//! frames of the last period carried (`layers.propagation`).
//!
//! A layered structure (L1T2, L1T3) codes T0 finer than the upper layers
//! (`qp_cadence::LayerLadder`) because later frames predict from it. The
//! ladder assumes every T0 block is reused alike. MB-tree (x264) and TPL
//! (libaom, SVT-AV1) estimate the reuse per block from a lookahead's
//! analysis costs. With no lookahead this term measures it instead, one
//! period late, from what the encoder coded:
//!
//! - **Carried share.** A block of a later frame of the period *carries* its
//!   reference when it was coded inter from the primary reference, with a
//!   residual or not (a skip, the static skip, a skip run, any inter leaf):
//!   its prediction is its reference, moved by its vector, which is what
//!   MB-tree propagates along. Counting only blocks without a residual
//!   (skips) made moving content look unreferenced: against the cells later
//!   frames actually predicted from (`realised_use_h4`), its forecast reached
//!   r 0.10 (AV1 slower) and 0.23 (HEVC slow), this one 0.45 and 0.45; on
//!   drone, crowd and pan clips 0.06-0.24 against 0.09-0.53 (2026-12-03,
//!   102-clip subset), and on the whole pool the skip-only carry lost at
//!   strength 1 (AV1 slower dJ +4.75 %, HEVC slow +2.00 % against main).
//!   Each frame's cells point, along
//!   their block's vector rounded to the 8x8 grid, at the cell of the
//!   period's base frame they carry (chained through the frames between, as
//!   [`Self::observe`] keeps one origin map per frame of the period); every
//!   carrying cell counts one for its origin. At the next base frame a base
//!   cell's count over the period's frames is its measured share: 1 is a
//!   cell every later frame copied. This is the label dump's
//!   `realised_use` reuse (`tools/dev/reuse_calibration.py`).
//! - **Forecast.** The measured shares are averaged into a history
//!   (`layers.propagation_memory`, 0.5) and mapped, co-located, to the next
//!   period's share by one fitted line ([`FORECAST_INTERCEPT`],
//!   [`FORECAST_SLOPE`]; table and command below). No pixel pass, no
//!   analysis cost and no vector of the analysis: the coded stream's own
//!   decisions over the frames just coded.
//!
//! **Calibration** (2026-12-03, `reuse_calibration.py calibrate DIR --forecast
//! encoder --target next`; fitted on half the clip families, judged on the
//! other half): see `docs/handoff/static-detect.md` "Layer propagation from
//! the coded frames". The target is the same carried share one period on,
//! so a history of it correlates with it partly by construction: the
//! whole-pool A/B decides, not the correlation.
//!
//! **Offset** (one-sided): `strength · gate · top · (1 - forecast)`, where
//! `top` is the ladder's top-layer offset: a block nothing reused goes up to
//! `strength` of the way to the top layer's quantizer, a block reused like
//! a still one keeps the T0 quantizer. Rate control budgets the offsets as
//! any block AQ (`RateController::effective_block_offset`), so the bits
//! move inside the T0 frame from unreferenced to referenced blocks; under
//! fixed QP they are saved.
//!
//! **Gate**: each period compares the forecast made for the previous base
//! frame with the share then measured (mapped alike); the moving average of
//! the mean absolute difference (QP units) closes the gate linearly up to
//! `layers.propagation_gate`, so content whose reuse the history does not
//! predict (a shaking camera) keeps the static ladder.
//!
//! **No history** (the first period after a key, a scene cut, which codes
//! a key, or a new geometry): no offsets until a period has been coded and
//! measured. A key is its own period's base, so the first offsets come at
//! the next base frame: on a layered L1T3 stream 4 frames after the key, on
//! a flat cadence stream one cadence cycle after it.
//!
//! **Before a key** (`layers.propagation_prekey`): no offsets in the last
//! `rate.prekey_quiet` seconds before a scheduled periodic key. The offsets
//! coarsen a T0 frame's blocks, so rate control lowers its level, and a key
//! planned from that level came out finer than the frames before it (AV1
//! Faster final check: long-window key pulse +0.40 dB; with the stop +0.00).
//!
//! **Flat streams** (`layers.propagation_flat`): a flat chain has no layers,
//! but its QP cadence (`qp_cadence.rs`) codes every period-th frame finer for
//! the same reason the ladder codes T0 finer. With the flag, the cadence's
//! base frames take the T0 role, the frames of a cadence cycle form the
//! period (each predicts from the one before, so the carry runs along the
//! chain), and the cycle's base-to-leaf span ([`QpCadence::span`]) is the
//! room the offsets move in, as the top-layer offset is on a layered stream.
//! Where the cadence is off (period 1, or no strength under camera motion)
//! the span is 0 and so are the offsets; so it is at a fixed quantizer,
//! where the offsets would only coarsen blocks (`Encoder::propagation_role`).
//!
//! [`QpCadence::span`]: crate::qp_cadence::QpCadence::span
//!
//! Cost: one pass over a coded frame's leaves and cells, one over the cells
//! at a base frame; an origin map per frame of the period that refreshes a
//! reference slot (the base's is implicit; maps are reused across periods).

use crate::coded_blocks::{CarrySource, CodedBlock};
use crate::mv::MV_UNITS_PER_SAMPLE;
use crate::params::LayerParams;

/// log2 of the side of a cell (the 8x8 analysis grid).
const CELL_LOG2: u32 = 3;
/// Vector units per cell side.
const MV_UNITS_PER_CELL: i32 = MV_UNITS_PER_SAMPLE << CELL_LOG2;
/// Weight of the gate's error history per period.
const GATE_MEMORY: f64 = 0.75;
/// The forecast of a cell's carried share over the next period from its
/// history: `FORECAST_INTERCEPT + FORECAST_SLOPE · history`, clamped to
/// `[0, 1]` (fitted by `reuse_calibration.py`, the module doc).
const FORECAST_INTERCEPT: f32 = 0.2244;
/// See [`FORECAST_INTERCEPT`].
const FORECAST_SLOPE: f32 = 0.7055;

/// The period structure a frame belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Period {
    /// A layered mini-GOP (`LayerPosition::layers > 1`).
    Layered,
    /// A flat frame whose QP cadence is on: its cycle stands in for the
    /// period (`layers.propagation_flat`).
    Cadence,
    /// A flat frame without a cadence.
    None,
}

/// What the propagation needs of the frame being planned.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LayerFrame {
    pub index: u64,
    /// The frame's primary reference, `index - distance`.
    pub reference: u64,
    /// The frame's secondary reference (the last high-quality frame), if
    /// it has one.
    pub secondary: Option<u64>,
    pub key: bool,
    /// What period the frame belongs to.
    pub period: Period,
    /// Temporal layer (0 is the base); on a flat stream 0 for the
    /// cadence's base frames, 1 for the others.
    pub layer: u8,
    /// The ladder's top-layer offset (QP units), the coarsest it codes; on
    /// a flat stream the cadence's base-to-leaf span.
    pub top_offset: f64,
    /// The frame lies in the run-up to a scheduled periodic key
    /// (`rate.prekey_quiet`).
    pub before_key: bool,
    /// The 8x8 cell grid of the frame (columns, rows).
    pub grid: (usize, usize),
    /// The frame replaces a reference slot (`FrameReferences::refresh`):
    /// a frame that refreshes none is never predicted from, so its origin
    /// map is not kept.
    pub refreshes: bool,
}

/// A cell of a period frame's origin map: the base cell it carries and the
/// share of it that survived the chain.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Origin {
    cell: u32,
    kept: f32,
}

impl Origin {
    /// A cell that carries no base cell: it counts nothing (`+0` added to
    /// cell 0, which leaves every count as it was).
    const NONE: Self = Self { cell: 0, kept: 0. };
}

/// The origin of every cell of a period's frame.
#[derive(Debug)]
enum OriginMap {
    /// The period's base: every cell is its own origin (implicit, nothing
    /// stored).
    Base,
    /// A later frame's cells.
    Cells(Vec<Origin>),
}

/// A planned frame's primary and secondary reference (frame indices).
type References = (u64, Option<u64>);

/// [`LayerPropagation::forecast_state`]: the forecast, the previous period's
/// measured share, and the number of frames it was measured over.
pub(crate) type ForecastState<'a> = (Option<&'a [f32]>, Option<&'a [f32]>, u32);

/// Per-stream propagation state.
#[derive(Debug)]
pub(crate) struct LayerPropagation {
    strength: f64,
    /// Whether offsets stop in the run-up to a key (`layers.propagation_prekey`).
    prekey: bool,
    /// Whether flat streams run the term over their cadence cycles
    /// (`layers.propagation_flat`).
    flat: bool,
    memory: f32,
    gate_error: f64,
    grid: (usize, usize),
    /// The frame being coded, its reference within the period (`None`: it
    /// starts one) and whether it refreshes a reference slot, as
    /// [`Self::plan`] saw it.
    planned: Option<(u64, Option<References>, bool)>,
    /// The running period's frames coded so far, base first, with the
    /// origin of each of their cells.
    origins: Vec<(u64, OriginMap)>,
    /// Origin maps of earlier periods, kept for reuse (no allocation per
    /// frame).
    spare: Vec<Vec<Origin>>,
    /// Carrying cells per base cell over the running period.
    carried: Vec<f32>,
    /// Frames of the running period after its base, coded so far.
    frames: u32,
    /// Moving average of the measured shares, `None` without history.
    history: Option<Vec<f32>>,
    /// The base frame's forecast share per cell, `None` before one exists.
    forecast: Option<Vec<f32>>,
    /// The last completed period's measured share per cell.
    measured: Option<Vec<f32>>,
    /// Frames [`Self::measured`] was measured over.
    measured_frames: u32,
    /// Moving average of the forecast's offset error (QP units).
    error: f64,
    /// Offset error of the last measured period.
    last_error: Option<f64>,
    /// The current frame's offsets (QP units), empty when it has none.
    offsets: Vec<f64>,
}

impl LayerPropagation {
    /// `None` when `layers.propagation` is 0.
    pub fn new(params: &LayerParams) -> Option<Self> {
        (params.propagation > 0.).then(|| Self {
            strength: f64::from(params.propagation),
            prekey: params.propagation_prekey >= 0.5,
            flat: params.propagation_flat >= 0.5,
            memory: params.propagation_memory,
            gate_error: f64::from(params.propagation_gate),
            grid: (0, 0),
            planned: None,
            origins: Vec::new(),
            spare: Vec::new(),
            carried: Vec::new(),
            frames: 0,
            history: None,
            forecast: None,
            measured: None,
            measured_frames: 0,
            error: 0.,
            last_error: None,
            offsets: Vec::new(),
        })
    }

    /// Whether a frame of `period` belongs to a period.
    fn periodic(&self, period: Period) -> bool {
        match period {
            Period::Layered => true,
            Period::Cadence => self.flat,
            Period::None => false,
        }
    }

    /// The base frame's forecast share per cell (set on a base frame with
    /// history; the next base frame replaces it), the last period's
    /// measured share and its frame count, for the label dump.
    pub fn forecast_state(&self) -> ForecastState<'_> {
        (
            self.forecast.as_deref(),
            self.measured.as_deref(),
            self.measured_frames,
        )
    }

    /// The current frame's offsets, if it has any.
    pub fn offsets(&self) -> Option<&[f64]> {
        (!self.offsets.is_empty()).then_some(self.offsets.as_slice())
    }

    /// Plan the offsets of the frame about to be coded; a base frame closes
    /// the running period, measures it and starts the next.
    pub fn plan(&mut self, frame: &LayerFrame) {
        // A frame planned again before its coding is kept (a re-coding,
        // `debug.stop_identity`) keeps its first plan: the period it opened
        // and the offsets it measured must not be planned a second time.
        if self.planned.is_some_and(|(index, ..)| index == frame.index) {
            return;
        }
        self.offsets.clear();
        let cells = frame.grid.0 * frame.grid.1;
        if frame.key || !self.periodic(frame.period) || frame.grid != self.grid {
            // A key, a flat frame or a new geometry: this frame starts a
            // period with no history.
            self.grid = frame.grid;
            self.history = None;
            self.forecast = None;
            self.measured = None;
            self.start_period(frame.index, cells);
            return;
        }
        if frame.layer != 0 {
            let references = Some((frame.reference, frame.secondary));
            self.planned = Some((frame.index, references, frame.refreshes));
            return;
        }
        if self.frames > 0 && self.carried.len() == cells {
            self.measure(frame.top_offset);
            self.forecast_offsets(frame);
        }
        self.start_period(frame.index, cells);
    }

    /// Start a period at base frame `index`.
    fn start_period(&mut self, index: u64, cells: usize) {
        self.planned = Some((index, None, true));
        let spare = &mut self.spare;
        spare.extend(self.origins.drain(..).filter_map(|(_, map)| match map {
            OriginMap::Cells(cells) => Some(cells),
            OriginMap::Base => None,
        }));
        self.carried.clear();
        self.carried.resize(cells, 0.);
        self.frames = 0;
    }

    /// Close the running period: its measured share per cell, the gate's
    /// error against the forecast made for it, and the history.
    fn measure(&mut self, top_offset: f64) {
        let frames = self.frames as f32;
        // Several later cells may carry one base cell: past 1 it is fully carried.
        let measured: Vec<f32> = self.carried.iter().map(|&c| (c / frames).min(1.)).collect();
        if let Some(forecast) = &self.forecast {
            let error = forecast
                .iter()
                .zip(&measured)
                .map(|(&f, &m)| f64::from((f - forecast_share(m)).abs()))
                .sum::<f64>()
                / measured.len().max(1) as f64
                * top_offset.max(0.);
            self.error = match self.last_error {
                Some(_) => GATE_MEMORY * self.error + (1. - GATE_MEMORY) * error,
                None => error,
            };
            self.last_error = Some(error);
        }
        let memory = self.memory;
        match self.history.as_mut() {
            Some(history) => {
                for (h, &m) in history.iter_mut().zip(&measured) {
                    *h = memory * *h + (1. - memory) * m;
                }
            }
            None => self.history = Some(measured.clone()),
        }
        self.measured = Some(measured);
        self.measured_frames = self.frames;
    }

    /// The base frame's forecast from the history, and its offsets.
    fn forecast_offsets(&mut self, frame: &LayerFrame) {
        let Some(history) = &self.history else {
            return;
        };
        let forecast: Vec<f32> = history.iter().map(|&h| forecast_share(h)).collect();
        // A finer key would be planned from the level the offsets lowered
        // (the frame's blocks went coarser, so its level finer).
        let quiet = self.prekey && frame.before_key;
        let scale = if quiet {
            0.
        } else {
            self.strength * self.gate() * frame.top_offset.max(0.)
        };
        if scale > 0. {
            self.offsets
                .extend(forecast.iter().map(|&f| scale * f64::from(1. - f)));
        }
        self.forecast = Some(forecast);
    }

    /// The gate (0..1) from the forecast's recent error.
    fn gate(&self) -> f64 {
        if self.gate_error <= 0. {
            return 1.;
        }
        (1. - self.error / self.gate_error).clamp(0., 1.)
    }

    /// Fold in the coded frame `index`, whose kept coding coded `blocks`.
    pub fn observe(&mut self, index: u64, blocks: &[CodedBlock]) {
        let Some((planned, reference, refreshes)) = self.planned.take() else {
            return;
        };
        let (cols, rows) = self.grid;
        if planned != index || cols == 0 {
            return;
        }
        let Some((reference, secondary)) = reference else {
            self.origins.push((index, OriginMap::Base));
            return;
        };
        self.frames += 1;
        // A reference outside the period carries nothing of its base.
        let origins = &self.origins;
        let find = |frame: Option<u64>| {
            frame
                .and_then(|f| origins.iter().find(|(i, _)| *i == f))
                .map(|(_, map)| match map {
                    OriginMap::Base => Reference::Base,
                    OriginMap::Cells(cells) => Reference::Cells(cells),
                })
        };
        let (primary, secondary) = (find(Some(reference)), find(secondary));
        // A frame no later frame predicts from needs no map: its carries
        // are counted, not chained.
        let mut map = refreshes.then(|| {
            let mut map = self.spare.pop().unwrap_or_default();
            map.clear();
            map.resize(cols * rows, Origin::NONE);
            map
        });
        let mut pass = FramePass {
            carried: &mut self.carried,
            grid: (cols, rows),
            secondary,
        };
        // One block loop per reference kind and per chained or not, so the
        // common block (from the primary alone) costs no test per block
        // or cell beyond its own.
        match (primary, map.as_deref_mut()) {
            (Some(Reference::Base), Some(map)) => {
                pass.run(blocks, primary, Some(&base_origin), &mut |i, o| {
                    map[i] = o;
                });
            }
            (Some(Reference::Base), None) => {
                pass.run(blocks, primary, Some(&base_origin), &mut |_, _| {});
            }
            (Some(Reference::Cells(cells)), Some(map)) => {
                pass.run(blocks, primary, Some(&|i: usize| cells[i]), &mut |i, o| {
                    map[i] = o;
                });
            }
            (Some(Reference::Cells(cells)), None) => {
                pass.run(blocks, primary, Some(&|i: usize| cells[i]), &mut |_, _| {});
            }
            (None, Some(map)) => {
                pass.run(blocks, None, None::<&fn(usize) -> Origin>, &mut |i, o| {
                    map[i] = o;
                });
            }
            (None, None) => pass.run(blocks, None, None::<&fn(usize) -> Origin>, &mut |_, _| {}),
        }
        if let Some(map) = map {
            self.origins.push((index, OriginMap::Cells(map)));
        }
    }
}

/// The origins of a reference frame of the running period.
#[derive(Debug, Clone, Copy)]
enum Reference<'a> {
    /// The period's base: every cell its own origin, kept whole.
    Base,
    /// A later frame's origin map.
    Cells(&'a [Origin]),
}

/// The base cell `cell` as its own origin, kept whole.
fn base_origin(cell: usize) -> Origin {
    Origin {
        cell: cell as u32,
        kept: 1.,
    }
}

/// One coded frame's carry pass over its blocks
/// ([`LayerPropagation::observe`]).
struct FramePass<'a, 'r> {
    carried: &'a mut [f32],
    grid: (usize, usize),
    secondary: Option<Reference<'r>>,
}

impl FramePass<'_, '_> {
    /// Count every block of the frame, the origins of its primary
    /// reference read through `origin` (`None`: outside the period), and
    /// hand each cell's origin to `chain`.
    #[inline(always)]
    #[allow(
        clippy::inline_always,
        reason = "one copy per reference kind and chain: the block loop must fuse with them"
    )]
    fn run(
        &mut self,
        blocks: &[CodedBlock],
        primary: Option<Reference<'_>>,
        origin: Option<&impl Fn(usize) -> Origin>,
        chain: &mut impl FnMut(usize, Origin),
    ) {
        for block in blocks {
            let Some(carry) = block.carried else {
                continue;
            };
            match (carry.from, origin) {
                (CarrySource::Primary, Some(origin)) => {
                    let walk = Walk::new(block, carry.mv, self.grid);
                    walk.run(self.carried, origin, carry.share, chain);
                }
                (CarrySource::Primary, None) => {}
                (from, _) => self.carry_parts(block, (carry.mv, from, carry.share), primary, chain),
            }
        }
    }

    /// A block predicted from another reference than the primary alone
    /// (rare): each reference carries its part, the chain following the
    /// first.
    #[inline(never)]
    fn carry_parts(
        &mut self,
        block: &CodedBlock,
        (mv, from, share): ((i16, i16), CarrySource, f32),
        primary: Option<Reference<'_>>,
        chain: &mut dyn FnMut(usize, Origin),
    ) {
        let half = share / 2.;
        let (first, second) = match from {
            CarrySource::Primary => ((primary, mv, share), None),
            CarrySource::Secondary => ((self.secondary, mv, share), None),
            CarrySource::Compound(second) => {
                ((primary, mv, half), Some((self.secondary, second, half)))
            }
            CarrySource::Pair(second) => ((primary, mv, half), Some((primary, second, half))),
        };
        for (n, (reference, mv, share)) in std::iter::once(first).chain(second).enumerate() {
            let mut no_chain = |_: usize, _: Origin| {};
            let chain: &mut dyn FnMut(usize, Origin) =
                if n == 0 { &mut *chain } else { &mut no_chain };
            let walk = Walk::new(block, mv, self.grid);
            match reference {
                Some(Reference::Base) => walk.run(self.carried, &base_origin, share, chain),
                Some(Reference::Cells(cells)) => {
                    walk.run(self.carried, &|i: usize| cells[i], share, chain);
                }
                None => {}
            }
        }
    }
}

/// The cells of a block and the reference cells its vector lands on, on
/// a `cols` x `rows` grid.
struct Walk {
    cols: usize,
    rows_max: isize,
    x: std::ops::Range<usize>,
    y: std::ops::Range<usize>,
    /// The vector in cells.
    shift: (isize, isize),
    /// Where every source cell lies inside the grid (most blocks): the
    /// source's index less the cell's, one offset for the whole block.
    inside: Option<isize>,
}

impl Walk {
    #[inline]
    fn new(block: &CodedBlock, mv: (i16, i16), (cols, rows): (usize, usize)) -> Self {
        let (dx, dy) = (cell_shift(mv.0), cell_shift(mv.1));
        let ((x, y), (width, height)) = (block.origin(), block.extent());
        let (x0, y0) = (x >> CELL_LOG2, y >> CELL_LOG2);
        let x1 = (x0 + (width >> CELL_LOG2).max(1)).min(cols);
        let y1 = (y0 + (height >> CELL_LOG2).max(1)).min(rows);
        let within = |from: usize, to: usize, d: isize, size: usize| {
            from as isize + d >= 0 && to as isize + d <= size as isize
        };
        let inside = (within(x0, x1, dx, cols) && within(y0, y1, dy, rows))
            .then_some(dy * cols as isize + dx);
        Self {
            cols,
            rows_max: rows as isize - 1,
            x: x0..x1,
            y: y0..y1,
            shift: (dx, dy),
            inside,
        }
    }

    /// Hand every cell of the block, with the origin `source` gives its
    /// reference cell (clamped to the grid) carried on `share` of, to
    /// `chain`, and add its kept share to its origin's count, row by row,
    /// left to right.
    #[inline(always)]
    #[allow(
        clippy::inline_always,
        reason = "one copy per source and chain closure: the per-cell visit must fuse with them"
    )]
    fn run(
        &self,
        carried: &mut [f32],
        source: &impl Fn(usize) -> Origin,
        share: f32,
        chain: &mut (impl FnMut(usize, Origin) + ?Sized),
    ) {
        let mut visit = |to: usize, from: usize| {
            let origin = source(from);
            let kept = origin.kept * share;
            chain(
                to,
                Origin {
                    cell: origin.cell,
                    kept,
                },
            );
            carried[origin.cell as usize] += kept;
        };
        if let Some(delta) = self.inside {
            for y in self.y.clone() {
                let row = y * self.cols;
                for at in row + self.x.start..row + self.x.end {
                    visit(at, at.wrapping_add_signed(delta));
                }
            }
            return;
        }
        let (dx, dy) = self.shift;
        let last = self.cols as isize - 1;
        for y in self.y.clone() {
            let from = (y as isize + dy).clamp(0, self.rows_max) as usize * self.cols;
            for x in self.x.clone() {
                let sx = (x as isize + dx).clamp(0, last) as usize;
                visit(y * self.cols + x, from + sx);
            }
        }
    }
}

/// The forecast share of a cell from its measured history.
fn forecast_share(history: f32) -> f32 {
    (FORECAST_INTERCEPT + FORECAST_SLOPE * history).clamp(0., 1.)
}

/// A vector component (codec vector units) in whole cells, rounded to the
/// nearest.
fn cell_shift(mv: i16) -> isize {
    let units = i32::from(mv);
    let half = MV_UNITS_PER_CELL / 2;
    (units + half).div_euclid(MV_UNITS_PER_CELL) as isize
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coded_blocks::Carry;

    fn params() -> LayerParams {
        LayerParams {
            propagation: 1.,
            propagation_memory: 0.,
            ..LayerParams::default()
        }
    }

    fn frame(index: u64, layer: u8) -> LayerFrame {
        LayerFrame {
            index,
            reference: index.saturating_sub(1),
            secondary: None,
            key: index == 0,
            period: Period::Layered,
            layer,
            top_offset: 4.,
            before_key: false,
            grid: (2, 1),
            refreshes: true,
        }
    }

    /// Cell 0 (8x8 at x 0) carried along the zero vector, cell 1 coded.
    fn blocks() -> Vec<CodedBlock> {
        vec![
            CodedBlock::new(
                (0, 0),
                (8, 8),
                (true, 1.),
                Some(Carry {
                    mv: (0, 0),
                    from: CarrySource::Primary,
                    share: 1.,
                }),
            ),
            CodedBlock::new((8, 0), (8, 8), (false, 1.), None),
        ]
    }

    #[test]
    fn a_carried_cell_keeps_the_base_quantizer_and_a_coded_one_goes_up() {
        let mut p = LayerPropagation::new(&params()).unwrap();
        for index in 0..4 {
            p.plan(&frame(index, u8::from(index != 0)));
            p.observe(index, &blocks());
        }
        p.plan(&frame(4, 0));
        let offsets = p.offsets().unwrap();
        let top = 4.;
        let expected = |share: f32| top * f64::from(1. - forecast_share(share));
        assert!((offsets[0] - expected(1.)).abs() < 1e-6);
        assert!((offsets[1] - expected(0.)).abs() < 1e-6);
        assert!(offsets[1] > offsets[0]);
        assert_eq!(p.forecast_state().2, 3);
    }

    #[test]
    fn the_carry_follows_the_vector_to_its_base_cell() {
        let mut p = LayerPropagation::new(&params()).unwrap();
        p.plan(&frame(0, 0));
        p.observe(0, &[]);
        p.plan(&frame(1, 1));
        // Cell 0 carries base cell 1 (one cell to the right).
        let shift = (MV_UNITS_PER_CELL as i16, 0);
        p.observe(
            1,
            &[CodedBlock::new(
                (0, 0),
                (8, 8),
                (false, 1.),
                Some(Carry {
                    mv: shift,
                    from: CarrySource::Primary,
                    share: 1.,
                }),
            )],
        );
        p.plan(&frame(2, 0));
        let (_, measured, frames) = p.forecast_state();
        assert_eq!(frames, 1);
        assert_eq!(measured.unwrap(), [0., 1.]);
    }

    #[test]
    fn a_partly_carried_cell_counts_its_share_along_the_chain() {
        let mut p = LayerPropagation::new(&params()).unwrap();
        p.plan(&frame(0, 0));
        p.observe(0, &[]);
        let half = |_| {
            let carry = Carry {
                mv: (0, 0),
                from: CarrySource::Primary,
                share: 0.5,
            };
            vec![CodedBlock::new((0, 0), (16, 8), (false, 1.), Some(carry))]
        };
        for index in 1..3 {
            p.plan(&frame(index, 1));
            p.observe(index, &half(index));
        }
        p.plan(&frame(3, 0));
        let (_, measured, frames) = p.forecast_state();
        assert_eq!(frames, 2);
        // Frame 1 keeps half of each base cell, frame 2 half of that.
        assert_eq!(measured.unwrap(), [0.375, 0.375]);
    }

    #[test]
    fn a_pair_credits_half_to_each_vectors_base_cell() {
        let mut p = LayerPropagation::new(&params()).unwrap();
        p.plan(&frame(0, 0));
        p.observe(0, &[]);
        p.plan(&frame(1, 1));
        // Cell 0's first vector lands on base cell 0, its second on cell 1.
        let second = (MV_UNITS_PER_CELL as i16, 0);
        p.observe(
            1,
            &[CodedBlock::new(
                (0, 0),
                (8, 8),
                (false, 1.),
                Some(Carry {
                    mv: (0, 0),
                    from: CarrySource::Pair(second),
                    share: 1.,
                }),
            )],
        );
        p.plan(&frame(2, 0));
        let (_, measured, frames) = p.forecast_state();
        assert_eq!(frames, 1);
        assert_eq!(measured.unwrap(), [0.5, 0.5]);
    }

    #[test]
    fn a_key_starts_without_history() {
        let mut p = LayerPropagation::new(&params()).unwrap();
        p.plan(&frame(0, 0));
        p.observe(0, &[]);
        assert!(p.offsets().is_none());
        assert!(p.forecast_state().1.is_none());
    }

    #[test]
    fn vectors_round_to_the_nearest_cell() {
        assert_eq!(cell_shift(0), 0);
        assert_eq!(cell_shift((MV_UNITS_PER_CELL / 2 - 1) as i16), 0);
        assert_eq!(cell_shift((MV_UNITS_PER_CELL / 2) as i16), 1);
        assert_eq!(cell_shift(-(MV_UNITS_PER_CELL / 2 + 1) as i16), -1);
    }
}
