//! Native streaming decode of IVF (AV1, VP9, AV2) and Annex-B output (any
//! HEVC Main / Main 10 or H.264 Constrained High stream, pictures in output
//! order), to raw I420 (`--output`; pictures of more than 8 bits as 16-bit
//! little-endian samples, `yuv420p10le`) and/or one MD5 line per shown frame
//! (`--frame-md5`, the form of the libvpx test vectors' `.md5`), or neither
//! (`--discard 1`: decode every frame and write nothing, to time the decoder
//! alone as reference decoders do with `vpxdec --noblit` or `dav1d --muxer
//! null`).
//! `--bench N` times that decode in process instead: the stream is read into
//! memory once and decoded N times, each pass timed alone and written as one
//! JSON line, so no pass pays process start-up or file input (the same span
//! `tools/anchors/libavcodec_bench.c` times for the `FFmpeg` decoders).
//!
//! Container framing (`framing.rs`) is bounded independently of the codec
//! parsers.
use std::io::{BufRead, IoSlice, Read, Write};
use std::path::PathBuf;
use std::time::Instant;

use nc_common::{Picture, PlaneIndex, Sample, ShownFrame, decode::DecodeError};
use nc_decoder::{DecodeLimits, Decoder};
use nc_encoder::Codec;

use crate::framing::{ivf_fourcc, read_ivf, read_nal_units};
use crate::md5::{self, Md5};
use crate::stdio;

#[derive(Debug)]
struct DecodeArgs {
    codec: Codec,
    input: PathBuf,
    output: Option<PathBuf>,
    frame_md5: Option<PathBuf>,
    stream: StreamOptions,
    bench: Option<u32>,
}

/// How the decoder runs over a stream: what it shows, and the size guard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StreamOptions {
    film_grain: FilmGrain,
    operating_point: Option<u8>,
    all_layers: bool,
    /// AV1: decode frames beyond the level 6.3 size bound that guards
    /// untrusted input (`--unbounded 1`, for conformance streams).
    unbounded: bool,
    /// AV1: write a monochrome picture's mid-grey chroma planes (the
    /// default, as `aomdec --i420` and libaom's MD5s), or luma only
    /// (`--monochrome-chroma 0`, as `aomdec --rawvideo` and dav1d).
    monochrome_chroma: bool,
}

impl Default for StreamOptions {
    fn default() -> Self {
        Self {
            film_grain: FilmGrain::Apply,
            operating_point: None,
            all_layers: false,
            unbounded: false,
            monochrome_chroma: true,
        }
    }
}

/// Parse an AV1 `--operating-point` argument in `0..=MAX_OPERATING_POINT`.
pub(crate) fn parse_operating_point(value: &str, prefix: &str) -> Result<u8, String> {
    let max = nc_av1::MAX_OPERATING_POINT;
    let op = value
        .parse::<u8>()
        .map_err(|_| format!("{prefix}--operating-point takes 0..={max}, not '{value}'"))?;
    if op > max {
        return Err(format!(
            "{prefix}--operating-point takes 0..={max}, not '{value}'"
        ));
    }
    Ok(op)
}

/// Whether AV1 frames are shown with the film grain they signal
/// (`--film-grain 1`, the default) or grain-free (`--film-grain 0`, as
/// `aomdec --skip-film-grain` and `dav1d --filmgrain 0`): the harness
/// scores and gates grain streams grain-free.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FilmGrain {
    Apply,
    Skip,
}

/// A `0|1` option's value.
fn switch(flag: &str, value: &str) -> Result<bool, String> {
    match value {
        "1" => Ok(true),
        "0" => Ok(false),
        _ => Err(format!("{flag} takes 0 or 1, not '{value}'")),
    }
}

/// The stream options as given (`None`: not given), checked against the
/// codec by [`StreamFlags::options`].
#[derive(Default)]
struct StreamFlags {
    film_grain: Option<bool>,
    operating_point: Option<u8>,
    all_layers: Option<bool>,
    unbounded: Option<bool>,
    monochrome_chroma: Option<bool>,
}

impl StreamFlags {
    /// Take `flag` if it is a stream option not given yet: `Ok(false)` if it
    /// is none.
    fn take(&mut self, flag: &str, value: &str) -> Result<bool, String> {
        let slot = match flag {
            "--film-grain" => &mut self.film_grain,
            "--all-layers" => &mut self.all_layers,
            "--unbounded" => &mut self.unbounded,
            "--monochrome-chroma" => &mut self.monochrome_chroma,
            "--operating-point" if self.operating_point.is_none() => {
                self.operating_point = Some(parse_operating_point(value, "")?);
                return Ok(true);
            }
            _ => return Ok(false),
        };
        if slot.is_some() {
            return Ok(false);
        }
        *slot = Some(switch(flag, value)?);
        Ok(true)
    }

    /// The options for `codec`, refusing those that do not apply to it.
    fn options(self, codec: Codec) -> Result<StreamOptions, String> {
        let av1 = codec == Codec::Av1;
        let layered = matches!(codec, Codec::Av1 | Codec::Vp9);
        for (given, applies, flag) in [
            (
                self.film_grain.is_some(),
                av1,
                "--film-grain applies to AV1 only",
            ),
            (
                self.unbounded.is_some(),
                av1,
                "--unbounded applies to AV1 only",
            ),
            (
                self.monochrome_chroma.is_some(),
                av1,
                "--monochrome-chroma applies to AV1 only",
            ),
            (
                self.operating_point.is_some(),
                layered,
                "--operating-point applies to AV1 and VP9 only",
            ),
            (
                self.all_layers.is_some(),
                layered,
                "--all-layers applies to AV1 and VP9 only",
            ),
        ] {
            if given && !applies {
                return Err(flag.into());
            }
        }
        Ok(StreamOptions {
            film_grain: if self.film_grain.unwrap_or(true) {
                FilmGrain::Apply
            } else {
                FilmGrain::Skip
            },
            operating_point: self.operating_point,
            all_layers: self.all_layers.unwrap_or(false),
            unbounded: self.unbounded.unwrap_or(false),
            monochrome_chroma: self.monochrome_chroma.unwrap_or(true),
        })
    }
}

fn parse(args: &[String]) -> Result<DecodeArgs, String> {
    stdio::check_streams(args, &[], &["--output", "--frame-md5"])?;
    let mut codec = None;
    let mut input = None;
    let mut output = None;
    let mut frame_md5 = None;
    let mut stream = StreamFlags::default();
    let mut discard = None;
    let mut bench = None;
    let (pairs, remainder) = args.as_chunks::<2>();
    for pair in pairs {
        let value = pair[1].clone();
        if stream.take(&pair[0], &value)? {
            continue;
        }
        match pair[0].as_str() {
            "--codec" if codec.is_none() => {
                codec = Some(match value.as_str() {
                    "av1" => Codec::Av1,
                    "vp9" => Codec::Vp9,
                    "av2" => Codec::Av2,
                    "h264" => Codec::H264,
                    "hevc" => Codec::Hevc,
                    "vvc" | "h266" => Codec::Vvc,
                    _ => return Err(format!("unsupported decode codec '{value}'")),
                });
            }
            "--input" if input.is_none() => input = Some(PathBuf::from(value)),
            "--output" if output.is_none() => output = Some(PathBuf::from(value)),
            "--frame-md5" if frame_md5.is_none() => frame_md5 = Some(PathBuf::from(value)),
            "--discard" if discard.is_none() => discard = Some(switch("--discard", &value)?),
            "--bench" if bench.is_none() => {
                bench = Some(
                    value
                        .parse::<u32>()
                        .ok()
                        .filter(|&passes| passes > 0)
                        .ok_or(format!("--bench takes a pass count, not '{value}'"))?,
                );
            }
            flag => return Err(format!("unknown or repeated decode option '{flag}'")),
        }
    }
    if !remainder.is_empty() {
        return Err("decode options require a value".into());
    }
    let codec = codec.ok_or("missing --codec")?;
    if bench.is_some() && (output.is_some() || frame_md5.is_some()) {
        return Err("--bench writes no frames: drop --output and --frame-md5".into());
    }
    Ok(DecodeArgs {
        codec,
        input: input.ok_or("missing --input")?,
        output: if output.is_none()
            && frame_md5.is_none()
            && discard != Some(true)
            && bench.is_none()
        {
            return Err("missing --output, --frame-md5, --discard 1 or --bench N".into());
        } else {
            output
        },
        frame_md5,
        stream: stream.options(codec)?,
        bench,
    })
}

pub(super) fn run(args: &[String]) -> Result<(), String> {
    let args = parse(args)?;
    if let Some(passes) = args.bench {
        return bench(&args, passes);
    }
    let create = |path: &PathBuf| -> Result<stdio::Output, String> {
        if let (Ok(input), Ok(output)) = (args.input.canonicalize(), path.canonicalize())
            && input == output
            && !stdio::is_stdio(path)
        {
            return Err("decode input and output must be different files".into());
        }
        stdio::create(path)
    };
    let mut yuv_output = args.output.as_ref().map(create).transpose()?;
    let mut md5_output = args.frame_md5.as_ref().map(create).transpose()?;
    let mut input = stdio::open(&args.input)?;
    let mut shown = 0;
    decode_stream_with_op(args.codec, args.stream, &mut input, &mut |frame: &Shown| {
        if let Some(output) = yuv_output.as_mut() {
            frame
                .write_rows(output)
                .map_err(|error| error.to_string())?;
        }
        if let Some(output) = md5_output.as_mut() {
            writeln!(output, "{}", frame.md5()).map_err(|error| error.to_string())?;
        }
        crate::frame_boundary::frame_done(shown);
        shown += 1;
        Ok(())
    })?;
    for output in yuv_output.iter_mut().chain(md5_output.iter_mut()) {
        output.flush().map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// `--bench N`: decode the in-memory stream `passes` times, each pass with a
/// fresh decoder, shown frames discarded; one JSON line per pass on stdout
/// (`repeat`, `frames`, `seconds`). A pass covers the decoder's construction
/// and the container framing over memory (IVF headers, Annex-B start codes)
/// along with the decode: it shares the one decode path rather than
/// pre-splitting packets on a second one.
fn bench(args: &DecodeArgs, passes: u32) -> Result<(), String> {
    let stream = stdio::read_all(&args.input)?;
    for repeat in 0..passes {
        let start = Instant::now();
        let frames = decode_stream_with_op(
            args.codec,
            args.stream,
            &mut std::io::Cursor::new(stream.as_slice()),
            &mut |_: &Shown| Ok(()),
        )?;
        let seconds = start.elapsed().as_secs_f64();
        println!("{{\"repeat\": {repeat}, \"frames\": {frames}, \"seconds\": {seconds:.9}}}");
    }
    Ok(())
}

/// A decoded picture as it is written: the first `planes` planes of what the
/// decoder lends.
pub(crate) struct Shown<'a> {
    frame: ShownFrame<'a>,
    planes: usize,
}

/// Planes of a picture written with its chroma.
const ALL_PLANES: usize = PlaneIndex::ALL.len();

impl<'a> Shown<'a> {
    /// Every plane of `frame`.
    pub(crate) fn whole(frame: ShownFrame<'a>) -> Self {
        Self {
            frame,
            planes: ALL_PLANES,
        }
    }

    /// A copy of an 8-bit picture, to keep past the decoder's next call.
    pub(crate) fn to_picture(&self) -> Result<Picture, String> {
        let ShownFrame::Eight(shown) = &self.frame else {
            return Err("8-bit copy of a picture of more than 8 bits".into());
        };
        let (width, height) = self.frame.size();
        let mut copy = Picture::with_format(width, height, shown.chroma_format(), 0)
            .map_err(|e| e.to_string())?;
        shown.copy_to(&mut copy);
        Ok(copy)
    }

    /// Every visible row, planes in order (raw I420 or monochrome luma);
    /// deep pictures convert one row at a time into a reusable scratch buffer.
    fn visit_rows<E>(&self, mut visit: impl FnMut(&[u8]) -> Result<(), E>) -> Result<(), E> {
        let mut scratch = Vec::new();
        for plane in PlaneIndex::ALL.into_iter().take(self.planes) {
            match &self.frame {
                ShownFrame::Eight(shown) => shown.plane(plane).rows().try_for_each(&mut visit)?,
                ShownFrame::High(shown, _) => {
                    for row in shown.plane(plane).rows() {
                        visit(u16::le_bytes(row, &mut scratch))?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Write every visible row, planes in order: 8-bit pictures as one vectored
    /// write sequence (no copy into a buffered writer), deep pictures with a
    /// single reusable row buffer.
    fn write_rows(&self, out: &mut impl Write) -> std::io::Result<()> {
        let ShownFrame::Eight(shown) = &self.frame else {
            return self
                .frame
                .write_yuv(out, self.planes)
                .map_err(|err| match err {
                    nc_common::Error::Io(io) => io,
                    other => std::io::Error::other(other.to_string()),
                });
        };
        let planes = PlaneIndex::ALL.map(|plane| shown.plane(plane));
        let mut rows: Vec<IoSlice> = planes[..self.planes]
            .iter()
            .flat_map(|plane| plane.rows().map(IoSlice::new))
            .collect();
        nc_common::yuv::write_vectored_all(out, &mut rows)
    }

    pub(crate) fn md5(&self) -> String {
        let mut hasher = Md5::new();
        self.visit_rows::<()>(|row| {
            hasher.update(row);
            Ok(())
        })
        .expect("hashing cannot fail");
        md5::hex(&hasher.finish())
    }
}

/// Decode a `packet` that shows one picture, if any (VP9 packets may hold only
/// hidden frames).
pub(crate) fn decode_one<'a>(
    decoder: &'a mut Decoder,
    packet: &[u8],
) -> Result<Option<Shown<'a>>, DecodeError> {
    decoder.push(packet, UNTIMED)?;
    let shown = decoder.next_picture();
    Ok(shown.map(|picture| Shown::whole(picture.frame)))
}

/// The time of packets whose pictures are written in order, times unused.
const UNTIMED: i64 = 0;

/// Where decoded pictures go: counted, and passed to `output`.
struct Sink<'a, F> {
    codec: Codec,
    monochrome_chroma: bool,
    shown: u64,
    output: &'a mut F,
}

impl<F: FnMut(&Shown) -> Result<(), String>> Sink<'_, F> {
    /// The planes written of a picture, as each codec's reference decoder
    /// writes a `monochrome` one: luma alone, but in H.264 with grey chroma
    /// (JM), and in AV1 as asked (`--monochrome-chroma`).
    fn planes(&self, monochrome: bool) -> usize {
        let grey_chroma = match self.codec {
            Codec::H264 => true,
            Codec::Av1 => self.monochrome_chroma,
            Codec::Hevc | Codec::Vvc | Codec::Vp9 | Codec::Av2 => false,
        };
        if monochrome && !grey_chroma {
            1
        } else {
            ALL_PLANES
        }
    }

    /// Write the pictures now due, straight from the decoder.
    fn write_due(&mut self, decoder: &mut Decoder) -> Result<(), String> {
        while let Some(picture) = decoder.next_picture() {
            self.shown += 1;
            let planes = self.planes(picture.monochrome);
            (self.output)(&Shown {
                frame: picture.frame,
                planes,
            })?;
        }
        Ok(())
    }

    /// Decode `packet` and write its pictures.
    fn decode(&mut self, decoder: &mut Decoder, packet: &[u8]) -> Result<(), String> {
        decoder.push(packet, UNTIMED).map_err(|e| e.to_string())?;
        self.write_due(decoder)
    }
}

#[cfg(test)]
fn decode_stream<R: BufRead>(
    codec: Codec,
    film_grain: FilmGrain,
    input: &mut R,
    output: &mut impl FnMut(&Shown) -> Result<(), String>,
) -> Result<u64, String> {
    let stream = StreamOptions {
        film_grain,
        ..StreamOptions::default()
    };
    decode_stream_with_op(codec, stream, input, output)
}

fn decode_stream_with_op<R: BufRead>(
    codec: Codec,
    options: StreamOptions,
    input: &mut R,
    output: &mut impl FnMut(&Shown) -> Result<(), String>,
) -> Result<u64, String> {
    let mut decoder = Decoder::new(codec).map_err(|e| e.to_string())?;
    decoder.set_film_grain(options.film_grain == FilmGrain::Apply);
    if options.unbounded {
        decoder.set_limits(DecodeLimits {
            picture_samples: Some(u64::MAX),
            ..DecodeLimits::default()
        });
    }
    decoder.set_all_layers(options.all_layers);
    if let Some(operating_point) = options.operating_point {
        decoder
            .set_operating_point(operating_point)
            .map_err(|e| e.to_string())?;
    }
    let mut sink = Sink {
        codec,
        monochrome_chroma: options.monochrome_chroma,
        shown: 0,
        output,
    };
    match codec {
        Codec::Av2 => {
            let (head, ivf) = read_signature(input)?;
            let mut input = std::io::Cursor::new(head).chain(input);
            if ivf {
                decode_ivf_stream(&mut decoder, &mut input, &mut sink)?;
            } else {
                decode_av2_obu_stream(&mut decoder, &mut input, &mut sink)?;
            }
        }
        Codec::Av1 | Codec::Vp9 => decode_ivf_stream(&mut decoder, input, &mut sink)?,
        // Raw files are not split into access units: a picture is written once
        // the NAL unit that completes it is read.
        Codec::H264 | Codec::Hevc | Codec::Vvc => {
            read_nal_units(input, |nal| {
                decoder.push_nal(nal, UNTIMED).map_err(|e| e.to_string())?;
                sink.write_due(&mut decoder)
            })?;
        }
    }
    decoder.flush().map_err(|e| e.to_string())?;
    sink.write_due(&mut decoder)?;
    if sink.shown == 0 {
        return Err("input contains no decoded pictures".into());
    }
    Ok(sink.shown)
}

/// The four bytes that open an IVF file.
const IVF_SIGNATURE: &[u8] = b"DKIF";

/// The first bytes of `input`, as many as the IVF signature has (fewer only
/// at its end), and whether they are that signature. They are read until
/// there are enough, since a pipe may deliver fewer in one read; the caller
/// replays them ahead of the rest.
fn read_signature<R: Read>(input: &mut R) -> Result<(Vec<u8>, bool), String> {
    let mut head = Vec::with_capacity(IVF_SIGNATURE.len());
    input
        .by_ref()
        .take(IVF_SIGNATURE.len() as u64)
        .read_to_end(&mut head)
        .map_err(|e| e.to_string())?;
    let ivf = head == IVF_SIGNATURE;
    Ok((head, ivf))
}

/// Most bytes of a raw OBU stream read into memory (IVF is streamed packet
/// by packet; a raw stream has no packet framing to stream by).
const MAX_OBU_STREAM_BYTES: u64 = 1 << 31;

/// Decode a raw AV2 OBU stream (size-prefixed OBUs back to back, AVM's
/// `--obu` output), one temporal unit at a time.
fn decode_av2_obu_stream<R: BufRead, F: FnMut(&Shown) -> Result<(), String>>(
    decoder: &mut Decoder,
    input: &mut R,
    sink: &mut Sink<'_, F>,
) -> Result<(), String> {
    let mut stream = Vec::new();
    input
        .by_ref()
        .take(MAX_OBU_STREAM_BYTES)
        .read_to_end(&mut stream)
        .map_err(|e| e.to_string())?;
    for unit in nc_av2::obu::temporal_units(&stream).map_err(|e| e.to_string())? {
        sink.decode(decoder, unit)?;
    }
    Ok(())
}

/// Decode an IVF file. Its header carries the first picture size only: a stream
/// may change size at a key frame (`--resize`), each picture is written at its
/// own size.
fn decode_ivf_stream<R: BufRead, F: FnMut(&Shown) -> Result<(), String>>(
    decoder: &mut Decoder,
    input: &mut R,
    sink: &mut Sink<'_, F>,
) -> Result<(), String> {
    read_ivf(input, |header, frame| {
        if ivf_fourcc(sink.codec).is_none_or(|fourcc| header.fourcc() != fourcc) {
            return Err("IVF codec identifier disagrees with --codec".into());
        }
        sink.decode(decoder, frame.packet)
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::read_signature;

    /// A reader that delivers one byte per read, as a slow pipe may.
    struct OneByte<'a>(&'a [u8]);
    impl std::io::Read for OneByte<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let Some((&first, rest)) = self.0.split_first() else {
                return Ok(0);
            };
            buf[0] = first;
            self.0 = rest;
            Ok(1)
        }
    }

    #[test]
    fn ivf_signature_is_found_across_short_reads() {
        assert_eq!(
            read_signature(&mut OneByte(b"DKIF\0\0")).unwrap(),
            (b"DKIF".to_vec(), true)
        );
        assert_eq!(
            read_signature(&mut OneByte(b"\x12\0")).unwrap(),
            (b"\x12\0".to_vec(), false)
        );
    }

    use super::*;
    use crate::framing::MAX_PACKET_BYTES;
    use nc_common::yuv;
    use std::io::Cursor;
    /// Collect the raw I420 output.
    fn yuv_sink(out: &mut Vec<u8>) -> impl FnMut(&Shown) -> Result<(), String> + '_ {
        move |frame| {
            frame.visit_rows::<String>(|row| {
                out.extend_from_slice(row);
                Ok(())
            })
        }
    }
    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| (*s).into()).collect()
    }
    #[test]
    fn decode_flags_are_explicit_and_validated() {
        let args = strings(&["--codec", "av1", "--input", "in.ivf", "--output", "out.yuv"]);
        assert_eq!(parse(&args).unwrap().codec, Codec::Av1);
        assert_eq!(parse(&args).unwrap().stream, StreamOptions::default());
        let skip = [&args[..], &strings(&["--film-grain", "0"])].concat();
        assert_eq!(parse(&skip).unwrap().stream.film_grain, FilmGrain::Skip);
        let unbounded = [&args[..], &strings(&["--unbounded", "1"])].concat();
        assert!(parse(&unbounded).unwrap().stream.unbounded);
        let luma = [&args[..], &strings(&["--monochrome-chroma", "0"])].concat();
        assert!(!parse(&luma).unwrap().stream.monochrome_chroma);
        let bench = strings(&["--codec", "h264", "--input", "a", "--bench", "3"]);
        assert_eq!(parse(&bench).unwrap().bench, Some(3));
        for bad in [
            vec![],
            strings(&["--codec", "vp9"]),
            strings(&["--input"]),
            strings(&["--input", "a", "--input", "b"]),
            strings(&["--unknown", "a"]),
            [&args[..], &strings(&["--film-grain", "2"])].concat(),
            [&args[..], &strings(&["--unbounded", "2"])].concat(),
            [&args[..], &strings(&["--bench", "3"])].concat(),
            strings(&["--codec", "h264", "--input", "a", "--bench", "0"]),
            [
                &strings(&["--codec", "vp9"]),
                &args[2..],
                &strings(&["--film-grain", "0"]),
            ]
            .concat(),
            [
                &strings(&["--codec", "vp9"]),
                &args[2..],
                &strings(&["--unbounded", "1"]),
            ]
            .concat(),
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
                decode_stream(
                    Codec::Av1,
                    FilmGrain::Apply,
                    &mut Cursor::new(&header[..n]),
                    &mut yuv_sink(&mut Vec::new())
                )
                .is_err()
            );
        }
        let mut oversized = header.clone();
        oversized.extend_from_slice(&((MAX_PACKET_BYTES + 1) as u32).to_le_bytes());
        oversized.extend_from_slice(&[0; 8]);
        assert!(
            decode_stream(
                Codec::Av1,
                FilmGrain::Apply,
                &mut Cursor::new(oversized),
                &mut yuv_sink(&mut Vec::new())
            )
            .unwrap_err()
            .contains("64 MiB")
        );
        let mut partial = header.clone();
        partial.push(1);
        assert!(
            decode_stream(
                Codec::Av1,
                FilmGrain::Apply,
                &mut Cursor::new(partial),
                &mut yuv_sink(&mut Vec::new())
            )
            .unwrap_err()
            .contains("frame header")
        );
        let mut payload = header;
        payload.extend_from_slice(&100u32.to_le_bytes());
        payload.extend_from_slice(&[0; 8]);
        payload.push(0);
        assert!(
            decode_stream(
                Codec::Av1,
                FilmGrain::Apply,
                &mut Cursor::new(payload),
                &mut yuv_sink(&mut Vec::new())
            )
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
                assert!(
                    decode_stream(
                        codec,
                        FilmGrain::Apply,
                        &mut Cursor::new(input),
                        &mut yuv_sink(&mut Vec::new())
                    )
                    .is_err()
                );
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
            params: nc_encoder::ParamOverrides::default().coding_every_frame(),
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
            decode_stream(
                Codec::Vp9,
                FilmGrain::Apply,
                &mut Cursor::new(&stream),
                &mut yuv_sink(&mut output)
            )
            .unwrap(),
            3
        );
        assert_eq!(output, expected);
        assert!(
            decode_stream(
                Codec::Av1,
                FilmGrain::Apply,
                &mut Cursor::new(&stream),
                &mut yuv_sink(&mut Vec::new())
            )
            .unwrap_err()
            .contains("identifier")
        );
    }
    #[test]
    fn native_vvc_annex_b_dispatch_roundtrip() {
        let config = nc_encoder::EncoderConfig {
            codec: Codec::Vvc,
            width: 34,
            height: 66,
            frame_rate: nc_encoder::FrameRate { num: 30, den: 1 },
            quantizer: 22,
            intra_period: 30,
            temporal_layers: 1,
            block_log2: 5,
            key_qp_offset: None,
            signal: nc_encoder::StreamSignal::default(),
            params: nc_encoder::ParamOverrides::default().coding_every_frame(),
        };
        let mut encoder = nc_encoder::Encoder::<nc_vvc::VvcBackend>::new(config).unwrap();
        let source = Picture::new(34, 66, 0).unwrap();
        let mut stream = Vec::new();
        let mut expected = Vec::new();
        for _ in 0..3 {
            stream.extend(encoder.encode(&source).data);
            yuv::write_frame(&mut expected, encoder.reconstruction()).unwrap();
        }
        let mut decoded = Vec::new();
        assert_eq!(
            decode_stream(
                Codec::Vvc,
                FilmGrain::Apply,
                &mut Cursor::new(stream),
                &mut yuv_sink(&mut decoded)
            )
            .unwrap(),
            3
        );
        assert_eq!(decoded, expected);
    }
}
