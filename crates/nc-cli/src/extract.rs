//! Temporal sub-stream extraction for trick play and seeking: keep the
//! access units of temporal layers up to `--max-layer` of a hierarchical-P
//! stream and drop the rest, without re-encoding (`DESIGN_NOTES.md` §6.1).
//!
//! The kept stream is itself conforming: H.264 drops by `nal_ref_idc`
//! (`nc_h264::access_unit_layer`), HEVC by `TemporalId` (sub-bitstream
//! extraction, HEVC §10), AV1 by the frame OBU's `temporal_id` (operating
//! point selection, AV1 §7.18; the sequence header keeps listing every
//! operating point, which stays valid since the dropped frames refresh no
//! reference slot the kept ones use).

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;

use nc_encoder::{Codec, MAX_TEMPORAL_LAYERS};

use crate::framing::{IVF_FRAME_COUNT_OFFSET, read_annex_b, read_ivf};

#[derive(Debug)]
struct ExtractArgs {
    codec: Codec,
    temporal_layers: u8,
    max_layer: u8,
    input: PathBuf,
    output: PathBuf,
}

fn parse(args: &[String]) -> Result<ExtractArgs, String> {
    let get = |flag: &str| -> Result<String, String> {
        let i = args
            .iter()
            .position(|a| a == flag)
            .ok_or_else(|| format!("missing {flag}"))?;
        args.get(i + 1)
            .cloned()
            .ok_or_else(|| format!("{flag} needs a value"))
    };
    let layer = |flag: &str| -> Result<u8, String> {
        let value = get(flag)?;
        value
            .parse()
            .map_err(|_| format!("bad value for {flag}: {value}"))
    };
    let codec = match get("--codec")?.as_str() {
        "av1" => Codec::Av1,
        "h264" => Codec::H264,
        "hevc" => Codec::Hevc,
        other => return Err(format!("unsupported extract codec '{other}'")),
    };
    let temporal_layers = layer("--temporal-layers")?;
    let max_layer = layer("--max-layer")?;
    if !(1..=MAX_TEMPORAL_LAYERS).contains(&temporal_layers) || max_layer >= temporal_layers {
        return Err("need 1 <= --temporal-layers <= 3 and --max-layer below it".into());
    }
    Ok(ExtractArgs {
        codec,
        temporal_layers,
        max_layer,
        input: get("--input")?.into(),
        output: get("--output")?.into(),
    })
}

/// Run `nanocodec extract`.
pub(super) fn run(args: &[String]) -> Result<(), String> {
    let args = parse(args)?;
    let input = fs::read(&args.input).map_err(|e| format!("{}: {e}", args.input.display()))?;
    let output = extract(&args, &input)?;
    fs::write(&args.output, output).map_err(|e| format!("{}: {e}", args.output.display()))
}

/// The temporal layer of one access unit (or IVF frame).
fn layer_of(codec: Codec, unit: &[u8], temporal_layers: u8) -> Result<u8, String> {
    match codec {
        Codec::H264 => nc_h264::access_unit_layer(unit, temporal_layers),
        Codec::Hevc => nc_hevc::access_unit_layer(unit),
        Codec::Av1 => nc_av1::temporal_unit_layer(unit),
        Codec::Vp9 | Codec::Av2 => {
            return Err("VP9/AV2 temporal layer extraction is not supported".into());
        }
    }
    .map_err(|e| e.to_string())
}

fn extract(args: &ExtractArgs, input: &[u8]) -> Result<Vec<u8>, String> {
    let mut output = Vec::new();
    let keep = |unit: &[u8]| -> Result<bool, String> {
        Ok(layer_of(args.codec, unit, args.temporal_layers)? <= args.max_layer)
    };
    match args.codec {
        Codec::Vp9 | Codec::Av2 => {
            return Err("VP9/AV2 temporal layer extraction is not supported".into());
        }
        Codec::Av1 => {
            let mut kept = 0u32;
            read_ivf(&mut Cursor::new(input), |header, frame| {
                if &header.bytes[8..12] != b"AV01" {
                    return Err("AV1 extraction requires AV01 IVF".into());
                }
                if output.is_empty() {
                    output.extend_from_slice(&header.bytes);
                }
                if keep(frame.packet)? {
                    output.extend_from_slice(frame.header);
                    output.extend_from_slice(frame.packet);
                    kept += 1;
                }
                Ok(())
            })?;
            let count = IVF_FRAME_COUNT_OFFSET..IVF_FRAME_COUNT_OFFSET + 4;
            output[count].copy_from_slice(&kept.to_le_bytes());
        }
        Codec::H264 | Codec::Hevc => {
            read_annex_b(args.codec, &mut Cursor::new(input), |unit| {
                if keep(unit)? {
                    output.extend_from_slice(unit);
                }
                Ok(())
            })?;
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| (*s).into()).collect()
    }

    #[test]
    fn layer_limits_are_validated() {
        let base = ["--codec", "h264", "--input", "a", "--output", "b"];
        let with = |layers: &str, max: &str| {
            let mut v = strings(&base);
            v.extend(strings(&["--temporal-layers", layers, "--max-layer", max]));
            parse(&v)
        };
        assert!(with("3", "1").is_ok());
        assert!(with("3", "3").is_err());
        assert!(with("4", "0").is_err());
    }
}
