//! Static content recovers from a degraded reference, whatever degraded it.
//!
//! A still region is coded once and then copied; if the picture it was
//! copied from was poor (a starved key, a scene cut, a loss recovery, a
//! rate dip), the copies stay poor unless the encoder notices and refines
//! them. The reuse term of block AQ (`nc-encoder` `reuse.rs`) measures each
//! block's reconstruction error every frame and refines still blocks that
//! are worse than their long-run quality. This test codes a half-static,
//! half-moving picture under CBR, starves one requested key in the middle
//! (as a periodic key on a waterfall did in the browser demo), and checks
//! that the static half returns to the quality of an undisturbed stream
//! (and that without the term it does not). H.264 runs flat and with the
//! Default's adaptive layers and the H.264 Fast / H.264 Faster / H.264 Veryfast presets (and AV1
//! Faster / Veryfast, AV2 Fast / Faster): in a
//! layered stream the static half recovers at the next base-layer frame,
//! where the reuse term refines (`nc-encoder` `on_reuse_chain`). Every
//! shipped preset of every codec runs too: a preset's speed shortcut can
//! drop the refinement (AV1 Fast's largest-transform mode and VP9 Fast's
//! partial forward transform dropped the detail it restores). Measured
//! static half after the starved key, undisturbed / recovered, dB: HEVC
//! 41.3 / 42.5 (HEVC Fast 39.6 / 41.5), VP9 41.4 / 43.8 (VP9 Fast 40.4 /
//! 44.2, 32.3 before), VVC 41.1 / 42.3 (VVC Fast 40.9 / 41.6), AV2 41.1 /
//! 43.5 (AV2 Fast 42.8, 40.2 before).
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, CodecBackend, Encoder, EncoderConfig, FrameRate, ParamOverrides, RateControlConfig,
    StreamSignal,
};

const WIDTH: usize = 128;
const HEIGHT: usize = 64;
/// Columns of the static half (the moving half starts after it).
const STATIC_WIDTH: usize = 56;
const FRAMES: usize = 40;
/// The normal target, and the starved one of the requested key.
const TARGET_BPS: u64 = 30_000;
const STARVED_BPS: u64 = 4_000;
/// The requested key coded at the starved target.
const STARVED_KEY: usize = 16;
/// Frames after the starved key by which the static half must have
/// recovered: its blocks were still before the key, so the first frame
/// after it already refines them. Measured (H.264 / AV1, static half
/// PSNR-Y): undisturbed 38.9 / 41.9 dB throughout; starved key 20.3 / 32.1
/// dB, the frames after it 41.6-42.2 / 43.1 dB; without the reuse term
/// 31.9-32.8 / 35.3 dB.
const RECOVERY_FRAMES: usize = 1;
/// Frames a preset's static half is checked for after it recovered.
const STAYS_RECOVERED_FRAMES: usize = 4;
/// Frames to the next base-layer frame after the key in a three-layer
/// stream (the layer period), where a layered stream recovers.
const LAYERED_RECOVERY_FRAMES: usize = 4;
/// Largest shortfall of the recovered static half against the undisturbed
/// stream.
const RECOVERED_DB: f64 = 0.5;
/// The same for a layered stream, whose undisturbed static half keeps
/// improving at every base frame (H.264 Default: 41.9 dB after the key,
/// 47.1 at the next T0 but one, 47.9 at frame 36) while the recovered one
/// is refined once, to 46.5 dB (from 19.9; 36.0 without the term). Under
/// 0.6.1's buffer (key cap 0.8; re-code ceiling 1 or 1.15) the AV1 rungs'
/// undisturbed half reaches 51.3 dB by frame 28 and the recovered one
/// 48.8-48.9 (2.4 below; the key cap alone, under the 1.4 ceiling, gave
/// 50.3 / 47.8).
const LAYERED_RECOVERED_DB: f64 = 2.5;
/// Least shortfall that counts as degraded.
const DEGRADED_DB: f64 = 3.;
/// Least gain of the reuse term over the same stream without it, after the
/// recovery: the term, not ordinary coding, restores the copies. Since 0.6.1
/// (`rate.recode_overflow` 1 then 1.15, key cap 0.8; the same at both)
/// the undisturbed stream refines less (H.264 static half 38.9 -> 36.7 dB)
/// and the starved key is coarser (17.4 dB), so the stream without the term
/// no longer stays 3 dB below the undisturbed one (H.264 35.9, AV1 36.7);
/// the term's gain is measured instead (H.264 46.1 vs 35.9, AV1 44.8 vs
/// 36.7, AV1 L3 S1 45.1 vs 42.8 dB).
const MIN_REUSE_GAIN_DB: f64 = 2.;

/// Frame `index`: a fixed texture on the left, a texture moving 3 samples
/// per frame on the right (it takes the bits, as a waterfall does).
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                *v = if plane != PlaneIndex::Y {
                    128
                } else if x < WIDTH / 2 {
                    let (xf, yf) = (x as f64, y as f64);
                    (128.
                        + 40. * (xf * 0.7 + yf * 0.3).sin()
                        + 30. * (yf * 1.1).sin() * (xf * 0.45).cos()
                        + ((x * 37 + y * 91) % 23) as f64) as u8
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

/// PSNR-Y of the static half of `recon` against `source`.
fn static_psnr(source: &Picture, recon: &Picture) -> f64 {
    let (s, r) = (
        source.plane(PlaneIndex::Y).view(),
        recon.plane(PlaneIndex::Y).view(),
    );
    let sse: u64 = (0..HEIGHT)
        .map(|y| {
            s.row(y)[..STATIC_WIDTH]
                .iter()
                .zip(&r.row(y)[..STATIC_WIDTH])
                .map(|(&a, &b)| u64::from(a.abs_diff(b)).pow(2))
                .sum::<u64>()
        })
        .sum();
    let mse = sse as f64 / (HEIGHT * STATIC_WIDTH) as f64;
    10. * (255. * 255. / mse.max(1e-9)).log10()
}

/// Static-half PSNR of the first `frames` frames; with `starve`, the frame `STARVED_KEY`
/// is a requested key coded at the starved target, the rest at the normal.
fn encode<B: CodecBackend>(
    codec: Codec,
    preset: &ParamOverrides,
    (starve, reuse): (bool, bool),
    frames: usize,
) -> Vec<f64> {
    let mut params = preset.clone();
    params.set("persist.reuse", if reuse { 1. } else { 0. });
    // Isolate mid-stream `persist.reuse` recovery after STARVED_KEY from
    // the one-time frame-2 R2 first-key boost on the undisturbed stream.
    params.set("rate.first_key_refine_qp", 0.);
    // The encoder information metadata on every key (stream.encoder_info, on by default since
    // 7cc76ef49) costs a starved key at these test rates enough bits to move AV1 Veryfast's
    // layered recovery (frame 28: 47.94 against 51.25 dB): the check is of the reuse term, not
    // of metadata, so it codes without it.
    params.set("stream.encoder_info", 0.);
    if !reuse {
        // The control arm also drops layer propagation: on a preset that
        // runs it (AV1 slow and slower), the moving half's coarser base
        // blocks lower the frame level and refine the still half without
        // the reuse term (one of those rungs, frame 24: 42.15 dB against
        // 41.68 undisturbed), so the control would no longer show the
        // copies staying degraded.
        params.set("layers.propagation", 0.);
    }
    let mut encoder = new_encoder::<B>(codec, params);
    let rate = |target| RateControlConfig::new(target);
    (0..frames)
        .map(|index| {
            if starve && index == STARVED_KEY {
                encoder.set_rate_control(rate(STARVED_BPS)).unwrap();
                encoder.request_keyframe();
            } else if starve && index == STARVED_KEY + 1 {
                encoder.set_rate_control(rate(TARGET_BPS)).unwrap();
            }
            let source = frame(index);
            encoder.encode(&source);
            static_psnr(&source, encoder.reconstruction())
        })
        .collect()
}

/// An encoder of `codec` for this test's pictures at `params`, in CBR at
/// the normal target.
fn new_encoder<B: CodecBackend>(codec: Codec, params: ParamOverrides) -> Encoder<B> {
    // The rate controller's seed quantizer (the CLI's default).
    let quantizer = match codec {
        Codec::Av1 | Codec::Vp9 | Codec::Av2 => 180,
        _ => 32,
    };
    // The CLI's default block size.
    let block_log2 = match codec {
        Codec::Av2 => 3,
        Codec::Vvc => 5,
        _ => 4,
    };
    let mut encoder = Encoder::<B>::new(EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 15, den: 1 },
        quantizer,
        intra_period: 1000,
        block_log2,
        key_qp_offset: None,
        temporal_layers: 1,
        signal: StreamSignal::default(),
        params,
    })
    .unwrap();
    encoder
        .set_rate_control(RateControlConfig::new(TARGET_BPS))
        .unwrap();
    encoder
}

/// A shipped preset's parameters: the rung `name` of `codec` for
/// `spatial_layers` spatial layers (`nc_encoder::presets`).
fn shipped(codec: Codec, spatial_layers: u8, name: &str) -> ParamOverrides {
    nc_encoder::preset_params(codec, spatial_layers, name).unwrap()
}

/// Parameters from `(name, value)` pairs.
fn overrides(pairs: &[(&str, f32)]) -> ParamOverrides {
    let mut params = ParamOverrides::default();
    for &(name, value) in pairs {
        params.set(name, value);
    }
    params
}

/// A flat stream (the codec defaults give H.264 adaptive layers).
fn flat() -> ParamOverrides {
    let mut params = ParamOverrides::default();
    params.set("layers.count", 1.0);
    params
}

/// `preset` as key-picture SVC: upper layers predict from the layer below
/// on key units only.
fn key_svc(preset: &ParamOverrides) -> ParamOverrides {
    let mut params = preset.clone();
    params.set("spatial.inter_layer", 2.0);
    params
}

/// How soon, and how close to the undisturbed stream, a stream recovers.
struct Recovery {
    frames: usize,
    shortfall_db: f64,
}

const FLAT_RECOVERY: Recovery = Recovery {
    frames: RECOVERY_FRAMES,
    shortfall_db: RECOVERED_DB,
};
/// HEVC's presets code the default scaling lists (`hevc.scaling_list`), whose
/// coarser high-frequency steps trade PSNR for VMAF and MS-SSIM, and the lists
/// lift the undisturbed stream's static half more than the refinement after a
/// starved key: the trellis rungs' refined half holds 0.7-2.1 dB under it
/// (Default 41.12 vs 41.83 dB, slow 40.03 vs 42.11), where without the lists
/// it overshoots (42.62 vs 39.45, 43.07 vs 39.29). The refined half stays at or
/// above the undisturbed stream without the lists (41.12 vs 39.45, 40.03 vs
/// 39.29), and fast and faster recover past the undisturbed stream; as
/// [`SVC_RECOVERED_DB`], the anchor stands above what a refinement reaches. On
/// real keys the lists shrink the periodic-key pulse (600-frame proportionate
/// check, medium, keys every 150: key-attributed pulse -0.09 dB;
/// docs/handoff/psy-20261128.md).
const HEVC_SCALED_RECOVERED_DB: f64 = 2.5;
const HEVC_SCALED_RECOVERY: Recovery = Recovery {
    frames: RECOVERY_FRAMES,
    shortfall_db: HEVC_SCALED_RECOVERED_DB,
};
const LAYERED_RECOVERY: Recovery = Recovery {
    frames: LAYERED_RECOVERY_FRAMES,
    shortfall_db: LAYERED_RECOVERED_DB,
};
/// Largest shortfall of the full-size layer of an SVC stream. Its
/// undisturbed static half is the stationary-startup anchor (`AV1 L2 Medium`: the
/// first unit's S1 coded near the base's quantizer, 44.4 dB), finer than a
/// refinement at S1's inter level is priced (offsets down to -12.5 at reuse
/// 16): the recovered half stays at 42.4 dB (35.3-36.3 without the reuse term;
/// 35.9 for the rest of the run before S1's key unit was analysed against its
/// own last picture). AV1 L2 Fast recovers past it (47.5 vs 44.3).
const SVC_RECOVERED_DB: f64 = 2.5;
const SVC_RECOVERY: Recovery = Recovery {
    frames: RECOVERY_FRAMES,
    shortfall_db: SVC_RECOVERED_DB,
};
/// The same for VP9 SVC, whose stationary-startup anchor stands further
/// above what a refinement reaches: VP9 L2 Medium's undisturbed static half is
/// 44.5 dB (the first unit's S1 at q 37), the recovered one 41.0 (33.0
/// without the reuse term). The reuse term asks for the same refinement as
/// in AV1 L2 Medium (-10.9 QP units at the same reuse count), but VP9's S1 codes
/// this picture at q 145-155 against AV1's 125-139, so the priced
/// refinement lands at q ~76 (AV1 ~53). VP9 L2 Fast, whose S1 runs at q
/// ~65, recovers past it (46.8 vs 43.2).
const VP9_SVC_RECOVERED_DB: f64 = 4.0;
const VP9_SVC_RECOVERY: Recovery = Recovery {
    frames: RECOVERY_FRAMES,
    shortfall_db: VP9_SVC_RECOVERED_DB,
};

/// The full check: the starved key degrades the static half, the reuse term
/// is what recovers its copies (the stream without it stays
/// [`MIN_REUSE_GAIN_DB`] below), and with it they recover.
fn check<B: CodecBackend>(codec: Codec, preset: &ParamOverrides, recovery: &Recovery) {
    let steady = encode::<B>(codec, preset, (false, true), FRAMES);
    let starved = encode::<B>(codec, preset, (true, true), FRAMES);
    let stuck = encode::<B>(codec, preset, (true, false), FRAMES);
    for index in STARVED_KEY + recovery.frames..FRAMES {
        assert!(
            starved[index] > stuck[index] + MIN_REUSE_GAIN_DB,
            "{codec:?} reuse gain, frame {index}: {:.2} vs {:.2} dB without the term",
            starved[index],
            stuck[index]
        );
    }
    assert_recovers(codec, (&steady, &starved), recovery);
}

/// The check of a preset: the starved key degrades the static half and the
/// reuse term recovers it, over a run ending [`STAYS_RECOVERED_FRAMES`]
/// after the recovery. The premise that without the term the copies stay
/// degraded is the codec's [`check`]; leaving it out here, and the rest of
/// the run, keeps the preset sweep under 1 s of test time.
fn check_preset<B: CodecBackend>(codec: Codec, preset: &ParamOverrides, recovery: &Recovery) {
    let frames = STARVED_KEY + recovery.frames + STAYS_RECOVERED_FRAMES;
    let steady = encode::<B>(codec, preset, (false, true), frames);
    let starved = encode::<B>(codec, preset, (true, true), frames);
    assert_recovers(codec, (&steady, &starved), recovery);
}

/// The starved key really is degraded, and the static half recovers by
/// `recovery.frames` after it and stays recovered.
fn assert_recovers(codec: Codec, (steady, starved): (&[f64], &[f64]), recovery: &Recovery) {
    assert!(
        starved[STARVED_KEY] < steady[STARVED_KEY] - DEGRADED_DB,
        "{codec:?}: key {:.2} vs {:.2} dB",
        starved[STARVED_KEY],
        steady[STARVED_KEY]
    );
    for index in STARVED_KEY + recovery.frames..steady.len() {
        assert!(
            starved[index] > steady[index] - recovery.shortfall_db,
            "{codec:?}, frame {index}: {:.2} vs {:.2} dB",
            starved[index],
            steady[index]
        );
    }
}

#[test]
fn h264_static_content_recovers_from_a_starved_key() {
    check::<nc_h264::H264Backend>(Codec::H264, &flat(), &FLAT_RECOVERY);
}

#[test]
fn h264_layered_streams_recover_at_the_next_base_frame() {
    // The Default carries the codec's premise (without the reuse term the
    // copies stay degraded); the shipped rungs, like every other codec's, are
    // checked for the recovery only: since the Fast rung took the Default's
    // rate-control set (2026-11-19) its copies without the term no longer
    // stay 3 dB down (37.0 against 38.9 dB at frame 20), which says nothing
    // about the term.
    check::<nc_h264::H264Backend>(Codec::H264, &ParamOverrides::default(), &LAYERED_RECOVERY);
    for preset in [
        shipped(Codec::H264, 1, "fast"),
        shipped(Codec::H264, 1, "faster"),
        shipped(Codec::H264, 1, "veryfast"),
        // The slower rung: the shared bundle, then H.264's levers (nc_encoder::presets).
        shipped(Codec::H264, 1, "slower"),
        // The slow rung: the Default plus slower's final stage and winner walk.
        shipped(Codec::H264, 1, "slow"),
    ] {
        check_preset::<nc_h264::H264Backend>(Codec::H264, &preset, &LAYERED_RECOVERY);
    }
}

#[test]
fn av1_static_content_recovers_from_a_starved_key() {
    // Loop restoration (off in the shipped presets) filters every
    // reference after CDEF, so its streams must recover too. With the
    // unified structure's reference plan the starved key becomes the
    // high-quality frame later ones may predict from: at every depth, they
    // must not keep the poor picture alive.
    for preset in [
        ParamOverrides::default(),
        shipped(Codec::Av1, 1, "fast"),
        // The slower rung: the shared bundle, then AV1's levers (nc_encoder::presets).
        shipped(Codec::Av1, 1, "slower"),
        // The slow rung: the Default plus the gated RD partition search.
        shipped(Codec::Av1, 1, "slow"),
        overrides(&[("av1.restoration", 1.0)]),
        overrides(&[("structure.unified", 1.0)]),
        overrides(&[
            ("structure.unified", 1.0),
            ("structure.secondary_min_depth", 0.0),
            ("refs.second_full", 1.0),
        ]),
    ] {
        check::<nc_av1::Av1Backend>(Codec::Av1, &preset, &FLAT_RECOVERY);
    }
}

/// The SVC presets (two spatial layers): the full-size layer, which a
/// 720p receiver shows, recovers from a starved key unit at its next picture
/// (`SVC_RECOVERY`), and AV1 L2 Fast's still content is not left at the
/// blurred base (its enhancement pictures coded from the base only use the
/// exact forward transform: 44.3 dB undisturbed, 32.3 before).
#[test]
fn av1_svc_presets_recover() {
    for preset in [
        shipped(Codec::Av1, 2, "medium"),
        shipped(Codec::Av1, 2, "fast"),
    ] {
        check_preset::<nc_av1::Av1Backend>(Codec::Av1, &preset, &SVC_RECOVERY);
        let ksvc = key_svc(&preset);
        check_preset::<nc_av1::Av1Backend>(Codec::Av1, &ksvc, &SVC_RECOVERY);
    }
}

/// Three spatial layers (`spatial.layers = 3`): after a starved key temporal
/// unit, BOTH upper layers (`S1` at 128x64 and `S2` at 256x128, so `S1` spans
/// two 64x64 AV1 superblocks horizontally just like the 1- and 2-layer tests'
/// full-size layer) stay degraded when `persist.reuse = 0` and refine on
/// static content when `persist.reuse = 1` with the three-layer presets
/// (`AV1 L3 Medium`, `AV1 L3 Fast`) in both full SVC and K-SVC (`inter_layer = 2`).
fn frame_sized(width: usize, height: usize, index: usize) -> Picture {
    let mut picture = Picture::new(width, height, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                *v = if plane != PlaneIndex::Y {
                    128
                } else if x < width / 2 {
                    let (xf, yf) = (x as f64, y as f64);
                    (128.
                        + 40. * (xf * 0.7 + yf * 0.3).sin()
                        + 30. * (yf * 1.1).sin() * (xf * 0.45).cos()
                        + ((x * 37 + y * 91) % 23) as f64) as u8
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

fn static_psnr_cols(source: &Picture, recon: &Picture, static_w: usize) -> f64 {
    let h = recon.height();
    let (s, r) = (
        source.plane(PlaneIndex::Y).view(),
        recon.plane(PlaneIndex::Y).view(),
    );
    let sse: u64 = (0..h)
        .map(|y| {
            s.row(y)[..static_w]
                .iter()
                .zip(&r.row(y)[..static_w])
                .map(|(&a, &b)| u64::from(a.abs_diff(b)).pow(2))
                .sum::<u64>()
        })
        .sum();
    let mse = sse as f64 / (h * static_w) as f64;
    10. * (255. * 255. / mse.max(1e-9)).log10()
}

/// Scale factor for 3-layer K-SVC recovery (`256x128` top / `128x64` `S1` /
/// `64x32` `S0`), giving `S1` two 64x64 AV1 superblocks horizontally so
/// per-superblock `delta_q` separates the static left half from the moving half.
const THREE_LAYER_KSVC_SCALE: usize = 2;

fn run_three_layer_recovery<B: CodecBackend>(
    codec: Codec,
    preset: &ParamOverrides,
    box_downscale: bool,
    scale: usize,
    (starve, reuse): (bool, bool),
    frames: usize,
) -> (Vec<f64>, Vec<f64>) {
    let w = WIDTH * scale;
    let h = HEIGHT * scale;
    let target_bps = TARGET_BPS * (scale * scale) as u64;

    let dsp = nc_dsp::Dsp::new();
    let mut lanczos = nc_dsp::PlaneResampler::new((w, h), (w / 2, h / 2));
    let mut s1_ref = Picture::new(w / 2, h / 2, 0).unwrap();
    let mut params = preset.clone();
    params.set("spatial.layers", 3.0);
    params.set("persist.reuse", if reuse { 1.0 } else { 0.0 });
    params.set("rate.first_key_refine_qp", 0.0);
    let mut encoder = Encoder::<B>::new(EncoderConfig {
        codec,
        width: w,
        height: h,
        frame_rate: FrameRate { num: 15, den: 1 },
        quantizer: 180,
        intra_period: 1000,
        block_log2: 4,
        key_qp_offset: None,
        temporal_layers: 1,
        signal: StreamSignal::default(),
        params,
    })
    .unwrap();
    let rate = |target| RateControlConfig::new(target);
    encoder.set_rate_control(rate(target_bps)).unwrap();
    let mut s1_psnrs = Vec::with_capacity(frames);
    let mut s2_psnrs = Vec::with_capacity(frames);
    for index in 0..frames {
        if starve && index == STARVED_KEY {
            encoder.set_rate_control(rate(STARVED_BPS)).unwrap();
            encoder.request_keyframe();
        } else if starve && index == STARVED_KEY + 1 {
            encoder.set_rate_control(rate(target_bps)).unwrap();
        }
        let source = frame_sized(w, h, index);
        if box_downscale {
            dsp.downscale_2x(
                &source.plane(PlaneIndex::Y).view(),
                &mut s1_ref.plane_mut(PlaneIndex::Y).view_mut(),
            );
        } else {
            dsp.resample_plane_with(
                &mut lanczos,
                &source.plane(PlaneIndex::Y).view(),
                &mut s1_ref.plane_mut(PlaneIndex::Y).view_mut(),
            );
        }
        encoder.encode(&source);
        s1_psnrs.push(static_psnr_cols(
            &s1_ref,
            encoder.layer_reconstruction(1).expect("S1 recon"),
            (STATIC_WIDTH * scale) / 2,
        ));
        s2_psnrs.push(static_psnr_cols(
            &source,
            encoder.layer_reconstruction(2).expect("S2 recon"),
            STATIC_WIDTH * scale,
        ));
    }
    (s1_psnrs, s2_psnrs)
}

fn check_three_layer_preset<B: CodecBackend>(
    codec: Codec,
    name: &str,
    preset: &ParamOverrides,
    box_downscale: bool,
    ksvc_scale: usize,
    (s1_recovery, s2_recovery): (&Recovery, &Recovery),
) {
    let frames = STARVED_KEY + s1_recovery.frames + STAYS_RECOVERED_FRAMES;
    let run = |cfg: &ParamOverrides, scale: usize, flags: (bool, bool)| {
        run_three_layer_recovery::<B>(codec, cfg, box_downscale, scale, flags, frames)
    };
    let (steady_s1, steady_s2) = run(preset, 1, (false, true));
    let (starved_s1, starved_s2) = run(preset, 1, (true, true));
    let (stuck_s1, stuck_s2) = run(preset, 1, (true, false));
    // The reuse term must be what recovers a layer, unless the layer recovers
    // without it: VP9 L3 Fast's S1 does since its partial forward transform
    // stops below relative quantizer 0.5 (rate-scaling audit 2026-11-28): its
    // full transforms code the detail the starved key lacks (S1 37.0 dB
    // without the term against 25.8 before, steady 43.3; with it 38.6).
    let recovered_without_term = |steady: &[f64], stuck: &[f64], index: usize, r: &Recovery| {
        steady[index] - stuck[index] <= r.shortfall_db
    };
    for index in STARVED_KEY + s1_recovery.frames..frames {
        assert!(
            recovered_without_term(&steady_s1, &stuck_s1, index, s1_recovery)
                || starved_s1[index] > stuck_s1[index] + MIN_REUSE_GAIN_DB,
            "{name} S1 reuse gain frame {index}: {:.2} vs {:.2} dB",
            starved_s1[index],
            stuck_s1[index]
        );
        assert!(
            recovered_without_term(&steady_s2, &stuck_s2, index, s2_recovery)
                || starved_s2[index] > stuck_s2[index] + MIN_REUSE_GAIN_DB,
            "{name} S2 reuse gain frame {index}: {:.2} vs {:.2} dB",
            starved_s2[index],
            stuck_s2[index]
        );
    }
    assert_recovers(codec, (&steady_s1, &starved_s1), s1_recovery);
    assert_recovers(codec, (&steady_s2, &starved_s2), s2_recovery);

    let ksvc_preset = key_svc(preset);
    let (k_steady_s1, k_steady_s2) = run(&ksvc_preset, ksvc_scale, (false, true));
    let (k_starved_s1, k_starved_s2) = run(&ksvc_preset, ksvc_scale, (true, true));
    assert_recovers(codec, (&k_steady_s1, &k_starved_s1), s1_recovery);
    assert_recovers(codec, (&k_steady_s2, &k_starved_s2), s2_recovery);
}

#[test]
fn av1_three_layer_svc_recovers_every_upper_layer() {
    const THREE_LAYER_S1_RECOVERED_DB: f64 = 6.0;
    const THREE_LAYER_S2_RECOVERED_DB: f64 = 3.5;

    let s1_recovery = Recovery {
        frames: RECOVERY_FRAMES + 1,
        shortfall_db: THREE_LAYER_S1_RECOVERED_DB,
    };
    let s2_recovery = Recovery {
        frames: RECOVERY_FRAMES + 1,
        shortfall_db: THREE_LAYER_S2_RECOVERED_DB,
    };
    for (name, preset, box_downscale) in [
        ("AV1 L3 Medium", shipped(Codec::Av1, 3, "medium"), false),
        ("AV1 L3 Fast", shipped(Codec::Av1, 3, "fast"), true),
    ] {
        check_three_layer_preset::<nc_av1::Av1Backend>(
            Codec::Av1,
            name,
            &preset,
            box_downscale,
            THREE_LAYER_KSVC_SCALE,
            (&s1_recovery, &s2_recovery),
        );
    }
}

/// The VP9 SVC presets, as `av1_svc_presets_recover`: VP9 L2 Fast's partial
/// forward transform is exact on enhancement pictures coded from the base
/// only (`nc-vp9` `coding_from_base_only`).
#[test]
fn vp9_svc_presets_recover() {
    for preset in [
        shipped(Codec::Vp9, 2, "medium"),
        shipped(Codec::Vp9, 2, "fast"),
    ] {
        check_preset::<nc_vp9::Vp9Backend>(Codec::Vp9, &preset, &VP9_SVC_RECOVERY);
        let ksvc = key_svc(&preset);
        check_preset::<nc_vp9::Vp9Backend>(Codec::Vp9, &ksvc, &VP9_SVC_RECOVERY);
    }
}

#[test]
fn vp9_three_layer_svc_recovers_every_upper_layer() {
    const VP9_THREE_LAYER_S1_RECOVERED_DB: f64 = 7.5;
    const VP9_THREE_LAYER_S2_RECOVERED_DB: f64 = 5.0;

    let s1_recovery = Recovery {
        frames: RECOVERY_FRAMES + 1,
        shortfall_db: VP9_THREE_LAYER_S1_RECOVERED_DB,
    };
    let s2_recovery = Recovery {
        frames: RECOVERY_FRAMES + 1,
        shortfall_db: VP9_THREE_LAYER_S2_RECOVERED_DB,
    };
    for (name, preset, box_downscale) in [
        ("VP9 L3 Medium", shipped(Codec::Vp9, 3, "medium"), false),
        ("VP9 L3 Fast", shipped(Codec::Vp9, 3, "fast"), true),
    ] {
        check_three_layer_preset::<nc_vp9::Vp9Backend>(
            Codec::Vp9,
            name,
            &preset,
            box_downscale,
            THREE_LAYER_KSVC_SCALE,
            (&s1_recovery, &s2_recovery),
        );
    }
}

#[test]
fn av1_layered_streams_recover_at_the_next_base_frame() {
    // Faster layers where its gate opens; Veryfast layers every stream.
    for name in ["faster", "veryfast"] {
        check::<nc_av1::Av1Backend>(Codec::Av1, &shipped(Codec::Av1, 1, name), &LAYERED_RECOVERY);
    }
}

#[test]
fn hevc_presets_recover() {
    for preset in [
        ParamOverrides::default(),
        shipped(Codec::Hevc, 1, "fast"),
        shipped(Codec::Hevc, 1, "faster"),
        // The slower rung: the shared bundle, then HEVC's deltas (nc_encoder::presets).
        shipped(Codec::Hevc, 1, "veryslow"),
        // The slower rung: between slow and veryslow.
        shipped(Codec::Hevc, 1, "slower"),
        // The slow rung: the Default plus the gated RD partition search.
        shipped(Codec::Hevc, 1, "slow"),
    ] {
        check_preset::<nc_hevc::HevcBackend>(Codec::Hevc, &preset, &HEVC_SCALED_RECOVERY);
    }
}

#[test]
fn vp9_presets_recover() {
    for preset in [
        ParamOverrides::default(),
        shipped(Codec::Vp9, 1, "fast"),
        shipped(Codec::Vp9, 1, "faster"),
        shipped(Codec::Vp9, 1, "veryfast"),
        // The slower rung: the shared bundle, then VP9's levers (nc_encoder::presets).
        shipped(Codec::Vp9, 1, "slower"),
        // The slow rung: the Default plus the gated RD partition search.
        shipped(Codec::Vp9, 1, "slow"),
    ] {
        check_preset::<nc_vp9::Vp9Backend>(Codec::Vp9, &preset, &FLAT_RECOVERY);
    }
}

#[test]
fn vvc_presets_recover() {
    for preset in [
        ParamOverrides::default(),
        shipped(Codec::Vvc, 1, "fast"),
        shipped(Codec::Vvc, 1, "faster"),
        // The slower rung: the shared bundle, then VVC's levers (nc_encoder::presets).
        shipped(Codec::Vvc, 1, "veryslow"),
        // The slower rung: between slow and veryslow.
        shipped(Codec::Vvc, 1, "slower"),
        // The slow rung: the Default plus the gated RD partition search.
        shipped(Codec::Vvc, 1, "slow"),
    ] {
        check_preset::<nc_vvc::VvcBackend>(Codec::Vvc, &preset, &FLAT_RECOVERY);
    }
}

#[test]
fn av2_presets_recover() {
    for preset in [
        ParamOverrides::default(),
        // The slower rung: the shared bundle, then AV2's levers (nc_encoder::presets).
        shipped(Codec::Av2, 1, "slower"),
        // The slow rung: the Default plus the gated RD partition search.
        shipped(Codec::Av2, 1, "slow"),
    ] {
        check_preset::<nc_av2::Av2Backend>(Codec::Av2, &preset, &FLAT_RECOVERY);
    }
}

#[test]
fn av2_layered_streams_recover_at_the_next_base_frame() {
    // Fast layers where AV1 Faster's gates open; Faster every stream whose
    // camera does not shake and whose scene is not mostly static.
    for name in ["fast", "faster"] {
        check_preset::<nc_av2::Av2Backend>(
            Codec::Av2,
            &shipped(Codec::Av2, 1, name),
            &LAYERED_RECOVERY,
        );
    }
}

/// `preset` with the static copy on (`decision.static_copy`, loose: copies
/// of cells refined at up to twice the frame's step).
fn with_static_copy(preset: ParamOverrides) -> ParamOverrides {
    let mut params = preset;
    params.set("decision.static_copy", 2.0);
    params.set("decision.static_copy_change", 2.0);
    params
}

/// The static copy does not freeze a starved area: the starved key leaves
/// its cells refined only at the key's coarse step, so they are coded
/// normally, the reuse term refines them, and only then are they copied
/// (`nc-encoder` `static_copy.rs`). Each codec's fastest rung, where the
/// copy is meant to run.
#[test]
fn static_copy_presets_recover() {
    let copy = |codec, name| with_static_copy(shipped(codec, 1, name));
    check_preset::<nc_h264::H264Backend>(
        Codec::H264,
        &copy(Codec::H264, "veryfast"),
        &LAYERED_RECOVERY,
    );
    check_preset::<nc_hevc::HevcBackend>(
        Codec::Hevc,
        &copy(Codec::Hevc, "faster"),
        &HEVC_SCALED_RECOVERY,
    );
    check_preset::<nc_vvc::VvcBackend>(Codec::Vvc, &copy(Codec::Vvc, "faster"), &FLAT_RECOVERY);
    check_preset::<nc_av1::Av1Backend>(
        Codec::Av1,
        &copy(Codec::Av1, "veryfast"),
        &LAYERED_RECOVERY,
    );
    check_preset::<nc_vp9::Vp9Backend>(Codec::Vp9, &copy(Codec::Vp9, "veryfast"), &FLAT_RECOVERY);
    check_preset::<nc_av2::Av2Backend>(Codec::Av2, &copy(Codec::Av2, "faster"), &LAYERED_RECOVERY);
}

/// The stream of the first `STARVED_KEY` frames, undisturbed, at `params`.
fn stream<B: CodecBackend>(codec: Codec, params: ParamOverrides) -> Vec<u8> {
    let mut encoder = new_encoder::<B>(codec, params);
    (0..STARVED_KEY)
        .flat_map(|index| encoder.encode(&frame(index)).data)
        .collect()
}

/// The fixture exercises the static copy: on each codec's fastest rung its
/// still half, refined by the key, is copied, so the stream differs from the
/// stream without it (otherwise `static_copy_presets_recover` proves
/// nothing). Not VP9 Veryfast: its streams with and without the copy are
/// identical on this picture (2026-12-05), so the stream does not show
/// whether the copy was taken (its own decision may code the same
/// zero-vector skips); its copy is exercised on real clips (`frame_cost`:
/// 85-91 % of a static-camera clip copied).
#[test]
fn the_fixture_exercises_the_static_copy() {
    fn differs<B: CodecBackend>(codec: Codec, name: &str) {
        let preset = shipped(codec, 1, name);
        let without = stream::<B>(codec, preset.clone());
        let with = stream::<B>(codec, with_static_copy(preset));
        assert_ne!(
            without, with,
            "{codec:?} {name}: the static copy took nothing"
        );
    }
    differs::<nc_h264::H264Backend>(Codec::H264, "veryfast");
    differs::<nc_hevc::HevcBackend>(Codec::Hevc, "faster");
    differs::<nc_vvc::VvcBackend>(Codec::Vvc, "faster");
    differs::<nc_av1::Av1Backend>(Codec::Av1, "veryfast");
    differs::<nc_av2::Av2Backend>(Codec::Av2, "faster");
}
