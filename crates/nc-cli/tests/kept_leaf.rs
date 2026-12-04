//! `CodecBackend::kept_leaf` on every backend: what each codec reports of
//! the leaf it just coded matches what it coded. One superblock-sized
//! picture, a key frame, then one inter frame per case coded by hand
//! against the key's reconstruction: a zero-vector block on an unchanged
//! picture (no residual), a zero-vector block on a changed one (luma
//! residual), a block moved by whole samples (its vector), and an intra
//! block (no inter prediction). Each frame's `coded_skip_share`, read
//! after `commit_frame` as the engine reads it, is the share of its one
//! leaf with no residual: all of it for the unchanged picture, none for the
//! changed one.
use nc_common::{Picture, PlaneIndex, Source};
use nc_encoder::{
    Block, BlockDecision, Codec, CodecBackend, EncoderConfig, FramePlan, FrameRate, FrameType,
    KeptLeaf, Mv, ParamOverrides, PredictionMode, StreamSignal,
};

/// The codec's quantizer for a moderate step.
fn quantizer(codec: Codec) -> u32 {
    match codec {
        Codec::H264 | Codec::Hevc => 30,
        Codec::Vvc => 32,
        _ => 120,
    }
}

/// A smooth textured picture of side `side`, shifted right by `shift`
/// samples and with `offset` added to luma.
fn picture(side: usize, shift: usize, offset: u8) -> Picture {
    let mut picture = Picture::new(side, side, 64).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        let (width, height) = (view.width(), view.height());
        for y in 0..height {
            for (x, v) in view.row_mut(y).iter_mut().enumerate().take(width) {
                let x = x + shift;
                *v = if plane == PlaneIndex::Y {
                    (40 + (x * 3 + y * 2) % 120) as u8 + offset
                } else {
                    (100 + (x + y) % 40) as u8
                };
            }
        }
    }
    picture
}

/// What `B` reports after coding its one superblock of frame `index` as
/// `mode` from `source` against `reference`: the kept leaf, the
/// reconstruction and the frame's skip share.
fn coded<B: CodecBackend>(
    backend: &mut B,
    (index, quantizer): (u64, u32),
    mode: PredictionMode,
    (source, reference): (&Picture, Option<&Picture>),
) -> (KeptLeaf, Picture, f32) {
    let side = 1usize << backend.superblock_log2();
    backend.begin_frame(&FramePlan {
        index,
        frame_type: if reference.is_some() {
            FrameType::Inter
        } else {
            FrameType::Key
        },
        quantizer,
        references: nc_encoder::FrameReferences::FLAT,
        lambda_scale: 1.0,
        block_qp: false,
    });
    let block = Block::square(0, 0, backend.superblock_log2());
    let mut recon = Picture::new(side, side, 64).unwrap();
    backend.begin_superblock(0, 0);
    if backend.superblock_log2() > backend.min_block_log2() {
        backend.write_partition(&block, false);
    }
    backend.encode_block(
        &block,
        &BlockDecision::new(mode),
        &Source::from(source),
        reference,
        &mut recon,
    );
    let kept = backend.kept_leaf(&block);
    let _ = backend.end_frame();
    backend.commit_frame();
    recon.extend_borders();
    (kept, recon, backend.coded_skip_share())
}

fn check<B: CodecBackend>(codec: Codec) {
    let q = quantizer(codec);
    let probe = B::new(&config(codec, 64)).unwrap();
    let side = 1usize << probe.superblock_log2();
    let mut backend = B::new(&config(codec, side)).unwrap();
    let still = picture(side, 0, 0);
    let (_, key, _) = coded(
        &mut backend,
        (0, q),
        PredictionMode::IntraDc,
        (&still, None),
    );
    // The key's reconstruction itself: nothing to code at the zero vector.
    let (kept, _, share) = coded(
        &mut backend,
        (1, q),
        PredictionMode::Inter(Mv::ZERO),
        (&key, Some(&key)),
    );
    let inter = kept.inter.expect("an inter leaf");
    assert!(inter.primary && inter.mv == Mv::ZERO, "{codec:?}: {kept:?}");
    assert!(
        !kept.luma_residual && kept.zero_copy(),
        "{codec:?}: {kept:?}"
    );
    assert!(
        (share - 1.0).abs() < f32::EPSILON,
        "{codec:?}: skip share {share}"
    );
    // A strong luma change at the zero vector: a residual.
    let changed = picture(side, 0, 60);
    let (kept, _, share) = coded(
        &mut backend,
        (2, q),
        PredictionMode::Inter(Mv::ZERO),
        (&changed, Some(&key)),
    );
    assert!(
        kept.luma_residual && !kept.zero_copy(),
        "{codec:?}: {kept:?}"
    );
    assert!(share.abs() < f32::EPSILON, "{codec:?}: skip share {share}");
    // Moved by two whole samples: that vector, from the primary reference.
    let moved = Mv::from_full_pel(2, 0);
    let (kept, _, _) = coded(
        &mut backend,
        (3, q),
        PredictionMode::Inter(moved),
        (&picture(side, 2, 0), Some(&key)),
    );
    let inter = kept.inter.expect("an inter leaf");
    assert_eq!((inter.primary, inter.mv), (true, moved), "{codec:?}");
    assert!(!kept.zero_copy(), "{codec:?}");
    // Intra: no inter prediction.
    let (kept, _, _) = coded(
        &mut backend,
        (4, q),
        PredictionMode::IntraDc,
        (&changed, Some(&key)),
    );
    assert!(kept.inter.is_none(), "{codec:?}: {kept:?}");
}

fn config(codec: Codec, side: usize) -> EncoderConfig {
    EncoderConfig {
        codec,
        width: side,
        height: side,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: quantizer(codec),
        intra_period: 60,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params: ParamOverrides::default(),
    }
}

#[test]
fn h264_reports_what_it_coded() {
    check::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn hevc_reports_what_it_coded() {
    check::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn vvc_reports_what_it_coded() {
    check::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn av1_reports_what_it_coded() {
    check::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn vp9_reports_what_it_coded() {
    check::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

#[test]
fn av2_reports_what_it_coded() {
    check::<nc_av2::Av2Backend>(Codec::Av2);
}
