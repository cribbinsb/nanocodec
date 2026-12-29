//! Encode a clip that tells its own frame numbers and orientation, and write
//! it with `nanocodec::mux`: the files `tools/ci/mux_check.py` reads with
//! `FFmpeg` and in browsers.
//!
//!     mux_files CODEC OUT.{mp4,mkv,webm} [--segments] [--delay] [--given-dts]
//!               [--anchors] [--rotate DEGREES] [--start FRAME] [--end FRAME]
//!               [--sound PACKETS]
//!
//! Prints one JSON line: what was written, for the check to compare with. The
//! times are uneven and begin at one second, not at 0. A clip of a stream with
//! `--anchors` is its key and the packets from the last anchor before the start on. `--end`
//! needs `--start` and is the first frame the clip can do without.
//!
//! PACKETS is a text file: `aac|opus HEADER_HEX UNITS_PER_SECOND`, then
//! `PTS DURATION DATA_HEX` for each packet.

#![allow(
    clippy::disallowed_methods,
    reason = "an example's own inputs and report: never an encoder decision"
)]

use std::collections::VecDeque;
use std::error::Error;
use std::fs;
use std::io::{BufWriter, Write};
use std::path::Path;

use nanocodec::encoder::SentUnits;
use nanocodec::mux::{
    AudioCodec, AudioPacket, AudioTrack, Clip, Container, FileWriter, Movie, PacketEntry,
    PacketKind, Rotation, SegmentKind, SegmentWriter, VideoPacket, VideoTrack,
};
use nanocodec::{
    Codec, CodecBackend, EncodedFrame, Encoder, EncoderConfig, FrameRate, FrameType,
    ParamOverrides, RateControlConfig, RawFrame, StreamSignal,
};

const WIDTH: usize = 256;
const HEIGHT: usize = 160;
/// Side of the squares the picture is made of.
const SQUARE: usize = 32;
const FRAMES: usize = 60;
const KEY_PERIOD: u32 = 20;
/// Pictures from one anchor of either kind to the next, and between those that read the key
/// (`--anchors`).
const ANCHORS: [f32; 2] = [5., 20.];
const FPS: u32 = 25;
const BITS_PER_SECOND: u64 = 1_000_000;
const MICROS: u32 = 1_000_000;
/// When the first frame is shown.
const FIRST_US: i64 = 1_000_000;
/// The row of squares that holds the frame number, lowest bit first.
const NUMBER_ROW: usize = 2;
const NUMBER_BITS: usize = 6;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// When frame `index` is shown: 25 a second, two in three a little late.
fn time_us(index: usize) -> i64 {
    FIRST_US + index as i64 * 40_000 + (index % 3) as i64 * 5_000
}

/// Frame `index`: grey, its number in black and white squares, and a white
/// square in the top left corner.
fn draw(index: usize) -> Vec<u8> {
    let mut frame = vec![128_u8; WIDTH * HEIGHT * 3 / 2];
    for (at, sample) in frame[..WIDTH * HEIGHT].iter_mut().enumerate() {
        let (row, column) = (at / WIDTH / SQUARE, at % WIDTH / SQUARE);
        *sample = match (row, column) {
            (0, 0) => 235,
            (NUMBER_ROW, bit) if bit < NUMBER_BITS => 16 + 219 * ((index >> bit) & 1) as u8,
            _ => 100 + ((at % WIDTH + index) % 16) as u8,
        };
    }
    frame
}

/// The command line.
#[derive(Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "one per independent command-line switch"
)]
struct Options {
    codec: String,
    out: String,
    segments: bool,
    delay: bool,
    anchors: bool,
    given_dts: bool,
    rotation: Rotation,
    start: Option<usize>,
    end: usize,
    sound: Option<String>,
}

impl Options {
    fn parse() -> Result<Self> {
        let mut args = std::env::args().skip(1);
        let mut options = Self {
            codec: args.next().ok_or("missing CODEC")?,
            out: args.next().ok_or("missing OUT")?,
            end: FRAMES,
            ..Self::default()
        };
        while let Some(name) = args.next() {
            let mut value = || args.next().ok_or(format!("{name} needs a value"));
            match name.as_str() {
                "--segments" => options.segments = true,
                "--delay" => options.delay = true,
                "--anchors" => options.anchors = true,
                "--given-dts" => options.given_dts = true,
                "--rotate" => {
                    options.rotation = match value()?.as_str() {
                        "0" => Rotation::None,
                        "90" => Rotation::Clockwise90,
                        "180" => Rotation::Clockwise180,
                        "270" => Rotation::Clockwise270,
                        other => return Err(format!("no rotation {other}").into()),
                    }
                }
                "--start" => options.start = Some(value()?.parse()?),
                "--end" => options.end = value()?.parse()?,
                "--sound" => options.sound = Some(value()?),
                _ => return Err(format!("unknown option {name}").into()),
            }
        }
        Ok(options)
    }
}

/// An owned video packet.
struct Coded {
    data: Vec<u8>,
    pts: i64,
    key: bool,
    kind: PacketKind,
    droppable: bool,
}

/// The clip as `codec`'s packets, in decoding order.
fn encode<B: CodecBackend>(codec: Codec, delay: bool, anchors: bool) -> Result<Vec<Coded>> {
    let mut params = ParamOverrides::default().coding_every_frame();
    if anchors {
        params.set("ltr.anchor_interval", ANCHORS[0]);
        params.set("ltr.anchor_max_interval", ANCHORS[1]);
        params.set("ltr.anchor_levels", 2.);
    }
    if delay {
        params.set("structure.delay_frames", 1.);
        params.set("structure.pattern", 4.); // pairs throughout
    } else {
        params.set("layers.adaptive", 0.);
    }
    let layers = if delay { 1 } else { 2 };
    let config = EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: FPS, den: 1 },
        quantizer: 30,
        intra_period: KEY_PERIOD,
        block_log2: if codec == Codec::Vvc { 5 } else { 4 },
        key_qp_offset: None,
        temporal_layers: layers,
        signal: StreamSignal::default(),
        params,
    };
    let mut encoder = Encoder::<B>::new_delayed(config)?;
    encoder.set_rate_control(RateControlConfig::new(BITS_PER_SECOND))?;
    let mut units = SentUnits::new(&encoder);
    let mut packets = Vec::new();
    let mut send = |frame: EncodedFrame| {
        for unit in units.push(frame) {
            let shows = &unit.shows;
            packets.push(Coded {
                pts: shows.timestamp_us,
                key: shows.frame_type == FrameType::Key,
                kind: if shows.anchor {
                    PacketKind::Anchor
                } else if shows.small_anchor {
                    PacketKind::SmallAnchor
                } else {
                    PacketKind::Other
                },
                droppable: unit.disposable
                    || (layers > 1 && shows.temporal_layer + 1 == layers && !shows.context_saved),
                data: unit.data,
            });
        }
    };
    for index in 0..FRAMES {
        let picture = draw(index);
        let frame = RawFrame::packed_i420(&picture, WIDTH, HEIGHT)?;
        let mut coded = encoder.encode_delayed(&frame, Some(time_us(index)))?;
        while let Some(frame) = coded {
            send(frame);
            coded = if delay {
                encoder.encode_waiting()
            } else {
                None
            };
        }
    }
    if delay {
        while let Some(frame) = encoder.finish_delayed() {
            send(frame);
        }
    }
    Ok(packets)
}

/// Leave `packets` those of the clip from frame `start` to `end`; when its last is over.
fn cut(packets: &mut Vec<Coded>, start: usize, end: usize) -> Result<i64> {
    let index: Vec<PacketEntry> = (packets.iter())
        .map(|packet| PacketEntry {
            pts: packet.pts,
            kind: if packet.key {
                PacketKind::Key
            } else {
                packet.kind
            },
        })
        .collect();
    let clip = Clip::cut(&index, time_us(start), time_us(end)).ok_or("no key before the start")?;
    let mut wanted = vec![false; packets.len()];
    clip.packets().for_each(|at| wanted[at] = true);
    let mut wanted = wanted.into_iter();
    packets.retain(|_| wanted.next() == Some(true));
    Ok(clip.end.unwrap_or(time_us(FRAMES)))
}

fn unhex(text: &str) -> Result<Vec<u8>> {
    let digits = text.as_bytes().chunks(2);
    digits
        .map(|pair| Ok(u8::from_str_radix(std::str::from_utf8(pair)?, 16)?))
        .collect()
}

/// A packet of sound: time, duration, bytes.
type Sound = (i64, u32, Vec<u8>);

/// The sound of `path`, moved to where the pictures begin.
fn read_sound(path: &str) -> Result<(AudioTrack, VecDeque<Sound>)> {
    let text = fs::read_to_string(path)?;
    let mut lines = text.lines().map(|l| l.split(' ').collect::<Vec<_>>());
    let head = lines.next().filter(|h| h.len() == 3).ok_or("no header")?;
    let track = AudioTrack {
        codec: if head[0] == "aac" {
            AudioCodec::Aac
        } else {
            AudioCodec::Opus
        },
        header: unhex(head[1])?,
        time_scale: head[2].parse()?,
    };
    let first = FIRST_US * i64::from(track.time_scale) / i64::from(MICROS);
    let packets = lines
        .map(|l| Ok((first + l[0].parse::<i64>()?, l[1].parse()?, unhex(l[2])?)))
        .collect::<Result<_>>()?;
    Ok((track, packets))
}

/// Either writer.
enum Writer {
    File(FileWriter<BufWriter<fs::File>>),
    /// And where each segment ends in the output.
    Segments(SegmentWriter, BufWriter<fs::File>, Vec<usize>),
}

impl Writer {
    fn new(options: &Options, container: Container, movie: Movie) -> Result<Self> {
        let out = BufWriter::new(fs::File::create(&options.out)?);
        Ok(if options.segments {
            Self::Segments(SegmentWriter::new(container, movie)?, out, Vec::new())
        } else {
            Self::File(FileWriter::new(out, container, movie)?)
        })
    }

    fn video(&mut self, packet: &VideoPacket<'_>) -> Result<()> {
        match self {
            Self::File(file) => file.write_video(packet)?,
            Self::Segments(writer, out, sizes) => {
                for segment in writer.write_video(packet)? {
                    sizes.push(segment.data.len());
                    out.write_all(&segment.data)?;
                }
            }
        }
        Ok(())
    }

    fn audio(&mut self, packet: &AudioPacket<'_>) -> Result<()> {
        match self {
            Self::File(file) => file.write_audio(packet)?,
            Self::Segments(writer, ..) => writer.write_audio(packet)?,
        }
        Ok(())
    }

    /// The segments' sizes.
    fn finish(self, end: i64) -> Result<Vec<usize>> {
        match self {
            Self::File(file) => {
                file.finish(end)?.flush()?;
                Ok(Vec::new())
            }
            Self::Segments(writer, mut out, mut sizes) => {
                for segment in writer.finish(end)? {
                    assert!(matches!(segment.kind, SegmentKind::Group { .. }) || sizes.is_empty());
                    sizes.push(segment.data.len());
                    out.write_all(&segment.data)?;
                }
                out.flush()?;
                Ok(sizes)
            }
        }
    }
}

fn run<B: CodecBackend>(options: &Options, codec: Codec) -> Result<()> {
    let mut packets = encode::<B>(codec, options.delay, options.anchors)?;
    let end = match options.start {
        Some(start) => cut(&mut packets, start, options.end)?,
        None => time_us(FRAMES),
    };
    let start = options.start.map(time_us);
    let container = Container::from_path(Path::new(&options.out)).ok_or("unknown container")?;
    let rate = FrameRate { num: FPS, den: 1 };
    let mut movie = Movie::new(VideoTrack {
        rotation: options.rotation,
        ..VideoTrack::new(codec, WIDTH as u32, HEIGHT as u32, rate, MICROS)
    });
    movie.start = start;
    let mut sound = VecDeque::new();
    if let Some(path) = &options.sound {
        let (track, read) = read_sound(path)?;
        movie.audio = Some(track);
        sound = read;
    }
    let sound_scale = movie.audio.as_ref().map_or(1, |a| i64::from(a.time_scale));
    let mut shown: Vec<i64> = packets.iter().map(|p| p.pts).collect();
    shown.sort_unstable();
    if start.is_some() {
        sound.retain(|s| (s.0 + i64::from(s.1)) * i64::from(MICROS) > shown[0] * sound_scale);
    }
    let mut writer = Writer::new(options, container, movie)?;
    for (index, packet) in packets.iter().enumerate() {
        // Sound up to this picture's turn, given first.
        let due = shown[index] * sound_scale;
        while sound.front().is_some_and(|s| s.0 * i64::from(MICROS) < due) {
            let (pts, duration, data) = sound.pop_front().expect("one is due");
            writer.audio(&AudioPacket {
                data: &data,
                pts,
                duration,
            })?;
        }
        // Two frames early is before every time of showing.
        let early = 2 * i64::from(MICROS / FPS) + 10_000;
        writer.video(&VideoPacket {
            data: &packet.data,
            pts: packet.pts,
            dts: options.given_dts.then(|| shown[index] - early),
            key: packet.key,
            droppable: packet.droppable,
        })?;
    }
    for (pts, duration, data) in sound {
        writer.audio(&AudioPacket {
            data: &data,
            pts,
            duration,
        })?;
    }
    let sizes = writer.finish(end)?;
    let list = |each: fn(&Coded) -> String| {
        let all: Vec<String> = packets.iter().map(each).collect();
        all.join(",")
    };
    println!(
        "{{\"pts\":[{}],\"key\":[{}],\"droppable\":[{}],\"end\":{end},\"frames\":{},\"segments\":{sizes:?}}}",
        list(|p| p.pts.to_string()),
        list(|p| p.key.to_string()),
        list(|p| p.droppable.to_string()),
        (0..FRAMES).filter(|&n| time_us(n) < end).count(),
    );
    Ok(())
}

fn main() -> Result<()> {
    let options = Options::parse()?;
    match options.codec.as_str() {
        "h264" => run::<nanocodec::h264::H264Backend>(&options, Codec::H264),
        "hevc" => run::<nanocodec::hevc::HevcBackend>(&options, Codec::Hevc),
        "vvc" => run::<nanocodec::vvc::VvcBackend>(&options, Codec::Vvc),
        "av1" => run::<nanocodec::av1::Av1Backend>(&options, Codec::Av1),
        "vp9" => run::<nanocodec::vp9::Vp9Backend>(&options, Codec::Vp9),
        other => Err(format!("no codec {other}").into()),
    }
}
