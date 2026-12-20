//! AV2's implicit intra tools on the encoder's edges: the intra edge filter
//! (AVM v1.0.0 §7.13.2.17: before a directional prediction its edges, and
//! the corner, are smoothed by a strength from the block size, the angle's
//! distance from the edge and whether the neighbour is smooth-predicted)
//! and intra bi-prediction (§7.13.2.9: DC ramps from each edge to the mean,
//! luma z1 / z3 predictions blend in the prediction of the opposite angle
//! from the other edge by position).
//!
//! The decoder's predictors (`crate::av2_dec::ipred`, ported from dav2d)
//! apply both inside every prediction. An encoder tries many modes of one
//! transform, and a filtered edge depends only on the edge, its run length
//! and the strength, so [`Av2ToolEdges`] filters each (edge, run, strength)
//! once per transform and reuses it for every candidate mode; the
//! predictions themselves are the encoder's directional zones
//! ([`Av2IntraEdges`], SIMD runs), and the filter and blend are this ISA's
//! kernels ([`Av2IntraKernels::edge_filter`], [`Av2IntraKernels::blend`]).
//! The strength rule, filter taps and blend weights are the decoder's own
//! (one definition); the results are bit-exact with it (tests below, and
//! nc-av2 `intra_edges` against the decoder's whole path).
//!
//! # Edge runs
//!
//! Every filter input is a run `[corner, e0, e1, .., e(n-1)]` along one edge
//! away from the corner: the decoder's z1 top run and its reversed z3 left
//! run have this shape with `n = 2 side`, its z2 runs with `n = side`. The
//! taps are symmetric, so the reversed runs filter the same way. Reads past
//! either end repeat the end sample; the corner is never filtered here (the
//! corner filter is separate), and samples past the picture's right or
//! bottom are left as they are.

use super::{AV2_INTRA_MAX_SIDE, Av2IntraEdges, Av2IntraKernels, ORIGIN};
use crate::av2_dec::ipred::{
    DC_IBP_WEIGHTS, IBP_WEIGHTS, filter_strength, ibp_mode_z1, ibp_mode_z3,
};

/// Angle of pure vertical prediction (degrees).
const VERTICAL: u16 = 90;
/// Angle of pure horizontal prediction (degrees).
const HORIZONTAL: u16 = 180;
/// The angle opposite pure vertical, where z3 distances are measured from.
const VERTICAL_DOWN: u16 = 270;
/// Longest run: the corner and twice the largest side.
const RUN_LEN: usize = 1 + 2 * AV2_INTRA_MAX_SIDE;
/// Samples of padding the 5-tap filter reads on each side of a position.
const FILTER_REACH: usize = 2;
/// Transforms of this side never bi-predict.
const NO_IBP_SIDE: usize = 4;
/// Edge filter strengths (0 = unfiltered, 1..=3).
const STRENGTHS: usize = 4;
/// Bits of the corner filter (weights 5, 6, 5 out of 16).
const CORNER_FILTER_BITS: u32 = 4;
/// The corner filter needs a transform of at least this many 4-sample
/// units of width plus height (dav2d `ipred_prepare`).
const CORNER_FILTER_MIN_SIDES: usize = 24;
/// log2 of the bi-prediction weight grid's side.
const IBP_GRID_LOG2: u32 = 4;
/// The bi-prediction weights with rows and columns swapped, for z3.
const IBP_WEIGHTS_TRANSPOSED: [[[u8; 1 << IBP_GRID_LOG2]; 1 << IBP_GRID_LOG2]; IBP_MODES] = {
    let mut out = [[[0; 1 << IBP_GRID_LOG2]; 1 << IBP_GRID_LOG2]; IBP_MODES];
    let mut m = 0;
    while m < IBP_MODES {
        let mut y = 0;
        while y < 1 << IBP_GRID_LOG2 {
            let mut x = 0;
            while x < 1 << IBP_GRID_LOG2 {
                out[m][y][x] = IBP_WEIGHTS[m][x][y];
                x += 1;
            }
            y += 1;
        }
        m += 1;
    }
    out
};
/// Bi-prediction angle classes.
const IBP_MODES: usize = IBP_WEIGHTS.len();
/// DC bi-prediction ramps over this fraction (log2) of the block.
const DC_RAMP_LOG2: u32 = 2;

/// The transform-level inputs of the tools, as the decoder derives them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools, reason = "the decoder's flag bits")]
pub struct Av2ToolParams {
    /// Transform side (4..=64).
    pub side: usize,
    /// Luma: directional runs use the 4-tap filter, chroma the 2-tap.
    pub luma: bool,
    /// The sequence enables the intra edge filter.
    pub edge_filter: bool,
    /// The sequence enables intra bi-prediction (which also turns the
    /// corner filter on for z1 and z3).
    pub sequence_ibp: bool,
    /// The edge above exists (inside the tile).
    pub has_top: bool,
    /// The edge to the left exists.
    pub has_left: bool,
    /// The above edge filters as next to a smooth-predicted block.
    pub smooth_top: bool,
    /// The left edge filters as next to a smooth-predicted block.
    pub smooth_left: bool,
    /// Samples from the transform to the picture's right (dav2d
    /// `max_width`): the edge filter leaves samples past it unfiltered.
    pub max_width: usize,
    /// Samples from the transform to the picture's bottom.
    pub max_height: usize,
}

/// A prediction the tools change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Av2ToolPredictor {
    /// DC from the available edges; `ibp` ramps from them to the mean
    /// (ignored for 4x4 transforms).
    Dc {
        /// The above edge exists.
        above: bool,
        /// The left edge exists.
        left: bool,
        /// Bi-predict.
        ibp: bool,
    },
    /// Directional at `angle` (0 < angle < 270, not 90 or 180); `ibp` blends z1 / z3 with
    /// the opposite angle's prediction (ignored in z2, for chroma and for
    /// 4x4 transforms, as the decoder does).
    Directional {
        /// Prediction angle in degrees, after the angle delta.
        angle: u16,
        /// Bi-predict.
        ibp: bool,
    },
}

/// Which edge run a directional zone filters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Run {
    /// The above edge, `2 side` long (z1, and z3's bi-prediction).
    TopLong = 0,
    /// The above edge, `side` long (z2).
    TopShort = 1,
    /// The left edge, `2 side` long (z3, and z1's bi-prediction).
    LeftLong = 2,
    /// The left edge, `side` long (z2).
    LeftShort = 3,
}

const RUNS: usize = 4;

impl Run {
    fn is_top(self) -> bool {
        matches!(self, Self::TopLong | Self::TopShort)
    }

    fn is_long(self) -> bool {
        matches!(self, Self::TopLong | Self::LeftLong)
    }
}

/// One transform's unfiltered edges and the filtered runs derived from
/// them, reused across candidate modes; with scratch for the predictions.
#[derive(Debug, Clone)]
pub struct Av2ToolEdges {
    raw: Av2IntraEdges,
    params: Option<Av2ToolParams>,
    /// Filtered runs by [`Run`] and strength, valid where `ready` says.
    runs: [[[u8; RUN_LEN]; STRENGTHS]; RUNS],
    ready: [[bool; STRENGTHS]; RUNS],
    work: Av2IntraEdges,
    /// The run and strength each work edge (above, left) holds.
    loaded: [Option<(Run, usize)>; 2],
    opposite: [u8; AV2_INTRA_MAX_SIDE * AV2_INTRA_MAX_SIDE],
}

impl Default for Av2ToolEdges {
    fn default() -> Self {
        Self::new()
    }
}

impl Av2ToolEdges {
    /// Empty: [`Self::start`] must come before a prediction.
    #[must_use]
    pub fn new() -> Self {
        Self {
            raw: Av2IntraEdges::new(),
            params: None,
            runs: [[[0; RUN_LEN]; STRENGTHS]; RUNS],
            ready: [[false; STRENGTHS]; RUNS],
            work: Av2IntraEdges::new(),
            loaded: [None; 2],
            opposite: [0; AV2_INTRA_MAX_SIDE * AV2_INTRA_MAX_SIDE],
        }
    }

    /// Start a transform whose `edges` hold every neighbour the tools read
    /// (both edges with their `side` extensions, and the corner). The runs
    /// filtered so far are kept when the edges and `params` are those of
    /// the last start, the common case of one transform's candidate modes.
    ///
    /// # Panics
    ///
    /// If `params.side` is not a power of two in 4..=64.
    pub fn start(&mut self, edges: &Av2IntraEdges, params: Av2ToolParams) {
        let side = params.side;
        assert!(side.is_power_of_two() && (4..=AV2_INTRA_MAX_SIDE).contains(&side));
        let used = ORIGIN - 1..ORIGIN + 2 * side;
        if self.params == Some(params)
            && self.raw.above[used.clone()] == edges.above[used.clone()]
            && self.raw.left[used.clone()] == edges.left[used.clone()]
        {
            return;
        }
        self.raw.above[used.clone()].copy_from_slice(&edges.above[used.clone()]);
        self.raw.left[used.clone()].copy_from_slice(&edges.left[used]);
        self.params = Some(params);
        self.ready = [[false; STRENGTHS]; RUNS];
        self.loaded = [None; 2];
    }

    /// Predict the `side`×`side` raster `dst` with `predictor`, with the
    /// kernels of `kernels`.
    ///
    /// # Panics
    ///
    /// Before [`Self::start`], if `dst` is not `side * side` samples, or a
    /// directional angle is outside (0, 270) or is 90 or 180.
    pub(crate) fn predict_with(
        &mut self,
        kernels: &impl Av2IntraKernels,
        predictor: Av2ToolPredictor,
        dst: &mut [u8],
    ) {
        let params = self.params.expect("Av2ToolEdges::start before predicting");
        let side = params.side;
        assert_eq!(dst.len(), side * side);
        // 4x4 transforms never bi-predict (AVM `av2_is_ibp_enabled`).
        let sized = side > NO_IBP_SIDE;
        match predictor {
            Av2ToolPredictor::Dc { above, left, ibp } => {
                self.dc(kernels, (above, left), ibp && sized, dst);
            }
            Av2ToolPredictor::Directional { angle, ibp } => {
                // Pure vertical and horizontal are plain copies, which
                // neither tool changes: they never come here.
                assert!(angle > 0 && angle < VERTICAL_DOWN && angle % VERTICAL != 0);
                let ibp = ibp && sized && params.luma;
                if angle < VERTICAL {
                    self.zone(kernels, Run::TopLong, angle, dst);
                    if ibp {
                        self.bi_predict(kernels, Run::LeftLong, HORIZONTAL + angle);
                        self.blend(kernels, ibp_mode_z1(i32::from(angle)), false, dst);
                    }
                } else if angle < HORIZONTAL {
                    self.zone2(kernels, angle, dst);
                } else {
                    self.zone(kernels, Run::LeftLong, angle, dst);
                    if ibp {
                        self.bi_predict(kernels, Run::TopLong, angle - HORIZONTAL);
                        self.blend(kernels, ibp_mode_z3(i32::from(angle)), true, dst);
                    }
                }
            }
        }
    }

    fn params(&self) -> Av2ToolParams {
        self.params.expect("started")
    }

    /// The edge filter strength of `run` for `angle` (dav2d
    /// `get_filter_strength` through the zone's distance from the edge).
    fn strength(&self, run: Run, angle: u16) -> usize {
        let p = self.params();
        let (exists, smooth) = if run.is_top() {
            (p.has_top, p.smooth_top)
        } else {
            (p.has_left, p.smooth_left)
        };
        if !p.edge_filter || !exists {
            return 0;
        }
        let distance = match angle {
            a if a < VERTICAL => VERTICAL - a,
            a if a < HORIZONTAL => {
                if run.is_top() {
                    a - VERTICAL
                } else {
                    HORIZONTAL - a
                }
            }
            a => a - HORIZONTAL,
        };
        filter_strength(2 * p.side, i32::from(distance), smooth)
    }

    /// The corner of `run`'s zones: corner-filtered for z2, and for z1 and
    /// z3 when the sequence enables bi-prediction (dav2d `ipred_prepare`).
    fn corner(&self, run: Run) -> u8 {
        let p = self.params();
        let corner = self.raw.above[ORIGIN - 1];
        let filtered = p.edge_filter
            && p.has_top
            && p.has_left
            && 2 * p.side >= CORNER_FILTER_MIN_SIDES
            && (p.sequence_ibp || !run.is_long());
        if !filtered {
            return corner;
        }
        let (top, left) = (self.raw.above[ORIGIN], self.raw.left[ORIGIN]);
        let sum = 6 * u32::from(corner) + 5 * (u32::from(top) + u32::from(left));
        ((sum + (1 << (CORNER_FILTER_BITS - 1))) >> CORNER_FILTER_BITS) as u8
    }

    /// Make `[corner, e0, ..]` of `run` filtered at `strength` ready (on
    /// first use for this transform).
    fn ready_run(&mut self, kernels: &impl Av2IntraKernels, run: Run, strength: usize) {
        let p = self.params();
        let n = if run.is_long() { 2 * p.side } else { p.side };
        let len = 1 + n;
        if !self.ready[run as usize][strength] {
            let source = if run.is_top() {
                &self.raw.above
            } else {
                &self.raw.left
            };
            // The window repeats each end sample FILTER_REACH times.
            let mut window = [0; RUN_LEN + 2 * FILTER_REACH];
            let corner = self.corner(run);
            window[..=FILTER_REACH].fill(corner);
            window[FILTER_REACH + 1..FILTER_REACH + len]
                .copy_from_slice(&source[ORIGIN..ORIGIN + n]);
            let last = window[FILTER_REACH + len - 1];
            window[FILTER_REACH + len..len + 2 * FILTER_REACH].fill(last);
            let out = &mut self.runs[run as usize][strength][..len];
            out.copy_from_slice(&window[FILTER_REACH..FILTER_REACH + len]);
            if strength > 0 {
                let past = if run.is_top() {
                    p.max_width
                } else {
                    p.max_height
                };
                // Positions from `end` on lie past the picture.
                let end = (len + past).saturating_sub(p.side).min(len);
                if end > 1 {
                    kernels.edge_filter(
                        &window[1..end + 2 * FILTER_REACH],
                        strength,
                        &mut out[1..end],
                    );
                }
            }
            self.ready[run as usize][strength] = true;
        }
    }

    /// Copy `run` at its strength for `angle` into the work edges, unless
    /// they hold it already. The whole run buffer goes, a fixed-size copy:
    /// past the run's end the zones read only the padding they write
    /// themselves, and they never write inside a run, so a loaded run stays
    /// valid across predictions.
    fn load(&mut self, kernels: &impl Av2IntraKernels, run: Run, angle: u16) {
        let strength = self.strength(run, angle);
        let slot = usize::from(!run.is_top());
        if self.loaded[slot] == Some((run, strength)) {
            return;
        }
        self.ready_run(kernels, run, strength);
        self.loaded[slot] = Some((run, strength));
        let edge = if run.is_top() {
            &mut self.work.above
        } else {
            &mut self.work.left
        };
        edge[ORIGIN - 1..ORIGIN - 1 + RUN_LEN].copy_from_slice(&self.runs[run as usize][strength]);
    }

    /// z1 or z3 (`run` the edge it reads) into `dst`.
    fn zone(&mut self, kernels: &impl Av2IntraKernels, run: Run, angle: u16, dst: &mut [u8]) {
        let p = self.params();
        self.load(kernels, run, angle);
        self.work.directional(kernels, angle, p.luma, p.side, dst);
    }

    /// z2: both short runs, sharing the corner.
    fn zone2(&mut self, kernels: &impl Av2IntraKernels, angle: u16, dst: &mut [u8]) {
        let p = self.params();
        self.load(kernels, Run::TopShort, angle);
        self.load(kernels, Run::LeftShort, angle);
        self.work.directional(kernels, angle, p.luma, p.side, dst);
    }

    /// The opposite angle's prediction for bi-prediction, from `run`, into
    /// the scratch block.
    fn bi_predict(&mut self, kernels: &impl Av2IntraKernels, run: Run, angle: u16) {
        let p = self.params();
        self.load(kernels, run, angle);
        let opposite = &mut self.opposite[..p.side * p.side];
        self.work
            .directional(kernels, angle, p.luma, p.side, opposite);
    }

    /// Blend `dst` with the opposite prediction by the position weights of
    /// class `mode` (dav2d `ibp_blend`); `transposed` for z3.
    fn blend(&self, kernels: &impl Av2IntraKernels, mode: usize, transposed: bool, dst: &mut [u8]) {
        let side = self.params().side;
        let weights = if transposed {
            &IBP_WEIGHTS_TRANSPOSED[mode]
        } else {
            &IBP_WEIGHTS[mode]
        };
        // Blocks past the 16x16 grid step through it: 32 by two, 64 by four
        // (dav2d shifts by `side >> 5`, which is 0, 1 or 2 for these sides).
        let step = side >> (IBP_GRID_LOG2 + 1);
        let mut stepped = [0; AV2_INTRA_MAX_SIDE];
        let rows = dst
            .chunks_exact_mut(side)
            .zip(self.opposite.chunks_exact(side));
        for (y, (row, other)) in rows.enumerate() {
            let grid_row = &weights[y >> step];
            let row_weights = if step == 0 {
                &grid_row[..side]
            } else {
                if y & ((1 << step) - 1) == 0 {
                    for (x, weight) in stepped[..side].iter_mut().enumerate() {
                        *weight = grid_row[x >> step];
                    }
                }
                &stepped[..side]
            };
            kernels.blend(row, other, row_weights);
        }
    }

    /// DC, with bi-prediction's ramps when `ibp` (dav2d `ipred_dc*_c`): the
    /// quarter of the block nearest each available edge ramps from the edge
    /// sample to the mean, the top's ramp owning the corner quarter.
    fn dc(
        &mut self,
        kernels: &impl Av2IntraKernels,
        (above, left): (bool, bool),
        ibp: bool,
        dst: &mut [u8],
    ) {
        let side = self.params().side;
        let value = self.raw.dc(side, above, left);
        dst.fill(value);
        if !ibp || !(above || left) {
            return;
        }
        let part = side >> DC_RAMP_LOG2;
        let ramp = &DC_IBP_WEIGHTS[part..2 * part];
        let mut first_left_row = 0;
        if above {
            let top = &self.raw.above[ORIGIN..ORIGIN + side];
            for (row, &weight) in dst.chunks_exact_mut(side).zip(ramp) {
                kernels.blend(row, top, &[weight; AV2_INTRA_MAX_SIDE][..side]);
            }
            first_left_row = part;
        }
        if left {
            let column = &self.raw.left[ORIGIN..ORIGIN + side];
            for (row, &sample) in dst.chunks_exact_mut(side).zip(column).skip(first_left_row) {
                kernels.blend(
                    &mut row[..part],
                    &[sample; AV2_INTRA_MAX_SIDE][..part],
                    ramp,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::av2_dec::ipred::{
        self, ANGLE_HAS_LEFT_FLAG, ANGLE_HAS_TOP_FLAG, ANGLE_IBP_FLAG, ANGLE_IS_LUMA,
        ANGLE_SEQHDR_IBP_FLAG, ANGLE_SMOOTH_LEFT_EDGE_FLAG, ANGLE_SMOOTH_TOP_EDGE_FLAG,
        ANGLE_USE_EDGE_FILTER_FLAG, ImplMode,
    };
    use crate::intra::shared::av2::ScalarKernels;
    use nc_common::BitDepth;

    /// A small deterministic generator (xorshift).
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, bound: usize) -> usize {
            (self.next() % bound as u64) as usize
        }

        fn flag(&mut self) -> bool {
            self.next() & 1 == 1
        }
    }

    /// The decoder's prediction of `predictor` from the same edges, the
    /// corner as the tools' path filters it (nc-av2 checks that rule against
    /// the decoder's edge preparation).
    fn decoder(tools: &Av2ToolEdges, predictor: Av2ToolPredictor) -> Vec<u8> {
        let p = tools.params();
        let side = p.side;
        let mut edge = [0; ipred::EDGE_LEN];
        let topleft = ipred::EDGE_TOPLEFT;
        for i in 0..2 * side {
            edge[topleft + 1 + i] = tools.raw.above[ORIGIN + i];
            edge[topleft - 1 - i] = tools.raw.left[ORIGIN + i];
        }
        let flag = |on: bool, value: i32| if on { value } else { 0 };
        let mut flags = flag(p.luma, ANGLE_IS_LUMA)
            | flag(p.edge_filter, ANGLE_USE_EDGE_FILTER_FLAG)
            | flag(p.sequence_ibp, ANGLE_SEQHDR_IBP_FLAG)
            | flag(p.has_top, ANGLE_HAS_TOP_FLAG)
            | flag(p.has_left, ANGLE_HAS_LEFT_FLAG)
            | flag(p.smooth_top, ANGLE_SMOOTH_TOP_EDGE_FLAG)
            | flag(p.smooth_left, ANGLE_SMOOTH_LEFT_EDGE_FLAG);
        let mode = match predictor {
            Av2ToolPredictor::Dc { above, left, ibp } => {
                edge[topleft] = tools.raw.above[ORIGIN - 1];
                flags |= flag(ibp && side > 4, ANGLE_IBP_FLAG);
                match (above, left) {
                    (true, true) => ImplMode::Dc,
                    (true, false) => ImplMode::TopDc,
                    (false, true) => ImplMode::LeftDc,
                    (false, false) => ImplMode::Dc128,
                }
            }
            Av2ToolPredictor::Directional { angle, ibp } => {
                flags |= i32::from(angle) | flag(ibp && side > 4, ANGLE_IBP_FLAG);
                let (mode, run) = if angle < VERTICAL {
                    (ImplMode::Z1, Run::TopLong)
                } else if angle < HORIZONTAL {
                    (ImplMode::Z2, Run::TopShort)
                } else {
                    (ImplMode::Z3, Run::LeftLong)
                };
                edge[topleft] = tools.corner(run);
                mode
            }
        };
        let mut out = vec![0; side * side];
        ipred::predict(
            mode,
            &mut out,
            0,
            side,
            &edge,
            topleft,
            side,
            side,
            flags,
            p.max_width as i32,
            p.max_height as i32,
            BitDepth::EIGHT,
        );
        out
    }

    #[test]
    fn tool_predictions_match_the_decoder() {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        for _ in 0..40 {
            let mut edges = Av2IntraEdges::new();
            let extreme = rng.flag();
            let sample = |rng: &mut Rng| {
                let value = rng.next() as u8;
                if extreme {
                    if value & 1 == 0 { 0 } else { u8::MAX }
                } else {
                    value
                }
            };
            for i in 0..2 * AV2_INTRA_MAX_SIDE {
                edges.above_mut()[i] = sample(&mut rng);
                edges.left_mut()[i] = sample(&mut rng);
            }
            edges.set_corner(sample(&mut rng));
            for side in [4, 8, 16, 32, 64] {
                let params = Av2ToolParams {
                    side,
                    luma: rng.flag(),
                    edge_filter: rng.flag() || rng.flag(),
                    sequence_ibp: rng.flag(),
                    has_top: rng.flag() || rng.flag(),
                    has_left: rng.flag() || rng.flag(),
                    smooth_top: rng.flag(),
                    smooth_left: rng.flag(),
                    max_width: 1 + rng.below(3 * side),
                    max_height: 1 + rng.below(3 * side),
                };
                let mut tools = Av2ToolEdges::new();
                tools.start(&edges, params);
                let dcs = [(true, true), (true, false), (false, true), (false, false)];
                let predictors = [false, true].into_iter().flat_map(|ibp| {
                    let dc = dcs.map(|(above, left)| Av2ToolPredictor::Dc { above, left, ibp });
                    // Every coded angle: the nominal directions with their deltas.
                    let angles = [45, 67, 90, 113, 135, 157, 180, 203]
                        .into_iter()
                        .flat_map(|nominal: i16| (-3..=3).map(move |delta| nominal + 3 * delta))
                        .map(|angle| angle as u16)
                        .filter(|a| a % 90 != 0);
                    dc.into_iter().chain(
                        angles.map(move |angle| Av2ToolPredictor::Directional { angle, ibp }),
                    )
                });
                for predictor in predictors {
                    let mut actual = vec![0; side * side];
                    tools.predict_with(&ScalarKernels, predictor, &mut actual);
                    let ibp_ignored =
                        matches!(predictor, Av2ToolPredictor::Directional { ibp: true, .. })
                            && !params.luma;
                    if ibp_ignored {
                        // The decoder's flags for chroma never ask for it.
                        continue;
                    }
                    assert_eq!(
                        actual,
                        decoder(&tools, predictor),
                        "{params:?} {predictor:?}"
                    );
                }
            }
        }
    }
}
