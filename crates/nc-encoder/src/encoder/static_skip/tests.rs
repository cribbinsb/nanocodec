//! The refined fast path's acceptance (`refined_skip`, which the skip run's
//! `refined_run_offer` asks with no source) and the static evidence it
//! reads, on a stub backend and a real analysis of a still picture (review,
//! 2026-12-04): a codec skip whose vector is not the zero vector, or that
//! the codec does not have here (`skip_vector` `None`), is never taken as
//! a refined copy; and a cell a narrow block coded otherwise is never a
//! still neighbour, whatever else in the cell was copied.

use super::*;
use crate::backend::{BlockDecision, FramePlan};
use crate::config::{Codec, ConfigError, EncoderConfig, FrameRate, StreamSignal};
use crate::params::ParamOverrides;
use crate::static_evidence::{CellSamples, StaticEvidence, StaticRule};
use nc_analysis::{Analyzer, FrameAnalysis, SourceChain};
use nc_common::{PlaneIndex, SourceFetch};

const SIDE: usize = 64;
/// A coarse step: the still picture's cells are refined at it.
const STEP: f32 = 40.0;

/// The stub's light class's dead zones: wider than its regular ones, as a
/// light class with coarser quantizers has.
const LIGHT_DEAD_ZONES: [f32; 2] = [0.5, 0.25];

/// A backend that codes nothing and answers `skip_vector` with `vector`,
/// counting the questions.
#[derive(Debug)]
struct SkipVectorStub {
    vector: Option<Mv>,
    asked: usize,
    /// Whether its light settings class is in use: wider dead zones.
    light: bool,
}

impl CodecBackend for SkipVectorStub {
    type LeafChoices = ();

    crate::test_backend::inert_hooks!(
        families,
        square,
        filters,
        stream,
        frame,
        layout,
        ranking,
        lambda,
        final_stage
    );

    fn coded_bits(&mut self) -> Option<f64> {
        None
    }
    fn predict_at(
        &mut self,
        _: &Block,
        _: Mv,
        _: &Picture,
        _: SkipPlanes,
        _: &mut Picture,
    ) -> bool {
        false
    }
    fn arm_skip(&mut self, _: &Block, _: Mv) -> bool {
        false
    }
    fn takes_static_skips(&self) -> bool {
        true
    }

    fn new(_: &EncoderConfig) -> Result<Self, ConfigError> {
        Ok(Self {
            vector: Some(Mv::ZERO),
            asked: 0,
            light: false,
        })
    }
    fn superblock_log2(&self) -> u8 {
        4
    }
    fn min_block_log2(&self) -> u8 {
        4
    }
    fn begin_frame(&mut self, _: &FramePlan) {}
    fn begin_superblock(&mut self, _: usize, _: usize) {}
    fn write_partition(&mut self, _: &Block, _: bool) {}
    fn encode_block(
        &mut self,
        _: &Block,
        _: &BlockDecision,
        _: &Source<'_>,
        _: Option<&Picture>,
        _: &mut Picture,
    ) {
    }
    fn kept_leaf(&self, _: &Block) -> crate::backend::KeptLeaf {
        crate::backend::KeptLeaf::default()
    }
    fn end_frame(&mut self) -> Vec<u8> {
        Vec::new()
    }
    fn dead_zones(&self) -> Option<[f32; 2]> {
        Some(if self.light {
            LIGHT_DEAD_ZONES
        } else {
            [1.0 / 3.0, 1.0 / 6.0]
        })
    }
    fn use_light_params(&mut self, light: bool) {
        self.light = light;
    }
    fn skip_vector(&mut self, _: &Block, _: usize) -> Option<Mv> {
        self.asked += 1;
        self.vector
    }
}

/// A textured still picture.
fn still_picture() -> Picture {
    let mut picture = Picture::new(SIDE, SIDE, 128).unwrap();
    let mut luma = picture.plane_mut(PlaneIndex::Y).view_mut();
    for y in 0..SIDE {
        for (x, v) in luma.row_mut(y).iter_mut().enumerate() {
            *v = (60 + (x * 7 + y * 13) % 90) as u8;
        }
    }
    picture
}

/// The analysis of the second of two identical pictures (each standing for
/// its own reconstruction): every cell refined, zero vectors, a still
/// camera.
fn still_analysis(picture: &Picture) -> FrameAnalysis {
    let analyzer = Analyzer::new(SIDE, SIDE, nc_dsp::Dsp::new()).unwrap();
    let mut chain = SourceChain::new(analyzer);
    let _ = chain.analyze(picture).unwrap();
    chain.analyze(picture).unwrap().clone()
}

/// An encoder of the stub with the fast path on, its frame state set as a
/// still frame's coding begins under the refined rule.
fn fast_path_encoder(analysis: &FrameAnalysis, picture: &Picture) -> Encoder<SkipVectorStub> {
    let mut params = ParamOverrides::default();
    params.set("decision.refined_skip", 1.0);
    let mut encoder = Encoder::<SkipVectorStub>::new(EncoderConfig {
        codec: Codec::Hevc,
        width: SIDE,
        height: SIDE,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 30,
        intra_period: 60,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params,
    })
    .unwrap();
    encoder.frame_decision_params.refined_skip = 1.0;
    let rule = StaticRule::Refined {
        step: STEP,
        min_log2: 4,
        clean_sad: 0,
    };
    let dsp = nc_dsp::Dsp::new();
    let mut source = SourceFetch::whole(Source::from_picture(picture));
    encoder.static_evidence.begin(
        (SIDE, SIDE),
        (Some(analysis.pre()), analysis.motion()),
        rule,
        CellSamples {
            dsp: &dsp,
            source: &mut source,
            reference: picture,
        },
    );
    encoder
        .early_static
        .begin_frame(Some((analysis.scene(), analysis.residual())), (SIDE, SIDE));
    encoder
}

fn inputs(analysis: &FrameAnalysis) -> FrameInputs<'_> {
    FrameInputs {
        motion: analysis.motion(),
        pre: Some(analysis.pre()),
        still: None,
        secondary_ratio: None,
        on_reference: true,
    }
}

#[test]
fn only_the_codecs_zero_skip_is_a_refined_copy() {
    let picture = still_picture();
    let analysis = still_analysis(&picture);
    let mut encoder = fast_path_encoder(&analysis, &picture);
    assert!(
        encoder.early_static.still_camera,
        "the still picture's camera"
    );
    let frame = inputs(&analysis);
    let source = Source::from_picture(&picture);
    let block = Block::square(16, 16, 4);
    let accepted = |encoder: &mut Encoder<SkipVectorStub>, vector, after_run| {
        encoder.backend.vector = vector;
        encoder.backend.asked = 0;
        let pictures = Some((&source, &picture));
        let skip = encoder.refined_skip(&block, &frame, pictures, after_run, None);
        // The gates before the vector passed: the codec was asked.
        assert_eq!(encoder.backend.asked, 1, "{vector:?} after {after_run}");
        matches!(skip, RefinedOffer::Accepted(_))
    };
    // The control: the codec's skip at the zero vector is taken, alone and
    // as a run member.
    assert!(accepted(&mut encoder, Some(Mv::ZERO), 0));
    assert!(accepted(&mut encoder, Some(Mv::ZERO), 3));
    // No such skip here (another reference, a bi-predicted merge
    // candidate), or a moving one: never a refined copy.
    for after_run in [0, 3] {
        assert!(!accepted(&mut encoder, None, after_run));
        let moving = Mv::from_full_pel(1, 0);
        assert!(!accepted(&mut encoder, Some(moving), after_run));
    }
}

#[test]
fn the_run_path_declines_a_member_without_the_codecs_zero_skip() {
    // The run path asks with no source (`refined_run_offer`): the same
    // gates, the vector asked of the member at its place in the run.
    let picture = still_picture();
    let analysis = still_analysis(&picture);
    let mut encoder = fast_path_encoder(&analysis, &picture);
    let frame = inputs(&analysis);
    let block = Block::square(32, 16, 4);
    for vector in [None, Some(Mv::from_full_pel(0, 1))] {
        encoder.backend.vector = vector;
        encoder.backend.asked = 0;
        let skip = encoder.refined_skip(&block, &frame, None, 2, None);
        assert_eq!(encoder.backend.asked, 1, "{vector:?}: the codec was asked");
        // Declined with the vector the codec gave, for the next offer.
        assert_eq!(
            skip,
            RefinedOffer::Declined {
                vector: SkipVector::Derived(vector)
            }
        );
    }
}

#[test]
fn a_run_member_without_the_codecs_skip_is_never_a_zero_candidate() {
    // The ordinary offer of a run member (not `predictable`: the run emits
    // its skips itself) where the codec has no skip vector, a static block
    // the late test would offer at zero; a leaf there is still offered.
    let picture = still_picture();
    let analysis = still_analysis(&picture);
    let mut encoder = fast_path_encoder(&analysis, &picture);
    encoder.frame_decision_params.static_skip = 1.0;
    let frame = inputs(&analysis);
    let block = Block::square(32, 16, 4);
    encoder.backend.vector = None;
    let none = SkipVector::Derived(None);
    let run = encoder.skip_candidate(&block, &frame, (true, 2, false), none);
    assert!(run.is_none(), "a run member needs the codec's zero skip");
    let leaf = encoder.skip_candidate(&block, &frame, (true, 0, true), none);
    assert!(leaf.is_some(), "a leaf is offered; arm_skip decides");
}

/// The static evidence of the still picture under the refined rule with
/// 4x4 leaves (HEVC, AV1, VVC): narrower than an 8x8 cell.
fn narrow_evidence() -> StaticEvidence {
    let picture = still_picture();
    let analysis = still_analysis(&picture);
    let mut evidence = StaticEvidence::default();
    let rule = StaticRule::Refined {
        step: STEP,
        min_log2: 2,
        clean_sad: 0,
    };
    let dsp = nc_dsp::Dsp::new();
    let mut source = SourceFetch::whole(Source::from_picture(&picture));
    evidence.begin(
        (SIDE, SIDE),
        (Some(analysis.pre()), analysis.motion()),
        rule,
        CellSamples {
            dsp: &dsp,
            source: &mut source,
            reference: &picture,
        },
    );
    evidence
}

#[test]
fn a_cell_coded_otherwise_is_never_a_copy_again_within_the_coding() {
    let mut evidence = narrow_evidence();
    // The control: a cell both of whose 4x8 halves are copies is a still
    // neighbour of the cell right of it.
    evidence.coded((16, 0), (4, 8), true);
    evidence.coded((20, 0), (4, 8), true);
    assert!(evidence.neighbours_still((3, 0), (1, 1)));
    // Coded otherwise, then a copy beside it in the same cell: still Other.
    evidence.coded((0, 0), (4, 8), false);
    evidence.coded((4, 0), (4, 8), true);
    assert!(!evidence.neighbours_still((1, 0), (1, 1)));
    // A copy first, then coded otherwise: Other.
    evidence.coded((0, 16), (4, 4), true);
    evidence.coded((4, 16), (4, 4), false);
    evidence.coded((0, 20), (8, 4), true);
    assert!(!evidence.neighbours_still((1, 2), (1, 1)));
    // A whole-cell copy over a narrow block coded otherwise: still Other.
    evidence.coded((32, 32), (4, 4), false);
    evidence.coded((32, 32), (8, 8), true);
    assert!(!evidence.neighbours_still((5, 4), (1, 1)));
}

#[test]
fn a_discarded_trial_takes_its_narrow_writes_with_it() {
    let mut evidence = narrow_evidence();
    let mark = evidence.mark();
    evidence.coded((0, 0), (4, 8), false);
    evidence.coded((4, 0), (4, 8), true);
    assert!(!evidence.neighbours_still((1, 0), (1, 1)));
    evidence.undo(mark);
    // Pending again at a zero analysis vector: still.
    assert!(evidence.neighbours_still((1, 0), (1, 1)));
    // A kept trial's writes, restored, keep Other.
    evidence.coded((0, 0), (4, 8), false);
    evidence.coded((4, 0), (4, 8), true);
    let mut kept = Vec::new();
    evidence.keep(mark, &mut kept);
    evidence.undo(mark);
    evidence.restore(mark, &kept);
    assert!(!evidence.neighbours_still((1, 0), (1, 1)));
}

#[test]
fn a_refined_copy_counts_for_rate_control_as_a_noise_skip() {
    // Rate control's skip-aware share (`layer.noise_skipped_area`, observed
    // at the frame's end) counts a refined copy where the preset keeps that
    // share (`decision.noise_skip` > 0), as the noise skip it replaces, and
    // not where it does not.
    let picture = still_picture();
    let analysis = still_analysis(&picture);
    let frame = inputs(&analysis);
    let source = Source::from_picture(&picture);
    let block = Block::square(16, 16, 4);
    for (noise_skip, area) in [(0.0, 0), (1.0, block.width() * block.height())] {
        let mut encoder = fast_path_encoder(&analysis, &picture);
        encoder.frame_decision_params.noise_skip = noise_skip;
        encoder.layer.noise_skipped_area = 0;
        let pictures = Some((&source, &picture));
        let RefinedOffer::Accepted(skip) = encoder.refined_skip(&block, &frame, pictures, 0, None)
        else {
            panic!("a refined copy");
        };
        encoder.note_noise_skip(&block, skip);
        assert_eq!(
            encoder.layer.noise_skipped_area, area,
            "noise_skip {noise_skip}"
        );
    }
}

/// The static bounds after a settings class switch are the new class's,
/// in both orders, though the decision scales and the frame quantizer (the
/// cache's keys) are unchanged (correctness review, 2026-12-04, finding 1:
/// a refined decline reached the ordinary test with the other class's
/// bounds).
#[test]
fn a_settings_class_switch_takes_the_new_classs_static_bounds() {
    let picture = still_picture();
    let analysis = still_analysis(&picture);
    let mut encoder = fast_path_encoder(&analysis, &picture);
    for scales in [
        StaticScales {
            sad: [1.0, 1.0],
            frequencies: None,
        },
        StaticScales {
            sad: [1.0, 1.0],
            frequencies: Some(0.5),
        },
    ] {
        for light in [true, false, true] {
            let before = format!("{:?}", encoder.frame_static_bounds(scales));
            encoder.use_light_params(light);
            let cached = format!("{:?}", encoder.frame_static_bounds(scales));
            let fresh = format!("{:?}", encoder.static_bounds(scales));
            assert_eq!(cached, fresh, "light {light}");
            assert_ne!(before, cached, "the classes' bounds differ (light {light})");
        }
        encoder.use_light_params(false);
    }
}
