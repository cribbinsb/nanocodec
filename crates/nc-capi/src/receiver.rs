//! A codec-independent, entirely safe decoder session for the C API: our
//! subset decoder plus the pictures ready to be shown, in display order. Every packet gets one
//! [`FrameOutcome`] (`nc_common::outcome`): decoded, or frozen on the last
//! good picture because a reference or the key frame is missing or the
//! data is corrupt, with the frame to name in a loss report.

#![forbid(unsafe_code)]

use std::collections::VecDeque;

use nc_common::decode::DecodeError;
use nc_common::outcome::{FrameOutcome, ReceivedFrames};
use nc_common::{DisplayLabels, Picture, ShownPicture};
use nc_encoder::Codec;

/// Our decoder for one codec.
#[derive(Debug)]
enum AnyDecoder {
    H264(Box<nc_h264::Decoder>),
    Hevc(Box<nc_hevc::Decoder>),
    Av1(Box<nc_av1::Decoder>),
    Vp9(Box<nc_vp9::Decoder>),
}

fn copied(shown: ShownPicture<'_>) -> Option<Picture> {
    let mut picture = Picture::new(shown.width(), shown.height(), 0).ok()?;
    shown.copy_to(&mut picture);
    Some(picture)
}

/// Copies of the pictures a decoder that orders them has to show now.
macro_rules! due {
    ($decoder:expr) => {{
        let mut due = Vec::new();
        while let Some(shown) = $decoder.shown() {
            due.extend(copied(shown));
            $decoder.next_shown();
        }
        due
    }};
}

impl AnyDecoder {
    /// Decode `packet`: the pictures now to be shown.
    fn decode(&mut self, packet: &[u8]) -> Result<Vec<Picture>, DecodeError> {
        Ok(match self {
            Self::H264(decoder) => {
                decoder.decode_shown(packet)?;
                due!(decoder)
            }
            Self::Hevc(decoder) => {
                decoder.decode_shown(packet)?;
                due!(decoder)
            }
            Self::Av1(decoder) => decoder.decode_optional(packet)?.into_iter().collect(),
            Self::Vp9(decoder) => decoder.decode_optional(packet)?.into_iter().collect(),
        })
    }

    /// Pictures waiting for one shown before them. AV1 and VP9 packets come in
    /// display order.
    fn waiting(&self) -> usize {
        match self {
            Self::H264(decoder) => decoder.waiting(),
            Self::Hevc(decoder) => decoder.waiting(),
            Self::Av1(_) | Self::Vp9(_) => 0,
        }
    }

    /// The waiting pictures, which are due.
    fn release(&mut self) -> Vec<Picture> {
        match self {
            Self::H264(decoder) => {
                decoder.flush();
                decoder.next_shown();
                due!(decoder)
            }
            Self::Hevc(decoder) => {
                // An error is the last packet's, which its decode call reported.
                let _ = decoder.flush();
                decoder.next_shown();
                due!(decoder)
            }
            Self::Av1(_) | Self::Vp9(_) => Vec::new(),
        }
    }

    fn set_operating_point(&mut self, op: u8) -> Result<(), DecodeError> {
        match self {
            Self::Av1(decoder) => decoder.set_operating_point(op),
            Self::Vp9(decoder) if op <= nc_vp9::MAX_VP9_OPERATING_POINT => {
                decoder.set_operating_point(op)
            }
            _ if op == 0 => Ok(()),
            _ => Err(DecodeError::Unsupported(
                "operating points above 0 require AV1 (0..=31) or VP9 (0..=2)",
            )),
        }
    }

    fn spatial_id(&self) -> u8 {
        match self {
            Self::Av1(decoder) => decoder.shown_spatial_id().unwrap_or(0),
            Self::Vp9(decoder) => decoder.shown_spatial_id().unwrap_or(0),
            Self::H264(_) | Self::Hevc(_) => 0,
        }
    }
}

/// A picture to show.
#[derive(Debug)]
pub struct Shown {
    /// Its samples.
    pub picture: Picture,
    /// The index its packet was decoded with.
    pub index: u64,
}

/// One receiver: decoder, the frames it decoded and the pictures to show.
#[derive(Debug)]
pub struct Receiver {
    decoder: AnyDecoder,
    frames: ReceivedFrames,
    /// The indices of the packets whose pictures the decoder holds.
    labels: DisplayLabels,
    /// The pictures the last call made ready, in display order.
    ready: VecDeque<Shown>,
    /// The picture on screen once `ready` is empty.
    shown: Option<Shown>,
}

impl Receiver {
    /// A receiver for `codec` (H.264, HEVC, AV1 or VP9, the C API's codecs).
    #[must_use]
    pub fn new(codec: Codec) -> Option<Self> {
        let decoder = match codec {
            Codec::H264 => AnyDecoder::H264(Box::default()),
            Codec::Hevc => AnyDecoder::Hevc(Box::default()),
            Codec::Av1 => AnyDecoder::Av1(Box::default()),
            Codec::Vp9 => AnyDecoder::Vp9(Box::default()),
            _ => return None,
        };
        Some(Self {
            decoder,
            frames: ReceivedFrames::default(),
            labels: DisplayLabels::default(),
            ready: VecDeque::new(),
            shown: None,
        })
    }

    /// Decode coded frame `index` (`nc_packet.index`) from `packet`.
    /// `references` is the transport's dependency signal (the frames it
    /// predicts from) when the caller has one, else empty: H.264, HEVC and
    /// AV1 streams with frame ids (`av1.frame_ids`, or a long-term
    /// reference) then reveal a missing reference themselves. The pictures it
    /// makes ready replace those not fetched.
    pub fn decode(&mut self, packet: &[u8], index: u64, references: &[u64]) -> FrameOutcome {
        let decoder = &mut self.decoder;
        let (outcome, pictures) = self
            .frames
            .receive(index, references, || decoder.decode(packet));
        if let Some(pictures) = pictures {
            self.labels.decoded(index.cast_signed());
            self.make_ready(pictures);
            self.labels.keep(self.decoder.waiting());
        }
        outcome
    }

    /// The pictures waiting for one shown before them are due: it was lost,
    /// or the stream has ended.
    pub fn release(&mut self) {
        let due = self.decoder.release();
        self.make_ready(due);
        self.labels.keep(self.decoder.waiting());
    }

    fn make_ready(&mut self, pictures: Vec<Picture>) {
        self.shown = self.ready.pop_back().or(self.shown.take());
        self.ready.clear();
        for picture in pictures {
            let index = self.labels.shown().unwrap_or_default().cast_unsigned();
            self.ready.push_back(Shown { picture, index });
        }
    }

    /// The next picture the last call made ready, in display order.
    pub fn next_picture(&mut self) -> Option<&Shown> {
        self.shown = Some(self.ready.pop_front()?);
        self.shown.as_ref()
    }

    /// Select the scalable operating point (`0..=31` on AV1, `0..=2` on VP9).
    ///
    /// # Errors
    ///
    /// Rejects invalid operating points or codecs without scalable operating points.
    pub fn set_operating_point(&mut self, op: u8) -> Result<(), DecodeError> {
        self.decoder.set_operating_point(op)
    }

    /// Spatial layer id (`0..=2`) of the picture currently on screen (`0` on
    /// single-layer streams or before the first decoded picture).
    #[must_use]
    pub fn spatial_id(&self) -> u8 {
        self.decoder.spatial_id()
    }

    /// The picture on screen: the newest one shown (`None` before any).
    #[must_use]
    pub fn picture(&self) -> Option<&Shown> {
        self.ready.back().or(self.shown.as_ref())
    }
}
