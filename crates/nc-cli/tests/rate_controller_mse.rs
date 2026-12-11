//! The kept picture's luma MSE through the rate control trait
//! (`rate_control/api.rs` `CodeDecision::picture_mse`): a controller that
//! asks for it is told it on every kept picture later pictures predict from
//! (a disposable picture feeds no model), on H.264 (no in-loop row filter
//! measurement), AV1, HEVC and VVC; one that does not ask is told nothing
//! the encoder did not measure anyway. Asking costs no bits: the stream is
//! byte-identical to the one coded without asking, with no block-quantizer
//! syntax (which HEVC and VVC signal in the picture parameter set, and only
//! a controller that returns block maps sets up), and no kept leaves are
//! collected. The syntax is compared with the engine's own block terms
//! off (`persist.reuse=0`, and VVC's default layer propagation): where a preset plans blocks itself it sets the
//! syntax up whatever the controller declares. The cadence inheritance, which
//! measures the MSE anyway, is off (`structure.inherited_depth=0`).
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    CodeDecision, Codec, CodecBackend, Decision, Encoder, EncoderConfig, Feedback, FrameParams,
    FrameRate, ParamOverrides, RateConfig, RateControl, RateControlConfig, Retry, StreamSignal,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

const WIDTH: usize = 128;
const HEIGHT: usize = 96;
const FRAMES: usize = 8;
/// The step every picture is coded at, sample levels.
const STEP: f64 = 16.;

/// A texture panning one sample a frame.
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let x = x + index;
                *v = ((x * 13 + y * 7 + (x * y) % 17) % 200 + 20) as u8;
            }
        }
    }
    picture
}

/// Each kept picture's `referenced` flag, luma MSE and whether it was
/// handed refreshed cells.
type Kept = Vec<(bool, Option<f64>, bool)>;

/// Codes every picture at [`STEP`] and records each kept picture's
/// `referenced` flag, MSE and refreshed cells.
struct Probe {
    asks: bool,
    maps: bool,
    referenced: bool,
    seen: Rc<RefCell<Kept>>,
}

impl RateControl for Probe {
    fn configure(&mut self, _config: &RateConfig) {}

    fn advance(&mut self, _elapsed: Duration) {}

    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        self.referenced = frame.referenced;
        Decision::Code(CodeDecision {
            picture_mse: self.asks,
            ..CodeDecision::at(STEP)
        })
    }

    fn feedback(&mut self, event: Feedback<'_>) -> Option<Retry> {
        if let Feedback::Kept(_, stats) = event {
            self.seen.borrow_mut().push((
                self.referenced,
                stats.luma_mse,
                stats.refreshed_cells.is_some(),
            ));
        }
        None
    }

    fn returns_block_maps(&self) -> bool {
        self.maps
    }
}

/// The engine's own block terms off, so only the controller's declaration
/// can set block-quantizer syntax up.
fn no_block_terms() -> ParamOverrides {
    let mut params = ParamOverrides::default();
    params.set("persist.reuse", 0.);
    params.set("layers.propagation", 0.);
    // The cadence inheritance measures every kept picture's MSE anyway (on
    // by default in every codec since the uniform cadence, 2026-12-09):
    // off, so an unasked controller is told nothing.
    params.set("structure.inherited_depth", 0.);
    params
}

/// What the probe saw, and the coded stream.
fn kept_mse<B: CodecBackend>(codec: Codec, asks: bool, maps: bool) -> (Kept, Vec<u8>) {
    let config = EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 30,
        intra_period: 60,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params: no_block_terms(),
    };
    let mut encoder = Encoder::<B>::new(config).unwrap();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let probe = Probe {
        asks,
        maps,
        referenced: false,
        seen: Rc::clone(&seen),
    };
    encoder
        .set_rate_controller(Box::new(probe), RateControlConfig::new(500_000))
        .unwrap();
    let mut stream = Vec::new();
    for index in 0..FRAMES {
        stream.extend_from_slice(&encoder.encode(&frame(index)).data);
    }
    let seen = seen.borrow().clone();
    (seen, stream)
}

/// Asking for the MSE gets it on every referenced kept picture, collects
/// no kept leaves, and codes the stream coded without asking.
fn every_picture_reports_it<B: CodecBackend>(codec: Codec) {
    let (seen, stream) = kept_mse::<B>(codec, true, false);
    assert_eq!(seen.len(), FRAMES, "{codec:?}");
    assert!(
        seen.iter()
            .filter(|(referenced, ..)| *referenced)
            .all(|(_, mse, _)| mse.is_some_and(|m| m > 0.)),
        "{codec:?} {seen:?}"
    );
    assert!(seen.iter().all(|(.., leaves)| !leaves), "{codec:?}");
    let (_, unasked) = kept_mse::<B>(codec, false, false);
    assert!(
        stream == unasked,
        "{codec:?}: asking for the MSE moved the stream"
    );
}

/// The comparison above can see block-quantizer syntax: declaring maps
/// (and returning none) sets it up on a codec that signals it per stream.
fn declaring_maps_sets_up_syntax<B: CodecBackend>(codec: Codec) {
    let (_, plain) = kept_mse::<B>(codec, true, false);
    let (_, declared) = kept_mse::<B>(codec, true, true);
    assert!(
        plain != declared,
        "{codec:?}: no block-quantizer syntax seen"
    );
}

#[test]
fn a_controller_asking_for_the_mse_gets_it_on_h264() {
    every_picture_reports_it::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn a_controller_asking_for_the_mse_gets_it_on_av1() {
    every_picture_reports_it::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn a_controller_asking_for_the_mse_gets_it_on_hevc() {
    every_picture_reports_it::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn a_controller_asking_for_the_mse_gets_it_on_vvc() {
    every_picture_reports_it::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn hevc_sets_up_block_quantizers_only_for_a_map_controller() {
    declaring_maps_sets_up_syntax::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn vvc_sets_up_block_quantizers_only_for_a_map_controller() {
    declaring_maps_sets_up_syntax::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn h264_measures_no_mse_unasked() {
    let (seen, _) = kept_mse::<nc_h264::H264Backend>(Codec::H264, false, false);
    assert!(seen.iter().all(|(_, mse, _)| mse.is_none()), "{seen:?}");
}
