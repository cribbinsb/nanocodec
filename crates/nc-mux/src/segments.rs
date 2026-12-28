//! Output in pieces: a start segment, then one segment for each group of
//! pictures (a key and what follows it), each complete when it is returned.

use std::collections::VecDeque;

use crate::error::{Result, invalid};
use crate::mkv::Clusters;
use crate::movie::{Container, Movie};
use crate::mp4::fragment::Fragmenter;
use crate::packet::{AudioPacket, Intake, VideoPacket};
use crate::time::rescale;

/// Most bytes a fragment's header takes for one sample, and for the rest.
const HEADER_BYTES_PER_SAMPLE: usize = 16;
const HEADER_BYTES: usize = 1024;

/// What a [`Segment`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentKind {
    /// The beginning every other segment needs before it: MP4's `ftyp` and
    /// `moov`, Matroska's headers up to `Tracks`.
    Start,
    /// One group of pictures: MP4's `moof` and `mdat`, Matroska's `Cluster`
    /// (a further one every 30 s).
    Group {
        /// When its key is shown, as its packet said.
        pts: i64,
    },
}

/// A finished piece. The start segment and any run of groups after it, in
/// order, make a playable stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    /// What it is.
    pub kind: SegmentKind,
    /// Its bytes.
    pub data: Vec<u8>,
}

/// A picture in container form.
#[derive(Debug)]
pub(crate) struct VideoSample {
    pub data: Vec<u8>,
    pub pts: i64,
    pub dts: Option<i64>,
    pub key: bool,
    pub droppable: bool,
}

/// A packet of sound.
#[derive(Debug)]
pub(crate) struct AudioSample {
    pub data: Vec<u8>,
    pub pts: i64,
    pub duration: u32,
}

/// A key, the pictures after it and the sound beside them.
#[derive(Debug)]
pub(crate) struct Group {
    /// In decoding order.
    pub video: Vec<VideoSample>,
    pub audio: Vec<AudioSample>,
    /// When the next group's decoding begins or the stream ends; without the
    /// caller's decoding times, when it is shown.
    pub decode_end: i64,
}

impl Group {
    /// Whether the caller said when each picture is decoded.
    pub(crate) fn gives_decode_times(&self) -> bool {
        self.video.iter().all(|s| s.dts.is_some())
    }

    /// More than the bytes of the group's headers.
    pub(crate) fn header_bound(&self) -> usize {
        HEADER_BYTES + HEADER_BYTES_PER_SAMPLE * (self.video.len() + self.audio.len())
    }
}

/// The container's part, once the first group is complete.
#[derive(Debug)]
enum Format {
    Mp4(Fragmenter),
    Matroska(Clusters),
}

/// Writes a stream as segments in memory, to store each or to write them one
/// after another to anything.
///
/// Every method returns the segments its packet completes, in order: usually
/// none; at a key the group before it, and the first time the start segment
/// before that. Sound goes into the group whose time it falls in, so it must
/// come before the key that ends that group (late sound goes into the next
/// one).
#[derive(Debug)]
pub struct SegmentWriter {
    container: Container,
    intake: Intake,
    format: Option<Format>,
    /// The group being gathered.
    video: Vec<VideoSample>,
    /// Sound not yet in a segment.
    audio: VecDeque<AudioSample>,
}

impl SegmentWriter {
    /// A writer of `movie` in `container`.
    ///
    /// # Errors
    ///
    /// A track the container cannot carry, or a malformed description.
    pub fn new(container: Container, movie: Movie) -> Result<Self> {
        Ok(Self {
            container,
            intake: Intake::new(movie, container)?,
            format: None,
            video: Vec::new(),
            audio: VecDeque::new(),
        })
    }

    /// Take the next picture in decoding order. A key must begin a group that
    /// can be decoded by itself.
    ///
    /// # Errors
    ///
    /// A malformed packet, one out of order, or a group that cannot be written.
    pub fn write_video(&mut self, packet: &VideoPacket<'_>) -> Result<Vec<Segment>> {
        // The times worked out for a group must not reach back before its key.
        if packet.dts.is_none()
            && !packet.key
            && self.video.first().is_some_and(|key| packet.pts < key.pts)
        {
            return Err(invalid(
                "a picture shown before the key it follows needs decoding times",
            ));
        }
        let data = self.intake.video(packet)?;
        let finished = if packet.key && !self.video.is_empty() {
            self.close(packet.dts.unwrap_or(packet.pts), Some(packet.pts))?
        } else {
            Vec::new()
        };
        self.video.push(VideoSample {
            data: data.into_owned(),
            pts: packet.pts,
            dts: packet.dts,
            key: packet.key,
            droppable: packet.droppable,
        });
        Ok(finished)
    }

    /// Take the next packet of sound.
    ///
    /// # Errors
    ///
    /// A malformed packet, one out of order, or one from before the start
    /// segment's beginning.
    pub fn write_audio(&mut self, packet: &AudioPacket<'_>) -> Result<()> {
        self.intake.audio(packet)?;
        if let Some(Format::Mp4(fragmenter)) = &self.format
            && packet.pts < fragmenter.audio_base()
        {
            return Err(invalid("sound from before the start segment"));
        }
        self.audio.push_back(AudioSample {
            data: packet.data.to_vec(),
            pts: packet.pts,
            duration: packet.duration,
        });
        Ok(())
    }

    /// The last segments; the last picture shows until `end_pts`.
    ///
    /// # Errors
    ///
    /// No picture was given, or the group cannot be written.
    pub fn finish(mut self, end_pts: i64) -> Result<Vec<Segment>> {
        self.intake.record()?;
        let shown = self.video.iter().map(|s| s.pts).max().unwrap_or(end_pts);
        // Decoding ends as long after its last time as showing does.
        let decoded = self.video.iter().filter_map(|s| s.dts).max();
        let decode_end = decoded.unwrap_or(shown) + (end_pts - shown).max(0);
        self.close(decode_end, None)
    }

    /// The gathered group as a segment, after the start segment if it is the
    /// first; `next` is when the next key is shown.
    fn close(&mut self, decode_end: i64, next: Option<i64>) -> Result<Vec<Segment>> {
        let movie = self.intake.movie();
        let until = movie
            .audio
            .as_ref()
            .zip(next)
            .map(|(audio, next)| rescale(next, movie.video.time_scale, audio.time_scale));
        let taken = self
            .audio
            .iter()
            .take_while(|a| until.is_none_or(|until| a.pts < until))
            .count();
        let group = Group {
            video: std::mem::take(&mut self.video),
            audio: self.audio.drain(..taken).collect(),
            decode_end,
        };
        let mut segments = Vec::new();
        let format = if let Some(format) = &mut self.format {
            format
        } else {
            let (format, data) = self.start(&group)?;
            segments.push(Segment {
                kind: SegmentKind::Start,
                data,
            });
            self.format.insert(format)
        };
        let data = match format {
            Format::Mp4(fragmenter) => fragmenter.fragment(&group)?,
            Format::Matroska(clusters) => clusters.group(&group)?,
        };
        segments.push(Segment {
            kind: SegmentKind::Group {
                pts: group.video[0].pts,
            },
            data,
        });
        Ok(segments)
    }

    fn start(&self, group: &Group) -> Result<(Format, Vec<u8>)> {
        let (movie, record) = (self.intake.movie(), self.intake.record()?);
        let webm = self.container == Container::WebM;
        Ok(match self.container {
            Container::Mp4 => {
                let (fragmenter, data) = Fragmenter::start(movie, record, group)?;
                (Format::Mp4(fragmenter), data)
            }
            Container::Matroska | Container::WebM => {
                let clusters = Clusters::new(movie, group.video[0].pts)?;
                (
                    Format::Matroska(clusters),
                    crate::mkv::start_segment(movie, record, webm)?,
                )
            }
        })
    }
}
