//! A fragmented MP4 (14496-12 §8.8): a start segment (`ftyp` and a `moov`
//! without samples), then one `moof` and `mdat` for each group of pictures.
//! Nothing is written twice or patched, so any writer will do.
//!
//! No picture is shown before it is decoded: `FFmpeg` shifts the pictures
//! against the sound where a fragment's composition offset is negative. Where
//! the caller gives no decoding times, pictures are decoded as much earlier
//! than the first group's order needs, and earlier still where a later one
//! needs more ([`Fragmenter::decode_times`]).
//!
//! The start segment has an edit list where the samples begin before the
//! movie: that delay, decoding times before the first picture, a clip that
//! begins between two keys, sound with priming.

use nc_common::Codec;

use super::Dependency;
use super::boxes::{Fields, boxed, duration, file_type, full_box};
use super::track::{Edit, Media, TrackBox, movie_header};
use super::{AUDIO_TRACK, VIDEO_TRACK};
use crate::error::{Result, invalid};
use crate::movie::Movie;
use crate::segments::Group;
use crate::time::{decode_times, rescale};

/// `tfhd`: offsets count from the `moof` (`default-base-is-moof`).
const BASE_IS_MOOF: u32 = 0x02_0000;
/// `trun`: its data offset, then each sample's duration, size, flags and
/// composition offset.
const TRUN_FIELDS: u32 = 0x001 | 0x100 | 0x200 | 0x400 | 0x800;
/// Bytes of the `mdat` header.
const MDAT_HEADER_BYTES: usize = 8;

/// One sample of a `trun`.
struct Entry {
    duration: u32,
    size: u32,
    flags: u32,
    composition_offset: i32,
}

/// One track's samples in a fragment.
struct Run {
    track: u32,
    /// The first sample's decoding time in the media.
    decode_time: i64,
    entries: Vec<Entry>,
}

impl Run {
    fn bytes(&self) -> usize {
        self.entries.iter().map(|e| e.size as usize).sum()
    }

    /// `traf`, whose samples begin `data_offset` bytes after the `moof` does.
    fn write(&self, data_offset: i32) -> Vec<u8> {
        let tfhd = full_box(*b"tfhd", 0, BASE_IS_MOOF, &self.track.to_be_bytes());
        let tfdt = full_box(*b"tfdt", 1, 0, &self.decode_time.to_be_bytes());
        let head = Fields::default()
            .u32(self.entries.len() as u32)
            .u32(data_offset.cast_unsigned());
        let trun = self.entries.iter().fold(head, |f, entry| {
            f.u32(entry.duration)
                .u32(entry.size)
                .u32(entry.flags)
                .u32(entry.composition_offset.cast_unsigned())
        });
        let trun = full_box(*b"trun", 1, TRUN_FIELDS, &trun.0);
        boxed(*b"traf", &[tfhd, tfdt, trun].concat())
    }
}

/// Writes the fragments that follow a start segment.
#[derive(Debug)]
pub(crate) struct Fragmenter {
    /// The caller's times at which each track's media begins.
    video_base: i64,
    audio_base: i64,
    /// How much earlier than in the order of showing pictures are decoded,
    /// where the caller does not say.
    delay: i64,
    /// The last picture's decoding time.
    last_decode: Option<i64>,
    /// Fragments written.
    sequence: u32,
}

/// The least delay after which every picture of `group` is shown no earlier
/// than decoded, if decoded at the times of showing in ascending order.
fn delay_of(group: &Group) -> i64 {
    let decode = decode_times(group.video.iter().map(|s| (s.pts, s.dts)));
    let late = decode.iter().zip(&group.video).map(|(at, s)| at - s.pts);
    late.max().unwrap_or(0).max(0)
}

impl Fragmenter {
    /// The start segment of `movie`, whose first group is `group`.
    pub(crate) fn start(movie: &Movie, record: &[u8], group: &Group) -> Result<(Self, Vec<u8>)> {
        let first = group.video.first();
        let first = first.ok_or_else(|| invalid("no frames were coded"))?;
        let origin = movie.start.unwrap_or(first.pts);
        let delay = delay_of(group);
        let mut fragmenter = Self {
            video_base: 0,
            audio_base: 0,
            delay,
            last_decode: None,
            sequence: 0,
        };
        let video_base = origin.min(fragmenter.decode_times(group)?[0]);
        // Without samples and durations, but for the edit's: 0, to the end.
        let empty = [
            full_box(*b"stts", 0, 0, &[0; 4]),
            full_box(*b"stsc", 0, 0, &[0; 4]),
            full_box(*b"stsz", 0, 0, &[0; 8]),
            full_box(*b"stco", 0, 0, &[0; 4]),
        ]
        .concat();
        let trak = |media: Media<'_>, begins: i64| {
            let track = TrackBox {
                media,
                duration: 0,
                media_duration: 0,
                edits: &[Edit::show(begins, 0)],
            };
            track.write(&empty)
        };
        let mut body = movie_header(movie, 0);
        body.extend(trak(
            Media::Video(&movie.video, record),
            origin - video_base,
        )?);
        let mut extends = track_extends(VIDEO_TRACK);
        let mut audio_base = 0;
        if let Some(track) = &movie.audio {
            let origin = rescale(origin, movie.video.time_scale, track.time_scale);
            audio_base = group.audio.first().map_or(origin, |a| a.pts.min(origin));
            body.extend(trak(Media::Audio(track), origin - audio_base)?);
            extends.extend(track_extends(AUDIO_TRACK));
        }
        body.extend(boxed(*b"mvex", &extends));
        let mut segment = file_type(movie.video.codec == Codec::Av1);
        segment.extend(boxed(*b"moov", &body));
        fragmenter.video_base = video_base;
        fragmenter.audio_base = audio_base;
        Ok((fragmenter, segment))
    }

    /// The earliest sound the media can hold.
    pub(crate) fn audio_base(&self) -> i64 {
        self.audio_base
    }

    /// `group` as a `moof` and its `mdat`.
    pub(crate) fn fragment(&mut self, group: &Group) -> Result<Vec<u8>> {
        let mut runs = vec![self.video_run(group)?];
        if !group.audio.is_empty() {
            runs.push(self.audio_run(group)?);
        }
        let payload: usize = runs.iter().map(Run::bytes).sum();
        // A box size is 32 bits and a data offset 31; the header is small.
        if i32::try_from(payload + group.header_bound()).is_err() {
            return Err(invalid("a group of pictures too large for one fragment"));
        }
        self.sequence += 1;
        let sequence = full_box(*b"mfhd", 0, 0, &self.sequence.to_be_bytes());
        let moof = |samples_at: usize| {
            let mut at = samples_at;
            let mut body = sequence.clone();
            for run in &runs {
                body.extend(run.write(at as i32));
                at += run.bytes();
            }
            boxed(*b"moof", &body)
        };
        // Its size does not depend on the offsets in it.
        let header = moof(0).len() + MDAT_HEADER_BYTES;
        let mut out = moof(header);
        out.extend_from_slice(&((payload + MDAT_HEADER_BYTES) as u32).to_be_bytes());
        out.extend_from_slice(b"mdat");
        for sample in &group.video {
            out.extend_from_slice(&sample.data);
        }
        for sample in &group.audio {
            out.extend_from_slice(&sample.data);
        }
        Ok(out)
    }

    /// When each picture of `group` is decoded: as the caller said, else
    /// [`Self::delay`] before its turn in the order of showing, or as much
    /// earlier as it takes to be before its own showing and the next decoding.
    fn decode_times(&self, group: &Group) -> Result<Vec<i64>> {
        let mut decode = decode_times(group.video.iter().map(|s| (s.pts, s.dts)));
        if group.gives_decode_times() {
            return Ok(decode);
        }
        let mut next = i64::MAX;
        for (at, sample) in decode.iter_mut().zip(&group.video).rev() {
            *at = (*at - self.delay).min(sample.pts).min(next - 1);
            next = *at;
        }
        if self.last_decode.is_some_and(|last| next <= last) {
            return Err(invalid(
                "no room to decode a group before it is shown: give decoding times",
            ));
        }
        Ok(decode)
    }

    fn video_run(&mut self, group: &Group) -> Result<Run> {
        let decode = self.decode_times(group)?;
        self.last_decode = decode.last().copied();
        let end = if group.gives_decode_times() {
            group.decode_end
        } else {
            group.decode_end - self.delay
        };
        let next = decode.iter().skip(1).chain([&end]);
        let entries = group
            .video
            .iter()
            .zip(decode.iter().zip(next))
            .map(|(sample, (&at, &next))| {
                let dependency = Dependency {
                    key: sample.key,
                    droppable: sample.droppable,
                };
                Ok(Entry {
                    duration: duration(next - at)?,
                    size: sample_size(&sample.data)?,
                    flags: dependency.sample_flags(),
                    composition_offset: i32::try_from(sample.pts - at)
                        .map_err(|_| invalid("composition offset"))?,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Run {
            track: VIDEO_TRACK,
            decode_time: decode[0] - self.video_base,
            entries,
        })
    }

    fn audio_run(&self, group: &Group) -> Result<Run> {
        let next = group.audio.iter().skip(1).map(|s| s.pts);
        let last = group.audio.last().map(|s| s.pts + i64::from(s.duration));
        let entries = group
            .audio
            .iter()
            .zip(next.chain(last))
            .map(|(sample, next)| {
                Ok(Entry {
                    duration: duration(next - sample.pts)?,
                    size: sample_size(&sample.data)?,
                    flags: Dependency::SOUND.sample_flags(),
                    composition_offset: 0,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Run {
            track: AUDIO_TRACK,
            decode_time: group.audio[0].pts - self.audio_base,
            entries,
        })
    }
}

fn sample_size(data: &[u8]) -> Result<u32> {
    u32::try_from(data.len()).map_err(|_| invalid("sample too large"))
}

/// `trex`: a track has fragments; every `trun` says all of its samples.
fn track_extends(track: u32) -> Vec<u8> {
    let trex = Fields::default().u32(track).u32(1).u32(0).u32(0).u32(0);
    full_box(*b"trex", 0, 0, &trex.0)
}

#[cfg(test)]
mod tests {
    use nc_common::FrameRate;

    use super::*;
    use crate::movie::VideoTrack;
    use crate::segments::VideoSample;

    fn group(times: &[i64], decode_end: i64) -> Group {
        let sample = |(index, &pts): (usize, &i64)| VideoSample {
            data: vec![0x82, 0x49],
            pts,
            dts: None,
            key: index == 0,
            droppable: false,
        };
        Group {
            video: times.iter().enumerate().map(sample).collect(),
            audio: Vec::new(),
            decode_end,
        }
    }

    fn start(group: &Group) -> Fragmenter {
        let rate = FrameRate { num: 30, den: 1 };
        let movie = Movie::new(VideoTrack::new(Codec::Vp9, 64, 48, rate, 30));
        Fragmenter::start(&movie, &[], group).unwrap().0
    }

    #[test]
    fn pictures_are_decoded_before_they_are_shown() {
        let first = group(&[10, 12, 11, 13], 14);
        let mut fragmenter = start(&first);
        assert_eq!((fragmenter.delay, fragmenter.video_base), (1, 9));
        assert_eq!(fragmenter.decode_times(&first).unwrap(), [9, 10, 11, 12]);
        fragmenter.fragment(&first).unwrap();
        // A gap inside a pair needs more than the first group's delay.
        let gap = group(&[14, 50, 15, 51], 52);
        assert_eq!(fragmenter.decode_times(&gap).unwrap(), [13, 14, 15, 50]);
        fragmenter.fragment(&gap).unwrap();
    }

    #[test]
    fn a_later_group_out_of_order_is_decoded_earlier_or_refused() {
        let mut fragmenter = start(&group(&[0], 5));
        fragmenter.fragment(&group(&[0], 5)).unwrap();
        // The pair pushes the key before it, which has room here,
        let roomy = group(&[5, 7, 6], 8);
        assert_eq!(fragmenter.decode_times(&roomy).unwrap(), [4, 5, 6]);
        fragmenter.fragment(&roomy).unwrap();
        // and has none here.
        assert!(fragmenter.fragment(&group(&[7, 9, 8], 10)).is_err());
    }
}
