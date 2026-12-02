//! Analysis on the reconstruction end to end, in every codec: each coded
//! reference's error grid (`nc_analysis::reference_error`) reaches the
//! analyzer through the encoder, and is what it says it is: the 4x4 quarter
//! SADs between the frame's reconstruction and its own source.
//!
//! The pieces had unit tests when the plumbing first landed (a16f6825a),
//! yet no real encode measured a grid: the encoder asked its analyzer
//! whether to measure while the analyzer was moved out for the frame. These
//! tests go through `Encoder::encode`, flat, layered and with every frame
//! coded twice, so the grid cannot go missing unseen again.
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, CodecBackend, Encoder, EncoderConfig, FrameRate, MAX_REFERENCE_SLOTS, ParamOverrides,
    RateControlConfig, ReferenceError, StreamSignal,
};

const WIDTH: usize = 128;
const HEIGHT: usize = 64;
const FRAMES: usize = 12;
/// Low enough that the reconstructions differ visibly from their sources.
const TARGET_BPS: u64 = 40_000;
/// Side of the grid's blocks, and of their quarters.
const BLOCK: usize = 8;
const QUARTER: usize = 4;

/// Frame `index`: a fixed texture with a little temporal noise on the left,
/// a texture moving 3 samples per frame on the right.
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
                    (120. + 40. * (xf * 0.7 + yf * 0.3).sin() + 30. * (yf * 1.1).sin() + noise)
                        as u8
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

/// The quarter SADs of every 8x8 luma block between `source` and its
/// `reconstruction`, in raster order, by plain sums.
fn quarter_sads(source: &Picture, reconstruction: &Picture) -> Vec<[u16; 4]> {
    let (a, b) = (
        source.plane(PlaneIndex::Y).view(),
        reconstruction.plane(PlaneIndex::Y).view(),
    );
    let mut grid = Vec::new();
    for row in 0..HEIGHT / BLOCK {
        for col in 0..WIDTH / BLOCK {
            let mut quads = [0u16; 4];
            for y in 0..BLOCK {
                for x in 0..BLOCK {
                    let (px, py) = (col * BLOCK + x, row * BLOCK + y);
                    quads[2 * (y / QUARTER) + x / QUARTER] +=
                        u16::from(a.row(py)[px].abs_diff(b.row(py)[px]));
                }
            }
            grid.push(quads);
        }
    }
    grid
}

/// `error` as a flat grid.
fn measured(error: &ReferenceError) -> Vec<[u16; 4]> {
    (0..error.rows())
        .flat_map(|row| error.row(row).to_vec())
        .collect()
}

/// Code [`FRAMES`] frames of `codec`'s Default against its reconstructions
/// with `params` on top, and check after every frame that each reference
/// slot's grid is the quarter SADs of one of the frames coded so far
/// against its own source, that the newest frame's grid is in a slot
/// whenever the frame before was a reference for it, and that the grids
/// are not all zero. Each input comes `repeats` times in a row. Returns how
/// many distinct frames' grids were seen.
fn check<B: CodecBackend>(
    codec: Codec,
    params: &[(&str, f32)],
    (temporal_layers, repeats): (u8, usize),
) -> usize {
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
        intra_period: 1000,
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
    let mut expected: Vec<Vec<[u16; 4]>> = Vec::new();
    let mut seen = [false; FRAMES];
    for index in 0..FRAMES {
        let source = frame(index / repeats * repeats);
        encoder.encode(&source);
        expected.push(quarter_sads(&source, encoder.reconstruction()));
        let grids: Vec<_> = (0..MAX_REFERENCE_SLOTS)
            .filter_map(|slot| encoder.reference_error(slot))
            .map(measured)
            .collect();
        assert!(
            !grids.is_empty(),
            "{codec:?} {params:?}: no slot holds an error grid after frame {index}"
        );
        for grid in &grids {
            let of = expected.iter().position(|frame| frame == grid);
            let of = of.unwrap_or_else(|| {
                panic!("{codec:?} {params:?}: a grid after frame {index} is no coded frame's")
            });
            seen[of] = true;
        }
    }
    assert!(
        expected.iter().flatten().flatten().any(|&sad| sad > 0),
        "{codec:?}: the reconstructions equal their sources, nothing is tested"
    );
    seen.iter().filter(|&&seen| seen).count()
}

/// The streams of one codec: flat (every frame a reference), every frame
/// coded twice (the grid is the kept coding's), two temporal layers (the
/// grids are the base frames'), and every input repeated with frame hold
/// coding its repeats (a held frame leaves the grids as they are, a coded
/// repeat measures its own).
fn check_codec<B: CodecBackend>(codec: Codec) {
    // A codec's Default may layer or hold by itself (H.264's does).
    let flat = [("layers.count", 1.), ("hold.enable", 0.)];
    assert_eq!(check::<B>(codec, &flat, (1, 1)), FRAMES, "{codec:?} flat");
    let twice = [flat[0], flat[1], ("debug.recode_identity", 1.)];
    assert_eq!(
        check::<B>(codec, &twice, (1, 1)),
        FRAMES,
        "{codec:?} re-coded"
    );
    let layered = [
        ("layers.count", 2.),
        ("layers.adaptive", 0.),
        ("hold.enable", 0.),
    ];
    let bases = check::<B>(codec, &layered, (2, 1));
    assert!(
        (FRAMES / 2..FRAMES).contains(&bases),
        "{codec:?} layered: {bases} frames' grids seen"
    );
    let held = [
        ("layers.count", 1.),
        ("hold.enable", 1.),
        ("hold.code_skip", 1.),
    ];
    let coded = check::<B>(codec, &held, (1, 2));
    assert!(
        coded >= FRAMES / 2,
        "{codec:?} repeats: {coded} frames' grids seen"
    );
}

#[test]
fn every_reference_carries_its_error_grid_in_h264() {
    check_codec::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn every_reference_carries_its_error_grid_in_hevc() {
    check_codec::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn every_reference_carries_its_error_grid_in_vvc() {
    check_codec::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn every_reference_carries_its_error_grid_in_av1() {
    check_codec::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn every_reference_carries_its_error_grid_in_vp9() {
    check_codec::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

#[test]
fn every_reference_carries_its_error_grid_in_av2() {
    check_codec::<nc_av2::Av2Backend>(Codec::Av2);
}
