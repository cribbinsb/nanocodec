//! In-frame steering under a plugged controller (`encoder/plugged_steering.rs`,
//! `rate_control/api.rs` module doc): on AV1, where it is on by default, a
//! picture that comes in far over its forecast is steered coarser while it
//! is coded and lands inside the decision's `max_bits` in one coding, where
//! with steering off it overruns and is re-coded; the kept coding reports
//! the steered leaves as realised offsets although the controller sent no
//! map. And the default controller steers with steering as its only block
//! tool.
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    CodeDecision, Codec, Decision, Encoder, EncoderConfig, Feedback, FrameKind, FrameParams,
    FrameRate, ParamOverrides, RateConfig, RateControl, RateControlConfig, Retry, StreamSignal,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// 16 x 4 superblocks of 64: enough watched units to be steered.
const WIDTH: usize = 1024;
const HEIGHT: usize = 256;
/// The step every picture is coded at, sample levels: fine, so the inter
/// picture costs many bits.
const STEP: f64 = 4.;
/// The over-forecast picture's room, as a share of its size unsteered:
/// within what steering's correction band (`rate.in_frame_correct_qp`,
/// proactive steering being on for AV1) can take off a picture.
const ROOM_SHARE: f64 = 0.95;
/// Its forecast, as a share of its room: an under-prediction steering paces
/// against, high enough for the picture to be watched.
const FORECAST_SHARE: f64 = 0.6;

/// Detailed texture that changes everywhere from one picture to the next.
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let n = (x * 7919 + y * 104_729 + index * 15_485_863) as u32;
                let hash = n.wrapping_mul(2_654_435_761).rotate_left(13);
                *v = (hash % 200 + 28) as u8;
            }
        }
    }
    picture
}

/// What the controller heard about the inter picture.
#[derive(Debug, Default, Clone)]
struct Heard {
    trials: usize,
    kept_bits: u64,
    effective_step: f64,
    realised_leaves: usize,
    /// The bits and `Attempt::steered` of each kept inter picture, in order.
    kept: Vec<(u64, bool)>,
}

/// Codes every picture at [`STEP`] with no map; gives the inter picture
/// `room` and a forecast of [`FORECAST_SHARE`] of it, and asks a re-code of
/// any trial at twice the step.
struct OverForecast {
    room: Option<f64>,
    heard: Arc<Mutex<Heard>>,
    inter: bool,
}

impl RateControl for OverForecast {
    fn configure(&mut self, _config: &RateConfig) {}

    fn advance(&mut self, _elapsed: Duration) {}

    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        self.inter = frame.kind == FrameKind::Inter;
        let room = self.room.filter(|_| self.inter);
        Decision::Code(CodeDecision {
            max_bits: room,
            forecast_bits: room.map(|room| room * FORECAST_SHARE),
            ..CodeDecision::at(STEP)
        })
    }

    fn feedback(&mut self, event: Feedback<'_>) -> Option<Retry> {
        if !self.inter {
            return None;
        }
        let mut heard = self.heard.lock().unwrap();
        match event {
            Feedback::Trial(attempt) => {
                heard.trials += 1;
                Some(Retry {
                    step: attempt.step * 2.,
                    forecast_bits: None,
                })
            }
            Feedback::Kept(attempt, stats) => {
                heard.kept_bits = attempt.bits;
                heard.effective_step = attempt.effective_step;
                heard.realised_leaves = stats.realised_offsets.map_or(0, |r| r.leaves.len());
                heard.kept.push((attempt.bits, attempt.steered));
                None
            }
        }
    }

    fn returns_block_maps(&self) -> bool {
        true
    }
}

/// What the controller heard of the stream's first inter picture, given
/// `room`.
fn code(room: Option<f64>) -> Heard {
    let (mut encoder, heard) = steering_encoder(room, ParamOverrides::default());
    for index in 0..2 {
        encoder.encode(&frame(index));
    }
    std::mem::take(&mut *heard.lock().unwrap())
}

/// An AV1 encoder with `params` under [`OverForecast`] with `room`, and what
/// its controller hears.
fn steering_encoder(
    room: Option<f64>,
    params: ParamOverrides,
) -> (Encoder<nc_av1::Av1Backend>, Arc<Mutex<Heard>>) {
    let mut encoder = Encoder::<nc_av1::Av1Backend>::new(EncoderConfig {
        codec: Codec::Av1,
        width: WIDTH,
        height: HEIGHT,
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
    let heard = Arc::new(Mutex::new(Heard::default()));
    let control = OverForecast {
        room,
        heard: Arc::clone(&heard),
        inter: false,
    };
    encoder
        .set_rate_controller(Box::new(control), RateControlConfig::new(500_000))
        .unwrap();
    (encoder, heard)
}

#[test]
fn a_plugged_controllers_over_forecast_picture_is_steered_inside_its_room() {
    // Unbounded, the picture takes more than the room given below.
    let unbounded = code(None);
    let room = unbounded.kept_bits as f64 * ROOM_SHARE;

    let steered = code(Some(room));
    assert_eq!(steered.trials, 0, "steered: re-coded ({steered:?})");
    assert!(
        steered.kept_bits as f64 <= room,
        "steered: over its room {room} ({steered:?})"
    );
    assert!(
        steered.realised_leaves > 0 && steered.effective_step > STEP,
        "steered: its coarser leaves not reported ({steered:?})"
    );
}

/// What the controller heard of the inputs 0, 0, 1, 1 given `room`, held
/// inputs coded as repeats, and whether the last
/// was coded as a repeat: the first picture given twice makes the second
/// repeat recur, so it is held (`hold.recur_frames`) and coded as a repeat
/// (`hold.code_skip`; no spare-budget refinement, `hold.refine_fullness`).
fn code_with_repeat(room: Option<f64>) -> (Heard, bool) {
    let mut params = ParamOverrides::default();
    params.set("hold.code_skip", 1.);
    params.set("hold.refine_fullness", 0.);
    // Steering paces the steered picture evenly, not by the bits of the
    // near-empty repeat before it.
    params.set("rate.in_frame_history", 0.);
    let (mut encoder, heard) = steering_encoder(room, params);
    let mut repeat = false;
    for (input, index) in [0, 0, 1, 1].into_iter().enumerate() {
        repeat = encoder
            .encode_at(&frame(index), input as i64 * FRAME_US)
            .metadata
            .repeat;
    }
    (std::mem::take(&mut *heard.lock().unwrap()), repeat)
}

/// A steered picture followed by a coded repeat of it: the repeat bypasses
/// steering (`code_repeat_picture`), and its kept feedback says it was not
/// steered (before, it read the steered picture's flag).
#[test]
fn a_coded_repeat_after_a_steered_picture_is_reported_unsteered() {
    let (unbounded, _) = code_with_repeat(None);
    let room = unbounded.kept[1].0 as f64 * ROOM_SHARE;
    let (heard, repeat) = code_with_repeat(Some(room));
    assert!(repeat, "the recurring repeat is coded as a repeat");
    let steered: Vec<bool> = heard.kept.iter().map(|&(_, steered)| steered).collect();
    assert_eq!(steered[1..], [true, false], "{heard:?}");
}

/// The capture interval at 30 fps.
const FRAME_US: i64 = 33_333;

/// A target the textured pictures overrun under a strict buffer: pictures
/// come in over their forecast and are steered.
const TIGHT_BPS: u64 = 400_000;
/// One second of buffer.
const TIGHT_BUFFER_MS: u32 = 1000;
/// Enough pictures for several to be steered.
const STEERED_FRAMES: usize = 12;

/// The packets of the textured clip under the default controller, with
/// every map-producing block term off and steering aiming at `aim` of the
/// room.
fn packets(aim: f32) -> Vec<Vec<u8>> {
    let mut params = ParamOverrides::default();
    params.set("rate.in_frame_aim", aim);
    for off in ["persist.reuse", "layers.propagation", "rate.aq_strength"] {
        params.set(off, 0.);
    }
    let mut encoder = Encoder::<nc_av1::Av1Backend>::new(EncoderConfig {
        codec: Codec::Av1,
        width: WIDTH,
        height: HEIGHT,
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
    encoder
        .set_rate_control(RateControlConfig {
            buffer_ms: TIGHT_BUFFER_MS,
            strict_buffer: true,
            ..RateControlConfig::new(TIGHT_BPS)
        })
        .unwrap();
    (0..STEERED_FRAMES)
        .map(|index| encoder.encode(&frame(index)).data)
        .collect()
}

#[test]
fn the_default_controller_steers_with_no_map_term_on() {
    // Steering acts on this clip (where it aims changes the stream):
    // the controller's declaration of block-quantizer syntax must not
    // depend on a map-producing term being on.
    assert_ne!(packets(0.9), packets(0.5), "steering changed nothing");
}
