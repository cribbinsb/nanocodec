//! VP9 picture pipeline connected to shared GOP planning and rate control.
//!
//! VP9 currently owns its 8x8/16x16 search and traversal. The engine therefore
//! bypasses shared motion/partition work while retaining reference management,
//! quantizer selection, force-keyframe handling and measured rate feedback.
use nc_common::{Picture, PlaneIndex};
use nc_encoder::Block;
use nc_encoder::ConfigError;
use nc_encoder::{BlockDecision, Codec, CodecBackend, EncoderConfig, FramePlan, FrameType};

/// Experimental scalar VP9 backend with forward prediction.
#[derive(Debug)]
pub struct Vp9Backend {
    params: crate::search::SearchParams,
}

impl CodecBackend for Vp9Backend {
    const OWN_PICTURE_PIPELINE: bool = true;
    const PARAM_SPECS: &'static [&'static [nc_encoder::ParamSpec]] =
        &[crate::search::SearchParams::SPECS];

    fn new(config: &EncoderConfig) -> Result<Self, ConfigError> {
        if config.codec != Codec::Vp9 {
            return Err(ConfigError::Unsupported("VP9 backend requires VP9 codec"));
        }
        if config.signal.colour != nc_common::ColourInfo::default() {
            return Err(ConfigError::Unsupported(
                "VP9 colour metadata overrides are not yet supported",
            ));
        }
        if config.width > 4096
            || config.height > 4096
            || config.width == 0
            || config.height == 0
            || !config.width.is_multiple_of(8)
            || !config.height.is_multiple_of(8)
        {
            return Err(ConfigError::Dimensions {
                width: config.width,
                height: config.height,
                multiple: 8,
            });
        }
        if config.quantizer > 255 {
            return Err(ConfigError::Quantizer {
                value: config.quantizer,
                min: 0,
                max: 255,
            });
        }
        if config.block_log2 != 3 {
            return Err(ConfigError::BlockSize(config.block_log2));
        }
        config
            .params
            .validate(Self::PARAM_SPECS)
            .map_err(ConfigError::Param)?;
        if config.key_qp_offset.is_some() {
            return Err(ConfigError::Unsupported(
                "VP9 does not yet support key-QP overrides",
            ));
        }
        Ok(Self {
            params: crate::search::SearchParams::from_overrides(&config.params),
        })
    }
    fn superblock_log2(&self) -> u8 {
        6
    }
    fn min_block_log2(&self) -> u8 {
        3
    }
    fn supports_inter(&self) -> bool {
        true
    }
    fn rate_control_quantizer_step(&self, quantizer: u32) -> f64 {
        f64::from(crate::tables::AC_QUANT[quantizer.min(255) as usize])
    }
    fn encode_picture(
        &mut self,
        plan: &FramePlan,
        source: &Picture,
        reference: Option<&Picture>,
        recon: &mut Picture,
    ) -> Vec<u8> {
        let encoded = if plan.frame_type == FrameType::Key {
            crate::intra::encode_keyframe(source, plan.quantizer as u8)
        } else {
            crate::inter::encode_inter_with_params(
                source,
                reference.expect("planned inter reference"),
                plan.quantizer as u8,
                self.params,
            )
        }
        .expect("validated VP9 encoder configuration");
        for plane in PlaneIndex::ALL {
            let input = encoded.reconstruction.plane(plane).view();
            let mut output = recon.plane_mut(plane).view_mut();
            for y in 0..input.height() {
                output.row_mut(y).copy_from_slice(input.row(y));
            }
        }
        encoded.packet
    }
    fn begin_frame(&mut self, _plan: &FramePlan) {}
    fn begin_superblock(&mut self, _x: usize, _y: usize) {
        unreachable!("picture pipeline")
    }
    fn write_partition(&mut self, _node: &Block, _split: bool) {
        unreachable!("picture pipeline")
    }
    fn encode_block(
        &mut self,
        _block: &Block,
        _decision: &BlockDecision,
        _source: &Picture,
        _reference: Option<&Picture>,
        _recon: &mut Picture,
    ) {
        unreachable!("picture pipeline")
    }
    fn end_frame(&mut self) -> Vec<u8> {
        unreachable!("picture pipeline")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_encoder::{Encoder, FrameRate, ParamOverrides, RateControlConfig};

    fn config() -> EncoderConfig {
        EncoderConfig {
            codec: Codec::Vp9,
            width: 16,
            height: 16,
            frame_rate: FrameRate { num: 30, den: 1 },
            quantizer: 0,
            intra_period: 30,
            temporal_layers: 1,
            block_log2: 3,
            key_qp_offset: None,
            signal: nc_encoder::StreamSignal::default(),
            params: ParamOverrides::default(),
        }
    }
    fn bytes(picture: &Picture) -> Vec<u8> {
        let mut bytes = Vec::new();
        nc_common::yuv::write_frame(&mut bytes, picture).unwrap();
        bytes
    }
    #[test]
    fn shared_engine_references_forced_keys_and_written_input() {
        let mut encoder = Encoder::<Vp9Backend>::new(config()).unwrap();
        let mut decoder = crate::stream::Decoder::new();
        for frame in 0..4 {
            let picture = encoder.source_mut();
            for plane in PlaneIndex::ALL {
                let mut view = picture.plane_mut(plane).view_mut();
                for y in 0..view.height() {
                    view.row_mut(y).fill(60 + frame * 4);
                }
            }
            let source = bytes(encoder.source_mut());
            if frame == 2 {
                encoder.request_keyframe();
            }
            let encoded = encoder.encode_written();
            assert_eq!(
                encoded.metadata.frame_type == FrameType::Key,
                frame == 0 || frame == 2
            );
            let decoded = decoder.decode(&encoded.data).unwrap();
            assert_eq!(bytes(&decoded), bytes(encoder.reconstruction()));
            assert_eq!(bytes(&decoded), source);
        }
    }
    #[test]
    fn shared_rate_feedback_reconfigures_and_fixed_quantizer_returns() {
        let mut encoder = Encoder::<Vp9Backend>::new(config()).unwrap();
        let source = Picture::new(16, 16, 0).unwrap();
        let mut rc = RateControlConfig::new(80_000);
        rc.min_quantizer = Some(40);
        rc.max_quantizer = Some(180);
        encoder.set_rate_control(rc).unwrap();
        let first = encoder.encode(&source);
        assert!((40..=180).contains(&first.metadata.quantizer));
        assert!(encoder.rate_control_stats().is_some());
        rc.target_bps = 40_000;
        encoder.set_rate_control(rc).unwrap();
        let second = encoder.encode(&source);
        assert!((40..=180).contains(&second.metadata.quantizer));
        encoder.disable_rate_control();
        assert_eq!(encoder.encode(&source).metadata.quantizer, 0);
        assert!(encoder.rate_control_stats().is_none());
    }
    #[test]
    fn accepts_and_validates_search_tuning() {
        let mut config = config();
        config.params.set("vp9.exhaustive_search", 1.0);
        config.params.set("vp9.early_sse_per_lambda", 0.375);
        config.params.set("vp9.diamond_passes", 3.0);
        let backend = Vp9Backend::new(&config).unwrap();
        assert_eq!(backend.params.early_sse_per_lambda, 0.375);
        assert!(Encoder::<Vp9Backend>::new(config.clone()).is_ok());
        config.params.set("vp9.early_sse_per_lambda", -0.1);
        assert!(Encoder::<Vp9Backend>::new(config).is_err());
    }

    #[test]
    fn rejects_unimplemented_features() {
        let mut config = config();
        config.temporal_layers = 2;
        assert!(Encoder::<Vp9Backend>::new(config.clone()).is_err());
        config.temporal_layers = 1;
        config.params.set("planner.intra_plan", 1.0);
        assert!(Encoder::<Vp9Backend>::new(config).is_err());
    }
}
