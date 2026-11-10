//! Static content recovers from a degraded reference, whatever degraded it.
//!
//! A still region is coded once and then copied; if the picture it was
//! copied from was poor (a starved key, a scene cut, a loss recovery, a
//! rate dip), the copies stay poor unless the encoder notices and refines
//! them. The reuse term of block AQ (`nc-encoder` `reuse.rs`) measures each
//! block's reconstruction error every frame and refines still blocks that
//! are worse than their reuse warrants. This test starves the first key on
//! a half-static, half-moving picture under CBR, then gives the stream its
//! normal rate, and checks that the static half returns to the quality of
//! a stream that never was starved (and that without the term it does not).
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, CodecBackend, Encoder, EncoderConfig, FrameRate, ParamOverrides, RateControlConfig,
    StreamSignal,
};

const WIDTH: usize = 128;
const HEIGHT: usize = 64;
/// Columns of the static half (the moving half starts after it).
const STATIC_WIDTH: usize = 56;
const FRAMES: usize = 40;
/// The normal target, and the starved one of the first (key) frame.
const TARGET_BPS: u64 = 30_000;
const STARVED_BPS: u64 = 4_000;
/// First frame by which the static half must have recovered: a block
/// counts as still after 8 static frames (`still.min_run`), and the first
/// frame after that refines it. Measured (H.264 / AV1, static half PSNR-Y
/// over frames 8-15): steady 42.0 / 41.9 dB, starved 41.8 / 42.0 dB,
/// without the reuse term 31.8 / 37.8 dB.
const RECOVERY_FRAME: usize = 8;
/// Frames over which the static half's PSNR is compared.
const WINDOW: usize = 8;
/// Largest shortfall of the starved stream's static half from the recovery
/// frame on, against the stream that never was starved.
const RECOVERED_DB: f64 = 0.5;
/// Largest shortfall over the last frames: both streams keep refining as
/// the blocks' measured reuse grows, the starved one a step behind (last 8
/// frames: 44.5 vs 45.0 dB H.264, 45.9 vs 46.4 dB AV1).
const TRAILING_DB: f64 = 0.75;

/// Frame `index`: a fixed texture on the left, a texture moving 3 samples
/// per frame on the right (it takes the bits, as a waterfall does).
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                *v = if plane != PlaneIndex::Y {
                    128
                } else if x < WIDTH / 2 {
                    let (xf, yf) = (x as f64, y as f64);
                    (128.
                        + 40. * (xf * 0.7 + yf * 0.3).sin()
                        + 30. * (yf * 1.1).sin() * (xf * 0.45).cos()
                        + ((x * 37 + y * 91) % 23) as f64) as u8
                } else {
                    let moved = x + 3 * index;
                    (128. + 50. * (moved as f64 * 0.5).sin() + ((moved * 53 + y * 17) % 29) as f64)
                        as u8
                };
            }
        }
    }
    picture
}

/// PSNR-Y of the static half of `recon` against `source`.
fn static_psnr(source: &Picture, recon: &Picture) -> f64 {
    let (s, r) = (
        source.plane(PlaneIndex::Y).view(),
        recon.plane(PlaneIndex::Y).view(),
    );
    let sse: u64 = (0..HEIGHT)
        .map(|y| {
            s.row(y)[..STATIC_WIDTH]
                .iter()
                .zip(&r.row(y)[..STATIC_WIDTH])
                .map(|(&a, &b)| u64::from(a.abs_diff(b)).pow(2))
                .sum::<u64>()
        })
        .sum();
    let mse = sse as f64 / (HEIGHT * STATIC_WIDTH) as f64;
    10. * (255. * 255. / mse.max(1e-9)).log10()
}

/// Static-half PSNR of every frame, with the first frame coded at
/// `first_bps` and the rest at the normal target.
fn encode<B: CodecBackend>(codec: Codec, first_bps: u64, reuse: bool) -> Vec<f64> {
    // The rate controller's seed quantizer (the CLI's default).
    let quantizer = if codec == Codec::Av1 { 180 } else { 32 };
    let mut params = ParamOverrides::default();
    params.set("persist.reuse", if reuse { 1. } else { 0. });
    let mut encoder = Encoder::<B>::new(EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 15, den: 1 },
        quantizer,
        intra_period: 1000,
        block_log2: 4,
        key_qp_offset: None,
        temporal_layers: 1,
        signal: StreamSignal::default(),
        params,
    })
    .unwrap();
    encoder
        .set_rate_control(RateControlConfig::new(first_bps))
        .unwrap();
    (0..FRAMES)
        .map(|index| {
            if index == 1 {
                encoder
                    .set_rate_control(RateControlConfig::new(TARGET_BPS))
                    .unwrap();
            }
            let source = frame(index);
            encoder.encode(&source);
            static_psnr(&source, encoder.reconstruction())
        })
        .collect()
}

/// Mean of `psnr` over the `WINDOW` frames from `first`.
fn mean_from(psnr: &[f64], first: usize) -> f64 {
    psnr[first..first + WINDOW].iter().sum::<f64>() / WINDOW as f64
}

fn check<B: CodecBackend>(codec: Codec) {
    let steady = encode::<B>(codec, TARGET_BPS, true);
    let starved = encode::<B>(codec, STARVED_BPS, true);
    let stuck = encode::<B>(codec, STARVED_BPS, false);
    // The starved key really is degraded...
    assert!(
        starved[0] < steady[0] - 5.,
        "{codec:?}: key {:.2} vs {:.2} dB",
        starved[0],
        steady[0]
    );
    // ...without the reuse term the copies stay degraded...
    let at = |psnr: &[f64]| mean_from(psnr, RECOVERY_FRAME);
    assert!(
        at(&stuck) < at(&steady) - 2.,
        "{codec:?}: off {:.2} vs {:.2} dB",
        at(&stuck),
        at(&steady)
    );
    // ...and with it the static half recovers, and stays recovered.
    assert!(
        at(&starved) > at(&steady) - RECOVERED_DB,
        "{codec:?}: {:.2} vs {:.2} dB",
        at(&starved),
        at(&steady)
    );
    let tail = |psnr: &[f64]| mean_from(psnr, FRAMES - WINDOW);
    assert!(
        tail(&starved) > tail(&steady) - TRAILING_DB,
        "{codec:?}: last frames {:.2} vs {:.2} dB",
        tail(&starved),
        tail(&steady)
    );
}

#[test]
fn h264_static_content_recovers_from_a_starved_key() {
    check::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn av1_static_content_recovers_from_a_starved_key() {
    check::<nc_av1::Av1Backend>(Codec::Av1);
}
