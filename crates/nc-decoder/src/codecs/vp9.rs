//! VP9: each packet shows its picture (or one of each spatial layer) at once,
//! or none.

use std::collections::VecDeque;

use nc_common::decode::Result;
use nc_common::{BitDepths, DecodeLimits, ShownFrame, ShownPicture};
use nc_vp9::{DecodedFrame, ShownVp9Frame};

use super::CodecDecoder;
use crate::decoder::TimedPicture;
use crate::framing::Framing;

/// The VP9 decoder and the picture lent from it.
#[derive(Debug, Default)]
pub(super) struct Vp9 {
    decoder: nc_vp9::Decoder,
    /// The time of the last packet.
    time: i64,
    all_layers: bool,
    /// Whether the last packet's picture is due, or lent.
    due: bool,
    lent: bool,
    /// With all layers: those due, and the one lent.
    layers: VecDeque<DecodedFrame>,
    layer: Option<DecodedFrame>,
}

impl Vp9 {
    /// The visible samples lent: odd sizes crop the picture.
    fn frame(&self) -> Option<ShownFrame<'_>> {
        if let Some(layer) = &self.layer {
            let size = (layer.width, layer.height);
            return ShownPicture::window(&layer.picture, (0, 0), size).map(ShownFrame::Eight);
        }
        match self.decoder.shown_vp9_frame().filter(|_| self.lent)? {
            ShownVp9Frame::Eight(picture, size) => {
                ShownPicture::window(picture, (0, 0), size).map(ShownFrame::Eight)
            }
            ShownVp9Frame::High(picture, size, depth) => {
                let depths = BitDepths {
                    luma: depth,
                    chroma: depth,
                };
                ShownPicture::window(picture, (0, 0), size)
                    .map(|shown| ShownFrame::High(shown, depths))
            }
        }
    }
}

impl CodecDecoder for Vp9 {
    fn configure(&mut self, _parameters: &[&[u8]]) -> Result<()> {
        Ok(())
    }

    fn decode(&mut self, packet: &[u8], _framing: Framing, time: i64) -> Result<bool> {
        self.time = time;
        if self.all_layers {
            self.layers = self.decoder.decode_all_layers(packet)?.into();
        } else {
            self.due = self.decoder.decode_kept(packet)?;
        }
        Ok(true)
    }

    fn decode_unshown(&mut self, packet: &[u8], _framing: Framing) -> Result<bool> {
        self.decoder.decode_unshown(packet).map(|()| true)
    }

    fn advance(&mut self) -> bool {
        if let Some(layer) = self.layer.take() {
            self.decoder.recycle(layer.picture);
        }
        self.layer = self.layers.pop_front();
        self.lent = std::mem::take(&mut self.due);
        self.lent || self.layer.is_some()
    }

    fn current(&self) -> Option<TimedPicture<'_>> {
        Some(TimedPicture {
            time: self.time,
            frame: self.frame()?,
            colour: self.decoder.colour().unwrap_or_default(),
            monochrome: false,
            spatial_id: match &self.layer {
                Some(layer) => layer.spatial_id,
                None => self.decoder.shown_spatial_id().unwrap_or(0),
            },
        })
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }

    fn set_limits(&mut self, limits: DecodeLimits) {
        self.decoder.set_limits(limits);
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
}
