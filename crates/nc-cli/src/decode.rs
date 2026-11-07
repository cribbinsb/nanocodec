//! Native streaming decode of our IVF and single-slice Annex-B output.
//!
//! Container framing is bounded independently of the codec parsers. Annex-B
//! parameter sets are attached to the following VCL NAL: the emitted subset
//! has exactly one slice per picture and needs no frame-number heuristics.
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::PathBuf;

use nc_common::{Picture, decode::DecodeError, yuv};
use nc_encoder::Codec;

/// Bounds memory per compressed frame, not the length of the input movie.
const MAX_PACKET_BYTES: usize = 64 * 1024 * 1024;
const MAX_PARAMETER_NALS: usize = 16;
const IVF_HEADER_BYTES: usize = 32;
const IVF_FRAME_HEADER_BYTES: usize = 12;
const ANNEX_B_PREFIX: [u8; 4] = [0, 0, 0, 1];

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
    H264(Box<nc_h264::Decoder>),
    Hevc(Box<nc_hevc::Decoder>),
}
impl Decoder {
    fn new(codec: Codec) -> Self {
        match codec {
            Codec::Av1 => Self::Av1(Box::default()),
            Codec::H264 => Self::H264(Box::default()),
            Codec::Hevc => Self::Hevc(Box::default()),
        }
    }
    fn decode(&mut self, packet: &[u8]) -> Result<Picture, String> {
        let result = match self {
            Self::Av1(decoder) => decoder.decode(packet),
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
        Codec::Av1 => decode_ivf(input, output, &mut decoder)?,
        Codec::H264 | Codec::Hevc => decode_annex_b(codec, input, output, &mut decoder)?,
    };
    if count == 0 {
        return Err("input contains no decoded pictures".into());
    }
    Ok(count)
}

fn decode_ivf<R: BufRead, W: Write>(
    input: &mut R,
    output: &mut W,
    decoder: &mut Decoder,
) -> Result<u64, String> {
    let mut header = [0; IVF_HEADER_BYTES];
    input
        .read_exact(&mut header)
        .map_err(|error| format!("truncated IVF header: {error}"))?;
    if &header[..4] != b"DKIF"
        || header[4..6] != [0, 0]
        || u16::from_le_bytes([header[6], header[7]]) as usize != IVF_HEADER_BYTES
        || &header[8..12] != b"AV01"
    {
        return Err("unsupported IVF header (expected version 0 AV01)".into());
    }
    let width = usize::from(u16::from_le_bytes([header[12], header[13]]));
    let height = usize::from(u16::from_le_bytes([header[14], header[15]]));
    if width == 0 || height == 0 || header[16..20] == [0; 4] || header[20..24] == [0; 4] {
        return Err("invalid IVF dimensions or time base".into());
    }
    let mut count = 0;
    while !input
        .fill_buf()
        .map_err(|error| error.to_string())?
        .is_empty()
    {
        let mut frame_header = [0; IVF_FRAME_HEADER_BYTES];
        input
            .read_exact(&mut frame_header)
            .map_err(|error| format!("truncated IVF frame header: {error}"))?;
        let size = u32::from_le_bytes(
            frame_header[..4]
                .try_into()
                .map_err(|_| "invalid IVF frame header")?,
        ) as usize;
        if size == 0 || size > MAX_PACKET_BYTES {
            return Err("IVF frame exceeds 64 MiB limit or is empty".into());
        }
        let mut packet = vec![0; size];
        input
            .read_exact(&mut packet)
            .map_err(|error| format!("truncated IVF frame payload: {error}"))?;
        // Timestamps and the nonzero time base are deliberately independent
        // of decoding; neither a fixed frame rate nor timestamp step is assumed.
        let picture = decoder.decode(&packet)?;
        if picture.width() != width || picture.height() != height {
            return Err("IVF frame dimensions disagree with container".into());
        }
        yuv::write_frame(output, &picture).map_err(|error| error.to_string())?;
        count += 1;
    }
    Ok(count)
}

fn decode_annex_b<R: BufRead, W: Write>(
    codec: Codec,
    input: &mut R,
    output: &mut W,
    decoder: &mut Decoder,
) -> Result<u64, String> {
    let mut reader = AnnexBReader::new(input, MAX_PACKET_BYTES);
    let mut packet = Vec::new();
    let mut parameter_count = 0;
    let mut count = 0;
    while let Some(nal) = reader.next_nal()? {
        let vcl = match codec {
            Codec::H264 => match nal[0] & 31 {
                1 | 5 => true,
                7 | 8 => false,
                _ => return Err("unsupported H264 NAL type outside emitted subset".into()),
            },
            Codec::Hevc => {
                if nal.len() < 2 {
                    return Err("truncated HEVC NAL header".into());
                }
                match (nal[0] >> 1) & 63 {
                    1 | 19 => true,
                    32..=34 => false,
                    _ => return Err("unsupported HEVC NAL type outside emitted subset".into()),
                }
            }
            Codec::Av1 => return Err("AV1 input must be IVF".into()),
        };
        if packet.len() > MAX_PACKET_BYTES - ANNEX_B_PREFIX.len()
            || nal.len() > MAX_PACKET_BYTES - ANNEX_B_PREFIX.len() - packet.len()
        {
            return Err("Annex-B access unit exceeds 64 MiB limit".into());
        }
        packet.extend_from_slice(&ANNEX_B_PREFIX);
        packet.extend_from_slice(&nal);
        if vcl {
            let picture = decoder.decode(&packet)?;
            yuv::write_frame(output, &picture).map_err(|error| error.to_string())?;
            count += 1;
            packet.clear();
            parameter_count = 0;
        } else {
            parameter_count += 1;
            if parameter_count > MAX_PARAMETER_NALS {
                return Err("too many parameter NALs before picture".into());
            }
        }
    }
    if !packet.is_empty() {
        return Err("Annex-B stream ended without a picture after parameter sets".into());
    }
    Ok(count)
}

/// Keeps only one bounded NAL. Pending zeros allow start codes to straddle
/// arbitrary reader chunks and exclude Annex-B `trailing_zero_8bits`.
struct AnnexBReader<R> {
    input: R,
    started: bool,
    ended: bool,
    limit: usize,
}
impl<R: BufRead> AnnexBReader<R> {
    fn new(input: R, limit: usize) -> Self {
        Self {
            input,
            started: false,
            ended: false,
            limit,
        }
    }
    fn byte(&mut self) -> Result<Option<u8>, String> {
        let byte = self
            .input
            .fill_buf()
            .map_err(|error| error.to_string())?
            .first()
            .copied();
        if byte.is_some() {
            self.input.consume(1);
        }
        Ok(byte)
    }
    fn start(&mut self) -> Result<bool, String> {
        let mut zeros = 0;
        while let Some(byte) = self.byte()? {
            if byte == 0 {
                zeros += 1;
                if zeros > self.limit {
                    return Err("Annex-B prefix exceeds allocation limit".into());
                }
            } else if byte == 1 && zeros >= 2 {
                self.started = true;
                return Ok(true);
            } else {
                return Err("missing Annex-B start code or leading garbage".into());
            }
        }
        if zeros != 0 {
            return Err("truncated Annex-B start code".into());
        }
        Ok(false)
    }
    fn next_nal(&mut self) -> Result<Option<Vec<u8>>, String> {
        if self.ended || (!self.started && !self.start()?) {
            return Ok(None);
        }
        let mut nal = Vec::new();
        let mut zeros = 0;
        while let Some(byte) = self.byte()? {
            if byte == 1 && zeros >= 2 {
                if nal.is_empty() {
                    return Err("empty Annex-B NAL".into());
                }
                return Ok(Some(nal));
            }
            if byte == 0 {
                zeros += 1;
                if zeros > self.limit {
                    return Err("Annex-B zero run exceeds allocation limit".into());
                }
            } else {
                if nal.len() + zeros >= self.limit {
                    return Err("Annex-B NAL exceeds allocation limit".into());
                }
                nal.resize(nal.len() + zeros, 0);
                zeros = 0;
                nal.push(byte);
            }
        }
        self.ended = true;
        if nal.is_empty() {
            return Err("empty Annex-B NAL".into());
        }
        Ok(Some(nal))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
    #[test]
    fn annex_b_start_codes_cross_every_reader_boundary() {
        let data = [
            0, 0, 0, 1, 0x67, 2, 0, 0, 3, 1, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 4, 0, 0,
        ];
        for capacity in 1..9 {
            let input = BufReader::with_capacity(capacity, Cursor::new(data));
            let mut reader = AnnexBReader::new(input, 64);
            assert_eq!(reader.next_nal().unwrap().unwrap(), [0x67, 2, 0, 0, 3, 1]);
            assert_eq!(reader.next_nal().unwrap().unwrap(), [0x68, 3]);
            assert_eq!(reader.next_nal().unwrap().unwrap(), [0x65, 4]);
            assert!(reader.next_nal().unwrap().is_none());
        }
    }
    #[test]
    fn annex_b_rejects_garbage_empty_units_and_oversized_nals() {
        for input in [
            vec![1, 2, 3],
            vec![0, 0],
            vec![0, 0, 1],
            vec![0, 0, 1, 0, 0, 1],
            vec![0, 0, 1, 0x65, 2, 3, 4, 5, 6, 7],
        ] {
            assert!(AnnexBReader::new(Cursor::new(input), 5).next_nal().is_err());
        }
        let mut reader = AnnexBReader::new(
            Cursor::new([0, 0, 1, 0x65, 2, 3, 4, 5, 0, 0, 1, 0x61, 8]),
            5,
        );
        assert_eq!(reader.next_nal().unwrap().unwrap(), [0x65, 2, 3, 4, 5]);
        assert_eq!(reader.next_nal().unwrap().unwrap(), [0x61, 8]);
    }
    fn ivf_header() -> Vec<u8> {
        nc_av1::ivf::IvfWriter::new(Vec::new(), 64, 48, 30000, 1001, 0)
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
}
