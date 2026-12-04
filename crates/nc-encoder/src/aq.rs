//! Block adaptive quantization: a per-block quantizer offset, in QP units,
//! from two terms that add.
//!
//! - **Variance** (`rate.aq_strength`): detailed (high-variance) blocks mask
//!   quantization noise, flat blocks show it, so moving bits from the first
//!   to the second at equal rate improves perceived quality (x264's and
//!   libvpx's variance AQ; the idea, not their code). The term is
//!   `strength * (log2(variance) - mean log2 variance of the frame)`, finer
//!   where flatter than average.
//! - **Reuse** (`persist.reuse`, `reuse.rs`): still blocks whose measured
//!   reconstruction fell below their long-run quality are refined, at the
//!   step their reuse warrants. Its offsets follow from λ and are not
//!   clamped by `rate.aq_max_offset`, which bounds the two heuristic terms.
//! - **Layer propagation** (`layers.propagation`, `layer_propagation.rs`):
//!   on base frames of a layered structure, blocks the last period's frames
//!   reused little go towards the top layer's quantizer. Its offsets are
//!   pooled, rounded to `layers.propagation_grid` and not clamped (they are
//!   bounded by the ladder).
//!
//! The analysis already has every 8x8 block's sum of squared deviations
//! so no pixel pass is added. Cell offsets are pooled per
//! aligned square of the codec's quantizer granularity
//! (`CodecBackend::BLOCK_QP_LOG2`), so every leaf inside one shares its
//! offset and rate control budgets the offsets the codec can code, then
//! clamped to `±rate.aq_max_offset`. Offsets are converted to the codec's
//! native quantizer through its step table, so a QP unit means the same step
//! ratio in every codec. Only backends with block-level QP syntax
//! (`CodecBackend::SUPPORTS_BLOCK_QP`) receive non-zero offsets.

use nc_analysis::preanalysis::{BlockMoments, PreAnalysis};
use nc_analysis::{MotionAnalysis, ResidualSad, SceneSad};

use crate::coded_blocks::CodedBlock;
use crate::input_moments::LUMA_SAD_PER_LEVEL_SAD;
use crate::layer_propagation::{ForecastState, LayerFrame, LayerPropagation};
use crate::params::{LayerParams, ParamOverrides, PersistParams, RateParams};
use crate::partition::Block;
use crate::qp_cadence::{nearest_quantizer, step_ratio};

/// Side of a pre-analysis cell (8x8 luma).
const CELL_LOG2: u8 = 3;
/// Samples per cell, the divisor of `sum_sq_dev` for the variance.
const CELL_SAMPLES: f64 = 64.;
/// Variance floor, so flat blocks do not dominate the log mean.
const MIN_VARIANCE: f64 = 1.;
/// Largest spread of `log2(variance)` over a frame's cells: an 8-bit 8x8
/// block's variance is at most `255² / 4` (half its samples at 0, half at
/// 255), below `2^14`, and [`MIN_VARIANCE`] puts the floor at `2^0`.
const LOG2_VARIANCE_SPAN: f64 = 14.;
/// Distinct offsets kept free for the reuse term (added after the grid)
/// when the codec codes only a few per frame.
const RESERVED_REUSE_OFFSETS: usize = 1;

/// A block's match error per luma sample as the AQ refinements weigh it
/// against the block's standard deviation, which is from the input's
/// full-resolution moments (`input_moments.rs`).
fn scene_mean_abs(sad: SceneSad) -> f64 {
    f64::from(LUMA_SAD_PER_LEVEL_SAD) * sad.level() as f64 / CELL_SAMPLES
}

/// Per-frame block AQ state of one encoder.
/// What one frame refining the first key does
/// ([`BlockAq::apply_first_key_mc_refine`], planned by
/// `RateController::first_key_mc_block_refine` from `rate.first_key_refine_*`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FirstKeyRefine {
    /// QP units finer than the frame's quantizer a fully weighted block is
    /// coded at.
    pub refine_qp: f64,
    /// Motion-compensation goodness at which a block's weight starts (0)
    /// and is full (1).
    pub from: f64,
    pub full: f64,
    /// A block's `|mv|` (px) above which its weight decays, and the decay's
    /// scale (0: none).
    pub mv_shoulder: f64,
    pub mv_scale: f64,
    /// Camera motion (px/frame) above which every weight decays, and the
    /// decay's scale (0: none).
    pub cam_shoulder: f64,
    pub cam_scale: f64,
    /// The camera motion measured since the key.
    pub camera_motion: f64,
    /// `0` single-shot; `1` split, first frame (certain zero-vector blocks
    /// only, recorded); `2` split, second frame (skips the blocks of 1).
    pub pass: u8,
}

#[derive(Debug)]
pub(crate) struct BlockAq {
    /// Variance term strength (`rate.aq_strength`, 0 = off).
    strength: f64,
    /// Largest offset either way, in QP units (`rate.aq_max_offset`).
    max_offset: f64,
    /// log2 of the side of the square sharing one offset
    /// (`CodecBackend::BLOCK_QP_LOG2`).
    unit_log2: u8,
    /// Grid (QP units) the heuristic terms are rounded to when the codec
    /// codes only a few distinct offsets per frame
    /// (`CodecBackend::BLOCK_QP_OFFSETS`), else `None`.
    offset_step: Option<f64>,
    /// The layer propagation term (`layers.propagation`), if on.
    propagation: Option<LayerPropagation>,
    /// Grid (QP units) the propagation term is rounded to, 0 for none.
    propagation_grid: f64,
    cols: usize,
    /// Offset of every cell of the current frame in QP units, pooled per
    /// quantizer square (the heuristic terms clamped).
    offset: Vec<f64>,
    /// A term pooled on its own before it is added to `offset` (scratch;
    /// only used when `offset` already holds another term).
    term: Vec<f64>,
    /// The cells of `offset` that are not zero.
    nonzero: Vec<usize>,
    /// Cells already refined on R1 (masked out on R2 in split mode).
    r1_refined: Vec<bool>,
    /// Whether any cell of the planned frame has a non-zero offset.
    active: bool,
    /// Sum of `bit_weight` over the frame.
    total_weight: f64,
    /// Expected share of the frame's bits of every cell (rate control's
    /// block-offset weight): its residual activity, temporal where the
    /// pre-analysis has a previous frame, spatial otherwise.
    bit_weight: Vec<f32>,
    /// Whether every cell's `bit_weight` is this frame's (the dense plan, or
    /// [`Self::complete_weights`] for a steered frame); a sparse plan holds
    /// only its offset squares' weights.
    whole_weights: bool,
    /// Whether `total_weight` is this frame's.
    total_current: bool,
}

impl BlockAq {
    /// `None` when every term is off. Offsets are planned per aligned
    /// `1 << unit_log2` square (cells of 8x8 at 3 or below), at most
    /// `max_offsets` distinct non-zero ones per frame.
    pub fn new(overrides: &ParamOverrides, unit_log2: u8, max_offsets: usize) -> Option<Self> {
        let params = RateParams::from_overrides(overrides);
        let persist = PersistParams::from_overrides(overrides);
        let reuse = persist.reuse >= 0.5;
        let layers = LayerParams::from_overrides(overrides);
        let propagation = LayerPropagation::new(&layers);
        let any = params.aq_strength > 0. || propagation.is_some();
        (any || reuse).then(|| Self {
            strength: f64::from(params.aq_strength),
            max_offset: f64::from(params.aq_max_offset),
            unit_log2,
            offset_step: heuristic_offset_step(params.aq_max_offset, max_offsets),
            propagation,
            propagation_grid: f64::from(layers.propagation_grid),
            cols: 0,
            offset: Vec::new(),
            term: Vec::new(),
            nonzero: Vec::new(),
            r1_refined: Vec::new(),
            active: false,
            total_weight: 0.,
            bit_weight: Vec::new(),
            whole_weights: false,
            total_current: false,
        })
    }

    /// The layer propagation term's forecast state, if it is on
    /// (`LayerPropagation::forecast_state`; the label dump).
    pub fn propagation_state(&self) -> Option<ForecastState<'_>> {
        self.propagation
            .as_ref()
            .map(LayerPropagation::forecast_state)
    }

    /// Whether the layer propagation term is on.
    pub fn propagates(&self) -> bool {
        self.propagation.is_some()
    }

    /// Fold the frame being planned into the layer propagation term, if on
    /// (before [`Self::plan`]).
    pub fn plan_layer(&mut self, frame: &LayerFrame) {
        if let Some(propagation) = self.propagation.as_mut() {
            propagation.plan(frame);
        }
    }

    /// Fold the coded frame `index`'s kept blocks into the layer
    /// propagation term, if on.
    pub fn observe_layer(&mut self, index: u64, blocks: &[CodedBlock]) {
        if let Some(propagation) = self.propagation.as_mut() {
            propagation.observe(index, blocks);
        }
    }

    /// Measure the frame from its pre-analysis; `reuse` is the reuse
    /// term's offset of every cell (`reuse.rs`), if it is on.
    pub fn plan(&mut self, pre: &PreAnalysis, reuse: Option<&[f64]>) {
        self.cols = pre.cols();
        self.whole_weights = false;
        self.total_current = false;
        let reuse = reuse.filter(|r| r.iter().any(|&offset| offset != 0.));
        let cells = pre.block_count();
        let layer = self
            .propagation
            .as_ref()
            .and_then(LayerPropagation::offsets)
            .filter(|l| l.len() == cells && l.iter().any(|&offset| offset != 0.));
        let heuristic = self.strength > 0. || layer.is_some();
        if !heuristic && reuse.is_none() {
            // Nothing to plan (most frames with only the reuse term on):
            // the frame codes as without block AQ.
            self.active = false;
            return;
        }
        if !heuristic && let Some(reuse) = reuse.filter(|r| r.len() == cells) {
            self.plan_reuse_only(pre, reuse);
            return;
        }
        // The total is summed only where rate control reads it
        // ([`Self::complete_weights`]).
        fill_cell_weights(&mut self.bit_weight, pre);
        self.whole_weights = true;
        // Only the terms present are built: an absent one adds zeros (a
        // frame with only the layer term filled and scanned two zero maps,
        // 2 x 253 KiB at 1080p).
        let variance = self.strength > 0. && !self.variance_rounds_away();
        let reuse = reuse.filter(|r| r.len() == cells);
        if !variance && reuse.is_none() && layer.is_none() {
            // Every offset is provably zero; the weights above stay for the
            // passes that add offsets after this one (base-frame and
            // periodic-key AQ, the first-key refinement).
            self.active = false;
            return;
        }
        self.offset.clear();
        if variance {
            self.offset.extend(pre.block_moments().map(|b| {
                (f64::from(b.sum_sq_dev) / CELL_SAMPLES)
                    .max(MIN_VARIANCE)
                    .log2()
            }));
            let count = self.offset.len().max(1) as f64;
            let mean = self.offset.iter().sum::<f64>() / count;
            for offset in &mut self.offset {
                *offset = self.strength * (*offset - mean);
            }
            if self.unit_log2 > CELL_LOG2 {
                pool_nonzero(&mut self.offset, self.cols, self.unit_log2);
            }
            let max = self.max_offset;
            for offset in &mut self.offset {
                let clamped = offset.clamp(-max, max);
                *offset = self
                    .offset_step
                    .map_or(clamped, |step| (clamped / step).round() * step);
            }
        }
        // Summed in the order variance + reuse + layer, each pooled on its
        // own, as rate control's offsets always were.
        let grid = (self.cols, self.unit_log2);
        if let Some(reuse) = reuse {
            add_term((&mut self.offset, &mut self.term), reuse, grid, 0.);
        }
        if let Some(layer) = layer {
            add_pooled_term(
                (&mut self.offset, &mut self.term),
                layer,
                grid,
                self.propagation_grid,
            );
        }
        self.nonzero.clear();
        self.nonzero
            .extend((0..self.offset.len()).filter(|&cell| self.offset[cell] != 0.));
        self.active = !self.nonzero.is_empty();
    }

    /// Whether the variance term is too weak to move any cell by a coded
    /// step: with only a few distinct offsets per frame its values are
    /// rounded to `offset_step`, and when its largest possible magnitude
    /// (`strength` x [`LOG2_VARIANCE_SPAN`]; pooling only averages them) is
    /// under half a step, every cell rounds to 0, as if it were off. (VP9 Fast's
    /// `rate.aq_strength` is 0.0003: its per-cell `log2` cost ~1 % of the
    /// rung's instructions for offsets that were always 0.)
    fn variance_rounds_away(&self) -> bool {
        self.offset_step
            .is_some_and(|step| self.strength * LOG2_VARIANCE_SPAN < step / 2.)
    }

    /// Plan a frame whose only offsets are the reuse term's `reuse`: a few
    /// refined cells, so only their quantizer squares are pooled and
    /// written (the general path pooled and scanned every cell, ~2% of
    /// Jetson H.264 Faster cycles on the frames that refine anything).
    fn plan_reuse_only(&mut self, pre: &PreAnalysis, reuse: &[f64]) {
        if self.bit_weight.len() != reuse.len() {
            self.bit_weight.clear();
            self.bit_weight.resize(reuse.len(), 0.);
        }
        if self.offset.len() == reuse.len() {
            for &cell in &self.nonzero {
                self.offset[cell] = 0.;
            }
        } else {
            self.offset.clear();
            self.offset.resize(reuse.len(), 0.);
        }
        self.nonzero.clear();
        let (cols, rows) = (self.cols, reuse.len() / self.cols.max(1));
        let side = 1usize << self.unit_log2.saturating_sub(CELL_LOG2);
        for cell in (0..reuse.len()).filter(|&cell| reuse[cell] != 0.) {
            if self.offset[cell] != 0. {
                // Its square is pooled already.
                continue;
            }
            let (row0, col0) = ((cell / cols) / side * side, (cell % cols) / side * side);
            let (row1, col1) = ((row0 + side).min(rows), (col0 + side).min(cols));
            let index = |row: usize, col: usize| row * cols + col;
            let sum: f64 = (row0..row1)
                .flat_map(|row| (col0..col1).map(move |col| (row, col)))
                .map(|(row, col)| reuse[index(row, col)])
                .sum();
            let mean = sum / ((row1 - row0) * (col1 - col0)) as f64;
            if mean == 0. {
                // Offsets that cancel (a held and a refined cell): the square stays at the
                // frame quantizer and carries no offset.
                continue;
            }
            for row in row0..row1 {
                self.offset[index(row, col0)..index(row, col1)].fill(mean);
                self.nonzero.extend(index(row, col0)..index(row, col1));
            }
        }
        // Only the offset squares' weights are read (the leaves coded off
        // the frame quantizer lie inside them: a square is the codec's
        // largest block).
        for &cell in &self.nonzero {
            self.bit_weight[cell] = bit_weight_of(pre, cell);
        }
        self.active = !self.nonzero.is_empty();
    }

    /// The frame's total weight, and with `every_cell` every cell's
    /// [`bit_weight`], this frame's, once: for a frame planned sparsely (the
    /// reuse term alone, then any cadence-base or key term), whose planner
    /// weighed only its offset squares. A no-op where they are current. The
    /// total alone is one pass of the pre-analysis' block grid
    /// (`PreAnalysis::residual_weight_sum`, about 2 instructions a cell);
    /// every cell's weight is wanted only where in-frame steering may offset
    /// leaves outside the squares.
    ///
    /// The total is the same measure as the squares' weights: rate control
    /// reads the offset leaves' share of it (`effective_block_offset`),
    /// which is a share only if the part never exceeds the whole. Rate
    /// control's temporal hint, used for it before, is another measure (the
    /// scene's change, summed over the half-resolution level's blocks): it
    /// read 4-5x under the cells' sum on every inter frame of AV1 medium
    /// `fit_static_otw283` at 500 kbps (frame 8: 69,924 against 282,296;
    /// frame 13: 51,226 against 275,906), so offset leaves holding three
    /// quarters of a frame's weight counted as three times all of it. With
    /// the early skip on, frame 8's +3 QP squares realised +39 QP, its bits
    /// were learnt at 88x its step, the base role's model rose 1,000x and
    /// the level climbed at its step limit with the buffer empty (73 against
    /// 173 kB in 60 frames); with it off the realised offsets were 5-35x
    /// their squares' (docs/handoff/rate-control.md).
    ///
    /// Every cell, not only the total: in-frame steering offsets leaves
    /// outside the planned squares, and their weights must be this frame's
    /// too (a sparse plan left zero or an earlier frame's there).
    pub fn complete_weights(&mut self, pre: &PreAnalysis, every_cell: bool) {
        if every_cell && !self.whole_weights {
            fill_cell_weights(&mut self.bit_weight, pre);
            self.whole_weights = true;
            self.total_current = false;
        }
        if !self.total_current {
            self.total_weight = if self.whole_weights {
                self.bit_weight.iter().map(|&w| f64::from(w)).sum()
            } else {
                pre.residual_weight_sum()
            };
            self.total_current = true;
        }
    }

    /// Zero-centered per-block MC-residual first-key refinement offsets on
    /// the frames refining the first key ([`FirstKeyRefine`]).
    pub fn apply_first_key_mc_refine(
        &mut self,
        pre: &PreAnalysis,
        motion: &MotionAnalysis,
        plan: &FirstKeyRefine,
    ) -> Option<f64> {
        let FirstKeyRefine {
            refine_qp,
            from,
            full,
            mv_shoulder,
            mv_scale,
            cam_shoulder,
            cam_scale,
            camera_motion,
            pass,
        } = *plan;
        let n = pre.block_count();
        // Residual: is the motion field on the block grid (its size only)?
        let (field_cols, field_rows) = motion.residual().field_size()?;
        if n != field_cols * field_rows || n == 0 || refine_qp <= 0. {
            return None;
        }
        // How well the scene predicts itself: against the reconstruction
        // the key's lost detail, which the refinement re-sends, is taken
        // out of the matches, and vectors it alone explains are still.
        // Scene: how well does each block's own motion predict it?
        let fine_cells = motion.scene(pre).blocks()?;
        if pass == 1 {
            self.r1_refined.clear();
            self.r1_refined.resize(n, false);
            if camera_motion > 0.5 {
                return None;
            }
        }
        let cam_decay = if cam_scale > 0. {
            let excess = (camera_motion - cam_shoulder).max(0.);
            (-excess / cam_scale).exp()
        } else {
            1.0
        };
        if cam_decay * refine_qp < 0.1 {
            return None;
        }
        self.cols = pre.cols();
        if !self.active || self.offset.len() != n {
            self.offset.clear();
            self.offset.resize(n, 0.);
            self.nonzero.clear();
        }
        let span = full - from;
        let mut refine = vec![0.0f64; n];
        let mut any = false;
        for (i, moments) in pre.block_moments().enumerate() {
            if pass == 2 && self.r1_refined.get(i).copied().unwrap_or(false) {
                continue;
            }
            let fine = fine_cells.get(i);
            let mv_mag = f64::from(fine.mv.x).hypot(f64::from(fine.mv.y));
            if pass == 1 && mv_mag > 0.5 {
                continue;
            }
            let sigma = (f64::from(moments.sum_sq_dev) / CELL_SAMPLES).sqrt();
            let mc_mae = scene_mean_abs(fine.sad());
            let good = if sigma < 4.0 {
                if mc_mae <= 1.0 { 1.0 } else { 0.0 }
            } else {
                (1.0 - mc_mae / sigma).clamp(0.0, 1.0)
            };
            if pass == 1 && good < full {
                continue;
            }
            let mc_weight = if span > 0. {
                ((good - from) / span).clamp(0.0, 1.0)
            } else if good >= full {
                1.0
            } else {
                0.0
            };
            let mv_decay = if mv_scale > 0. {
                let excess = (mv_mag - mv_shoulder).max(0.);
                (-excess / mv_scale).exp()
            } else {
                1.0
            };
            let weight = mc_weight * mv_decay * cam_decay;
            if weight * refine_qp >= 0.1 {
                refine[i] = -refine_qp * weight;
                any = true;
                if pass == 1 {
                    self.r1_refined[i] = true;
                }
            }
        }
        if !any {
            return None;
        }
        if self.unit_log2 > CELL_LOG2 {
            pool_units(&mut refine, self.cols, self.unit_log2);
        }
        let mean_delta = refine.iter().sum::<f64>() / n as f64;
        for (dst, &delta) in self.offset.iter_mut().zip(&refine) {
            let centered = delta - mean_delta;
            if centered.abs() > 1e-6 {
                *dst += centered;
            }
        }
        // Rate control reads the realised offsets against the whole frame's weight, which a
        // frame planned without the heuristic terms did not compute (one or two frames a
        // stream).
        self.complete_weights(pre, false);
        self.finish_offsets(pre);
        Some(-mean_delta)
    }

    /// `offset` on the codec's offset grid ([`heuristic_offset_step`]), where it has one.
    fn coded_offset(&self, offset: f64) -> f64 {
        self.offset_step
            .map_or(offset, |step| (offset / step).round() * step)
    }

    /// The offsets of the frame are final: list the cells that carry one and give each its
    /// expected bits weight from this frame's statistics `pre` (a frame planned without
    /// the heuristic terms holds no weights, or an earlier frame's). The offsets are on
    /// `pre`'s grid: one pass over the frame's cells beside them.
    fn finish_offsets(&mut self, pre: &PreAnalysis) {
        self.nonzero.clear();
        if self.bit_weight.len() != self.offset.len() {
            self.bit_weight.clear();
            self.bit_weight.resize(self.offset.len(), 0.);
        }
        let cells = cells_to_code(pre)
            .zip(&self.offset)
            .zip(&mut self.bit_weight);
        for (cell, (((moments, zero), &offset), weight)) in cells.enumerate() {
            if offset != 0. {
                self.nonzero.push(cell);
                *weight = bit_weight(moments, zero);
            }
        }
        self.active = !self.nonzero.is_empty();
    }

    /// Zero-centered per-block MC-confidence QP concentration on cadence base
    /// frames: shifts high-MC-confidence, low-MV blocks finer and unpredictable
    /// blocks coarser at ~zero net bit change.
    pub fn apply_base_mc_concentration(
        &mut self,
        pre: &PreAnalysis,
        motion: &MotionAnalysis,
        strength_qp: f64,
        camera_motion: f64,
    ) {
        let n = pre.block_count();
        // Residual: is the motion field on the block grid (its size only)?
        let Some((field_cols, field_rows)) = motion.residual().field_size() else {
            return;
        };
        if n != field_cols * field_rows || n == 0 || strength_qp <= 0. {
            return;
        }
        let cam_decay = (-(camera_motion - 1.0).max(0.) / 2.0).exp();
        let eff_qp = strength_qp * cam_decay;
        if eff_qp < 0.25 {
            return;
        }
        // Confidence in the scene's own predictability (see
        // `apply_first_key_mc_refine`).
        // Scene: how well does each block's own motion predict it?
        let Some(fine_cells) = motion.scene(pre).blocks() else {
            return;
        };
        self.cols = pre.cols();
        if !self.active || self.offset.len() != n {
            self.offset.clear();
            self.offset.resize(n, 0.);
            self.nonzero.clear();
        }
        let mut w = vec![0.0_f64; n];
        let mut sum_w = 0.0_f64;
        let span = 0.35_f64; // 0.50 -> 0.85
        for (i, b) in pre.block_moments().enumerate() {
            let m = fine_cells.get(i);
            let sigma = (f64::from(b.sum_sq_dev) / 64.0).sqrt();
            let mc_mae = scene_mean_abs(m.sad());
            let mv_mag = (f64::from(m.mv.x).powi(2) + f64::from(m.mv.y).powi(2)).sqrt();
            let good = if sigma < 4.0 {
                if mc_mae <= 1.0 { 1.0 } else { 0.0 }
            } else {
                (1.0 - mc_mae / sigma).clamp(0.0, 1.0)
            };
            let mc_w = ((good - 0.50) / span).clamp(0.0, 1.0);
            let mv_decay = (-(mv_mag - 1.0).max(0.) / 3.0).exp();
            let wi = mc_w * mv_decay;
            w[i] = wi;
            sum_w += wi;
        }
        let mean_w = sum_w / n as f64;
        // Skip if frame is uniform (all still or all chaotic).
        let mut deltas = vec![0.0_f64; n];
        let mut any = false;
        for i in 0..n {
            let d = -eff_qp * (w[i] - mean_w);
            if d.abs() >= 0.1 {
                deltas[i] = d;
                any = true;
            }
        }
        if !any {
            return;
        }
        if self.unit_log2 > CELL_LOG2 {
            pool_units(&mut deltas, self.cols, self.unit_log2);
        }
        let mean_d = deltas.iter().sum::<f64>() / n as f64;
        for (i, &delta) in deltas.iter().enumerate() {
            let centered =
                self.coded_offset((delta - mean_d).clamp(-self.max_offset, self.max_offset));
            if centered.abs() > 1e-6 {
                self.offset[i] += centered;
            }
        }
        self.finish_offsets(pre);
    }

    /// Zero-centered per-block temporal-persistence QP concentration on
    /// non-initial (periodic) key frames (`key && index > 0`): uses each 8x8
    /// cell's frame-to-frame temporal similarity (`1 - sad_prev / (64*sigma)`)
    /// and still run length (`still.runs`) to concentrate intra bits onto
    /// persistent background blocks while coarsening fast-changing blocks at
    /// ~zero net bit change.
    pub fn apply_periodic_key_aq(
        &mut self,
        pre: &PreAnalysis,
        still: &nc_analysis::still::StillMap,
        strength_qp: f64,
        last_camera_motion: f64,
    ) {
        let n = pre.block_count();
        let runs = still.runs.cells();
        if n == 0 || n != runs.len() || strength_qp <= 0. {
            return;
        }
        // Require the zero SAD to be present (not frame 0). Asked of the
        // residual, like the similarity below.
        // Residual: does the frame have a reference at all?
        if pre.residual().zero_sad(0).is_none() {
            return;
        }
        let cam_decay = (-(last_camera_motion - 1.0).max(0.) / 2.0).exp();
        let eff_qp = strength_qp * cam_decay;
        if eff_qp < 0.25 {
            return;
        }
        self.cols = pre.cols();
        if !self.active || self.offset.len() != n {
            self.offset.clear();
            self.offset.resize(n, 0.);
            self.nonzero.clear();
        }
        let mut w = vec![0.0_f64; n];
        let mut sum_w = 0.0_f64;
        let span = 0.35_f64; // 0.50 -> 0.85
        // The scene's change was tried in its place and ranked marginally
        // worse on long windows (HEVC medium, key share 1/150: dJ +0.12 %,
        // score +0.13 [-0.10, +0.40]; 1/300: +0.08 %; 2026-12-03), so the
        // similarity stays what the key's reference leaves in place.
        // Residual: how well does the reference predict each block in place?
        let zeros = pre.residual().zero_sads();
        for (i, (b, zero)) in pre.block_moments().zip(zeros).enumerate() {
            let sigma = (f64::from(b.sum_sq_dev) / 64.0).sqrt();
            let zero = zero.map_or(0, ResidualSad::luma);
            let mae = f64::from(zero) / 64.0;
            let good = if sigma < 4.0 {
                if mae <= 1.0 { 1.0 } else { 0.0 }
            } else {
                (1.0 - mae / sigma).clamp(0.0, 1.0)
            };
            let temp_w = ((good - 0.50) / span).clamp(0.0, 1.0);
            let run_w = (f64::from(runs[i]) / 8.0).clamp(0.0, 1.0);
            let wi = temp_w.max(run_w);
            w[i] = wi;
            sum_w += wi;
        }
        let mean_w = sum_w / n as f64;
        // Skip scene cuts (nearly everything changed) or uniform static scenes.
        if !(0.05..=0.95).contains(&mean_w) {
            return;
        }
        let mut deltas = vec![0.0_f64; n];
        let mut any = false;
        for i in 0..n {
            let d = -eff_qp * (w[i] - mean_w);
            if d.abs() >= 0.1 {
                deltas[i] = d;
                any = true;
            }
        }
        if !any {
            return;
        }
        if self.unit_log2 > CELL_LOG2 {
            pool_units(&mut deltas, self.cols, self.unit_log2);
        }
        let mean_d = deltas.iter().sum::<f64>() / n as f64;
        let max_pos = self.max_offset.min(2.0);
        for (i, &delta) in deltas.iter().enumerate() {
            let centered = self.coded_offset((delta - mean_d).clamp(-self.max_offset, max_pos));
            if centered.abs() > 1e-6 {
                self.offset[i] += centered;
            }
        }
        self.finish_offsets(pre);
    }

    /// Whether the planned frame has any non-zero offset.
    pub fn active(&self) -> bool {
        self.active
    }

    /// `(expected bits weight, offset in QP units)` of every cell with an
    /// offset: the frame's planned block offsets, for rate control's
    /// budgeting with [`Self::total_weight`]. Bits concentrate in active
    /// cells, so an area weight would let the many cheap flat cells that AQ
    /// refines dominate the estimate.
    pub fn offset_cells(&self) -> impl Iterator<Item = (f64, f64)> + '_ {
        self.nonzero
            .iter()
            .map(|&cell| (f64::from(self.bit_weight[cell]), self.offset[cell]))
    }

    /// Expected bits weight of the whole frame (every cell's).
    pub fn total_weight(&self) -> f64 {
        self.total_weight
    }

    /// Expected bits weight of `block`: the sum over the cells it covers.
    pub fn block_weight(&self, block: &Block) -> f64 {
        if self.cols == 0 {
            return 0.;
        }
        let rows = self.bit_weight.len() / self.cols;
        let (width, height) = cell_extent(block);
        let (col0, row0) = (block.x >> CELL_LOG2, block.y >> CELL_LOG2);
        (row0..(row0 + height).min(rows))
            .flat_map(|row| (col0..(col0 + width).min(self.cols)).map(move |col| (row, col)))
            .map(|(row, col)| f64::from(self.bit_weight[row * self.cols + col]))
            .sum()
    }

    /// Offset of `block` in QP units: the mean offset of the cells it
    /// covers inside the picture.
    #[inline]
    pub fn offset_qp(&self, block: &Block) -> f64 {
        if self.cols == 0 {
            return 0.;
        }
        let (width, height) = cell_extent(block);
        let (col0, row0) = (block.x >> CELL_LOG2, block.y >> CELL_LOG2);
        // A block inside one quantizer square has the square's pooled
        // offset in every cell: read one (the mean over its cells, below,
        // was a few dozen instructions per leaf on every frame with an
        // offset).
        let side = 1usize << self.unit_log2.saturating_sub(CELL_LOG2);
        if width.max(height) <= side && self.unit_log2 > CELL_LOG2 {
            return self
                .offset
                .get(row0 * self.cols + col0)
                .copied()
                .unwrap_or(0.);
        }
        let rows = self.offset.len() / self.cols;
        let (mut sum, mut count) = (0., 0.);
        for row in row0..(row0 + height).min(rows) {
            for col in col0..(col0 + width).min(self.cols) {
                sum += self.offset[row * self.cols + col];
                count += 1.;
            }
        }
        if count == 0. {
            return 0.;
        }
        sum / count
    }
}

/// Add the term `values` (one per cell of the `cols`-wide grid), pooled per
/// `1 << unit_log2` quantizer square and then rounded to `step` (0: none),
/// to `offset`; the first term present is built in `offset` itself, a
/// later one in `scratch`.
fn add_term(
    (offset, scratch): (&mut Vec<f64>, &mut Vec<f64>),
    values: &[f64],
    (cols, unit_log2): (usize, u8),
    step: f64,
) {
    let first = offset.is_empty();
    let term = if first { &mut *offset } else { &mut *scratch };
    term.clear();
    term.extend_from_slice(values);
    if unit_log2 > CELL_LOG2 {
        pool_nonzero(term, cols, unit_log2);
    }
    if step > 0. {
        for value in term.iter_mut() {
            *value = (*value / step).round() * step;
        }
    }
    if !first {
        for (offset, &value) in offset.iter_mut().zip(scratch.iter()) {
            *offset += value;
        }
    }
}

/// [`add_term`] for a dense term (layer propagation's: nearly every cell
/// set) in two streaming passes per band of quantizer squares: each
/// square's cells of `values` summed into `sums` (scratch) row by row, so
/// in the order [`add_term`] sums them (from -0, as `Iterator::sum`), then
/// its mean, rounded to `step` (0: none), written to its cells of `offset`
/// (the first term) or added to them. No copy of the term and no scratch
/// map. A square of zeros pools to zero as an all-zero band does there
/// (the values are offsets of one sign, so no zero's sign differs).
fn add_pooled_term(
    (offset, sums): (&mut Vec<f64>, &mut Vec<f64>),
    values: &[f64],
    (cols, unit_log2): (usize, u8),
    step: f64,
) {
    let first = offset.is_empty();
    if first {
        offset.resize(values.len(), 0.);
    }
    let rows = values.len() / cols.max(1);
    let shift = unit_log2.saturating_sub(CELL_LOG2);
    let side = 1usize << shift;
    let squares = cols.div_ceil(side);
    for row0 in (0..rows).step_by(side) {
        let row1 = (row0 + side).min(rows);
        sums.clear();
        sums.resize(squares, -0.);
        for row in row0..row1 {
            for (col, &value) in values[row * cols..(row + 1) * cols].iter().enumerate() {
                sums[col >> shift] += value;
            }
        }
        // Each square's mean, rounded, in place of its sum.
        let height = row1 - row0;
        for (square, sum) in sums.iter_mut().enumerate() {
            let width = (cols - square * side).min(side);
            let mean = *sum / (height * width) as f64;
            *sum = if step > 0. {
                (mean / step).round() * step
            } else {
                mean
            };
        }
        for row in row0..row1 {
            let cells = &mut offset[row * cols..(row + 1) * cols];
            for (col, cell) in cells.iter_mut().enumerate() {
                let value = sums[col >> shift];
                if first {
                    *cell = value;
                } else {
                    *cell += value;
                }
            }
        }
    }
}

/// [`pool_units`], skipping a map whose offsets are all zero (it pools to
/// itself).
fn pool_nonzero(values: &mut [f64], cols: usize, unit_log2: u8) {
    if values.iter().any(|&v| v != 0.) {
        pool_units(values, cols, unit_log2);
    }
}

/// Give every cell of the `cols`-wide grid `values` the mean of its aligned
/// `1 << unit_log2` quantizer square (the cells of it inside the picture),
/// so each leaf and each cell of rate control's estimate carries the offset
/// the codec can code there.
fn pool_units(values: &mut [f64], cols: usize, unit_log2: u8) {
    let rows = values.len() / cols;
    let side = 1usize << (unit_log2 - CELL_LOG2);
    for row0 in (0..rows).step_by(side) {
        // A band of all-zero offsets pools to itself: the reuse term's few
        // refined cells leave nearly every band so (pooling them all cost
        // ~17 instructions per cell on every frame it refines anything).
        let band = row0 * cols..(row0 + side).min(rows) * cols;
        if values[band].iter().all(|&v| v == 0.) {
            continue;
        }
        for col0 in (0..cols).step_by(side) {
            let (row1, col1) = ((row0 + side).min(rows), (col0 + side).min(cols));
            let index = |row: usize, col: usize| row * cols + col;
            let sum: f64 = (row0..row1)
                .flat_map(|row| (col0..col1).map(move |col| (row, col)))
                .map(|(row, col)| values[index(row, col)])
                .sum();
            let mean = sum / ((row1 - row0) * (col1 - col0)) as f64;
            for row in row0..row1 {
                values[index(row, col0)..index(row, col1)].fill(mean);
            }
        }
    }
}

/// Every cell's moments and its SAD at the zero vector (`None` without a
/// reference), in raster order: what [`cell_activity`] and [`bit_weight`]
/// read of a cell.
pub(crate) fn cells_to_code(
    pre: &PreAnalysis,
) -> impl ExactSizeIterator<Item = (BlockMoments, Option<ResidualSad>)> + '_ {
    // Residual: what is left to code of each block at the zero vector?
    pre.block_moments().zip(pre.residual().zero_sads())
}

/// Expected share of the frame's bits of a cell: its residual activity,
/// temporal (its zero-vector SAD `zero`) where the pre-analysis has a
/// previous frame, spatial otherwise.
fn bit_weight(moments: BlockMoments, zero: Option<ResidualSad>) -> f32 {
    1. + (zero.map_or(moments.sum_sq_dev, ResidualSad::luma) as f32).sqrt()
}

/// Every cell's [`bit_weight`] from `pre` into `weights`.
fn fill_cell_weights(weights: &mut Vec<f32>, pre: &PreAnalysis) {
    weights.clear();
    // Gathered first, then the square roots on their own: that loop
    // vectorises (in one pass it cost ~20 instructions per cell). f32 is
    // ample for a weight and halves the passes' memory.
    weights.extend(cells_to_code(pre).map(|(moments, zero)| cell_activity(moments, zero)));
    for weight in weights.iter_mut() {
        *weight = bits_weight(*weight);
    }
}

/// The frame's total expected bits weight: every cell's [`bit_weight`],
/// summed in raster order (the tests' oracle of [`BlockAq::complete_weights`]).
#[cfg(test)]
fn total_bit_weight(pre: &PreAnalysis) -> f64 {
    cells_to_code(pre)
        .map(|(moments, zero)| f64::from(bit_weight(moments, zero)))
        .sum()
}

/// [`bit_weight`] of cell `cell` (raster index) of `pre`.
///
/// # Panics
///
/// If `cell` is outside the grid.
fn bit_weight_of(pre: &PreAnalysis, cell: usize) -> f32 {
    let moments = pre.moments(cell).expect("an offset cell is on the grid");
    // Residual: what is left to code of the block at the zero vector?
    bit_weight(moments, pre.residual().zero_sad(cell))
}

/// `(width, height)` of `block` in cells (at least one each).
fn cell_extent(block: &Block) -> (usize, usize) {
    let cells = |log2: u8| (1usize << log2 >> CELL_LOG2).max(1);
    (cells(block.log2_width), cells(block.log2_height))
}

/// The grid step (QP units) that leaves the heuristic terms
/// `max_offsets - RESERVED_REUSE_OFFSETS` distinct non-zero values, evenly
/// either side of zero over `±max_offset`; `None` when the codec codes any
/// offset. Without it, a codec with a few per-frame offsets (VP9's
/// segments) handed them to the first values in coding order and coded the
/// rest at the nearest: the realised offsets missed rate control's plan
/// (VP9 variance AQ 1: key frames 17% over their budget, `J_real` +23%).
fn heuristic_offset_step(max_offset: f32, max_offsets: usize) -> Option<f64> {
    if max_offsets == usize::MAX {
        return None;
    }
    let per_side = max_offsets.saturating_sub(RESERVED_REUSE_OFFSETS) / 2;
    (per_side > 0).then(|| f64::from(max_offset) / per_side as f64)
}

/// A cell's activity: its motion error against the reference (its
/// zero-vector SAD `zero`) where the analysis has one, else its sum of
/// squared deviations.
#[inline]
pub(crate) fn cell_activity(moments: BlockMoments, zero: Option<ResidualSad>) -> f32 {
    zero.map_or(moments.sum_sq_dev, ResidualSad::luma) as f32
}

/// The expected-bits weight of a cell of `activity` ([`cell_activity`]):
/// bits grow about with the residual's magnitude, its square root.
#[inline]
pub(crate) fn bits_weight(activity: f32) -> f32 {
    1. + activity.sqrt()
}

/// A QP-unit offset as a native quantizer offset from `quantizer`, within
/// `bounds`, through the codec's step table.
pub(crate) fn native_offset(steps: &[f64], bounds: (u32, u32), quantizer: u32, offset: f64) -> i16 {
    if offset == 0. {
        return 0;
    }
    let target = steps[quantizer as usize] * step_ratio(offset);
    (i64::from(nearest_quantizer(steps, bounds, target)) - i64::from(quantizer)) as i16
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_analysis::grid::Grid;
    use nc_analysis::preanalysis::BlockStats;

    #[test]
    fn flat_blocks_get_finer_and_busy_blocks_coarser() {
        let mut o = ParamOverrides::default();
        o.set("rate.aq_strength", 1.);
        o.set("persist.reuse", 0.);
        let mut aq = BlockAq::new(&o, 0, usize::MAX).unwrap();
        // Left half flat (variance 4), right half busy (variance 256).
        let cells = (0..4)
            .map(|i| BlockStats::new(0, if i % 2 == 0 { 4 * 64 } else { 256 * 64 }, None, false))
            .collect();
        aq.plan(
            &PreAnalysis::from_blocks(Grid::from_cells(2, 2, cells), 0.),
            None,
        );
        let block = |x| Block::square(x, 0, 3);
        assert!((aq.offset_qp(&block(0)) + 3.).abs() < 1e-9);
        assert!((aq.offset_qp(&block(8)) - 3.).abs() < 1e-9);
        let steps: Vec<f64> = (0..52).map(|q| step_ratio(f64::from(q))).collect();
        assert_eq!(native_offset(&steps, (0, 51), 30, -3.), -3);
        assert_eq!(native_offset(&steps, (0, 51), 50, 3.), 1);
        let mut off = ParamOverrides::default();
        off.set("persist.reuse", 0.);
        assert!(BlockAq::new(&off, 0, usize::MAX).is_none());
    }

    #[test]
    fn few_offset_codecs_get_offsets_on_a_grid_that_fits() {
        let mut o = ParamOverrides::default();
        o.set("rate.aq_strength", 1.);
        o.set("persist.reuse", 0.);
        // Seven offsets (VP9's segments): three a side of zero, 8/3 apart.
        let mut aq = BlockAq::new(&o, 0, 7).unwrap();
        let cells = (0..16)
            .map(|i| BlockStats::new(0, (1u32 << i) * 64, None, false))
            .collect();
        aq.plan(
            &PreAnalysis::from_blocks(Grid::from_cells(16, 1, cells), 0.),
            None,
        );
        let step = 8. / 3.;
        let mut levels: Vec<i64> = (0..16)
            .map(|x| aq.offset_qp(&Block::square(x * 8, 0, 3)) / step)
            .inspect(|level| assert!((level - level.round()).abs() < 1e-9))
            .map(|level| level.round() as i64)
            .collect();
        levels.dedup();
        assert_eq!(levels, [-3, -2, -1, 0, 1, 2, 3]);
        assert_eq!(heuristic_offset_step(8., usize::MAX), None);
    }

    #[test]
    fn leaves_share_the_offset_of_their_quantizer_square() {
        let mut o = ParamOverrides::default();
        o.set("rate.aq_strength", 1.);
        o.set("persist.reuse", 0.);
        let mut aq = BlockAq::new(&o, 4, usize::MAX).unwrap();
        // One 16x16 square: a flat and a busy column; a busy square beside it.
        let cells = (0..8)
            .map(|i| BlockStats::new(0, if i % 4 == 0 { 4 * 64 } else { 256 * 64 }, None, false))
            .collect();
        aq.plan(
            &PreAnalysis::from_blocks(Grid::from_cells(4, 2, cells), 0.),
            None,
        );
        let leaf = |x, y| aq.offset_qp(&Block::square(x, y, 3));
        let square = aq.offset_qp(&Block::square(0, 0, 4));
        for (x, y) in [(0, 0), (8, 0), (0, 8), (8, 8)] {
            assert!((leaf(x, y) - square).abs() < 1e-9);
        }
        assert!(leaf(0, 0) < leaf(16, 0));
    }

    #[test]
    fn r2_clears_stale_inactive_offsets_before_adding_deltas() {
        let mut o = ParamOverrides::default();
        o.set("rate.aq_strength", 0.);
        o.set("persist.reuse", 1.);
        let mut aq = BlockAq::new(&o, 3, usize::MAX).unwrap();
        let cells = vec![BlockStats::new(0, 100 * 64, None, false); 2];
        let pre = PreAnalysis::from_blocks(Grid::from_cells(2, 1, cells), 1.);
        // Frame 1: reuse sets a non-zero offset on cell 0.
        aq.plan(&pre, Some(&[-8.0, 0.0]));
        assert!(aq.active());
        assert!((aq.offset_qp(&Block::square(0, 0, 3)) + 8.0).abs() < 1e-6);
        // Frame 2: no reuse offsets -> AQ becomes inactive, leaving stale array behind.
        aq.plan(&pre, None);
        assert!(!aq.active());
        // R2 adds zero-centered deltas on frame 2; stale -8.0 must not reappear.
        let mut analyzer = nc_analysis::SourceChain::new(
            nc_analysis::Analyzer::new(16, 8, nc_dsp::Dsp::new()).unwrap(),
        );
        let pic = nc_common::Picture::new(16, 8, 128).unwrap();
        // As the encoder asks on a frame whose blocks a reader reads.
        let _ = analyzer.analyze(&pic).unwrap();
        let f2 = analyzer.analyze(&pic).unwrap();
        let motion = f2.motion().expect("second frame has motion");
        let plan = FirstKeyRefine {
            refine_qp: 6.0,
            from: 0.5,
            full: 0.85,
            mv_shoulder: 1.0,
            mv_scale: 3.0,
            cam_shoulder: 1.0,
            cam_scale: 2.0,
            camera_motion: 0.0,
            pass: 0,
        };
        // The frame's own pre-analysis: the scene's blocks are read from it.
        let mean_qp = aq.apply_first_key_mc_refine(f2.pre(), motion, &plan);
        assert!(mean_qp.is_some());
        // Both cells are identical -> zero-centered R2 deltas must be 0, not -8.0!
        assert!(aq.offset_qp(&Block::square(0, 0, 3)).abs() < 1e-6);
        assert!(aq.offset_qp(&Block::square(8, 0, 3)).abs() < 1e-6);
    }

    /// Two frames, a static left 64x64 and a changing right one, and their analyses.
    fn half_moving_frames() -> (nc_analysis::SourceChain, nc_analysis::FrameAnalysis) {
        let mut analyzer = nc_analysis::SourceChain::new(
            nc_analysis::Analyzer::new(128, 64, nc_dsp::Dsp::new()).unwrap(),
        );
        let mut p0 = nc_common::Picture::new(128, 64, 128).unwrap();
        let mut p1 = nc_common::Picture::new(128, 64, 128).unwrap();
        for y in 0..64 {
            for x in 0..128 {
                let v0 = (60 + (x % 64) * 2 + y) as u8;
                p0.plane_mut(nc_common::PlaneIndex::Y).view_mut().row_mut(y)[x] = v0;
                p1.plane_mut(nc_common::PlaneIndex::Y).view_mut().row_mut(y)[x] = if x < 64 {
                    v0
                } else {
                    ((x * 37 + y * 59) % 200 + 20) as u8
                };
            }
        }
        // As the encoder asks on a frame whose blocks a reader reads.
        let _ = analyzer.analyze(&p0).unwrap();
        let f1 = analyzer.analyze(&p1).unwrap().clone();
        (analyzer, f1)
    }

    /// Reuse offsets of a 4x2 grid (two 16x16 quantizer squares): one
    /// refined cell in the first square.
    const ONE_REFINED_CELL: [f64; 8] = [-4., 0., 0., 0., 0., 0., 0., 0.];

    #[test]
    fn a_variance_term_that_rounds_away_adds_nothing() {
        let cells = || {
            (0..8)
                .map(|i| BlockStats::new(0, (i + 1) * 64, None, false))
                .collect()
        };
        let pre = PreAnalysis::from_blocks(Grid::from_cells(4, 2, cells()), 1.);
        let plan = |strength: f32, reuse: Option<&[f64]>| {
            let mut o = ParamOverrides::default();
            o.set("rate.aq_strength", strength);
            o.set("persist.reuse", 1.);
            // Seven offsets: a step of 8 / 3, far above 0.0001 x 14.
            let mut aq = BlockAq::new(&o, 4, 7).unwrap();
            aq.plan(&pre, reuse);
            aq
        };
        // Provably zero: inactive, with the frame's weights for later passes.
        let mut empty = plan(0.0001, None);
        assert!(!empty.active());
        empty.complete_weights(&pre, false);
        assert_eq!(empty.total_weight(), total_bit_weight(&pre));
        // With a reuse offset: the reuse term's offsets alone.
        let (weak, reuse_only) = (
            plan(0.0001, Some(&ONE_REFINED_CELL)),
            plan(0., Some(&ONE_REFINED_CELL)),
        );
        for x in (0..32).step_by(8) {
            for y in [0, 8] {
                let block = Block::square(x, y, 3);
                assert_eq!(weak.offset_qp(&block), reuse_only.offset_qp(&block));
            }
        }
        assert_eq!(weak.offset_qp(&Block::square(0, 0, 3)), -1.);
    }

    #[test]
    fn offsets_added_after_a_provably_zero_plan_replace_the_last_frames() {
        let mut o = ParamOverrides::default();
        o.set("rate.aq_strength", 0.0001);
        o.set("rate.aq_max_offset", 6.);
        o.set("persist.reuse", 1.);
        let mut aq = BlockAq::new(&o, 3, 7).unwrap();
        let (_, f1) = half_moving_frames();
        let motion = f1.motion().unwrap();
        let mut reuse = vec![0.; f1.pre().block_count()];
        reuse[0] = -5.;
        aq.plan(f1.pre(), Some(&reuse));
        assert!(aq.active());
        // The next frame's terms are all absent or zero; a later pass adds
        // its own offsets and none of the last frame's.
        aq.plan(f1.pre(), None);
        assert!(!aq.active());
        aq.apply_base_mc_concentration(f1.pre(), motion, 6.0, 0.0);
        assert!(aq.active());
        aq.complete_weights(f1.pre(), false);
        assert_eq!(aq.total_weight(), total_bit_weight(f1.pre()));
        let step = 6. / 3.;
        for (weight, offset) in aq.offset_cells() {
            assert!(weight >= 1., "{weight}");
            assert!(
                (offset / step - (offset / step).round()).abs() < 1e-9,
                "{offset}"
            );
        }
    }

    #[test]
    fn offsets_added_after_an_empty_plan_carry_this_frames_weights() {
        let mut o = ParamOverrides::default();
        o.set("rate.aq_strength", 0.);
        o.set("rate.aq_max_offset", 6.);
        o.set("persist.reuse", 1.);
        let mut aq = BlockAq::new(&o, 3, usize::MAX).unwrap();
        let (_, f1) = half_moving_frames();
        let motion = f1.motion().unwrap();
        // Nothing planned (no heuristic term, no reuse offset): no weights held.
        aq.plan(f1.pre(), None);
        assert!(!aq.active());
        aq.apply_base_mc_concentration(f1.pre(), motion, 6.0, 0.0);
        assert!(aq.active());
        for (weight, _) in aq.offset_cells() {
            assert!(weight >= 1., "{weight}");
        }
        // First-key refinement: its total weight is the frame's, not an earlier one's.
        let mut aq = BlockAq::new(&o, 3, usize::MAX).unwrap();
        aq.plan(f1.pre(), None);
        let plan = FirstKeyRefine {
            refine_qp: 6.0,
            from: 0.5,
            full: 0.85,
            mv_shoulder: 1.0,
            mv_scale: 3.0,
            cam_shoulder: 1.0,
            cam_scale: 2.0,
            camera_motion: 0.0,
            pass: 0,
        };
        assert!(
            aq.apply_first_key_mc_refine(f1.pre(), motion, &plan)
                .is_some()
        );
        assert_eq!(aq.total_weight(), total_bit_weight(f1.pre()));
        assert!(aq.offset_cells().all(|(weight, _)| weight >= 1.));
    }

    /// A sparse plan's weights outside its offset squares are this frame's
    /// once completed: in-frame steering offsets leaves there and reads
    /// them (`note_leaf_offset`). A busy frame, then a quiet one of the same
    /// size, reuse offsets on the left both times; the right half's weights
    /// must equal a dense plan's of the quiet frame, not the busy frame's
    /// (or zero).
    #[test]
    fn completed_sparse_weights_are_this_frames_everywhere() {
        const COLS: usize = 4;
        const ROWS: usize = 2;
        let frame = |sad: u16| {
            PreAnalysis::from_blocks(
                Grid::from_cells(
                    COLS,
                    ROWS,
                    vec![BlockStats::new(0, 100 * 64, Some(sad), false); COLS * ROWS],
                ),
                0.,
            )
        };
        let (busy, quiet) = (frame(8_000), frame(50));
        let reuse: Vec<f64> = (0..COLS * ROWS)
            .map(|cell| if cell % COLS < COLS / 2 { 3. } else { 0. })
            .collect();
        let mut o = ParamOverrides::default();
        o.set("rate.aq_strength", 0.);
        o.set("persist.reuse", 1.);
        let mut aq = BlockAq::new(&o, 3, usize::MAX).unwrap();
        for pre in [&busy, &quiet] {
            aq.plan(pre, Some(&reuse));
            assert!(aq.active());
            aq.complete_weights(pre, true);
        }
        let right = Block::square(8 * (COLS - 1), 0, 3);
        let oracle = f64::from(bit_weight_of(&quiet, COLS - 1));
        assert_eq!(aq.block_weight(&right), oracle);
        assert_eq!(aq.total_weight(), total_bit_weight(&quiet));
    }

    #[test]
    fn a_reuse_square_whose_offsets_cancel_carries_none() {
        let mut o = ParamOverrides::default();
        o.set("rate.aq_strength", 0.);
        o.set("persist.reuse", 1.);
        // 16x16 quantizer squares of 2x2 cells.
        let mut aq = BlockAq::new(&o, 4, usize::MAX).unwrap();
        let pre = PreAnalysis::from_blocks(
            Grid::from_cells(2, 2, vec![BlockStats::new(0, 100 * 64, None, false); 4]),
            1.,
        );
        aq.plan(&pre, Some(&[-4.0, 4.0, -4.0, 4.0]));
        assert!(!aq.active());
        assert_eq!(aq.offset_cells().count(), 0);
    }

    #[test]
    fn base_mc_concentration_respects_camera_motion_and_offset_step() {
        let mut o = ParamOverrides::default();
        o.set("rate.aq_strength", 0.);
        o.set("rate.aq_max_offset", 6.);
        o.set("persist.reuse", 1.);
        let mut aq = BlockAq::new(&o, 3, 8).unwrap(); // 8-segment grid (like VP9)
        let mut analyzer = nc_analysis::SourceChain::new(
            nc_analysis::Analyzer::new(128, 64, nc_dsp::Dsp::new()).unwrap(),
        );
        let mut p0 = nc_common::Picture::new(128, 64, 128).unwrap();
        let mut p1 = nc_common::Picture::new(128, 64, 128).unwrap();
        // Left 64x64 SB: static smooth gradient (high MC confidence, sad == 0).
        // Right 64x64 SB: scrambled texture in frame 1 (low MC confidence).
        for y in 0..64 {
            for x in 0..128 {
                let v0 = (60 + (x % 64) * 2 + y) as u8;
                p0.plane_mut(nc_common::PlaneIndex::Y).view_mut().row_mut(y)[x] = v0;
                p1.plane_mut(nc_common::PlaneIndex::Y).view_mut().row_mut(y)[x] = if x < 64 {
                    v0
                } else {
                    ((x * 37 + y * 59) % 200 + 20) as u8
                };
            }
        }
        // As the encoder asks on a frame whose blocks a reader reads.
        let _ = analyzer.analyze(&p0).unwrap();
        let f1 = analyzer.analyze(&p1).unwrap();
        let motion = f1.motion().unwrap();
        // High camera motion shuts it off cleanly.
        aq.apply_base_mc_concentration(f1.pre(), motion, 6.0, 10.0);
        assert!(!aq.active());
        // Still camera concentrates finer QP on left (high MC) vs right (low MC).
        aq.apply_base_mc_concentration(f1.pre(), motion, 6.0, 0.0);
        assert!(aq.offset_qp(&Block::square(0, 0, 3)) < aq.offset_qp(&Block::square(80, 0, 3)));
    }

    #[test]
    fn periodic_key_aq_concentrates_on_persistent_blocks_and_caps_coarsening() {
        let mut o = ParamOverrides::default();
        o.set("rate.aq_strength", 0.);
        o.set("rate.aq_max_offset", 6.);
        o.set("persist.reuse", 1.);
        let mut aq = BlockAq::new(&o, 3, usize::MAX).unwrap();
        let mut analyzer = nc_analysis::SourceChain::new(
            nc_analysis::Analyzer::new(128, 64, nc_dsp::Dsp::new()).unwrap(),
        );
        let mut p0 = nc_common::Picture::new(128, 64, 128).unwrap();
        let mut p1 = nc_common::Picture::new(128, 64, 128).unwrap();
        for y in 0..64 {
            for x in 0..128 {
                let v0 = (60 + (x % 64) * 2 + y) as u8;
                p0.plane_mut(nc_common::PlaneIndex::Y).view_mut().row_mut(y)[x] = v0;
                p1.plane_mut(nc_common::PlaneIndex::Y).view_mut().row_mut(y)[x] = if x < 64 {
                    v0
                } else {
                    ((x * 37 + y * 59) % 200 + 20) as u8
                };
            }
        }
        let _ = analyzer.analyze(&p0).unwrap();
        let f1 = analyzer.analyze(&p1).unwrap();
        // High camera motion shuts it off cleanly.
        aq.apply_periodic_key_aq(f1.pre(), f1.scene().still().unwrap(), 4.0, 10.0);
        assert!(!aq.active());
        // Still camera sharpens persistent left half and caps right-half coarsening <= +2.0.
        aq.apply_periodic_key_aq(f1.pre(), f1.scene().still().unwrap(), 4.0, 0.0);
        let left = aq.offset_qp(&Block::square(0, 0, 3));
        let right = aq.offset_qp(&Block::square(80, 0, 3));
        assert!(
            left < 0.0 && right > 0.0 && right <= 2.0 + 1e-6,
            "left={left} right={right}"
        );
    }
}
