//! What a file says about itself beside its packets: the container, the
//! picture track, the sound track and where showing begins.

use std::path::Path;

use nc_common::{Codec, ColourInfo, FrameRate};

use crate::audio::AudioFormat;
use crate::error::{Result, invalid};

/// A container format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Container {
    /// ISO BMFF (`.mp4`, `.m4v`).
    Mp4,
    /// Matroska (`.mkv`).
    Matroska,
    /// `WebM` (`.webm`): Matroska restricted to VP9, AV1 and Opus.
    WebM,
}

impl Container {
    /// The container `path`'s extension names, if any.
    #[must_use]
    pub fn from_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        match extension.as_str() {
            "mp4" | "m4v" => Some(Self::Mp4),
            "mkv" => Some(Self::Matroska),
            "webm" => Some(Self::WebM),
            _ => None,
        }
    }

    /// Whether it can carry `codec`.
    ///
    /// # Errors
    ///
    /// The reason why not, and what can.
    pub fn check(self, codec: Codec) -> Result<()> {
        match (self, codec) {
            (_, Codec::Av2) => Err(invalid("AV2 has no MP4 or Matroska mapping yet: write IVF")),
            (Self::WebM, Codec::H264 | Codec::Hevc | Codec::Vvc) => {
                Err(invalid("WebM carries VP9 and AV1 only: use .mkv or .mp4"))
            }
            // `V_MPEGI/ISO/VVC` is not yet read by FFmpeg 8 (its Matroska
            // demuxer reports an unknown codec): MP4 only.
            (Self::Matroska, Codec::Vvc) => {
                Err(invalid("VVC in Matroska is not yet readable: use .mp4"))
            }
            _ => Ok(()),
        }
    }
}

/// How far a player turns the stored pictures clockwise to show them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Rotation {
    /// As stored.
    #[default]
    None,
    /// A quarter turn clockwise.
    Clockwise90,
    /// Upside down.
    Clockwise180,
    /// A quarter turn counter-clockwise.
    Clockwise270,
}

/// The picture track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoTrack {
    /// The packets' format.
    pub codec: Codec,
    /// Width of the pictures as stored (before [`Self::rotation`]).
    pub width: u32,
    /// Height of the pictures as stored.
    pub height: u32,
    /// The nominal frame rate (Matroska's `DefaultDuration`, the VP9 level).
    /// The packets' own times decide when a picture shows.
    pub frame_rate: FrameRate,
    /// Units per second of every video time (1,000,000 for the encoder's
    /// microseconds).
    pub time_scale: u32,
    /// How the samples are turned into colours, where signalled.
    pub colour: ColourInfo,
    /// The turn a player makes. Firefox (150) makes it in MP4 only, and so do
    /// Media Source Extensions in Chrome (154).
    pub rotation: Rotation,
    /// The stream's configuration record where the packets come from another
    /// file: they are then written as they are, in the form files hold them
    /// (H.264, HEVC and VVC NAL units after lengths of the record's size), and
    /// need no parameter sets. `None`: packets are as an encoder gives them, and
    /// the writer makes the record from the first key.
    ///
    /// The bytes of `avcC`, `hvcC`, `vvcC`, `av1C` or `vpcC`, or of Matroska's
    /// `CodecPrivate`. VP9 has none in Matroska; make one from a key with
    /// [`configuration_record`](crate::configuration_record).
    pub record: Option<Vec<u8>>,
}

impl VideoTrack {
    /// A track without colour signalling or rotation.
    #[must_use]
    pub fn new(
        codec: Codec,
        width: u32,
        height: u32,
        frame_rate: FrameRate,
        time_scale: u32,
    ) -> Self {
        Self {
            codec,
            width,
            height,
            frame_rate,
            time_scale,
            colour: ColourInfo::default(),
            rotation: Rotation::None,
            record: None,
        }
    }
}

/// A sound format whose packets are copied as they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCodec {
    /// AAC: raw access units, without ADTS headers.
    Aac,
    /// Opus.
    Opus,
}

/// The sound track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioTrack {
    /// The packets' format.
    pub codec: AudioCodec,
    /// The stream's own header: AAC's `AudioSpecificConfig` (ISO/IEC 14496-3
    /// §1.6.2.1), or Opus's identification header (`OpusHead`, RFC 7845 §5.1).
    pub header: Vec<u8>,
    /// Units per second of every sound time (usually the sample rate). Sound
    /// and video times count from the same moment.
    pub time_scale: u32,
}

/// What a writer is told before the first packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Movie {
    /// The picture track.
    pub video: VideoTrack,
    /// The sound track, if there is one.
    pub audio: Option<AudioTrack>,
    /// Where showing begins, in video time units; `None`: at the first
    /// packet's picture. Later than that, the packets before it are only
    /// decoded (MP4's edit list), so a clip can begin between two keys;
    /// Matroska has no such thing and refuses it. In a whole file `FFmpeg` and
    /// Chrome follow it; Firefox (150) shows the packets before it too, and
    /// with Media Source Extensions they are lost, the key among them: give
    /// such players a clip that begins at a key.
    ///
    /// Give the pictures from the last key at or before it on ([`Clip`](crate::Clip)
    /// finds them, and what can be left out between), and the sound
    /// from that key on: where the two begin apart, Chrome (154) gives the
    /// file a longer duration.
    pub start: Option<i64>,
}

impl Movie {
    /// Pictures alone, shown from the first.
    #[must_use]
    pub fn new(video: VideoTrack) -> Self {
        Self {
            video,
            audio: None,
            start: None,
        }
    }

    /// Refuse what `container` cannot say.
    pub(crate) fn check(&self, container: Container) -> Result<()> {
        let video = &self.video;
        container.check(video.codec)?;
        let side = 1..=u32::from(u16::MAX);
        if !side.contains(&video.width) || !side.contains(&video.height) {
            return Err(invalid("a picture side is 1 to 65535 samples"));
        }
        if video.frame_rate.num == 0 || video.frame_rate.den == 0 {
            return Err(invalid("the frame rate is not a positive number"));
        }
        if video.time_scale == 0 || self.audio.as_ref().is_some_and(|a| a.time_scale == 0) {
            return Err(invalid("a time scale of 0"));
        }
        if let Some(audio) = &self.audio {
            if container == Container::WebM && audio.codec == AudioCodec::Aac {
                return Err(invalid("WebM carries Opus only: use .mkv or .mp4 for AAC"));
            }
            AudioFormat::read(audio)?;
        }
        self.start.map_or(Ok(()), crate::packet::check_time)
    }
}
