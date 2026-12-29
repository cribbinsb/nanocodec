//! Anchors (`ltr.anchor_interval`, `nc_encoder::ltr`), in every codec: decoding
//! begins at a key and goes on at any anchor after it, with everything between the
//! two left out, and shows the encoder's reconstructions, bit-exact.
use nc_common::RawFrame;
use nc_encoder::{
    Codec, CodecBackend, ConfigError, EncodedFrame, Encoder, EncoderConfig, FrameRate, FrameType,
    IntraRefresh, ParamOverrides, RateControlConfig, StreamSignal,
};

use crate::delayed_repeats::{
    HEIGHT, WIDTH, decoded as delayed_decoded, frame, mid_quantizer, picture_bytes,
};

const INPUTS: usize = 60;
const KEYS: u32 = 32;
const ANCHORS: usize = 5;

struct Coded {
    frame: EncodedFrame,
    recon: Vec<u8>,
}

fn config(codec: Codec, params: &[(&str, f32)]) -> EncoderConfig {
    let mut overrides = ParamOverrides::default();
    overrides.set("ltr.anchor_interval", ANCHORS as f32);
    overrides.set("ltr.anchor_max_interval", ANCHORS as f32);
    overrides.set("hold.enable", 0.);
    for &(name, value) in params {
        overrides.set(name, value);
    }
    EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 5, den: 1 },
        quantizer: mid_quantizer(codec),
        intra_period: KEYS,
        block_log2: 4,
        key_qp_offset: None,
        temporal_layers: 1,
        signal: StreamSignal::default(),
        params: overrides,
    }
}

fn code<B: CodecBackend>(config: EncoderConfig, rate: bool) -> Vec<Coded> {
    let mut encoder = Encoder::<B>::new(config).unwrap();
    if rate {
        encoder
            .set_rate_control(RateControlConfig::new(100_000))
            .unwrap();
    }
    (0..INPUTS)
        .map(|input| Coded {
            frame: encoder.encode(&frame(input)),
            recon: picture_bytes(encoder.reconstruction()),
        })
        .collect()
}

/// What a new decoder shows of `packets`.
fn decoded(codec: Codec, packets: &[&Coded]) -> Vec<Vec<u8>> {
    let mut decoder = nc_decoder::Decoder::new(codec).unwrap();
    let mut shown = Vec::new();
    let mut take = |decoder: &mut nc_decoder::Decoder| {
        while let Some(timed) = decoder.next_picture() {
            let mut bytes = Vec::new();
            timed.frame.write_yuv(&mut bytes, 3).unwrap();
            shown.push(bytes);
        }
    };
    for (time, packet) in (0..).zip(packets) {
        decoder.push(&packet.frame.data, time).unwrap();
        take(&mut decoder);
    }
    decoder.flush().unwrap();
    take(&mut decoder);
    shown
}

/// The key, then everything from an anchor to the next key, decodes as coded.
fn check<B: CodecBackend>(codec: Codec) {
    let structures: [(&str, &[(&str, f32)]); 3] = [
        ("flat", &[("layers.count", 1.)]),
        ("L1T3", &[("layers.count", 3.), ("layers.adaptive", 0.)]),
        (
            "every frame's second reference",
            &[("layers.count", 1.), ("refs.second", 1.)],
        ),
    ];
    for (name, params) in structures {
        for rate in [false, true] {
            let case = format!("{codec:?} {name}, rate control {rate}");
            let coded = code::<B>(config(codec, params), rate);
            let is_key = |at: &usize| coded[*at].frame.metadata.frame_type == FrameType::Key;
            let keys: Vec<usize> = (0..INPUTS).filter(is_key).collect();
            assert_eq!(keys, [0, KEYS as usize], "{case}");
            let anchors: Vec<usize> = (0..INPUTS)
                .filter(|&at| coded[at].frame.metadata.anchor)
                .collect();
            assert!(anchors.len() >= 6, "{case}: {anchors:?}");
            for at in anchors {
                let key = *keys.iter().rfind(|&&key| key < at).unwrap();
                let end = keys.iter().copied().find(|&key| key > at).unwrap_or(INPUTS);
                let kept: Vec<&Coded> = std::iter::once(&coded[key])
                    .chain(&coded[at..end])
                    .collect();
                let shown = decoded(codec, &kept);
                assert_eq!(shown.len(), kept.len(), "{case}, from {at}");
                for (picture, c) in shown.iter().zip(&kept) {
                    let input = c.frame.metadata.input;
                    assert!(*picture == c.recon, "{case}, from {at}: input {input}");
                }
            }
        }
    }
}

/// The same with a frame of delay, its pictures in coding order; with anchors that fall on
/// either picture of a pair, and with keys further apart than a reference reaches.
fn check_delayed<B: CodecBackend>(codec: Codec) {
    let layouts = [(ANCHORS, KEYS, INPUTS), (6, KEYS, INPUTS), (50, 300, 264)];
    for (pattern, (interval, keys, inputs)) in [4., 5.]
        .into_iter()
        .flat_map(|pattern| layouts.map(|layout| (pattern, layout)))
    {
        let case = format!("{codec:?}, a frame of delay, pattern {pattern}, every {interval}");
        let params = [
            ("layers.count", 1.),
            ("structure.delay_frames", 1.),
            ("structure.pattern", pattern),
        ];
        let mut config = config(codec, &params);
        config.params.set("ltr.anchor_interval", interval as f32);
        config
            .params
            .set("ltr.anchor_max_interval", interval as f32);
        config.intra_period = keys;
        if matches!(codec, Codec::Hevc | Codec::Vvc) {
            config.params.set("layers.count", 3.);
        }
        let mut encoder = Encoder::<B>::new_delayed(config).unwrap();
        let mut coded = Vec::new();
        let mut take = |encoder: &Encoder<B>, frame: Option<EncodedFrame>| {
            let recon = picture_bytes(encoder.reconstruction());
            let more = frame.is_some();
            coded.extend(frame.map(|frame| Coded { frame, recon }));
            more
        };
        for input in 0..inputs {
            let source = frame(input);
            let first = encoder
                .encode_delayed(&RawFrame::from_picture(&source), None)
                .unwrap();
            take(&encoder, first);
            loop {
                let waiting = encoder.encode_waiting();
                if !take(&encoder, waiting) {
                    break;
                }
            }
        }
        let last = encoder.finish_delayed();
        take(&encoder, last);
        assert_eq!(coded.len(), inputs, "{case}");
        let mut key = 0;
        let mut anchors = 0;
        let mut key_count = 0;
        for at in 0..inputs {
            let metadata = &coded[at].frame.metadata;
            if metadata.frame_type == FrameType::Key {
                key = at;
                key_count += 1;
            }
            if !metadata.anchor {
                continue;
            }
            anchors += 1;
            let kept: Vec<&Coded> = std::iter::once(&coded[key]).chain(&coded[at..]).collect();
            let later = &kept[1..];
            let after = |c: &&Coded| c.frame.metadata.input >= metadata.input;
            assert!(later.iter().all(after), "{case}, from {at}: shown before");
            let shown = delayed_decoded(codec, kept.iter().map(|c| &c.frame.data[..]));
            let mut display = kept;
            display.sort_by_key(|c| c.frame.metadata.input);
            assert_eq!(shown.len(), display.len(), "{case}, from {at}");
            for (picture, c) in shown.iter().zip(display) {
                let input = c.frame.metadata.input;
                assert!(*picture == c.recon, "{case}, from {at}: input {input}");
            }
        }
        assert_eq!(key_count, 2, "{case}");
        assert!(
            anchors >= inputs / interval - 4 && anchors > 0,
            "{case}: {anchors}"
        );
    }
}

/// The most pictures between anchors where they may spread out.
const FAR_ANCHORS: usize = 20;
/// The input that begins a new scene, and the next scheduled key after it.
const NEW_SCENE: usize = 22;
const FAR_KEYS: u32 = 100;

/// A still scene, then another; the second moves in its right half.
fn two_scenes(input: usize) -> nc_common::Picture {
    if input < NEW_SCENE {
        return frame(0);
    }
    let mut picture = frame(input);
    let mut luma = picture.plane_mut(nc_common::PlaneIndex::Y).view_mut();
    for y in 0..luma.height() {
        luma.row_mut(y).reverse();
    }
    picture
}

/// Anchors that spread out where they are dear, and a new scene that renews the key:
/// decoding still begins at the key and goes on at any anchor.
fn check_spreading<B: CodecBackend>(codec: Codec) {
    let params = [
        ("layers.count", 1.),
        ("ltr.anchor_max_interval", FAR_ANCHORS as f32),
    ];
    let mut config = config(codec, &params);
    config.intra_period = FAR_KEYS;
    let mut encoder = Encoder::<B>::new(config).unwrap();
    let inputs = NEW_SCENE + 3 * FAR_ANCHORS;
    let coded: Vec<Coded> = (0..inputs)
        .map(|input| Coded {
            frame: encoder.encode(&two_scenes(input)),
            recon: picture_bytes(encoder.reconstruction()),
        })
        .collect();
    let places: Vec<(usize, bool)> = (0..inputs)
        .map(|at| (at, &coded[at].frame.metadata))
        .filter(|(_, m)| m.anchor || m.frame_type == FrameType::Key)
        .map(|(at, m)| (at, m.anchor))
        .collect();
    let still: Vec<usize> = places
        .iter()
        .map(|p| p.0)
        .take_while(|&at| at < NEW_SCENE)
        .collect();
    assert_eq!(still, [0, 5, 10, 15, 20], "{codec:?}: a still scene");
    let renewed = places.iter().find(|&&(at, anchor)| at > 0 && !anchor);
    let renewed = renewed.map_or(inputs, |place| place.0);
    assert!(
        (NEW_SCENE..NEW_SCENE + 2 * ANCHORS).contains(&renewed),
        "{codec:?}: {places:?}"
    );
    assert!(
        places
            .windows(2)
            .all(|w| (ANCHORS..=FAR_ANCHORS).contains(&(w[1].0 - w[0].0))),
        "{codec:?}: {places:?}"
    );
    for (key, at) in [(0, 20), (renewed, places.last().unwrap().0)] {
        let kept: Vec<&Coded> = std::iter::once(&coded[key])
            .chain(&coded[at..=at])
            .collect();
        let shown = decoded(codec, &kept[..if at == key { 1 } else { 2 }]);
        assert!(
            shown
                .iter()
                .zip(&kept)
                .all(|(picture, c)| *picture == c.recon),
            "{codec:?}, from {at}"
        );
    }
}

/// Small anchors: the key, the last anchor and everything from a small one on, and the key
/// and everything from an anchor on, decode as coded, whatever the structure.
fn check_small<B: CodecBackend>(codec: Codec) {
    let layouts: [(&str, &[(&str, f32)]); 6] = [
        ("flat", &[("layers.count", 1.)]),
        ("L1T3", &[("layers.count", 3.), ("layers.adaptive", 0.)]),
        (
            "second reference",
            &[("layers.count", 1.), ("refs.second", 1.)],
        ),
        (
            "a frame of delay",
            &[("layers.count", 1.), ("structure.delay_frames", 1.)],
        ),
        (
            "L1T3, second reference",
            &[
                ("layers.count", 3.),
                ("layers.adaptive", 0.),
                ("refs.second", 2.),
            ],
        ),
        (
            "a frame of delay, second reference",
            &[
                ("layers.count", 1.),
                ("structure.delay_frames", 1.),
                ("refs.second", 1.),
            ],
        ),
    ];
    for (name, layout) in layouts {
        for rate in [false, true] {
            let case = format!("{codec:?} {name}, rate control {rate}");
            let mut config = config(codec, layout);
            config
                .params
                .set("ltr.anchor_max_interval", FAR_ANCHORS as f32);
            config.params.set("ltr.anchor_levels", 2.);
            let coded = code_in_order::<B>(config, rate, SMALL_INPUTS);
            let (mut key, mut anchor, mut small) = (0, 0, 0);
            for (at, c) in coded.iter().enumerate() {
                let metadata = &c.frame.metadata;
                let mut kept = vec![&coded[key]];
                if metadata.frame_type == FrameType::Key {
                    (key, anchor) = (at, at);
                    continue;
                } else if metadata.anchor {
                    anchor = at;
                } else if metadata.small_anchor {
                    small += 1;
                    if anchor > key {
                        kept.push(&coded[anchor]);
                    }
                } else {
                    continue;
                }
                kept.extend(&coded[at..]);
                let shown = delayed_decoded(codec, kept.iter().map(|c| &c.frame.data[..]));
                kept.sort_by_key(|c| c.frame.metadata.input);
                assert_eq!(shown.len(), kept.len(), "{case}, from {at}");
                for (picture, c) in shown.iter().zip(kept) {
                    let input = c.frame.metadata.input;
                    assert!(*picture == c.recon, "{case}, from {at}: input {input}");
                }
            }
            assert!(small >= 2 && anchor > key, "{case}: {small} small ones");
        }
    }
}

/// Enough for both kinds after most keys.
const SMALL_INPUTS: usize = 90;
/// Inputs in which every row of [`changing`] is replaced once.
const CHANGE_PERIOD: usize = 12;

/// A picture some rows of which every input replaces, for good: the older a picture, the
/// less of this one it shows.
fn changing(input: usize) -> nc_common::Picture {
    let mut picture = frame(0);
    let mut luma = picture.plane_mut(nc_common::PlaneIndex::Y).view_mut();
    let height = luma.height();
    for y in 0..height {
        let turn = y * CHANGE_PERIOD / height;
        let replaced = (input + CHANGE_PERIOD - turn) / CHANGE_PERIOD;
        for (x, sample) in luma.row_mut(y).iter_mut().enumerate() {
            let cell = (x / 4) * 31 + (y / 4) * 57 + replaced * 101;
            *sample = 40 + (cell * cell % 173) as u8;
        }
    }
    picture
}

/// The coded frames, in coding order.
fn code_in_order<B: CodecBackend>(config: EncoderConfig, rate: bool, inputs: usize) -> Vec<Coded> {
    let mut encoder = Encoder::<B>::new_delayed(config).unwrap();
    if rate {
        encoder
            .set_rate_control(RateControlConfig::new(100_000))
            .unwrap();
    }
    let mut coded = Vec::new();
    let mut take = |encoder: &Encoder<B>, frame: Option<EncodedFrame>| {
        let recon = picture_bytes(encoder.reconstruction());
        let more = frame.is_some();
        coded.extend(frame.map(|frame| Coded { frame, recon }));
        more
    };
    for input in 0..inputs {
        let source = changing(input);
        let first = encoder
            .encode_delayed(&RawFrame::from_picture(&source), None)
            .unwrap();
        take(&encoder, first);
        loop {
            let waiting = encoder.encode_waiting();
            if !take(&encoder, waiting) {
                break;
            }
        }
    }
    let last = encoder.finish_delayed();
    take(&encoder, last);
    coded
}

#[test]
fn h264_goes_on_at_every_anchor() {
    check::<nc_h264::H264Backend>(Codec::H264);
    check_delayed::<nc_h264::H264Backend>(Codec::H264);
    check_spreading::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn hevc_goes_on_at_every_anchor() {
    check::<nc_hevc::HevcBackend>(Codec::Hevc);
    check_delayed::<nc_hevc::HevcBackend>(Codec::Hevc);
    check_spreading::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn vvc_goes_on_at_every_anchor() {
    check::<nc_vvc::VvcBackend>(Codec::Vvc);
    check_delayed::<nc_vvc::VvcBackend>(Codec::Vvc);
    check_spreading::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn av1_goes_on_at_every_anchor() {
    check::<nc_av1::Av1Backend>(Codec::Av1);
    check_delayed::<nc_av1::Av1Backend>(Codec::Av1);
    check_spreading::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn vp9_goes_on_at_every_anchor() {
    check::<nc_vp9::Vp9Backend>(Codec::Vp9);
    check_delayed::<nc_vp9::Vp9Backend>(Codec::Vp9);
    check_spreading::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

#[test]
fn av2_goes_on_at_every_anchor() {
    check::<nc_av2::Av2Backend>(Codec::Av2);
    check_delayed::<nc_av2::Av2Backend>(Codec::Av2);
    check_spreading::<nc_av2::Av2Backend>(Codec::Av2);
}

#[test]
fn h264_goes_on_at_every_small_anchor() {
    check_small::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn hevc_goes_on_at_every_small_anchor() {
    check_small::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn vvc_goes_on_at_every_small_anchor() {
    check_small::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn av1_goes_on_at_every_small_anchor() {
    check_small::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn vp9_goes_on_at_every_small_anchor() {
    check_small::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

#[test]
fn av2_goes_on_at_every_small_anchor() {
    check_small::<nc_av2::Av2Backend>(Codec::Av2);
}

/// A new scene that then stands still, its repeats coded as frames, renews the key too.
#[test]
fn a_new_scene_that_repeats_renews_the_key() {
    let params = [
        ("layers.count", 1.),
        ("ltr.anchor_max_interval", FAR_ANCHORS as f32),
        ("hold.enable", 1.),
        ("hold.code_skip", 1.),
    ];
    let mut config = config(Codec::H264, &params);
    config.intra_period = FAR_KEYS;
    let mut encoder = Encoder::<nc_h264::H264Backend>::new(config).unwrap();
    let keys: Vec<usize> = (0..INPUTS)
        .filter(|&input| {
            let scene = two_scenes(if input < NEW_SCENE { 0 } else { NEW_SCENE });
            encoder.encode(&scene).metadata.frame_type == FrameType::Key
        })
        .collect();
    assert_eq!(keys.len(), 2, "{keys:?}");
    assert!(keys[1] < NEW_SCENE + 2 * ANCHORS, "{keys:?}");
}

#[test]
fn anchors_beside_receiver_feedback_are_refused() {
    let config = config(Codec::Av1, &[("ltr.interval", 10.)]);
    let refused = Encoder::<nc_av1::Av1Backend>::new(config);
    assert!(matches!(refused, Err(ConfigError::LongTermReference(_))));
}

#[test]
fn intra_refresh_beside_anchors_is_refused() {
    let mut encoder = Encoder::<nc_h264::H264Backend>::new(config(Codec::H264, &[])).unwrap();
    let refused = encoder.set_intra_refresh(Some(IntraRefresh { period: 10 }));
    assert!(matches!(refused, Err(ConfigError::IntraRefresh(_))));
}

/// AV1's frame ids name a key as old as a key interval lengthened later makes it.
#[test]
fn av1_frame_ids_reach_a_key_of_a_longer_interval() {
    let params = [
        ("layers.count", 1.),
        ("refs.second", 0.),
        ("structure.unified", 0.),
        ("av1.frame_ids", 1.),
    ];
    let mut encoder = Encoder::<nc_av1::Av1Backend>::new(config(Codec::Av1, &params)).unwrap();
    encoder.set_key_interval(200).unwrap();
    let coded: Vec<Coded> = (0..80)
        .map(|input| Coded {
            frame: encoder.encode(&frame(input)),
            recon: picture_bytes(encoder.reconstruction()),
        })
        .collect();
    let last = coded.iter().rposition(|c| c.frame.metadata.anchor).unwrap();
    assert!(last >= 70, "the key is {last} frames old");
    let kept: Vec<&Coded> = std::iter::once(&coded[0]).chain(&coded[last..]).collect();
    let shown = decoded(Codec::Av1, &kept);
    assert!(shown.iter().eq(kept.iter().map(|c| &c.recon)));
}
