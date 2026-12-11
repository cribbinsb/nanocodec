//! Intra refresh against a real loss: a coded frame never reaches the
//! decoder (no feedback), and the sweep must restore the pictures.
use super::{Av1Backend, Decoder, assert_picture, config, source};
use nc_encoder::Encoder;

/// Intra refresh recovers a receiver that lost a frame, with no feedback:
/// the lost frame's packet never reaches the decoder, the frames after it
/// decode (from references the loss left stale), and two sweeps later every
/// picture is the encoder's reconstruction again. Before the sweep frames
/// started from the default CDFs (`PRIMARY_REF_NONE`), the frame after the
/// loss loaded CDFs the lost frame had saved and failed to decode.
#[test]
fn intra_refresh_recovers_from_a_lost_frame() {
    const PERIOD: usize = 4;
    const FRAMES: usize = 24;
    const LOST: usize = 7;
    let mut cfg = config(128, 64, 120, 4);
    cfg.intra_period = 1000;
    cfg.params.set("refresh.period", PERIOD as f32);
    let mut encoder = Encoder::<Av1Backend>::new(cfg).unwrap();
    let mut decoder = Decoder::new();
    for frame in 0..FRAMES {
        let packet = encoder.encode(&source(128, 64, frame));
        if frame == LOST {
            continue;
        }
        let decoded = decoder
            .decode(&packet.data)
            .unwrap_or_else(|e| panic!("frame {frame}: {e}"));
        if frame > LOST + 2 * PERIOD {
            assert_picture(&decoded, encoder.reconstruction());
        }
    }
}
/// Intra refresh repairs the upper layers of a fixed L1T2 stream too, with
/// the entropy-context chain configured: the chain sits out while the sweep
/// runs, so a lost T1 picture's saved context reaches no later T1 (with it,
/// every later T1 failed to decode; Astra review 2026-12-11).
#[test]
fn intra_refresh_recovers_a_lost_upper_layer_picture() {
    const PERIOD: usize = 4;
    const FRAMES: usize = 40;
    const LOST: usize = 9;
    /// Base-layer frames are every second frame: two sweeps span this many.
    const RECOVERY: usize = 2 * 2 * PERIOD + 2;
    let mut cfg = config(128, 64, 120, 4);
    cfg.intra_period = 1000;
    cfg.temporal_layers = 2;
    cfg.params.set("layers.adaptive", 0.0);
    cfg.params.set("layers.context_chain", 4096.0);
    cfg.params.set("refresh.period", PERIOD as f32);
    let mut encoder = Encoder::<Av1Backend>::new(cfg).unwrap();
    let mut decoder = Decoder::new();
    for frame in 0..FRAMES {
        let packet = encoder.encode(&source(128, 64, frame));
        if frame == LOST {
            assert_eq!(packet.metadata.temporal_layer, 1, "the lost picture is T1");
            continue;
        }
        let decoded = decoder
            .decode(&packet.data)
            .unwrap_or_else(|e| panic!("frame {frame}: {e}"));
        if frame > LOST + RECOVERY {
            assert_picture(&decoded, encoder.reconstruction());
        }
    }
}
/// Intra refresh is refused with frame ids (`av1.frame_ids`, or a
/// long-term reference, which turns them on): a receiver that lost a frame
/// holds another id in the slot a sweep frame names and refuses the frame,
/// so the sweep could never repair it.
#[test]
fn intra_refresh_is_refused_with_frame_ids() {
    for setting in [("av1.frame_ids", 1.0), ("ltr.interval", 20.0)] {
        let mut cfg = config(128, 64, 120, 4);
        cfg.intra_period = 1000;
        cfg.params.set("refresh.period", 4.0);
        cfg.params.set(setting.0, setting.1);
        assert!(
            matches!(
                Encoder::<Av1Backend>::new(cfg),
                Err(nc_encoder::ConfigError::IntraRefresh(_))
            ),
            "{setting:?}"
        );
    }
}
