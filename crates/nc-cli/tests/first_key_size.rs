//! The stream's first key stays within its cap in every codec: at most
//! `rate.key_cap_frames_first` mean frames of budget (12 in the engine
//! default, the R2 setup of docs/handoff/key-frame-size.md, items 8 and 16),
//! under the benchmark's CBR conditions (1 s buffer, peak = target, strict
//! buffer), on a picture whose uncapped key would be many times larger.
//!
//! Why a test: the first key is the owner's first key-size concern ("it can't
//! be too big"), and it has grown silently before (11-29: the replay dropped
//! the cap on most rungs, keys grew 30-60 %; 2026-12-09: the cap sized only
//! the key's plan, and a forecast miss was kept up to the whole buffer, 20-27
//! mean frames on this picture in every codec). The rate controller codes a
//! first key past its cap times 1.3 again (`frame_plan.rs`,
//! `first_key_bound`), so the bound here is the cap times [`BOUND_SLACK`];
//! a picture whose first coding crosses that bound is coded once more.

use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, CodecBackend, Encoder, EncoderConfig, FrameRate, ParamOverrides, RateControlConfig,
    StreamSignal,
};

const WIDTH: usize = 384;
const HEIGHT: usize = 256;
const FPS: u64 = 30;
const TARGET_BPS: u64 = 250_000;
/// The engine default first-key cap in mean frames (`rate.key_cap_frames_first`).
const DEFAULT_CAP_FRAMES: f64 = 12.;
/// A tighter cap, to show the cap is what sizes the key.
const TIGHT_CAP_FRAMES: f32 = 6.;
/// How far past its cap a key may land: the controller's re-code bound
/// (`FIRST_KEY_BOUND_SLACK`). It was 1.4 when the test came in, room for a
/// re-code that ends past the bound (1.3 is the threshold for coding again;
/// a coding at the quantizer limit or the retry budget is kept whatever its
/// size). No codec's kept key comes near that here, so the test holds the
/// bound itself (review of stack v3).
const BOUND_SLACK: f64 = 1.3;

/// Pseudo-random texture over a gradient: every block costs bits at any
/// fine quantizer, so an uncapped first key is far past the cap.
fn noise_picture() -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    let mut state: u32 = 0x9e37_79b9;
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                // xorshift32: a fixed, dependency-free noise source.
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                let noise = (state >> 26) as usize; // 0..63
                *v = ((x + y) % 128 + 32 + noise) as u8;
            }
        }
    }
    picture
}

/// [`noise_picture`] with its upper half flat: in-frame steering, which codes
/// rows in order, meets the cost only once most of the plan is spent, so the
/// first coding of its key crosses the bound in every codec (first codings
/// 149-202 kbit against 130 kbit, second codings 110-121 kbit, measured on
/// stack v3).
fn lower_half_noise_picture() -> Picture {
    let mut picture = noise_picture();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() / 2 {
            view.row_mut(y).fill(FLAT_SAMPLE);
        }
    }
    picture
}

/// The sample value of [`lower_half_noise_picture`]'s flat half.
const FLAT_SAMPLE: u8 = 100;

/// The first key's size in bits for `codec`'s Default with `params` on top,
/// under the benchmark's CBR conditions.
fn first_key_bits<B: CodecBackend>(codec: Codec, params: &[(&str, f32)]) -> f64 {
    first_key::<B>(codec, params, &noise_picture()).0
}

/// [`first_key_bits`] of `picture`, and the bits of each of its codings in
/// order (the kept one last), from the rate trace.
fn first_key<B: CodecBackend>(
    codec: Codec,
    params: &[(&str, f32)],
    picture: &Picture,
) -> (f64, Vec<u64>) {
    let mut overrides = ParamOverrides::default();
    for &(name, value) in params {
        overrides.set(name, value);
    }
    let mut encoder = Encoder::<B>::new(EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate {
            num: FPS as u32,
            den: 1,
        },
        quantizer: match codec {
            Codec::Av1 | Codec::Vp9 | Codec::Av2 => 140,
            _ => 32,
        },
        intra_period: 150,
        block_log2: match codec {
            Codec::Av2 => 3,
            Codec::Vvc => 5,
            _ => 4,
        },
        key_qp_offset: None,
        temporal_layers: 1,
        signal: StreamSignal::default(),
        params: overrides,
    })
    .unwrap();
    encoder
        .set_rate_control(RateControlConfig {
            peak_bps: Some(TARGET_BPS),
            buffer_ms: 1000,
            strict_buffer: true,
            ..RateControlConfig::new(TARGET_BPS)
        })
        .unwrap();
    encoder.set_rate_trace(true);
    let bits = (encoder.encode(picture).data.len() * 8) as f64;
    encoder.finish_rate_trace();
    let row = encoder.take_rate_trace_row().unwrap();
    let codings = row.pictures[0].attempts.iter().map(|a| a.bits).collect();
    (bits, codings)
}

/// The key is within its cap at the default and at a tighter cap.
fn key_within_cap<B: CodecBackend>(codec: Codec) {
    let frame_bits = TARGET_BPS as f64 / FPS as f64;
    let default = first_key_bits::<B>(codec, &[]);
    assert!(
        default <= DEFAULT_CAP_FRAMES * BOUND_SLACK * frame_bits,
        "{codec:?}: first key {default} bits = {:.1} mean frames, cap {DEFAULT_CAP_FRAMES}",
        default / frame_bits
    );
    let tight = first_key_bits::<B>(codec, &[("rate.key_cap_frames_first", TIGHT_CAP_FRAMES)]);
    assert!(
        tight <= f64::from(TIGHT_CAP_FRAMES) * BOUND_SLACK * frame_bits,
        "{codec:?}: first key {tight} bits = {:.1} mean frames under cap {TIGHT_CAP_FRAMES}",
        tight / frame_bits
    );
    // The cap is what sizes it: the uncapped picture fills the default cap.
    assert!(
        tight < default,
        "{codec:?}: cap {TIGHT_CAP_FRAMES} ({tight} bits) did not shrink the key ({default} bits)"
    );
    // A first coding past the bound is coded once more, and the second is kept
    // within it (review of stack v3: the bound's retry asserted, not only the
    // kept size).
    let bound = DEFAULT_CAP_FRAMES * BOUND_SLACK * frame_bits;
    let (_, codings) = first_key::<B>(codec, &[], &lower_half_noise_picture());
    let crossed = codings.len() == 2 && codings[0] as f64 > bound && codings[1] as f64 <= bound;
    assert!(crossed, "{codec:?}: codings {codings:?}, bound {bound:.0}");
}

#[test]
fn the_h264_first_key_is_within_its_cap() {
    key_within_cap::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn the_hevc_first_key_is_within_its_cap() {
    key_within_cap::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn the_vvc_first_key_is_within_its_cap() {
    key_within_cap::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn the_av1_first_key_is_within_its_cap() {
    key_within_cap::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn the_vp9_first_key_is_within_its_cap() {
    key_within_cap::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

#[test]
fn the_av2_first_key_is_within_its_cap() {
    key_within_cap::<nc_av2::Av2Backend>(Codec::Av2);
}
