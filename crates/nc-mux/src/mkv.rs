//! Matroska and `WebM` output (RFC 9559; `WebM`: the VP9/AV1/Opus subset).
//!
//! Layout of a file ([`MkvFile`]): EBML header; `Segment` (its size patched at
//! the end) holding a `SeekHead` (written last into reserved space), `Info`
//! (1 ms timestamps, `Duration` patched at the end), `Tracks` (a video track
//! and perhaps a sound track, the codec's configuration record as
//! `CodecPrivate`, `DefaultDuration` the nominal frame), one `Cluster` per key
//! frame (or per 30 s, so block times fit their 16 bits), and `Cues` listing
//! the clusters for seeking. Codec IDs: `V_MPEG4/ISO/AVC`,
//! `V_MPEGH/ISO/HEVC`, `V_MPEGI/ISO/VVC`, `V_AV1`, `V_VP9`, `A_AAC`, `A_OPUS`
//! (Matroska codec mappings).
//!
//! A stream in segments ([`start_segment`], [`Clusters`]) is a `Segment` of
//! unknown size without `SeekHead`, `Duration` and `Cues`.

use std::io::{Seek, SeekFrom, Write};

use nc_common::Codec;

use crate::audio::{AudioFormat, OPUS_SAMPLE_RATE};
use crate::ebml::{self, element, float, open, string, uint, uint8, void};
use crate::error::{Result, invalid};
use crate::movie::{AudioCodec, AudioTrack, Movie, Rotation, VideoTrack};
use crate::packet::{AudioPacket, VideoPacket};
use crate::segments::{AudioSample, Group};
use crate::time::{decode_times, rescale};

const EBML: u32 = 0x1A45_DFA3;
const EBML_VERSION: u32 = 0x4286;
const EBML_READ_VERSION: u32 = 0x42F7;
const EBML_MAX_ID_LENGTH: u32 = 0x42F2;
const EBML_MAX_SIZE_LENGTH: u32 = 0x42F3;
const DOC_TYPE: u32 = 0x4282;
const DOC_TYPE_VERSION: u32 = 0x4287;
const DOC_TYPE_READ_VERSION: u32 = 0x4285;
const SEGMENT: u32 = 0x1853_8067;
const SEEK_HEAD: u32 = 0x114D_9B74;
const SEEK: u32 = 0x4DBB;
const SEEK_ID: u32 = 0x53AB;
const SEEK_POSITION: u32 = 0x53AC;
const INFO: u32 = 0x1549_A966;
const TIMESTAMP_SCALE: u32 = 0x2A_D7B1;
const DURATION: u32 = 0x4489;
const MUXING_APP: u32 = 0x4D80;
const WRITING_APP: u32 = 0x5741;
const TRACKS: u32 = 0x1654_AE6B;
const TRACK_ENTRY: u32 = 0xAE;
const TRACK_NUMBER: u32 = 0xD7;
const TRACK_UID: u32 = 0x73C5;
const TRACK_TYPE: u32 = 0x83;
const FLAG_LACING: u32 = 0x9C;
const CODEC_ID: u32 = 0x86;
const CODEC_PRIVATE: u32 = 0x63A2;
const DEFAULT_DURATION: u32 = 0x23_E383;
const CODEC_DELAY: u32 = 0x56AA;
const SEEK_PRE_ROLL: u32 = 0x56BB;
const AUDIO: u32 = 0xE1;
const SAMPLING_FREQUENCY: u32 = 0xB5;
const CHANNELS: u32 = 0x9F;
const VIDEO: u32 = 0xE0;
const PIXEL_WIDTH: u32 = 0xB0;
const PIXEL_HEIGHT: u32 = 0xBA;
const COLOUR: u32 = 0x55B0;
const MATRIX_COEFFICIENTS: u32 = 0x55B1;
const RANGE: u32 = 0x55B9;
const TRANSFER_CHARACTERISTICS: u32 = 0x55BA;
const PRIMARIES: u32 = 0x55BB;
const PROJECTION: u32 = 0x7670;
const PROJECTION_TYPE: u32 = 0x7671;
const PROJECTION_POSE_ROLL: u32 = 0x7675;
const CLUSTER: u32 = 0x1F43_B675;
const TIMESTAMP: u32 = 0xE7;
const SIMPLE_BLOCK: u32 = 0xA3;
const CUES: u32 = 0x1C53_BB6B;
const CUE_POINT: u32 = 0xBB;
const CUE_TIME: u32 = 0xB3;
const CUE_TRACK_POSITIONS: u32 = 0xB7;
const CUE_TRACK: u32 = 0xF7;
const CUE_CLUSTER_POSITION: u32 = 0xF1;

/// Nanoseconds per timestamp tick: 1 ms, the Matroska default.
const NANOS_PER_TICK: u64 = 1_000_000;
const NANOS_PER_SECOND: u64 = 1_000_000_000;
/// Timestamp ticks per second.
const TICKS_PER_SECOND: u32 = 1000;
/// `TrackType` video and audio.
const TRACK_TYPE_VIDEO: u64 = 1;
const TRACK_TYPE_AUDIO: u64 = 2;
/// The track numbers.
const VIDEO_TRACK: u8 = 1;
const AUDIO_TRACK: u8 = 2;
/// The marker bit of a one-byte variable-size integer, as a `SimpleBlock`
/// writes its track number.
const VINT_MARKER: u8 = 0x80;
/// `SimpleBlock` flags of a key frame and of one that may be left out.
const KEYFRAME_FLAG: u8 = 0x80;
const DISCARDABLE_FLAG: u8 = 0x01;
/// A cluster ends before a block would sit this far (ms) past its start:
/// block times are signed 16-bit offsets. (A block further before the start than
/// those reach, after a gap in capture, opens one too.)
const MAX_CLUSTER_SPAN_MS: i64 = 30_000;
/// Bytes reserved after the segment start for the `SeekHead` (three
/// entries take 68).
const SEEK_HEAD_SPACE: usize = 100;
/// `Range` values (RFC 9559 §5.1.4.1.28.40): broadcast, full.
const RANGE_LIMITED: u64 = 1;
const RANGE_FULL: u64 = 2;
/// What an Opus decoder needs before a place to seek to (`WebM` guidelines).
const OPUS_SEEK_PRE_ROLL_NS: u64 = 80_000_000;

/// The EBML header.
fn ebml_header(webm: bool) -> Vec<u8> {
    let doc_type = if webm { "webm" } else { "matroska" };
    let header = [
        uint(EBML_VERSION, 1),
        uint(EBML_READ_VERSION, 1),
        uint(EBML_MAX_ID_LENGTH, 4),
        uint(EBML_MAX_SIZE_LENGTH, 8),
        string(DOC_TYPE, doc_type),
        uint(DOC_TYPE_VERSION, 4),
        uint(DOC_TYPE_READ_VERSION, 2),
    ]
    .concat();
    element(EBML, &header)
}

/// `Info`, with room for the `Duration` if `timed`: also where in it the
/// duration's 8 bytes are.
fn info(timed: bool) -> (Vec<u8>, usize) {
    let app = format!("nanocodec {}", env!("CARGO_PKG_VERSION"));
    let mut info = uint(TIMESTAMP_SCALE, NANOS_PER_TICK);
    let duration_offset = info.len() + 3; // DURATION ID (2) and size (1)
    if timed {
        info.extend(float(DURATION, 0.));
    }
    info.extend(string(MUXING_APP, &app));
    info.extend(string(WRITING_APP, &app));
    // INFO's ID (4) and its size (1 byte: the body is short).
    (element(INFO, &info), 5 + duration_offset)
}

/// `Tracks`.
fn tracks(movie: &Movie, record: &[u8]) -> Result<Vec<u8>> {
    let mut entries = video_entry(&movie.video, record);
    if let Some(audio) = &movie.audio {
        entries.extend(audio_entry(audio)?);
    }
    Ok(element(TRACKS, &entries))
}

fn track_head(number: u8, kind: u64, codec_id: &str) -> Vec<u8> {
    [
        uint(TRACK_NUMBER, u64::from(number)),
        uint(TRACK_UID, u64::from(number)),
        uint(TRACK_TYPE, kind),
        uint(FLAG_LACING, 0),
        string(CODEC_ID, codec_id),
    ]
    .concat()
}

fn video_entry(track: &VideoTrack, record: &[u8]) -> Vec<u8> {
    let codec_id = match track.codec {
        Codec::H264 => "V_MPEG4/ISO/AVC",
        Codec::Hevc => "V_MPEGH/ISO/HEVC",
        Codec::Vvc => "V_MPEGI/ISO/VVC",
        Codec::Av1 => "V_AV1",
        Codec::Vp9 | Codec::Av2 => "V_VP9",
    };
    let mut video = [
        uint(PIXEL_WIDTH, u64::from(track.width)),
        uint(PIXEL_HEIGHT, u64::from(track.height)),
    ]
    .concat();
    if track.colour.is_signalled() {
        let mut colour = uint(
            RANGE,
            if track.colour.full_range {
                RANGE_FULL
            } else {
                RANGE_LIMITED
            },
        );
        if let Some(d) = track.colour.description {
            colour.extend(uint(MATRIX_COEFFICIENTS, u64::from(d.matrix)));
            colour.extend(uint(TRANSFER_CHARACTERISTICS, u64::from(d.transfer)));
            colour.extend(uint(PRIMARIES, u64::from(d.primaries)));
        }
        video.extend(element(COLOUR, &colour));
    }
    video.extend(projection(track.rotation));
    let frame_ns =
        u64::from(track.frame_rate.den) * NANOS_PER_SECOND / u64::from(track.frame_rate.num.max(1));
    let mut entry = track_head(VIDEO_TRACK, TRACK_TYPE_VIDEO, codec_id);
    if track.codec != Codec::Vp9 {
        entry.extend(element(CODEC_PRIVATE, record));
    }
    entry.extend(uint(DEFAULT_DURATION, frame_ns));
    entry.extend(element(VIDEO, &video));
    element(TRACK_ENTRY, &entry)
}

/// `Projection` of a turned picture: rectangular, rolled counter-clockwise by
/// `ProjectionPoseRoll` degrees, -180 to 180 (RFC 9559 §5.1.4.1.28.45).
fn projection(rotation: Rotation) -> Vec<u8> {
    let roll = match rotation {
        Rotation::None => return Vec::new(),
        Rotation::Clockwise90 => -90.,
        Rotation::Clockwise180 => 180.,
        Rotation::Clockwise270 => 90.,
    };
    let fields = [uint(PROJECTION_TYPE, 0), float(PROJECTION_POSE_ROLL, roll)].concat();
    element(PROJECTION, &fields)
}

fn audio_entry(track: &AudioTrack) -> Result<Vec<u8>> {
    let format = AudioFormat::read(track)?;
    let codec_id = match track.codec {
        AudioCodec::Aac => "A_AAC",
        AudioCodec::Opus => "A_OPUS",
    };
    let mut entry = track_head(AUDIO_TRACK, TRACK_TYPE_AUDIO, codec_id);
    entry.extend(element(CODEC_PRIVATE, &track.header));
    if track.codec == AudioCodec::Opus {
        let delay = u64::from(format.pre_skip) * NANOS_PER_SECOND / u64::from(OPUS_SAMPLE_RATE);
        entry.extend(uint(CODEC_DELAY, delay));
        entry.extend(uint(SEEK_PRE_ROLL, OPUS_SEEK_PRE_ROLL_NS));
    }
    let audio = [
        float(SAMPLING_FREQUENCY, f64::from(format.sample_rate)),
        uint(CHANNELS, u64::from(format.channels)),
    ]
    .concat();
    entry.extend(element(AUDIO, &audio));
    Ok(element(TRACK_ENTRY, &entry))
}

/// Everything before the first cluster of a stream that never ends.
pub(crate) fn start_segment(movie: &Movie, record: &[u8], webm: bool) -> Result<Vec<u8>> {
    let mut out = ebml_header(webm);
    out.extend(ebml::open_unknown(SEGMENT));
    out.extend(info(false).0);
    out.extend(tracks(movie, record)?);
    Ok(out)
}

/// Counts one track's times in ms from the beginning of the movie.
#[derive(Debug, Clone, Copy)]
struct Clock {
    /// The caller's time of the beginning, and its units per second.
    origin: i64,
    scale: u32,
}

impl Clock {
    fn millis(self, time: i64) -> i64 {
        rescale(time - self.origin, self.scale, TICKS_PER_SECOND)
    }
}

/// A run of blocks.
#[derive(Debug)]
struct Cluster {
    /// Its time (ms), which the blocks' times count from.
    start: u64,
    blocks: Vec<u8>,
    /// It begins with a picture, so it can be a place to seek to.
    picture: bool,
}

impl Cluster {
    fn write(&self) -> Vec<u8> {
        let mut body = uint(TIMESTAMP, self.start);
        body.extend_from_slice(&self.blocks);
        element(CLUSTER, &body)
    }
}

/// One frame of either track.
struct Block<'a> {
    track: u8,
    /// When it is shown.
    ms: u64,
    flags: u8,
    data: &'a [u8],
}

/// Gathers blocks into clusters.
#[derive(Debug)]
pub(crate) struct Clusters {
    video: Clock,
    audio: Option<Clock>,
    open: Option<Cluster>,
}

impl Clusters {
    /// Of a stream whose first picture is shown at `first_pts`.
    pub(crate) fn new(movie: &Movie, first_pts: i64) -> Result<Self> {
        let origin = movie.start.unwrap_or(first_pts);
        if origin > first_pts {
            return Err(invalid(
                "Matroska has no edit list: it cannot begin after its first picture",
            ));
        }
        let video = Clock {
            origin,
            scale: movie.video.time_scale,
        };
        let audio = movie.audio.as_ref().map(|track| -> Result<Clock> {
            // Block times include the decoder's delay (`CodecDelay`).
            let delay = i64::from(AudioFormat::read(track)?.pre_skip);
            let origin = rescale(origin, video.scale, track.time_scale);
            Ok(Clock {
                origin: origin - rescale(delay, OPUS_SAMPLE_RATE, track.time_scale),
                scale: track.time_scale,
            })
        });
        Ok(Self {
            video,
            audio: audio.transpose()?,
            open: None,
        })
    }

    /// Add a picture; the cluster it ends, if any.
    fn picture(&mut self, data: &[u8], pts: i64, flags: u8) -> Result<Option<Cluster>> {
        let ms = u64::try_from(self.video.millis(pts))
            .map_err(|_| invalid("a picture shown before the first"))?;
        Ok(self.add(&Block {
            track: VIDEO_TRACK,
            ms,
            flags,
            data,
        }))
    }

    /// Add sound; the cluster it ends, if any. Sound from before the first
    /// picture is left out: a timestamp cannot be negative.
    fn sound(&mut self, data: &[u8], pts: i64) -> Option<Cluster> {
        let ms = u64::try_from(self.audio?.millis(pts)).ok()?;
        self.add(&Block {
            track: AUDIO_TRACK,
            ms,
            flags: KEYFRAME_FLAG,
            data,
        })
    }

    fn add(&mut self, block: &Block<'_>) -> Option<Cluster> {
        let picture = block.track == VIDEO_TRACK;
        let key = picture && block.flags & KEYFRAME_FLAG != 0;
        let fits = |start: u64| {
            // Signed: a B frame is stored after the picture shown after it.
            let relative = i16::try_from(block.ms.cast_signed() - start.cast_signed()).ok()?;
            (i64::from(relative) < MAX_CLUSTER_SPAN_MS).then_some(relative)
        };
        let open = self.open.as_ref().filter(|_| !key);
        let (relative, closed) = if let Some(relative) = open.and_then(|c| fits(c.start)) {
            (relative, None)
        } else {
            let next = Cluster {
                start: block.ms,
                blocks: Vec::new(),
                picture,
            };
            (0, self.open.replace(next))
        };
        let mut body = vec![VINT_MARKER | block.track];
        body.extend_from_slice(&relative.to_be_bytes());
        body.push(block.flags);
        body.extend_from_slice(block.data);
        if let Some(cluster) = &mut self.open {
            cluster.blocks.extend(element(SIMPLE_BLOCK, &body));
        }
        closed
    }

    /// `group` as clusters, its sound between the pictures.
    pub(crate) fn group(&mut self, group: &Group) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut put = |cluster: Option<Cluster>| {
            if let Some(cluster) = cluster {
                out.extend(cluster.write());
            }
        };
        let decode = decode_times(group.video.iter().map(|s| (s.pts, s.dts)));
        let mut sound = group.audio.iter().peekable();
        for (index, (sample, at)) in group.video.iter().zip(decode).enumerate() {
            let at = self.video.millis(at);
            let audio = self.audio;
            let due = |a: &&AudioSample| audio.is_some_and(|clock| clock.millis(a.pts) <= at);
            // After the key, which begins the cluster.
            while index > 0
                && let Some(sample) = sound.next_if(due)
            {
                put(self.sound(&sample.data, sample.pts));
            }
            let flags = block_flags(sample.key, sample.droppable);
            put(self.picture(&sample.data, sample.pts, flags)?);
        }
        for sample in sound {
            put(self.sound(&sample.data, sample.pts));
        }
        put(self.open.take());
        Ok(out)
    }
}

fn block_flags(key: bool, droppable: bool) -> u8 {
    (if key { KEYFRAME_FLAG } else { 0 }) | (if droppable { DISCARDABLE_FLAG } else { 0 })
}

/// A Matroska or `WebM` file being written to `out`.
pub(crate) struct MkvFile<W: Write + Seek> {
    out: W,
    webm: bool,
    /// File offset of the segment's payload (positions count from here).
    segment_start: u64,
    /// Where the `Duration` value's 8 bytes are.
    duration_at: u64,
    /// Segment positions of `Info` and `Tracks`.
    info_position: u64,
    tracks_position: u64,
    /// Started once the first key frame gave the codec configuration.
    clusters: Option<Clusters>,
    /// Sound that came before that.
    early: Vec<AudioSample>,
    /// Each seekable cluster's time and segment position (cues).
    cues: Vec<(u64, u64)>,
    /// When the last sound ends, in the caller's time.
    audio_end: Option<i64>,
}

impl<W: Write + Seek> MkvFile<W> {
    pub(crate) fn new(out: W, webm: bool) -> Self {
        Self {
            out,
            webm,
            segment_start: 0,
            duration_at: 0,
            info_position: 0,
            tracks_position: 0,
            clusters: None,
            early: Vec::new(),
            cues: Vec::new(),
            audio_end: None,
        }
    }

    fn position(&mut self) -> Result<u64> {
        Ok(self.out.stream_position()?)
    }

    /// The EBML header, segment start, reserved `SeekHead` space, `Info` and
    /// `Tracks`.
    fn start(&mut self, movie: &Movie, record: &[u8]) -> Result<()> {
        let tracks = tracks(movie, record)?;
        self.out.write_all(&ebml_header(self.webm))?;
        self.out.write_all(&open(SEGMENT))?;
        self.segment_start = self.position()?;
        self.out.write_all(&void(SEEK_HEAD_SPACE))?;

        self.info_position = self.position()? - self.segment_start;
        let (info, duration_offset) = info(true);
        self.duration_at = self.position()? + duration_offset as u64;
        self.out.write_all(&info)?;

        self.tracks_position = self.position()? - self.segment_start;
        self.out.write_all(&tracks)?;
        Ok(())
    }

    /// Append `data`, the container form of `packet`.
    pub(crate) fn write_video(
        &mut self,
        movie: &Movie,
        record: &[u8],
        packet: &VideoPacket<'_>,
        data: &[u8],
    ) -> Result<()> {
        let first = self.clusters.is_none();
        if first {
            let clusters = Clusters::new(movie, packet.pts)?;
            self.start(movie, record)?;
            self.clusters = Some(clusters);
        }
        let flags = block_flags(packet.key, packet.droppable);
        if let Some(clusters) = &mut self.clusters {
            let closed = clusters.picture(data, packet.pts, flags)?;
            self.write_cluster(closed)?;
        }
        if first {
            for sample in std::mem::take(&mut self.early) {
                self.append_sound(&sample.data, sample.pts)?;
            }
        }
        Ok(())
    }

    pub(crate) fn write_audio(&mut self, packet: &AudioPacket<'_>) -> Result<()> {
        self.audio_end = Some(packet.pts + i64::from(packet.duration));
        if self.clusters.is_some() {
            return self.append_sound(packet.data, packet.pts);
        }
        self.early.push(AudioSample {
            data: packet.data.to_vec(),
            pts: packet.pts,
            duration: packet.duration,
        });
        Ok(())
    }

    fn append_sound(&mut self, data: &[u8], pts: i64) -> Result<()> {
        let closed = self.clusters.as_mut().and_then(|c| c.sound(data, pts));
        self.write_cluster(closed)
    }

    /// Write a finished cluster, noting it for the cues.
    fn write_cluster(&mut self, cluster: Option<Cluster>) -> Result<()> {
        if let Some(cluster) = cluster {
            let position = self.position()? - self.segment_start;
            self.out.write_all(&cluster.write())?;
            if cluster.picture {
                self.cues.push((cluster.start, position));
            }
        }
        Ok(())
    }

    /// Write the cues and complete the segment size, duration and seek
    /// head; the last picture shows until `end_pts`.
    pub(crate) fn finish(mut self, end_pts: i64) -> Result<W> {
        let Some(mut clusters) = self.clusters.take() else {
            return Err(invalid("no frames were coded"));
        };
        self.write_cluster(clusters.open.take())?;
        let cues_position = self.position()? - self.segment_start;
        // In time order, which a cluster after a gap may not be stored in.
        self.cues.sort_unstable();
        self.out.write_all(&cues(&self.cues))?;
        let end = self.position()?;

        let mut seek_head = seek_head(&[
            (INFO, self.info_position),
            (TRACKS, self.tracks_position),
            (CUES, cues_position),
        ]);
        seek_head.extend(void(SEEK_HEAD_SPACE - seek_head.len()));
        self.out.seek(SeekFrom::Start(self.segment_start))?;
        self.out.write_all(&seek_head)?;

        let sound = clusters.audio.zip(self.audio_end);
        let sound = sound.map_or(0, |(clock, end)| clock.millis(end));
        let duration_ms = clusters.video.millis(end_pts).max(sound).max(0) as f64;
        self.out.seek(SeekFrom::Start(self.duration_at))?;
        self.out.write_all(&duration_ms.to_be_bytes())?;

        self.out.seek(SeekFrom::Start(self.segment_start - 8))?;
        self.out.write_all(&ebml::vint8(end - self.segment_start))?;
        self.out.seek(SeekFrom::Start(end))?;
        self.out.flush()?;
        Ok(self.out)
    }
}

/// `Cues`: each cluster's time and position.
fn cues(clusters: &[(u64, u64)]) -> Vec<u8> {
    let points: Vec<u8> = clusters
        .iter()
        .flat_map(|&(time, position)| {
            let positions = [
                uint(CUE_TRACK, u64::from(VIDEO_TRACK)),
                uint(CUE_CLUSTER_POSITION, position),
            ]
            .concat();
            element(
                CUE_POINT,
                &[
                    uint(CUE_TIME, time),
                    element(CUE_TRACK_POSITIONS, &positions),
                ]
                .concat(),
            )
        })
        .collect();
    element(CUES, &points)
}

/// `SeekHead`: where each element is.
fn seek_head(elements: &[(u32, u64)]) -> Vec<u8> {
    let seeks: Vec<u8> = elements
        .iter()
        .flat_map(|&(id, position)| {
            element(
                SEEK,
                &[
                    element(SEEK_ID, &id.to_be_bytes()),
                    uint8(SEEK_POSITION, position),
                ]
                .concat(),
            )
        })
        .collect();
    element(SEEK_HEAD, &seeks)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use nc_common::FrameRate;

    use super::*;
    use crate::audio::tests::OPUS_HEADER;
    use crate::{Container, FileWriter};

    const KEY: &[u8] = &[0x82, 0x49];
    const INTER: &[u8] = &[0x86, 0x00];

    fn vp9() -> Movie {
        let rate = FrameRate { num: 30, den: 1 };
        Movie::new(VideoTrack::new(Codec::Vp9, 64, 48, rate, 30))
    }

    fn writer(movie: Movie) -> FileWriter<Cursor<Vec<u8>>> {
        FileWriter::new(Cursor::new(Vec::new()), Container::WebM, movie).unwrap()
    }

    /// A `WebM` file with a key at the first time and other pictures at the rest.
    fn file(times: &[i64], end: i64) -> Vec<u8> {
        let mut writer = writer(vp9());
        for (index, &pts) in times.iter().enumerate() {
            let data = if index == 0 { KEY } else { INTER };
            writer
                .write_video(&VideoPacket::new(data, pts, index == 0))
                .unwrap();
        }
        writer.finish(end).unwrap().into_inner()
    }

    fn duration(bytes: &[u8]) -> f64 {
        let id = [0x44, 0x89, 0x88];
        let at = bytes.windows(3).position(|w| w == id).unwrap() + 3;
        f64::from_be_bytes(bytes[at..at + 8].try_into().unwrap())
    }

    /// A key at 0, then across a gap of 40 s the picture after it, stored first, and
    /// the one before it: neither block time reaches the other's cluster.
    #[test]
    fn pictures_across_a_long_gap_get_clusters_of_their_own() {
        let bytes = file(&[0, 1202, 1, 1203], 1204);
        let clusters: Vec<&[u8]> = bytes
            .windows(4)
            .enumerate()
            .filter(|(_, id)| *id == CLUSTER.to_be_bytes())
            .map(|(at, _)| &bytes[at..])
            .collect();
        let timestamps = [0, 40_067, 33, 40_100].map(|ms| uint(TIMESTAMP, ms));
        assert_eq!(clusters.len(), timestamps.len());
        for (cluster, timestamp) in clusters.iter().zip(&timestamps) {
            // After the ID (four bytes) and the size (at most eight).
            let mut head = cluster[4..16].windows(timestamp.len());
            assert!(head.any(|bytes| bytes == timestamp), "{timestamp:?}");
        }
        let cue_times = [0, 33, 40_067, 40_100].map(|ms| uint(CUE_TIME, ms));
        let places = cue_times.map(|cue| bytes.windows(cue.len()).rposition(|w| w == cue).unwrap());
        assert!(places.is_sorted(), "{places:?}");
    }

    #[test]
    fn one_picture_lasts_one_interval() {
        let duration = duration(&file(&[0], 1));
        assert!((duration - 33.).abs() < 1., "{duration}");
    }

    #[test]
    fn held_frames_keep_their_time_and_the_duration_covers_the_input() {
        // Frames 1 and 2 were held: frame 3 follows at 100 ms.
        let bytes = file(&[0, 3], 30);
        // The second block (track 1, +100 ms, not key, its two bytes).
        assert!(
            bytes
                .windows(6)
                .any(|w| w == [0x81, 0x00, 100, 0x00, 0x86, 0x00])
        );
        assert!((duration(&bytes) - 1000.).abs() < 1e-9);
        let segment = SEGMENT.to_be_bytes();
        let segment_start = bytes.windows(4).position(|w| w == segment).unwrap() + 12;
        let size = u64::from_be_bytes(bytes[segment_start - 8..segment_start].try_into().unwrap());
        assert_eq!(
            size & 0x00FF_FFFF_FFFF_FFFF,
            (bytes.len() - segment_start) as u64
        );
    }

    #[test]
    fn sound_before_the_first_key_waits_and_droppable_blocks_are_marked() {
        let mut writer = writer(Movie {
            audio: Some(AudioTrack {
                codec: AudioCodec::Opus,
                header: OPUS_HEADER.to_vec(),
                time_scale: 48_000,
            }),
            ..vp9()
        });
        // The first with the pre-skip, which `CodecDelay` takes back.
        for (data, pts) in [([0xFC, 1], -312), ([0xFC, 2], 648)] {
            writer
                .write_audio(&AudioPacket {
                    data: &data,
                    pts,
                    duration: 960,
                })
                .unwrap();
        }
        writer.write_video(&VideoPacket::new(KEY, 0, true)).unwrap();
        let packet = VideoPacket {
            droppable: true,
            ..VideoPacket::new(INTER, 1, false)
        };
        writer.write_video(&packet).unwrap();
        let bytes = writer.finish(2).unwrap().into_inner();
        let blocks = [
            [0x81, 0, 0, 0x80, 0x82, 0x49],
            [0x82, 0, 0, 0x80, 0xFC, 1],
            [0x82, 0, 20, 0x80, 0xFC, 2],
            [0x81, 0, 33, 0x01, 0x86, 0],
        ];
        let places = blocks.map(|block| bytes.windows(6).position(|w| w == block).unwrap());
        assert!(places.is_sorted(), "{places:?}");
    }

    #[test]
    fn a_beginning_between_keys_is_refused() {
        let mut writer = writer(Movie {
            start: Some(1),
            ..vp9()
        });
        assert!(writer.write_video(&VideoPacket::new(KEY, 0, true)).is_err());
    }
}
