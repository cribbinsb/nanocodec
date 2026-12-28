//! Plain facts about a stream from its configuration record alone, for callers
//! that must know whether they can show a file before they read it.

use nc_common::StreamFacts;
use nc_common::decode::Result;
use nc_encoder::Codec;

use crate::{codecs, config};

/// What the configuration `record` of a `codec` stream (as
/// [`Decoder::with_config`](crate::Decoder::with_config) takes it) says about its
/// pictures, without decoding: size, shape of a pixel, range and matrix of the
/// colours, bits, and how colour is sampled. What it does not say is `None`: a
/// VP9 record has no size, an AV1 one no shape of a pixel, and one whose
/// parameter sets come with the packets little at all.
///
/// The container may say more, and where it does (`pasp`, `colr` and `tkhd` in
/// MP4) players follow it.
///
/// ```
/// use nc_decoder::{ChromaFormat, ChromaSampling, Codec, stream_facts};
///
/// # fn main() -> nc_decoder::Result<()> {
/// // Profile 2, level 3.1, 10 bits, 4:2:0, limited range, BT.2100 PQ.
/// let facts = stream_facts(Codec::Vp9, &[2, 31, 0xa2, 9, 16, 9, 0, 0])?;
/// assert_eq!(facts.bits, Some(10));
/// assert_eq!(facts.chroma, Some(ChromaSampling::Chroma(ChromaFormat::Yuv420)));
/// assert_eq!(facts.colour.map(|colour| colour.transfer), Some(16));
/// assert_eq!(facts.size, None);
/// # Ok(())
/// # }
/// ```
///
/// # Errors
/// A malformed record, AV2, which has none, and
/// [`DecodeError::Unsupported`](crate::DecodeError) for a codec this build
/// leaves out. A parameter set that is damaged or beyond the decoder leaves its
/// questions unanswered instead.
pub fn stream_facts(codec: Codec, record: &[u8]) -> Result<StreamFacts> {
    let config = config::parse(codec, record)?;
    let mut parser = codecs::packet_parser(codec)?;
    parser.read(&config.parameters)?;
    Ok(parser.stream().or(config.facts))
}
