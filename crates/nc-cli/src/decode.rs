//! Native streaming decode of our IVF and Annex-B output, and of any HEVC
//! Main-profile Annex-B stream (pictures written in output order).
//!
//! Container framing (`framing.rs`) is bounded independently of the codec
//! parsers.
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::PathBuf;

use nc_common::{Picture, decode::DecodeError, yuv};
use nc_encoder::Codec;

use crate::framing::{ivf_fourcc, read_annex_b, read_ivf, read_nal_units};

#[derive(Debug)]
struct DecodeArgs {
    codec: Codec,
    input: PathBuf,
    output: PathBuf,
}

fn parse(args: &[String]) -> Result<DecodeArgs, String> {
    let mut codec = None;
    let mut input = None;
    let mut output = None;
    let (pairs, remainder) = args.as_chunks::<2>();
    for pair in pairs {
        let value = pair[1].clone();
        match pair[0].as_str() {
            "--codec" if codec.is_none() => {
                codec = Some(match value.as_str() {
                    "av1" => Codec::Av1,
                    "vp9" => Codec::Vp9,
                    "av2" => Codec::Av2,
                    "h264" => Codec::H264,
                    "hevc" => Codec::Hevc,
                    _ => return Err(format!("unsupported decode codec '{value}'")),
                });
            }
            "--input" if input.is_none() => input = Some(PathBuf::from(value)),
            "--output" if output.is_none() => output = Some(PathBuf::from(value)),
            flag => return Err(format!("unknown or repeated decode option '{flag}'")),
        }
    }
    if !remainder.is_empty() {
        return Err("decode options require a value".into());
    }
    Ok(DecodeArgs {
        codec: codec.ok_or("missing --codec")?,
        input: input.ok_or("missing --input")?,
        output: output.ok_or("missing --output")?,
    })
}

pub(super) fn run(args: &[String]) -> Result<(), String> {
    let args = parse(args)?;
    let input =
        File::open(&args.input).map_err(|error| format!("{}: {error}", args.input.display()))?;
    if let (Ok(input), Ok(output)) = (args.input.canonicalize(), args.output.canonicalize())
        && input == output
    {
        return Err("decode input and output must be different files".into());
    }
    let output = File::create(&args.output)
        .map_err(|error| format!("{}: {error}", args.output.display()))?;
    let mut input = BufReader::new(input);
    let mut output = BufWriter::new(output);
    decode_stream(args.codec, &mut input, &mut output)?;
    output.flush().map_err(|error| error.to_string())
}

enum Decoder {
    Av1(Box<nc_av1::Decoder>),
    Vp9(Box<nc_vp9::stream::Decoder>),
    Av2(Box<nc_av2::Decoder>),
    H264(Box<nc_h264::Decoder>),
    Hevc(Box<nc_hevc::Decoder>),
}
impl Decoder {
    fn new(codec: Codec) -> Self {
        match codec {
            Codec::Av1 => Self::Av1(Box::default()),
            Codec::Vp9 => Self::Vp9(Box::default()),
            Codec::Av2 => Self::Av2(Box::default()),
            Codec::H264 => Self::H264(Box::default()),
            Codec::Hevc => Self::Hevc(Box::default()),
        }
    }
    fn decode(&mut self, packet: &[u8]) -> Result<Picture, String> {
        let result = match self {
            Self::Av1(decoder) => decoder.decode(packet),
            Self::Vp9(decoder) => decoder.decode(packet),
            Self::Av2(decoder) => decoder.decode(packet),
            Self::H264(decoder) => decoder.decode(packet),
            Self::Hevc(decoder) => decoder.decode(packet),
        };
        result.map_err(|error: DecodeError| error.to_string())
    }
}

fn decode_stream<R: BufRead, W: Write>(
    codec: Codec,
    input: &mut R,
    output: &mut W,
) -> Result<u64, String> {
    let mut decoder = Decoder::new(codec);
    let count = match codec {
        Codec::Av1 | Codec::Vp9 | Codec::Av2 => read_ivf(input, |header, frame| {
            if ivf_fourcc(codec).is_none_or(|fourcc| header.fourcc() != fourcc) {
                return Err("IVF codec identifier disagrees with --codec".into());
            }
            // The IVF header carries the first picture size only: a stream
            // may change size at a key frame (`--resize`), each picture is
            // written at its own size.
            let picture = decoder.decode(frame.packet)?;
            yuv::write_frame(output, &picture).map_err(|error| error.to_string())
        })?,
        Codec::Hevc => {
            let Decoder::Hevc(hevc) = &mut decoder else {
                unreachable!("HEVC decoder for HEVC input");
            };
            let mut pictures = 0u64;
            let mut write = |hevc: &mut nc_hevc::Decoder| -> Result<(), String> {
                while let Some(picture) = hevc.next_output() {
                    yuv::write_frame(output, &picture).map_err(|error| error.to_string())?;
                    pictures += 1;
                }
                Ok(())
            };
            read_nal_units(input, |nal| {
                hevc.push_nal(nal).map_err(|error| error.to_string())?;
                write(hevc)
            })?;
            hevc.flush().map_err(|error| error.to_string())?;
            write(hevc)?;
            pictures
        }
        Codec::H264 => read_annex_b(codec, input, |packet| {
            let picture = decoder.decode(packet)?;
            yuv::write_frame(output, &picture).map_err(|error| error.to_string())
        })?,
    };
    if count == 0 {
        return Err("input contains no decoded pictures".into());
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::framing::MAX_PACKET_BYTES;
    use std::io::Cursor;
    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| (*s).into()).collect()
    }
    #[test]
    fn decode_flags_are_explicit_and_validated() {
        let args = strings(&["--codec", "av1", "--input", "in.ivf", "--output", "out.yuv"]);
        assert_eq!(parse(&args).unwrap().codec, Codec::Av1);
        for bad in [
            vec![],
            strings(&["--codec", "vp9"]),
            strings(&["--input"]),
            strings(&["--input", "a", "--input", "b"]),
            strings(&["--unknown", "a"]),
        ] {
            assert!(parse(&bad).is_err());
        }
    }
    fn ivf_header() -> Vec<u8> {
        crate::framing::IvfWriter::new(Vec::new(), Codec::Av1, 64, 48, 30000, 1001, 0)
            .unwrap()
            .finish()
            .unwrap()
    }
    #[test]
    fn invalid_and_truncated_containers_return_errors_before_allocation() {
        let header = ivf_header();
        for n in 0..=header.len() {
            assert!(
                decode_stream(Codec::Av1, &mut Cursor::new(&header[..n]), &mut Vec::new()).is_err()
            );
        }
        let mut oversized = header.clone();
        oversized.extend_from_slice(&((MAX_PACKET_BYTES + 1) as u32).to_le_bytes());
        oversized.extend_from_slice(&[0; 8]);
        assert!(
            decode_stream(Codec::Av1, &mut Cursor::new(oversized), &mut Vec::new())
                .unwrap_err()
                .contains("64 MiB")
        );
        let mut partial = header.clone();
        partial.push(1);
        assert!(
            decode_stream(Codec::Av1, &mut Cursor::new(partial), &mut Vec::new())
                .unwrap_err()
                .contains("frame header")
        );
        let mut payload = header;
        payload.extend_from_slice(&100u32.to_le_bytes());
        payload.extend_from_slice(&[0; 8]);
        payload.push(0);
        assert!(
            decode_stream(Codec::Av1, &mut Cursor::new(payload), &mut Vec::new())
                .unwrap_err()
                .contains("payload")
        );
        for codec in [Codec::H264, Codec::Hevc] {
            for input in [
                vec![],
                vec![0, 0, 1],
                vec![0, 0, 1, 0x02],
                vec![0, 0, 1, 0x67, 0x80],
            ] {
                assert!(decode_stream(codec, &mut Cursor::new(input), &mut Vec::new()).is_err());
            }
        }
    }
    #[test]
    fn native_vp9_ivf_dispatch_roundtrip_and_fourcc_mismatch() {
        let config = nc_encoder::EncoderConfig {
            codec: Codec::Vp9,
            width: 16,
            height: 16,
            frame_rate: nc_encoder::FrameRate { num: 30, den: 1 },
            quantizer: 0,
            intra_period: 30,
            temporal_layers: 1,
            block_log2: 4,
            key_qp_offset: None,
            signal: nc_encoder::StreamSignal::default(),
            params: nc_encoder::ParamOverrides::default(),
        };
        let mut encoder = nc_encoder::Encoder::<nc_vp9::Vp9Backend>::new(config).unwrap();
        let picture = Picture::new(16, 16, 0).unwrap();
        let mut ivf =
            crate::framing::IvfWriter::new(Vec::new(), Codec::Vp9, 16, 16, 30, 1, 3).unwrap();
        let mut expected = Vec::new();
        for index in 0..3 {
            let frame = encoder.encode(&picture);
            ivf.write_frame(&frame.data, index).unwrap();
            yuv::write_frame(&mut expected, encoder.reconstruction()).unwrap();
        }
        let stream = ivf.finish().unwrap();
        let mut output = Vec::new();
        assert_eq!(
            decode_stream(Codec::Vp9, &mut Cursor::new(&stream), &mut output).unwrap(),
            3
        );
        assert_eq!(output, expected);
        assert!(
            decode_stream(Codec::Av1, &mut Cursor::new(&stream), &mut Vec::new())
                .unwrap_err()
                .contains("identifier")
        );
    }
}
