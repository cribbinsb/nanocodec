//! An entirely safe decoder session for the C API: the common decoder
//! ([`nc_decoder`]) plus the pictures ready to be shown, in display order. Every packet gets one
//! [`FrameOutcome`] (`nc_common::outcome`): decoded, or frozen on the last
//! good picture because a reference or the key frame is missing or the
//! data is corrupt, with the frame to name in a loss report.

#![forbid(unsafe_code)]

use std::collections::VecDeque;

use nc_common::decode::DecodeError;
use nc_common::outcome::{FrameOutcome, ReceivedFrames};
use nc_common::{ChromaFormat, ColourInfo, Picture, ShownFrame};
use nc_decoder::{DecodeLimits, Decoder};
use nc_encoder::Codec;

/// The C API's codecs.
const CODECS: [Codec; 4] = [Codec::H264, Codec::Hevc, Codec::Av1, Codec::Vp9];

/// Copies of the pictures now due, each with the index of its packet.
///
/// # Errors
/// [`DecodeError::Unsupported`] for samples the C API cannot give: it has 8-bit
/// 4:2:0 only.
fn due(decoder: &mut Decoder) -> Result<VecDeque<Shown>, DecodeError> {
    let mut due = VecDeque::new();
    while let Some(picture) = decoder.next_picture() {
        let ShownFrame::Eight(shown) = picture.frame else {
            return Err(DecodeError::Unsupported("more than 8 bits in the C API"));
        };
        if shown.chroma_format() != ChromaFormat::Yuv420 {
            return Err(DecodeError::Unsupported("chroma format of the C API"));
        }
        let mut copy = Picture::new(shown.width(), shown.height(), 0)
            .map_err(|e| DecodeError::InvalidData(e.to_string()))?;
        shown.copy_to(&mut copy);
        due.push_back(Shown {
            picture: copy,
            index: picture.time.cast_unsigned(),
            colour: picture.colour,
            spatial_id: picture.spatial_id,
        });
    }
    Ok(due)
}

/// A picture to show.
#[derive(Debug)]
pub struct Shown {
    /// Its samples.
    pub picture: Picture,
    /// The index its packet was decoded with.
    pub index: u64,
    /// The colour its stream signals.
    colour: ColourInfo,
    /// Its spatial layer (0 without layers).
    spatial_id: u8,
}

/// One receiver: decoder, the frames it decoded and the pictures to show.
#[derive(Debug)]
pub struct Receiver {
    decoder: Decoder,
    frames: ReceivedFrames,
    /// The pictures the last call made ready, in display order.
    ready: VecDeque<Shown>,
    /// The picture on screen once `ready` is empty.
    shown: Option<Shown>,
}

impl Receiver {
    /// A receiver for `codec` (H.264, HEVC, AV1 or VP9, the C API's codecs).
    #[must_use]
    pub fn new(codec: Codec) -> Option<Self> {
        if !CODECS.contains(&codec) {
            return None;
        }
        Some(Self {
            decoder: Decoder::new(codec).ok()?,
            frames: ReceivedFrames::default(),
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
    ///
    /// The packet's own picture is one of them only if it is `shown`; otherwise
    /// the decoder does no more than later packets need
    /// ([`Decoder::push_unshown`]).
    pub fn decode(
        &mut self,
        packet: &[u8],
        (index, shown): (u64, bool),
        references: &[u64],
    ) -> FrameOutcome {
        let decoder = &mut self.decoder;
        let (outcome, pictures) = self.frames.receive(index, references, || {
            let holds_picture = if shown {
                decoder.push(packet, index.cast_signed())?
            } else {
                decoder.push_unshown(packet)?
            };
            if !holds_picture {
                return Err(DecodeError::Malformed("packet without a picture"));
            }
            due(decoder)
        });
        if let Some(pictures) = pictures {
            self.make_ready(pictures);
        }
        outcome
    }

    /// The pictures waiting for one shown before them are due: it was lost,
    /// or the stream has ended.
    pub fn release(&mut self) {
        // An error is the last packet's, which its decode call reported.
        let _ = self.decoder.flush();
        let due = due(&mut self.decoder).unwrap_or_default();
        self.make_ready(due);
    }

    fn make_ready(&mut self, pictures: VecDeque<Shown>) {
        self.shown = self.ready.pop_back().or(self.shown.take());
        self.ready = pictures;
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

    /// Keep to `limits` from the next packet on; one beyond them freezes with
    /// [`nc_common::outcome::FreezeReason::LimitExceeded`].
    pub fn set_limits(&mut self, limits: DecodeLimits) {
        self.decoder.set_limits(limits);
    }

    /// The colour the stream of picture `index`, on screen or ready, signals.
    #[must_use]
    pub fn colour_of(&self, index: u64) -> Option<ColourInfo> {
        let mut held = self.ready.iter().chain(&self.shown);
        held.find(|shown| shown.index == index)
            .map(|shown| shown.colour)
    }

    /// Spatial layer id (`0..=2`) of the picture currently on screen (`0` on
    /// single-layer streams or before the first decoded picture).
    #[must_use]
    pub fn spatial_id(&self) -> u8 {
        self.picture().map_or(0, |shown| shown.spatial_id)
    }

    /// The picture on screen: the newest one shown (`None` before any).
    #[must_use]
    pub fn picture(&self) -> Option<&Shown> {
        self.ready.back().or(self.shown.as_ref())
    }
}
