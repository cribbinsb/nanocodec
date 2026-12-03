//! Frames not coded normally: held frames (`hold.rs`), frames rate control
//! drops, and repeat frames coded as a copy of their reference.

use super::picture_coding::superblock_source;
use super::recon_analysis::{hold_compares_sads, slot_pictures};
use super::{CodingPictures, EncodedFrame, Encoder, FrameInputs, FrameMetadata, FramePictures};
use crate::backend::{CodecBackend, FramePlan, FrameType};
use crate::feedback::ReferencedFrames;
use crate::ltr::LongTermReference;
use crate::mv::Mv;
use crate::partition::Block;
use crate::row_filter::FilterPass;
use crate::still_skip::StaticSkipTest;
use crate::structure::FrameReferences;
use crate::timeline::FrameTime;
use nc_common::{Picture, PlaneView, PlaneViewMut, RawFrame, Source, SourceFetch};

impl<B: CodecBackend> Encoder<B> {
    /// Whether the next input, written into the analyzer's buffer, is held
    /// (`hold.rs`). Never the first frame, a requested key frame or a loss
    /// recovery, which the receiver needs.
    pub(super) fn hold_due(&mut self, raw: Option<RawFrame<'_>>) -> bool {
        let waiting = self.force_keyframe
            || self
                .ltr
                .as_ref()
                .is_some_and(LongTermReference::recovery_pending);
        if self.hold.is_none() || waiting || self.next_index == 0 {
            return false;
        }
        let planned = self.structure.peek(self.next_index, false);
        let link = planned.link();
        let steps = (
            self.reuse_sample_step(),
            self.sample_step(self.layer.last_quantizer),
        );
        let mut analyzer = self.layer.analyzer.take();
        if let Some(a) = analyzer.as_mut() {
            // The search settings of the frame's expected role, so its
            // pre-analysis builds the half-resolution level only when its
            // search will read it (`Analyzer::pre_analyze_next`); the frame's
            // own analysis applies its final role.
            self.apply_search_role(a, self.next_index, &planned, false);
        }
        self.layer.analyzer = analyzer;
        let dsp = self.dsp;
        let (width, height) = (self.layer.width, self.layer.height);
        let mut buffers = std::mem::take(&mut self.source_buffers);
        let (Some(hold), Some(analyzer)) = (self.hold.as_mut(), self.layer.analyzer.as_mut())
        else {
            self.source_buffers = buffers;
            return false;
        };
        if analyzer.analysis().is_none() {
            self.source_buffers = buffers;
            return false;
        }
        // The frame's analysis reuses this pre-analysis if it is coded,
        // measuring on (its search behind it) from where the repeat test
        // stopped: at the first changed block, nearly always in the first
        // rows of a coded frame.
        let referenced = hold_compares_sads(analyzer, link);
        let may_repeat = hold.may_repeat(steps);
        let refs = slot_pictures(self.layer.references.as_ref());
        let repeat = match raw {
            Some(frame) => {
                let deinterleave =
                    move |uv: &PlaneView<'_>,
                          u: &mut PlaneViewMut<'_>,
                          v: &mut PlaneViewMut<'_>| {
                        dsp.deinterleave_uv(uv, u, v);
                    };
                let analysis_size = (width.next_multiple_of(64), height.next_multiple_of(64));
                let mut fetch = SourceFetch::new(frame, analysis_size, &mut buffers, &deinterleave);
                analyzer.pre_analyze_source_while(&mut fetch, link, &refs, |next, last, rows| {
                    may_repeat
                        && last.is_some_and(|pre| {
                            hold.rows_repeat(next, (pre, referenced), steps.0, rows)
                        })
                })
            }
            None => analyzer.pre_analyze_next_while(link, &refs, |next, last, rows| {
                may_repeat
                    && last
                        .is_some_and(|pre| hold.rows_repeat(next, (pre, referenced), steps.0, rows))
            }),
        } && (referenced || analyzer.next_repeats_last());
        self.source_buffers = buffers;
        let fullness = self
            .layer
            .rate_control
            .as_ref()
            .map(|rc| rc.stats().buffer_fullness);
        let held = hold.holds(repeat);
        held && !hold.refine_instead(fullness)
    }

    /// Hold the last picture instead of coding a frame: only time passes,
    /// which rate control accounts as an interval without bits.
    pub(super) fn hold_frame(&mut self, timestamp_us: Option<i64>) -> EncodedFrame {
        let time = self.timeline.next(timestamp_us);
        if let Some(controller) = self.layer.rate_control.as_mut() {
            controller.set_frame_interval(time.interval);
            controller.hold_frame();
        }
        EncodedFrame {
            data: Vec::new(),
            metadata: FrameMetadata {
                index: self.next_index,
                frame_type: FrameType::Inter,
                temporal_layer: 0,
                timestamp_us: time.timestamp_us,
                dropped: false,
                held: true,
                quantizer: 0,
                references: ReferencedFrames::NONE,
            },
            layers: Vec::new(),
        }
    }

    /// Whether rate control drops the next frame (see
    /// [`RateControlConfig::frame_drop`]). Key frames, periodic or
    /// requested, are never dropped, nor are frames other frames reference.
    pub(super) fn drop_due(&self, index: u64) -> bool {
        let inter = self.backend.supports_inter()
            && !self.force_keyframe
            && !self.periodic_key(index)
            && !self.ltr.as_ref().is_some_and(|l| l.protects(index));
        let protected = self.structure.protected_after_next();
        inter
            && self.structure.next_is_droppable()
            && self
                .layer
                .rate_control
                .as_ref()
                .is_some_and(|rc| rc.should_drop(protected))
    }

    /// Skip frame `index`: nothing is coded and no reference, analysis or
    /// backend state changes. A flat chain's next frame takes the same
    /// index (frame numbers and POCs stay contiguous); in a layered
    /// structure the dropped top-layer frame keeps its place, so the
    /// pattern continues unchanged.
    pub(super) fn drop_frame(&mut self, index: u64, time: FrameTime) -> EncodedFrame {
        if let Some(controller) = self.layer.rate_control.as_mut() {
            controller.drop_frame();
        }
        // A layered mini-GOP keeps the dropped frame's place; a flat chain
        // gives its index to the next frame.
        let layer = match self.structure.drop_next() {
            Some(layer) => {
                self.next_index += 1;
                layer
            }
            None => 0,
        };
        EncodedFrame {
            data: Vec::new(),
            metadata: FrameMetadata {
                index,
                frame_type: FrameType::Inter,
                temporal_layer: layer,
                timestamp_us: time.timestamp_us,
                dropped: true,
                held: false,
                quantizer: 0,
                references: ReferencedFrames::NONE,
            },
            layers: Vec::new(),
        }
    }

    /// The plan of repeat frame `index` (`hold.rs` "Repeat frames"): at the
    /// last coded frame's quantizer, which only its headers carry, without
    /// asking rate control for one (its bits are charged after coding,
    /// [`RateController::repeat_frame`]).
    pub(super) fn repeat_plan(&self, index: u64, references: FrameReferences) -> FramePlan {
        FramePlan {
            index,
            frame_type: FrameType::Inter,
            quantizer: self.frame_quantizer,
            references,
            lambda_scale: 1.,
            block_qp: false,
        }
    }

    /// Code repeat frame `plan` (`hold.rs` "Repeat frames"): every leaf at
    /// the largest size the picture allows, each the backend's skip at the
    /// zero vector ([`StaticSkipTest::repeat`]); a leaf the backend declines
    /// is decided as usual. Never stopped or re-coded.
    pub(super) fn code_repeat_picture(
        &mut self,
        plan: &FramePlan,
        pictures: CodingPictures<'_, '_>,
        inter: Option<&FrameInputs<'_>>,
    ) -> Vec<u8> {
        let CodingPictures {
            source,
            reference,
            secondary,
            recon,
        } = pictures;
        self.replay.begin_coding((false, false), 0);
        self.begin_coding(plan, false);
        let sb_log2 = self.backend.superblock_log2();
        let sb = 1usize << sb_log2;
        let reference_error = self.reference_error_pass(plan);
        // The engine measures nothing of a held frame's picture.
        let picture = self.picture_use(plan.references.refresh.is_empty(), false);
        let mut filter = FilterPass::new(
            &mut self.backend,
            plan,
            self.layer.coded_height,
            (picture, None, reference_error),
        );
        let reach = self.superblock_reach();
        // As `code_picture`: the whole input once where every fetch is it.
        let every_fetch = source.every_fetch();
        for y in (0..self.layer.coded_height).step_by(sb) {
            for x in (0..self.layer.coded_width).step_by(sb) {
                self.backend.begin_superblock(x, y);
                let node = Block::square(x, y, sb_log2);
                let fetched;
                let superblock = if let Some(whole) = &every_fetch {
                    whole
                } else {
                    fetched = superblock_source(&mut *source, &node, reach);
                    &fetched
                };
                let pictures = FramePictures {
                    source: superblock,
                    reference,
                    secondary,
                    recon: &mut *recon,
                };
                self.code_node(node, None, pictures, inter);
            }
            filter.row_coded((&mut self.backend, &self.dsp), (source, recon), y);
        }
        let measured = filter.finish((&mut self.backend, &self.dsp), source, recon);
        self.coded_luma_mse = measured.luma_mse;
        self.reference_errors.coded(measured.reference_error);
        self.backend.end_frame()
    }

    /// Code leaf `node` of a repeat frame as the backend's skip at the zero
    /// vector ([`StaticSkipTest::repeat`]), unless the backend declines.
    pub(super) fn code_repeat_leaf(
        &mut self,
        node: &Block,
        (source, reference): (&Source<'_>, &Picture),
        recon: &mut Picture,
    ) -> bool {
        let repeat = StaticSkipTest {
            repeat: true,
            limits: self.late_static_limits(),
            ..StaticSkipTest::default()
        };
        let accepted = self
            .offer_static_skip(node, (source, reference), recon, repeat)
            .is_some();
        if accepted {
            self.code_static_skip(node, Mv::ZERO, (source, reference), recon);
        }
        accepted
    }
}
