//! Repeated inputs in streams with a frame of delay, coded in pairs
//! (`structure.delay_frames` with frame hold, `nc-encoder`
//! `delay.rs` "Repeats"), H.264, HEVC, VVC, AV1, AV2
//! and VP9: a repeat at either place of a
//! pair, runs of them, repeats at a key and at the end of the stream. Whatever
//! the pattern, every input is answered once and at most one input after its
//! own, a repeat frame copies the picture before it, and the decoder shows the
//! encoder's reconstructions in display order. Under CBR the buffer holds with
//! every unit leaving when the encoder returns it.
#![allow(
    clippy::disallowed_methods,
    reason = "synthetic test inputs and checks: never an encoder decision"
)]
use nc_common::{Picture, PlaneIndex, RawFrame};
use nc_encoder::{
    Codec, CodecBackend, EncodedFrame, Encoder, EncoderConfig, FrameRate, FrameType,
    ParamOverrides, RateControlConfig, StreamSignal,
};

pub(crate) const WIDTH: usize = 128;
pub(crate) const HEIGHT: usize = 96;
const FPS: u32 = 30;
/// The CBR target, and with a buffer of one second its bits.
const TARGET_BPS: u64 = 90_000;
/// A key period no test reaches.
const NO_KEYS: u32 = 1000;

/// The source frame each input shows: `true` shows the one before it again.
fn sources(repeats: &[bool]) -> Vec<usize> {
    let mut source = 0;
    let shown = repeats.iter().map(|&repeat| {
        source += usize::from(!repeat);
        source
    });
    shown.collect()
}

/// `count` inputs, of which `i` repeats the one before it where `repeat(i)`.
fn pattern(count: usize, repeat: impl Fn(usize) -> bool) -> Vec<bool> {
    (0..count).map(|i| i > 0 && repeat(i)).collect()
}

/// Every pattern, named, with its key period. Pairs start after the key at 0
/// on odd inputs: in the first two every repeat falls on one place of a pair
/// that would be coded without them.
fn patterns() -> Vec<(&'static str, u32, Vec<bool>)> {
    vec![
        ("none", NO_KEYS, pattern(14, |_| false)),
        ("each first place", NO_KEYS, pattern(20, |i| i % 2 == 1)),
        ("each second place", NO_KEYS, pattern(21, |i| i % 2 == 0)),
        ("every fifth", NO_KEYS, pattern(32, |i| i % 5 == 0)),
        ("every sixth", NO_KEYS, pattern(32, |i| i % 6 == 4)),
        ("runs", NO_KEYS, pattern(36, |i| i % 9 > 4)),
        ("still from 7", NO_KEYS, pattern(24, |i| i > 7)),
        ("repeats at keys", 6, pattern(26, |i| i % 6 < 2)),
        ("repeats before keys", 7, pattern(29, |i| i % 7 > 4)),
        ("a repeat last", NO_KEYS, pattern(18, |i| i % 4 == 1)),
        (
            "two repeats last",
            NO_KEYS,
            pattern(19, |i| i % 8 > 5 || i > 16),
        ),
    ]
}

/// Source frame `index`: a texture that pans past a still one.
pub(crate) fn frame(index: usize) -> Picture {
    frame_of(index, (WIDTH, HEIGHT))
}

/// [`frame`] at another size.
pub(crate) fn frame_of(index: usize, (width, height): (usize, usize)) -> Picture {
    let mut picture = Picture::new(width, height, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        let half = view.width() / 2;
        for y in 0..view.height() {
            for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                let moved = if x < half { x } else { x + 2 * index };
                *sample = (100.
                    + 60. * (moved as f64 * 0.3 + y as f64 * 0.2).sin()
                    + ((moved * 37 + y * 91) % 23) as f64) as u8;
            }
        }
    }
    picture
}

pub(crate) fn picture_bytes(picture: &Picture) -> Vec<u8> {
    let mut out = Vec::new();
    nc_common::yuv::write_frame(&mut out, picture).unwrap();
    out
}

/// What became of one input.
struct Answer {
    coded: EncodedFrame,
    recon: Vec<u8>,
    /// The input at whose arrival it left.
    left: usize,
}

struct Case<'a> {
    codec: Codec,
    intra_period: u32,
    repeats: &'a [bool],
    /// `hold.code_skip`.
    code_skip: bool,
    rate: Rate,
}

/// What sets the quantizers.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Rate {
    Fixed,
    /// CBR in a strict buffer.
    Cbr,
    /// The same, a still scene's repeats coded to refine it while the buffer
    /// has room (`hold.refine_fullness`).
    CbrRefining,
}

/// The answers in coding order.
fn code<B: CodecBackend>(case: &Case<'_>) -> Vec<Answer> {
    let mut params = ParamOverrides::default();
    params.set("structure.delay_frames", 1.);
    params.set("hold.code_skip", f32::from(u8::from(case.code_skip)));
    if case.rate != Rate::CbrRefining {
        params.set("hold.refine_fullness", 0.);
    }
    let mut encoder = Encoder::<B>::new_delayed(EncoderConfig {
        codec: case.codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: FPS, den: 1 },
        quantizer: mid_quantizer(case.codec),
        intra_period: case.intra_period,
        block_log2: 4,
        key_qp_offset: None,
        temporal_layers: 1,
        signal: StreamSignal::default(),
        params,
    })
    .unwrap();
    if case.rate != Rate::Fixed {
        let mut config = RateControlConfig::new(TARGET_BPS);
        config.strict_buffer = true;
        config.buffer_ms = 1000;
        encoder.set_rate_control(config).unwrap();
    }
    let mut answers = Vec::new();
    let mut take = |encoder: &Encoder<B>, coded: EncodedFrame, left| {
        answers.push(Answer {
            coded,
            recon: picture_bytes(encoder.reconstruction()),
            left,
        });
    };
    for (input, source) in sources(case.repeats).into_iter().enumerate() {
        let source = frame(source);
        let coded = encoder
            .encode_delayed(&RawFrame::from_picture(&source), None)
            .unwrap();
        if let Some(coded) = coded {
            take(&encoder, coded, input);
        }
        while let Some(coded) = encoder.encode_waiting() {
            take(&encoder, coded, input);
        }
    }
    if let Some(coded) = encoder.finish_delayed() {
        take(&encoder, coded, case.repeats.len());
    }
    answers
}

/// The NAL units of Annex B `stream`, without their start codes.
fn nal_units(stream: &[u8]) -> impl Iterator<Item = &[u8]> {
    const START_CODE: [u8; 3] = [0, 0, 1];
    let starts: Vec<usize> = (0..stream.len())
        .filter(|&at| stream[at..].starts_with(&START_CODE))
        .collect();
    let ends: Vec<usize> = starts[1..].iter().copied().chain([stream.len()]).collect();
    starts.into_iter().zip(ends).map(|(start, end)| {
        let unit = &stream[start + START_CODE.len()..end];
        // A four-byte start code's first zero is no part of the unit before.
        unit.strip_suffix(&[0]).unwrap_or(unit)
    })
}

/// A quantizer of `codec`'s scale that leaves some residual.
pub(crate) fn mid_quantizer(codec: Codec) -> u32 {
    if matches!(codec, Codec::Av1 | Codec::Vp9 | Codec::Av2) {
        120
    } else {
        30
    }
}

/// The packets of VP9 `pictures` in coding order: a hidden anchor and what follows
/// it share one.
fn vp9_packets(pictures: &[&[u8]]) -> Vec<Vec<u8>> {
    // `show_existing_frame` and `show_frame` of a frame's first byte (§6.2).
    let hidden = |frame: &[u8]| frame[0] & 0b1010 == 0;
    let mut packets = Vec::new();
    let mut anchor = None;
    for &picture in pictures.iter().filter(|data| !data.is_empty()) {
        if let Some(anchor) = anchor.take() {
            let pair = [anchor, picture].concat();
            packets.extend(nc_vp9::shown_packets(&pair).map(<[u8]>::to_vec));
        } else if hidden(picture) {
            anchor = Some(picture);
        } else {
            packets.push(picture.to_vec());
        }
    }
    assert!(anchor.is_none(), "an anchor is never shown");
    packets
}

/// What the codec's decoder shows of `pictures`, the coded ones in coding order.
pub(crate) fn decoded<'a>(codec: Codec, pictures: impl Iterator<Item = &'a [u8]>) -> Vec<Vec<u8>> {
    let pictures: Vec<&[u8]> = pictures.collect();
    if codec == Codec::Vp9 {
        let mut decoder = nc_vp9::Decoder::new();
        return vp9_packets(&pictures)
            .iter()
            .enumerate()
            .map(|(index, packet)| {
                let shown = decoder.decode(packet).unwrap_or_else(|e| {
                    let sizes: Vec<usize> = pictures.iter().map(|p| p.len()).collect();
                    panic!(
                        "packet {index} of {} bytes, pictures {sizes:?}: {e}",
                        packet.len()
                    )
                });
                picture_bytes(&shown)
            })
            .collect();
    }
    let stream = &pictures.concat()[..];
    if codec == Codec::Av1 {
        let mut decoder = nc_av1::Decoder::new();
        return nc_av1::temporal_units(stream)
            .map(|unit| picture_bytes(&decoder.decode(unit).unwrap()))
            .collect();
    }
    if codec == Codec::Av2 {
        return av2_decoded(stream);
    }
    let mut shown = Vec::new();
    if codec == Codec::Vvc {
        let mut decoder = nc_vvc::Decoder::new();
        for nal in nal_units(stream) {
            decoder.push_nal(nal).unwrap();
        }
        decoder.flush().unwrap();
        while let Some(picture) = decoder.next_output() {
            let mut bytes = Vec::new();
            picture.write_yuv(&mut bytes, 3).unwrap();
            shown.push(bytes);
        }
        return shown;
    }
    if codec == Codec::H264 {
        let mut decoder = nc_h264::Decoder::new();
        for unit in nc_common::decode::annex_b_units(stream).unwrap() {
            decoder.push_nal(unit).unwrap();
        }
        decoder.flush();
        while let Some(picture) = decoder.next_output() {
            let mut bytes = Vec::new();
            picture.write_yuv(&mut bytes, 3).unwrap();
            shown.push(bytes);
        }
        return shown;
    }
    let mut decoder = nc_hevc::Decoder::new();
    decoder.push(stream).unwrap();
    decoder.flush().unwrap();
    while let Some(picture) = decoder.next_output() {
        let mut bytes = Vec::new();
        picture.write_yuv(&mut bytes, 3).unwrap();
        shown.push(bytes);
    }
    shown
}

fn av2_decoded(stream: &[u8]) -> Vec<Vec<u8>> {
    let mut decoder = nc_av2::Decoder::default();
    let mut shown = Vec::new();
    let mut take = |decoder: &mut nc_av2::Decoder| {
        while decoder.next_output() {
            let mut bytes = Vec::new();
            let picture = decoder.shown_frame().unwrap();
            picture.write_yuv(&mut bytes, 3).unwrap();
            shown.push(bytes);
        }
    };
    for unit in nc_av2::obu::temporal_units(stream).unwrap() {
        decoder.decode_unit(unit).unwrap();
        take(&mut decoder);
    }
    decoder.flush().unwrap();
    take(&mut decoder);
    shown
}

/// Whether one second's buffer at the target rate holds every unit of
/// `answers`, each leaving at the arrival of input `left`.
fn buffer_holds(answers: &[Answer]) -> bool {
    let (mut queued, mut at) = (0., 0);
    answers.iter().all(|answer| {
        let drained = (answer.left - at) as f64 * TARGET_BPS as f64 / f64::from(FPS);
        at = answer.left;
        queued = f64::max(queued - drained, 0.) + 8. * answer.coded.data.len() as f64;
        queued <= TARGET_BPS as f64
    })
}

fn check<B: CodecBackend>(codec: Codec) {
    for (name, intra_period, repeats) in &patterns() {
        for (code_skip, rate) in [false, true].into_iter().flat_map(|code_skip| {
            [Rate::Fixed, Rate::Cbr, Rate::CbrRefining].map(|rate| (code_skip, rate))
        }) {
            let answers = code::<B>(&Case {
                codec,
                intra_period: *intra_period,
                repeats,
                code_skip,
                rate,
            });
            let case = format!("{codec:?}, {name}, code_skip {code_skip}, {rate:?}");
            check_answers(&answers, repeats, *intra_period, &case);
            let not_coded = answers.iter().filter(|a| a.coded.metadata.held).count();
            let repeated = answers.iter().filter(|a| a.coded.metadata.repeat).count();
            let recurring = repeats.iter().filter(|&&repeat| repeat).count() > 1;
            if code_skip {
                assert_eq!(not_coded, 0, "{case}");
            } else {
                assert_eq!(repeated, 0, "{case}");
            }
            if rate != Rate::CbrRefining {
                assert_eq!(not_coded + repeated > 0, recurring, "{case}");
            }
            if !recurring {
                let early = answers
                    .windows(2)
                    .any(|pair| pair[0].coded.metadata.index > pair[1].coded.metadata.index);
                assert!(early, "{case}: pairs are coded");
            }
            assert!(rate == Rate::Fixed || buffer_holds(&answers), "{case}");
            let mut coded: Vec<&Answer> =
                answers.iter().filter(|a| !a.coded.metadata.held).collect();
            coded.sort_by_key(|a| a.coded.metadata.input);
            let shown = decoded(codec, answers.iter().map(|a| &a.coded.data[..]));
            assert_eq!(shown.len(), coded.len(), "{case}: a picture a unit");
            for (picture, answer) in shown.iter().zip(coded) {
                let input = answer.coded.metadata.input;
                assert!(*picture == answer.recon, "{case}: input {input}");
            }
        }
    }
}

/// Every input is answered once, within one input of its own; keys come on
/// their inputs, and what is held or coded as a repeat repeats its source, a
/// repeat frame copying the picture shown before it.
fn check_answers(answers: &[Answer], repeats: &[bool], intra_period: u32, case: &str) {
    let mut display: Vec<&Answer> = answers.iter().collect();
    display.sort_by_key(|a| a.coded.metadata.input);
    assert_eq!(display.len(), repeats.len(), "{case}");
    let mut before: Option<&Answer> = None;
    for (input, answer) in display.into_iter().enumerate() {
        let metadata = &answer.coded.metadata;
        assert_eq!(metadata.input, input as u64, "{case}");
        assert!(
            (input..=input + 1).contains(&answer.left),
            "{case}: {input}"
        );
        assert_eq!(
            metadata.frame_type == FrameType::Key,
            input % intra_period as usize == 0,
            "{case}: input {input}"
        );
        assert_eq!(metadata.held, answer.coded.data.is_empty(), "{case}");
        if metadata.held || metadata.repeat {
            assert!(repeats[input], "{case}: input {input} moves");
        }
        if metadata.repeat {
            let copied = before.is_some_and(|before| before.recon == answer.recon);
            assert!(copied, "{case}: input {input}");
        }
        if !metadata.held {
            before = Some(answer);
        }
    }
}

/// The brightness of each input's left half; the right half is 40 brighter.
/// Input 5 repeats input 4 and falls between two anchors that differ.
const LEVELS: [u8; 9] = [60, 70, 80, 90, 100, 100, 120, 130, 140];

fn even_picture(level: u8) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for (plane, value) in [
        (PlaneIndex::Y, level),
        (PlaneIndex::U, 110),
        (PlaneIndex::V, 140),
    ] {
        picture.plane_mut(plane).view_mut().fill(value);
    }
    let mut luma = picture.plane_mut(PlaneIndex::Y).view_mut();
    for y in 0..HEIGHT {
        luma.row_mut(y)[WIDTH / 2..].fill(level + 40);
    }
    picture
}

/// With frame hold off a repeat is coded like any picture: what is shown is the
/// picture given, not the average of the ones around it, at every preset.
fn check_an_even_repeat<B: CodecBackend>(codec: Codec, quantizer: u32) {
    /// Half the way from input 5 to that average.
    const FAR: u8 = 5;
    /// The samples each side of the edge between the areas that may ring.
    const RINGING: usize = 16;
    for speed in nc_encoder::speeds(codec) {
        let name = speed.name();
        let mut params = nc_encoder::preset_params(codec, 1, name)
            .unwrap()
            .coding_every_frame();
        params.set("structure.delay_frames", 1.);
        let mut encoder = Encoder::<B>::new_delayed(EncoderConfig {
            codec,
            width: WIDTH,
            height: HEIGHT,
            frame_rate: FrameRate { num: 5, den: 1 },
            quantizer,
            intra_period: NO_KEYS,
            block_log2: 4,
            key_qp_offset: None,
            temporal_layers: 1,
            signal: StreamSignal::default(),
            params,
        })
        .unwrap();
        let mut units = Vec::new();
        for level in LEVELS {
            let source = even_picture(level);
            units.extend(
                encoder
                    .encode_delayed(&RawFrame::from_picture(&source), None)
                    .unwrap(),
            );
            units.extend(std::iter::from_fn(|| encoder.encode_waiting()));
        }
        units.extend(encoder.finish_delayed());
        let shown = decoded(codec, units.iter().map(|unit| &unit.data[..]));
        assert_eq!(shown.len(), LEVELS.len(), "{codec:?} {name}");
        for (input, (picture, level)) in shown.iter().zip(LEVELS).enumerate() {
            let row = &picture[HEIGHT / 2 * WIDTH..][..WIDTH];
            let far = |(x, sample): (usize, &u8)| {
                x.abs_diff(WIDTH / 2) > RINGING
                    && sample.abs_diff(level + if x < WIDTH / 2 { 0 } else { 40 }) >= FAR
            };
            assert!(
                !row.iter().enumerate().any(far),
                "{codec:?} {name}: input {input} of {level} shows {}, {}",
                row[0],
                row[WIDTH - 1]
            );
        }
    }
}

#[test]
fn h264_shows_an_even_repeat_as_given() {
    check_an_even_repeat::<nc_h264::H264Backend>(Codec::H264, 28);
}

#[test]
fn hevc_shows_an_even_repeat_as_given() {
    check_an_even_repeat::<nc_hevc::HevcBackend>(Codec::Hevc, 28);
}

#[test]
fn vvc_shows_an_even_repeat_as_given() {
    check_an_even_repeat::<nc_vvc::VvcBackend>(Codec::Vvc, 28);
}

#[test]
fn av1_shows_an_even_repeat_as_given() {
    check_an_even_repeat::<nc_av1::Av1Backend>(Codec::Av1, 112);
}

#[test]
fn vp9_shows_an_even_repeat_as_given() {
    check_an_even_repeat::<nc_vp9::Vp9Backend>(Codec::Vp9, 112);
}

#[test]
fn av2_shows_an_even_repeat_as_given() {
    check_an_even_repeat::<nc_av2::Av2Backend>(Codec::Av2, 112);
}

#[test]
fn h264_repeats_beside_pairs() {
    check::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn hevc_repeats_beside_pairs() {
    check::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn vvc_repeats_beside_pairs() {
    check::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn vp9_repeats_beside_pairs() {
    check::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

#[test]
fn av1_repeats_beside_pairs() {
    check::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn av2_repeats_beside_pairs() {
    check::<nc_av2::Av2Backend>(Codec::Av2);
}
