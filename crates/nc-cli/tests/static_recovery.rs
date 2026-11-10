//! Static content recovers from a degraded reference, whatever degraded it.
//!
//! A still region is coded once and then copied; if the picture it was
//! copied from was poor (a starved key, a scene cut, a loss recovery, a
//! rate dip), the copies stay poor unless the encoder notices and refines
//! them. The reuse term of block AQ (`nc-encoder` `reuse.rs`) measures each
//! block's reconstruction error every frame and refines still blocks that
//! are worse than their long-run quality. This test codes a half-static,
//! half-moving picture under CBR, starves one requested key in the middle
//! (as a periodic key on a waterfall did in the browser demo), and checks
//! that the static half returns to the quality of an undisturbed stream
//! (and that without the term it does not).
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
/// The normal target, and the starved one of the requested key.
const TARGET_BPS: u64 = 30_000;
const STARVED_BPS: u64 = 4_000;
/// The requested key coded at the starved target.
const STARVED_KEY: usize = 16;
/// Frames after the starved key by which the static half must have
/// recovered: its blocks were still before the key, so the first frame
/// after it already refines them. Measured (H.264 / AV1, static half
/// PSNR-Y): undisturbed 38.9 / 41.9 dB throughout; starved key 20.3 / 32.1
/// dB, the frames after it 41.6-42.2 / 43.1 dB; without the reuse term
/// 31.9-32.8 / 35.3 dB.
const RECOVERY_FRAMES: usize = 1;
/// Largest shortfall of the recovered static half against the undisturbed
/// stream.
const RECOVERED_DB: f64 = 0.5;
/// Least shortfall that counts as degraded.
const DEGRADED_DB: f64 = 3.;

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

/// Static-half PSNR of every frame; with `starve`, the frame `STARVED_KEY`
/// is a requested key coded at the starved target, the rest at the normal.
fn encode<B: CodecBackend>(codec: Codec, starve: bool, reuse: bool) -> Vec<f64> {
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
    let rate = |target| RateControlConfig::new(target);
    encoder.set_rate_control(rate(TARGET_BPS)).unwrap();
    (0..FRAMES)
        .map(|index| {
            if starve && index == STARVED_KEY {
                encoder.set_rate_control(rate(STARVED_BPS)).unwrap();
                encoder.request_keyframe();
            } else if starve && index == STARVED_KEY + 1 {
                encoder.set_rate_control(rate(TARGET_BPS)).unwrap();
            }
            let source = frame(index);
            encoder.encode(&source);
            static_psnr(&source, encoder.reconstruction())
        })
        .collect()
}

fn check<B: CodecBackend>(codec: Codec) {
    let steady = encode::<B>(codec, false, true);
    let starved = encode::<B>(codec, true, true);
    let stuck = encode::<B>(codec, true, false);
    // The starved key really is degraded...
    assert!(
        starved[STARVED_KEY] < steady[STARVED_KEY] - DEGRADED_DB,
        "{codec:?}: key {:.2} vs {:.2} dB",
        starved[STARVED_KEY],
        steady[STARVED_KEY]
    );
    // ...without the reuse term the copies stay degraded...
    let after = STARVED_KEY + RECOVERY_FRAMES;
    for index in after..FRAMES {
        assert!(
            stuck[index] < steady[index] - DEGRADED_DB,
            "{codec:?} off, frame {index}: {:.2} vs {:.2} dB",
            stuck[index],
            steady[index]
        );
    }
    // ...and with it the static half recovers, and stays recovered.
    for index in after..FRAMES {
        assert!(
            starved[index] > steady[index] - RECOVERED_DB,
            "{codec:?}, frame {index}: {:.2} vs {:.2} dB",
            starved[index],
            steady[index]
        );
    }
}

#[test]
fn h264_static_content_recovers_from_a_starved_key() {
    check::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn av1_static_content_recovers_from_a_starved_key() {
    check::<nc_av1::Av1Backend>(Codec::Av1);
}
