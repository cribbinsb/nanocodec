//! The scene's change end to end, in every codec and temporal structure:
//! each frame's per-cell change
//! (`PreAnalysis::scene_sads`, what its static flags and static share are
//! read from) is measured against the SOURCE of exactly one earlier input,
//! the one its reference slot was coded from, never against a
//! reconstruction and never against another input.
//!
//! The inputs are textured and all different, and coded poorly, so each
//! pair of inputs has its own grid and no reconstruction equals a source:
//! a frame's grid either is the half-level change between its input and one
//! earlier input, cell for cell, or the reader is wrong. Which earlier
//! input follows from the structure (the previous one on a flat stream, two
//! or four back on a layered base frame, the key after a key, the last
//! coded one after held repeats), and each structure asserts its own.
//!
//! The frame scalars read from the same levels are asserted on three
//! contents per codec ([`check_scalars`]): a pan (the camera's motion at
//! the reference's distance, and a change that motion compensation
//! removes), a noisy still (a change that it does not) and a cut (the key).
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, CodecBackend, Encoder, EncoderConfig, FrameRate, FrameType, LevelSad, ParamOverrides,
    RateControlConfig, Scene, StreamSignal,
};

const WIDTH: usize = 128;
const HEIGHT: usize = 64;
const FRAMES: usize = 13;
/// Low enough that the reconstructions differ visibly from their sources.
const TARGET_BPS: u64 = 40_000;
const BLOCK: usize = 8;

/// Input `index`: a texture with temporal noise on the left, a texture
/// moving 3 samples a frame on the right, and a level of its own.
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let noise = ((x * 31 + y * 17 + index * 101) % 7) as f64 / 3.;
                *v = if plane != PlaneIndex::Y {
                    128
                } else if x < WIDTH / 2 {
                    let (xf, yf) = (x as f64, y as f64);
                    (100. + 2. * index as f64 + 40. * (xf * 0.7 + yf * 0.3).sin() + noise) as u8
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

/// The half level of `picture`'s luma: the rounded mean of each 2x2 box.
fn half_level(picture: &Picture) -> Vec<Vec<u32>> {
    let luma = picture.plane(PlaneIndex::Y).view();
    let at = |x: usize, y: usize| u32::from(luma.row(y)[x]);
    (0..HEIGHT / 2)
        .map(|y| {
            (0..WIDTH / 2)
                .map(|x| {
                    let sum = at(2 * x, 2 * y) + at(2 * x + 1, 2 * y);
                    (sum + at(2 * x, 2 * y + 1) + at(2 * x + 1, 2 * y + 1) + 2) / 4
                })
                .collect()
        })
        .collect()
}

/// Every 8x8 cell's change between inputs `a` and `b`, source against
/// source at the half level, on the luma scale of `scale`: by plain sums.
fn scene_grid(a: &Picture, b: &Picture, scale: LevelSad) -> Vec<u16> {
    let (a, b) = (half_level(a), half_level(b));
    let mut grid = Vec::new();
    for row in 0..HEIGHT / BLOCK {
        for col in 0..WIDTH / BLOCK {
            let mut sad = 0;
            for y in row * 4..row * 4 + 4 {
                for x in col * 4..col * 4 + 4 {
                    sad += a[y][x].abs_diff(b[y][x]);
                }
            }
            grid.push(scale.luma(sad, 1) as u16);
        }
    }
    grid
}

/// An encoder of `codec`'s Default with `params` on top.
fn encoder<B: CodecBackend>(
    codec: Codec,
    (width, height): (usize, usize),
    params: &[(&str, f32)],
    temporal_layers: u8,
    intra_period: u32,
) -> Encoder<B> {
    let mut overrides = ParamOverrides::default();
    for &(name, value) in params {
        overrides.set(name, value);
    }
    Encoder::<B>::new(EncoderConfig {
        codec,
        width,
        height,
        frame_rate: FrameRate { num: 15, den: 1 },
        quantizer: match codec {
            Codec::Av1 | Codec::Vp9 | Codec::Av2 => 140,
            _ => 32,
        },
        intra_period,
        block_log2: match codec {
            Codec::Av2 => 3,
            Codec::Vvc => 5,
            _ => 4,
        },
        key_qp_offset: None,
        temporal_layers,
        signal: StreamSignal::default(),
        params: overrides,
    })
    .unwrap()
}

/// Code [`FRAMES`] inputs of `codec`'s Default with `params` on top (each input `repeats` times in a row), and after
/// every frame that reports a scene grid find the one earlier input the
/// grid was measured against: `(frame, that input)` for each such frame.
/// Panics on a grid that is no earlier input's.
fn references<B: CodecBackend>(
    codec: Codec,
    params: &[(&str, f32)],
    (temporal_layers, repeats, intra_period): (u8, usize, u32),
) -> Vec<(usize, usize)> {
    let mut encoder = encoder::<B>(
        codec,
        (WIDTH, HEIGHT),
        params,
        temporal_layers,
        intra_period,
    );
    encoder
        .set_rate_control(RateControlConfig::new(TARGET_BPS))
        .unwrap();
    let inputs: Vec<Picture> = (0..FRAMES).map(|i| frame(i / repeats * repeats)).collect();
    let mut found = Vec::new();
    let mut last_grid: Option<Vec<u16>> = None;
    for (index, input) in inputs.iter().enumerate() {
        encoder.encode(input);
        let scene = encoder.last_scene();
        let scale = scene.and_then(Scene::change_scale);
        // Every cell's change, where the frame measured one.
        let grid: Option<Vec<u16>> = scale.and(scene).and_then(|scene| {
            (0..(WIDTH / BLOCK) * (HEIGHT / BLOCK))
                .map(|cell| scene.change(cell).map(|sad| sad.luma() as u16))
                .collect()
        });
        // A held input is not analysed again: the grid is the last one's.
        if grid.is_none() || grid == last_grid && repeats > 1 {
            continue;
        }
        let (grid, scale) = (grid.unwrap(), scale.expect("a grid has its scale"));
        let of = (0..index)
            .rev()
            .find(|&earlier| scene_grid(input, &inputs[earlier], scale) == grid);
        let of = of.unwrap_or_else(|| {
            panic!("{codec:?} {params:?}: frame {index}'s scene change is against no earlier input")
        });
        found.push((index, of));
        last_grid = Some(grid);
    }
    found
}

/// Every structure of `codec`.
fn check_codec<B: CodecBackend>(codec: Codec) {
    let name = format!("{codec:?}");
    // A codec's Default may layer or hold by itself (H.264's does).
    let flat = [("layers.count", 1.), ("hold.enable", 0.)];
    let chain = references::<B>(codec, &flat, (1, 1, 1000));
    assert!(chain.len() >= FRAMES - 3, "{name} flat: {chain:?}");
    assert!(
        chain.iter().all(|&(i, of)| of + 1 == i),
        "{name} flat: {chain:?}"
    );

    let twice = [flat[0], flat[1], ("debug.recode_identity", 1.)];
    let recoded = references::<B>(codec, &twice, (1, 1, 1000));
    assert_eq!(recoded, chain, "{name} re-coded");

    // Keys every 4 frames: the frame after a key is measured against it.
    let keyed = references::<B>(codec, &flat, (1, 1, 4));
    assert!(keyed.len() >= FRAMES / 2, "{name} keys: {keyed:?}");
    assert!(
        keyed.iter().all(|&(i, of)| of + 1 == i),
        "{name} keys: {keyed:?}"
    );

    for layers in [2u8, 3] {
        let layered = [
            ("layers.count", f32::from(layers)),
            ("layers.adaptive", 0.),
            ("hold.enable", 0.),
        ];
        let found = references::<B>(codec, &layered, (layers, 1, 1000));
        assert!(found.len() >= FRAMES / 2, "{name} L1T{layers}: {found:?}");
        // A base frame is measured against the base frame before it, a
        // whole period back; the frames between against a nearer one.
        let period = 1usize << (layers - 1);
        let apart = |i: usize, of: usize| i - of;
        assert!(
            found.iter().all(|&(i, of)| apart(i, of) <= period),
            "{name} L1T{layers}: {found:?}"
        );
        assert!(
            found.iter().any(|&(i, of)| apart(i, of) == period),
            "{name} L1T{layers}: no base frame measured a period back: {found:?}"
        );
        assert!(
            found.iter().any(|&(i, of)| apart(i, of) == 1),
            "{name} L1T{layers}: {found:?}"
        );
    }

    // The codec's own Default structure (adaptive layers where it has
    // them), and held repeats: whatever it chooses, each grid is one
    // earlier input's.
    let own = references::<B>(codec, &[], (1, 1, 1000));
    assert!(own.len() >= FRAMES / 3, "{name} default structure: {own:?}");
    let held = [
        ("layers.count", 1.),
        ("hold.enable", 1.),
        ("hold.code_skip", 1.),
    ];
    let repeated = references::<B>(codec, &held, (1, 2, 1000));
    assert!(repeated.len() >= FRAMES / 4, "{name} repeats: {repeated:?}");
}

/// Size of the scalar contents: 5 x 3 superblocks of 64, so the frame
/// scalars are sums over several searches.
const WIDE: (usize, usize) = (320, 192);
/// Rate of the scalar streams: low enough that no reconstruction equals
/// its source.
const WIDE_BPS: u64 = 150_000;
/// The pan's speed, luma samples a frame (one sample at the quarter level).
const PAN: usize = 4;
/// The cut's frame.
const CUT: usize = 7;

/// What the scalar streams show.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Content {
    /// A texture moving [`PAN`] samples a frame.
    Pan,
    /// A fixed texture under temporal noise.
    NoisyStill,
    /// A fixed scene, another one from frame [`CUT`] on.
    Cut,
}

/// A smooth two-dimensional texture, visible at the quarter level.
fn texture(x: usize, y: usize) -> f64 {
    let (x, y) = (x as f64, y as f64);
    128. + 45. * (x * 0.21 + y * 0.13).sin() + 35. * (x * 0.08 - y * 0.17).sin()
}

/// Input `index` of `content`.
fn wide_frame(content: Content, index: usize) -> Picture {
    let mut picture = Picture::new(WIDE.0, WIDE.1, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                *v = match (plane, content) {
                    (PlaneIndex::Y, Content::Pan) => texture(x + PAN * index, y) as u8,
                    (PlaneIndex::Y, Content::NoisyStill) => {
                        let noise = (x * 31 + y * 17 + index * 101) % 7;
                        (texture(x, y) + noise as f64 - 3.) as u8
                    }
                    // Low activity at two far levels: the new scene costs
                    // far more to predict than to code afresh.
                    (PlaneIndex::Y, Content::Cut) => {
                        let level = if index < CUT { 60. } else { 190. };
                        (level + (texture(x, y) - 128.) / 5.) as u8
                    }
                    _ => 128,
                };
            }
        }
    }
    picture
}

/// One coded frame's type and scalars: the camera's horizontal motion, the
/// compensable share and the noisy-still residual.
type Scalars = (FrameType, Option<f32>, Option<f32>, Option<f32>);

/// Code [`FRAMES`] inputs of `content` and report each frame's scalars.
fn scalars<B: CodecBackend>(
    codec: Codec,
    content: Content,
    params: &[(&str, f32)],
    temporal_layers: u8,
) -> Vec<Scalars> {
    let mut encoder = encoder::<B>(codec, WIDE, params, temporal_layers, 1000);
    encoder
        .set_rate_control(RateControlConfig::new(WIDE_BPS))
        .unwrap();
    (0..FRAMES)
        .map(|index| {
            let coded = encoder.encode(&wide_frame(content, index));
            let scene = encoder.last_scene();
            (
                coded.metadata.frame_type,
                scene.and_then(Scene::camera_motion).map(|camera| camera.tx),
                scene.and_then(Scene::compensable_share),
                scene.and_then(Scene::noisy_still_residual),
            )
        })
        .collect()
}

/// The frame scalars of `codec` on a pan, a noisy still and a cut.
fn check_scalars<B: CodecBackend>(codec: Codec) {
    let name = format!("{codec:?}");
    let flat = [("layers.count", 1.), ("hold.enable", 0.)];

    // A pan: the camera moves by the pan, and most of the change is
    // compensated (the structure's limit on the share is 0.40).
    let pan = scalars::<B>(codec, Content::Pan, &flat, 1);
    for (index, &(_, camera, share, residual)) in pan.iter().enumerate().skip(1) {
        let camera = camera.unwrap_or_else(|| panic!("{name} pan {index}: no camera motion"));
        assert!(
            (camera.abs() - PAN as f32).abs() < 1.,
            "{name} pan {index}: {pan:?}"
        );
        assert!(
            share.is_some_and(|s| s > 0.40),
            "{name} pan {index}: {pan:?}"
        );
        assert!(residual.is_some(), "{name} pan {index}: {pan:?}");
    }

    // The same pan in two layers: a base frame measures two frames' motion.
    let layered = [
        ("layers.count", 2.),
        ("layers.adaptive", 0.),
        ("hold.enable", 0.),
    ];
    let pan = scalars::<B>(codec, Content::Pan, &layered, 2);
    let moved = |frames: usize| {
        pan.iter()
            .filter_map(|&(_, camera, ..)| camera)
            .filter(|camera| (camera.abs() - (frames * PAN) as f32).abs() < 1.)
            .count()
    };
    assert!(
        moved(1) >= FRAMES / 3 && moved(2) >= FRAMES / 3,
        "{name} L1T2 pan: {pan:?}"
    );
    assert_eq!(moved(1) + moved(2), FRAMES - 1, "{name} L1T2 pan: {pan:?}");

    // A noisy still: no camera motion, and nothing is compensated (the
    // noisy-still gate's limit on the share is 0.03).
    let still = scalars::<B>(codec, Content::NoisyStill, &flat, 1);
    for (index, &(_, camera, share, residual)) in still.iter().enumerate().skip(1) {
        assert!(
            camera.is_some_and(|c| c.abs() < 0.5),
            "{name} still {index}: {still:?}"
        );
        assert!(
            share.is_some_and(|s| s < 0.03),
            "{name} still {index}: {still:?}"
        );
        assert!(
            residual.is_some_and(|r| r > 0.),
            "{name} still {index}: {still:?}"
        );
    }

    // A cut: the frame is coded as a key, and no other frame is.
    let detect = [
        flat[0],
        flat[1],
        ("scene.detect", 1.),
        ("scene.min_key_interval", 1.),
    ];
    let cut = scalars::<B>(codec, Content::Cut, &detect, 1);
    let keys: Vec<usize> = (0..FRAMES)
        .filter(|&index| cut[index].0 == FrameType::Key)
        .collect();
    assert_eq!(keys, [0, CUT], "{name} cut: {cut:?}");
}

#[test]
fn the_frame_scalars_follow_the_scene_in_every_codec() {
    check_scalars::<nc_h264::H264Backend>(Codec::H264);
    check_scalars::<nc_hevc::HevcBackend>(Codec::Hevc);
    check_scalars::<nc_vvc::VvcBackend>(Codec::Vvc);
    check_scalars::<nc_av1::Av1Backend>(Codec::Av1);
    check_scalars::<nc_vp9::Vp9Backend>(Codec::Vp9);
    check_scalars::<nc_av2::Av2Backend>(Codec::Av2);
}

#[test]
fn the_scene_change_is_against_the_reference_slots_source_in_h264() {
    check_codec::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn the_scene_change_is_against_the_reference_slots_source_in_hevc() {
    check_codec::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn the_scene_change_is_against_the_reference_slots_source_in_vvc() {
    check_codec::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn the_scene_change_is_against_the_reference_slots_source_in_av1() {
    check_codec::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn the_scene_change_is_against_the_reference_slots_source_in_vp9() {
    check_codec::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

#[test]
fn the_scene_change_is_against_the_reference_slots_source_in_av2() {
    check_codec::<nc_av2::Av2Backend>(Codec::Av2);
}
