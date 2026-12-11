//! Rectangular CUs (`vvc.mtt`) through the shared engine at VVC's own
//! defaults: every engine path a leaf reaches (the early skip test,
//! `decision.early_skip`, among them) takes a rectangle, and the stream
//! decodes to the encoder's reconstruction.
//!
//! A unit test so the pre-land checks (`tools/dev/land.sh`: the touched
//! crates' library tests, debug assertions on) run it: 2026-12-04, VVC's
//! `decision.early_skip` default (db4e7fe14) sent rectangles into the
//! early test's square-only sizing, and only the integration round trips
//! (`tests/roundtrip.rs`), which landing does not run, found it.
use crate::{Decoder, VvcBackend};
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{Codec, Encoder, EncoderConfig, FrameRate, ParamOverrides, StreamSignal};

/// A partial CTU on each edge (the CTU is 32).
const WIDTH: usize = 66;
const HEIGHT: usize = 34;
const FRAMES: usize = 4;

/// Texture whose upper half of each 32-row band shears right by 3 samples
/// a frame and lower half stands still: horizontal motion boundaries that
/// binary and ternary splits follow, beside still areas the skip test
/// takes.
fn shearing(frame: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            let shift = if y % 32 < 16 { frame * 3 } else { 0 };
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let u = x + shift;
                *v = ((u * 23 + y * 17 + plane as usize * 47) ^ (u * y / 7)) as u8;
            }
        }
    }
    picture
}

fn same(a: &Picture, b: &Picture) -> bool {
    PlaneIndex::ALL.iter().all(|&p| {
        let (a, b) = (a.plane(p).view(), b.plane(p).view());
        (0..a.height()).all(|y| a.row(y) == b.row(y))
    })
}

#[test]
fn rectangular_cus_code_through_every_engine_path() {
    // Binary splits, then binary and ternary, with the RD split search.
    for mtt in [1., 2.] {
        let mut params = ParamOverrides::default();
        params.set("vvc.mtt", mtt);
        params.set("planner.inter_min_log2", 3.);
        params.set("planner.rd_split", 1.);
        let mut encoder = Encoder::<VvcBackend>::new(EncoderConfig {
            codec: Codec::Vvc,
            width: WIDTH,
            height: HEIGHT,
            frame_rate: FrameRate { num: 30, den: 1 },
            quantizer: 32,
            intra_period: 8,
            temporal_layers: 1,
            block_log2: 5,
            key_qp_offset: None,
            signal: StreamSignal::default(),
            params,
        })
        .unwrap();
        let mut decoder = Decoder::new();
        for frame in 0..FRAMES {
            let packet = encoder.encode(&shearing(frame));
            let decoded = decoder.decode(&packet.data).unwrap();
            assert!(
                same(&decoded, encoder.reconstruction()),
                "mtt {mtt} frame {frame}"
            );
        }
    }
}
