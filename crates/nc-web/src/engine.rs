//! The engine behind a [`BrowserEncoder`](crate::BrowserEncoder): one
//! `nc_encoder::Encoder` of the stream's codec, called alike for all of them.

use nc_common::{Picture, RawFrame};
use nc_encoder::{
    Codec, CodecBackend, ConfigError, EncodedFrame, Encoder, EncoderConfig, RateControlConfig,
    RateControlError, RateControlStats, SentUnits,
};
use nc_rtp::LayerStructure;

/// One encoder instance per codec.
#[derive(Debug)]
pub(crate) enum EncoderKind {
    H264(Box<Encoder<nc_h264::H264Backend>>),
    Hevc(Box<Encoder<nc_hevc::HevcBackend>>),
    Av1(Box<Encoder<nc_av1::Av1Backend>>),
    Vp9(Box<Encoder<nc_vp9::Vp9Backend>>),
    Av2(Box<Encoder<nc_av2::Av2Backend>>),
    Vvc(Box<Encoder<nc_vvc::VvcBackend>>),
}

/// `$call` on whichever encoder `$kind` holds.
macro_rules! with_encoder {
    ($kind:expr, $e:ident => $call:expr) => {
        match $kind {
            EncoderKind::H264($e) => $call,
            EncoderKind::Hevc($e) => $call,
            EncoderKind::Av1($e) => $call,
            EncoderKind::Vp9($e) => $call,
            EncoderKind::Av2($e) => $call,
            EncoderKind::Vvc($e) => $call,
        }
    };
}

impl EncoderKind {
    /// An encoder for any stream, one with a frame of delay too.
    pub(crate) fn new(config: EncoderConfig) -> Result<Self, ConfigError> {
        Ok(match config.codec {
            Codec::H264 => Self::H264(untraced(config)?),
            Codec::Hevc => Self::Hevc(untraced(config)?),
            Codec::Av1 => Self::Av1(untraced(config)?),
            Codec::Vp9 => Self::Vp9(untraced(config)?),
            Codec::Av2 => Self::Av2(untraced(config)?),
            Codec::Vvc => Self::Vvc(untraced(config)?),
        })
    }

    /// What turns this encoder's frames into the units to send.
    pub(crate) fn sent_units(&self) -> SentUnits {
        with_encoder!(self, e => SentUnits::new(e))
    }

    /// Whether pictures leave one input after their own.
    pub(crate) fn delays_output(&self) -> bool {
        with_encoder!(self, e => nc_encoder::delays_output(&e.config().params))
    }

    pub(crate) fn set_rate_control(
        &mut self,
        config: RateControlConfig,
    ) -> Result<(), RateControlError> {
        with_encoder!(self, e => e.set_rate_control(config))
    }

    pub(crate) fn request_keyframe(&mut self) {
        with_encoder!(self, e => e.request_keyframe());
    }

    pub(crate) fn set_packet_loss_rate(&mut self, loss_rate: f32) {
        with_encoder!(self, e => e.set_packet_loss_rate(loss_rate));
    }

    pub(crate) fn disable_rate_control(&mut self) {
        with_encoder!(self, e => e.disable_rate_control());
    }

    pub(crate) fn rate_control_stats(&self) -> Option<RateControlStats> {
        with_encoder!(self, e => e.rate_control_stats())
    }

    pub(crate) fn wants_look_ahead(&self) -> bool {
        with_encoder!(self, e => e.wants_look_ahead())
    }

    pub(crate) fn look_ahead(&mut self, next: &Picture) -> Result<(), nc_common::Error> {
        with_encoder!(self, e => e.look_ahead(&RawFrame::from_picture(next)))
    }

    /// The receiver is missing layer picture `spatial_id` of temporal unit
    /// `tu_index` (on a single-layer stream: frame `tu_index`).
    pub(crate) fn report_layer_loss(&mut self, tu_index: u64, spatial_id: u8) {
        with_encoder!(self, e => e.report_layer_loss(tu_index, spatial_id));
    }

    /// The receiver decoded layer picture `spatial_id` of temporal unit `tu_index`.
    pub(crate) fn acknowledge_layer(&mut self, tu_index: u64, spatial_id: u8) {
        with_encoder!(self, e => e.acknowledge_layer(tu_index, spatial_id));
    }

    /// The stream's RTP layer structure (`nc_encoder::rtp_layer_structure`).
    pub(crate) fn rtp_layer_structure(&self) -> LayerStructure {
        with_encoder!(self, e => nc_encoder::rtp_layer_structure(e.as_ref()))
    }

    /// Give the encoder `source`, one nominal frame interval after the previous
    /// input (`timestamp_us` None) or captured at `timestamp_us`: rate control then
    /// budgets it for the real time since then. Returns what is coded now, in
    /// coding order: one frame, or none, one or two with a frame of delay
    /// (`Encoder::encode_delayed`).
    pub(crate) fn encode(
        &mut self,
        source: &Picture,
        timestamp_us: Option<i64>,
    ) -> Result<Vec<EncodedFrame>, nc_common::Error> {
        let source = RawFrame::from_picture(source);
        with_encoder!(self, e => {
            let first = e.encode_delayed(&source, timestamp_us)?;
            Ok(first
                .into_iter()
                .chain(std::iter::from_fn(|| e.encode_waiting()))
                .collect())
        })
    }

    /// The end of the stream: the last input, if it still waits for a next one.
    pub(crate) fn finish(&mut self) -> Option<EncodedFrame> {
        with_encoder!(self, e => e.finish_delayed())
    }
}

#[cfg(test)]
impl EncoderKind {
    /// [`Self::encode`], or [`Self::finish`] without a source, with each frame's
    /// reconstruction in each spatial layer.
    pub(crate) fn encode_reconstructed(
        &mut self,
        source: Option<&Picture>,
    ) -> Vec<(EncodedFrame, Vec<Picture>)> {
        with_encoder!(self, e => {
            let mut coded = match source {
                Some(source) => e.encode_delayed(&RawFrame::from_picture(source), None).unwrap(),
                None => e.finish_delayed(),
            };
            let mut frames = Vec::new();
            while let Some(frame) = coded {
                let mut layers: Vec<Picture> = (0..nc_encoder::MAX_SPATIAL_LAYERS as u8)
                    .map_while(|layer| e.layer_reconstruction(layer).cloned())
                    .collect();
                if layers.is_empty() {
                    layers.push(e.reconstruction().clone());
                }
                frames.push((frame, layers));
                coded = e.encode_waiting();
            }
            frames
        })
    }
}

/// An encoder for the module: it reports no rate-control plan trace
/// (`Encoder::set_rate_trace`), so the spatial hint is measured only where
/// rate control reads it.
fn untraced<B: CodecBackend>(config: EncoderConfig) -> Result<Box<Encoder<B>>, ConfigError> {
    let mut encoder = Box::new(Encoder::new_delayed(config)?);
    encoder.set_rate_trace(false);
    Ok(encoder)
}
