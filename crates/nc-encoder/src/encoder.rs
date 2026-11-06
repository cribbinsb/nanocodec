//! The frame loop: drives a [`CodecBackend`] over every frame and block.

use nc_common::Picture;

use crate::backend::{BlockDecision, CodecBackend, FramePlan, FrameType, PredictionMode};
use crate::config::{ConfigError, EncoderConfig};
use crate::partition::{Block, should_split};

/// Border kept around the reconstruction, for motion compensation once
/// inter frames exist. One superblock is ample for every codec's MV clamp.
const RECON_BORDER: usize = 64;

/// What the encoder knows about a frame it produced, without parsing it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameMetadata {
    /// Index in coding (= display) order.
    pub index: u64,
    /// Frame type.
    pub frame_type: FrameType,
    /// Quantiser used, in the codec's native scale.
    pub quantizer: u32,
}

/// One coded frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedFrame {
    /// The bitstream unit (AV1 temporal unit / H.264, HEVC access unit).
    pub data: Vec<u8>,
    /// Per-frame metadata for transports and diagnostics.
    pub metadata: FrameMetadata,
}

/// The encoder: configuration, a codec backend and the reconstruction.
#[derive(Debug)]
pub struct Encoder<B: CodecBackend> {
    config: EncoderConfig,
    backend: B,
    recon: Picture,
    next_index: u64,
}

impl<B: CodecBackend> Encoder<B> {
    /// Create an encoder for `config`.
    ///
    /// # Errors
    ///
    /// A [`ConfigError`] if the engine or the backend rejects the settings.
    pub fn new(config: EncoderConfig) -> Result<Self, ConfigError> {
        if config.frame_rate.num == 0 || config.frame_rate.den == 0 {
            return Err(ConfigError::FrameRate);
        }
        let backend = B::new(&config)?;
        let multiple = 1usize << backend.min_block_log2();
        let dims_ok = |d: usize| d > 0 && d.is_multiple_of(multiple);
        if !dims_ok(config.width) || !dims_ok(config.height) {
            return Err(ConfigError::Dimensions {
                width: config.width,
                height: config.height,
                multiple,
            });
        }
        if config.block_log2 < backend.min_block_log2()
            || config.block_log2 > backend.superblock_log2()
        {
            return Err(ConfigError::BlockSize(config.block_log2));
        }
        let recon = Picture::new(config.width, config.height, RECON_BORDER).map_err(|_| {
            ConfigError::Dimensions {
                width: config.width,
                height: config.height,
                multiple,
            }
        })?;
        Ok(Self {
            config,
            backend,
            recon,
            next_index: 0,
        })
    }

    /// The configuration in use.
    #[must_use]
    pub fn config(&self) -> &EncoderConfig {
        &self.config
    }

    /// The reconstruction of the most recently encoded frame: exactly what a
    /// conforming decoder outputs for it.
    #[must_use]
    pub fn reconstruction(&self) -> &Picture {
        &self.recon
    }

    /// Encode one frame. `source` must match the configured dimensions.
    pub fn encode(&mut self, source: &Picture) -> EncodedFrame {
        assert_eq!(
            (source.width(), source.height()),
            (self.config.width, self.config.height),
            "source picture does not match the encoder configuration"
        );
        let plan = FramePlan {
            index: self.next_index,
            frame_type: FrameType::Key,
            quantizer: self.config.quantizer,
        };
        self.next_index += 1;

        self.backend.begin_frame(&plan);
        let sb_log2 = self.backend.superblock_log2();
        let sb = 1usize << sb_log2;
        for y in (0..self.config.height).step_by(sb) {
            for x in (0..self.config.width).step_by(sb) {
                self.backend.begin_superblock(x, y);
                self.code_node(
                    Block {
                        x,
                        y,
                        log2_size: sb_log2,
                    },
                    source,
                );
            }
        }
        let data = self.backend.end_frame();
        self.recon.extend_borders();
        EncodedFrame {
            data,
            metadata: FrameMetadata {
                index: plan.index,
                frame_type: plan.frame_type,
                quantizer: plan.quantizer,
            },
        }
    }

    /// Depth-first partition walk of one node.
    fn code_node(&mut self, node: Block, source: &Picture) {
        let (width, height) = (self.config.width, self.config.height);
        if node.x >= width || node.y >= height {
            return; // entirely outside the frame: no syntax in any codec
        }
        let split = should_split(
            &node,
            self.config.block_log2,
            self.backend.min_block_log2(),
            width,
            height,
        );
        self.backend.write_partition(&node, split);
        if split {
            for child in node.quadrants() {
                self.code_node(child, source);
            }
        } else {
            let decision = BlockDecision {
                mode: PredictionMode::IntraDc,
            };
            self.backend
                .encode_block(&node, &decision, source, &mut self.recon);
        }
    }
}
