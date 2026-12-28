//! One decoder over the codec crates' decoders, for callers that play or
//! search streams of any codec: [`Decoder`] is made from a [`Codec`] and, for
//! streams stored in MP4 or Matroska, their configuration record; it takes
//! packets with their times and lends pictures in display order with theirs.
//!
//! - `decoder`: the public [`Decoder`] and [`TimedPicture`].
//! - `packet`: [`PacketParser`], the facts about a packet from its headers.
//! - `scaler`: [`RegionScaler`], a region of a picture at any size, as I420 or RGB.
//! - `facts`: [`stream_facts`], what a configuration record says.
//! - `framing`: a packet as NAL units, Annex B or length-prefixed.
//! - `config`: the parameter sets of a configuration record.
//! - `codecs`: each codec's decoder behind one trait, chosen at run time.
//!
//! Each codec is a cargo feature of its name (`h264`, `hevc`, `vvc`, `av1`,
//! `vp9`, `av2`; all on by default).
#![forbid(unsafe_code)]

mod codecs;
mod config;
mod decoder;
mod facts;
mod framing;
mod packet;
mod scaler;

pub use decoder::{Decoder, TimedPicture};
pub use facts::stream_facts;
pub use nc_common::decode::{DecodeError, Result};
pub use nc_common::{
    ChromaFormat, ChromaSampling, ColourDescription, ColourInfo, DecodeLimits, Droppable,
    PacketInfo, PixelShape, PlaneViewMut, ShownFrame, ShownPicture, Start, StreamFacts,
};
pub use nc_encoder::Codec;
pub use packet::PacketParser;
pub use scaler::{Region, RegionScaler, RgbLayout, RgbMut, ScaleError};

#[cfg(all(test, feature = "h264", feature = "hevc", feature = "vvc"))]
#[cfg(all(feature = "av1", feature = "vp9", feature = "av2"))]
mod tests;
