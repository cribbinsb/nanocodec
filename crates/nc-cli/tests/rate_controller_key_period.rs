//! A mid-stream key period change (`Encoder::set_intra_refresh`, the C
//! API's `nc_encoder_set_intra_refresh`) reaches a plugged controller at
//! once (`RateConfig::key_period`): under the default controller the key
//! loan is repaid over the period in force, with the queue and the loan
//! kept across the change.
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, Decision, Encoder, EncoderConfig, Feedback, FrameParams, FrameRate, IntraRefresh,
    ParamOverrides, RateConfig, RateControl, RateControlConfig, Retry, StreamSignal,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

const WIDTH: usize = 320;
const HEIGHT: usize = 192;
const FRAMES: usize = 48;
/// The inputs before which intra refresh is turned on, then off.
const REFRESH_ON: usize = 6;
const REFRESH_OFF: usize = 30;
/// Frames one refresh sweep takes.
const SWEEP: u32 = 12;
/// The block terms, off: the key period alone moves the stream.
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

/// Each input's packet and the key loan outstanding before it, coded with
/// intra refresh toggled at [`REFRESH_ON`] and [`REFRESH_OFF`] (`toggle`),
/// or never.
fn coded(toggle: bool) -> Vec<(Vec<u8>, f64)> {
    let mut params = ParamOverrides::default();
    for (name, value) in PARITY {
        params.set(name, value);
    }
    let mut encoder = encoder(params);
    let mut rate = RateControlConfig::new(400_000);
    rate.buffer_ms = 500;
    encoder.set_rate_control(rate).unwrap();
    (0..FRAMES)
        .map(|index| {
            if toggle && index == REFRESH_ON {
                let sweep = IntraRefresh { period: SWEEP };
                encoder.set_intra_refresh(Some(sweep)).unwrap();
            }
            if toggle && index == REFRESH_OFF {
                encoder.set_intra_refresh(None).unwrap();
            }
            let loan = encoder.rate_control_stats().unwrap().key_loan_bits;
            (encoder.encode(&frame(index)).data, loan)
        })
        .collect()
}

/// An H.264 encoder with a key every 60 inputs and `params`.
fn encoder(params: ParamOverrides) -> Encoder<nc_h264::H264Backend> {
    let config = EncoderConfig {
        codec: Codec::H264,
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
    };
    Encoder::new(config).unwrap()
}

#[test]
fn intra_refresh_toggled_with_a_key_loan_out_moves_its_repayment() {
    let toggled = coded(true);
    // The change met an outstanding loan, and moved its repayment.
    assert!(
        toggled[REFRESH_ON].1 > 0.,
        "no key loan when refresh turned on"
    );
    let kept = coded(false);
    assert_eq!(
        toggled[..REFRESH_ON],
        kept[..REFRESH_ON],
        "before the change"
    );
    assert_ne!(toggled, kept, "the key period changed nothing");
}

/// Codes every picture at one step and records each picture's hard room
/// (`FrameParams::hard_room_bits`).
struct Rooms(Rc<RefCell<Vec<Option<u64>>>>);

impl RateControl for Rooms {
    fn configure(&mut self, _: &RateConfig) {}

    fn advance(&mut self, _: Duration) {}

    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        /// A fine step: the first key overruns the small buffer.
        const STEP: f64 = 16.;
        self.0.borrow_mut().push(frame.hard_room_bits);
        Decision::code(STEP)
    }

    fn feedback(&mut self, _: Feedback<'_>) -> Option<Retry> {
        None
    }
}

/// The hard room of the first two pictures of a strict 40 kbit/s stream
/// with a 2,000-bit buffer, intra refresh turned on between them
/// (`toggle`) or not.
fn rooms(toggle: bool) -> Vec<Option<u64>> {
    let heard = Rc::new(RefCell::new(Vec::new()));
    let mut rate = RateControlConfig::new(40_000);
    rate.buffer_ms = 50;
    rate.strict_buffer = true;
    let mut encoder = encoder(ParamOverrides::default());
    encoder
        .set_rate_controller(Box::new(Rooms(Rc::clone(&heard))), rate)
        .unwrap();
    encoder.encode(&frame(0));
    if toggle {
        let sweep = IntraRefresh { period: SWEEP };
        encoder.set_intra_refresh(Some(sweep)).unwrap();
    }
    encoder.encode(&frame(1));
    heard.take()
}

/// A key period change leaves the channel alone: bits queued past the
/// buffer by an overrun stay queued, so the next picture's room is the
/// same with or without the change.
#[test]
fn a_key_period_change_keeps_an_overrun_queued() {
    let kept = rooms(false);
    assert!(
        kept[1] < kept[0],
        "the first key did not leave the queue past its drain: {kept:?}"
    );
    assert_eq!(rooms(true), kept);
}
