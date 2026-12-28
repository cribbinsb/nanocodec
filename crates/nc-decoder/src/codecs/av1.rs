//! AV1: each temporal unit shows its picture (or one of each spatial layer)
//! at once.

use std::collections::VecDeque;

use nc_common::decode::Result;
use nc_common::{DecodeLimits, Picture, ShownFrame, ShownPicture};

use super::CodecDecoder;
use crate::decoder::TimedPicture;
use crate::framing::Framing;

/// The AV1 decoder and the picture lent from it.
#[derive(Debug, Default)]
pub(super) struct Av1 {
    decoder: nc_av1::Decoder,
    /// The time of the last packet.
    time: i64,
    all_layers: bool,
    /// Whether the last packet's picture is due, or lent.
    due: bool,
    lent: bool,
    /// With all layers: those due, and the one lent, with their `spatial_id`s.
    layers: VecDeque<(Picture, u8)>,
    layer: Option<(Picture, u8)>,
}

impl CodecDecoder for Av1 {
    fn configure(&mut self, parameters: &[&[u8]]) -> Result<()> {
        parameters
            .iter()
            .try_for_each(|obus| self.decoder.configure(obus))
    }

    fn decode(&mut self, packet: &[u8], _framing: Framing, time: i64) -> Result<bool> {
        self.time = time;
        if self.all_layers {
            self.layers = self.decoder.decode_all_layers(packet)?.into();
        } else {
            self.due = self.decoder.decode_any_depth(packet)?;
        }
        Ok(true)
    }

    fn decode_unshown(&mut self, packet: &[u8], _framing: Framing) -> Result<bool> {
        self.decoder.decode_unshown(packet).map(|()| true)
    }

    fn advance(&mut self) -> bool {
        if let Some((picture, _)) = self.layer.take() {
            self.decoder.recycle(picture);
        }
        self.layer = self.layers.pop_front();
        self.lent = std::mem::take(&mut self.due);
        self.lent || self.layer.is_some()
    }

    fn current(&self) -> Option<TimedPicture<'_>> {
        let (frame, spatial_id) = match &self.layer {
            Some((picture, layer)) => (ShownFrame::Eight(ShownPicture::whole(picture)), *layer),
            None if self.lent => (
                self.decoder.shown_frame()?,
                self.decoder.shown_spatial_id().unwrap_or(0),
            ),
            None => return None,
        };
        Some(TimedPicture {
            time: self.time,
            frame,
            colour: self.decoder.colour().unwrap_or_default(),
            monochrome: self.decoder.is_monochrome(),
            spatial_id,
        })
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }

    fn restart(&mut self) {
        while self.advance() {}
        self.decoder.restart();
    }

    fn set_operating_point(&mut self, operating_point: u8) -> Result<()> {
        self.decoder.set_operating_point(operating_point)
    }

    fn set_all_layers(&mut self, all: bool) {
        self.all_layers = all;
    }

    fn set_film_grain(&mut self, apply: bool) {
        self.decoder.set_film_grain(apply);
    }

    fn set_limits(&mut self, limits: DecodeLimits) {
        self.decoder.set_limits(limits);
    }
}
