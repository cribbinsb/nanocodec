//! The public decoder: a codec's decoder, how its packets are framed, and the
//! rules every codec shares (what a packet gives, when pictures are dropped).

use nc_common::decode::Result;
use nc_common::{ColourInfo, DecodeLimits, ShownFrame};
use nc_encoder::Codec;

use crate::codecs::{self, CodecDecoder};
use crate::config;
use crate::framing::Framing;

/// A decoded picture, lent until the decoder's next call.
#[derive(Debug, Clone, Copy)]
pub struct TimedPicture<'a> {
    /// The time given with the packet that holds it ([`Decoder::push`]). In
    /// AV1, VP9 and AV2 a picture coded earlier and shown by a later packet
    /// (`show_existing_frame`) has that packet's time.
    pub time: i64,
    /// Its visible samples, 8-bit or deeper.
    pub frame: ShownFrame<'a>,
    /// The colour the stream signals.
    pub colour: ColourInfo,
    /// The stream codes luma only: the chroma planes are mid-grey.
    pub monochrome: bool,
    /// Spatial layer of a layered AV1 or VP9 stream (0 without layers).
    pub spatial_id: u8,
}

/// A decoder of one stream of any codec.
///
/// Push a packet, then take every picture it made due:
///
/// ```no_run
/// # fn packets() -> Vec<(Vec<u8>, i64)> { Vec::new() }
/// use nc_decoder::{Codec, Decoder};
///
/// # fn main() -> nc_decoder::Result<()> {
/// let mut decoder = Decoder::new(Codec::Hevc)?;
/// for (packet, time) in packets() {
///     decoder.push(&packet, time)?;
///     while let Some(picture) = decoder.next_picture() {
///         println!("{} {:?}", picture.time, picture.frame.size());
///     }
/// }
/// decoder.flush()?;
/// while let Some(picture) = decoder.next_picture() {
///     println!("{} {:?}", picture.time, picture.frame.size());
/// }
/// # Ok(())
/// # }
/// ```
///
/// Pictures come in display order. Those still due at the next
/// [`push`](Self::push) are dropped, so memory stays bounded whatever the
/// caller does.
///
/// After an error the decoder can go on with the next packet; pictures that
/// depend on what was lost are refused where the stream reveals it, and
/// otherwise wrong until the next key frame. [`reset`](Self::reset) and a key
/// frame always give right ones.
#[derive(Debug)]
pub struct Decoder {
    codec: Codec,
    framing: Framing,
    inner: Box<dyn CodecDecoder>,
}

impl Decoder {
    /// A decoder of `codec` whose packets are Annex B access units (H.264,
    /// HEVC, VVC), temporal units (AV1, AV2) or frames and superframes (VP9),
    /// which carry their parameter sets.
    ///
    /// # Errors
    /// [`DecodeError::Unsupported`](nc_common::decode::DecodeError) for a codec
    /// this build leaves out.
    pub fn new(codec: Codec) -> Result<Self> {
        Ok(Self {
            codec,
            framing: Framing::of(codec),
            inner: codecs::decoder(codec)?,
        })
    }

    /// A decoder of a stream stored in MP4 or Matroska: `record` is the payload
    /// of its `avcC`, `hvcC`, `vvcC`, `av1C` or `vpcC` box, or its
    /// `CodecPrivate`. H.264, HEVC and VVC packets then hold length-prefixed
    /// NAL units, as such files do.
    ///
    /// # Errors
    /// As [`Self::new`]; a malformed record or parameter set; AV2, which has no
    /// record.
    pub fn with_config(codec: Codec, record: &[u8]) -> Result<Self> {
        let config = config::parse(codec, record)?;
        let mut decoder = Self::new(codec)?;
        decoder.framing = config.framing;
        decoder.inner.configure(&config.parameters)?;
        Ok(decoder)
    }

    /// The codec it decodes.
    #[must_use]
    pub fn codec(&self) -> Codec {
        self.codec
    }

    /// Decode one packet, in decoding order, with a `time` of the caller's
    /// choice, which comes back with its picture
    /// ([`next_picture`](Self::next_picture)). Returns whether the packet holds
    /// a coded picture: `false` for parameter sets alone, which are kept.
    ///
    /// # Errors
    /// Malformed, truncated or unsupported data, a picture whose references or
    /// key frame are missing, and a picture that is not all there.
    pub fn push(&mut self, packet: &[u8], time: i64) -> Result<bool> {
        self.drop_due();
        self.inner.decode(packet, self.framing, time)
    }

    /// [`push`](Self::push) a packet needed only for later ones: its picture is
    /// not given out, and only the work that later pictures depend on is done. To
    /// fetch one picture of a stored stream, start at the key frame before it,
    /// push what lies between so, then the picture's own packet with
    /// [`push`](Self::push), and [`flush`](Self::flush). It has the samples a full
    /// decode gives it.
    ///
    /// A picture nothing refers to is skipped, but not in VP9, where the next
    /// frame may use its motion vectors: there its syntax alone is read. Of the
    /// others, AV1 and AV2 leave out the film grain. Mark both packets of a frame
    /// coded as two fields, or neither.
    ///
    /// # Errors
    /// As [`push`](Self::push). A picture that is skipped is not checked.
    pub fn push_unshown(&mut self, packet: &[u8]) -> Result<bool> {
        self.drop_due();
        self.inner.decode_unshown(packet, self.framing)
    }

    /// Decode one NAL unit (without start code or length) of an H.264, HEVC or
    /// VVC stream that is not split into packets, such as a raw file: a picture
    /// ends where the next begins or at [`flush`](Self::flush). `time` is that
    /// of the pictures it starts.
    ///
    /// # Errors
    /// As [`Self::push`]; `Unsupported` for the other codecs.
    pub fn push_nal(&mut self, nal: &[u8], time: i64) -> Result<()> {
        self.drop_due();
        self.inner.decode_nal(nal, time)
    }

    /// The next picture due, in display order; `None` when the rest wait for
    /// more packets.
    pub fn next_picture(&mut self) -> Option<TimedPicture<'_>> {
        if self.inner.advance() {
            self.inner.current()
        } else {
            None
        }
    }

    /// Make every picture still waiting due: the stream ends here, or their
    /// time has come and one before them was lost.
    ///
    /// # Errors
    /// A last picture that is not all there.
    pub fn flush(&mut self) -> Result<()> {
        self.inner.flush()
    }

    /// Jump: forget every picture, and go on with the next packet, which must
    /// be a key frame, anywhere in the stream. The parameter sets seen so far
    /// (and the configuration record's) and the settings stay. What follows is
    /// what a new decoder would give.
    pub fn reset(&mut self) {
        self.inner.restart();
    }

    /// Select what a layered stream shows: an AV1 operating point (`0..=31`),
    /// or a VP9 one (0 all spatial layers, 1 and 2 one and two fewer). Without
    /// this call everything is decoded and the highest layer present shown; a
    /// VP9 point, 0 included, shows its own layer alone, and nothing for a
    /// packet without it, and needs a profile 0 stream.
    ///
    /// # Errors
    /// A point out of range, or above 0 for a codec without them.
    pub fn set_operating_point(&mut self, operating_point: u8) -> Result<()> {
        self.inner.set_operating_point(operating_point)
    }

    /// Give out every spatial layer of a packet of a layered AV1 or VP9 stream
    /// (8-bit), lowest first, rather than the highest alone (the default).
    pub fn set_all_layers(&mut self, all: bool) {
        self.inner.set_all_layers(all);
    }

    /// Show AV1 pictures with the film grain they signal (the default) or
    /// without. No picture later depends on it.
    pub fn set_film_grain(&mut self, apply: bool) {
        self.inner.set_film_grain(apply);
    }

    /// Keep to `limits` from the next picture on: one beyond them fails with
    /// [`nc_common::decode::DecodeError::LimitExceeded`] before anything is
    /// allocated for it. The default sets none ([`DecodeLimits`]).
    pub fn set_limits(&mut self, limits: DecodeLimits) {
        self.inner.set_limits(limits);
    }

    fn drop_due(&mut self) {
        while self.inner.advance() {}
    }
}
