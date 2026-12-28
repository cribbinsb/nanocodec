//! H.264 and HEVC: NAL units in, pictures out in display order, each sharing
//! its buffer with the decoder's references.

use std::fmt::Debug;

use nc_common::decode::Result;
use nc_common::{DecodeLimits, DecodedPicture};

use super::{CodecDecoder, lend, wanted};
use crate::decoder::TimedPicture;
use crate::framing::Framing;

/// The calls the two codecs' decoders share.
pub(super) trait NalDecoder: Debug + Default + Send {
    fn decode_access_unit(&mut self, units: &[&[u8]]) -> Result<bool>;
    fn push_nal(&mut self, nal: &[u8]) -> Result<()>;
    fn next_output(&mut self) -> Option<DecodedPicture>;
    fn flush(&mut self) -> Result<()>;
    fn restart(&mut self);
    fn set_limits(&mut self, limits: DecodeLimits);
    fn set_time(&mut self, time: i64);
    fn set_wanted(&mut self, wanted: bool);
}

/// [`NalDecoder`] for a codec crate's decoder, whose calls have those names.
macro_rules! nal_decoder {
    ($decoder:ty, |$flushed:ident| $flush:expr) => {
        impl NalDecoder for $decoder {
            fn decode_access_unit(&mut self, units: &[&[u8]]) -> Result<bool> {
                self.decode_access_unit(units)
            }
            fn push_nal(&mut self, nal: &[u8]) -> Result<()> {
                self.push_nal(nal)
            }
            fn next_output(&mut self) -> Option<DecodedPicture> {
                self.next_output()
            }
            fn flush(&mut self) -> Result<()> {
                let $flushed = self;
                $flush
            }
            fn set_limits(&mut self, limits: DecodeLimits) {
                <$decoder>::set_limits(self, limits);
            }
            fn restart(&mut self) {
                self.restart();
            }
            fn set_time(&mut self, time: i64) {
                self.set_time(time);
            }
            fn set_wanted(&mut self, wanted: bool) {
                self.set_wanted(wanted);
            }
        }
    };
}

#[cfg(feature = "h264")]
nal_decoder!(nc_h264::Decoder, |decoder| {
    decoder.flush();
    Ok(())
});
#[cfg(feature = "hevc")]
nal_decoder!(nc_hevc::Decoder, |decoder| decoder.flush());

/// A decoder of NAL units and the picture lent from it.
#[derive(Debug, Default)]
pub(super) struct Reordered<D> {
    decoder: D,
    /// Its buffer returns to the decoder when this is dropped.
    current: Option<DecodedPicture>,
}

impl<D: NalDecoder> CodecDecoder for Reordered<D> {
    fn configure(&mut self, parameters: &[&[u8]]) -> Result<()> {
        self.decoder.decode_access_unit(parameters).map(|_| ())
    }

    fn decode(&mut self, packet: &[u8], framing: Framing, time: i64) -> Result<bool> {
        self.decoder.set_time(time);
        self.decoder.decode_access_unit(&framing.units(packet)?)
    }

    fn decode_unshown(&mut self, packet: &[u8], framing: Framing) -> Result<bool> {
        let units = framing.units(packet)?;
        self.decoder.set_wanted(false);
        let decoded = self.decoder.decode_access_unit(&units);
        self.decoder.set_wanted(true);
        decoded
    }

    fn decode_nal(&mut self, nal: &[u8], time: i64) -> Result<()> {
        self.decoder.set_time(time);
        self.decoder.push_nal(nal)
    }

    fn advance(&mut self) -> bool {
        self.current = None;
        self.current = std::iter::from_fn(|| self.decoder.next_output()).find(wanted);
        self.current.is_some()
    }

    fn current(&self) -> Option<TimedPicture<'_>> {
        self.current.as_ref().map(lend)
    }

    fn flush(&mut self) -> Result<()> {
        self.decoder.flush()
    }

    fn set_limits(&mut self, limits: DecodeLimits) {
        self.decoder.set_limits(limits);
    }

    fn restart(&mut self) {
        self.current = None;
        self.decoder.restart();
    }
}
