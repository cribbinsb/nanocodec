//! A whole MP4 file.
//!
//! Layout: `ftyp`, one `mdat` (64-bit size, patched at the end) holding the
//! samples as they come, then `moov` with a video track, and a sound track if
//! sound was written, whose sample tables give every sample's duration
//! (`stts`: a held frame lengthens the one before it), composition offset
//! (`ctts`, where a sample is not shown when it is decoded: B frames), key
//! samples (`stss`, for seeking), droppable samples (`sdtp`, where any is
//! marked), sizes (`stsz`) and offsets (`co64`, one sample per chunk). Each
//! track's time scale is the caller's. The edit lists (`elst`) take back the
//! delay of the composition offsets, begin a clip between two keys, and put
//! the sound where it belongs.

use std::io::{Seek, SeekFrom, Write};

use nc_common::Codec;

use super::Dependency;
use super::boxes::{Fields, boxed, duration, file_type, full_box, run_lengths};
use super::track::{Edit, Media, TrackBox, movie_header, movie_time_scale};
use crate::error::{Result, invalid};
use crate::movie::Movie;
use crate::packet::{AudioPacket, VideoPacket};
use crate::time::{decode_times, rescale};

/// Bytes of the `mdat` header before its 64-bit size.
const MDAT_SIZE_AT: u64 = 8;

/// One written sample.
struct Sample {
    offset: u64,
    size: u32,
    pts: i64,
    dts: Option<i64>,
    dependency: Dependency,
}

/// An MP4 file being written to `out`.
pub(crate) struct Mp4File<W: Write + Seek> {
    out: W,
    /// Where the `mdat` box starts, once it does.
    mdat_at: Option<u64>,
    video: Vec<Sample>,
    audio: Vec<Sample>,
    /// When the last sound ends.
    audio_end: i64,
}

impl<W: Write + Seek> Mp4File<W> {
    pub(crate) fn new(out: W) -> Self {
        Self {
            out,
            mdat_at: None,
            video: Vec::new(),
            audio: Vec::new(),
            audio_end: 0,
        }
    }

    /// Append `data`, the container form of `packet`.
    pub(crate) fn write_video(
        &mut self,
        codec: Codec,
        packet: &VideoPacket<'_>,
        data: &[u8],
    ) -> Result<()> {
        let (offset, size) = self.append(codec, data)?;
        self.video.push(Sample {
            offset,
            size,
            pts: packet.pts,
            dts: packet.dts,
            dependency: Dependency {
                key: packet.key,
                droppable: packet.droppable,
            },
        });
        Ok(())
    }

    pub(crate) fn write_audio(&mut self, codec: Codec, packet: &AudioPacket<'_>) -> Result<()> {
        let (offset, size) = self.append(codec, packet.data)?;
        self.audio_end = packet.pts + i64::from(packet.duration);
        self.audio.push(Sample {
            offset,
            size,
            pts: packet.pts,
            dts: None,
            dependency: Dependency::SOUND,
        });
        Ok(())
    }

    /// Write one sample, after `ftyp` and the `mdat` header if it is the
    /// first: where it is, and its size.
    fn append(&mut self, codec: Codec, data: &[u8]) -> Result<(u64, u32)> {
        let size = u32::try_from(data.len()).map_err(|_| invalid("sample too large"))?;
        if self.mdat_at.is_none() {
            self.out.write_all(&file_type(codec == Codec::Av1))?;
            self.mdat_at = Some(self.out.stream_position()?);
            self.out
                .write_all(&Fields::default().u32(1).bytes(b"mdat").u64(0).0)?;
        }
        let offset = self.out.stream_position()?;
        self.out.write_all(data)?;
        Ok((offset, size))
    }

    /// Complete `mdat` and write `moov`; the last picture shows until
    /// `end_pts`.
    pub(crate) fn finish(mut self, movie: &Movie, record: &[u8], end_pts: i64) -> Result<W> {
        let moov = self.moov(movie, record, end_pts)?;
        let mdat_at = self
            .mdat_at
            .ok_or_else(|| invalid("no frames were coded"))?;
        let end = self.out.stream_position()?;
        self.out.seek(SeekFrom::Start(mdat_at + MDAT_SIZE_AT))?;
        self.out.write_all(&(end - mdat_at).to_be_bytes())?;
        self.out.seek(SeekFrom::Start(end))?;
        self.out.write_all(&moov)?;
        self.out.flush()?;
        Ok(self.out)
    }

    fn moov(&self, movie: &Movie, record: &[u8], end_pts: i64) -> Result<Vec<u8>> {
        let track = &movie.video;
        let first = self.video.first();
        let first = first.ok_or_else(|| invalid("no frames were coded"))?;
        let origin = movie.start.unwrap_or(first.pts);
        let scale = movie_time_scale(movie);
        let video = Timeline::new(&self.video, end_pts, origin);
        if video.end <= origin {
            return Err(invalid("nothing is shown: the end is not after the start"));
        }
        let mut length = video.shown(track.time_scale, scale);
        let edits = video.edits(track.time_scale, scale);
        let mut traks = TrackBox {
            media: Media::Video(track, record),
            duration: length,
            media_duration: video.media_duration(),
            edits: &edits,
        }
        .write(&video.tables(&self.video, stss(&self.video))?)?;
        if let Some(track) = &movie.audio {
            let origin = rescale(origin, movie.video.time_scale, track.time_scale);
            // Sound that ends before the pictures begin is never heard.
            if self.audio_end > origin && !self.audio.is_empty() {
                let audio = Timeline::new(&self.audio, self.audio_end, origin);
                let duration = audio.shown(track.time_scale, scale);
                let edits = audio.edits(track.time_scale, scale);
                length = length.max(duration);
                traks.extend(
                    TrackBox {
                        media: Media::Audio(track),
                        duration,
                        media_duration: audio.media_duration(),
                        edits: &edits,
                    }
                    .write(&audio.tables(&self.audio, Vec::new())?)?,
                );
            }
        }
        Ok(boxed(
            *b"moov",
            &[movie_header(movie, length), traks].concat(),
        ))
    }
}

/// When a track's samples are decoded and shown. All times are the caller's,
/// in the track's time scale; the media's own begin with the first decoding.
struct Timeline {
    /// When each sample is decoded.
    decode: Vec<i64>,
    /// How much later than the caller's times the samples are shown, so that
    /// none is shown before it is decoded; the edit list takes it back.
    delay: i64,
    /// The first and the last time a sample is shown, and when the last ends.
    first: i64,
    last: i64,
    end: i64,
    /// Where the movie begins.
    origin: i64,
}

impl Timeline {
    /// Of at least one sample; the last lasts until `end`.
    fn new(samples: &[Sample], end: i64, origin: i64) -> Self {
        let decode = decode_times(samples.iter().map(|s| (s.pts, s.dts)));
        let shown = || samples.iter().map(|s| s.pts);
        let late = decode.iter().zip(shown()).map(|(&at, pts)| at - pts);
        let last = shown().max().unwrap_or(origin);
        Self {
            delay: late.max().unwrap_or(0).max(0),
            first: shown().min().unwrap_or(origin),
            last,
            end: end.max(last),
            origin,
            decode,
        }
    }

    /// How long the last sample lasts.
    fn last_duration(&self) -> i64 {
        self.end - self.last
    }

    /// How long all samples last, in the track's time scale.
    fn media_duration(&self) -> u64 {
        let decoded = self.decode.last().zip(self.decode.first());
        let decoded = decoded.map_or(0, |(last, first)| last - first);
        (decoded + self.last_duration()).max(0).cast_unsigned()
    }

    /// `from` (this track's scale) to its end, in the movie's scale.
    fn until_end(&self, from: i64, track: u32, movie: u32) -> u64 {
        rescale(self.end - from, track, movie)
            .max(0)
            .cast_unsigned()
    }

    /// How long the movie shows the track, from its own beginning.
    fn shown(&self, track: u32, movie: u32) -> u64 {
        self.until_end(self.origin, track, movie)
    }

    /// The edit list: nothing until the track's first sample if the movie
    /// begins before it, then the media from where the movie is.
    fn edits(&self, track: u32, movie: u32) -> Vec<Edit> {
        let from = self.origin.max(self.first);
        let media_time = from - self.decode[0] + self.delay;
        let show = Edit::show(media_time, self.until_end(from, track, movie));
        if self.first > self.origin {
            let wait = self.shown(track, movie) - show.duration;
            vec![Edit::empty(wait), show]
        } else {
            vec![show]
        }
    }

    /// The sample tables after `stsd`, with `keys` the `stss`; without one every
    /// sample is a key.
    fn tables(&self, samples: &[Sample], keys: Vec<u8>) -> Result<Vec<u8>> {
        Ok([
            self.stts()?,
            self.ctts(samples)?,
            keys,
            sdtp(samples),
            full_box(
                *b"stsc",
                0,
                0,
                &Fields::default().u32(1).u32(1).u32(1).u32(1).0,
            ),
            stsz(samples),
            co64(samples),
        ]
        .concat())
    }

    /// `stts`: run-length coded sample durations.
    fn stts(&self) -> Result<Vec<u8>> {
        let gaps = self.decode.windows(2).map(|pair| pair[1] - pair[0]);
        let durations = gaps.chain([self.last_duration()]).map(duration);
        Ok(full_box(*b"stts", 0, 0, &run_lengths(durations)?))
    }

    /// `ctts`: run-length coded times from each sample's decoding to its
    /// showing. Nothing where every sample is shown when it is decoded.
    fn ctts(&self, samples: &[Sample]) -> Result<Vec<u8>> {
        let offsets = self.decode.iter().zip(samples);
        let offsets = offsets.map(|(&at, sample)| sample.pts + self.delay - at);
        if offsets.clone().all(|offset| offset == 0) {
            return Ok(Vec::new());
        }
        let offsets = offsets.map(|o| u32::try_from(o).map_err(|_| invalid("composition offset")));
        Ok(full_box(*b"ctts", 0, 0, &run_lengths(offsets)?))
    }
}

/// `stss`: the key samples (1-based).
fn stss(samples: &[Sample]) -> Vec<u8> {
    let keys: Vec<u32> = (1..)
        .zip(samples)
        .filter(|(_, s)| s.dependency.key)
        .map(|(n, _)| n)
        .collect();
    let count = Fields::default().u32(keys.len() as u32);
    let body = keys.iter().fold(count, |f, &n| f.u32(n));
    full_box(*b"stss", 0, 0, &body.0)
}

/// `sdtp`, where the caller marked a droppable sample.
fn sdtp(samples: &[Sample]) -> Vec<u8> {
    if !samples.iter().any(|s| s.dependency.droppable) {
        return Vec::new();
    }
    let body: Vec<u8> = samples.iter().map(|s| s.dependency.byte()).collect();
    full_box(*b"sdtp", 0, 0, &body)
}

fn stsz(samples: &[Sample]) -> Vec<u8> {
    let count = Fields::default().u32(0).u32(samples.len() as u32);
    let body = samples.iter().fold(count, |f, s| f.u32(s.size));
    full_box(*b"stsz", 0, 0, &body.0)
}

fn co64(samples: &[Sample]) -> Vec<u8> {
    let count = Fields::default().u32(samples.len() as u32);
    let body = samples.iter().fold(count, |f, s| f.u64(s.offset));
    full_box(*b"co64", 0, 0, &body.0)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use nc_common::FrameRate;

    use super::super::track::FIXED_ONE;
    use super::*;
    use crate::audio::tests::OPUS_HEADER;
    use crate::{AudioCodec, AudioTrack, Container, FileWriter, VideoTrack};

    const KEY: &[u8] = &[0x82, 0x49];
    const INTER: &[u8] = &[0x86, 0x00];

    fn vp9() -> Movie {
        let rate = FrameRate { num: 30, den: 1 };
        Movie::new(VideoTrack::new(Codec::Vp9, 64, 48, rate, 30))
    }

    /// The file of `movie` with a key at the first time and other pictures at the rest.
    fn file(movie: Movie, times: &[i64], end: i64) -> Vec<u8> {
        let out = Cursor::new(Vec::new());
        let mut writer = FileWriter::new(out, Container::Mp4, movie).unwrap();
        for (index, &pts) in times.iter().enumerate() {
            let data = if index == 0 { KEY } else { INTER };
            writer
                .write_video(&VideoPacket::new(data, pts, index == 0))
                .unwrap();
        }
        writer.finish(end).unwrap().into_inner()
    }

    /// Whether the box `kind` begins with `entries` after its size, kind, version and flags.
    fn holds(bytes: &[u8], kind: [u8; 4], entries: &[u32]) -> bool {
        let expected: Vec<u8> = entries.iter().flat_map(|v| v.to_be_bytes()).collect();
        let mut places = bytes.windows(4).enumerate().filter(|(_, w)| *w == kind);
        places.any(|(at, _)| bytes[at + 8..].starts_with(&expected))
    }

    fn has(bytes: &[u8], kind: [u8; 4]) -> bool {
        bytes.windows(4).any(|w| w == kind)
    }

    #[test]
    fn held_frames_lengthen_the_sample_before_them() {
        let bytes = file(vp9(), &[0, 3], 4);
        // Two runs, a 3-frame sample then a 1-frame sample.
        assert!(holds(&bytes, *b"stts", &[2, 1, 3, 1, 1]));
        // mdat holds both samples and its 64-bit size covers them.
        let mdat = bytes.windows(4).position(|w| w == b"mdat").unwrap() - 4;
        let size = u64::from_be_bytes(bytes[mdat + 8..mdat + 16].try_into().unwrap());
        // The 16-byte header (size 1, type, 64-bit size) and two samples.
        assert_eq!(size, 16 + 4);
    }

    #[test]
    fn one_picture_lasts_one_interval() {
        let bytes = file(vp9(), &[0], 1);
        assert!(holds(&bytes, *b"stts", &[1, 1, 1]));
        // Nothing is out of display order, delayed or marked.
        for kind in [*b"ctts", *b"elst", *b"sdtp"] {
            assert!(!has(&bytes, kind));
        }
    }

    #[test]
    fn samples_out_of_display_order_get_composition_offsets_and_an_edit() {
        // A key, a pair, and one more after a held input.
        let bytes = file(vp9(), &[0, 2, 1, 4], 5);
        // Decoded at 0, 1, 2 and 4, shown one later than 0, 2, 1 and 4.
        assert!(holds(&bytes, *b"stts", &[3, 2, 1, 1, 2, 1, 1]));
        assert!(holds(&bytes, *b"ctts", &[4, 1, 1, 1, 2, 1, 0, 1, 1]));
        assert!(holds(&bytes, *b"elst", &[1, 0, 5, 0, 1, FIXED_ONE]));
    }

    #[test]
    fn the_callers_decoding_times_are_kept_and_the_file_begins_at_the_first_picture() {
        let out = Cursor::new(Vec::new());
        let mut writer = FileWriter::new(out, Container::Mp4, vp9()).unwrap();
        for (pts, dts) in [(100, 98), (103, 99), (101, 100)] {
            let key = pts == 100;
            let data = if key { KEY } else { INTER };
            let packet = VideoPacket {
                dts: Some(dts),
                droppable: pts == 101,
                ..VideoPacket::new(data, pts, key)
            };
            writer.write_video(&packet).unwrap();
        }
        let bytes = writer.finish(104).unwrap().into_inner();
        assert!(holds(&bytes, *b"stts", &[1, 3, 1]));
        assert!(holds(&bytes, *b"ctts", &[3, 1, 2, 1, 4, 1, 1]));
        assert!(holds(&bytes, *b"elst", &[1, 0, 4, 0, 2, FIXED_ONE]));
        // A key; needs others; needs others and nothing needs it.
        let at = bytes.windows(4).position(|w| w == b"sdtp").unwrap() + 8;
        assert_eq!(bytes[at..at + 3], [0x20, 0x10, 0x18]);
    }

    #[test]
    fn a_clip_begins_between_two_keys() {
        let movie = Movie {
            start: Some(2),
            ..vp9()
        };
        let bytes = file(movie.clone(), &[0, 1, 2, 3], 4);
        assert!(holds(&bytes, *b"elst", &[1, 0, 2, 0, 2, FIXED_ONE]));
        let mut writer = FileWriter::new(Cursor::new(Vec::new()), Container::Mp4, movie).unwrap();
        writer.write_video(&VideoPacket::new(KEY, 0, true)).unwrap();
        assert!(writer.finish(1).is_err());
    }

    #[test]
    fn sound_is_placed_by_its_own_edit_list() {
        let movie = Movie {
            audio: Some(AudioTrack {
                codec: AudioCodec::Opus,
                header: OPUS_HEADER.to_vec(),
                time_scale: 48_000,
            }),
            ..vp9()
        };
        let sound = |first: i64| {
            let out = Cursor::new(Vec::new());
            let mut writer = FileWriter::new(out, Container::Mp4, movie.clone()).unwrap();
            writer.write_video(&VideoPacket::new(KEY, 0, true)).unwrap();
            for index in 0..2 {
                writer
                    .write_audio(&AudioPacket {
                        data: &[0xFC, 1],
                        pts: first + index * 960,
                        duration: 960,
                    })
                    .unwrap();
            }
            writer.finish(1).unwrap().into_inner()
        };
        // The pre-skip is before the beginning.
        let early = sound(-312);
        assert!(holds(&early, *b"elst", &[1, 0, 1608, 0, 312, FIXED_ONE]));
        // Sound that begins late waits, and lengthens the file.
        let late = sound(4800);
        let edits = [
            2,
            0,
            4800,
            u32::MAX,
            u32::MAX,
            FIXED_ONE,
            0,
            1920,
            0,
            0,
            FIXED_ONE,
        ];
        assert!(holds(&late, *b"elst", &edits));
        // Sound over before the beginning is left out.
        assert!(!has(&sound(-1920), *b"soun"));
    }
}
