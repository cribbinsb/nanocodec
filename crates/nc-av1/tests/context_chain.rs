//! The upper layers' entropy-context chain (`layers.context_chain`,
//! `nc_encoder` `context_chain.rs`) in AV1 streams, coded through the
//! engine: a top-layer picture loads the CDFs the previous one saved in a
//! spare slot (`primary_ref_frame` naming an extra `ref_frame_idx` entry,
//! AV1 §5.9.2; the slot is refreshed with the picture, §7.20), restarting
//! from its base-layer reference every period. The full stream, the base
//! layer alone and a stream missing a top-layer picture before a restart
//! decode exactly against the encoder's reconstruction.

#![forbid(unsafe_code)]

use nc_av1::{Av1Backend, Decoder};
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, EncodedFrame, Encoder, EncoderConfig, FrameRate, ParamOverrides, StreamSignal,
};

const WIDTH: usize = 96;
const HEIGHT: usize = 64;
/// Frames per four-frame section (`chunk.rs`).
const SECTION: usize = 4;

/// A textured background with a moving bright block: the top-layer
/// pictures code real residual, so their CDFs adapt.
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let shift = usize::from(plane != PlaneIndex::Y);
        let mut view = picture.plane_mut(plane).view_mut();
        let block_x = (index * 3) % (WIDTH >> shift);
        for y in 0..view.height() {
            for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                let inside = x.wrapping_sub(block_x) < (16 >> shift) && y < (24 >> shift);
                *sample = if inside {
                    220
                } else {
                    ((x * 5 + y * 3 + index) ^ (x * y / 7) ^ (plane as usize * 50)) as u8
                };
            }
        }
    }
    picture
}

fn picture_bytes(picture: &Picture) -> Vec<u8> {
    let mut out = Vec::new();
    nc_common::yuv::write_frame(&mut out, picture).unwrap();
    out
}

/// A coded frame and the encoder's reconstruction of it.
struct Coded {
    frame: EncodedFrame,
    recon: Vec<u8>,
}

/// `frames` frames of fixed L1T2 with the chain restarting every `period`
/// sections (0: off); `change` sets a new period before frame `.0`.
fn code(period: f32, frames: usize, change: Option<(usize, u32)>) -> Vec<Coded> {
    code_layers(2, period, frames, change)
}

/// As [`code`], with `layers` temporal layers (the top layer chains).
fn code_layers(layers: u8, period: f32, frames: usize, change: Option<(usize, u32)>) -> Vec<Coded> {
    let mut params = ParamOverrides::default().coding_every_frame();
    params.set("layers.adaptive", 0.0);
    params.set("layers.context_chain", period);
    let config = EncoderConfig {
        codec: Codec::Av1,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 120,
        intra_period: 1000,
        block_log2: 4,
        key_qp_offset: None,
        temporal_layers: layers,
        signal: StreamSignal::default(),
        params,
    };
    let mut encoder = Encoder::<Av1Backend>::new(config).unwrap();
    (0..frames)
        .map(|index| {
            if let Some((at, sections)) = change
                && at == index
            {
                encoder.set_context_chain_period(sections);
            }
            let frame = encoder.encode(&frame(index));
            Coded {
                recon: picture_bytes(encoder.reconstruction()),
                frame,
            }
        })
        .collect()
}

/// Whether frame `coded` loads the previous top-layer picture's context:
/// it then depends on two earlier frames (its base-layer reference and
/// that picture).
fn loads_chain(coded: &Coded) -> bool {
    coded.frame.metadata.temporal_layer > 0 && coded.frame.metadata.references.iter().count() == 2
}

/// Decode the frames `keep` selects with our decoder; each must match the
/// encoder's reconstruction.
fn assert_decodes(stream: &[Coded], keep: impl Fn(usize, &Coded) -> bool, case: &str) {
    let mut decoder = Decoder::new();
    for (index, coded) in stream.iter().enumerate() {
        if !keep(index, coded) {
            continue;
        }
        let picture = decoder
            .decode(&coded.frame.data)
            .unwrap_or_else(|e| panic!("{case}: frame {index}: {e}"));
        assert_eq!(
            picture_bytes(&picture),
            coded.recon,
            "{case}: frame {index}"
        );
    }
}

#[test]
fn the_chain_decodes_and_restarts_each_period() {
    let stream = code(1.0, 6 * SECTION, None);
    assert_decodes(&stream, |_, _| true, "full stream");
    for (index, coded) in stream.iter().enumerate() {
        let top = coded.frame.metadata.temporal_layer > 0;
        assert_eq!(coded.frame.metadata.context_saved, top, "frame {index}");
        // Period 1: the first top-layer picture of each section starts
        // from its base-layer reference, the second loads the first.
        let second_of_section = index % SECTION == 3;
        assert_eq!(
            loads_chain(coded),
            top && second_of_section,
            "frame {index}"
        );
    }
    let off = code(0.0, 6 * SECTION, None);
    assert!(
        off.iter()
            .all(|c| !c.frame.metadata.context_saved && !loads_chain(c))
    );
    assert!(
        stream
            .iter()
            .zip(&off)
            .any(|(chain, plain)| chain.frame.data != plain.frame.data),
        "the chain changes the top-layer pictures"
    );
}

#[test]
fn the_base_layer_decodes_alone() {
    let stream = code(4096.0, 6 * SECTION, None);
    assert_decodes(
        &stream,
        |_, coded| coded.frame.metadata.temporal_layer == 0,
        "base layer",
    );
}

#[test]
fn a_lost_top_picture_spoils_nothing_after_the_next_restart() {
    // Period 1: frame 3 is the last top-layer picture of section 0; frame 5
    // restarts from its base-layer reference, so the stream decodes from
    // there on without frame 3.
    let stream = code(1.0, 4 * SECTION, None);
    assert!(loads_chain(&stream[3]) && !loads_chain(&stream[5]));
    assert_decodes(&stream, |index, _| index != 3, "frame 3 dropped");
}

#[test]
fn a_new_period_takes_effect_and_restarts_the_chain_at_once() {
    // Until key, then period 1 from frame 9: frame 9 restarts although it
    // is the second top-layer picture of its section.
    let stream = code(4096.0, 6 * SECTION, Some((9, 1)));
    assert!(loads_chain(&stream[7]), "chained before the change");
    assert!(!loads_chain(&stream[9]), "restarted at the change");
    assert!(
        loads_chain(&stream[15]),
        "period 1 afterwards: frame 15 loads frame 13"
    );
    assert_decodes(&stream, |_, _| true, "period changed");
    let off = code(4096.0, 3 * SECTION, Some((5, 0)));
    assert!(off[5..].iter().all(|c| !c.frame.metadata.context_saved));
    assert_decodes(&off, |_, _| true, "switched off");
}

#[test]
fn l1t3_chains_its_top_layer_only() {
    let stream = code_layers(3, 4096.0, 4 * SECTION, None);
    assert_decodes(&stream, |_, _| true, "L1T3");
    for (index, coded) in stream.iter().enumerate() {
        let layer = coded.frame.metadata.temporal_layer;
        assert_eq!(
            coded.frame.metadata.context_saved,
            layer == 2,
            "frame {index}"
        );
    }
    assert!(stream.iter().any(loads_chain));
    assert_decodes(
        &stream,
        |_, coded| coded.frame.metadata.temporal_layer < 2,
        "L1T3 without its top layer",
    );
}
