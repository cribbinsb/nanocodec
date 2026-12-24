//! `--layer-md5`: one line per coded picture of each spatial layer, with its size and
//! the hash of its reconstruction. In a spatial stream with a frame of delay the
//! lines follow the units sent: the picture each layer of a unit shows, and what the
//! layer's bytes in that unit need.

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;

use nc_common::Picture;
use nc_encoder::{CodecBackend, EncodedFrame, Encoder, LayerFrameMetadata, SentUnit};

use crate::{md5, stdio};

pub struct LayerLog {
    out: stdio::Output,
    /// The layer pictures not shown by a unit yet, by input and spatial layer, in a
    /// spatial stream with a frame of delay.
    waiting: Option<HashMap<(u64, u8), PictureFacts>>,
}

/// What a line says of a reconstruction.
struct PictureFacts {
    width: usize,
    height: usize,
    md5: String,
}

impl PictureFacts {
    fn of(picture: &Picture) -> Self {
        Self {
            width: picture.width(),
            height: picture.height(),
            md5: md5::picture(picture),
        }
    }
}

impl LayerLog {
    pub fn create<B: CodecBackend>(path: &Path, encoder: &Encoder<B>) -> Result<Self, String> {
        let mut out = stdio::create(path)?;
        writeln!(
            out,
            "tu,spatial_id,temporal_layer,frame_type,width,height,bytes,md5,droppable,op_mask,inter_layer_ref"
        )
        .map_err(|e| e.to_string())?;
        let waits = nc_encoder::delays_output(&encoder.config().params)
            && encoder.spatial_config().is_some();
        Ok(Self {
            out,
            waiting: waits.then(HashMap::new),
        })
    }

    /// `frame`, the picture of input `index`, was coded: before the units it completes
    /// are [`Self::sent`].
    pub fn coded<B: CodecBackend>(
        &mut self,
        index: u32,
        frame: &EncodedFrame,
        encoder: &Encoder<B>,
    ) -> Result<(), String> {
        if frame.layers.is_empty() {
            let facts = PictureFacts::of(encoder.reconstruction());
            return writeln!(
                self.out,
                "{index},0,{},{:?},{},{},{},{},0,1,0",
                frame.metadata.temporal_layer,
                frame.metadata.frame_type,
                facts.width,
                facts.height,
                frame.data.len(),
                facts.md5
            )
            .map_err(|e| e.to_string());
        }
        for layer in &frame.layers {
            let picture = encoder
                .layer_reconstruction(layer.spatial_id)
                .ok_or("missing spatial layer reconstruction")?;
            let facts = PictureFacts::of(picture);
            if let Some(waiting) = &mut self.waiting {
                waiting.insert((frame.metadata.input, layer.spatial_id), facts);
            } else {
                self.write(index.into(), layer, &facts)?;
            }
        }
        Ok(())
    }

    /// `unit` was sent.
    pub fn sent(&mut self, unit: &SentUnit) -> Result<(), String> {
        let input = unit.shows.input;
        for layer in &unit.layers {
            let waiting = self.waiting.as_mut();
            if let Some(facts) = waiting.and_then(|w| w.remove(&(input, layer.spatial_id))) {
                self.write(input, layer, &facts)?;
            }
        }
        Ok(())
    }

    fn write(
        &mut self,
        index: u64,
        layer: &LayerFrameMetadata,
        facts: &PictureFacts,
    ) -> Result<(), String> {
        writeln!(
            self.out,
            "{index},{},{},{:?},{},{},{},{},{},{},{}",
            layer.spatial_id,
            layer.temporal_layer,
            layer.frame_type,
            facts.width,
            facts.height,
            layer.byte_len,
            facts.md5,
            u8::from(layer.droppable),
            layer.operating_point_mask,
            u8::from(layer.inter_layer_ref)
        )
        .map_err(|e| e.to_string())
    }

    pub fn finish(mut self) -> Result<(), String> {
        self.out.flush().map_err(|e| e.to_string())
    }
}
