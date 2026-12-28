//! A drop through the rate control trait (`rate_control/api.rs`): the input
//! is analysed before the controller decides, and a dropped one leaves no
//! trace in the analysis later pictures read (`Analyzer::undo_analysis`):
//! the stream after it is the stream of the inputs without it. A droppable
//! picture carries the lookahead of the pictures after it that cannot be
//! dropped (`FrameParams::protected_after`).
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Decision, Encoder, EncoderConfig, Feedback, FrameParams, FrameRate, ParamOverrides, RateConfig,
    RateControl, RateControlConfig, Retry, StreamSignal, StructureChoice, StructureOptions,
    TemporalPattern,
};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

const WIDTH: usize = 128;
const HEIGHT: usize = 96;
const FRAMES: usize = 12;
/// The first input the controller may drop, and the step every picture is
/// coded at.
const DROP_FROM: usize = 3;
const STEP: f64 = 16.;

/// A texture panning `index * 3 / 2` samples and shearing: inputs differ
/// by more than one sample, so a dropped one changes the next's motion
/// seeds if it is not forgotten.
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let x = x + index * 3 / 2 + (index % 3) * y / 16;
                *v = ((x * 13 + y * 7 + (x * y) % 17) % 200 + 20) as u8;
            }
        }
    }
    picture
}

/// Codes every picture at [`STEP`], and drops the first droppable input
/// from `drop_from` on, noting which it was.
struct DropOne {
    asked: usize,
    drop_from: Option<usize>,
    dropped: Arc<Mutex<Option<usize>>>,
}

impl RateControl for DropOne {
    fn configure(&mut self, _: &RateConfig) {}

    fn advance(&mut self, _: Duration) {}

    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        let asked = self.asked;
        self.asked += 1;
        let due = self.drop_from.is_some_and(|from| asked >= from);
        if due && frame.droppable && self.dropped.lock().unwrap().is_none() {
            *self.dropped.lock().unwrap() = Some(asked);
            return Decision::Drop;
        }
        Decision::code(STEP)
    }

    fn feedback(&mut self, _: Feedback<'_>) -> Option<Retry> {
        None
    }
}

/// An H.264 encoder of `layers` temporal layers: a layered stream fixed at
/// its pattern (not adaptive, which would hold this small picture flat).
fn encoder(layers: u8) -> Encoder<nc_h264::H264Backend> {
    encoder_of(layers, layers == 1)
}

fn encoder_of(layers: u8, adaptive: bool) -> Encoder<nc_h264::H264Backend> {
    let mut params = ParamOverrides::default();
    params.set("layers.adaptive", f32::from(u8::from(adaptive)));
    let config = EncoderConfig {
        codec: nc_encoder::Codec::H264,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 30,
        intra_period: 60,
        temporal_layers: layers,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params,
    };
    Encoder::new(config).unwrap()
}

/// The coded pictures of the inputs `inputs`, with the controller dropping
/// one from the `drop_from`th, and which it dropped.
fn coded(inputs: &[usize], drop_from: Option<usize>) -> (Vec<Vec<u8>>, Option<usize>) {
    let mut encoder = encoder(1);
    let mut rate = RateControlConfig::new(500_000);
    rate.frame_drop = true;
    let dropped = Arc::new(Mutex::new(None));
    let control = DropOne {
        asked: 0,
        drop_from,
        dropped: Arc::clone(&dropped),
    };
    encoder
        .set_rate_controller(Box::new(control), rate)
        .unwrap();
    let pictures = inputs
        .iter()
        .map(|&index| encoder.encode(&frame(index)).data)
        .filter(|data| !data.is_empty())
        .collect();
    let dropped = *dropped.lock().unwrap();
    (pictures, dropped)
}

#[test]
fn a_dropped_input_leaves_the_stream_of_the_inputs_without_it() {
    let all: Vec<usize> = (0..FRAMES).collect();
    let (pictures, dropped) = coded(&all, Some(DROP_FROM));
    let dropped = dropped.expect("an input was droppable");
    assert_eq!(pictures.len(), FRAMES - 1);
    let without: Vec<usize> = all.iter().copied().filter(|&i| i != dropped).collect();
    assert_eq!(pictures, coded(&without, None).0, "input {dropped} dropped");
}

/// Codes every picture at [`STEP`], noting each picture's temporal layer,
/// drop permission and lookahead.
struct Lookahead {
    seen: Arc<Mutex<Vec<(u8, bool, u32)>>>,
}

impl RateControl for Lookahead {
    fn configure(&mut self, _: &RateConfig) {}

    fn advance(&mut self, _: Duration) {}

    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        self.seen
            .lock()
            .unwrap()
            .push((frame.temporal, frame.droppable, frame.protected_after));
        Decision::code(STEP)
    }

    fn feedback(&mut self, _: Feedback<'_>) -> Option<Retry> {
        None
    }
}

/// (temporal layer, droppable, protected after) of each picture after the
/// key of a stream of `layers` temporal layers.
fn lookahead(layers: u8) -> Vec<(u8, bool, u32)> {
    let mut encoder = encoder(layers);
    let mut rate = RateControlConfig::new(500_000);
    rate.frame_drop = true;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let control = Lookahead {
        seen: Arc::clone(&seen),
    };
    encoder
        .set_rate_controller(Box::new(control), rate)
        .unwrap();
    for index in 0..5 {
        encoder.encode(&frame(index));
    }
    seen.lock().unwrap()[1..].to_vec()
}

#[test]
fn a_droppable_picture_is_told_the_protected_pictures_after_it() {
    // Flat: every inter picture droppable, none protected after it.
    assert_eq!(lookahead(1), [(0, true, 0); 4]);
    // L1T2: a top picture is followed by a base picture no drop may skip.
    assert_eq!(
        lookahead(2),
        [(1, true, 1), (0, false, 0), (1, true, 1), (0, false, 0)]
    );
}

/// Chooses one L1T3 mini-GOP, then flat ones, and drops the first input that
/// may be dropped in sub-layer 0: the first of the flat ones.
#[derive(Default)]
struct DropAtTheSwitch {
    asked: usize,
    dropped: bool,
}

impl RateControl for DropAtTheSwitch {
    fn configure(&mut self, _: &RateConfig) {}

    fn advance(&mut self, _: Duration) {}

    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        if frame.droppable && frame.temporal == 0 && !self.dropped {
            self.dropped = true;
            return Decision::Drop;
        }
        Decision::code(STEP)
    }

    fn feedback(&mut self, _: Feedback<'_>) -> Option<Retry> {
        None
    }

    fn plan_structure(&mut self, _: &StructureOptions<'_>) -> StructureChoice {
        self.asked += 1;
        StructureChoice::Pattern {
            pattern: if self.asked == 1 {
                TemporalPattern::ThreeLayer
            } else {
                TemporalPattern::Flat
            },
            flat_cadence: None,
        }
    }
}

/// An input dropped where flat mini-GOPs follow layered ones leaves the next
/// input to start them, and the decoder shows what was coded.
#[test]
fn a_drop_at_a_switch_to_flat_keeps_the_new_pattern() {
    let mut encoder = encoder_of(3, true);
    let mut rate = RateControlConfig::new(500_000);
    rate.frame_drop = true;
    encoder
        .set_rate_controller(Box::<DropAtTheSwitch>::default(), rate)
        .unwrap();
    let mut decoder = nc_h264::Decoder::new();
    let mut layers = Vec::new();
    for index in 0..FRAMES {
        let coded = encoder.encode(&frame(index));
        layers.push((!coded.metadata.dropped).then_some(coded.metadata.temporal_layer));
        if !coded.metadata.dropped {
            let shown = decoder.decode(&coded.data).unwrap();
            for plane in PlaneIndex::ALL {
                let recon = encoder.reconstruction().plane(plane);
                let same = shown.plane(plane).view().rows().eq(recon.view().rows());
                assert!(same, "input {index}, {plane:?}");
            }
        }
    }
    let mut expected = vec![Some(0); FRAMES];
    expected[..5].copy_from_slice(&[Some(0), Some(2), Some(1), Some(2), None]);
    assert_eq!(layers, expected);
}
