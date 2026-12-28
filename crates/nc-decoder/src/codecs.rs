//! Each codec's decoder behind one trait, chosen at run time ([`decoder`]).

use std::fmt::Debug;

use nc_common::decode::{DecodeError, Result};
use nc_common::{DecodeLimits, PacketFacts};
#[cfg(any(feature = "h264", feature = "hevc", feature = "vvc"))]
use nc_common::{DecodedPicture, OutputPicture, Sample, ShownFrame};
use nc_encoder::Codec;

use crate::decoder::TimedPicture;
use crate::framing::Framing;

#[cfg(feature = "av1")]
mod av1;
#[cfg(feature = "av2")]
mod av2;
#[cfg(any(feature = "h264", feature = "hevc"))]
mod reordered;
#[cfg(feature = "vp9")]
mod vp9;
#[cfg(feature = "vvc")]
mod vvc;

/// What [`crate::Decoder`] needs of a codec's decoder. The settings default to
/// those of a codec that lacks them.
pub(crate) trait CodecDecoder: Debug + Send {
    /// Take the parameter sets of a configuration record.
    fn configure(&mut self, parameters: &[&[u8]]) -> Result<()>;

    /// Decode a packet of `time`, whose NAL units, in a codec that has them,
    /// `framing` holds; returns whether it holds a coded picture.
    fn decode(&mut self, packet: &[u8], framing: Framing, time: i64) -> Result<bool>;

    /// Decode a packet for the pictures that refer to it, and give out none of
    /// its own; the same return.
    fn decode_unshown(&mut self, packet: &[u8], framing: Framing) -> Result<bool>;

    /// Decode a NAL unit of a stream without packets.
    fn decode_nal(&mut self, _nal: &[u8], _time: i64) -> Result<()> {
        Err(DecodeError::Unsupported(
            "NAL units of a codec without them",
        ))
    }

    /// Let go of the current picture and make the next one due current;
    /// `false` when none is due.
    fn advance(&mut self) -> bool;

    /// The current picture.
    fn current(&self) -> Option<TimedPicture<'_>>;

    /// Make every waiting picture due.
    fn flush(&mut self) -> Result<()>;

    /// Forget every picture but keep parameter sets and settings.
    fn restart(&mut self);

    /// Select an operating point.
    fn set_operating_point(&mut self, operating_point: u8) -> Result<()> {
        if operating_point == 0 {
            Ok(())
        } else {
            Err(DecodeError::Unsupported(
                "operating points above 0 require AV1 (0..=31) or VP9 (0..=2)",
            ))
        }
    }

    /// Give out every spatial layer.
    fn set_all_layers(&mut self, _all: bool) {}

    /// Show pictures with their film grain.
    fn set_film_grain(&mut self, _apply: bool) {}

    /// Keep to `limits` from the next picture on.
    fn set_limits(&mut self, limits: DecodeLimits);
}

/// The error of a codec whose cargo feature is off.
const LEFT_OUT: DecodeError = DecodeError::Unsupported("a codec this build leaves out");

/// A decoder of `codec`.
///
/// # Errors
/// [`DecodeError::Unsupported`] for a codec this build leaves out.
pub(crate) fn decoder(codec: Codec) -> Result<Box<dyn CodecDecoder>> {
    match codec {
        #[cfg(feature = "h264")]
        Codec::H264 => Ok(Box::new(reordered::Reordered::<nc_h264::Decoder>::default())),
        #[cfg(feature = "hevc")]
        Codec::Hevc => Ok(Box::new(reordered::Reordered::<nc_hevc::Decoder>::default())),
        #[cfg(feature = "vvc")]
        Codec::Vvc => Ok(Box::<vvc::Vvc>::default()),
        #[cfg(feature = "av1")]
        Codec::Av1 => Ok(Box::<av1::Av1>::default()),
        #[cfg(feature = "vp9")]
        Codec::Vp9 => Ok(Box::<vp9::Vp9>::default()),
        #[cfg(feature = "av2")]
        Codec::Av2 => Ok(Box::<av2::Av2>::default()),
        #[allow(unreachable_patterns, reason = "reached when a codec is left out")]
        _ => Err(LEFT_OUT),
    }
}

/// A header parser of `codec`.
///
/// # Errors
/// [`DecodeError::Unsupported`] for a codec this build leaves out.
pub(crate) fn packet_parser(codec: Codec) -> Result<Box<dyn PacketFacts>> {
    match codec {
        #[cfg(feature = "h264")]
        Codec::H264 => Ok(Box::<nc_h264::PacketParser>::default()),
        #[cfg(feature = "hevc")]
        Codec::Hevc => Ok(Box::<nc_hevc::PacketParser>::default()),
        #[cfg(feature = "vvc")]
        Codec::Vvc => Ok(Box::<nc_vvc::PacketParser>::default()),
        #[cfg(feature = "av1")]
        Codec::Av1 => Ok(Box::<nc_av1::PacketParser>::default()),
        #[cfg(feature = "vp9")]
        Codec::Vp9 => Ok(Box::<nc_vp9::PacketParser>::default()),
        #[cfg(feature = "av2")]
        Codec::Av2 => Ok(Box::<nc_av2::PacketParser>::default()),
        #[allow(unreachable_patterns, reason = "reached when a codec is left out")]
        _ => Err(LEFT_OUT),
    }
}

/// Whether the caller wants `picture`.
#[cfg(any(feature = "h264", feature = "hevc", feature = "vvc"))]
fn wanted(picture: &DecodedPicture) -> bool {
    match picture {
        DecodedPicture::Eight(picture) => picture.tag.wanted,
        DecodedPicture::High(picture) => picture.tag.wanted,
    }
}

/// `picture` as the public type lends it.
#[cfg(any(feature = "h264", feature = "hevc", feature = "vvc"))]
fn lend(picture: &DecodedPicture) -> TimedPicture<'_> {
    fn timed<'a, T: Sample>(
        picture: &'a OutputPicture<T>,
        frame: ShownFrame<'a>,
    ) -> TimedPicture<'a> {
        TimedPicture {
            time: picture.tag.time,
            frame,
            colour: picture.colour,
            monochrome: picture.monochrome,
            spatial_id: 0,
        }
    }
    match picture {
        DecodedPicture::Eight(picture) => timed(picture, ShownFrame::Eight(picture.view())),
        DecodedPicture::High(picture) => {
            timed(picture, ShownFrame::High(picture.view(), picture.depths))
        }
    }
}
