//! A controller's coding intent through the rate control trait
//! (`rate_control/api.rs` `CodingIntent`): a picture asked to refine a
//! reference is coded with the encoder's refinement tools, the pictures
//! before it are untouched, and the stream decodes. H.264 and AV1 (where
//! the backend's own refinement flag also applies).
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    CodeDecision, Codec, CodecBackend, CodingIntent, Decision, Encoder, EncoderConfig, Feedback,
    FrameParams, FrameRate, ParamOverrides, RateConfig, RateControl, RateControlConfig, Retry,
    StreamSignal,
};
use std::time::Duration;

const WIDTH: usize = 320;
const HEIGHT: usize = 192;
const FRAMES: usize = 4;
/// The picture asked to refine its reference.
const REFINED: u64 = 2;
/// The step every picture is coded at, sample levels.
const STEP: f64 = 6.;

/// Noise-like texture panning one sample a frame and drifting a level a
/// frame: the decisions of every block are sensitive to the lambda.
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let x = x + index;
                let hash = (x * 2_654_435_761 + y * 40_503) >> 9;
                *v = (hash % 160 + 40 + index) as u8;
            }
        }
    }
    picture
}

/// Codes every picture at [`STEP`]; picture [`REFINED`] with `intent`.
struct Probe {
    intent: CodingIntent,
}

impl RateControl for Probe {
    fn configure(&mut self, _config: &RateConfig) {}

    fn advance(&mut self, _elapsed: Duration) {}

    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        Decision::Code(CodeDecision {
            intent: if frame.ids.picture == REFINED {
                self.intent
            } else {
                CodingIntent::Ordinary
            },
            ..CodeDecision::at(STEP)
        })
    }

    fn feedback(&mut self, _event: Feedback<'_>) -> Option<Retry> {
        None
    }
}

fn packets<B: CodecBackend>(codec: Codec, intent: CodingIntent) -> Vec<Vec<u8>> {
    let mut encoder = Encoder::<B>::new(EncoderConfig {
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
        params: ParamOverrides::default(),
    })
    .unwrap();
    encoder
        .set_rate_controller(Box::new(Probe { intent }), RateControlConfig::new(500_000))
        .unwrap();
    (0..FRAMES)
        .map(|index| encoder.encode(&frame(index)).data)
        .collect()
}

/// The pictures before the refined one are byte-identical; the refined one
/// is coded otherwise; every packet decodes.
fn refines<B: CodecBackend>(codec: Codec, decode: impl Fn(&[Vec<u8>]) -> bool) {
    let ordinary = packets::<B>(codec, CodingIntent::Ordinary);
    let refined = packets::<B>(codec, CodingIntent::RefineReference);
    let at = REFINED as usize;
    assert_eq!(ordinary[..at], refined[..at], "{codec:?}");
    assert_ne!(
        ordinary[at], refined[at],
        "{codec:?}: the refinement tools changed nothing"
    );
    assert!(
        decode(&refined),
        "{codec:?}: the refined stream does not decode"
    );
}

#[test]
fn a_refining_picture_takes_the_refinement_tools_on_h264() {
    refines::<nc_h264::H264Backend>(Codec::H264, |packets| {
        let mut decoder = nc_h264::Decoder::new();
        packets.iter().all(|p| decoder.decode(p).is_ok())
    });
}

#[test]
fn a_refining_picture_takes_the_refinement_tools_on_av1() {
    refines::<nc_av1::Av1Backend>(Codec::Av1, |packets| {
        let mut decoder = nc_av1::Decoder::new();
        packets.iter().all(|p| decoder.decode(p).is_ok())
    });
}
