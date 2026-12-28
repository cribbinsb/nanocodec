//! VVC: streams of our own encoder show each picture as it is decoded, other
//! streams' pictures come out in display order.

use nc_common::decode::Result;
use nc_common::{DecodeLimits, DecodedPicture, ShownFrame};

use super::{CodecDecoder, lend, wanted};
use crate::decoder::TimedPicture;
use crate::framing::Framing;

/// The VVC decoder and the picture lent from it.
#[derive(Debug, Default)]
pub(super) struct Vvc {
    decoder: nc_vvc::Decoder,
    /// The time of the last packet.
    time: i64,
    /// The last packet's picture, shown in decoding order, is due.
    due: bool,
    current: Current,
}

/// The picture lent.
#[derive(Debug, Default)]
enum Current {
    #[default]
    None,
    /// The one the decoder shows, in decoding order.
    Shown,
    /// One in display order.
    Output(DecodedPicture),
}

impl CodecDecoder for Vvc {
    fn configure(&mut self, parameters: &[&[u8]]) -> Result<()> {
        self.decoder.decode_access_unit(parameters).map(|_| ())
    }

    fn decode(&mut self, packet: &[u8], framing: Framing, time: i64) -> Result<bool> {
        self.time = time;
        self.decoder.set_time(time);
        let coded = self.decoder.decode_access_unit(&framing.units(packet)?)?;
        // A general stream's pictures come from the output queue alone.
        self.due = self.decoder.shown().is_some();
        Ok(coded)
    }

    fn decode_unshown(&mut self, packet: &[u8], framing: Framing) -> Result<bool> {
        self.due = false;
        let units = framing.units(packet)?;
        self.decoder.set_wanted(false);
        let decoded = self.decoder.decode_access_unit(&units);
        self.decoder.set_wanted(true);
        decoded
    }

    fn decode_nal(&mut self, nal: &[u8], time: i64) -> Result<()> {
        self.time = time;
        self.decoder.set_time(time);
        self.due = self.decoder.push_nal_shown(nal)?;
        Ok(())
    }

    fn advance(&mut self) -> bool {
        self.current = Current::None;
        self.current = if std::mem::take(&mut self.due) {
            Current::Shown
        } else {
            match std::iter::from_fn(|| self.decoder.next_output()).find(wanted) {
                Some(picture) => Current::Output(picture),
                None => return false,
            }
        };
        true
    }

    fn current(&self) -> Option<TimedPicture<'_>> {
        match &self.current {
            Current::None => None,
            Current::Shown => Some(TimedPicture {
                time: self.time,
                frame: ShownFrame::Eight(self.decoder.shown()?),
                colour: self.decoder.colour(),
                monochrome: false,
                spatial_id: 0,
            }),
            Current::Output(picture) => Some(lend(picture)),
        }
    }

    fn flush(&mut self) -> Result<()> {
        self.decoder.flush()
    }

    fn set_limits(&mut self, limits: DecodeLimits) {
        self.decoder.set_limits(limits);
    }

    fn restart(&mut self) {
        self.due = false;
        self.current = Current::None;
        self.decoder.restart();
    }
}
