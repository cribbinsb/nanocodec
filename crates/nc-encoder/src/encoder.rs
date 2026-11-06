//! The frame loop: drives a [`CodecBackend`] over every frame and block.

use nc_common::{Picture, PlaneIndex};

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
    /// Coded picture size ([`CodecBackend::coded_size`]); the partition walk
    /// covers this, not just the visible picture.
    coded_width: usize,
    coded_height: usize,
    /// Reconstruction of the whole coded picture.
    recon: Picture,
    /// Present only when the coded size exceeds the visible size: the source
    /// padded to the coded size, and the visible part of the reconstruction.
    padding: Option<Padding>,
    next_index: u64,
}

/// Buffers needed when the codec codes a padded picture.
#[derive(Debug)]
struct Padding {
    source: Picture,
    visible_recon: Picture,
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
        let (coded_width, coded_height) = backend.coded_size(config.width, config.height);
        let dims_ok = |d: usize| d > 0 && d.is_multiple_of(multiple);
        if config.width == 0
            || config.height == 0
            || !dims_ok(coded_width)
            || !dims_ok(coded_height)
        {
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
        let bad_dims = |_| ConfigError::Dimensions {
            width: config.width,
            height: config.height,
            multiple,
        };
        let recon = Picture::new(coded_width, coded_height, RECON_BORDER).map_err(bad_dims)?;
        let padding = if (coded_width, coded_height) == (config.width, config.height) {
            None
        } else {
            Some(Padding {
                source: Picture::new(coded_width, coded_height, 0).map_err(bad_dims)?,
                visible_recon: Picture::new(config.width, config.height, 0).map_err(bad_dims)?,
            })
        };
        Ok(Self {
            config,
            backend,
            coded_width,
            coded_height,
            recon,
            padding,
            next_index: 0,
        })
    }

    /// The configuration in use.
    #[must_use]
    pub fn config(&self) -> &EncoderConfig {
        &self.config
    }

    /// The reconstruction of the most recently encoded frame: exactly what a
    /// conforming decoder outputs for it (the visible picture, after any
    /// cropping).
    #[must_use]
    pub fn reconstruction(&self) -> &Picture {
        self.padding
            .as_ref()
            .map_or(&self.recon, |p| &p.visible_recon)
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

        // The coded source: the input itself, or a padded copy of it.
        let mut padding = self.padding.take();
        let coded_source = match padding.as_mut() {
            Some(p) => {
                copy_padded(source, &mut p.source);
                &p.source
            }
            None => source,
        };

        self.backend.begin_frame(&plan);
        let sb_log2 = self.backend.superblock_log2();
        let sb = 1usize << sb_log2;
        for y in (0..self.coded_height).step_by(sb) {
            for x in (0..self.coded_width).step_by(sb) {
                self.backend.begin_superblock(x, y);
                self.code_node(
                    Block {
                        x,
                        y,
                        log2_size: sb_log2,
                    },
                    coded_source,
                );
            }
        }
        let data = self.backend.end_frame();
        self.recon.extend_borders();
        if let Some(p) = padding.as_mut() {
            copy_visible(&self.recon, &mut p.visible_recon);
        }
        self.padding = padding;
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
        let (width, height) = (self.coded_width, self.coded_height);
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

/// Copy `src` into the larger `dst`, filling the extra columns and rows by
/// repeating the last visible sample (what the padded area should look like
/// to keep its residual small; it is cropped away after decoding).
fn copy_padded(src: &Picture, dst: &mut Picture) {
    for index in PlaneIndex::ALL {
        let from = src.plane(index).view();
        let mut to = dst.plane_mut(index).view_mut();
        let (w, h) = (from.width(), from.height());
        for y in 0..to.height() {
            let row = from.row(y.min(h - 1));
            let out = to.row_mut(y);
            out[..w].copy_from_slice(row);
            let last = row[w - 1];
            out[w..].fill(last);
        }
    }
}

/// Copy the top-left (visible) part of `src` into the smaller `dst`.
fn copy_visible(src: &Picture, dst: &mut Picture) {
    for index in PlaneIndex::ALL {
        let from = src.plane(index).view();
        let mut to = dst.plane_mut(index).view_mut();
        let w = to.width();
        for y in 0..to.height() {
            to.row_mut(y).copy_from_slice(&from.row(y)[..w]);
        }
    }
}
