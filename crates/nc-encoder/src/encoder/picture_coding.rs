//! Coding one picture: the superblock walk (or a picture-owning backend's
//! own pipeline) with in-frame rate control, decision replay and the row
//! filter behind it (`row_filter.rs`).

use super::FrameDecision;
use super::decision_replay::Coding;
use super::frame_end::record_depth_evidence;
use super::frame_schedule::camera_displacement;
use super::rd_split;
use super::skip_run::SkipRun;
use super::{CodingPictures, Encoder, FrameInputs, FramePictures, StopRule, StoppedCoding};
use crate::backend::{CodecBackend, FramePlan, FrameType};
use crate::fine_floor;
use crate::fine_floor::FineFloorGate;
use crate::in_frame_rate::{FrameStart, InFrameRate, Verdict, watch_grid, watches_rows};
use crate::key_plan::{KeyPlanMode, KeyPlanner};
use crate::params::PlannerParams;
use crate::partition::Block;
use crate::partition_plan::{NoiseTest, Partition, Planner};
use crate::rate_control::RateController;
use crate::row_filter::{FilterPass, LumaError};
use crate::source_reach::SourceReach;
use crate::split_override::SplitOverride;
use crate::threshold_control::{Switch, ThresholdControl};
use crate::transplant::Transplant;
use nc_analysis::FrameAnalysis;
use nc_common::{Source, SourceFetch};
use std::cell::{Cell, OnceCell, RefCell};

impl<B: CodecBackend> Encoder<B> {
    /// Code the frame at `plan` into `pictures.recon`, and again, coarser,
    /// while rate control finds it past its room (or a coding stopped
    /// part-way); a repeat frame is coded once, as a copy. Returns the plan
    /// the kept coding used and its unit, not yet committed.
    pub(super) fn code_frame(
        &mut self,
        mut plan: FramePlan,
        mut pictures: CodingPictures<'_, '_>,
        inter: Option<&FrameInputs<'_>>,
        planner_params: &PlannerParams,
    ) -> (FramePlan, Vec<u8>) {
        self.leaf_split_override = SplitOverride::of(planner_params);
        let data = if self.repeating {
            self.code_repeat_picture(&plan, pictures, inter)
        } else {
            let first = self.identity_trial(plan).unwrap_or(plan);
            self.frame_quantizer = first.quantizer;
            self.begin_second_usage();
            let mut coded = self.code_picture(
                &first,
                pictures.reborrow(),
                inter,
                planner_params,
                (self.first_stop, Coding::First),
            );
            let mut codings = 1;
            loop {
                let (bits, stopped) = match &coded {
                    Ok(data) => (bit_count(data), false),
                    Err(stopped) => (stopped.bits as u64, true),
                };
                let recode = self.recode_plan(plan, (bits, stopped), codings);
                // A re-code replays the last coding's decisions where they
                // are recorded, unless that coding was the recode identity
                // test's throw-away one (`decision_replay.rs`).
                let replays = !(self.recode_identity && codings == 1);
                // A stopped coding has no stream to keep: it is always coded
                // again, at its own plan if rate control would keep it.
                let recode = match recode {
                    Some(recode) => recode,
                    None if stopped => plan,
                    None => break,
                };
                codings += 1;
                let replays = replays && self.replay_spans(self.frame_quantizer, recode.quantizer);
                // The frame would overflow the buffer: code it again,
                // coarser (`RateController::recode_quantizer`).
                plan = recode;
                self.frame_quantizer = plan.quantizer;
                self.block_offsets.clear();
                self.in_frame_offsets.clear();
                self.begin_second_usage();
                coded = self.code_picture(
                    &plan,
                    pictures.reborrow(),
                    inter,
                    planner_params,
                    (
                        StopRule::InFrame,
                        if replays {
                            Coding::ReplayedRecode
                        } else {
                            Coding::FullRecode
                        },
                    ),
                );
            }
            let Ok(data) = coded else {
                unreachable!("a stopped coding is always coded again");
            };
            data
        };
        (plan, data)
    }

    /// [`Self::code_picture`] of a coding that is never stopped (spatial
    /// layers, which have no in-frame rate control).
    pub(super) fn code_whole_picture(
        &mut self,
        plan: &FramePlan,
        pictures: CodingPictures<'_, '_>,
        inter: Option<&FrameInputs<'_>>,
        planner_params: &PlannerParams,
    ) -> Vec<u8> {
        let Ok(data) = self.code_picture(
            plan,
            pictures,
            inter,
            planner_params,
            (StopRule::Never, Coding::First),
        ) else {
            unreachable!("a coding that may not stop always finishes");
        };
        data
    }

    /// Start in-frame rate control (`in_frame_rate.rs`) on a coding of the
    /// frame at `plan`, whose superblocks have side `1 << sb_log2`; a coding
    /// that may not be stopped (`may_stop` false) is only steered.
    pub(super) fn begin_in_frame(&mut self, plan: &FramePlan, sb_log2: u8, may_stop: bool) {
        if self.in_frame.is_none() {
            return;
        }
        let Some(bounds) = self
            .layer
            .rate_control
            .as_ref()
            .map(RateController::in_frame_bounds)
        else {
            return;
        };
        let key = plan.frame_type == FrameType::Key;
        let step = self.quantizer_steps[plan.quantizer as usize];
        let watched = self
            .in_frame
            .as_ref()
            .is_some_and(|control| control.watches(key, (bounds.predicted, bounds.room), step));
        let start = watched.then(|| self.backend.coded_bits()).flatten();
        let Some(start) = start else {
            if let Some(control) = self.in_frame.as_mut() {
                control.skip_frame();
            }
            return;
        };
        let (columns, rows) = watch_grid(self.layer.coded_width, self.layer.coded_height, sb_log2);
        let units = columns * rows;
        let frame = FrameStart {
            key,
            steerable: plan.block_qp,
            units,
            predicted: bounds.predicted,
            room: bounds.room,
            recodable: bounds.recodable && may_stop && B::RECODE && !self.recode_identity,
            step,
            start,
        };
        if let Some(control) = self.in_frame.as_mut() {
            control.begin(&frame);
        }
    }

    /// Superblock `unit` (raster order) is coded: in-frame rate control
    /// reads the bits so far and says what follows (a wind-back only where
    /// the superblock is `undoable`).
    pub(super) fn end_in_frame_superblock(&mut self, unit: usize, undoable: bool) -> Verdict {
        let Some(control) = self.in_frame.as_mut().filter(|c| c.watching()) else {
            return Verdict::Continue;
        };
        match self.backend.coded_bits() {
            Some(bits) => control.end_superblock(unit, bits, undoable),
            None => Verdict::Continue,
        }
    }

    /// Start a coding of the frame at `plan`: everything a coding gathers
    /// starts empty, so a re-coded frame keeps nothing of a discarded one,
    /// except the decision evidence of a coding it `replays`
    /// (`decision_replay.rs`), whose decisions it keeps.
    pub(super) fn begin_coding(&mut self, plan: &FramePlan, replays: bool) {
        self.backend.begin_frame(plan);
        // A replayed coding keeps the map of the coding it replays: its
        // recorded leaves (intra ones among them) are coded as they were, so
        // a map re-opened at the coarser λ could close a replayed intra
        // leaf's cell and leave the neighbours it reads unreconstructed.
        if let Some(map) = self.intra_map.as_mut().filter(|_| !replays) {
            let lambda = self.backend.lambda() * self.frame_decision_params.lambda_scale;
            map.open(self.frame_decision_params.intra_map_lambdas, lambda);
        }
        if let Some(term) = self.layer.reuse.as_mut() {
            term.begin_coding();
        }
        let control = self
            .threshold_control
            .as_ref()
            .filter(|_| plan.frame_type == FrameType::Inter);
        let role = self.frame_role(plan.index, &plan.references, false);
        // A replayed coding makes none of the decisions the evidence, the
        // noise-skipped area and the leaf-size map count: it keeps the
        // coding's it replays. Any other coding starts them empty (a
        // discarded coding's, or the map's frame before last, would
        // otherwise leak into this one).
        if replays {
            return;
        }
        self.layer.noise_skipped_area = 0;
        self.depths.clear_current();
        let wanted = self
            .threshold_control
            .iter()
            .flat_map(ThresholdControl::adapted_tools);
        self.decision_scratch.evidence.clear(
            self.threshold_control.as_ref().map(ThresholdControl::band),
            wanted,
            control.map_or(Switch::Preset, |control| control.quarter(role)),
        );
    }

    /// Code one picture from `begin_frame` to `end_frame` (the partition
    /// walk, or a picture-owning backend's own pipeline), writing its
    /// reconstruction into `pictures.recon`; returns the unit, not yet
    /// committed (`CodecBackend::commit_frame`), or, when `stop` lets
    /// in-frame rate control stop it and it finds it past its room part-way
    /// (`rate.recode_early`), the size to re-code it from, without
    /// finishing it (`begin_frame` of the next coding starts afresh).
    #[allow(
        clippy::too_many_lines,
        reason = "the frame walk owns per-superblock planning"
    )]
    pub(super) fn code_picture(
        &mut self,
        plan: &FramePlan,
        pictures: CodingPictures<'_, '_>,
        inter: Option<&FrameInputs<'_>>,
        planner_params: &PlannerParams,
        (stop, coding): (StopRule, Coding),
    ) -> Result<Vec<u8>, StoppedCoding> {
        let CodingPictures {
            source: frame_source,
            reference,
            secondary,
            recon,
        } = pictures;
        let record = self.records_decisions(coding);
        let replays = coding == Coding::ReplayedRecode;
        let sb_log2 = self.backend.superblock_log2();
        let superblocks = self.layer.coded_width.div_ceil(1 << sb_log2)
            * self.layer.coded_height.div_ceil(1 << sb_log2);
        self.replay
            .begin_coding((record, record && replays), superblocks);
        // The superblocks the previous coding coded, replayed
        // (`decision_replay.rs`); empty unless this coding replays.
        let replayed = self.replay.take_previous();
        self.begin_coding(plan, record && replays);
        self.begin_label_coding(plan, sb_log2);
        self.begin_in_frame(plan, sb_log2, stop == StopRule::InFrame);
        let columns = self.layer.coded_width.div_ceil(1 << sb_log2);
        let units = columns * self.layer.coded_height.div_ceil(1 << sb_log2);
        let halfway = (stop == StopRule::Halfway).then_some(units / 2);
        let mut stopped = None;
        let sb = 1usize << sb_log2;
        let regular_decision = self.frame_decision_params;
        let step = self.sample_step(self.frame_quantizer) as f32;
        // Inter frames choose their partition per superblock first
        // (VLPD0); key frames code the configured fixed size, or with
        // `planner.intra_plan` a planned one (`key_plan`). A superblock that
        // cannot be split (H.264 macroblocks) has nothing to plan.
        let splittable = sb_log2 > self.backend.min_block_log2();
        // Intra refresh constrains leaves by region; rectangular shapes stay
        // out of it (`CodecBackend::partition_shapes`).
        let shapes = self.window.is_none();
        let row_watch = watches_rows(sb_log2);
        // Static superblocks coded as skips in runs (`skip_run.rs`).
        let mut skip_runs = self.skip_runs(
            inter,
            (sb_log2, columns, units / columns),
            (
                secondary.is_some(),
                replays || halfway.is_some(),
                plan.references.refresh.is_empty(),
            ),
        );
        let mut run = SkipRun::default();
        // Taken for the frame (and put back for a recode).
        let light = self.frame_light.take();
        // The fine-floor gate's frame features (`fine_floor.rs`).
        let fine_floor_frame = inter.map_or((0.0, 0.0), |frame| {
            (
                frame
                    .motion
                    .map_or(0.0, |m| camera_displacement(m, self.layer.width)),
                frame.pre.map_or(0.0, |p| p.static_fraction),
            )
        });
        let mut light_superblocks = light.iter().flat_map(|l| l.map.iter().copied());
        // The frame's luma error, measured as its lines settle (`row_filter.rs`).
        let error = self
            .observes_frame_distortion()
            .then(|| LumaError::new((self.layer.coded_width, self.layer.coded_height)));
        let reference_error = self.reference_error_pass(plan);
        let mut filter = FilterPass::new(
            &self.backend,
            plan,
            self.layer.coded_height,
            (self.frame_reconstruction_unread, error, reference_error),
        );
        // The class the settings are in: they change only where the class
        // does (H.264 classes every macroblock; copying the decision
        // parameters per superblock cost ~1.5 % there).
        let mut coded_light = false;
        // The source when every fetch is the whole input (no copy, the
        // common case): taken once, not per superblock, which for H.264's
        // macroblock superblocks was ~100 instructions per macroblock.
        let every_fetch = frame_source.every_fetch();
        'rows: for y in (0..self.layer.coded_height).step_by(sb) {
            for x in (0..self.layer.coded_width).step_by(sb) {
                self.backend.begin_superblock(x, y);
                let sb = Block::square(x, y, sb_log2);
                let light_params = light
                    .as_ref()
                    .filter(|_| light_superblocks.next() == Some(true))
                    .map(|l| &l.params);
                if light.is_some() && light_params.is_some() != coded_light {
                    coded_light = light_params.is_some();
                    self.frame_decision_params =
                        light_params.map_or(regular_decision, |p| p.decision);
                    self.backend.use_light_params(coded_light);
                }
                let fetched;
                let coded_source = if let Some(source) = &every_fetch {
                    source
                } else {
                    let reach = self.superblock_reach();
                    fetched = superblock_source(&mut *frame_source, &sb, reach);
                    &fetched
                };
                if let (Some(runs), Some(frame)) = (skip_runs.as_mut(), inter) {
                    let unit_index = (y >> sb_log2) * columns + (x >> sb_log2);
                    if self.joins_skip_run(&sb, frame, (coded_source, reference), (runs, &run)) {
                        self.extend_skip_run(&mut run, sb, unit_index);
                        if x + (1 << sb_log2) < self.layer.coded_width {
                            continue;
                        }
                        self.flush_skip_run(runs, &mut run, (reference, recon));
                        let unit = if row_watch { y >> sb_log2 } else { unit_index };
                        if let Verdict::Recode(bits) = self.end_in_frame_superblock(unit, false) {
                            stopped = Some(StoppedCoding { bits });
                            break 'rows;
                        }
                        filter.row_coded((&mut self.backend, &self.dsp), (frame_source, recon), y);
                        continue;
                    }
                    self.flush_skip_run(runs, &mut run, (reference, recon));
                    self.copy_deferred_neighbours(runs, &sb, (reference, recon));
                }
                let planner_params = light_params.map_or(planner_params, |p| &p.planner);
                // The fine-floor gate (`fine_floor.rs`) raises this
                // superblock's floor one level where it closes.
                let raised_floor;
                let planner_params =
                    match inter.zip(FineFloorGate::of(planner_params, fine_floor_frame, step)) {
                        Some((frame, gate))
                            if !gate.opens(
                                frame.motion,
                                &sb,
                                (self.layer.coded_width, self.layer.coded_height),
                            ) =>
                        {
                            raised_floor = fine_floor::raised(planner_params);
                            &raised_floor
                        }
                        _ => planner_params,
                    };
                self.leaf_split_override = SplitOverride::of(planner_params);
                let decision = &self.frame_decision_params;
                let noise = (planner_params.noise_split >= 0.5 && decision.noise_skip > 0.)
                    .then_some(NoiseTest {
                        map: &self.layer.noise_map,
                        scale: decision.noise_skip,
                        chroma_ratio: decision.noise_skip_chroma_ratio,
                        step,
                    });
                let planner = |motion, pre| Planner {
                    dsp: &self.dsp,
                    backend: &self.backend,
                    source: coded_source,
                    reference,
                    motion,
                    pre,
                    noise,
                    width: self.layer.coded_width,
                    height: self.layer.coded_height,
                    params: planner_params,
                    shapes,
                    lambda_headroom: plan.lambda_scale,
                    step,
                    leaf_bits: OnceCell::new(),
                    margins: RefCell::default(),
                    // The label dump records the value network's inputs; the
                    // stop network reads them.
                    record_inputs: self.labels.is_some()
                        || (planner_params.rd_split >= 0.5
                            && rd_split::stop_reads_inputs(planner_params)),
                    selector_terms: crate::split_selector::selector_terms(planner_params),
                    split_override: self.leaf_split_override,
                    owed: None,
                    survey: Cell::new(None),
                };
                let key_mode = KeyPlanMode::resolve(planner_params.intra_plan, &self.backend);
                let unit_index = (y >> sb_log2) * columns + (x >> sb_log2);
                let replay = replayed
                    .superblock(unit_index)
                    .map(|steps| (steps, &replayed));
                let plan = match inter {
                    // A replayed superblock codes its previous coding's tree.
                    _ if replay.is_some() => None,
                    // Random decisions choose every split themselves.
                    _ if self.random.is_some() => None,
                    Some(frame) if splittable => {
                        let planner = planner(frame.motion, frame.pre);
                        let record_margins = planner_params.rd_split >= 0.5
                            && (planner_params.rd_split_margin > 1.0
                                || rd_split::context_reads_margins(planner_params))
                            && self.rd_split_applies()
                            && !self.replays_partitions();
                        let partition = planner.plan(sb, record_margins);
                        self.plan_margins = planner.take_margins();
                        record_depth_evidence(
                            &planner,
                            &sb,
                            &partition,
                            &mut self.decision_scratch.evidence,
                        );
                        Some(self.replayed(&sb).unwrap_or(partition))
                    }
                    None if splittable && key_mode != KeyPlanMode::Fixed => {
                        Some(self.plan_key_superblock(sb, coded_source, planner_params, key_mode))
                    }
                    _ => None,
                };
                // A superblock in-frame rate control may wind back is coded
                // inside a node trial it can undo.
                let undoable = inter.is_some()
                    && !row_watch
                    && self.rd_split_applies()
                    && sb.is_inside(self.layer.coded_width, self.layer.coded_height)
                    && self.in_frame.as_ref().is_some_and(InFrameRate::winds_back);
                let mark = undoable.then(|| self.engine_mark());
                if undoable {
                    self.backend.begin_node_trial(&sb, recon);
                }
                let pictures = FramePictures {
                    source: coded_source,
                    reference,
                    secondary,
                    recon: &mut *recon,
                };
                let light = light_params.is_some();
                self.replay.begin_superblock(unit_index);
                self.code_or_replay_superblock(
                    sb,
                    (plan.as_ref(), replay),
                    pictures,
                    inter,
                    (planner_params, light),
                );
                let unit = if row_watch {
                    y >> sb_log2
                } else {
                    (y >> sb_log2) * columns + (x >> sb_log2)
                };
                let row_end = x + (1 << sb_log2) >= self.layer.coded_width;
                let mut verdict = if row_watch && !row_end {
                    Verdict::Continue
                } else {
                    self.end_in_frame_superblock(unit, undoable)
                };
                if let (Verdict::WindBack, Some(mark)) = (verdict, mark.as_ref()) {
                    // Coded again from where it began, at the raised offset,
                    // with the same planned partition: nothing of the first
                    // coding stays (`engine_trial.rs`).
                    self.backend.undo_node_trial(recon);
                    self.undo_engine(mark);
                    if let (Some(control), Some(bits)) =
                        (self.in_frame.as_mut(), self.backend.coded_bits())
                    {
                        control.wound_back(bits);
                    }
                    let pictures = FramePictures {
                        source: coded_source,
                        reference,
                        secondary,
                        recon: &mut *recon,
                    };
                    self.replay.begin_superblock(unit_index);
                    self.code_or_replay_superblock(
                        sb,
                        (plan.as_ref(), replay),
                        pictures,
                        inter,
                        (planner_params, light),
                    );
                    verdict = self.end_in_frame_superblock(unit, false);
                }
                if undoable {
                    self.backend.end_node_trial();
                }
                self.replay.end_superblock();
                if halfway == Some(unit_index) {
                    stopped = Some(StoppedCoding { bits: 0. });
                    break 'rows;
                }
                if let Verdict::Recode(bits) = verdict {
                    stopped = Some(StoppedCoding { bits });
                    break 'rows;
                }
                if row_end {
                    filter.row_coded((&mut self.backend, &self.dsp), (frame_source, recon), y);
                }
            }
        }
        if let Some(control) = self.in_frame.as_mut() {
            control.finish();
        }
        if light.is_some() {
            self.frame_decision_params = regular_decision;
            self.backend.use_light_params(false);
        }
        self.frame_light = light;
        if let Some(stopped) = stopped {
            return Err(stopped);
        }
        let measured = filter.finish((&mut self.backend, &self.dsp), frame_source, recon);
        self.coded_luma_mse = measured.luma_mse;
        self.reference_errors.coded(measured.reference_error);
        Ok(self.backend.end_frame())
    }

    /// Inter superblock `sb`'s partition from the transplant log, when
    /// replaying one that holds it in a form this encode can code
    /// (`transplant.rs`).
    pub(super) fn replayed(&self, sb: &Block) -> Option<Partition> {
        let Some(Transplant::Replay(log)) = &self.transplant else {
            return None;
        };
        log.replay(self.next_index.saturating_sub(1), sb, |node| {
            self.legal_shapes(node)
        })
    }

    /// The key plan of superblock `sb` (`key_plan.rs`); its margins are kept
    /// for the key RD search's gate (`planner.key_rd_margin`).
    pub(super) fn plan_key_superblock(
        &mut self,
        sb: Block,
        source: &Source<'_>,
        params: &PlannerParams,
        mode: KeyPlanMode,
    ) -> Partition {
        let (partition, margins) = KeyPlanner {
            dsp: &self.dsp,
            backend: &mut self.backend,
            source,
            width: self.layer.coded_width,
            height: self.layer.coded_height,
            params,
            mode,
        }
        .plan(sb);
        self.plan_margins = Some(margins);
        partition
    }

    /// Start counting the coding of a frame's use of the second reference
    /// (`refs.second_hold_min_share`; again when the frame is re-coded).
    pub(super) fn begin_second_usage(&mut self) {
        if let Some(second) = self.layer.second.as_mut() {
            second.begin_usage();
        }
    }
}

/// The analysis an inter frame's blocks are coded from (`None` on a key).
pub(super) fn frame_inputs<'a>(
    analysis: Option<&'a FrameAnalysis>,
    decision: &FrameDecision,
) -> Option<FrameInputs<'a>> {
    let motion = analysis.and_then(|a| a.motion.as_ref());
    // Static detection compares with the reference's source frame, so it
    // means nothing on the first frame.
    let pre = analysis.filter(|a| a.motion.is_some()).map(|a| &a.pre);
    let still = analysis.filter(|a| a.motion.is_some()).map(|a| &a.still);
    let references = &decision.references;
    let secondary_ratio = references
        .secondary
        .map(|link| link.distance as f32 / references.reference.distance.max(1) as f32);
    (decision.frame_type == FrameType::Inter).then_some(FrameInputs {
        motion,
        pre,
        still,
        secondary_ratio,
        on_reference: analysis.and_then(|a| a.reconstruction_slot)
            == Some(references.reference.slot),
    })
}

/// Bits of a coded unit.
pub(super) fn bit_count(data: &[u8]) -> u64 {
    (data.len() as u64).saturating_mul(8)
}

/// The source superblock `sb` codes from, with the lines and columns around
/// it that its readers reach ([`SourceReach`]), fetched: in place inside the
/// input, an edge superblock padded into a small buffer.
pub(super) fn superblock_source<'a>(
    source: &'a mut SourceFetch<'_>,
    sb: &Block,
    reach: SourceReach,
) -> Source<'a> {
    let (x, y) = (
        sb.x.saturating_sub(reach.before),
        sb.y.saturating_sub(reach.before),
    );
    let (right, bottom) = (sb.x + sb.width(), sb.y + sb.height());
    source.fetch_split(
        (x..right + reach.right, y..bottom + reach.below),
        (x..right, y..bottom),
    )
}

impl<B: CodecBackend> Encoder<B> {
    /// What coding a superblock reads around it under the current decision
    /// parameters: the backend's reach, and the directional intra
    /// estimate's where it runs.
    pub(super) fn superblock_reach(&self) -> SourceReach {
        let reach = self.backend.source_reach();
        if self.frame_decision_params.intra_directional >= 0.5 {
            reach.with_intra_estimate()
        } else {
            reach
        }
    }
}
