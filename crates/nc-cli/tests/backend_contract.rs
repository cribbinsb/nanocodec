//! The `CodecBackend` contract on every backend (owner, 2026-12-04: "no more
//! missing hooks"; docs/analysis/codec-hook-inventory-2026-12-04.md).
//!
//! - A setting that needs a tool family the backend does not provide
//!   ([`nc_encoder::Support::Unsupported`]) is refused when the encoder is
//!   built, with the codec, the family, the setting and the reason, so no
//!   family hook's backstop (`unreachable_hook`) can be reached through it;
//!   a provided family's setting is accepted.
//! - `decision.bi_pair` is refused by every codec but HEVC, pinned in this
//!   file, apart from the registry it checks.
//! - The syntax stress test (random decisions) reaches no backstop and is
//!   counted: each codec's encode codes inter and intra leaves, and the
//!   optional paths it has (`codes_its_optional_paths`): the base layer
//!   alone and compound beside spatial layers (AV1; VP9 without compound,
//!   both pinned here apart from the `COMPOUND` capability),
//!   the low-delay pair (HEVC), rectangular shapes (VVC). Random leaves take
//!   the second reference only on spatial enhancement layers, so
//!   `refs.second` alone opens no path here.
//! - A backend that takes λ headroom (`SUPPORTS_LAMBDA_HEADROOM`) codes an
//!   inter frame planned past its largest quantizer in fewer bytes than at
//!   that quantizer: the planned step reaches its decisions and levels.
//!   Every backend takes it.
//! - A backend whose planner can split a superblock prices its cheapest
//!   inter leaf for the planner (`planner_leaf_bits` above 0).
//! - A key or non-base frame value (`key.<name>`, `nonbase.<name>`) is
//!   accepted for exactly the backend parameters it re-reads per frame
//!   (`CodecBackend::FRAME_PARAMS`, an allowlist naming only its own
//!   parameters) and refused for every other one: a sequence-header tool
//!   given a frame value wrote undecodable AV1 and AV2 streams while the
//!   list was a denylist.
//! - A per-frame parameter given for the frame codes as the same value
//!   given for the stream (`takes_frame_parameters_in_full`).
//! - A cadence period is on the four-frame chunk grid (1, 4 or 8 after
//!   rounding): the backend's own defaults build, an off-grid setting is
//!   refused through the public validation, a fractional one rounds as before.
//! - The backend counts the bits it has coded (`coded_bits`, which in-frame
//!   rate control steers by), in every entropy coder it has (H.264 CAVLC
//!   too).
//! - A per-superblock parameter (`SUPERBLOCK_PARAMS`) given as a light
//!   value changes a block's coding wherever the same value given for the
//!   frame does (HEVC's zero bounds were accepted as light values and never
//!   applied until 2026-12-11).
//! - A frame planned without block quantizers (`FramePlan::block_qp` false)
//!   codes as in a stream without them where the syntax is per frame (AV1,
//!   VP9, AV2), and AV1 codes fixed-QP keys with block offsets at either
//!   end of its quantizer table.
use nc_common::{Picture, PlaneIndex, RawFrame, Source};
use nc_encoder::{
    Block, BlockDecision, Codec, CodecBackend, ConfigError, EncodedFrame, Encoder, EncoderConfig,
    FramePlan, FrameRate, FrameType, Mv, ParamError, ParamOverrides, ParamSpec, PredictionMode,
    RandomPaths, StreamSignal, Support,
};

const SIDE: usize = 64;
const FRAMES: usize = 6;
/// A non-zero seed for the syntax stress test.
const RANDOM_SEED: f32 = 7.;

/// A textured picture moving `index` samples right.
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(SIDE, SIDE, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let x = x + index;
                *v = if plane == PlaneIndex::Y {
                    (40 + (x * 5 + y * 3) % 150) as u8
                } else {
                    (100 + (x + 2 * y) % 50) as u8
                };
            }
        }
    }
    picture
}

fn config(codec: Codec, params: ParamOverrides) -> EncoderConfig {
    EncoderConfig {
        codec,
        width: SIDE,
        height: SIDE,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: match codec {
            Codec::Av1 | Codec::Vp9 | Codec::Av2 => 120,
            _ => 30,
        },
        intra_period: 60,
        temporal_layers: 1,
        block_log2: match codec {
            Codec::Av2 => 3,
            Codec::Vvc => 5,
            _ => 4,
        },
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params,
    }
}

fn refuses_what_it_lacks<B: CodecBackend>(codec: Codec) {
    for need in nc_encoder::capability_needs::<B>() {
        let mut params = ParamOverrides::default();
        params.set(need.setting, need.on_from);
        let built = Encoder::<B>::new_delayed(config(codec, params));
        match need.support {
            Support::Provided => assert!(built.is_ok(), "{codec:?} {}", need.setting),
            Support::Unsupported(reason) => assert!(
                matches!(
                    built,
                    Err(ConfigError::UnsupportedHook { codec: c, capability, setting, reason: r })
                        if c == codec && capability == need.capability
                            && setting == need.setting && r == reason
                ),
                "{codec:?} {} must be refused",
                need.setting
            ),
        }
    }
}

/// The paths a stress encode (`debug.random_decisions`) of [`FRAMES`]
/// moving frames handed the backend, with `extra` settings.
fn stress_paths<B: CodecBackend>(codec: Codec, extra: &[(&str, f32)]) -> RandomPaths {
    let mut params = ParamOverrides::default();
    params.set("debug.random_decisions", RANDOM_SEED);
    for &(name, value) in extra {
        params.set(name, value);
    }
    let mut encoder = Encoder::<B>::new_delayed(config(codec, params)).unwrap();
    let mut coded = 0;
    let mut note = |unit: Option<EncodedFrame>| {
        let Some(unit) = unit else { return false };
        assert_ne!(unit.data.len(), 0, "{codec:?} {extra:?} unit {coded}");
        coded += 1;
        true
    };
    for index in 0..FRAMES {
        let picture = frame(index);
        let raw = RawFrame::from_picture(&picture);
        note(encoder.encode_delayed(&raw, None).unwrap());
        while note(encoder.encode_waiting()) {}
    }
    note(encoder.finish_delayed());
    assert_eq!(coded, FRAMES, "{codec:?} {extra:?}");
    encoder.random_paths().expect("the stress test is on")
}

/// The optional paths each codec's stress encode must reach, and the
/// settings that open them: two spatial layers (an enhancement leaf may
/// take the base layer alone, or compound where the codec has it), the
/// low-delay pair (`decision.bi_pair`), rectangular shapes (`vvc.mtt`).
/// Counted, so an encode that silently takes none of them fails.
fn codes_its_optional_paths<B: CodecBackend>(codec: Codec) {
    if B::OUTPUT_DELAY.provided() {
        // A picture between two others is coded from either and from both.
        let pairs = stress_paths::<B>(
            codec,
            &[("structure.delay_frames", 1.), ("structure.pattern", 4.)],
        );
        assert!(
            pairs.secondary > 0 && pairs.compound > 0,
            "{codec:?} {pairs:?}"
        );
    }
    let plain = stress_paths::<B>(codec, &[("refs.second", 1.)]);
    assert!(
        plain.leaves > plain.intra && plain.intra > 0,
        "{codec:?} {plain:?}"
    );
    match codec {
        Codec::Av1 | Codec::Vp9 => {
            let spatial = stress_paths::<B>(codec, &[("spatial.layers", 2.)]);
            assert!(spatial.secondary > 0, "{codec:?} {spatial:?}");
            // Pinned here, not read from the capability under test: AV1
            // codes compound anywhere, VP9 only between references on either
            // side of the picture (§6.3.12), so in a picture between two others.
            assert_eq!(
                spatial.compound > 0,
                codec == Codec::Av1,
                "{codec:?} {spatial:?}"
            );
            let pairs = stress_paths::<B>(
                codec,
                &[("structure.delay_frames", 1.), ("structure.pattern", 4.)],
            );
            assert!(pairs.compound > 0, "{codec:?} {pairs:?}");
        }
        Codec::Hevc => {
            let pair = stress_paths::<B>(codec, &[("decision.bi_pair", 1.)]);
            assert!(pair.primary_pair > 0, "{codec:?} {pair:?}");
        }
        Codec::Vvc => {
            let shapes =
                stress_paths::<B>(codec, &[("vvc.mtt", 2.), ("planner.inter_min_log2", 3.)]);
            assert!(shapes.shapes > 0, "{codec:?} {shapes:?}");
            let pairs = stress_paths::<B>(
                codec,
                &[("structure.delay_frames", 1.), ("structure.pattern", 4.)],
            );
            assert!(
                pairs.compound > 0 && pairs.secondary > 0,
                "{codec:?} {pairs:?}"
            );
        }
        Codec::Av2 => {
            let pairs = stress_paths::<B>(
                codec,
                &[("structure.delay_frames", 1.), ("structure.pattern", 4.)],
            );
            assert!(
                pairs.compound > 0 && pairs.secondary > 0,
                "{codec:?} {pairs:?}"
            );
        }
        Codec::H264 => {}
    }
}

/// The settings each codec refuses, pinned here, not read from the
/// registry under test (`capability_needs`): only HEVC signals the
/// low-delay pair.
fn refuses_the_pinned_settings<B: CodecBackend>(codec: Codec) {
    assert!(
        nc_encoder::capability_needs::<B>()
            .iter()
            .any(|need| need.setting == "decision.bi_pair"),
        "{codec:?}: the registry lost decision.bi_pair"
    );
    let mut params = ParamOverrides::default();
    params.set("decision.bi_pair", 1.);
    let built = Encoder::<B>::new(config(codec, params));
    if codec == Codec::Hevc {
        assert!(built.is_ok(), "{codec:?}");
    } else {
        assert!(
            matches!(
                built,
                Err(ConfigError::UnsupportedHook {
                    setting: "decision.bi_pair",
                    ..
                })
            ),
            "{codec:?} must refuse decision.bi_pair"
        );
    }
}

/// The largest native quantizer (`encoder/construct.rs` `max_quantizer`).
fn max_quantizer(codec: Codec) -> u32 {
    match codec {
        Codec::Av1 | Codec::Vp9 | Codec::Av2 => 255,
        Codec::Vvc => 63,
        _ => 51,
    }
}

/// The ramps' amplitude about mid-grey.
const RAMP_AMPLITUDE: u8 = 100;
/// The fine texture's step: the ramps' amplitude over this, per unit.
const FINE_SHARE: i32 = 3;

/// Planned three octaves of step past the largest quantizer: λ x 2^6.
const HEADROOM_LAMBDA_SCALE: f32 = 64.;

/// A `side`-square picture of horizontal and vertical ramps of `amplitude`
/// about mid-grey with a fine texture on top: a residual whose transform
/// levels range from large to small at any codec's largest quantizer, so
/// the planned step drops some of them.
fn ramps(side: usize, amplitude: u8) -> Picture {
    let mut picture = Picture::new(side, side, 64).unwrap();
    let span = 2 * i32::from(amplitude);
    let ramp = |at: usize| (at as i32 * span) / side as i32 - i32::from(amplitude);
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        let (width, height) = (view.width(), view.height());
        for y in 0..height {
            for (x, v) in view.row_mut(y).iter_mut().enumerate().take(width) {
                let scale = side / width;
                let fine = ((x * 7 + y * 13 + (x * y) % 11) % 5) as i32 - 2;
                let value = 128
                    + i32::midpoint(ramp(x * scale), ramp(y * scale))
                    + fine * i32::from(amplitude) / FINE_SHARE;
                *v = value.clamp(0, 255) as u8;
            }
        }
    }
    picture
}

/// Code `source`, one superblock, as one `mode` leaf at the largest
/// quantizer, planned at `lambda_scale`, into `recon`; returns the frame's
/// bytes.
fn code_frame<B: CodecBackend>(
    backend: &mut B,
    (index, codec, lambda_scale): (u64, Codec, f32),
    mode: PredictionMode,
    (source, reference): (&Picture, Option<&Picture>),
    recon: &mut Picture,
) -> usize {
    backend.begin_frame(&FramePlan {
        index,
        frame_type: if reference.is_some() {
            FrameType::Inter
        } else {
            FrameType::Key
        },
        quantizer: max_quantizer(codec),
        references: nc_encoder::FrameReferences::FLAT,
        lambda_scale,
        block_qp: false,
    });
    let log2 = backend.superblock_log2();
    let block = Block::square(0, 0, log2);
    backend.begin_superblock(0, 0);
    if log2 > backend.min_block_log2() {
        backend.write_partition(&block, false);
    }
    backend.encode_block(
        &block,
        &BlockDecision::new(mode),
        &Source::from(source),
        reference,
        recon,
    );
    let bytes = backend.end_frame().len();
    backend.commit_frame();
    bytes
}

/// The bytes of a zero-vector inter frame of ramps over a flat
/// key frame, one superblock, at the largest quantizer, planned at
/// `lambda_scale`.
fn inter_bytes<B: CodecBackend>(codec: Codec, lambda_scale: f32) -> usize {
    let probe = B::new(&config(codec, ParamOverrides::default())).unwrap();
    let side = 1usize << probe.superblock_log2();
    let mut backend = B::new(&EncoderConfig {
        width: side,
        height: side,
        ..config(codec, ParamOverrides::default())
    })
    .unwrap();
    let mut key = Picture::new(side, side, 64).unwrap();
    let flat = ramps(side, 0);
    code_frame(
        &mut backend,
        (0, codec, 1.),
        PredictionMode::IntraDc,
        (&flat, None),
        &mut key,
    );
    key.extend_borders();
    let mut recon = Picture::new(side, side, 64).unwrap();
    code_frame(
        &mut backend,
        (1, codec, lambda_scale),
        PredictionMode::Inter(Mv::ZERO),
        (&ramps(side, RAMP_AMPLITUDE), Some(&key)),
        &mut recon,
    )
}

fn headroom_reaches_the_coding<B: CodecBackend>(codec: Codec) {
    assert!(B::SUPPORTS_LAMBDA_HEADROOM, "{codec:?}");
    let coded = inter_bytes::<B>(codec, 1.);
    let planned = inter_bytes::<B>(codec, HEADROOM_LAMBDA_SCALE);
    assert!(
        planned < coded,
        "{codec:?}: {planned} bytes planned past, {coded} at the largest"
    );
}

fn prices_its_cheapest_leaf<B: CodecBackend>(codec: Codec) {
    let mut backend = B::new(&config(codec, ParamOverrides::default())).unwrap();
    let side = 1usize << backend.superblock_log2();
    let flat = ramps(side, 0);
    let mut key = Picture::new(side, side, 64).unwrap();
    code_frame(
        &mut backend,
        (0, codec, 1.),
        PredictionMode::IntraDc,
        (&flat, None),
        &mut key,
    );
    backend.begin_frame(&FramePlan {
        index: 1,
        frame_type: FrameType::Inter,
        quantizer: max_quantizer(codec) / 2,
        references: nc_encoder::FrameReferences::FLAT,
        lambda_scale: 1.,
        block_qp: false,
    });
    if backend.superblock_log2() > backend.min_block_log2() {
        assert!(backend.planner_leaf_bits() > 0.0, "{codec:?}");
    }
}

fn keeps_cadence_periods_on_the_grid<B: CodecBackend>(codec: Codec) {
    assert!(
        Encoder::<B>::new(config(codec, ParamOverrides::default())).is_ok(),
        "{codec:?}"
    );
    for name in [
        "rate.cadence_period",
        "rate.cadence_startup_period",
        "fixed_qp.rate.cadence_period",
    ] {
        let with = |value: f32| {
            let mut params = ParamOverrides::default();
            params.set(name, value);
            nc_encoder::validate_params::<B>(codec, &params)
        };
        assert!(with(3.6).is_ok(), "{codec:?} {name} 3.6 rounds to 4");
        assert!(with(8.1).is_ok(), "{codec:?} {name} 8.1 rounds to 8");
        assert!(
            matches!(with(16.), Err(ConfigError::Unsupported(_))),
            "{codec:?} {name} 16 is off the grid"
        );
        assert!(
            matches!(with(5.6), Err(ConfigError::Unsupported(_))),
            "{codec:?} {name} 5.6 rounds to 6, off the grid"
        );
    }
}

/// The middle of the codec's quantizer range: a picture there keeps
/// residual and codes every syntax element.
fn mid_quantizer(codec: Codec) -> u32 {
    max_quantizer(codec) / 2
}

/// What one frame of [`code_pair`] does around its block: `prepare` runs
/// on the backend before the frame begins, and with `light` the block is
/// coded with the backend's light settings.
struct PairCoding<'a, B> {
    prepare: &'a dyn Fn(&mut B),
    light: bool,
    plan_block_qp: bool,
}

/// A key frame of ramps and a zero-vector inter frame of fainter ramps
/// over it, one superblock each, at the middle quantizer: each frame's
/// bytes, and the bits `coded_bits` counted once its block was coded.
fn code_pair<B: CodecBackend>(
    backend: &mut B,
    codec: Codec,
    coding: &PairCoding<'_, B>,
) -> (Vec<Vec<u8>>, Vec<f64>) {
    let side = 1usize << backend.superblock_log2();
    let mut key = Picture::new(side, side, 64).unwrap();
    let mut recon = Picture::new(side, side, 64).unwrap();
    let key_source = ramps(side, RAMP_AMPLITUDE);
    let inter_source = ramps(side, RAMP_AMPLITUDE / 2);
    let mut bytes = Vec::new();
    let mut bits = Vec::new();
    for index in 0..2u64 {
        let inter = index == 1;
        (coding.prepare)(backend);
        backend.begin_frame(&FramePlan {
            index,
            frame_type: if inter {
                FrameType::Inter
            } else {
                FrameType::Key
            },
            quantizer: mid_quantizer(codec),
            references: nc_encoder::FrameReferences::FLAT,
            lambda_scale: 1.,
            block_qp: coding.plan_block_qp,
        });
        let log2 = backend.superblock_log2();
        let block = Block::square(0, 0, log2);
        backend.begin_superblock(0, 0);
        if log2 > backend.min_block_log2() {
            backend.write_partition(&block, false);
        }
        if coding.light {
            backend.use_light_params(true);
        }
        if inter {
            key.extend_borders();
            backend.encode_block(
                &block,
                &BlockDecision::new(PredictionMode::Inter(Mv::ZERO)),
                &Source::from(&inter_source),
                Some(&key),
                &mut recon,
            );
        } else {
            backend.encode_block(
                &block,
                &BlockDecision::new(PredictionMode::IntraDc),
                &Source::from(&key_source),
                None,
                &mut key,
            );
        }
        bits.push(backend.coded_bits().unwrap_or(0.));
        if coding.light {
            backend.use_light_params(false);
        }
        bytes.push(backend.end_frame());
        backend.commit_frame();
    }
    (bytes, bits)
}

/// A one-superblock configuration of `codec` with `settings`.
fn superblock_config<B: CodecBackend>(codec: Codec, settings: &[(&str, f32)]) -> EncoderConfig {
    let probe = B::new(&config(codec, ParamOverrides::default())).unwrap();
    let side = 1usize << probe.superblock_log2();
    let mut params = ParamOverrides::default();
    for &(name, value) in settings {
        params.set(name, value);
    }
    EncoderConfig {
        width: side,
        height: side,
        ..config(codec, params)
    }
}

/// Doing nothing before a frame.
fn unprepared<B>(_: &mut B) {}

fn counts_its_coded_bits<B: CodecBackend>(codec: Codec) {
    let entropy_coders: &[&[(&str, f32)]] = if codec == Codec::H264 {
        &[&[], &[("h264.cavlc", 1.)]]
    } else {
        &[&[]]
    };
    for &settings in entropy_coders {
        let mut backend = B::new(&superblock_config::<B>(codec, settings)).unwrap();
        let coding = PairCoding {
            prepare: &unprepared::<B>,
            light: false,
            plan_block_qp: false,
        };
        let (_, bits) = code_pair(&mut backend, codec, &coding);
        assert!(
            bits.iter().all(|&b| b > 0.),
            "{codec:?} {settings:?}: coded bits {bits:?}"
        );
    }
}

/// A value of `spec` other than its default: its maximum, or its minimum
/// where the default is the maximum.
fn other_value(spec: &ParamSpec) -> f32 {
    if spec.default < spec.max {
        spec.max
    } else {
        spec.min
    }
}

/// One setting as overrides.
fn only(name: &str, value: f32) -> ParamOverrides {
    let mut params = ParamOverrides::default();
    params.set(name, value);
    params
}

fn reads_superblock_parameters_per_superblock<B: CodecBackend>(codec: Codec) {
    let specs = B::PARAM_SPECS
        .iter()
        .chain(nc_encoder::FRAME_PARAM_SPECS)
        .flat_map(|group| group.iter())
        .filter(|spec| B::SUPERBLOCK_PARAMS.contains(&spec.name));
    let mut unread = Vec::new();
    for spec in specs {
        let value = other_value(spec);
        let changed = only(spec.name, value);
        let plain = ParamOverrides::default();
        let as_light = |backend: &mut B| {
            backend.set_frame_params(&plain);
            backend.set_light_params(Some(&changed));
        };
        let for_frame = |backend: &mut B| backend.set_frame_params(&changed);
        let coded = |prepare: &dyn Fn(&mut B), light| {
            let mut backend = B::new(&superblock_config::<B>(codec, &[])).unwrap();
            let coding = PairCoding {
                prepare,
                light,
                plan_block_qp: false,
            };
            code_pair(&mut backend, codec, &coding).0
        };
        // Light settings apply to inter superblocks only. A frame value may
        // also move frame-level syntax (AV1 `tx_mode`), so the light value
        // is held only to act on the block wherever the frame value acts.
        let unchanged = |backend: &mut B| backend.set_frame_params(&plain);
        let plain_block = &coded(&unchanged, false)[1];
        if coded(&for_frame, false)[1] != *plain_block && coded(&as_light, true)[1] == *plain_block
        {
            unread.push(format!("{}={value}", spec.name));
        }
    }
    assert!(
        unread.is_empty(),
        "{codec:?}: a light value of {unread:?} is not the one coded"
    );
}

/// Codecs whose block-quantizer syntax is per frame (a frame header's
/// `delta_q_present` or segmentation), pinned here.
const PER_FRAME_BLOCK_QP: [Codec; 3] = [Codec::Av1, Codec::Vp9, Codec::Av2];

fn codes_no_block_qp_where_the_frame_plans_none<B: CodecBackend>(codec: Codec) {
    if !PER_FRAME_BLOCK_QP.contains(&codec) {
        return;
    }
    let coded = |enabled: bool| {
        let mut backend = B::new(&superblock_config::<B>(codec, &[])).unwrap();
        backend.set_block_qp(enabled);
        let coding = PairCoding {
            prepare: &unprepared::<B>,
            light: false,
            plan_block_qp: false,
        };
        code_pair(&mut backend, codec, &coding).0
    };
    assert_eq!(coded(true), coded(false), "{codec:?}");
}

/// H.264 CAVLC counts slice data as CABAC does: an all-skip P slice is its
/// pending `mb_skip_run` (§7.3.4, `ue(v)`), not the slice header.
fn counts_a_pending_cavlc_skip_run() {
    const MB: usize = 16;
    for macroblocks in [1, 3, 6] {
        let mut params = ParamOverrides::default();
        params.set("h264.cavlc", 1.);
        let mut backend = nc_h264::H264Backend::new(&EncoderConfig {
            width: MB * macroblocks,
            height: MB,
            ..config(Codec::H264, params)
        })
        .unwrap();
        let source = ramps(MB * macroblocks, RAMP_AMPLITUDE);
        let mut key = Picture::new(MB * macroblocks, MB, 64).unwrap();
        let plan = |index, frame_type| FramePlan {
            index,
            frame_type,
            quantizer: mid_quantizer(Codec::H264),
            references: nc_encoder::FrameReferences::FLAT,
            lambda_scale: 1.,
            block_qp: false,
        };
        backend.begin_frame(&plan(0, FrameType::Key));
        for mb in 0..macroblocks {
            backend.begin_superblock(mb * MB, 0);
            backend.encode_block(
                &Block::square(mb * MB, 0, 4),
                &BlockDecision::new(PredictionMode::IntraDc),
                &Source::from(&source),
                None,
                &mut key,
            );
        }
        backend.end_frame();
        backend.commit_frame();
        backend.begin_frame(&plan(1, FrameType::Inter));
        backend.begin_superblock(0, 0);
        backend.code_skip_run(&Block::square(0, 0, 4), macroblocks);
        let run_bits = nc_common::BitWriter::ue_len(macroblocks as u32);
        assert_eq!(
            backend.coded_bits(),
            Some(f64::from(run_bits)),
            "{macroblocks} skipped macroblocks"
        );
    }
}

/// A one-picture AV1 fixed-QP key with block offsets at either end of the
/// quantizer table, its key offset moving the signalled qindex off the
/// engine's (external review 2026-12-11: a rounded delta read past the
/// engine's step table and aborted).
fn codes_fixed_qp_keys_at_both_table_ends() {
    let (width, height) = (256, 128);
    let mut picture = Picture::new(width, height, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let textured = plane == PlaneIndex::Y && (x / 32) % 2 == 1;
                *v = if textured {
                    ((83 * x + 31 * y) % 256) as u8
                } else {
                    128
                };
            }
        }
    }
    for (quantizer, key_offset) in [(251, 8), (12, -8)] {
        let mut params = ParamOverrides::default();
        params.set("av1.delta_q_res", 3.);
        params.set("rate.aq_strength", 2.);
        params.set("av1.segment_qp", 0.);
        let mut encoder = Encoder::<nc_av1::Av1Backend>::new(EncoderConfig {
            width,
            height,
            quantizer,
            key_qp_offset: Some(key_offset),
            ..config(Codec::Av1, params)
        })
        .unwrap();
        assert!(
            !encoder.encode(&picture).data.is_empty(),
            "qindex {quantizer}, key offset {key_offset}"
        );
    }
}

/// Both rate profiles are checked whatever the stream's mode: a role
/// setting inside the fixed-QP profile is accepted, a controller the build
/// lacks or a feature the codec lacks is refused there too.
fn validates_both_rate_profiles<B: CodecBackend>(codec: Codec) {
    let with = |name: &str, value: f32| {
        let mut params = ParamOverrides::default();
        params.set(name, value);
        nc_encoder::validate_params::<B>(codec, &params)
    };
    assert!(
        with("fixed_qp.nonbase.decision.max_cheap_vectors", 2.).is_ok(),
        "{codec:?}"
    );
    assert!(with("fixed_qp.rate.controller", 3.).is_err(), "{codec:?}");
    assert!(with("fixed_qp.decision.nope", 1.).is_err(), "{codec:?}");
    assert_eq!(
        with("fixed_qp.layers.context_chain", 1.).is_ok(),
        B::CONTEXT_CHAIN.provided(),
        "{codec:?}"
    );
}

/// A per-frame parameter (`FRAME_PARAMS`) given for the frame codes as the
/// same value given for the stream: the backend built with the frame value
/// as a non-base setting (as the engine builds it) and given it for each
/// frame (`set_frame_params`) codes the same bytes as one built with it as
/// the stream's value. A parameter the backend only reads at construction,
/// or whose stream-level syntax ignores the frame's value, fails here
/// (audit 2026-12-11: AV2 `cfl`, `ccso`, `max_drl_bits`, `ref_mv_bank`, parity
/// hiding and TCQ; HEVC merge candidates). The stream arm never calls the
/// setter, so a setter that resets a value cannot pass. The one-superblock
/// pair runs no frame-end search (restoration, CDEF search rows): for those
/// parameters equality shows only that construction and setter agree on
/// what the pair codes.
fn takes_frame_parameters_in_full<B: CodecBackend>(codec: Codec) {
    let mut ignored = Vec::new();
    for spec in B::PARAM_SPECS
        .iter()
        .flat_map(|group| group.iter())
        .filter(|spec| B::FRAME_PARAMS.contains(&spec.name))
    {
        let value = other_value(spec);
        let changed = only(spec.name, value);
        let per_frame = |backend: &mut B| backend.set_frame_params(&changed);
        let stream_only = |_: &mut B| {};
        let coded = |setting: &str, prepare: &dyn Fn(&mut B)| {
            let config = superblock_config::<B>(codec, &[(setting, value)]);
            let mut backend = B::new(&config).unwrap();
            let coding = PairCoding {
                prepare,
                light: false,
                plan_block_qp: false,
            };
            code_pair(&mut backend, codec, &coding).0
        };
        let nonbase = format!("{}{}", nc_encoder::NONBASE_PREFIX, spec.name);
        if coded(&nonbase, &per_frame) != coded(spec.name, &stream_only) {
            ignored.push(format!("{}={value}", spec.name));
        }
    }
    assert!(
        ignored.is_empty(),
        "{codec:?}: a frame's value of {ignored:?} is not the one coded"
    );
}

/// Each backend parameter takes a key or non-base frame value exactly when
/// the backend lists it in `FRAME_PARAMS`, and the list names only its own
/// parameters.
fn takes_frame_values_only_for_its_frame_params<B: CodecBackend>(codec: Codec) {
    let specs: Vec<&ParamSpec> = B::PARAM_SPECS.iter().flat_map(|g| g.iter()).collect();
    for name in B::FRAME_PARAMS {
        assert!(
            specs.iter().any(|spec| spec.name == *name),
            "{codec:?}: FRAME_PARAMS names {name}, not a parameter of the backend"
        );
    }
    for spec in specs {
        let per_frame = B::FRAME_PARAMS.contains(&spec.name);
        for prefix in [nc_encoder::NONBASE_PREFIX, nc_encoder::KEY_PREFIX] {
            let mut params = ParamOverrides::default();
            params.set(&format!("{prefix}{}", spec.name), spec.default);
            match Encoder::<B>::new(config(codec, params)) {
                Ok(_) => assert!(per_frame, "{codec:?}: {prefix}{} accepted", spec.name),
                Err(ConfigError::Param(ParamError::NotPerFrame(_))) => {
                    assert!(!per_frame, "{codec:?}: {prefix}{} refused", spec.name);
                }
                Err(error) => panic!("{codec:?}: {prefix}{}: {error}", spec.name),
            }
        }
    }
}

fn check<B: CodecBackend>(codec: Codec) {
    validates_both_rate_profiles::<B>(codec);
    counts_its_coded_bits::<B>(codec);
    reads_superblock_parameters_per_superblock::<B>(codec);
    codes_no_block_qp_where_the_frame_plans_none::<B>(codec);
    keeps_cadence_periods_on_the_grid::<B>(codec);
    takes_frame_values_only_for_its_frame_params::<B>(codec);
    takes_frame_parameters_in_full::<B>(codec);
    refuses_the_pinned_settings::<B>(codec);
    refuses_what_it_lacks::<B>(codec);
    codes_its_optional_paths::<B>(codec);
    headroom_reaches_the_coding::<B>(codec);
    prices_its_cheapest_leaf::<B>(codec);
}

#[test]
fn h264_keeps_the_backend_contract() {
    check::<nc_h264::H264Backend>(Codec::H264);
    counts_a_pending_cavlc_skip_run();
}

#[test]
fn hevc_keeps_the_backend_contract() {
    check::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn av1_keeps_the_backend_contract() {
    check::<nc_av1::Av1Backend>(Codec::Av1);
    codes_fixed_qp_keys_at_both_table_ends();
}

#[test]
fn vp9_keeps_the_backend_contract() {
    check::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

#[test]
fn vvc_keeps_the_backend_contract() {
    check::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn av2_keeps_the_backend_contract() {
    check::<nc_av2::Av2Backend>(Codec::Av2);
}
