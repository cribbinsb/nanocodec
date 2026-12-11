//! The default controller on a stream resized mid-stream
//! (`Encoder::set_resolution`): on a spatial stream it restarts at the new
//! layer sizes (review 2026-12-07: kept at the old sizes it coded the first
//! resized key unit at half the bytes); on a single layer it carries on and
//! its block terms restart (before, the reuse term's history of the old
//! size changed the ninth picture on). A rotation (the same area,
//! transposed) is a new geometry too (review 2026-12-07: comparing areas
//! alone, the controller carried the old picture's state on and coded the
//! first rotated L2T1 key unit at two thirds of the bytes). Each resized
//! stream codes every input, and a spatial stream's first key unit at the
//! new geometry takes about what a stream started there takes.
//! A controller the application installed carries on through the resize,
//! whatever the selector says (review 2026-12-07: an installed controller
//! was swapped for a new default controller, which panicked).
#![allow(
    clippy::disallowed_methods,
    reason = "synthetic test inputs and checks: never an encoder decision"
)]
use crate::constant_controller::Constant;
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, CodecBackend, Decision, Encoder, EncoderConfig, Feedback, FrameParams, FrameRate,
    ParamOverrides, RateConfig, RateControl, RateControlConfig, Retry, StreamSignal, TimingSignal,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

/// The size coded first, and the one switched to.
const SIZES: [(usize, usize); 2] = [(256, 192), (128, 96)];
/// The size coded first, and its rotation: the same area.
const ROTATED: [(usize, usize); 2] = [(256, 192), (192, 256)];
/// Inputs at each size.
const INPUTS: usize = 8;
/// Capture interval of the inputs (30 fps), microseconds.
const FRAME_US: i64 = 33_333;
const TARGET_BPS: u64 = 250_000;

/// A texture panning two samples a frame, at `width` x `height`.
fn frame((width, height): (usize, usize), index: usize) -> Picture {
    let mut picture = Picture::new(width, height, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let moved = x + 2 * index;
                *v = (100. + 60. * (moved as f64 * 0.3 + y as f64 * 0.2).sin()) as u8;
            }
        }
    }
    picture
}

/// Each unit's stream bytes of a stream of `layers` spatial layers under
/// `selector`, coded at `sizes[0]` and resized to `sizes[1]` after
/// [`INPUTS`] inputs.
fn units<B: CodecBackend>(
    codec: Codec,
    layers: u8,
    selector: f32,
    sizes: [(usize, usize); 2],
) -> Vec<Vec<u8>> {
    let mut encoder = encoder::<B>(codec, layers, selector, sizes[0]);
    encoder
        .set_rate_control(RateControlConfig::new(TARGET_BPS))
        .unwrap();
    let mut units = Vec::new();
    for (step, &size) in sizes.iter().enumerate() {
        if step > 0 {
            encoder.set_resolution(size.0, size.1).unwrap();
        }
        for input in 0..INPUTS {
            let index = step * INPUTS + input;
            let unit = encoder.encode(&frame(size, index));
            units.push(unit.data);
        }
    }
    units
}

/// An encoder of `layers` spatial layers at `(width, height)`,
/// `rate.controller` set to `selector`, its rate control not started.
fn encoder<B: CodecBackend>(
    codec: Codec,
    layers: u8,
    selector: f32,
    (width, height): (usize, usize),
) -> Encoder<B> {
    let mut params = ParamOverrides::default();
    params.set("spatial.layers", f32::from(layers));
    params.set("rate.controller", selector);
    Encoder::<B>::new(EncoderConfig {
        codec,
        width,
        height,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 140,
        intra_period: 300,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal {
            timing: TimingSignal::Variable,
            ..StreamSignal::default()
        },
        params,
    })
    .unwrap()
}

/// `rate.controller` of the default controller.
const DEFAULT: f32 = 0.;

/// Least share of a fresh stream's first key unit the resized stream's first
/// unit at the new geometry takes: the reviews' defects coded it at a half
/// (kept at the old layer sizes) and two thirds (a rotation read as the same
/// geometry).
const RESTARTED_KEY_SHARE: f64 = 0.8;

/// The default controller's streams of `layers` spatial layers, resized to
/// half the size and rotated: every input is coded, and a spatial stream
/// restarts at the new geometry, its first key unit there at least
/// [`RESTARTED_KEY_SHARE`] of a stream's started at it.
fn resizes_sanely<B: CodecBackend>(codec: Codec, layers: u8) {
    for sizes in [SIZES, ROTATED] {
        let units = units::<B>(codec, layers, DEFAULT, sizes);
        assert!(
            units.iter().all(|unit| !unit.is_empty()),
            "{codec:?} L{layers} {sizes:?}: an input was not coded"
        );
        if layers == 1 {
            continue;
        }
        let mut fresh = encoder::<B>(codec, layers, DEFAULT, sizes[1]);
        fresh
            .set_rate_control(RateControlConfig::new(TARGET_BPS))
            .unwrap();
        let first = fresh.encode(&frame(sizes[1], INPUTS)).data.len() as f64;
        let resized = units[INPUTS].len() as f64;
        assert!(
            resized >= RESTARTED_KEY_SHARE * first,
            "{codec:?} L{layers} {sizes:?}: first resized unit {resized} bytes, fresh {first}"
        );
    }
}

#[test]
fn a_resized_vp9_spatial_stream_restarts_at_its_new_layers() {
    resizes_sanely::<nc_vp9::Vp9Backend>(Codec::Vp9, 2);
}

#[test]
fn a_resized_av1_spatial_stream_restarts_at_its_new_layers() {
    resizes_sanely::<nc_av1::Av1Backend>(Codec::Av1, 2);
}

#[test]
fn a_resized_single_layer_stream_carries_on() {
    resizes_sanely::<nc_av1::Av1Backend>(Codec::Av1, 1);
}

#[test]
fn a_resized_single_layer_vp9_stream_carries_on() {
    resizes_sanely::<nc_vp9::Vp9Backend>(Codec::Vp9, 1);
}

/// A controller the application installs: the reference one, noting the
/// spatial layer and grid width of every picture it decides.
struct Noting {
    pictures: Rc<RefCell<Vec<(u8, usize)>>>,
    inner: Constant,
}

impl RateControl for Noting {
    fn configure(&mut self, config: &RateConfig) {
        self.inner.configure(config);
    }

    fn advance(&mut self, elapsed: Duration) {
        self.inner.advance(elapsed);
    }

    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        let width = frame.blocks.map_or(0, |cells| cells.grid.width);
        self.pictures.borrow_mut().push((frame.spatial, width));
        self.inner.compute(frame)
    }

    fn feedback(&mut self, event: Feedback<'_>) -> Option<Retry> {
        self.inner.feedback(event)
    }
}

#[test]
fn an_installed_controller_carries_on_through_a_resize() {
    let mut encoder = encoder::<nc_vp9::Vp9Backend>(Codec::Vp9, 2, DEFAULT, SIZES[0]);
    let pictures = Rc::new(RefCell::new(Vec::new()));
    let control = Noting {
        pictures: Rc::clone(&pictures),
        inner: Constant,
    };
    encoder
        .set_rate_controller(Box::new(control), RateControlConfig::new(TARGET_BPS))
        .unwrap();
    for (step, &size) in SIZES.iter().enumerate() {
        if step > 0 {
            encoder.set_resolution(size.0, size.1).unwrap();
        }
        encoder.encode_at(&frame(size, step), step as i64 * FRAME_US);
    }
    // The same instance decided both layers' pictures at each size.
    let widths: Vec<(u8, usize)> = SIZES
        .iter()
        .flat_map(|&(width, _)| [(0, width / 2), (1, width)])
        .collect();
    assert_eq!(*pictures.borrow(), widths);
}
