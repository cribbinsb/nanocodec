//! AV2: a temporal unit may show several pictures, or hold some back for a
//! later one.

use nc_common::DecodeLimits;
use nc_common::decode::Result;

use super::CodecDecoder;
use crate::decoder::TimedPicture;
use crate::framing::Framing;

/// The AV2 decoder, which shows the picture lent.
#[derive(Debug, Default)]
pub(super) struct Av2 {
    decoder: nc_av2::Decoder,
}

impl CodecDecoder for Av2 {
    fn configure(&mut self, _parameters: &[&[u8]]) -> Result<()> {
        Ok(())
    }

    fn decode(&mut self, packet: &[u8], _framing: Framing, time: i64) -> Result<bool> {
        self.decoder.set_time(time);
        self.decoder.decode_unit(packet).map(|()| true)
    }

    fn decode_unshown(&mut self, packet: &[u8], _framing: Framing) -> Result<bool> {
        self.decoder.set_wanted(false);
        let decoded = self.decoder.decode_unit(packet);
        self.decoder.set_wanted(true);
        decoded.map(|()| true)
    }

    fn advance(&mut self) -> bool {
        self.decoder.next_output()
    }

    fn current(&self) -> Option<TimedPicture<'_>> {
        Some(TimedPicture {
            time: self.decoder.shown_time(),
            frame: self.decoder.shown_frame()?,
            colour: self.decoder.colour(),
            monochrome: self.decoder.is_monochrome(),
            spatial_id: 0,
        })
    }

    fn flush(&mut self) -> Result<()> {
        self.decoder.flush()
    }

    fn set_limits(&mut self, limits: DecodeLimits) {
        self.decoder.set_limits(limits);
    }

    fn restart(&mut self) {
        self.decoder.restart();
    }
}
