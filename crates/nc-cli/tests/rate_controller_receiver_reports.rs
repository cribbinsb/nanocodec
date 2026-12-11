//! Receiver reports through the rate control trait
//! (`RateControl::receiver_report`): what a plugged controller hears of an
//! application's key request, of a lost picture the encoder repairs with a
//! key, and of a repeated loss report; and the default controller's
//! loss-aware CBR (`rate.loss_aware=1`) driven by those reports.
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, Decision, Encoder, EncoderConfig, Feedback, FrameParams, FrameRate, FrameType,
    KeyRequest, ParamOverrides, RateConfig, RateControl, RateControlConfig, ReceiverReport, Retry,
    StreamSignal,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

const WIDTH: usize = 320;
const HEIGHT: usize = 192;
const STEP: f64 = 16.;
/// The block terms, off: the reports alone move the stream.
const PARITY: [(&str, f32); 2] = [("rate.key_aq_qp", 0.), ("rate.base_mc_aq_qp", 0.)];

/// Moving textured content: every rate setting acts on it.
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let (u, w) = (x + 3 * index, y + index);
                *v = ((u * 37 + w * 91 + (u * w) % 23) % 211) as u8;
            }
        }
    }
    picture
}

fn encoder(params: ParamOverrides) -> Encoder<nc_h264::H264Backend> {
    let config = EncoderConfig {
        codec: Codec::H264,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 30,
        intra_period: 300,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params,
    };
    Encoder::new(config).unwrap()
}

/// Codes every picture at [`STEP`] and records the reports it hears.
struct Recorder(Rc<RefCell<Vec<ReceiverReport>>>);

impl RateControl for Recorder {
    fn configure(&mut self, _: &RateConfig) {}

    fn advance(&mut self, _: Duration) {}

    fn compute(&mut self, _: &FrameParams<'_>) -> Decision<'_> {
        Decision::code(STEP)
    }

    fn feedback(&mut self, _: Feedback<'_>) -> Option<Retry> {
        None
    }

    fn receiver_report(&mut self, report: ReceiverReport) {
        self.0.borrow_mut().push(report);
    }
}

/// An encoder under a [`Recorder`] installed after a loss-rate hint, and
/// what it heard.
fn recorded() -> (
    Encoder<nc_h264::H264Backend>,
    Rc<RefCell<Vec<ReceiverReport>>>,
) {
    let mut encoder = encoder(ParamOverrides::default());
    encoder.set_packet_loss_rate(0.25);
    let heard = Rc::new(RefCell::new(Vec::new()));
    encoder
        .set_rate_controller(
            Box::new(Recorder(Rc::clone(&heard))),
            RateControlConfig::new(300_000),
        )
        .unwrap();
    (encoder, heard)
}

/// Whether the next input is coded as a key.
fn next_is_key(encoder: &mut Encoder<nc_h264::H264Backend>, index: usize) -> bool {
    encoder.encode(&frame(index)).metadata.frame_type == FrameType::Key
}

#[test]
fn an_installed_controller_hears_the_loss_rate_given_before_it() {
    let (_, heard) = recorded();
    assert_eq!(*heard.borrow(), [ReceiverReport::PacketLossRate(0.25)]);
}

#[test]
fn an_application_key_request_reaches_the_controller_as_the_receivers() {
    let (mut encoder, heard) = recorded();
    for index in 0..3 {
        encoder.encode(&frame(index));
    }
    heard.borrow_mut().clear();
    encoder.request_keyframe();
    assert_eq!(
        *heard.borrow(),
        [ReceiverReport::KeyRequested(KeyRequest::Receiver)]
    );
    assert!(next_is_key(&mut encoder, 3));
}

#[test]
fn a_lost_picture_repaired_by_a_key_is_a_loss_then_a_repair_not_a_request() {
    let (mut encoder, heard) = recorded();
    for index in 0..4 {
        encoder.encode(&frame(index));
    }
    heard.borrow_mut().clear();
    encoder.acknowledge(1);
    encoder.report_loss(2);
    assert_eq!(
        *heard.borrow(),
        [
            ReceiverReport::Acknowledged { picture: 1 },
            ReceiverReport::Lost { picture: 2 },
            ReceiverReport::KeyRequested(KeyRequest::LossRepair),
        ]
    );
    assert!(next_is_key(&mut encoder, 4));
}

#[test]
fn a_repeated_loss_report_after_the_repair_is_a_loss_alone() {
    let (mut encoder, heard) = recorded();
    for index in 0..4 {
        encoder.encode(&frame(index));
    }
    encoder.report_loss(2);
    assert!(next_is_key(&mut encoder, 4));
    heard.borrow_mut().clear();
    // The receiver repeats its report while its picture stays frozen: the
    // key already repairs it.
    encoder.report_loss(2);
    assert_eq!(*heard.borrow(), [ReceiverReport::Lost { picture: 2 }]);
    assert!(!next_is_key(&mut encoder, 5));
}

/// What the application does before input `index`, as a receiver behind a
/// lossy link would make it.
fn report_before(encoder: &mut Encoder<nc_h264::H264Backend>, index: usize) {
    /// The pictures reported lost (each a referenced one, so repaired by a
    /// key), the first reported twice; the input before which the
    /// application asks for a key; the input from which the hint rises.
    const LOST: [usize; 2] = [12, 30];
    const REPEATED_AT: usize = 18;
    const REQUEST_AT: usize = 24;
    const HINT_AT: usize = 36;
    // Feedback arrives a round trip late: about two pictures.
    let Some(reported) = index.checked_sub(2) else {
        return;
    };
    if LOST.contains(&reported) {
        encoder.report_loss(reported as u64);
    } else {
        encoder.acknowledge(reported as u64);
    }
    if index == REPEATED_AT {
        encoder.report_loss(LOST[0] as u64);
    }
    if index == REQUEST_AT {
        encoder.request_keyframe();
    }
    if index == HINT_AT {
        encoder.set_packet_loss_rate(0.2);
    }
}

/// The packets of a 48-input loss-aware session, with the loss-rate hint
/// given before rate control is set (`None`: no hint and no reports).
fn session(hint: Option<f32>) -> Vec<Vec<u8>> {
    const INPUTS: usize = 48;
    let mut params = ParamOverrides::default();
    params.set("rate.loss_aware", 1.);
    for (name, value) in PARITY {
        params.set(name, value);
    }
    let mut encoder = encoder(params);
    if let Some(rate) = hint {
        encoder.set_packet_loss_rate(rate);
    }
    let mut rate = RateControlConfig::new(600_000);
    rate.buffer_ms = 500;
    encoder.set_rate_control(rate).unwrap();
    (0..INPUTS)
        .map(|index| {
            if hint.is_some() {
                report_before(&mut encoder, index);
            }
            encoder.encode(&frame(index)).data
        })
        .collect()
}

#[test]
fn receiver_reports_reach_loss_aware_cbr() {
    const HINT: f32 = 0.1;
    // The reports act: the session is not the stream without them.
    assert_ne!(
        session(Some(HINT)),
        session(None),
        "the reports changed nothing"
    );
}

/// The packets of a loss-aware stream whose rate control starts after [`LATE_START`] fixed-QP inputs, with a key requested every
/// four inputs and each coded picture acknowledged by its frame index
/// (`acknowledged`), or none.
fn late_session(acknowledged: bool) -> Vec<Vec<u8>> {
    const LATE_START: usize = 20;
    const INPUTS: usize = 20;
    const REQUEST_EVERY: usize = 4;
    let mut params = ParamOverrides::default();
    params.set("rate.loss_aware", 1.);
    for (name, value) in PARITY {
        params.set(name, value);
    }
    let mut encoder = encoder(params);
    for index in 0..LATE_START {
        encoder.encode(&frame(index));
    }
    let mut rate = RateControlConfig::new(900_000);
    rate.buffer_ms = 500;
    encoder.set_rate_control(rate).unwrap();
    (0..INPUTS)
        .map(|index| {
            if index % REQUEST_EVERY == 0 {
                encoder.request_keyframe();
            }
            let coded = encoder.encode(&frame(LATE_START + index));
            if acknowledged {
                encoder.acknowledge(coded.metadata.index);
            }
            coded.data
        })
        .collect()
}

/// Rate control started mid-stream: the application's frame indices name
/// the pictures the controller recorded as sent.
#[test]
fn reports_resolve_by_frame_index_when_rate_control_starts_late() {
    // The acknowledgements act: the stream is not the one without them.
    assert_ne!(
        late_session(true),
        late_session(false),
        "the reports changed nothing"
    );
}
