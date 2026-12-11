//! `CodecBackend::kept_leaf` on every backend: what each codec reports of
//! the leaf it just coded matches what it coded. One superblock-sized
//! picture, a key frame, then one inter frame per case coded by hand
//! against the key's reconstruction: a zero-vector block on an unchanged
//! picture (no residual), a zero-vector block on a changed one (luma
//! residual), a block moved by whole samples (its vector), and an intra
//! block (no inter prediction); then two residual edge cases: an intra
//! block whose residual is a uniform offset (DC alone: H.264 `I_16x16`
//! codes it outside the coded block pattern) and a zero-vector change below
//! the largest quantizer's dead zone (an AV1 transform tree whose leaves
//! all have EOB 0 codes no residual). Each frame's `coded_skip_share`, read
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
    // Intra DC over a flat picture: the first block predicts mid-grey, so
    // the uniform offset is a DC-only luma residual.
    let mut fresh = B::new(&config(codec, side)).unwrap();
    let (kept, _, share) = coded(
        &mut fresh,
        (0, q),
        PredictionMode::IntraDc,
        (&flat(side, FLAT_OFFSET), None),
    );
    assert!(kept.luma_residual, "{codec:?} DC-only intra: {kept:?}");
    assert!(share.abs() < f32::EPSILON, "{codec:?}: skip share {share}");
    // The key's reconstruction with one level more of luma, at the zero
    // vector and the largest quantizer: a residual of exactly one level,
    // which quantises to zero, so no luma residual is coded.
    let mut one_level = key.clone();
    let mut luma = one_level.plane_mut(PlaneIndex::Y).view_mut();
    for y in 0..luma.height() {
        for v in luma.row_mut(y).iter_mut() {
            *v = v.saturating_add(1);
        }
    }
    let (kept, _, _) = coded(
        &mut backend,
        (5, max_quantizer(codec)),
        PredictionMode::Inter(Mv::ZERO),
        (&one_level, Some(&key)),
    );
    assert!(!kept.luma_residual, "{codec:?} all-zero levels: {kept:?}");
}

/// Luma above mid-grey by this much: a DC-only residual against a mid-grey
/// prediction, well above any codec's step at [`quantizer`].
const FLAT_OFFSET: u8 = 48;

/// A `side`-square picture at mid-grey, its luma raised by `luma_offset`.
fn flat(side: usize, luma_offset: u8) -> Picture {
    let mut picture = Picture::new(side, side, 64).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        let value = if plane == PlaneIndex::Y {
            128 + luma_offset
        } else {
            128
        };
        for y in 0..view.height() {
            view.row_mut(y).fill(value);
        }
    }
    picture
}

/// The codec's largest quantizer (`encoder/construct.rs` `max_quantizer`).
fn max_quantizer(codec: Codec) -> u32 {
    match codec {
        Codec::Av1 | Codec::Vp9 | Codec::Av2 => 255,
        Codec::Vvc => 63,
        Codec::H264 | Codec::Hevc => 51,
    }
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

#[test]
fn h264_counts_an_intra_16x16_luma_dc_block_in_both_entropy_coders() {
    // The first macroblock, intra DC (predicting mid-grey) over flat luma
    // 176 and mid-grey chroma: an I_16x16 luma DC block with no AC and no
    // chroma, outside the coded block pattern (§7.3.5.3). CABAC records its
    // coded_block_flag, CAVLC its TotalCoeff. A mid-grey picture is the
    // control: nothing to code.
    for cavlc in [0.0, 1.0] {
        for (offset, residual) in [(FLAT_OFFSET, true), (0, false)] {
            let mut config = config(Codec::H264, 16);
            config.params.set("h264.cavlc", cavlc);
            let mut backend = nc_h264::H264Backend::new(&config).unwrap();
            let (kept, _, share) = coded(
                &mut backend,
                (0, quantizer(Codec::H264)),
                PredictionMode::IntraDc,
                (&flat(16, offset), None),
            );
            let case = format!("cavlc {cavlc}, luma {}: {kept:?}", 128 + offset);
            assert!(kept.inter.is_none(), "{case}");
            assert_eq!(kept.luma_residual, residual, "{case}");
            assert!(!kept.chroma_residual, "{case}");
            let expected_share = if residual { 0.0 } else { 1.0 };
            assert!(
                (share - expected_share).abs() < f32::EPSILON,
                "{case}: share {share}"
            );
        }
    }
}

/// One candidate of a node trial over the whole superblock of an open
/// inter frame: `mode` from `source`, coded into `recon`; the trial's
/// summary after it.
fn trial_candidate<B: CodecBackend>(
    backend: &mut B,
    mode: PredictionMode,
    (source, reference): (&Picture, &Picture),
    recon: &mut Picture,
) -> nc_encoder::NodeTrialSummary {
    let block = Block::square(0, 0, backend.superblock_log2());
    if backend.superblock_log2() > backend.min_block_log2() {
        backend.write_partition(&block, false);
    }
    backend.encode_block(
        &block,
        &BlockDecision::new(mode),
        &Source::from(source),
        Some(reference),
        recon,
    );
    backend
        .node_trial_summary()
        .expect("a backend with node trials reports one")
}

/// A node trial's summary counts what the coding since the trial began
/// coded (`CodecBackend::node_trial_summary`, review of 96deed241): nothing
/// for a skip candidate; for a coded candidate the same as that candidate
/// coded alone, whatever was tried and undone before it; once a kept
/// candidate is restored over it, the kept candidate's count.
fn summaries_count_what_survived<B: CodecBackend>(codec: Codec) {
    if !B::NODE_TRIALS.provided() {
        return;
    }
    let q = quantizer(codec);
    let side = 1usize << B::new(&config(codec, 64)).unwrap().superblock_log2();
    let changed = picture(side, 0, 60);
    let open_inter_frame = |backend: &mut B| {
        let (_, key, _) = coded(
            backend,
            (0, q),
            PredictionMode::IntraDc,
            (&picture(side, 0, 0), None),
        );
        backend.begin_frame(&FramePlan {
            index: 1,
            frame_type: FrameType::Inter,
            quantizer: q,
            references: nc_encoder::FrameReferences::FLAT,
            lambda_scale: 1.0,
            block_qp: false,
        });
        backend.begin_superblock(0, 0);
        key
    };
    let block = Block::square(
        0,
        0,
        B::new(&config(codec, side)).unwrap().superblock_log2(),
    );
    // The coded candidate alone.
    let mut alone = B::new(&config(codec, side)).unwrap();
    let key = open_inter_frame(&mut alone);
    let mut recon = Picture::new(side, side, 64).unwrap();
    alone.begin_node_trial(&block, &recon);
    let coded_alone = trial_candidate(
        &mut alone,
        PredictionMode::Inter(Mv::ZERO),
        (&changed, &key),
        &mut recon,
    );
    assert!(
        coded_alone.coded_blocks > 0 && coded_alone.nonzero_levels > 0,
        "{codec:?}: {coded_alone:?}"
    );
    // The engine's order (`rd_split.rs`): a skip candidate, kept and
    // undone; the coded one; the kept skip restored over it.
    let mut backend = B::new(&config(codec, side)).unwrap();
    let key = open_inter_frame(&mut backend);
    let mut recon = Picture::new(side, side, 64).unwrap();
    backend.begin_node_trial(&block, &recon);
    let skip = trial_candidate(
        &mut backend,
        PredictionMode::Inter(Mv::ZERO),
        (&key, &key),
        &mut recon,
    );
    let nothing = nc_encoder::NodeTrialSummary::default();
    assert_eq!(skip, nothing, "{codec:?}: a skip codes nothing");
    backend.keep_node_candidate(&recon);
    backend.undo_node_trial(&mut recon);
    let coded = trial_candidate(
        &mut backend,
        PredictionMode::Inter(Mv::ZERO),
        (&changed, &key),
        &mut recon,
    );
    assert_eq!(coded, coded_alone, "{codec:?}: after an undone skip");
    backend.restore_node_candidate(&mut recon);
    assert_eq!(
        backend.node_trial_summary(),
        Some(nothing),
        "{codec:?}: the restored skip, the coded candidate discarded"
    );
    backend.end_node_trial();
}

#[test]
fn node_trial_summaries_count_what_survived() {
    summaries_count_what_survived::<nc_hevc::HevcBackend>(Codec::Hevc);
    summaries_count_what_survived::<nc_av1::Av1Backend>(Codec::Av1);
    summaries_count_what_survived::<nc_vp9::Vp9Backend>(Codec::Vp9);
    summaries_count_what_survived::<nc_vvc::VvcBackend>(Codec::Vvc);
    summaries_count_what_survived::<nc_av2::Av2Backend>(Codec::Av2);
}

/// Chroma raised by this much: a chroma residual at [`quantizer`].
const CHROMA_OFFSET: u8 = 40;

#[test]
fn av1_tree_with_no_luma_levels_is_no_luma_residual() {
    // `av1.ceiling_tx_split` 1 splits every 64x64 inter transform at λ
    // scale 1 (`luma_tx.rs` `split_past_ceiling`): an unchanged luma plane
    // is coded as a tree of four transforms whose EOBs are all 0, beside a
    // changed chroma plane that keeps the block from being skipped.
    let codec = Codec::Av1;
    let mut config = config(codec, 64);
    config.params.set("av1.ceiling_tx_split", 1.0);
    let mut backend = nc_av1::Av1Backend::new(&config).unwrap();
    assert_eq!(backend.superblock_log2(), 6, "a 64x64 block to split");
    let q = quantizer(codec);
    let still = picture(64, 0, 0);
    let (_, key, _) = coded(
        &mut backend,
        (0, q),
        PredictionMode::IntraDc,
        (&still, None),
    );
    let mut changed = key.clone();
    for plane in [PlaneIndex::U, PlaneIndex::V] {
        let mut view = changed.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for v in view.row_mut(y).iter_mut() {
                *v = v.saturating_add(CHROMA_OFFSET);
            }
        }
    }
    let (kept, _, _) = coded(
        &mut backend,
        (1, q),
        PredictionMode::Inter(Mv::ZERO),
        (&changed, Some(&key)),
    );
    assert!(
        !kept.luma_residual && kept.chroma_residual,
        "an all-zero luma tree: {kept:?}"
    );
}
