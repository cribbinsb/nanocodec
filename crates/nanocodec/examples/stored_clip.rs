//! A recording that is read at any moment: rare keys with anchors, one still, one clip
//! (`docs/stored-video.md`).
//!
//!     stored_clip OUT.mp4
//!
//! Records a drawn camera view in memory, decodes the picture of one moment from the few
//! packets it needs, checks it against a full decode, and writes four seconds as an MP4
//! without coding them again.

#![allow(
    clippy::disallowed_methods,
    reason = "an example's own input: never an encoder decision"
)]

use std::error::Error;
use std::fs::File;
use std::io::BufWriter;

use nanocodec::av1::Av1Backend;
use nanocodec::encoder::SentUnits;
use nanocodec::mux::{
    Clip, Container, FileWriter, Movie, PacketEntry, PacketKind, VideoPacket, VideoTrack,
};
use nanocodec::{
    Codec, Decoder, Encoder, EncoderConfig, FrameRate, FrameType, RateControlConfig, RawFrame,
    StreamSignal, preset_params,
};

const WIDTH: usize = 320;
const HEIGHT: usize = 192;
const RATE: FrameRate = FrameRate { num: 5, den: 1 };
const FRAMES: usize = 100;
/// Times are in microseconds, as the encoder gives them.
const MICROS: u32 = 1_000_000;
const FRAME_US: i64 = 200_000;

/// What the store keeps of each packet, beside its place in the index.
struct Stored {
    data: Vec<u8>,
    droppable: bool,
}

/// A still view that something passes through.
fn draw(index: usize) -> Vec<u8> {
    let mut frame = vec![128_u8; WIDTH * HEIGHT * 3 / 2];
    for (at, sample) in frame[..WIDTH * HEIGHT].iter_mut().enumerate() {
        let (row, column) = (at / WIDTH, at % WIDTH);
        let passing = (60..120).contains(&row) && (column + WIDTH - 5 * index % WIDTH) % WIDTH < 40;
        *sample = if passing {
            220
        } else {
            40 + ((row * 3 + column * 2) % 97) as u8
        };
    }
    frame
}

/// Record: a key at most every 16 seconds, anchors every 4 with small ones every
/// second between them, a held quality.
fn record() -> Result<(Vec<PacketEntry>, Vec<Stored>), Box<dyn Error>> {
    let mut params = preset_params(Codec::Av1, 1, "faster")?;
    params.set("ltr.anchor_interval", 5.0);
    params.set("ltr.anchor_max_interval", 20.0);
    params.set("ltr.anchor_levels", 2.0);
    let mut encoder = Encoder::<Av1Backend>::new(EncoderConfig {
        codec: Codec::Av1,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: RATE,
        quantizer: 120,
        intra_period: 80,
        block_log2: 4,
        key_qp_offset: None,
        temporal_layers: 1,
        signal: StreamSignal::default(),
        params,
    })?;
    // Quality 120, and never more than 2 Mbit/s over any ten seconds.
    encoder.set_rate_control(RateControlConfig::for_quality(120, 2_000_000, 10_000))?;
    let mut units = SentUnits::new(&encoder);
    let (mut index, mut packets) = (Vec::new(), Vec::new());
    for at in 0..FRAMES {
        let picture = draw(at);
        let frame = RawFrame::packed_i420(&picture, WIDTH, HEIGHT)?;
        // An input like the one before may give no packet: that picture stays on show.
        for unit in units.push(encoder.encode_raw(&frame)?) {
            index.push(PacketEntry {
                pts: unit.shows.timestamp_us,
                kind: match (&unit.shows.frame_type, unit.shows.anchor) {
                    (FrameType::Key, _) => PacketKind::Key,
                    (_, true) => PacketKind::Anchor,
                    _ if unit.shows.small_anchor => PacketKind::SmallAnchor,
                    _ => PacketKind::Other,
                },
            });
            packets.push(Stored {
                data: unit.data,
                droppable: unit.disposable,
            });
        }
    }
    Ok((index, packets))
}

/// The picture on show at `time`, and how many packets it took.
fn still(
    index: &[PacketEntry],
    packets: &[Stored],
    time: i64,
) -> Result<(Vec<u8>, usize), Box<dyn Error>> {
    let clip = Clip::cut(index, time, time).ok_or("no key before that moment")?;
    let mut decoder = Decoder::new(Codec::Av1)?;
    let mut wanted = Vec::new();
    for at in clip.packets() {
        if index[at].pts == clip.start {
            decoder.push(&packets[at].data, index[at].pts)?;
        } else {
            decoder.push_unshown(&packets[at].data)?;
        }
        while let Some(picture) = decoder.next_picture() {
            wanted.clear();
            picture.frame.write_yuv(&mut wanted, 3)?;
        }
    }
    Ok((wanted, clip.packets().count()))
}

fn main() -> Result<(), Box<dyn Error>> {
    let out = std::env::args().nth(1).ok_or("missing OUT.mp4")?;
    let (index, packets) = record()?;

    let moment = 78 * FRAME_US;
    let (picture, decoded) = still(&index, &packets, moment)?;
    let mut decoder = Decoder::new(Codec::Av1)?;
    let mut full = Vec::new();
    for (entry, packet) in index.iter().zip(&packets) {
        decoder.push(&packet.data, entry.pts)?;
        while let Some(shown) = decoder.next_picture() {
            if shown.time <= moment {
                full.clear();
                shown.frame.write_yuv(&mut full, 3)?;
            }
        }
    }
    assert!(!picture.is_empty() && picture == full);
    println!("a still: {decoded} packets decoded of {}", packets.len());

    let clip = Clip::cut(&index, moment, moment + 4 * i64::from(MICROS)).ok_or("no key")?;
    let mut movie = Movie::new(VideoTrack::new(
        Codec::Av1,
        WIDTH as u32,
        HEIGHT as u32,
        RATE,
        MICROS,
    ));
    movie.start = Some(clip.start);
    let mut file = FileWriter::new(BufWriter::new(File::create(out)?), Container::Mp4, movie)?;
    for at in clip.packets() {
        file.write_video(&VideoPacket {
            data: &packets[at].data,
            pts: index[at].pts,
            dts: None,
            key: index[at].kind == PacketKind::Key,
            droppable: packets[at].droppable,
        })?;
    }
    file.finish(clip.end.unwrap_or(FRAMES as i64 * FRAME_US))?;
    println!("a clip: {} packets", clip.packets().count());
    Ok(())
}
