//! `mvhd` and `trak`: what a file says of its tracks beside their samples.
//!
//! Sample entries: `avc3`, `hev1`, `vvi1` (parameter sets also in-band),
//! `av01`, `vp09`, with `colr` (`nclx`) when colour is signalled; `mp4a` and
//! `Opus` for sound.

use nc_common::Codec;

use super::boxes::{Fields, boxed, full_box};
use super::{AUDIO_TRACK, VIDEO_TRACK};
use crate::audio::{AudioFormat, opus_specific};
use crate::error::Result;
use crate::movie::{AudioCodec, AudioTrack, Movie, Rotation, VideoTrack};

/// 16.16 fixed-point one.
pub(super) const FIXED_ONE: u32 = 0x0001_0000;
/// 16.16 fixed-point minus one.
const FIXED_MINUS_ONE: u32 = FIXED_ONE.wrapping_neg();
/// 2.30 fixed-point one, the last entry of every matrix.
const FRACTION_ONE: u32 = 0x4000_0000;
/// The identity matrix of `mvhd` and `tkhd`.
const IDENTITY_MATRIX: [u32; 9] = [FIXED_ONE, 0, 0, 0, FIXED_ONE, 0, 0, 0, FRACTION_ONE];
/// `tkhd` flags: track enabled, in movie, in preview.
const TRACK_ENABLED_IN_MOVIE: u32 = 0x7;
/// `elst` `media_rate` 1.
const MEDIA_RATE_ONE: u32 = FIXED_ONE;
/// `elst` `media_time` of an edit that shows nothing.
const EMPTY_EDIT: i64 = -1;
/// `volume` 1 in 8.8 fixed point.
const FULL_VOLUME: u16 = 0x0100;
/// ISO 639-2 "und" packed in `mdhd`.
const LANGUAGE_UNDETERMINED: u16 = 0x55C4;
/// 72 dpi in 16.16 (`VisualSampleEntry` resolution).
const DPI_72: u32 = 0x0048_0000;
/// `VisualSampleEntry` depth: colour without alpha.
const DEPTH_COLOUR: u16 = 0x0018;
/// `samplesize` of every `AudioSampleEntry` of compressed sound.
const SAMPLE_BITS: u16 = 16;

/// MPEG-4 descriptor tags (ISO/IEC 14496-1 §7.2.2.1).
const ES_DESCRIPTOR: u8 = 3;
const DECODER_CONFIG_DESCRIPTOR: u8 = 4;
const DECODER_SPECIFIC_INFO: u8 = 5;
const SL_CONFIG_DESCRIPTOR: u8 = 6;
/// `objectTypeIndication` of MPEG-4 audio.
const OBJECT_TYPE_AAC: u8 = 0x40;
/// `streamType` audio, not upstream, and the reserved bit.
const STREAM_TYPE_AUDIO: u8 = (5 << 2) | 1;
/// `SLConfigDescriptor` predefined for MP4 files.
const SL_PREDEFINED_MP4: u8 = 2;

/// One entry of a track's edit list: from `media_time` (in the track's time
/// scale; nothing is shown where [`EMPTY_EDIT`]) for `duration` (in the
/// movie's; 0 in a fragmented file: to the end).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Edit {
    pub(super) duration: u64,
    media_time: i64,
}

impl Edit {
    /// Show the media from `media_time` on.
    pub(super) const fn show(media_time: i64, duration: u64) -> Self {
        Self {
            duration,
            media_time,
        }
    }

    /// Show nothing.
    pub(super) const fn empty(duration: u64) -> Self {
        Self::show(EMPTY_EDIT, duration)
    }
}

/// `edts`; nothing for a track shown from its first sample on.
fn edit_list(edits: &[Edit]) -> Vec<u8> {
    if matches!(edits, [] | [Edit { media_time: 0, .. }]) {
        return Vec::new();
    }
    let count = Fields::default().u32(edits.len() as u32);
    let entries = edits.iter().fold(count, |f, edit| {
        f.u64(edit.duration)
            .u64(edit.media_time.cast_unsigned())
            .u32(MEDIA_RATE_ONE)
    });
    boxed(*b"edts", &full_box(*b"elst", 1, 0, &entries.0))
}

/// The time scale of `mvhd`, `tkhd` and `elst`: the finer of the tracks', so
/// that sound is placed to its sample.
pub(super) fn movie_time_scale(movie: &Movie) -> u32 {
    let sound = movie.audio.as_ref().map_or(0, |audio| audio.time_scale);
    movie.video.time_scale.max(sound)
}

/// `mvhd`.
pub(super) fn movie_header(movie: &Movie, duration: u64) -> Vec<u8> {
    let next_track = if movie.audio.is_some() {
        AUDIO_TRACK + 1
    } else {
        VIDEO_TRACK + 1
    };
    let mvhd = Fields::default()
        .u64(0)
        .u64(0)
        .u32(movie_time_scale(movie))
        .u64(duration)
        .u32(FIXED_ONE) // rate
        .u16(FULL_VOLUME)
        .u16(0)
        .u64(0)
        .matrix(IDENTITY_MATRIX)
        .bytes(&[0; 24])
        .u32(next_track);
    full_box(*b"mvhd", 1, 0, &mvhd.0)
}

/// What a track carries.
pub(super) enum Media<'a> {
    /// The track and its configuration record.
    Video(&'a VideoTrack, &'a [u8]),
    Audio(&'a AudioTrack),
}

/// One `trak`.
pub(super) struct TrackBox<'a> {
    pub media: Media<'a>,
    /// How long it is shown, in the movie's time scale.
    pub duration: u64,
    /// How long its samples last, in its own.
    pub media_duration: u64,
    pub edits: &'a [Edit],
}

impl TrackBox<'_> {
    /// The box, with `tables` after `stsd` in its `stbl`.
    pub(super) fn write(&self, tables: &[u8]) -> Result<Vec<u8>> {
        let (header, handler, media_header, entry, time_scale) = match &self.media {
            Media::Video(track, record) => (
                self.tkhd(VIDEO_TRACK, 0, matrix(track), (track.width, track.height)),
                handler(*b"vide", b"VideoHandler\0"),
                full_box(*b"vmhd", 0, 1, &[0; 8]),
                video_entry(track, record),
                track.time_scale,
            ),
            Media::Audio(track) => (
                self.tkhd(AUDIO_TRACK, FULL_VOLUME, IDENTITY_MATRIX, (0, 0)),
                handler(*b"soun", b"SoundHandler\0"),
                full_box(*b"smhd", 0, 0, &[0; 4]),
                audio_entry(track)?,
                track.time_scale,
            ),
        };
        let mdhd = Fields::default()
            .u64(0)
            .u64(0)
            .u32(time_scale)
            .u64(self.media_duration)
            .u16(LANGUAGE_UNDETERMINED)
            .u16(0);
        let mdhd = full_box(*b"mdhd", 1, 0, &mdhd.0);
        let one = 1_u32.to_be_bytes();
        let dref = [&one[..], &full_box(*b"url ", 0, 1, &[])].concat();
        let dinf = boxed(*b"dinf", &full_box(*b"dref", 0, 0, &dref));
        let stsd = full_box(*b"stsd", 0, 0, &[&one[..], &entry].concat());
        let stbl = boxed(*b"stbl", &[&stsd, tables].concat());
        let minf = boxed(*b"minf", &[media_header, dinf, stbl].concat());
        let mdia = boxed(*b"mdia", &[mdhd, handler, minf].concat());
        Ok(boxed(
            *b"trak",
            &[header, edit_list(self.edits), mdia].concat(),
        ))
    }

    fn tkhd(&self, id: u32, volume: u16, matrix: [u32; 9], size: (u32, u32)) -> Vec<u8> {
        let tkhd = Fields::default()
            .u64(0)
            .u64(0)
            .u32(id)
            .u32(0)
            .u64(self.duration)
            .u64(0)
            .u16(0) // layer
            .u16(0) // alternate_group
            .u16(volume)
            .u16(0)
            .matrix(matrix)
            .u32(size.0 << 16)
            .u32(size.1 << 16);
        full_box(*b"tkhd", 1, TRACK_ENABLED_IN_MOVIE, &tkhd.0)
    }
}

/// `hdlr`.
fn handler(kind: [u8; 4], name: &[u8]) -> Vec<u8> {
    let hdlr = Fields::default()
        .u32(0)
        .bytes(&kind)
        .bytes(&[0; 12])
        .bytes(name);
    full_box(*b"hdlr", 0, 0, &hdlr.0)
}

/// The matrix that turns the stored picture and moves it back to the origin
/// (14496-12 §8.3.2.3: x' = ax + cy + x0, y' = bx + dy + y0).
fn matrix(track: &VideoTrack) -> [u32; 9] {
    let (width, height) = (track.width << 16, track.height << 16);
    let (turn, origin) = match track.rotation {
        Rotation::None => return IDENTITY_MATRIX,
        Rotation::Clockwise90 => ([0, FIXED_ONE, FIXED_MINUS_ONE, 0], [height, 0]),
        Rotation::Clockwise180 => ([FIXED_MINUS_ONE, 0, 0, FIXED_MINUS_ONE], [width, height]),
        Rotation::Clockwise270 => ([0, FIXED_MINUS_ONE, FIXED_ONE, 0], [0, width]),
    };
    [
        turn[0],
        turn[1],
        0,
        turn[2],
        turn[3],
        0,
        origin[0],
        origin[1],
        FRACTION_ONE,
    ]
}

/// The codec's `VisualSampleEntry`.
fn video_entry(track: &VideoTrack, record: &[u8]) -> Vec<u8> {
    let (kind, config) = match track.codec {
        Codec::H264 => (b"avc3", boxed(*b"avcC", record)),
        Codec::Hevc => (b"hev1", boxed(*b"hvcC", record)),
        Codec::Vvc => (b"vvi1", full_box(*b"vvcC", 0, 0, record)),
        Codec::Av1 => (b"av01", boxed(*b"av1C", record)),
        Codec::Vp9 | Codec::Av2 => (b"vp09", full_box(*b"vpcC", 1, 0, record)),
    };
    let width = u16::try_from(track.width).unwrap_or(u16::MAX);
    let height = u16::try_from(track.height).unwrap_or(u16::MAX);
    let mut name = [0u8; 32];
    let label = b"nanocodec";
    name[0] = label.len() as u8;
    name[1..=label.len()].copy_from_slice(label);
    let mut entry = Fields::default()
        .bytes(&[0; 6])
        .u16(1) // data_reference_index
        .bytes(&[0; 16])
        .u16(width)
        .u16(height)
        .u32(DPI_72)
        .u32(DPI_72)
        .u32(0)
        .u16(1) // frame_count
        .bytes(&name)
        .u16(DEPTH_COLOUR)
        .u16(0xFFFF) // pre_defined -1
        .bytes(&config);
    let colour = track.colour;
    if colour.is_signalled() {
        let (primaries, transfer, matrix) = colour
            .description
            .map_or((2, 2, 2), |d| (d.primaries, d.transfer, d.matrix));
        let nclx = Fields::default()
            .bytes(b"nclx")
            .u16(u16::from(primaries))
            .u16(u16::from(transfer))
            .u16(u16::from(matrix))
            .u8(u8::from(colour.full_range) << 7);
        entry = entry.bytes(&boxed(*b"colr", &nclx.0));
    }
    boxed(*kind, &entry.0)
}

/// The codec's `AudioSampleEntry`.
fn audio_entry(track: &AudioTrack) -> Result<Vec<u8>> {
    let format = AudioFormat::read(track)?;
    let (kind, config) = match track.codec {
        AudioCodec::Aac => (b"mp4a", full_box(*b"esds", 0, 0, &aac_descriptor(track))),
        AudioCodec::Opus => (b"Opus", boxed(*b"dOps", &opus_specific(&track.header))),
    };
    // 16.16, which holds rates up to 65,535 Hz; the header has the real one.
    let rate = u16::try_from(format.sample_rate).unwrap_or(0);
    let entry = Fields::default()
        .bytes(&[0; 6])
        .u16(1) // data_reference_index
        .bytes(&[0; 8])
        .u16(format.channels)
        .u16(SAMPLE_BITS)
        .u32(0)
        .u32(u32::from(rate) << 16)
        .bytes(&config);
    Ok(boxed(*kind, &entry.0))
}

/// The `ES_Descriptor` of an AAC track (14496-14 §5.6).
fn aac_descriptor(track: &AudioTrack) -> Vec<u8> {
    let decoder = Fields::default()
        .u8(OBJECT_TYPE_AAC)
        .u8(STREAM_TYPE_AUDIO)
        .bytes(&[0; 3]) // bufferSizeDB
        .u32(0) // maxBitrate, avgBitrate: unknown
        .u32(0)
        .bytes(&descriptor(DECODER_SPECIFIC_INFO, &track.header));
    let stream = Fields::default()
        .u16(0) // ES_ID, 0 in a file
        .u8(0)
        .bytes(&descriptor(DECODER_CONFIG_DESCRIPTOR, &decoder.0))
        .bytes(&descriptor(SL_CONFIG_DESCRIPTOR, &[SL_PREDEFINED_MP4]));
    descriptor(ES_DESCRIPTOR, &stream.0)
}

/// A descriptor: tag, size in four 7-bit groups (14496-1 §8.3.3), `body`.
fn descriptor(tag: u8, body: &[u8]) -> Vec<u8> {
    let size = body.len();
    let group = |shift: u32| ((size >> shift) & 0x7F) as u8;
    let mut out = vec![
        tag,
        0x80 | group(21),
        0x80 | group(14),
        0x80 | group(7),
        group(0),
    ];
    out.extend_from_slice(body);
    out
}
