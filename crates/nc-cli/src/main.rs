//! `nanocodec`: the command-line encoder and subset decoder.
//!
//! Commands and options: `help.rs` (`nanocodec help`), the one list the
//! help and the project site's command-line page are generated from.
//!
//! `--bitrate kbps` enables realtime rate control; otherwise `--qp` is required.
//! `--qp` with bitrate is an initial seed, and no longer fixes frame quantizers.
//! Input is raw I420, or YV12/NV12 with `--input-format`. `--qp` is the codec's native quantiser (AV1/VP9:
//! `base_q_idx`; H.264, HEVC: QP). `--fps` accepts `30`, `29.97` or `30000/1001`.
//! AV1 and VP9 are written as IVF, H.264 and HEVC as raw Annex-B elementary streams.
//! `--key-qp-offset D` codes fixed-QP key frames D steps of the codec's
//! quantiser finer than `--qp` (QP, or `base_q_idx` for AV1/VP9/AV2; an
//! experiment knob, the backend picks a default otherwise).
//! `--recon` gets the reconstruction of every coded frame (what a decoder
//! outputs); `--display-recon` one picture per input frame, what a decoder
//! shows at that frame's time: a frame left uncoded (held as a repeat of the
//! picture, `hold.*`, or dropped by rate control) repeats the last one.
//! `--sse-log frames.csv --sse-reference ref.yuv` logs every shown
//! picture's per-plane squared error against the reference (`sse_log.rs`).
//! `--intra-period N` codes a key frame every N frames and inter frames in
//! between; the default is a key frame every 10 seconds of video.
//! Heuristic parameters: `--preset` (the speed ladder `veryfast`, `faster`,
//! `fast`, `medium` = the codec's Default and the default; names relative to
//! our own Default, not x264's speeds), then `--params FILE`, then each
//! `--param name=value`, later settings winning (see `params.rs`).
//! `--film-grain [STRENGTH]` (AV1 only) turns on film grain synthesis
//! (`grain.enable`, and `grain.strength` when given), over those.
//! Any path option given as `-` is stdin (inputs) or stdout (outputs), one
//! of each at most (`stdio.rs`).

// `deny`, not `forbid`: the memory-mapped input reader (`input/mapped.rs`)
// is the one allowed `unsafe` call (CLAUDE.md "`unsafe` is confined").
#![deny(unsafe_code)]

mod colour;
mod decode;
mod display;
mod extract;
mod forced_skips;
mod frame_boundary;
mod framing;
mod help;
mod input;
mod key_oracle;
mod label_columns;
mod label_dump;
mod md5;
mod mux;
#[cfg(test)]
mod outcome_tests;
mod params;
mod qp_replay;
mod rate_control;
mod rate_warning;
mod rtp;
mod session;
mod spatial_stats;
mod sse_log;
#[cfg(feature = "analysis")]
mod stat;
mod stdio;
mod timestamps;

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use label_dump::LabelDump;

use crate::framing::IvfWriter;
use crate::spatial_stats::SpatialTelemetry;
use nc_av1::Av1Backend;
use nc_av2::Av2Backend;
use nc_common::{Picture, yuv};

use crate::input::{FrameReader, InputFormat};
use nc_encoder::{
    Codec, CodecBackend, EncodedFrame, Encoder, EncoderConfig, FrameRate, FrameType,
    MAX_TEMPORAL_LAYERS, MICROS_PER_SECOND, ParamOverrides, RateControlConfig, RateControlStats,
    ScalabilityMode, SessionSwitches, StreamSignal, TimingSignal,
};
use nc_h264::H264Backend;
use nc_hevc::HevcBackend;
use nc_vp9::Vp9Backend;

/// Default leaf block size during bring-up: 16x16.
const DEFAULT_BLOCK_LOG2: u8 = 4;
/// The AV2 backend accepts only 8x8 leaves (`docs/handoff/vp9-av2.md`).
const AV2_BLOCK_LOG2: u8 = 3;
/// VVC's fixed-partition leaf size (32x32, the smaller CTU); the default
/// planners choose leaves up to the CTU size (`vvc.ctu_size`).
const VVC_BLOCK_LOG2: u8 = 5;
/// Default key-frame interval in seconds when `--intra-period` is not given:
/// the live-stream setting the evaluation uses (10 s).
const DEFAULT_INTRA_PERIOD_SECONDS: u32 = 10;

/// `encode`/`session` path options read, any one of which may be stdin (`-`).
const ENCODE_INPUT_FLAGS: &[&str] = &[
    "--input",
    "--sse-reference",
    "--timestamps",
    "--params",
    "--qp-replay",
    "--key-offsets",
    "--partition-replay",
    "--forced-skips",
];
/// `encode`/`session` path options written, any one of which may be stdout (`-`).
const ENCODE_OUTPUT_FLAGS: &[&str] = &[
    "--output",
    "--recon",
    "--display-recon",
    "--layer-md5",
    "--spatial-stats",
    "--filter-stats",
    "--sse-log",
    "--rate-log",
    "--analysis-log",
    "--partition-record",
    "--forced-skips-log",
    "--timestamps-out",
    "--display",
    "--rtp",
];

#[derive(Debug)]
struct EncodeArgs {
    codec: Codec,
    input: PathBuf,
    input_format: InputFormat,
    /// `--output`: required by `encode`, unused by `session`.
    output: Option<PathBuf>,
    recon: Option<PathBuf>,
    /// `--display-recon`: the picture shown at every input frame's time.
    display_recon: Option<PathBuf>,
    /// `--layer-md5`: CSV of per-layer coded picture dimensions, bytes and MD5.
    layer_md5: Option<PathBuf>,
    /// `--spatial-stats`: JSON summary of spatial reference and byte statistics.
    spatial_stats: Option<PathBuf>,
    /// `--filter-stats`: JSON of the filter searches' outcomes by tool and role.
    filter_stats: Option<PathBuf>,
    /// `--label-dump`: the shard directory of the encoder's decision labels.
    label_dump: Option<PathBuf>,
    /// `--label-tool NAME:PARAM=VALUE[,...]`: the tools labelled per superblock.
    label_tools: Vec<nc_encoder::labels::LabelTool>,
    /// The dump's optional records.
    label_extras: label_dump::Extras,
    /// `--label-tables`: the dump's tables to write (`None`: all).
    label_tables: Option<Vec<String>>,
    /// `--sse-log` and its `--sse-reference`: the shown pictures' errors.
    sse_log: Option<(PathBuf, PathBuf)>,
    width: usize,
    height: usize,
    frame_rate: FrameRate,
    quantizer: u32,
    frames: u32,
    block_log2: u8,
    /// `--block` was given: the encoder must code that fixed size somewhere.
    block_requested: bool,
    intra_period: u32,
    key_qp_offset: Option<i32>,
    temporal_layers: u8,
    signal: StreamSignal,
    params: ParamOverrides,
    rate_control: Option<RateControlConfig>,
    /// Mid-stream rate-control changes (`--rate-change`), in frame order.
    rate_changes: Vec<rate_control::RateChange>,
    /// Mid-stream resolution changes (`--resize FRAME:WxH`), in frame
    /// order: the input's frames have the new size from FRAME on.
    resizes: Vec<(u32, usize, usize)>,
    /// Input frames coded as key frames on request (`--keyframe FRAME`), in
    /// order: as a live caller's "request a key frame" before that frame.
    keyframes: Vec<u32>,
    rate_log: Option<PathBuf>,
    /// `--qp-replay`: quantizers imposed on rate control's plan, by input
    /// frame (`qp_replay.rs`).
    qp_replay: Option<qp_replay::Replay>,
    /// `--key-offsets`: QP offsets per 8x8 cell imposed on key frames, by
    /// input frame (`key_oracle.rs`).
    key_offsets: Option<key_oracle::KeyOffsets>,
    /// `--analysis-log`: every frame's analysis per 8x8 cell (`key_oracle.rs`).
    analysis_log: Option<PathBuf>,
    /// `--partition-record` / `--partition-replay`: the transplant oracle.
    transplant: Transplant,
    /// `--forced-skips`: blocks coded as the codec's skip, by input frame
    /// (`forced_skips.rs`, a diagnostic).
    forced_skips: Option<nc_encoder::ForcedSkipMap>,
    /// `--forced-skips-log`: where the applied forced skips go.
    forced_skips_log: Option<PathBuf>,
    /// Input frame times (`--timestamps`), microseconds.
    timestamps: Option<Vec<i64>>,
    timestamps_out: Option<PathBuf>,
    /// Loss simulation (`--simulate-loss N[:S]`): every coded frame is
    /// acknowledged at once, except frame `N` (or spatial layer `S` on TU `N`),
    /// which is reported lost and left out of every output.
    simulate_loss: Option<SimulatedLoss>,
    /// `--rtp` and its options: the coded units as RTP packets.
    rtp: Option<rtp::RtpOptions>,
}

/// `--simulate-loss FRAME[:SPATIAL_ID]`.
#[derive(Clone, Copy, Debug)]
struct SimulatedLoss {
    frame: u64,
    spatial_id: Option<u8>,
}

/// `nanocodec --version`: the package version and the commit the binary was
/// built from (`build.rs`; "-dirty": crates/ or presets/ had local changes).
const VERSION: &str = concat!(
    "nanocodec ",
    env!("CARGO_PKG_VERSION"),
    " ",
    env!("NC_GIT_COMMIT"),
    env!("NC_GIT_DIRTY")
);

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if matches!(args.first().map(String::as_str), Some("--version" | "-V")) {
        println!("{VERSION}");
        return ExitCode::SUCCESS;
    }
    if matches!(
        args.first().map(String::as_str),
        Some("help" | "--help" | "-h")
    ) {
        if args.get(1).map(String::as_str) == Some("--developer") {
            print!("{}", help::developer_text());
        } else {
            print!("{}", help::text());
        }
        return ExitCode::SUCCESS;
    }
    if args.first().map(String::as_str) == Some("params") {
        let codec = args
            .iter()
            .position(|a| a == "--codec")
            .and_then(|i| args.get(i + 1));
        return match params::listing(codec.map(String::as_str)) {
            Ok(text) => {
                print!("{text}");
                ExitCode::SUCCESS
            }
            Err(message) => {
                eprintln!("nanocodec: {message}");
                ExitCode::FAILURE
            }
        };
    }
    if args.first().map(String::as_str) == Some("decode") {
        return match decode::run(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("nanocodec: {message}");
                ExitCode::FAILURE
            }
        };
    }
    #[cfg(feature = "analysis")]
    if args.first().map(String::as_str) == Some("stat") {
        return match stat::run(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("nanocodec: {message}");
                ExitCode::FAILURE
            }
        };
    }
    if let Some(command @ ("packetize" | "depacketize")) = args.first().map(String::as_str) {
        let result = if command == "packetize" {
            rtp::run_packetize(&args[1..])
        } else {
            rtp::run_depacketize(&args[1..])
        };
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("nanocodec: {message}");
                ExitCode::FAILURE
            }
        };
    }
    if args.first().map(String::as_str) == Some("extract") {
        return match extract::run(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("nanocodec: {message}");
                ExitCode::FAILURE
            }
        };
    }
    if args.first().map(String::as_str) == Some("session") {
        return match parse_encode(&args[1..]).and_then(|a| session::run(&a, &args[1..])) {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("nanocodec: {message}");
                ExitCode::FAILURE
            }
        };
    }
    if args.first().map(String::as_str) != Some("encode") {
        eprint!("{}", help::text());
        return ExitCode::from(2);
    }
    match parse_encode(&args[1..]).and_then(|a| encode(&a)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("nanocodec: {message}");
            ExitCode::FAILURE
        }
    }
}

fn parse_codec(name: &str) -> Result<Codec, String> {
    match name {
        "av1" => Ok(Codec::Av1),
        "vp9" => Ok(Codec::Vp9),
        "av2" => Ok(Codec::Av2),
        "hevc" => Ok(Codec::Hevc),
        "vvc" | "h266" => Ok(Codec::Vvc),
        "h264" => Ok(Codec::H264),
        other => Err(format!(
            "unsupported codec '{other}' (implemented: av1, h264, hevc, vvc, vp9, av2)"
        )),
    }
}

fn parse_block_log2(block: Option<&str>, codec: Codec) -> Result<u8, String> {
    match block {
        None if codec == Codec::Av2 => Ok(AV2_BLOCK_LOG2),
        None if codec == Codec::Vvc => Ok(VVC_BLOCK_LOG2),
        None => Ok(DEFAULT_BLOCK_LOG2),
        Some("8") => Ok(3),
        Some("16") => Ok(4),
        Some("32") => Ok(5),
        Some("64") => Ok(6),
        Some(other) => Err(format!("unsupported --block {other}")),
    }
}

/// The text of the file at `path` (`-`: stdin).
fn read_text(path: &str) -> Result<String, String> {
    std::io::read_to_string(stdio::open(Path::new(path))?).map_err(|e| format!("{path}: {e}"))
}

#[allow(
    clippy::too_many_lines,
    reason = "one struct field per option; the parsing itself lives in helpers"
)]
fn parse_encode(args: &[String]) -> Result<EncodeArgs, String> {
    stdio::check_streams(args, ENCODE_INPUT_FLAGS, ENCODE_OUTPUT_FLAGS)?;
    let get = |flag: &str| -> Option<String> {
        let i = args.iter().position(|a| a == flag)?;
        args.get(i + 1).cloned()
    };
    let required = |v: Option<String>, flag: &str| v.ok_or_else(|| format!("missing {flag}"));
    let number = |v: String, flag: &str| {
        v.parse::<u64>()
            .map_err(|_| format!("bad value for {flag}: {v}"))
    };

    let codec = parse_codec(&required(get("--codec"), "--codec")?)?;
    let rate_control = rate_control::parse(args)?;
    let rate_changes = rate_control::changes(args, rate_control)?;
    let timestamps = get("--timestamps")
        .map(|path| {
            timestamps::read(stdio::open(Path::new(&path))?).map_err(|e| format!("{path}: {e}"))
        })
        .transpose()?;
    let qp_replay = get("--qp-replay")
        .map(|path| qp_replay::parse(&read_text(&path)?))
        .transpose()?;
    let key_offsets = get("--key-offsets")
        .map(|path| key_oracle::parse(&read_text(&path)?))
        .transpose()?;
    if qp_replay.is_some() && rate_control.is_none() {
        return Err("--qp-replay needs --bitrate".into());
    }
    let block_log2 = parse_block_log2(get("--block").as_deref(), codec)?;
    let frame_rate = parse_fps(&required(get("--fps"), "--fps")?)?;
    Ok(EncodeArgs {
        codec,
        input: required(get("--input"), "--input")?.into(),
        input_format: get("--input-format")
            .map_or(Ok(InputFormat::I420), |v| InputFormat::parse(&v))?,
        output: get("--output").map(PathBuf::from),
        recon: get("--recon").map(PathBuf::from),
        display_recon: get("--display-recon").map(PathBuf::from),
        layer_md5: get("--layer-md5").map(PathBuf::from),
        spatial_stats: get("--spatial-stats").map(PathBuf::from),
        filter_stats: get("--filter-stats").map(PathBuf::from),
        label_dump: get("--label-dump").map(PathBuf::from),
        label_tools: label_dump::tools_from_args(args)?,
        label_extras: label_dump::Extras {
            intra_trials: args.iter().any(|a| a == "--label-intra-trials"),
            static_trials: args.iter().any(|a| a == "--label-static-trials"),
            cells: args.iter().any(|a| a == "--label-cells"),
            plan_terms: args.iter().any(|a| a == "--label-plan-terms"),
            tool_nodes: args.iter().any(|a| a == "--label-tool-nodes"),
        },
        label_tables: get("--label-tables")
            .map(|list| label_dump::parse_tables(&list))
            .transpose()?,
        sse_log: match (get("--sse-log"), get("--sse-reference")) {
            (Some(log), Some(reference)) => Some((log.into(), reference.into())),
            (None, None) => None,
            _ => return Err("--sse-log and --sse-reference go together".into()),
        },
        width: number(required(get("--width"), "--width")?, "--width")? as usize,
        height: number(required(get("--height"), "--height")?, "--height")? as usize,
        frame_rate,
        quantizer: match get("--qp") {
            Some(value) => number(value, "--qp")? as u32,
            None if rate_control.is_some() => {
                if matches!(codec, Codec::Av1 | Codec::Vp9 | Codec::Av2) {
                    180
                } else {
                    32
                }
            }
            None => return Err("missing --qp (or specify --bitrate)".into()),
        },
        frames: number(required(get("--frames"), "--frames")?, "--frames")? as u32,
        block_log2,
        block_requested: get("--block").is_some(),
        intra_period: match get("--intra-period") {
            None => default_intra_period(frame_rate),
            Some(v) => number(v, "--intra-period")? as u32,
        },
        key_qp_offset: parse_key_qp_offset(
            get("--key-qp-offset").as_deref(),
            rate_control.is_some(),
        )?,
        // Not asked for: the engine's flat setting, under the preset's own
        // structure (`layers.count` from the preset or the codec wins).
        temporal_layers: requested_temporal_layers(args)?.unwrap_or(1),
        signal: StreamSignal {
            colour: colour::parse(get)?,
            timing: parse_timing(get("--timing").as_deref(), timestamps.is_some(), codec)?,
        },
        params: encode_params(args, codec, rate_control.is_none())?,
        rate_control,
        rate_changes,
        resizes: parse_resizes(args)?,
        keyframes: parse_keyframes(args)?,
        rate_log: get("--rate-log").map(PathBuf::from),
        qp_replay,
        key_offsets,
        analysis_log: get("--analysis-log").map(PathBuf::from),
        transplant: parse_transplant(get("--partition-record"), get("--partition-replay"))?,
        forced_skips: get("--forced-skips")
            .map(|path| forced_skips::parse(&read_text(&path)?))
            .transpose()?,
        forced_skips_log: get("--forced-skips-log").map(PathBuf::from),
        timestamps,
        timestamps_out: get("--timestamps-out").map(PathBuf::from),
        rtp: rtp::RtpOptions::parse(args, codec)?,
        simulate_loss: get("--simulate-loss")
            .as_deref()
            .map(parse_simulate_loss)
            .transpose()?,
    })
}

/// The partition transplant oracle's options (`nc_encoder::PartitionLog`).
#[derive(Debug, Default)]
struct Transplant {
    /// `--partition-record`: where the inter superblocks' coded partitions go.
    record: Option<PathBuf>,
    /// `--partition-replay`: partitions coded in place of the plan.
    replay: Option<nc_encoder::PartitionLog>,
}

/// `--partition-record FILE` and `--partition-replay FILE` (a log the first wrote).
fn parse_transplant(record: Option<String>, replay: Option<String>) -> Result<Transplant, String> {
    if record.is_some() && replay.is_some() {
        return Err("--partition-record and --partition-replay are exclusive".into());
    }
    let replay = replay
        .map(|path| {
            let mut bytes = Vec::new();
            stdio::open(Path::new(&path))?
                .read_to_end(&mut bytes)
                .map_err(|e| format!("{path}: {e}"))?;
            nc_encoder::PartitionLog::from_bytes(&bytes).map_err(|e| format!("{path}: {e}"))
        })
        .transpose()?;
    Ok(Transplant {
        record: record.map(PathBuf::from),
        replay,
    })
}

/// `--simulate-loss FRAME[:SPATIAL_ID]`.
fn parse_simulate_loss(spec: &str) -> Result<SimulatedLoss, String> {
    let bad = || format!("bad value for --simulate-loss: {spec} (expected FRAME or FRAME:LAYER)");
    if let Some((frame, layer)) = spec.split_once(':') {
        Ok(SimulatedLoss {
            frame: frame.parse::<u64>().map_err(|_| bad())?,
            spatial_id: Some(layer.parse::<u8>().map_err(|_| bad())?),
        })
    } else {
        Ok(SimulatedLoss {
            frame: spec.parse::<u64>().map_err(|_| bad())?,
            spatial_id: None,
        })
    }
}

/// `--scalability` when given, rejecting combination with `--temporal-layers`.
fn parse_scalability(args: &[String]) -> Result<Option<ScalabilityMode>, String> {
    let Some(spec) = params::flag_value(args, "--scalability") else {
        return Ok(None);
    };
    if args.iter().any(|a| a == "--temporal-layers") {
        return Err("--scalability and --temporal-layers cannot be combined".into());
    }
    ScalabilityMode::parse(&spec).map(Some).ok_or_else(|| {
        format!(
            "unsupported --scalability '{spec}' (expected L1T1..L1T3, L2T1..L2T3[_KEY], L3T1..L3T3[_KEY])"
        )
    })
}

/// The temporal layer count the caller asked for, from `--scalability` or
/// `--temporal-layers`; `None` when neither names one, so the preset's own
/// structure applies (`params::overrides_from_args_with_scalability`).
fn requested_temporal_layers(args: &[String]) -> Result<Option<u8>, String> {
    if let Some(mode) = parse_scalability(args)? {
        return Ok(Some(mode.temporal_layers()));
    }
    if !args.iter().any(|a| a == "--temporal-layers") {
        return Ok(None);
    }
    let value = params::flag_value(args, "--temporal-layers")
        .ok_or_else(|| "missing --temporal-layers".to_string())?;
    match value.parse::<u8>() {
        Ok(count) if (1..=MAX_TEMPORAL_LAYERS).contains(&count) => Ok(Some(count)),
        _ => Err(format!(
            "bad value for --temporal-layers: {value} (expected 1..={MAX_TEMPORAL_LAYERS})"
        )),
    }
}

/// The heuristic parameters (`--preset`, `--still-camera`, `--params`,
/// `--scalability`, `--param`) with the options that stand for parameters
/// applied over them (`nc_encoder::SessionSwitches`; `fixed_qp`: no
/// `--bitrate`, so the codec's fixed-QP profile applies).
fn encode_params(args: &[String], codec: Codec, fixed_qp: bool) -> Result<ParamOverrides, String> {
    let number = |v: String, flag: &str| {
        v.parse::<u64>()
            .map_err(|_| format!("bad value for {flag}: {v}"))
    };
    // `--still-camera` lays its parameters over the preset (`still_camera.rs`).
    let named = if args.iter().any(|a| a == "--still-camera") {
        nc_encoder::still_camera_params(codec)
    } else {
        ParamOverrides::default()
    };
    let mut params = params::overrides_from_args_with_scalability(
        args,
        codec,
        &named,
        parse_scalability(args)?,
        requested_temporal_layers(args)?,
    )?;
    // `--intra-refresh N`, `--ltr-interval N`, `--qp` without `--bitrate`
    // and `--psy-rd STRENGTH` stand for parameters, mapped as every front
    // end maps them.
    let flag_number = |flag: &str| {
        params::flag_value(args, flag)
            .map(|v| number(v, flag).map(|n| n as u32))
            .transpose()
    };
    SessionSwitches {
        intra_refresh_period: flag_number("--intra-refresh")?,
        ltr_interval: flag_number("--ltr-interval")?,
        fixed_qp,
        psy_rd: params::flag_value(args, "--psy-rd")
            .map(|v| {
                v.parse::<f32>()
                    .map_err(|_| format!("bad value for --psy-rd: {v}"))
            })
            .transpose()?,
    }
    .apply(&mut params);
    if let Some(FilmGrainFlag { strength }) = parse_film_grain(args)? {
        nc_av1::enable_film_grain(codec, strength, &mut params)
            .map_err(|e| format!("--film-grain: {e}"))?;
    }
    Ok(params)
}

/// Every `--resize FRAME:WxH`, in frame order.
fn parse_resizes(args: &[String]) -> Result<Vec<(u32, usize, usize)>, String> {
    let mut resizes = args
        .windows(2)
        .filter(|pair| pair[0] == "--resize")
        .map(|pair| {
            let spec = pair[1].as_str();
            let bad = || format!("bad --resize {spec} (FRAME:WxH)");
            let (frame, size) = spec.split_once(':').ok_or_else(bad)?;
            let (width, height) = size.split_once('x').ok_or_else(bad)?;
            Ok((
                frame.parse().map_err(|_| bad())?,
                width.parse().map_err(|_| bad())?,
                height.parse().map_err(|_| bad())?,
            ))
        })
        .collect::<Result<Vec<_>, String>>()?;
    resizes.sort_unstable();
    Ok(resizes)
}

/// Every `--keyframe FRAME`, in frame order.
fn parse_keyframes(args: &[String]) -> Result<Vec<u32>, String> {
    let mut frames = args
        .windows(2)
        .filter(|pair| pair[0] == "--keyframe")
        .map(|pair| {
            pair[1]
                .parse()
                .map_err(|_| format!("bad --keyframe {} (FRAME)", pair[1]))
        })
        .collect::<Result<Vec<u32>, String>>()?;
    frames.sort_unstable();
    Ok(frames)
}

/// `--timing`; without it, timestamped input is signalled as variable-rate.
/// `--timing`. VP9 has no timing syntax (the IVF container carries the time
/// base) and our AV2 sequence header writes none, so there `variable` would
/// change nothing and is refused; `constant` still turns frame holds off
/// (`nc_encoder::holds_frames`).
fn parse_timing(
    text: Option<&str>,
    timestamped: bool,
    codec: Codec,
) -> Result<TimingSignal, String> {
    if text == Some("variable") && matches!(codec, Codec::Vp9 | Codec::Av2) {
        return Err(
            "--timing variable: VP9 and AV2 streams carry no timing information here (the IVF \
             container holds the time base)"
                .into(),
        );
    }
    match text {
        None if timestamped => Ok(TimingSignal::Variable),
        None | Some("nominal") => Ok(TimingSignal::Nominal),
        Some("constant") => Ok(TimingSignal::Constant),
        Some("variable") => Ok(TimingSignal::Variable),
        Some(other) => Err(format!(
            "bad --timing {other} (nominal, constant, variable)"
        )),
    }
}

/// `--film-grain [STRENGTH]`, when given.
struct FilmGrainFlag {
    /// `None`: the default strength.
    strength: Option<f32>,
}

/// `--film-grain [STRENGTH]`; `None` without the flag.
fn parse_film_grain(args: &[String]) -> Result<Option<FilmGrainFlag>, String> {
    let Some(index) = args.iter().position(|a| a == "--film-grain") else {
        return Ok(None);
    };
    match args.get(index + 1).filter(|next| !next.starts_with("--")) {
        None => Ok(Some(FilmGrainFlag { strength: None })),
        Some(text) => match text.parse::<f32>() {
            Ok(strength) if strength.is_finite() && strength > 0.0 => Ok(Some(FilmGrainFlag {
                strength: Some(strength),
            })),
            _ => Err(format!(
                "bad --film-grain strength {text} (a positive number; 1 matches the measured source noise)"
            )),
        },
    }
}

/// `30`, `29.97` (NTSC rates map to /1001) or an explicit `num/den`.
/// A key frame every `DEFAULT_INTRA_PERIOD_SECONDS` of video, at least 1 frame.
fn default_intra_period(rate: FrameRate) -> u32 {
    let frames =
        u64::from(rate.num) * u64::from(DEFAULT_INTRA_PERIOD_SECONDS) / u64::from(rate.den.max(1));
    u32::try_from(frames).unwrap_or(u32::MAX).max(1)
}

fn parse_fps(text: &str) -> Result<FrameRate, String> {
    let bad = || format!("bad --fps {text}");
    if let Some((num, den)) = text.split_once('/') {
        let rate = FrameRate {
            num: num.parse().map_err(|_| bad())?,
            den: den.parse().map_err(|_| bad())?,
        };
        return if rate.num == 0 || rate.den == 0 {
            Err(bad())
        } else {
            Ok(rate)
        };
    }
    let fps: f64 = text.parse().map_err(|_| bad())?;
    // A rate that rounds to 0 fps or past u32::MAX, and a NaN one, is refused.
    if !(fps.is_finite() && fps >= 0.5 && fps <= f64::from(u32::MAX)) {
        return Err(bad());
    }
    let ntsc = fps * 1001.0 / 1000.0;
    if (ntsc - ntsc.round()).abs() < 1e-3 && (fps - fps.round()).abs() > 1e-3 {
        return Ok(FrameRate {
            num: (ntsc.round() as u32) * 1000,
            den: 1001,
        });
    }
    Ok(FrameRate {
        num: fps.round() as u32,
        den: 1,
    })
}

/// `--key-qp-offset`: fixed-QP coding only. Rate control sizes key frames
/// itself (`EncoderConfig::key_qp_offset`), so under `--bitrate` the offset
/// would do nothing and is refused instead.
fn parse_key_qp_offset(value: Option<&str>, rate_controlled: bool) -> Result<Option<i32>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    if rate_controlled {
        return Err(
            "--key-qp-offset applies to fixed-QP coding (--qp) only: with --bitrate, \
                    rate control sizes key frames itself"
                .into(),
        );
    }
    value
        .parse()
        .map(Some)
        .map_err(|_| format!("bad --key-qp-offset {value}"))
}

/// The encoder configuration `args` ask for.
fn encoder_config(args: &EncodeArgs) -> EncoderConfig {
    EncoderConfig {
        codec: args.codec,
        width: args.width,
        height: args.height,
        frame_rate: args.frame_rate,
        quantizer: args.quantizer,
        intra_period: args.intra_period,
        block_log2: args.block_log2,
        key_qp_offset: args.key_qp_offset,
        temporal_layers: args.temporal_layers,
        signal: args.signal,
        params: args.params.clone(),
    }
}

fn encode(args: &EncodeArgs) -> Result<(), String> {
    let config = encoder_config(args);
    let path = args.output.as_ref().ok_or("missing --output")?;
    if let Some(container) = mux::Container::for_path(path, args.codec)? {
        let time_base = if args.timestamps.is_some() {
            mux::TimeBase::MICROSECONDS
        } else {
            mux::TimeBase::frames(args.frame_rate)
        };
        let track = mux::Track {
            codec: args.codec,
            width: u32::try_from(args.width).map_err(|_| "width too large")?,
            height: u32::try_from(args.height).map_err(|_| "height too large")?,
            frame_rate: args.frame_rate,
            colour: args.signal.colour,
            time_base,
        };
        let sink = mux::Writer::create(path, container, track)?;
        return match args.codec {
            Codec::H264 => run::<H264Backend, _>(args, config, sink),
            Codec::Hevc => run::<HevcBackend, _>(args, config, sink),
            Codec::Vvc => run::<nc_vvc::VvcBackend, _>(args, config, sink),
            Codec::Av1 => run::<Av1Backend, _>(args, config, sink),
            Codec::Vp9 => run::<Vp9Backend, _>(args, config, sink),
            Codec::Av2 => run::<Av2Backend, _>(args, config, sink),
        };
    }
    let output = stdio::create(path)?;
    match args.codec {
        Codec::Av1 | Codec::Vp9 | Codec::Av2 => {
            let dims =
                |d: usize| u16::try_from(d).map_err(|_| "dimension too large for IVF".to_string());
            // Timestamped input keeps its exact times: a microsecond time
            // base. Otherwise one tick per nominal frame.
            let (base_den, base_num) = if args.timestamps.is_some() {
                (MICROS_PER_SECOND as u32, 1)
            } else {
                (args.frame_rate.num, args.frame_rate.den)
            };
            let ivf = IvfWriter::new(
                output,
                args.codec,
                dims(args.width)?,
                dims(args.height)?,
                base_den,
                base_num,
                args.frames,
            )
            .map_err(|e| e.to_string())?;
            if args.codec == Codec::Vp9 {
                run::<Vp9Backend, _>(args, config, ivf)
            } else if args.codec == Codec::Av2 {
                run::<Av2Backend, _>(args, config, ivf)
            } else {
                run::<Av1Backend, _>(args, config, ivf)
            }
        }
        Codec::Hevc => run::<HevcBackend, _>(args, config, AnnexB(output)),
        Codec::Vvc => run::<nc_vvc::VvcBackend, _>(args, config, AnnexB(output)),
        Codec::H264 => run::<H264Backend, _>(args, config, AnnexB(output)),
    }
}

/// One `--rate-log` row: the frame's type (or `Dropped`), quantizers, size,
/// the controller's buffer and rate statistics, the coded picture size
/// (smaller than the stream while adaptive resolution codes at half size),
/// the controller's plan of the frame (`RatePlanTrace`), and the wall time
/// of reading and encoding it (microseconds; a re-coded frame's includes
/// every coding), its temporal layer (0 for a base-layer frame), and last
/// its first coding's bits over the forecast that priced it, whether that
/// was flagged as a gross misprediction (`rate.mispredict_factor`), and that
/// forecast (`predicted_bits` is the kept coding's: a re-code's goal).
fn write_rate_row(
    log: &mut impl Write,
    index: u32,
    frame: &EncodedFrame,
    stats: &RateControlStats,
    (width, height): (usize, usize),
    encode_us: u128,
) -> std::io::Result<()> {
    let kind = if frame.metadata.dropped {
        "Dropped".to_string()
    } else if frame.metadata.held {
        "Held".to_string()
    } else {
        format!("{:?}", frame.metadata.frame_type)
    };
    writeln!(
        log,
        "{index},{kind},{},{},{},{:.6},{},{},{},{},{:.0},{},{width},{height},{:.0},{:.0},{},{:.3},{:.4},{:.0},{:.0},{:.0},{},{encode_us},{:.1},{:.1},{:.3},{:.4},{},{:.0},{},{:.3},{},{:.0}",
        frame.metadata.quantizer,
        stats.current_quantizer,
        frame.data.len(),
        stats.buffer_fullness,
        stats.actual_bps,
        stats.total_bits,
        stats.buffer_overflows,
        stats.target_bps,
        stats.key_loan_bits,
        stats.recoded_frames,
        stats.plan.budget_bits,
        stats.plan.predicted_bits,
        stats.plan.level_quantizer,
        stats.plan.cadence_offset,
        stats.plan.static_fraction,
        stats.plan.excess_bits,
        stats.plan.debit_bits,
        stats.plan.capacity_bits,
        stats.plan.codings,
        stats.plan.spatial_hint,
        stats.plan.temporal_hint,
        stats.plan.camera_motion,
        stats.plan.compensable,
        stats.plan.first_coding_bits,
        stats.plan.room_bits,
        frame.metadata.temporal_layer,
        stats.plan.misprediction_ratio,
        u8::from(stats.plan.mispredicted),
        stats.plan.forecast_first_bits
    )
}

/// Where coded frames go: a container or a raw elementary stream.
trait FrameSink {
    /// Append a frame presented at `pts` time-base ticks (a key frame when
    /// `key`).
    fn write_frame(&mut self, data: &[u8], pts: u64, key: bool) -> Result<(), String>;
    /// Complete the output; the last frame shows until `end_pts`.
    fn finish(self, end_pts: u64) -> Result<(), String>;
}

impl<W: Write> FrameSink for IvfWriter<W> {
    fn write_frame(&mut self, data: &[u8], pts: u64, _key: bool) -> Result<(), String> {
        IvfWriter::write_frame(self, data, pts).map_err(|e| e.to_string())
    }

    fn finish(self, _end_pts: u64) -> Result<(), String> {
        IvfWriter::finish(self).map(drop).map_err(|e| e.to_string())
    }
}

impl FrameSink for mux::Writer {
    fn write_frame(&mut self, data: &[u8], pts: u64, key: bool) -> Result<(), String> {
        mux::Writer::write_frame(self, data, pts, key)
    }

    fn finish(self, end_pts: u64) -> Result<(), String> {
        mux::Writer::finish(self, end_pts)
    }
}

/// A raw Annex-B stream: access units back to back (H.264, HEVC).
struct AnnexB<W: Write>(W);

impl<W: Write> FrameSink for AnnexB<W> {
    fn write_frame(&mut self, data: &[u8], _pts: u64, _key: bool) -> Result<(), String> {
        self.0.write_all(data).map_err(|e| e.to_string())
    }

    fn finish(mut self, _end_pts: u64) -> Result<(), String> {
        self.0.flush().map_err(|e| e.to_string())
    }
}

/// The mid-stream changes (`--rate-change`, `--resize`, `--keyframe`) still to apply.
struct PendingChanges<'a> {
    rate: std::iter::Peekable<std::slice::Iter<'a, rate_control::RateChange>>,
    resize: std::iter::Peekable<std::slice::Iter<'a, (u32, usize, usize)>>,
    keyframes: std::iter::Peekable<std::slice::Iter<'a, u32>>,
}

impl<'a> PendingChanges<'a> {
    fn new(args: &'a EncodeArgs) -> Self {
        Self {
            rate: args.rate_changes.iter().peekable(),
            resize: args.resizes.iter().peekable(),
            keyframes: args.keyframes.iter().peekable(),
        }
    }

    /// Apply the changes due before input frame `index`.
    fn apply<B: CodecBackend>(
        &mut self,
        index: u32,
        encoder: &mut Encoder<B>,
    ) -> Result<(), String> {
        while let Some(change) = self.rate.next_if(|change| change.frame <= index) {
            encoder
                .set_rate_control(change.config)
                .map_err(|error| error.to_string())?;
        }
        while let Some(&(_, width, height)) = self.resize.next_if(|resize| resize.0 <= index) {
            encoder
                .set_resolution(width, height)
                .map_err(|error| error.to_string())?;
        }
        // A request, as BrowserEncoder::request_keyframe: rate-control history is kept.
        if self.keyframes.next_if(|&&frame| frame <= index).is_some() {
            while self.keyframes.next_if(|&&frame| frame <= index).is_some() {}
            encoder.request_keyframe();
        }
        Ok(())
    }
}

/// The reconstruction outputs: `--recon` (every coded frame),
/// `--display-recon` (the picture shown at every input frame's time),
/// `--layer-md5` (per-layer reconstruction hashes) and `--sse-log`.
struct ReconOutputs {
    coded: Option<stdio::Output>,
    shown: Option<stdio::Output>,
    layer_md5: Option<stdio::Output>,
    sse: Option<sse_log::SseLog>,
    /// Shown pictures coded smaller than the stream, scaled to it.
    display: display::Display,
}

impl ReconOutputs {
    /// Whether `args` ask for any output that reads the encoder's
    /// reconstruction.
    fn requested(args: &EncodeArgs) -> bool {
        args.recon.is_some()
            || args.display_recon.is_some()
            || args.layer_md5.is_some()
            || args.sse_log.is_some()
    }

    fn create(args: &EncodeArgs) -> Result<Self, String> {
        let create = |path: &Option<PathBuf>| path.as_deref().map(stdio::create).transpose();
        let mut layer_md5 = create(&args.layer_md5)?;
        if let Some(out) = layer_md5.as_mut() {
            writeln!(
                out,
                "tu,spatial_id,temporal_layer,frame_type,width,height,bytes,md5,droppable,op_mask,inter_layer_ref"
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(Self {
            coded: create(&args.recon)?,
            shown: create(&args.display_recon)?,
            layer_md5,
            sse: args
                .sse_log
                .as_ref()
                .map(|(log, reference)| sse_log::SseLog::create(reference, log))
                .transpose()?,
            display: display::Display::default(),
        })
    }

    /// Write `picture`, the reconstruction after input frame `index`, which was
    /// `coded` (or not: held or dropped) or `lost` (simulated loss, in no
    /// output). An uncoded frame shows the last coded picture again. A
    /// picture coded smaller than the `stream` size (adaptive resolution)
    /// goes to `--recon` as decoded and to `--display-recon` as a player
    /// shows it, scaled to the stream size (`display.rs`).
    fn write<B: CodecBackend>(
        &mut self,
        index: u32,
        frame: &EncodedFrame,
        encoder: &Encoder<B>,
        coded: bool,
        lost: bool,
    ) -> Result<(), String> {
        let coded = self.coded.as_mut().filter(|_| coded);
        if lost && let Some(sse) = self.sse.as_mut() {
            sse.skip(index, (encoder.config().width, encoder.config().height))?;
        }
        let display = !lost && (self.shown.is_some() || self.sse.is_some());
        if coded.is_none() && !display {
            return Ok(());
        }
        let picture =
            last_layer_reconstruction(frame, encoder).unwrap_or_else(|| encoder.reconstruction());
        if let Some(out) = coded {
            yuv::write_frame(out, picture).map_err(|e| e.to_string())?;
        }
        if !display {
            return Ok(());
        }
        let stream = (encoder.config().width, encoder.config().height);
        let shown = self.display.shown(picture, stream)?;
        if let Some(out) = self.shown.as_mut() {
            yuv::write_frame(out, shown).map_err(|e| e.to_string())?;
        }
        if let Some(sse) = self.sse.as_mut() {
            sse.write(index, shown)?;
        }
        Ok(())
    }

    fn write_layers<B: CodecBackend>(
        &mut self,
        index: u32,
        frame: &EncodedFrame,
        encoder: &Encoder<B>,
    ) -> Result<(), String> {
        let Some(out) = self.layer_md5.as_mut() else {
            return Ok(());
        };
        if frame.layers.is_empty() {
            let pic = encoder.reconstruction();
            writeln!(
                out,
                "{index},0,{},{:?},{},{},{},{},0,1,0",
                frame.metadata.temporal_layer,
                frame.metadata.frame_type,
                pic.width(),
                pic.height(),
                frame.data.len(),
                md5::picture(pic)
            )
            .map_err(|e| e.to_string())?;
        } else {
            for layer in &frame.layers {
                let pic = encoder
                    .layer_reconstruction(layer.spatial_id)
                    .ok_or("missing spatial layer reconstruction")?;
                writeln!(
                    out,
                    "{index},{},{},{:?},{},{},{},{},{},{},{}",
                    layer.spatial_id,
                    layer.temporal_layer,
                    layer.frame_type,
                    pic.width(),
                    pic.height(),
                    layer.byte_len,
                    md5::picture(pic),
                    u8::from(layer.droppable),
                    layer.operating_point_mask,
                    u8::from(layer.inter_layer_ref)
                )
                .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<(), String> {
        for mut out in [self.coded, self.shown, self.layer_md5]
            .into_iter()
            .flatten()
        {
            out.flush().map_err(|e| e.to_string())?;
        }
        self.sse.map_or(Ok(()), sse_log::SseLog::finish)
    }
}

/// The encoder of `args` (rate control and, with `--label-dump`, the label
/// dump on).
fn start_encoder<B: CodecBackend>(
    args: &EncodeArgs,
    config: EncoderConfig,
) -> Result<(Encoder<B>, Option<LabelDump>), String> {
    let mut encoder = Encoder::<B>::new(config).map_err(|e| e.to_string())?;
    encoder.set_reconstruction_read(ReconOutputs::requested(args));
    // The rate log prints rate control's plan of each frame, its spatial hint
    // included (`Encoder::set_rate_trace`).
    encoder.set_rate_trace(args.rate_log.is_some());
    if args.block_requested && !encoder.codes_fixed_block_size() {
        return Err(
            "--block does nothing here: this codec and preset plan every block size \
                    (planner.intra_plan); add --param planner.intra_plan=0 to code key frames \
                    at the fixed size"
                .into(),
        );
    }
    if let Some(rate_control) = args.rate_control {
        encoder
            .set_rate_control(rate_control)
            .map_err(|error| error.to_string())?;
    }
    if args.transplant.record.is_some() {
        encoder.record_partitions();
    }
    if let Some(log) = &args.transplant.replay {
        encoder.replay_partitions(log.clone());
    }
    if let Some(blocks) = &args.forced_skips {
        encoder.set_forced_skips(blocks.clone());
    }
    let labels = LabelDump::start(
        args.label_dump.as_deref(),
        &args.label_tools,
        (args.label_extras, args.label_tables.clone()),
        &mut encoder,
    )?;
    Ok((encoder, labels))
}

/// `--partition-record`: the transplant log of the encode (`nc_encoder::PartitionLog`).
fn write_partition_log<B: CodecBackend>(
    args: &EncodeArgs,
    encoder: &mut Encoder<B>,
) -> Result<(), String> {
    if let (Some(path), Some(log)) = (&args.transplant.record, encoder.take_partition_log()) {
        let mut out = stdio::create(path)?;
        out.write_all(&log.to_bytes())
            .and_then(|()| out.flush())
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

/// `--forced-skips-log`: the forced skips the encode applied (`forced_skips.rs`).
fn write_forced_skips_log<B: CodecBackend>(
    args: &EncodeArgs,
    encoder: &mut Encoder<B>,
) -> Result<(), String> {
    if let Some(path) = &args.forced_skips_log {
        let mut out = stdio::create(path)?;
        forced_skips::write_log(&mut out, &encoder.take_applied_forced_skips())
            .and_then(|()| out.flush())
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

fn last_layer_reconstruction<'a, B: CodecBackend>(
    frame: &EncodedFrame,
    encoder: &'a Encoder<B>,
) -> Option<&'a Picture> {
    frame
        .layers
        .last()
        .and_then(|layer| encoder.layer_reconstruction(layer.spatial_id))
}

/// The frame's rate-control report: a loud warning when rate control
/// mispredicted it (`rate_warning.rs`) and its `--rate-log` row.
fn report_rate<B: CodecBackend>(
    (warnings, rate_log): (&mut rate_warning::RateWarnings, Option<&mut impl Write>),
    (index, frame, coded): (u32, &EncodedFrame, bool),
    encoder: &Encoder<B>,
    encode_us: u128,
) -> Result<(), String> {
    let rate_stats = encoder.rate_control_stats();
    warnings.frame((index, coded), frame, rate_stats.as_ref());
    if let Some(log) = rate_log {
        let stats = rate_stats.ok_or("rate statistics unavailable")?;
        let size = last_layer_reconstruction(frame, encoder).map_or_else(
            || encoder.reconstruction_size(),
            |picture| (picture.width(), picture.height()),
        );
        write_rate_row(log, index, frame, &stats, size, encode_us)
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// Encode every input frame with backend `B` into `sink`.
fn run<B: CodecBackend, S: FrameSink>(
    args: &EncodeArgs,
    config: EncoderConfig,
    mut sink: S,
) -> Result<(), String> {
    let (mut encoder, labels) = start_encoder::<B>(args, config)?;
    let mut rate_log = args.rate_log.as_deref().map(stdio::create).transpose()?;
    if let Some(log) = &mut rate_log {
        writeln!(log,"frame,type,planned_qp,qp,bytes,buffer_fullness,actual_bps,total_bits,buffer_overflows,target_bps,key_loan_bits,recoded_frames,width,height,budget_bits,predicted_bits,level_q,cadence_offset,static_fraction,excess_bits,debit_bits,capacity_bits,codings,encode_us,spatial_hint,temporal_hint,camera_motion,compensable,first_coding_bits,room_bits,temporal_layer,misprediction_ratio,mispredicted,forecast_first_bits").map_err(|error|error.to_string())?;
    }
    let mut analysis_log = args
        .analysis_log
        .as_deref()
        .map(stdio::create)
        .transpose()?;
    let mut input = FrameReader::open(&args.input, args.input_format)?;
    let mut timestamps_out = args
        .timestamps_out
        .as_ref()
        .map(|path| {
            timestamps::Writer::new(stdio::create(path)?)
                .map_err(|e| format!("{}: {e}", path.display()))
        })
        .transpose()?;
    let mut recon_out = ReconOutputs::create(args)?;
    let mut rtp_out = args.rtp.as_ref().map(rtp::RtpOutput::create).transpose()?;
    let mut telemetry = SpatialTelemetry::default();
    input.look_ahead_second(&mut encoder)?;
    let mut pending = PendingChanges::new(args);
    let mut end_pts = 0;
    let mut warnings = rate_warning::RateWarnings::new();
    for index in 0..args.frames {
        pending.apply(index, &mut encoder)?;
        if let Some(replay) = &args.qp_replay {
            encoder.force_next_quantizer(replay.get(index as usize).copied().flatten());
        }
        if let Some(maps) = &args.key_offsets {
            encoder.set_next_key_offsets(maps.get(&index).cloned());
        }
        let timestamp = frame_timestamp(args.timestamps.as_deref(), index)?;
        let started = Instant::now();
        let Some(mut frame) = input.encode_next(&mut encoder, timestamp)? else {
            return Err(format!("input ended after {index} frames"));
        };
        let encode_us = started.elapsed().as_micros();
        let pts = match (&args.timestamps, timestamp) {
            (Some(times), Some(t)) => u64::try_from(t - times[0]).unwrap_or(0),
            _ => u64::from(index),
        };
        let uncoded = frame.metadata.dropped || frame.metadata.held;
        let lost = apply_simulated_loss(args.simulate_loss, &mut frame, &mut encoder, uncoded)?;
        let coded = !uncoded && !lost;
        end_pts = next_pts(args, timestamp, pts);
        if coded {
            sink.write_frame(&frame.data, pts, is_key(&frame))?;
            rtp::write(rtp_out.as_mut(), &frame, &encoder)?;
            telemetry.observe(&frame);
            recon_out.write_layers(index, &frame, &encoder)?;
        }
        if let (true, Some(out)) = (coded, timestamps_out.as_mut()) {
            out.write(frame.metadata.timestamp_us)
                .map_err(|e| e.to_string())?;
        }
        report_rate(
            (&mut warnings, rate_log.as_mut()),
            (index, &frame, coded),
            &encoder,
            encode_us,
        )?;
        // The cell analysis is built only for the log: reading it out costs
        // about 1 % of a veryfast encode.
        if let Some(log) = &mut analysis_log
            && let Some(analysis) = encoder.last_cell_analysis()
        {
            key_oracle::write_record(log, index, &analysis).map_err(|error| error.to_string())?;
        }
        recon_out.write(index, &frame, &encoder, coded, lost)?;
        frame_boundary::frame_done(index);
    }
    if let Some(log) = &mut analysis_log {
        log.flush().map_err(|error| error.to_string())?;
    }
    if let Some(log) = &mut rate_log {
        log.flush().map_err(|error| error.to_string())?;
    }
    if let Some(path) = args.spatial_stats.as_deref() {
        telemetry.write(path, &encoder)?;
    }
    if let Some(path) = args.filter_stats.as_deref() {
        write_filter_stats(path, encoder.filter_outcome_stats())?;
    }
    write_partition_log(args, &mut encoder)?;
    write_forced_skips_log(args, &mut encoder)?;
    labels.map_or(Ok(()), |dump| dump.finish(&mut encoder, args.codec))?;
    recon_out.finish()?;
    rtp_out.map_or(Ok(()), rtp::RtpOutput::finish)?;
    if let Some(out) = timestamps_out {
        out.finish().map_err(|e| e.to_string())?;
    }
    sink.finish(end_pts)?;
    warnings.finish(
        encoder.rate_misprediction_summary().as_ref(),
        encoder.rate_control_stats().as_ref(),
    )
}

/// Whether `frame` is a key frame (containers index them for seeking).
fn is_key(frame: &EncodedFrame) -> bool {
    frame.metadata.frame_type == FrameType::Key
}

/// When the frame presented at `pts` (captured at `timestamp`, when
/// timed) stops showing, if nothing follows it: one nominal frame later.
fn next_pts(args: &EncodeArgs, timestamp: Option<i64>, pts: u64) -> u64 {
    match (&args.timestamps, timestamp) {
        (Some(_), Some(_)) => {
            pts + u64::from(args.frame_rate.den) * MICROS_PER_SECOND as u64
                / u64::from(args.frame_rate.num.max(1))
        }
        _ => pts + 1,
    }
}

/// `--filter-stats`: one JSON object per (tool, frame role) with the units
/// by search outcome (`nc_encoder::FilterOutcomeStats`).
fn write_filter_stats(path: &Path, stats: &nc_encoder::FilterOutcomeStats) -> Result<(), String> {
    let rows: Vec<String> = stats
        .iter()
        .map(|(tool, role, o)| {
            let given: Vec<String> = nc_encoder::Given::ALL
                .iter()
                .zip(&o.given)
                .map(|(given, t)| {
                    format!(
                        "\"{}\":[{},{},{}]",
                        given.name(),
                        t.units,
                        t.off,
                        t.unchanged
                    )
                })
                .collect();
            format!(
                "{{\"tool\":\"{}\",\"role\":\"{}\",\"units\":{},\"searched\":{},\"searched_off\":{},\"searched_unchanged\":{},\"given\":{{{}}}}}",
                tool.name(),
                role.name(),
                o.units,
                o.searched,
                o.searched_off,
                o.searched_unchanged,
                given.join(",")
            )
        })
        .collect();
    let mut out = stdio::create(path)?;
    writeln!(out, "[{}]", rows.join(","))
        .and_then(|()| out.flush())
        .map_err(|error| format!("{}: {error}", path.display()))
}

fn apply_simulated_loss<B: CodecBackend>(
    simulate_loss: Option<SimulatedLoss>,
    frame: &mut EncodedFrame,
    encoder: &mut Encoder<B>,
    uncoded: bool,
) -> Result<bool, String> {
    let Some(sim) = simulate_loss else {
        return Ok(false);
    };
    if uncoded {
        return Ok(false);
    }
    let tu = frame.metadata.index;
    if sim.frame != tu {
        encoder.acknowledge(tu);
        return Ok(false);
    }
    if let Some(lost_sid) = sim.spatial_id
        && lost_sid >= 1
        && !frame.layers.is_empty()
    {
        let mut lost_mask = 1u8 << lost_sid;
        for layer in &frame.layers {
            if layer.spatial_id > lost_sid
                && layer.inter_layer_ref
                && (lost_mask & (1u8 << (layer.spatial_id - 1))) != 0
            {
                lost_mask |= 1u8 << layer.spatial_id;
            }
        }
        for layer in &frame.layers {
            if (lost_mask & (1u8 << layer.spatial_id)) == 0 {
                encoder.acknowledge_layer(tu, layer.spatial_id);
            } else {
                encoder.report_layer_loss(tu, layer.spatial_id);
            }
        }
        if frame
            .layers
            .iter()
            .any(|l| (lost_mask & (1u8 << l.spatial_id)) != 0)
        {
            frame.data = match encoder.config().codec {
                Codec::Av1 => nc_av1::filter_temporal_unit_layers(&frame.data, |_, sid| {
                    (lost_mask & (1u8 << sid)) == 0
                })
                .map_err(|e| e.to_string())?,
                Codec::Vp9 => {
                    let coded_sids: Vec<u8> = frame.layers.iter().map(|l| l.spatial_id).collect();
                    nc_vp9::filter_superframe_layers(&frame.data, |idx| {
                        coded_sids
                            .get(idx)
                            .is_some_and(|&sid| (lost_mask & (1u8 << sid)) == 0)
                    })
                    .map_err(|e| e.to_string())?
                }
                codec => return Err(format!("{codec:?} does not support spatial layer loss")),
            };
            frame
                .layers
                .retain(|l| (lost_mask & (1u8 << l.spatial_id)) == 0);
            let mut offset = 0usize;
            let remaining = frame.layers.len();
            for (idx, layer) in frame.layers.iter_mut().enumerate() {
                layer.byte_offset = offset;
                if idx + 1 == remaining {
                    layer.byte_len = frame.data.len().saturating_sub(offset);
                }
                offset += layer.byte_len;
            }
        }
        return Ok(false);
    }
    encoder.report_loss(tu);
    Ok(true)
}

fn frame_timestamp(times: Option<&[i64]>, index: u32) -> Result<Option<i64>, String> {
    match times {
        Some(list) => list.get(index as usize).copied().map(Some).ok_or_else(|| {
            format!(
                "--timestamps lists {} frames, fewer than --frames",
                list.len()
            )
        }),
        None => Ok(None),
    }
}
