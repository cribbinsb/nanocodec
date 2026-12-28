//! Plain facts about packets of any codec, from their headers alone, for
//! callers that index, seek or thin out streams they did not encode.

use nc_common::decode::Result;
use nc_common::{PacketFacts, PacketInfo};
use nc_encoder::Codec;

use crate::codecs;
use crate::config;
use crate::framing::Framing;

/// Tells from a packet's headers, without decoding it, whether decoding can
/// begin there, whether it can be left out, and its size in pixels
/// ([`PacketInfo`]).
///
/// It remembers the parameter sets of the packets it is given (and of the
/// configuration record) and nothing else, so packets may be left out between
/// calls as long as those with parameter sets are not; an answer that needs one
/// not seen, or an earlier picture, is "unknown".
///
/// ```
/// use nc_decoder::{Codec, Droppable, PacketParser, Start};
///
/// # fn main() -> nc_decoder::Result<()> {
/// let mut parser = PacketParser::new(Codec::H264)?;
/// // An I picture that is no IDR picture, before any parameter set.
/// let info = parser.parse(&[0, 0, 1, 0x61, 0x88, 0x84])?;
/// assert_eq!(info.start, Start::No);
/// assert_eq!(info.droppable, Droppable::No);
/// assert_eq!(info.size, None);
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct PacketParser {
    framing: Framing,
    inner: Box<dyn PacketFacts>,
}

impl PacketParser {
    /// A parser of packets as [`Decoder::new`](crate::Decoder::new) takes them.
    ///
    /// # Errors
    /// [`DecodeError::Unsupported`](crate::DecodeError) for a codec this build
    /// leaves out.
    pub fn new(codec: Codec) -> Result<Self> {
        Ok(Self {
            framing: Framing::of(codec),
            inner: codecs::packet_parser(codec)?,
        })
    }

    /// A parser of packets as
    /// [`Decoder::with_config`](crate::Decoder::with_config) takes them, with
    /// the parameter sets of that configuration record.
    ///
    /// # Errors
    /// As [`Self::new`], and a malformed record; AV2, which has none.
    pub fn with_config(codec: Codec, record: &[u8]) -> Result<Self> {
        let config = config::parse(codec, record)?;
        let mut parser = Self::new(codec)?;
        parser.framing = config.framing;
        parser.inner.read(&config.parameters)?;
        Ok(parser)
    }

    /// The facts about one whole packet (both fields of an interlaced frame).
    ///
    /// # Errors
    /// Damaged framing or unit headers. A damaged or unsupported parameter set
    /// or picture header leaves its questions unanswered instead.
    pub fn parse(&mut self, packet: &[u8]) -> Result<PacketInfo> {
        self.inner.read(&self.framing.units(packet)?)
    }
}
