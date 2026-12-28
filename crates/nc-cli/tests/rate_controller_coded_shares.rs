//! The kept picture's skip share and block-data bits through the rate
//! control trait (`KeptStats::coded`), for a
//! size model that prices headers, skipped area and the rest apart: a
//! controller that asks (`Measurements::coded_shares`) gets both on every
//! kept picture, the share within 0..=1 and above 0 on a still scene's
//! inter pictures, the block bits positive and no more than the picture's;
//! one that does not ask gets neither.
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, CodecBackend, Decision, Encoder, EncoderConfig, Feedback, FrameParams, FrameRate,
    Measurements, ParamOverrides, RateConfig, RateControl, RateControlConfig, Retry, StreamSignal,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SIZE: (usize, usize) = (256, 192);
const FRAMES: usize = 8;
/// The step every picture is coded at, sample levels.
const STEP: f64 = 16.;

/// A still gradient: its inter pictures are mostly skipped.
fn frame() -> Picture {
    let mut picture = Picture::new(SIZE.0, SIZE.1, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                *v = (60 + x + y) as u8;
            }
        }
    }
    picture
}

/// One kept picture: its bits, skip share and block-data bits.
type Kept = (u64, Option<f32>, Option<f32>);

/// Codes every picture at [`STEP`] and records what each kept one reports.
struct Probe {
    asks: bool,
    kept: Arc<Mutex<Vec<Kept>>>,
}

impl RateControl for Probe {
    fn configure(&mut self, _config: &RateConfig) {}

    fn advance(&mut self, _elapsed: Duration) {}

    fn compute(&mut self, _frame: &FrameParams<'_>) -> Decision<'_> {
        Decision::code(STEP)
    }

    fn feedback(&mut self, event: Feedback<'_>) -> Option<Retry> {
        if let Feedback::Kept(attempt, stats) = event {
            self.kept.lock().unwrap().push((
                attempt.bits,
                stats.coded.map(|c| c.skip_share),
                stats.coded.map(|c| c.block_bits),
            ));
        }
        None
    }

    fn measurements(&self) -> Measurements {
        Measurements {
            coded_shares: self.asks,
            ..Measurements::default()
        }
    }
}

fn kept<B: CodecBackend>(codec: Codec, asks: bool, layers: u8) -> Vec<Kept> {
    let mut params = ParamOverrides::default();
    if layers > 1 {
        params.set("spatial.layers", f32::from(layers));
    }
    let config = EncoderConfig {
        codec,
        width: SIZE.0,
        height: SIZE.1,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 30,
        intra_period: 60,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params,
    };
    let mut encoder = Encoder::<B>::new(config).unwrap();
    let kept = Arc::new(Mutex::new(Vec::new()));
    let probe = Probe {
        asks,
        kept: Arc::clone(&kept),
    };
    encoder
        .set_rate_controller(Box::new(probe), RateControlConfig::new(500_000))
        .unwrap();
    for _ in 0..FRAMES {
        encoder.encode(&frame());
    }
    std::mem::take(&mut *kept.lock().unwrap())
}

fn coded_shares_reach_a_controller<B: CodecBackend>(codec: Codec) {
    let asked = kept::<B>(codec, true, 1);
    assert_eq!(asked.len(), FRAMES, "{codec:?}");
    for &(bits, share, block_bits) in &asked {
        let (share, block_bits) = share.zip(block_bits).expect("asked for");
        assert!((0. ..=1.).contains(&share), "{codec:?}: {asked:?}");
        assert!(
            block_bits > 0. && block_bits <= bits as f32,
            "{codec:?}: {asked:?}"
        );
    }
    assert!(
        asked[1..].iter().all(|k| k.1.is_some_and(|s| s > 0.5)),
        "{codec:?}: a still scene's inter pictures are mostly skipped: {asked:?}"
    );
    let unasked = kept::<B>(codec, false, 1);
    assert!(
        unasked.iter().all(|k| k.1.is_none() && k.2.is_none()),
        "{codec:?}: {unasked:?}"
    );
    let bits = |kept: &[Kept]| kept.iter().map(|k| k.0).collect::<Vec<_>>();
    assert_eq!(
        bits(&asked),
        bits(&unasked),
        "{codec:?}: asking changed the stream"
    );
}

#[test]
fn coded_shares_reach_a_controller_on_h264() {
    coded_shares_reach_a_controller::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn coded_shares_reach_a_controller_on_hevc() {
    coded_shares_reach_a_controller::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn coded_shares_reach_a_controller_on_av1() {
    coded_shares_reach_a_controller::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn coded_shares_reach_a_controller_on_vp9() {
    coded_shares_reach_a_controller::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

#[test]
fn coded_shares_reach_a_controller_on_vvc() {
    coded_shares_reach_a_controller::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn coded_shares_reach_a_controller_on_av2() {
    coded_shares_reach_a_controller::<nc_av2::Av2Backend>(Codec::Av2);
}

/// Every picture of a spatial unit reports its own (review 2026-12-08: the
/// share was read on the single-layer path only).
#[test]
fn coded_shares_reach_a_controller_on_both_vp9_spatial_layers() {
    let asked = kept::<nc_vp9::Vp9Backend>(Codec::Vp9, true, 2);
    assert_eq!(asked.len(), 2 * FRAMES);
    for &(bits, share, block_bits) in &asked {
        let (share, block_bits) = share.zip(block_bits).expect("asked for");
        assert!((0. ..=1.).contains(&share), "{asked:?}");
        assert!(block_bits > 0. && block_bits <= bits as f32, "{asked:?}");
    }
}
