//! The caller's runtime controls and queries between frames: rate control
//! on and off, forced quantizers and key frames, the loss hint, the
//! reconstruction, statistics, and the partition and label recorders.

use super::Encoder;
use super::spatial_encode::SpatialSession;
use crate::backend::CodecBackend;
use crate::config::EncoderConfig;
use crate::filter_outcome::FilterOutcomeStats;
use crate::forced_skip::ForcedSkips;
use crate::key_oracle::CellAnalysis;
use crate::key_plan::KeyPlanMode;
use crate::labels::{FrameLabels, LabelConfig, Labeller};
use crate::params::RateParams;
use crate::partition::Block;
use crate::partition_plan::Partition;
use crate::rate_control::{
    ForcedQuantizer, MispredictionSummary, RateControlConfig, RateControlError, RateControlStats,
    RateController, RateModel,
};
use crate::transplant::{PartitionLog, Transplant};
use nc_analysis::{Analyzer, Scene};
use nc_common::Picture;

impl<B: CodecBackend> Encoder<B> {
    /// The configuration in use.
    #[must_use]
    pub fn config(&self) -> &EncoderConfig {
        &self.config
    }

    /// Whether the caller reads [`Encoder::reconstruction`] (the default).
    /// A caller that writes only the bitstream sets `false`: a frame no
    /// later frame references is then never displayed by this encoder, so a
    /// backend that can leaves its in-loop filters signalled but not run
    /// (`CodecBackend::set_picture_use`; decoders still apply them).
    /// The bitstream is the same either way; only [`Encoder::reconstruction`]
    /// of such frames stops being what a decoder outputs.
    pub fn set_reconstruction_read(&mut self, read: bool) {
        self.reconstruction_read = read;
    }

    /// What the syntax stress test (`debug.random_decisions`) has handed the
    /// backend so far, per optional path; `None` when it is off.
    #[must_use]
    pub fn random_paths(&self) -> Option<crate::RandomPaths> {
        self.random
            .as_ref()
            .map(crate::random_decisions::RandomDecisions::paths)
    }

    /// Whether the caller reads rate control's plan of each frame
    /// (`RateControlStats::plan`, e.g. `nanocodec --rate-log`); on by
    /// default, as the plan has always been reported. Its spatial
    /// complexity hint is a pass over every 8x8 block that an inter
    /// frame's plan reads only before rate control has seen an inter frame
    /// (`RateController::reads_spatial_hint`): a caller that does not read
    /// `RatePlanTrace::spatial_hint` turns the trace off, and the hint is
    /// then measured only where rate control reads it (the field reads 0
    /// on the other inter frames). The bitstream is the same either way.
    pub fn set_rate_trace(&mut self, on: bool) {
        self.rate_trace = on;
    }

    /// Whether nothing reads the reconstruction of frames no slot keeps:
    /// the caller does not, and no spatial layer predicts from them.
    pub(super) fn unseen_frames(&self) -> bool {
        !self.reconstruction_read && self.spatial.is_none()
    }

    /// The scene view of the last analysed frame of the layer coded last
    /// (`nc_analysis::Scene`): its change against the SOURCE of the frame
    /// in its reference slot, per cell and as the frame scalars. `None`
    /// before the first frame and without an analyzer.
    #[must_use]
    pub fn last_scene(&self) -> Option<Scene<'_>> {
        let analysis = self.layer.analyzer.as_ref().and_then(Analyzer::analysis)?;
        // Scene: the whole view, for a caller's diagnostics and the tests.
        Some(analysis.scene())
    }

    /// The reconstruction of the most recently encoded frame: exactly what a
    /// conforming decoder outputs for it (the visible picture, after any
    /// cropping).
    #[must_use]
    pub fn reconstruction(&self) -> &Picture {
        if let Some(picture) = self.reconstruction_override() {
            return picture;
        }
        let coded = self
            .layer
            .references
            .as_ref()
            .expect("references are present between frames")
            .last();
        match &self.layer.padding {
            Some(padding) => padding.reconstruction(&self.dsp, coded),
            None => coded,
        }
    }

    /// Visible size of the last reconstruction, without copying its pixels.
    #[must_use]
    pub fn reconstruction_size(&self) -> (usize, usize) {
        self.reconstruction_override()
            .map_or((self.layer.width, self.layer.height), |picture| {
                (picture.width(), picture.height())
            })
    }

    pub(super) fn reconstruction_override(&self) -> Option<&Picture> {
        self.spatial
            .as_deref()
            .map(SpatialSession::output_reconstruction)
            .or_else(|| self.backend.output_picture())
            .or(self.switched_recon.as_ref())
    }

    /// Whether [`EncoderConfig::block_log2`] decides any leaf's size. Inter
    /// frames are always planned; key frames code the fixed size only with
    /// the key planner off (`planner.intra_plan` 0, or a transform plan the
    /// backend cannot cost), and a superblock that cannot split (H.264's
    /// macroblock) is that size by construction. Front ends refuse an
    /// explicit block size that would change nothing.
    #[must_use]
    pub fn codes_fixed_block_size(&self) -> bool {
        self.backend.superblock_log2() <= self.backend.min_block_log2()
            || KeyPlanMode::resolve(self.planner_params.intra_plan, &self.backend)
                == KeyPlanMode::Fixed
    }

    /// Enable or update rate control without resetting references or learned rate models.
    /// # Errors
    /// Rejects invalid targets, buffers or actual codec quantizer bounds.
    pub fn set_rate_control(&mut self, config: RateControlConfig) -> Result<(), RateControlError> {
        self.check_quantizer_bounds(&config)?;
        if self.spatial.is_some() {
            self.set_spatial_rate_control(config)?;
        } else {
            self.set_layer_rate_control(config)?;
        }
        self.info.set_rate(Some(config));
        self.send_encoder_info();
        Ok(())
    }

    /// The caller's quantizer bounds must lie in the codec's own range. The
    /// controller's model reaches past it by the extra rate steps
    /// (`quantizer_step_tables`), which are the engine's planning headroom,
    /// not quantizers a caller can name: without this check a bound in that
    /// headroom was accepted and acted as no bound at all.
    pub(super) fn check_quantizer_bounds(
        &self,
        config: &RateControlConfig,
    ) -> Result<(), RateControlError> {
        let model = self.backend.rate_model();
        let native = model.min_quantizer..=model.max_quantizer;
        let outside = |bound: Option<u32>| bound.is_some_and(|q| !native.contains(&q));
        if outside(config.min_quantizer) || outside(config.max_quantizer) {
            return Err(RateControlError(
                "quantizer bound outside the codec's range (QP 0-51 for H.264 and HEVC, \
                 0-63 for VVC; base_q_idx 1-255 for AV1, VP9 and AV2)",
            ));
        }
        Ok(())
    }

    /// [`Encoder::set_rate_control`] of a single-layer stream.
    pub(super) fn set_layer_rate_control(
        &mut self,
        config: RateControlConfig,
    ) -> Result<(), RateControlError> {
        if let Some(controller) = self.layer.rate_control.as_mut() {
            controller.reconfigure(config)?;
        } else {
            let steps = self.rate_steps.clone();
            let model = self.backend.rate_model();
            let headroom = (self.rate_steps.len() - self.quantizer_steps.len()) as u32;
            let model = RateModel {
                max_quantizer: model.max_quantizer + headroom,
                ..model
            };
            let mut controller = RateController::new(
                config,
                model,
                self.nominal_rate,
                u32::try_from(self.key_period()).unwrap_or(u32::MAX),
                self.config.quantizer,
                steps,
                self.layer.width * self.layer.height,
                &RateParams::from_overrides(&self.config.params),
                self.layer.rate_control_ladder,
            )?;
            if let Some(loss_rate) = self.packet_loss_rate {
                controller.set_packet_loss_rate(loss_rate);
            }
            self.layer.rate_control = Some(controller);
        }
        self.backend.set_rate_control_enabled(true);
        Ok(())
    }

    /// Restore fixed-QP operation and its configured keyframe quality boost.
    pub fn disable_rate_control(&mut self) {
        if self.spatial.is_some() {
            self.disable_spatial_rate_control();
        } else {
            self.layer.rate_control = None;
            self.backend.set_rate_control_enabled(false);
        }
        self.info.set_rate(None);
        self.send_encoder_info();
    }

    /// Hand the backend the encoder information message of the settings
    /// now in force, for the next key frame on.
    pub(super) fn send_encoder_info(&mut self) {
        self.backend
            .set_encoder_info(self.info.payload(self.config.quantizer));
        self.backend.set_stream_rate(self.info.stream_rate());
    }

    /// What the frame-level filter searches decided on the committed
    /// single-layer frames, by tool and frame role (`filter_outcome.rs`).
    #[must_use]
    pub fn filter_outcome_stats(&self) -> &FilterOutcomeStats {
        &self.filter_outcomes
    }

    /// Packet feedback and VBV statistics, or `None` in fixed-QP mode.
    #[must_use]
    pub fn rate_control_stats(&self) -> Option<RateControlStats> {
        if let Some(spatial) = self.spatial.as_ref() {
            return spatial.combined_rate_control_stats(&self.layer);
        }
        self.layer.rate_control.as_ref().map(RateController::stats)
    }

    /// Rate control's misprediction verdict over the stream so far (every
    /// spatial layer's together), or `None` in fixed-QP mode: callers
    /// report it loudly and, when it asks (`rate.fail_on_misprediction`),
    /// fail the run.
    #[must_use]
    pub fn rate_misprediction_summary(&self) -> Option<MispredictionSummary> {
        if let Some(spatial) = self.spatial.as_ref() {
            return spatial.combined_misprediction_summary(&self.layer);
        }
        self.layer
            .rate_control
            .as_ref()
            .map(|controller| controller.misprediction_summary().clone())
    }

    /// Code the next frame at `forced` instead of the quantizer rate
    /// control plans for it (`None`: the plan), without re-coding it; the
    /// controller otherwise runs as usual. An oracle for measuring a
    /// quantizer sequence (`nanocodec encode --qp-replay`), not a control:
    /// the target is not held. It applies to the next frame planned under
    /// rate control (single-layer streams), so a caller replaying a
    /// sequence sets it before every input frame.
    pub fn force_next_quantizer(&mut self, forced: Option<ForcedQuantizer>) {
        self.forced_quantizer = forced;
    }

    /// Impose `offsets` (QP units per 8x8 luma cell, raster order) on the
    /// next frame if it is a key, on top of the block AQ terms; `None`
    /// clears it. An oracle for measuring a key's bit allocation
    /// (`key_oracle.rs`, `nanocodec encode --key-offsets`), not a control: a
    /// caller sets it before the frame it is for. Backends without block
    /// quantizers, and maps of another size, ignore it.
    pub fn set_next_key_offsets(&mut self, offsets: Option<Vec<f64>>) {
        self.key_offsets = offsets;
    }

    /// Code `blocks` (16x16 blocks by input frame) as the codec's skip at
    /// its skip vector, whatever the encoder would have decided there
    /// (`forced_skip.rs`). Diagnostic: an oracle for measuring what a skip
    /// costs in the closed loop (`nanocodec encode --forced-skips`), not a
    /// control. Read back which were coded so with
    /// [`Encoder::take_applied_forced_skips`].
    pub fn set_forced_skips(&mut self, blocks: crate::ForcedSkipMap) {
        self.forced_skips = ForcedSkips::new(blocks);
    }

    /// The forced skips the kept codings coded so far, ending that log.
    pub fn take_applied_forced_skips(&mut self) -> Vec<crate::AppliedSkip> {
        self.forced_skips.take_applied()
    }

    /// Record the partition coded in every inter superblock from now on
    /// (`transplant.rs`, `nanocodec encode --partition-record`): an oracle
    /// for measuring a partition guide, not a control. Read it back with
    /// [`Encoder::take_partition_log`].
    pub fn record_partitions(&mut self) {
        self.transplant = Some(Transplant::Record(PartitionLog::default()));
    }

    /// Code `log`'s partitions in place of the plan in the inter superblocks
    /// it holds (`transplant.rs`, `nanocodec encode --partition-replay`): an
    /// oracle for measuring a partition guide, not a control. Those
    /// superblocks skip the RD partition search.
    pub fn replay_partitions(&mut self, log: PartitionLog) {
        self.transplant = Some(Transplant::Replay(log));
    }

    /// The partitions recorded since [`Encoder::record_partitions`], ending
    /// the recording; `None` when not recording.
    pub fn take_partition_log(&mut self) -> Option<PartitionLog> {
        match self.transplant.take() {
            Some(Transplant::Record(log)) => Some(log),
            other => {
                self.transplant = other;
                None
            }
        }
    }

    /// File inter superblock `sb`'s coded `partition` when recording
    /// (`transplant.rs`).
    pub(crate) fn record_partition(&mut self, sb: &Block, partition: &Partition) {
        let frame = self.next_index.saturating_sub(1);
        if let Some(Transplant::Record(log)) = self.transplant.as_mut() {
            log.record(frame, sb, partition);
        }
    }

    /// Whether inter superblocks report their searched partition for the
    /// transplant log.
    pub(crate) fn records_partitions(&self) -> bool {
        matches!(self.transplant, Some(Transplant::Record(_)))
    }

    /// Whether inter superblocks code a transplanted partition, without the
    /// RD partition search.
    pub(crate) fn replays_partitions(&self) -> bool {
        matches!(self.transplant, Some(Transplant::Replay(_)))
    }

    /// The analysis of the last frame the analyzer saw, per 8x8 luma cell:
    /// a diagnostic for the key-frame inheritance oracle (`key_oracle.rs`,
    /// `nanocodec encode --analysis-log`). `None` without an analyzer.
    #[must_use]
    pub fn last_cell_analysis(&self) -> Option<CellAnalysis> {
        self.layer
            .analyzer
            .as_ref()
            .and_then(Analyzer::analysis)
            .map(CellAnalysis::of)
    }

    /// Record decision labels from the next frame on (`labels.rs`): every
    /// superblock's inputs and coded cost, every searched node's candidate
    /// costs. Leaves the stream unchanged; costs encode time.
    ///
    /// # Errors
    ///
    /// A tool overriding a backend parameter the backend cannot change per
    /// superblock (not in [`CodecBackend::SUPERBLOCK_PARAMS`]), or a name no
    /// parameter has.
    pub fn enable_labels(&mut self, config: LabelConfig) -> Result<(), String> {
        let specs = crate::params::engine_specs();
        for tool in &config.tools {
            tool.overrides
                .validate(&[specs.as_slice(), B::PARAM_SPECS].concat())
                .map_err(|e| format!("label tool {}: {e}", tool.name))?;
            let (_, backend) = tool.split();
            if let Some(name) = backend.names().find(|n| !B::SUPERBLOCK_PARAMS.contains(n)) {
                return Err(format!(
                    "label tool {}: {name} cannot change per superblock in this codec",
                    tool.name
                ));
            }
        }
        self.decision_scratch
            .record_intra_trials(config.intra_trials);
        self.labels = Some(Box::new(Labeller::new(config)));
        Ok(())
    }

    /// The labels of the frames coded since the last call (none while the
    /// dump is off).
    pub fn take_labels(&mut self) -> Vec<FrameLabels> {
        self.labels
            .as_mut()
            .map_or_else(Vec::new, |l| std::mem::take(&mut l.done))
    }

    /// Request an intra refresh on the next input frame, without resetting RC history.
    pub fn request_keyframe(&mut self) {
        self.force_keyframe = true;
        if let Some(controller) = self.layer.rate_control.as_mut() {
            controller.note_keyframe_requested();
        }
    }

    /// The transport's packet loss rate, a hint for loss-aware CBR
    /// (`rate.loss_aware=1`, `loss_rate.rs`), clamped to
    /// `0..=`[`MAX_PACKET_LOSS_RATE`](crate::MAX_PACKET_LOSS_RATE). It takes
    /// effect from the next frame and holds across later
    /// [`Self::set_rate_control`] calls; ignored when loss-aware CBR is off.
    pub fn set_packet_loss_rate(&mut self, loss_rate: f32) {
        let rate = f64::from(loss_rate);
        self.packet_loss_rate = Some(rate);
        if let Some(controller) = self.layer.rate_control.as_mut() {
            controller.set_packet_loss_rate(rate);
        }
    }
}
