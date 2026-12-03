//! The scene's change end to end, in every codec and temporal structure:
//! with analysis on the reconstruction, each frame's per-cell change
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
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, CodecBackend, Downsample, Encoder, EncoderConfig, FrameRate, LevelSad, ParamOverrides,
    RateControlConfig, StreamSignal,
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

/// The half level of `picture`'s luma as `downsample` makes it.
fn half_level(picture: &Picture, downsample: Downsample) -> Vec<Vec<u32>> {
    let luma = picture.plane(PlaneIndex::Y).view();
    let at = |x: usize, y: usize| u32::from(luma.row(y)[x]);
    (0..HEIGHT / 2)
        .map(|y| {
            (0..WIDTH / 2)
                .map(|x| match downsample {
                    Downsample::Filtered => {
                        let sum = at(2 * x, 2 * y) + at(2 * x + 1, 2 * y);
                        (sum + at(2 * x, 2 * y + 1) + at(2 * x + 1, 2 * y + 1) + 2) / 4
                    }
                    Downsample::EvenRowsMean => {
                        (at(2 * x, 2 * y) + at(2 * x + 1, 2 * y)).div_ceil(2)
                    }
                    Downsample::Decimated => at(2 * x, 2 * y),
                })
                .collect()
        })
        .collect()
}

/// Every 8x8 cell's change between inputs `a` and `b`, source against
/// source at the half level `downsample` makes, on the luma scale of
/// `scale`: by plain sums.
fn scene_grid(a: &Picture, b: &Picture, downsample: Downsample, scale: LevelSad) -> Vec<u16> {
    let (a, b) = (half_level(a, downsample), half_level(b, downsample));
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

/// Code [`FRAMES`] inputs of `codec`'s Default against its reconstructions
/// with `params` on top (each input `repeats` times in a row), and after
/// every frame that reports a scene grid find the one earlier input the
/// grid was measured against: `(frame, that input)` for each such frame.
/// Panics on a grid that is no earlier input's.
fn references<B: CodecBackend>(
    codec: Codec,
    params: &[(&str, f32)],
    (temporal_layers, repeats, intra_period): (u8, usize, u32),
) -> Vec<(usize, usize)> {
    let mut overrides = ParamOverrides::default();
    overrides.set("analysis.recon_reference", 1.);
    for &(name, value) in params {
        overrides.set(name, value);
    }
    let mut encoder = Encoder::<B>::new(EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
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
    .unwrap();
    encoder
        .set_rate_control(RateControlConfig::new(TARGET_BPS))
        .unwrap();
    let inputs: Vec<Picture> = (0..FRAMES).map(|i| frame(i / repeats * repeats)).collect();
    let kernels = [
        Downsample::Filtered,
        Downsample::EvenRowsMean,
        Downsample::Decimated,
    ];
    let mut found = Vec::new();
    let mut last_grid: Option<Vec<u16>> = None;
    for (index, input) in inputs.iter().enumerate() {
        encoder.encode(input);
        let scene = encoder.last_scene_sads();
        let (grid, scale) = (scene.map(|(grid, _)| grid.to_vec()), scene.map(|s| s.1));
        // A held input is not analysed again: the grid is the last one's.
        if grid.is_none() || grid == last_grid && repeats > 1 {
            continue;
        }
        let (grid, scale) = (grid.unwrap(), scale.expect("a grid has its scale"));
        let of = (0..index).rev().find(|&earlier| {
            kernels
                .iter()
                .any(|&kernel| scene_grid(input, &inputs[earlier], kernel, scale) == grid)
        });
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
