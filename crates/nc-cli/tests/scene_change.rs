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
//! earlier input, cell for cell (each cell's plain level SAD: the level is
//! the unit, nothing scales it), or the reader is wrong. Which earlier
//! input follows from the structure (the previous one on a flat stream, two
//! or four back on a layered base frame, the key after a key, the last
//! coded one after held repeats, the top spatial layer's own previous
//! input), and each structure asserts its own. A change of the coded size
//! ([`the_scene_change_follows_a_coded_resize`]) keeps the grid: on the new
//! geometry at once, and exact again from the second frame.
//!
//! The frame scalars read from the same levels are asserted on three
//! contents per codec ([`check_scalars`]): a pan (the camera's motion at
//! the reference's distance, and a change that motion compensation
//! removes), a noisy still (a change that it does not) and a cut (coded as
//! an inter frame: the scene-cut detector is retired).
//! A frame that ran no quarter-level search of its own (a spatial
//! enhancement layer, whose search centres are the lower layer's vectors)
//! has no evidence for the scalar read from that search, and it is
//! `None` ([`check_spatial`]). The adaptive structure reads the first of
//! them ([`check_adaptive_structure`]).
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, CodecBackend, Encoder, EncoderConfig, FrameRate, FrameType, ParamOverrides,
    RateControlConfig, Scene, StillEvidence, StreamSignal,
};

/// Size of the grid streams' inputs.
const SIZE: (usize, usize) = (128, 64);
const FRAMES: usize = 13;
/// Low enough that the reconstructions differ visibly from their sources.
const TARGET_BPS: u64 = 40_000;
const BLOCK: usize = 8;

/// Input `index` of `width` x `height`: a texture with temporal noise on
/// the left, a texture moving 3 samples a frame on the right, and a level
/// of its own.
fn frame((width, height): (usize, usize), index: usize) -> Picture {
    let mut picture = Picture::new(width, height, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let noise = ((x * 31 + y * 17 + index * 101) % 7) as f64 / 3.;
                *v = if plane != PlaneIndex::Y {
                    128
                } else if x < width / 2 {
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

/// Samples, row by row.
type Samples = Vec<Vec<u32>>;

/// The luma of `picture`.
fn luma(picture: &Picture) -> Samples {
    let view = picture.plane(PlaneIndex::Y).view();
    (0..picture.height())
        .map(|y| {
            let row = &view.row(y)[..picture.width()];
            row.iter().map(|&v| u32::from(v)).collect()
        })
        .collect()
}

/// `samples` at half the size: the rounded mean of each 2x2 box.
fn halved(samples: &Samples) -> Samples {
    let at = |x: usize, y: usize| samples[y][x];
    (0..samples.len() / 2)
        .map(|y| {
            (0..samples[0].len() / 2)
                .map(|x| {
                    let sum = at(2 * x, 2 * y) + at(2 * x + 1, 2 * y);
                    (sum + at(2 * x, 2 * y + 1) + at(2 * x + 1, 2 * y + 1) + 2) / 4
                })
                .collect()
        })
        .collect()
}

/// Every 8x8 cell's change between inputs `a` and `b`, source against
/// source at the half level: the level SAD of each 4x4, by plain sums.
fn scene_grid(a: &Picture, b: &Picture) -> Vec<u16> {
    level_grid(&halved(&luma(a)), &halved(&luma(b)))
}

/// [`scene_grid`] of two inputs given by their half levels `a` and `b`.
fn level_grid(a: &Samples, b: &Samples) -> Vec<u16> {
    let (rows, cols) = (2 * a.len() / BLOCK, 2 * a[0].len() / BLOCK);
    let mut grid = Vec::new();
    for row in 0..rows {
        for col in 0..cols {
            let mut sad = 0;
            for y in row * 4..row * 4 + 4 {
                for x in col * 4..col * 4 + 4 {
                    sad += a[y][x].abs_diff(b[y][x]);
                }
            }
            grid.push(sad as u16);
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

/// The scene grid of the frame `encoder` analysed last: every cell's
/// level SAD on the 8x8 grid of a `width` x `height` picture,
/// where the frame measured one for each of them and for no cell past them.
fn last_grid<B: CodecBackend>(
    encoder: &Encoder<B>,
    (width, height): (usize, usize),
) -> Option<Vec<u16>> {
    let scene = encoder.last_scene()?;
    let cells = (width / BLOCK) * (height / BLOCK);
    let grid: Option<Vec<u16>> = (0..cells)
        .map(|cell| scene.change(cell).map(|sad| sad.level() as u16))
        .collect();
    grid.filter(|_| scene.change(cells).is_none())
}

/// Code [`FRAMES`] inputs of `size` with `codec`'s Default and `params` on
/// top (each input `repeats` times in a row), and after every frame that
/// reports a scene grid find the one earlier input the grid was measured
/// against: `(frame, that input)` for each such frame. Panics on a grid
/// that is no earlier input's.
fn references<B: CodecBackend>(
    codec: Codec,
    size: (usize, usize),
    params: &[(&str, f32)],
    (temporal_layers, repeats, intra_period): (u8, usize, u32),
) -> Vec<(usize, usize)> {
    let mut encoder = encoder::<B>(codec, size, params, temporal_layers, intra_period);
    encoder
        .set_rate_control(RateControlConfig::new(TARGET_BPS))
        .unwrap();
    let inputs: Vec<Picture> = (0..FRAMES)
        .map(|i| frame(size, i / repeats * repeats))
        .collect();
    let mut found = Vec::new();
    let mut last: Option<Vec<u16>> = None;
    for (index, input) in inputs.iter().enumerate() {
        encoder.encode(input);
        // Every cell's change, where the frame measured one.
        let grid = last_grid(&encoder, size);
        // A held input is not analysed again: the grid is the last one's.
        let Some(grid) = grid.filter(|grid| last.as_ref() != Some(grid) || repeats == 1) else {
            continue;
        };
        let of = (0..index)
            .rev()
            .find(|&earlier| scene_grid(input, &inputs[earlier]) == grid);
        let of = of.unwrap_or_else(|| {
            panic!("{codec:?} {params:?}: frame {index}'s scene change is against no earlier input")
        });
        found.push((index, of));
        last = Some(grid);
    }
    found
}

/// Every structure of `codec`.
fn check_codec<B: CodecBackend>(codec: Codec) {
    let name = format!("{codec:?}");
    // A codec's Default may layer or hold by itself (H.264's does).
    let flat = [("layers.count", 1.), ("hold.enable", 0.)];
    let chain = references::<B>(codec, SIZE, &flat, (1, 1, 1000));
    assert!(chain.len() >= FRAMES - 3, "{name} flat: {chain:?}");
    assert!(
        chain.iter().all(|&(i, of)| of + 1 == i),
        "{name} flat: {chain:?}"
    );

    let twice = [flat[0], flat[1], ("debug.recode_identity", 1.)];
    let recoded = references::<B>(codec, SIZE, &twice, (1, 1, 1000));
    assert_eq!(recoded, chain, "{name} re-coded");

    // Keys every 4 frames: the frame after a key is measured against it.
    let keyed = references::<B>(codec, SIZE, &flat, (1, 1, 4));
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
        let found = references::<B>(codec, SIZE, &layered, (layers, 1, 1000));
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
    let own = references::<B>(codec, SIZE, &[], (1, 1, 1000));
    assert!(own.len() >= FRAMES / 3, "{name} default structure: {own:?}");
    let held = [
        ("layers.count", 1.),
        ("hold.enable", 1.),
        ("hold.code_skip", 1.),
    ];
    let repeated = references::<B>(codec, SIZE, &held, (1, 2, 1000));
    assert!(repeated.len() >= FRAMES / 4, "{name} repeats: {repeated:?}");
}

/// Spatial layers of `codec` (`layers` of them, each twice the one below):
/// the encoder's last scene is the top layer's, which reads the stream-size
/// input in place and is measured against its own previous input's source,
/// never against the lower layer it also predicts from.
fn check_spatial<B: CodecBackend>(codec: Codec, layers: u8) {
    let name = format!("{codec:?} L{layers}T1");
    let size = (SIZE.0 << (layers - 1), SIZE.1 << (layers - 1));
    let spatial = [
        ("spatial.layers", f32::from(layers)),
        ("layers.count", 1.),
        ("hold.enable", 0.),
    ];
    let chain = references::<B>(codec, size, &spatial, (1, 1, 1000));
    assert!(chain.len() >= FRAMES - 3, "{name}: {chain:?}");
    assert!(
        chain.iter().all(|&(i, of)| of + 1 == i),
        "{name}: {chain:?}"
    );

    // The top layer's search centres are the lower layer's vectors
    // (`Analyzer::analyze_source_spatial`): it runs no quarter-level search
    // of its own, so on a pan (every superblock searched) the scalar read
    // from that search has no evidence.
    let pan = scalars::<B>(codec, (Content::Pan, FRAMES), &spatial, 1);
    for (index, frame) in pan.iter().enumerate() {
        assert_eq!(frame.compensable, None, "{name} pan {index}: {pan:?}");
    }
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
/// The first moving frame of [`Content::StillThenPan`].
const PAN_START: usize = 8;
/// Frames of the adaptive structure's streams: the pan lasts long enough
/// for the structure's slow average to pass its limit.
const LONG_FRAMES: usize = 64;

/// What the scalar streams show.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Content {
    /// A texture moving [`PAN`] samples a frame.
    Pan,
    /// A fixed texture under temporal noise.
    NoisyStill,
    /// A fixed scene, another one from frame [`CUT`] on.
    Cut,
    /// A fixed texture, moving as [`Content::Pan`] from frame
    /// [`PAN_START`] on.
    StillThenPan,
    /// A fixed detailed texture under strong grain drawn afresh every frame
    /// (sensor noise), moving as [`Content::Pan`] from frame
    /// [`NOISY_PAN_START`] on.
    GrainThenPan,
}

/// The first moving frame of [`Content::GrainThenPan`].
const NOISY_PAN_START: usize = 32;

/// A fixed hash of (`x`, `y`) in `0..256`.
fn hash(x: usize, y: usize) -> f64 {
    let mut h = (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (y as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    h ^= h >> 29;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 32;
    (h % 256) as f64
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
                    (PlaneIndex::Y, Content::StillThenPan) => {
                        texture(x + PAN * index.saturating_sub(PAN_START - 1), y) as u8
                    }
                    (PlaneIndex::Y, Content::GrainThenPan) => {
                        let shift = PAN * index.saturating_sub(NOISY_PAN_START - 1);
                        let scene = 0.7 * texture(x + shift, y) + 0.3 * hash(x + shift, y);
                        // Columns 10000 apart: a fresh grain every frame.
                        let grain = 30. * (2. * hash(x + 10_000 * index, y) / 255. - 1.);
                        (scene + grain).clamp(0., 255.) as u8
                    }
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

/// One coded frame's type, temporal layer and scalars.
#[derive(Debug, Clone, Copy)]
struct Scalars {
    frame_type: FrameType,
    layer: u8,
    /// The camera's horizontal motion.
    camera: Option<f32>,
    /// `Scene::compensable_share`.
    compensable: Option<f32>,
    /// `Scene::still_evidence`: counted only on the frames the noisy-still
    /// gate samples.
    still: Option<StillEvidence>,
}

/// Code `frames` inputs of `content` and report each frame's scalars.
fn scalars<B: CodecBackend>(
    codec: Codec,
    (content, frames): (Content, usize),
    params: &[(&str, f32)],
    temporal_layers: u8,
) -> Vec<Scalars> {
    let mut encoder = encoder::<B>(codec, WIDE, params, temporal_layers, 1000);
    encoder
        .set_rate_control(RateControlConfig::new(WIDE_BPS))
        .unwrap();
    (0..frames)
        .map(|index| {
            let coded = encoder.encode(&wide_frame(content, index));
            let scene = encoder.last_scene();
            Scalars {
                frame_type: coded.metadata.frame_type,
                layer: coded.metadata.temporal_layer,
                camera: scene.and_then(Scene::camera_motion).map(|camera| camera.tx),
                compensable: scene.and_then(Scene::compensable_share),
                still: scene.and_then(Scene::still_evidence),
            }
        })
        .collect()
}

/// The frame scalars of `codec` on a pan, a noisy still and a cut.
fn check_scalars<B: CodecBackend>(codec: Codec) {
    let name = format!("{codec:?}");
    let flat = [("layers.count", 1.), ("hold.enable", 0.)];

    // A pan: the camera moves by the pan, and most of the change is
    // compensated (the structure's limit on the share is 0.40).
    let pan = scalars::<B>(codec, (Content::Pan, FRAMES), &flat, 1);
    for (index, frame) in pan.iter().enumerate().skip(1) {
        let camera = frame
            .camera
            .unwrap_or_else(|| panic!("{name} pan {index}: no camera motion"));
        assert!(
            (camera.abs() - PAN as f32).abs() < 1.,
            "{name} pan {index}: {pan:?}"
        );
        assert!(
            frame.compensable.is_some_and(|s| s > 0.40),
            "{name} pan {index}: {pan:?}"
        );
    }

    // The same pan in two layers: a base frame measures two frames' motion.
    let layered = [
        ("layers.count", 2.),
        ("layers.adaptive", 0.),
        ("hold.enable", 0.),
    ];
    let pan = scalars::<B>(codec, (Content::Pan, FRAMES), &layered, 2);
    let moved = |frames: usize| {
        pan.iter()
            .filter_map(|frame| frame.camera)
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
    let still = scalars::<B>(codec, (Content::NoisyStill, FRAMES), &flat, 1);
    for (index, frame) in still.iter().enumerate().skip(1) {
        assert!(
            frame.camera.is_some_and(|c| c.abs() < 0.5),
            "{name} still {index}: {still:?}"
        );
        assert!(
            frame.compensable.is_some_and(|s| s < 0.03),
            "{name} still {index}: {still:?}"
        );
    }

    // A cut is coded as an inter frame: only the first frame is a key, and
    // the retired detector's switch still loads and changes nothing.
    let cut = scalars::<B>(codec, (Content::Cut, FRAMES), &flat, 1);
    assert_eq!(keys(&cut), [0], "{name} cut: {cut:?}");
    let detect = [flat[0], flat[1], ("scene.detect", 1.)];
    let retired = scalars::<B>(codec, (Content::Cut, FRAMES), &detect, 1);
    assert_eq!(
        keys(&retired),
        [0],
        "{name} cut, scene.detect=1: {retired:?}"
    );
}

/// The frames of `stream` coded as keys.
fn keys(stream: &[Scalars]) -> Vec<usize> {
    (0..stream.len())
        .filter(|&index| stream[index].frame_type == FrameType::Key)
        .collect()
}

/// The adaptive structure with only its compensable-share gate live
/// (`TemporalStructure::choose_pattern`), on a still scene that starts to
/// pan. Its running average of the share takes a frame's value only where
/// the frame has one (`TemporalStructure::observe`): the top-layer frames
/// of the pan raise the average past the limit and the stream turns flat.
fn check_adaptive_structure<B: CodecBackend>(codec: Codec) {
    let name = format!("{codec:?}");
    let adaptive = [
        ("layers.count", 2.),
        ("layers.adaptive", 1.),
        ("layers.adaptive_max_compensable", 0.40),
        ("layers.adaptive_max_camera_motion", 64.),
        ("layers.adaptive_max_camera_jitter", 64.),
        ("layers.adaptive_noise_max_motion", 0.),
        ("layers.adaptive_max_inheritance_loss", 4.),
        ("layers.adaptive_max_repeat_share", 1.),
        ("layers.adaptive_max_static", 1.),
        ("layers.adaptive_min_still", 0.),
        ("layers.adaptive_min_quantizer", 0.),
        ("hold.enable", 0.),
    ];
    let content = (Content::StillThenPan, LONG_FRAMES);
    let top_layer = |stream: &[Scalars], frames: std::ops::Range<usize>| {
        frames.filter(|&index| stream[index].layer > 0).count()
    };
    let end = LONG_FRAMES - FRAMES..LONG_FRAMES;
    let stream = scalars::<B>(codec, content, &adaptive, 2);
    assert!(
        top_layer(&stream, 0..PAN_START) > 0,
        "{name}: never layered: {stream:?}"
    );
    assert_eq!(
        top_layer(&stream, end),
        0,
        "{name}: still layered: {stream:?}"
    );
}

/// The noisy-still veto through the frame scheduler, with every other
/// adaptive gate off: a still detailed scene under strong fresh grain each
/// frame is measured still and coded flat; the gate samples one frame in
/// four, so frames it skips lie between measured ones and leave its
/// average alone; when the scene starts to pan, the first sample after it
/// lifts the veto within a bounded number of frames (external review
/// 2026-12-04, finding 3).
#[test]
fn the_noisy_still_veto_holds_on_grain_and_lifts_on_a_pan() {
    let name = "H264";
    let gate = [
        ("layers.count", 2.),
        ("layers.adaptive", 1.),
        ("layers.adaptive_max_compensable", 1.),
        ("layers.adaptive_max_camera_motion", 64.),
        ("layers.adaptive_max_camera_jitter", 64.),
        ("layers.adaptive_noise_max_motion", 0.01),
        ("layers.adaptive_max_inheritance_loss", 4.),
        ("layers.adaptive_max_repeat_share", 1.),
        ("layers.adaptive_max_static", 1.),
        ("layers.adaptive_min_still", 0.),
        ("layers.adaptive_min_quantizer", 0.),
        ("hold.enable", 0.),
    ];
    let stream = scalars::<nc_h264::H264Backend>(
        Codec::H264,
        (Content::GrainThenPan, LONG_FRAMES),
        &gate,
        2,
    );
    let top_layer =
        |frames: std::ops::Range<usize>| frames.filter(|&index| stream[index].layer > 0).count();
    // Measured still, sampled sparsely.
    let sampled: Vec<usize> = (1..NOISY_PAN_START)
        .filter(|&index| stream[index].still.is_some())
        .collect();
    assert!(sampled.len() >= 4, "{name}: {stream:?}");
    assert!(
        sampled.windows(2).all(|pair| pair[1] - pair[0] > 1),
        "{name}: sampled {sampled:?}"
    );
    for &index in &sampled {
        let still = stream[index].still.unwrap();
        assert!(
            still.supported_motion().is_some_and(|motion| motion < 0.01),
            "{name} frame {index}: {still:?}"
        );
    }
    // Flat once the first samples are in, layered soon after the pan.
    assert_eq!(top_layer(12..NOISY_PAN_START), 0, "{name}: {stream:?}");
    assert!(
        top_layer(NOISY_PAN_START..NOISY_PAN_START + 12) > 0,
        "{name}: the veto held on the pan: {stream:?}"
    );
}

/// A requested key in a continuing noisy still keeps the noisy-still
/// evidence (it may be loss recovery or a new receiver in the same scene):
/// the veto holds through it, and the frames after it stay flat.
#[test]
fn a_requested_key_keeps_the_noisy_still_veto() {
    const KEY: usize = 16;
    let gate = [
        ("layers.count", 2.),
        ("layers.adaptive", 1.),
        ("layers.adaptive_max_compensable", 1.),
        ("layers.adaptive_max_camera_motion", 64.),
        ("layers.adaptive_max_camera_jitter", 64.),
        ("layers.adaptive_noise_max_motion", 0.01),
        ("layers.adaptive_max_inheritance_loss", 4.),
        ("layers.adaptive_max_repeat_share", 1.),
        ("layers.adaptive_max_static", 1.),
        ("layers.adaptive_min_still", 0.),
        ("layers.adaptive_min_quantizer", 0.),
        ("hold.enable", 0.),
    ];
    let mut encoder = encoder::<nc_h264::H264Backend>(Codec::H264, WIDE, &gate, 2, 1000);
    encoder
        .set_rate_control(RateControlConfig::new(WIDE_BPS))
        .unwrap();
    let coded: Vec<(FrameType, u8)> = (0..NOISY_PAN_START)
        .map(|index| {
            if index == KEY {
                encoder.request_keyframe();
            }
            let frame = encoder.encode(&wide_frame(Content::GrainThenPan, index));
            (frame.metadata.frame_type, frame.metadata.temporal_layer)
        })
        .collect();
    assert_eq!(coded[KEY].0, FrameType::Key, "{coded:?}");
    assert!(
        coded[12..].iter().all(|&(_, layer)| layer == 0),
        "the requested key reset the veto: {coded:?}"
    );
}

/// v0.12.0's noisy-still limits through configuration loading and the
/// frame scheduler (external review 2026-12-04, third round, finding 2): its
/// off spellings switch today's gate off, so the grain layers before the pan;
/// its former defaults leave the veto; a tuned value is refused.
#[test]
fn the_retired_noise_gate_limits_load_as_off_or_former_defaults_only() {
    type B = nc_h264::H264Backend;
    let gate = [
        ("layers.count", 2.),
        ("layers.adaptive", 1.),
        ("layers.adaptive_max_compensable", 1.),
        ("layers.adaptive_max_camera_motion", 64.),
        ("layers.adaptive_max_camera_jitter", 64.),
        ("layers.adaptive_max_inheritance_loss", 4.),
        ("layers.adaptive_max_repeat_share", 1.),
        ("layers.adaptive_max_static", 1.),
        ("layers.adaptive_min_still", 0.),
        ("layers.adaptive_min_quantizer", 0.),
        ("hold.enable", 0.),
    ];
    let still_top_layer = |retired: &[(&'static str, f32)]| {
        let settings: Vec<_> = gate.iter().chain(retired).copied().collect();
        let stream = scalars::<B>(
            Codec::H264,
            (Content::GrainThenPan, LONG_FRAMES),
            &settings,
            2,
        );
        (12..NOISY_PAN_START)
            .filter(|&index| stream[index].layer > 0)
            .count()
    };
    for off in [
        ("layers.adaptive_max_noise_residual", 64.),
        ("layers.adaptive_noise_compensable", 0.),
    ] {
        assert!(still_top_layer(&[off]) > 0, "{off:?} left the veto on");
    }
    assert_eq!(
        still_top_layer(&[
            ("layers.adaptive_max_noise_residual", 1.8),
            ("layers.adaptive_noise_compensable", 0.2),
        ]),
        0,
        "the former defaults switched the veto off"
    );
    for tuned in [
        ("layers.adaptive_max_noise_residual", 2.1),
        ("layers.adaptive_noise_compensable", 0.1),
    ] {
        let mut overrides = ParamOverrides::default();
        overrides.set(tuned.0, tuned.1);
        let error = nc_encoder::validate_params::<B>(&overrides).expect_err("refused");
        assert!(
            error
                .to_string()
                .contains("layers.adaptive_noise_max_motion"),
            "{error}"
        );
    }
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
fn the_adaptive_structure_turns_flat_on_a_pan_in_every_codec() {
    check_adaptive_structure::<nc_h264::H264Backend>(Codec::H264);
    check_adaptive_structure::<nc_hevc::HevcBackend>(Codec::Hevc);
    check_adaptive_structure::<nc_vvc::VvcBackend>(Codec::Vvc);
    check_adaptive_structure::<nc_av1::Av1Backend>(Codec::Av1);
    check_adaptive_structure::<nc_vp9::Vp9Backend>(Codec::Vp9);
    check_adaptive_structure::<nc_av2::Av2Backend>(Codec::Av2);
}

/// Spatial layers are AV1's (two or three) and VP9's (two):
/// `CodecBackend::max_spatial_layers`.
#[test]
fn the_top_spatial_layer_is_measured_against_its_own_previous_input() {
    check_spatial::<nc_av1::Av1Backend>(Codec::Av1, 2);
    check_spatial::<nc_av1::Av1Backend>(Codec::Av1, 3);
    check_spatial::<nc_vp9::Vp9Backend>(Codec::Vp9, 2);
}

/// The frames the coded size changes at: to half the stream size, and back.
const HALVED_AT: usize = 4;
const RESTORED_AT: usize = 9;

/// `Encoder::set_coded_resolution` (scaled references: AV1's) resamples
/// the analyzer's stored source levels to the new size
/// (`Analyzer::resize`), so the frame at the switch still has a reference
/// to measure against: a grid on the new geometry at once, a resampled
/// level's (not asserted cell for cell). From the next frame on both
/// levels are the coded-size sources' own, and the grid is exact again: at
/// half size the coded source is the input's 2x2 means
/// (`Dsp::downscale_2x`).
#[test]
fn the_scene_change_follows_a_coded_resize() {
    let flat = [("layers.count", 1.), ("hold.enable", 0.)];
    let mut encoder = encoder::<nc_av1::Av1Backend>(Codec::Av1, SIZE, &flat, 1, 1000);
    encoder
        .set_rate_control(RateControlConfig::new(TARGET_BPS))
        .unwrap();
    let half = (SIZE.0 / 2, SIZE.1 / 2);
    let mut size = SIZE;
    // The coded source's half level of the previous input.
    let mut previous: Option<Samples> = None;
    for index in 0..FRAMES {
        let switched = index == HALVED_AT || index == RESTORED_AT;
        if switched {
            size = if index == HALVED_AT { half } else { SIZE };
            encoder.set_coded_resolution(size.0, size.1).unwrap();
        }
        let input = frame(SIZE, index);
        encoder.encode(&input);
        let input = luma(&input);
        let coded = if size == SIZE { input } else { halved(&input) };
        let level = halved(&coded);
        if let Some(previous) = previous.as_ref() {
            let grid = last_grid(&encoder, size)
                .unwrap_or_else(|| panic!("frame {index}: no scene grid at {size:?}"));
            if !switched {
                assert_eq!(grid, level_grid(&level, previous), "frame {index}");
            }
        }
        previous = Some(level);
    }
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
