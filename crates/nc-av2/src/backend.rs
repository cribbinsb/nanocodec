//! Experimental AV2 picture pipeline with shared frame planning and rate control.
//! References remain owned by the shared engine; native syntax owns picture coding.
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Block, BlockDecision, Codec, CodecBackend, ConfigError, EncoderConfig, FramePlan, FrameType,
};

nc_encoder::param_group! {
    struct ToolParams ("av2") {
        motion_search: 0.0, [0.0, 1.0], "enable experimental motion search instead of zero-motion prediction",
    }
}

/// Native AV2 forward-video backend. The shared engine owns realtime controls.
#[derive(Debug)]
pub struct Av2Backend {
    order_hint: u16,
    motion: bool,
    search: crate::search::SearchParams,
}

impl CodecBackend for Av2Backend {
    const OWN_PICTURE_PIPELINE: bool = true;
    const PARAM_SPECS: &'static [&'static [nc_encoder::ParamSpec]] =
        &[ToolParams::SPECS, crate::search::SearchParams::SPECS];

    fn new(config: &EncoderConfig) -> std::result::Result<Self, ConfigError> {
        if config.codec != Codec::Av2 {
            return Err(ConfigError::Unsupported("AV2 backend requires AV2 codec"));
        }
        if config.signal.colour != nc_common::ColourInfo::default() {
            return Err(ConfigError::Unsupported(
                "AV2 colour metadata overrides are not yet supported",
            ));
        }
        if config.width == 0
            || config.height == 0
            || config.width > 4096
            || config.height > 4096
            || !config.width.is_multiple_of(8)
            || !config.height.is_multiple_of(8)
            || config.width.div_ceil(64) * config.height.div_ceil(64) > 2304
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
            .validate(&[nc_encoder::engine_specs(), Self::PARAM_SPECS.to_vec()].concat())
            .map_err(ConfigError::Param)?;
        if config.key_qp_offset.is_some() {
            return Err(ConfigError::Unsupported(
                "AV2 does not yet support key-QP overrides",
            ));
        }
        Ok(Self {
            order_hint: 0,
            motion: ToolParams::from_overrides(&config.params).motion_search >= 0.5,
            search: crate::search::SearchParams::from_overrides(&config.params),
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
        f64::from(crate::transform::quantizer_step_q3(quantizer.min(255) as u8)) / 8.0
    }

    fn encode_picture(
        &mut self,
        plan: &FramePlan,
        source: &Picture,
        reference: Option<&Picture>,
        recon: &mut Picture,
    ) -> Vec<u8> {
        let encoded = if plan.frame_type == FrameType::Key {
            crate::intra::encode_keyframe_with_options(
                source,
                plan.quantizer as u8,
                self.search.cdf_adaptation >= 0.5,
                self.search.tx8 >= 0.5,
            )
        } else {
            crate::inter::encode_inter_with_options(
                source,
                reference.expect("planned inter reference"),
                plan.quantizer as u8,
                self.order_hint,
                self.motion,
                self.search,
            )
        }
        .expect("validated AV2 encoder configuration");
        self.order_hint = if plan.frame_type == FrameType::Key {
            1
        } else {
            (self.order_hint + 1) & 255
        };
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
            codec: Codec::Av2,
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
    fn shared_engine_keyframes_and_written_input() {
        let mut encoder = Encoder::<Av2Backend>::new(config()).unwrap();
        let mut decoder = crate::Decoder::default();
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
    fn order_hint_wrap_and_forced_key_keep_reference_chain() {
        let mut config = config();
        config.width = 8;
        config.height = 8;
        config.intra_period = 300;
        let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
        let mut decoder = crate::Decoder::default();
        let mut source = Picture::new(8, 8, 0).unwrap();
        for index in 0..261 {
            source
                .plane_mut(PlaneIndex::Y)
                .view_mut()
                .row_mut(0)
                .fill(index as u8);
            if index == 258 {
                encoder.request_keyframe();
            }
            let packet = encoder.encode(&source);
            assert_eq!(
                packet.metadata.frame_type == FrameType::Key,
                index == 0 || index == 258
            );
            assert_eq!(
                bytes(decoder.decode_ref(&packet.data).unwrap()),
                bytes(&source)
            );
        }
    }

    #[test]
    fn shared_rate_feedback_reconfigures_and_fixed_quantizer_returns() {
        let mut encoder = Encoder::<Av2Backend>::new(config()).unwrap();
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
    fn adaptive_entropy_and_motion_parameters_work_through_shared_engine() {
        for motion in [0.0, 1.0] {
            let mut config = config();
            config.params.set("av2.motion_search", motion);
            config.params.set("av2.cdf_adaptation", 1.0);
            config.params.set("av2.early_sse_per_lambda", 0.0);
            config.params.set("av2.subpel_steps", 2.0);
            let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
            let mut decoder = crate::Decoder::default();
            let mut source = Picture::new(16, 16, 0).unwrap();
            for frame in 0..3 {
                for y in 0..16 {
                    for (x, pixel) in source
                        .plane_mut(PlaneIndex::Y)
                        .view_mut()
                        .row_mut(y)
                        .iter_mut()
                        .enumerate()
                    {
                        *pixel = ((x + frame) * 17 + y * 11) as u8;
                    }
                }
                let packet = encoder.encode(&source);
                assert_eq!(
                    bytes(decoder.decode_ref(&packet.data).unwrap()),
                    bytes(&source)
                );
            }
        }
    }

    #[test]
    fn shared_scene_controls_insert_keys_without_changing_disabled_packets() {
        let mut baseline = Encoder::<Av2Backend>::new(config()).unwrap();
        let mut default_packets = Vec::new();
        for enabled in [false, true] {
            let mut config = config();
            config.width = 64;
            config.height = 64;
            config.params.set("scene.detect", f32::from(enabled));
            config.params.set("rate.cadence_fixed_qp", 0.0);
            assert!(Av2Backend::new(&config).is_ok());
            if !enabled {
                let mut plain = config.clone();
                plain.params = ParamOverrides::default();
                baseline = Encoder::<Av2Backend>::new(plain).unwrap();
            }
            let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
            let mut decoder = crate::Decoder::default();
            for frame in 0..12 {
                for plane in PlaneIndex::ALL {
                    let mut view = encoder.source_mut().plane_mut(plane).view_mut();
                    for y in 0..view.height() {
                        view.row_mut(y).fill(if frame < 8 { 40 } else { 210 });
                    }
                }
                let source = encoder.source_mut().clone();
                if frame == 11 {
                    encoder.request_keyframe();
                    baseline.request_keyframe();
                }
                let encoded = encoder.encode_written();
                assert_eq!(
                    encoded.metadata.frame_type == FrameType::Key,
                    frame == 0 || frame == 11 || (enabled && frame == 8)
                );
                assert_eq!(
                    bytes(decoder.decode_ref(&encoded.data).unwrap()),
                    bytes(&source)
                );
                if !enabled {
                    assert_eq!(encoded.data, baseline.encode(&source).data);
                    default_packets.push(encoded.data);
                } else if frame < 8 {
                    assert_eq!(encoded.data, default_packets[frame]);
                }
            }
        }
        let mut invalid = config();
        invalid.params.set("scene.detect", 2.0);
        assert!(Av2Backend::new(&invalid).is_err());
    }

    #[test]
    fn scene_analysis_preserves_references_across_drops_and_forced_keys() {
        let mut config = config();
        config.width = 64;
        config.height = 64;
        config.params.set("scene.detect", 1.0);
        config.params.set("scene.min_key_interval", 300.0);
        let mut encoder = Encoder::<Av2Backend>::new(config).unwrap();
        let mut decoder = crate::Decoder::default();
        let mut rc = RateControlConfig::new(1_000);
        rc.frame_drop = true;
        rc.buffer_ms = 1000;
        rc.min_quantizer = Some(1);
        rc.max_quantizer = Some(2);
        encoder.set_rate_control(rc).unwrap();
        let mut dropped = 0;
        let mut previous = Vec::new();
        for frame in 0..10 {
            for plane in PlaneIndex::ALL {
                let mut view = encoder.source_mut().plane_mut(plane).view_mut();
                for y in 0..view.height() {
                    for (x, pixel) in view.row_mut(y).iter_mut().enumerate() {
                        *pixel = (x * 17 + y * 31 + (x * y + 1) * (frame + 1) * 53) as u8;
                    }
                }
            }
            if frame == 6 {
                encoder.request_keyframe();
            }
            let encoded = encoder.encode_written();
            if frame == 6 {
                assert!(!encoded.metadata.dropped);
                assert_eq!(encoded.metadata.frame_type, FrameType::Key);
            }
            if encoded.metadata.dropped {
                dropped += 1;
                assert_eq!(encoded.data, [] as [u8; 0]);
                assert_eq!(bytes(encoder.reconstruction()), previous);
            } else {
                let decoded = decoder.decode_ref(&encoded.data).unwrap();
                assert_eq!(bytes(decoded), bytes(encoder.reconstruction()));
                previous = bytes(decoded);
            }
        }
        assert!(
            dropped > 0,
            "fixture must drop frames before forced refresh"
        );
    }

    #[test]
    fn rejects_unimplemented_features() {
        let mut config = config();
        config.temporal_layers = 2;
        assert!(Encoder::<Av2Backend>::new(config.clone()).is_err());
        config.temporal_layers = 1;
        config.params.set("av2.unknown_tool", 1.0);
        assert!(Encoder::<Av2Backend>::new(config).is_err());
    }
}
