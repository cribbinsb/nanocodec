//! The packets callers give, and the checks every writer makes of them
//! before anything is written.

use std::borrow::Cow;

use crate::codec_config::{configuration_record, container_packet, given_record};
use crate::error::{Result, invalid};
use crate::movie::{AudioCodec, Container, Movie};

/// The largest time taken, either side of 0: sums and differences of a few
/// stay far within 64 bits.
const MAX_TIME: i64 = 1 << 53;
/// The first twelve bits of an ADTS header (ISO/IEC 14496-3 §1.A.2.2).
const ADTS_SYNC: [u8; 2] = [0xFF, 0xF0];

/// One coded picture, as the encoder gives it or, with
/// [`crate::VideoTrack::record`], as a file holds it: an Annex-B access unit
/// (H.264, HEVC, VVC), a temporal unit (AV1) or a frame (VP9). Packets are
/// written in decoding order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoPacket<'a> {
    /// The bytes.
    pub data: &'a [u8],
    /// When its picture is shown, in [`crate::VideoTrack::time_scale`] units.
    pub pts: i64,
    /// When it is decoded: ascending, and never after `pts`. `None` for every
    /// packet lets the writer work it out from the times of showing.
    pub dts: Option<i64>,
    /// Decoding can begin here.
    pub key: bool,
    /// Nothing else refers to it, so a reader may leave it out.
    pub droppable: bool,
}

impl<'a> VideoPacket<'a> {
    /// A packet whose decoding time the writer works out, not droppable.
    #[must_use]
    pub const fn new(data: &'a [u8], pts: i64, key: bool) -> Self {
        Self {
            data,
            pts,
            dts: None,
            key,
            droppable: false,
        }
    }
}

/// One packet of sound, copied as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioPacket<'a> {
    /// The bytes.
    pub data: &'a [u8],
    /// When it begins, in [`crate::AudioTrack::time_scale`] units, on the same
    /// clock as the pictures. Packets a decoder needs before the first sound
    /// (AAC priming, Opus pre-skip) begin before it.
    pub pts: i64,
    /// How long it lasts.
    pub duration: u32,
}

/// A time the writers can count with.
pub(crate) fn check_time(time: i64) -> Result<()> {
    if time.unsigned_abs() > MAX_TIME.unsigned_abs() {
        return Err(invalid("a time out of range"));
    }
    Ok(())
}

/// What the packets taken so far fix for the ones to come.
#[derive(Debug)]
pub(crate) struct Intake {
    movie: Movie,
    /// The stream's configuration record: the caller's, or from the first
    /// packet on.
    record: Option<Vec<u8>>,
    /// A key packet was taken.
    begun: bool,
    /// The last packet's decoding time, if the caller gives them.
    last_dts: Option<i64>,
    last_sound: Option<i64>,
}

impl Intake {
    pub(crate) fn new(movie: Movie, container: Container) -> Result<Self> {
        movie.check(container)?;
        let video = &movie.video;
        let record = video.record.as_deref();
        let record = record.map(|record| given_record(video.codec, record));
        Ok(Self {
            record: record.transpose()?,
            begun: false,
            movie,
            last_dts: None,
            last_sound: None,
        })
    }

    pub(crate) fn movie(&self) -> &Movie {
        &self.movie
    }

    /// The configuration record, once a key packet was taken.
    pub(crate) fn record(&self) -> Result<&[u8]> {
        self.record
            .as_deref()
            .filter(|_| self.begun)
            .ok_or_else(|| invalid("no frames were coded"))
    }

    /// `packet` in container form.
    pub(crate) fn video<'a>(&mut self, packet: &VideoPacket<'a>) -> Result<Cow<'a, [u8]>> {
        check_time(packet.pts)?;
        let first = !self.begun;
        if first && !packet.key {
            return Err(invalid("the stream must start with a key frame"));
        }
        if !first && packet.dts.is_some() != self.last_dts.is_some() {
            return Err(invalid("decoding times for some packets only"));
        }
        if let Some(dts) = packet.dts {
            check_time(dts)?;
            if dts > packet.pts {
                return Err(invalid("a picture shown before it is decoded"));
            }
            if self.last_dts.is_some_and(|last| dts <= last) {
                return Err(invalid("decoding times that do not ascend"));
            }
        }
        let track = &self.movie.video;
        let sample = if track.record.is_some() {
            Cow::Borrowed(packet.data)
        } else {
            Cow::Owned(container_packet(track.codec, packet.data)?)
        };
        if sample.is_empty() {
            return Err(invalid("an empty packet"));
        }
        if self.record.is_none() {
            self.record = Some(configuration_record(track, packet.data)?);
        }
        self.begun = true;
        self.last_dts = packet.dts;
        Ok(sample)
    }

    /// Check a packet of sound.
    pub(crate) fn audio(&mut self, packet: &AudioPacket<'_>) -> Result<()> {
        let Some(track) = &self.movie.audio else {
            return Err(invalid("a sound packet without a sound track"));
        };
        check_time(packet.pts)?;
        if self.last_sound.is_some_and(|last| packet.pts <= last) {
            return Err(invalid("sound packets that do not ascend"));
        }
        match packet.data {
            [] => return Err(invalid("an empty packet")),
            [first, second, ..]
                if track.codec == AudioCodec::Aac && [*first, *second & 0xF0] == ADTS_SYNC =>
            {
                return Err(invalid("an AAC packet with an ADTS header"));
            }
            _ => {}
        }
        self.last_sound = Some(packet.pts);
        Ok(())
    }
}
