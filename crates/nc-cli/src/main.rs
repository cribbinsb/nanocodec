//! `nanocodec`: the command-line encoder.
//!
//! ```text
//! nanocodec encode --codec av1 --input in.yuv --width W --height H --fps F
//!                  --qp Q --frames N --output out.ivf [--recon recon.yuv]
//!                  [--block 8|16]
//! ```
//!
//! Input is raw I420. `--qp` is the codec's native quantiser (AV1:
//! `base_q_idx`). `--fps` accepts `30`, `29.97` or `30000/1001`.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::PathBuf;
use std::process::ExitCode;

use nc_av1::Av1Backend;
use nc_av1::ivf::IvfWriter;
use nc_common::{Picture, yuv};
use nc_encoder::{Codec, Encoder, EncoderConfig, FrameRate};

/// Default leaf block size during intra bring-up: 16x16.
const DEFAULT_BLOCK_LOG2: u8 = 4;

#[derive(Debug)]
struct EncodeArgs {
    codec: Codec,
    input: PathBuf,
    output: PathBuf,
    recon: Option<PathBuf>,
    width: usize,
    height: usize,
    frame_rate: FrameRate,
    quantizer: u32,
    frames: u32,
    block_log2: u8,
}

const USAGE: &str = "usage: nanocodec encode --codec av1 --input in.yuv --width W --height H \
                     --fps F --qp Q --frames N --output out.ivf [--recon recon.yuv] [--block 8|16]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) != Some("encode") {
        eprintln!("{USAGE}");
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

fn parse_encode(args: &[String]) -> Result<EncodeArgs, String> {
    let get = |flag: &str| -> Option<String> {
        let i = args.iter().position(|a| a == flag)?;
        args.get(i + 1).cloned()
    };
    let required = |v: Option<String>, flag: &str| v.ok_or_else(|| format!("missing {flag}"));
    let number = |v: String, flag: &str| {
        v.parse::<u64>()
            .map_err(|_| format!("bad value for {flag}: {v}"))
    };

    let codec = match required(get("--codec"), "--codec")?.as_str() {
        "av1" => Codec::Av1,
        other => return Err(format!("unsupported codec '{other}' (implemented: av1)")),
    };
    let block_log2 = match get("--block").as_deref() {
        None => DEFAULT_BLOCK_LOG2,
        Some("8") => 3,
        Some("16") => 4,
        Some(other) => return Err(format!("unsupported --block {other}")),
    };
    Ok(EncodeArgs {
        codec,
        input: required(get("--input"), "--input")?.into(),
        output: required(get("--output"), "--output")?.into(),
        recon: get("--recon").map(PathBuf::from),
        width: number(required(get("--width"), "--width")?, "--width")? as usize,
        height: number(required(get("--height"), "--height")?, "--height")? as usize,
        frame_rate: parse_fps(&required(get("--fps"), "--fps")?)?,
        quantizer: number(required(get("--qp"), "--qp")?, "--qp")? as u32,
        frames: number(required(get("--frames"), "--frames")?, "--frames")? as u32,
        block_log2,
    })
}

/// `30`, `29.97` (NTSC rates map to /1001) or an explicit `num/den`.
fn parse_fps(text: &str) -> Result<FrameRate, String> {
    let bad = || format!("bad --fps {text}");
    if let Some((num, den)) = text.split_once('/') {
        return Ok(FrameRate {
            num: num.parse().map_err(|_| bad())?,
            den: den.parse().map_err(|_| bad())?,
        });
    }
    let fps: f64 = text.parse().map_err(|_| bad())?;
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

fn encode(args: &EncodeArgs) -> Result<(), String> {
    let config = EncoderConfig {
        codec: args.codec,
        width: args.width,
        height: args.height,
        frame_rate: args.frame_rate,
        quantizer: args.quantizer,
        intra_period: 1,
        block_log2: args.block_log2,
    };
    let mut encoder = Encoder::<Av1Backend>::new(config).map_err(|e| e.to_string())?;
    let mut input = BufReader::new(
        File::open(&args.input).map_err(|e| format!("{}: {e}", args.input.display()))?,
    );
    let output = BufWriter::new(
        File::create(&args.output).map_err(|e| format!("{}: {e}", args.output.display()))?,
    );
    let dims = |d: usize| u16::try_from(d).map_err(|_| "dimension too large for IVF".to_string());
    let mut ivf = IvfWriter::new(
        output,
        dims(args.width)?,
        dims(args.height)?,
        args.frame_rate.num,
        args.frame_rate.den,
        args.frames,
    )
    .map_err(|e| e.to_string())?;
    let mut recon_out = match &args.recon {
        Some(path) => Some(BufWriter::new(
            File::create(path).map_err(|e| format!("{}: {e}", path.display()))?,
        )),
        None => None,
    };

    let mut source = Picture::new(args.width, args.height, 0).map_err(|e| e.to_string())?;
    for index in 0..args.frames {
        if !yuv::read_frame(&mut input, &mut source).map_err(|e| e.to_string())? {
            return Err(format!("input ended after {index} frames"));
        }
        let frame = encoder.encode(&source);
        // Timestamps count time-base ticks (den/num seconds): one per frame.
        ivf.write_frame(&frame.data, u64::from(index))
            .map_err(|e| e.to_string())?;
        if let Some(out) = recon_out.as_mut() {
            yuv::write_frame(out, encoder.reconstruction()).map_err(|e| e.to_string())?;
        }
    }
    ivf.finish().map_err(|e| e.to_string())?;
    Ok(())
}
