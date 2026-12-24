//! The encoder's own choice of the temporal pattern in a stream with a frame of
//! delay (`nc-encoder` `structure_model.rs`, docs/handoff/structure-model.md "The
//! joint choice"), every codec at the medium preset: over scenes that ask for
//! different patterns it changes its pattern, the changes are decoded exactly, and
//! beside spatial layers, which the choice was not fitted for, it stays in pairs.
use nc_common::{Picture, PlaneIndex, RawFrame, SplitMix64};
use nc_encoder::{
    Codec, CodecBackend, EncodedFrame, Encoder, RateControlConfig, TemporalPattern, preset_params,
};

use crate::delayed_repeats::{HEIGHT, WIDTH, decoded, picture_bytes};
use crate::delayed_switching::{assert_constant_delay, config};

/// Inputs of a scene and of the stream.
const SCENE: usize = 40;
const INPUTS: usize = 4 * SCENE;
const TARGET_BPS: u64 = 90_000;

/// A scene each: still, shaken at random, a slow pan, shaken again, every one
/// under sensor noise.
fn frame(input: usize) -> Picture {
    let scene = input / SCENE;
    let mut noise = SplitMix64::new(input as u64);
    let shift = match scene {
        0 => 0,
        2 => 2 * input,
        _ => noise.next_u64() as usize % 24,
    };
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                // Blocks of one level, a texture on them, all moving together.
                let (x, y) = (x + shift, y + shift / 2);
                let block = (x / 12 * 53 + y / 12 * 91 + scene * 17) % 120;
                let texture = (x * 7 + y * 13) % 11;
                *sample = (60 + block + texture + noise.next_u64() as usize % 3) as u8;
            }
        }
    }
    picture
}

/// The stream's answers in coding order, each with its reconstruction, in pairs
/// throughout or in the patterns the encoder chooses.
fn coded<B: CodecBackend>(
    codec: Codec,
    spatial_layers: u8,
    pairs: bool,
) -> Vec<(EncodedFrame, Vec<u8>)> {
    let mut config = config(codec, 1, true);
    config.intra_period = INPUTS as u32;
    let preset = preset_params(codec, spatial_layers, "medium").unwrap();
    let mut params = preset.overlaid_with(&config.params);
    params.set("spatial.layers", f32::from(spatial_layers));
    // Every input coded, so each unit shows one picture.
    params.set("hold.enable", 0.);
    if pairs {
        params.set(
            "structure.pattern",
            f32::from(TemporalPattern::Pairs.code()),
        );
    }
    config.params = params;
    let mut encoder = Encoder::<B>::new_delayed(config).unwrap();
    encoder
        .set_rate_control(RateControlConfig::new(TARGET_BPS))
        .unwrap();
    let mut coded = Vec::new();
    for input in 0..=INPUTS {
        let mut answer = if input == INPUTS {
            encoder.finish_delayed()
        } else {
            let picture = frame(input);
            encoder
                .encode_delayed(&RawFrame::from_picture(&picture), None)
                .unwrap()
        };
        loop {
            if let Some(frame) = answer {
                coded.push((frame, picture_bytes(encoder.reconstruction())));
            }
            answer = encoder.encode_waiting();
            if answer.is_none() {
                break;
            }
        }
    }
    assert_eq!(coded.len(), INPUTS);
    coded
}

/// Which inputs from the second on were coded after the one shown next, in input
/// order: in pairs every other one, in a pattern coded in order none.
fn between(coded: &[(EncodedFrame, Vec<u8>)]) -> Vec<u64> {
    let inputs: Vec<u64> = coded.iter().map(|(f, _)| f.metadata.input).collect();
    let later = inputs.windows(2).filter(|pair| pair[1] < pair[0]);
    later.map(|pair| pair[1]).collect()
}

fn check<B: CodecBackend>(codec: Codec) {
    let coded = coded::<B>(codec, 1, false);
    // Pictures between a pair, and stretches of a decision section and more
    // without one: B patterns and patterns coded in order, both.
    let between = between(&coded);
    let in_order = between.windows(2).filter(|pair| pair[1] - pair[0] > 4);
    let changes = in_order.count() + usize::from(between.last() < Some(&(INPUTS as u64 - 5)));
    assert!(
        between.len() > SCENE / 4 && changes > 0,
        "{codec:?} never left one pattern: {between:?}"
    );
    assert_constant_delay(codec, &coded, &format!("{codec:?}"));
    let shown = decoded(codec, coded.iter().map(|(frame, _)| &frame.data[..]));
    let mut pictures: Vec<_> = coded.iter().collect();
    pictures.sort_by_key(|(frame, _)| frame.metadata.input);
    assert_eq!(shown.len(), pictures.len());
    for (picture, (frame, recon)) in shown.iter().zip(pictures) {
        assert!(picture == recon, "{codec:?}: {}", frame.metadata.input);
    }
}

#[test]
fn every_codec_changes_its_pattern_and_decodes() {
    check::<nc_h264::H264Backend>(Codec::H264);
    check::<nc_hevc::HevcBackend>(Codec::Hevc);
    check::<nc_vvc::VvcBackend>(Codec::Vvc);
    check::<nc_av1::Av1Backend>(Codec::Av1);
    check::<nc_vp9::Vp9Backend>(Codec::Vp9);
    check::<nc_av2::Av2Backend>(Codec::Av2);
}

fn check_layers<B: CodecBackend>(codec: Codec) {
    let [chosen, pairs] = [false, true].map(|pairs| between(&coded::<B>(codec, 2, pairs)));
    assert!(chosen.len() > INPUTS / 3, "{codec:?}: {chosen:?}");
    assert_eq!(chosen, pairs, "{codec:?}");
}

#[test]
fn spatial_layers_stay_in_pairs() {
    check_layers::<nc_av1::Av1Backend>(Codec::Av1);
    check_layers::<nc_vp9::Vp9Backend>(Codec::Vp9);
}
