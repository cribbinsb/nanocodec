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
use crate::static_evidence::{CellSamples, StaticRule};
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

    const COMPOUND: crate::Support = crate::Support::Unsupported("test backend");
    const PRIMARY_PAIR: crate::Support = crate::Support::Unsupported("test backend");
    const CODED_COPIES: crate::Support = crate::Support::Provided;

    crate::test_backend::inert_hooks!(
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
    // The refined fast path runs only on a codec with the neighbour lookup:
    // the stub records no coded blocks, so none is a copy.
    fn coded_zero_copy(&self, _: &Block) -> bool {
        false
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
    fast_path_encoder_on(analysis, picture, picture)
}

/// [`fast_path_encoder`] of a coding of `source` from `picture`.
fn fast_path_encoder_on(
    analysis: &FrameAnalysis,
    source: &Picture,
    picture: &Picture,
) -> Encoder<SkipVectorStub> {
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
    let mut source = SourceFetch::whole(Source::from_picture(source));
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

/// What the refined accept guarantees, and what it does not (review,
/// 2026-12-05): an accepted block is a true copy (the codec's zero-vector
/// skip) and no 4x4 of its residual is over `EARLY_REJECT_SCALE` times the
/// codec's 4x4 bound; a 4x4 between one and that many bounds (a local
/// contrast change, `[+a, 0, 0, -a]` in one row: the ordinary coder may
/// code it) is accepted, one past it is not.
#[test]
fn a_refined_copy_leaves_no_4x4_over_three_bounds_and_may_leave_one_under() {
    let reference = still_picture();
    let block = Block::square(16, 16, 4);
    let probe = fast_path_encoder(&still_analysis(&reference), &reference);
    let bound = probe.static_limits([1.0, 1.0]).expect("the stub's bounds")[0];
    let within = (3 * bound) / 2;
    for (amplitude, accepted) in [(within, true), (within + 1, false)] {
        assert!(2 * amplitude > bound, "between one and three bounds");
        let mut source = reference.clone();
        let mut luma = source.plane_mut(PlaneIndex::Y).view_mut();
        let row = luma.row_mut(20);
        row[20] += amplitude as u8;
        row[23] -= amplitude as u8;
        let analyzer = Analyzer::new(SIDE, SIDE, nc_dsp::Dsp::new()).unwrap();
        let mut chain = SourceChain::new(analyzer);
        let _ = chain.analyze(&reference).unwrap();
        let analysis = chain.analyze(&source).unwrap().clone();
        let mut encoder = fast_path_encoder_on(&analysis, &source, &reference);
        encoder.backend.vector = Some(Mv::ZERO);
        let frame = inputs(&analysis);
        let pictures = Some((&Source::from_picture(&source), &reference));
        let offer = encoder.refined_skip(&block, &frame, pictures, 0, None);
        assert_eq!(
            matches!(offer, RefinedOffer::Accepted(skip) if skip.vector == Mv::ZERO),
            accepted,
            "4x4 SAD {} against the bound {bound}: {offer:?}",
            2 * amplitude
        );
    }
}
