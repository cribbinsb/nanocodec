//! The frame header's coding tools: tool flags, tiles and their layout, the
//! quantizer, segmentation, quantizer matrices, delta-q and lossless, frame
//! modes and film grain.

use super::super::bits::{signed, uniform};
use super::super::sequence::{SegmentFeatures, Tri};
use super::super::tiles;
use super::super::tiles::TileGeometry;
use super::{
    BVP_DRL_BITS_CHOICES, DELTA_Q_RES_BITS, DRL_BITS_CHOICES, FILTER_BITS, FilmGrain, FrameHeader,
    FrameType, GRAIN_SEED_BITS, IntraBlockCopy, LARGE_SUPERBLOCK_LOG2, Lossless, MotionModes,
    Parser, QINDEX_BITS, QM_COUNT_BITS, QM_LEVEL_BITS, QUANT_DELTA_BITS, QuantMatrices,
    REDUCED_TX_SET_BITS, SMALL_INDEX_BITS, Segmentation, TCQ_PER_FRAME, TILE_SIZE_BYTES_BITS,
    filter_mode,
};
use nc_common::decode::{BitReader, DecodeError, Result};

impl Parser<'_, '_, '_, '_> {
    /// Screen content, intra block copy and, for inter frames, the DRL
    /// size, MV precision, filter and motion modes; then
    /// `disable_cdf_update`.
    pub(super) fn coding_tools(&mut self, header: &mut FrameHeader) -> Result<()> {
        let sequence = self.sequence();
        header.screen_content = self.tri(sequence.screen_content_tools)?;
        if header.screen_content {
            header.force_integer_mv = self.tri(sequence.force_integer_mv)?;
        }
        self.checkpoint("post-screencontent");
        if self.bits.read_bit()? {
            let global = header.is_intra() && self.bits.read_bit()?;
            let local = !global || self.bits.read_bit()?;
            let references = sequence.references;
            let max_drl_bits = if references.frame_max_bvp_drl_bits {
                self.default_or_uniform(BVP_DRL_BITS_CHOICES, references.max_bvp_drl_bits)?
            } else {
                references.max_bvp_drl_bits
            };
            header.intra_block_copy = Some(IntraBlockCopy {
                global,
                local,
                max_drl_bits,
            });
        }
        self.checkpoint("post-ibc");
        if !header.is_intra() {
            let references = sequence.references;
            header.max_drl_bits = if references.frame_max_drl_bits {
                self.default_or_uniform(DRL_BITS_CHOICES, references.max_drl_bits)?
            } else {
                references.max_drl_bits
            };
            if !header.force_integer_mv {
                header.mv_precision = if self.bits.read_bit()? {
                    2
                } else {
                    1 + 2 * u8::from(self.bits.read_bit()?)
                };
            }
            header.filter = if self.bits.read_bit()? {
                filter_mode::SWITCHABLE
            } else {
                self.bits.read_bits(FILTER_BITS)? as u8
            };
            let allowed = MotionModes::of_sequence(sequence);
            header.motion_modes = if sequence.inter.motion_modes.frame_signalled {
                let mut mask = MotionModes::TRANSLATION.mask;
                for bit in MotionModes::OPTIONAL {
                    if allowed.mask & bit != 0 && self.bits.read_bit()? {
                        mask |= bit;
                    }
                }
                MotionModes { mask }
            } else {
                allowed
            };
            self.checkpoint("post-frametype-specific-bits");
        }
        header.disable_cdf_update = self.bits.read_bit()?;
        self.checkpoint("post-disable_cdf_update");
        Ok(())
    }

    /// A value `default` (1-based) unless a flag says otherwise, then one
    /// of the other `count - 1` (dav2d `dav2d_get_ref_uniform`).
    fn default_or_uniform(&mut self, count: u32, default: u8) -> Result<u8> {
        let default = u32::from(default) - 1;
        if !self.bits.read_bit()? {
            return Ok(default as u8 + 1);
        }
        let value = uniform(self.bits, count - 1)?;
        Ok((value + u32::from(value >= default)) as u8 + 1)
    }

    /// A sequence three-way choice, read per frame when adaptive.
    pub(super) fn tri(&mut self, tri: Tri) -> Result<bool> {
        Ok(match tri {
            Tri::Off => false,
            Tri::On => true,
            Tri::Adaptive => self.bits.read_bit()?,
        })
    }

    /// The frame's tiles, then the context-update tile and the tile-size
    /// width.
    pub(super) fn tiles(&mut self, header: &mut FrameHeader) -> Result<()> {
        self.tile_layout(header)?;
        let sequence = self.sequence();
        let log2_tiles = tiles::log2(header.tiles.columns()) + tiles::log2(header.tiles.rows());
        if log2_tiles != 0 {
            if !sequence.transform.average_cdf_type {
                header.context_update_tile = self.bits.read_bits(log2_tiles)? as u16;
            }
            if usize::from(header.context_update_tile)
                >= header.tiles.columns() * header.tiles.rows()
            {
                return Err(DecodeError::Malformed("AV2 context update tile"));
            }
            header.tile_size_bytes = self.bits.read_bits(TILE_SIZE_BYTES_BITS)? as u8 + 1;
        }
        self.checkpoint("post-tiling");
        Ok(())
    }

    /// The frame's superblock size and tile layout: the sequence's reused,
    /// or coded (dav2d `parse_tile_info_frmhdr`).
    pub(super) fn tile_layout(&mut self, header: &mut FrameHeader) -> Result<()> {
        let sequence = self.sequence();
        let sequence_log2 = sequence.partition.superblock_log2;
        // Intra frames of 256x256 sequences code 128x128 superblocks.
        header.superblock_log2 = if header.is_intra() {
            sequence_log2.min(LARGE_SUPERBLOCK_LOG2)
        } else {
            sequence_log2
        };
        let geometry = TileGeometry {
            size: (header.width, header.height),
            superblock_log2: header.superblock_log2,
            sequence_superblock_log2: sequence_log2,
            level: sequence.level,
            high_tier: sequence.high_tier,
        };
        let reusable = sequence
            .tile_layout
            .as_ref()
            .filter(|layout| tiles::reusable(layout, sequence, geometry));
        header.tiles = match reusable {
            Some(layout) if sequence.tile_layout_fixed || self.bits.read_bit()? => {
                tiles::reuse(layout, geometry)
            }
            _ => tiles::parse(self.bits, geometry)?,
        };
        Ok(())
    }

    /// `base_q_idx` and the deltas the sequence lets frames code; then the
    /// context references of inter frames, which depend on it.
    pub(super) fn quantizer(&mut self, header: &mut FrameHeader) -> Result<()> {
        let quant = self.sequence().quant;
        let delta = |bits: &mut BitReader<'_>, enabled: bool| -> Result<i8> {
            Ok(if enabled && bits.read_bit()? {
                signed(bits, QUANT_DELTA_BITS)? as i8
            } else {
                0
            })
        };
        // `base_q_idx` takes a bit more above 8 bits (dav2d `8 + !!hbd`).
        let base_bits = QINDEX_BITS + u32::from(self.sequence().high_bit_depth != 0);
        let q = &mut header.quantizer;
        q.base = self.bits.read_bits(base_bits)? as u16;
        q.y_dc = delta(self.bits, quant.y_dc_delta_enabled)?;
        // Monochrome sequences code no chroma offsets (their flags are off).
        if quant.uv_dc_delta_enabled || quant.uv_ac_delta_enabled {
            let separate = quant.separate_uv_delta_q && self.bits.read_bit()?;
            q.u_dc = delta(self.bits, quant.uv_dc_delta_enabled)?;
            q.u_ac = delta(self.bits, quant.uv_ac_delta_enabled)?;
            if separate {
                q.v_dc = delta(self.bits, quant.uv_dc_delta_enabled)?;
                q.v_ac = delta(self.bits, quant.uv_ac_delta_enabled)?;
            } else {
                q.v_dc = q.u_dc;
                q.v_ac = q.u_ac;
            }
            if quant.equal_ac_dc_q {
                q.u_dc = q.u_ac;
                q.v_dc = q.v_ac;
            }
        }
        if header.frame_type == FrameType::Inter {
            self.set_context_sources(header)?;
        }
        self.checkpoint("post-quant");
        Ok(())
    }

    /// `segmentation_enabled` and the features in force (the sequence's or
    /// coded), the map update flags.
    pub(super) fn segmentation(&mut self, header: &mut FrameHeader) -> Result<()> {
        if self.bits.read_bit()? {
            // The features to reuse: the multi-frame header's, else the
            // sequence's, if of the sequence's segment count (AVM
            // `find_effective_seg_params`, `is_frame_seg_config_reuse_eligible`).
            let sequence = self.sequence().segmentation;
            let reusable = self
                .multi_frame_header
                .and_then(|named| named.segmentation)
                .unwrap_or(sequence);
            let features = match reusable.features {
                Some(features)
                    if reusable.extended == sequence.extended
                        && (!reusable.adaptive || self.bits.read_bit()?) =>
                {
                    features
                }
                _ => SegmentFeatures::parse(self.bits, sequence.count())?,
            };
            let (update_map, temporal_update) = if header.primary_reference.is_none() {
                (true, false)
            } else {
                let update = self.bits.read_bit()?;
                let temporal =
                    update && header.frame_type != FrameType::Switch && self.bits.read_bit()?;
                (update, temporal)
            };
            let preskip_mask = features.skip_mask | features.global_mv_mask;
            let active = preskip_mask | features.delta_q_mask;
            header.segmentation = Some(Segmentation {
                features,
                update_map,
                temporal_update,
                preskip: preskip_mask != 0,
                last_active: (active != 0).then(|| active.ilog2() as u8),
            });
        }
        self.checkpoint("post-segmentation");
        Ok(())
    }

    /// Quantizer-matrix levels.
    pub(super) fn quant_matrices(&mut self, header: &mut FrameHeader) -> Result<()> {
        if self.bits.read_bit()? {
            let count = if header.segmentation.is_some() {
                self.bits.read_bits(QM_COUNT_BITS)? as u8 + 1
            } else {
                1
            };
            let separate = self.sequence().quant.separate_uv_delta_q;
            let mut matrices = QuantMatrices {
                count,
                ..QuantMatrices::default()
            };
            for set in 0..usize::from(count) {
                let y = self.bits.read_bits(QM_LEVEL_BITS)? as u8;
                matrices.y[set] = y;
                if self.sequence().monochrome {
                    continue;
                }
                if self.bits.read_bit()? {
                    matrices.u[set] = y;
                    matrices.v[set] = y;
                } else {
                    let u = self.bits.read_bits(QM_LEVEL_BITS)? as u8;
                    matrices.u[set] = u;
                    matrices.v[set] = if separate {
                        self.bits.read_bits(QM_LEVEL_BITS)? as u8
                    } else {
                        u
                    };
                }
            }
            header.quantizer.matrices = Some(matrices);
        }
        self.checkpoint("post-qm");
        Ok(())
    }

    /// `delta_q_present`, the lossless segments, then the level coding
    /// (TCQ, parity hiding) of lossy frames.
    pub(super) fn delta_q_and_lossless(&mut self, header: &mut FrameHeader) -> Result<()> {
        if header.quantizer.base != 0 && self.bits.read_bit()? {
            header.delta_q = Some(self.bits.read_bits(DELTA_Q_RES_BITS)? as u8);
        }
        self.checkpoint("post-delta_q");
        let quant = self.sequence().quant;
        let q = header.quantizer;
        let deltas_lossless = header.delta_q.is_none()
            && i32::from(q.y_dc) + i32::from(quant.base_y_dc_delta) <= 0
            && i32::from(q.u_dc) + i32::from(quant.base_uv_dc_delta) <= 0
            && i32::from(q.u_ac) + i32::from(quant.base_uv_ac_delta) <= 0
            && i32::from(q.v_dc) + i32::from(quant.base_uv_dc_delta) <= 0
            && i32::from(q.v_ac) + i32::from(quant.base_uv_ac_delta) <= 0;
        let mut lossless = Lossless {
            all: true,
            ..Lossless::default()
        };
        let max_qindex = i32::from(self.sequence().max_qindex());
        for segment in 0..super::super::sequence::MAX_SEGMENTS {
            let qindex = match &header.segmentation {
                Some(segmentation) => (i32::from(q.base)
                    + i32::from(segmentation.features.delta_q[segment]))
                .clamp(0, max_qindex) as u16,
                None => q.base,
            };
            lossless.qindex[segment] = qindex;
            if qindex == 0 && deltas_lossless {
                lossless.segments |= 1 << segment;
            } else {
                lossless.all = false;
            }
        }
        header.lossless = lossless;
        if !lossless.all {
            header.tcq = match self.sequence().transform.tcq {
                0 => false,
                TCQ_PER_FRAME => self.bits.read_bit()?,
                _ => true,
            };
            if !header.tcq && self.sequence().transform.parity_hiding {
                header.parity_hiding = self.bits.read_bit()?;
            }
        }
        self.checkpoint("post-tcq_parity");
        Ok(())
    }

    /// The transform mode, the inter frame-level modes and the reduced
    /// transform set.
    pub(super) fn frame_modes(&mut self, header: &mut FrameHeader) -> Result<()> {
        if !header.lossless.all {
            header.tx_mode_select = self.bits.read_bit()?;
        }
        if !header.is_intra() {
            header.reference_select = self.bits.read_bit()?;
            if header.frame_type == FrameType::Inter {
                header.skip_mode = self.bits.read_bit()?;
            }
            // Coded but not allowed in switch frames.
            if self.sequence().inter.bawp {
                header.bawp = self.bits.read_bit()? && header.frame_type == FrameType::Inter;
            }
            if header.motion_modes.mask & MotionModes::WARP_DELTA != 0 {
                header.warp_delta = self.bits.read_bit()?;
            }
        }
        header.reduced_tx_set = self.bits.read_bits(REDUCED_TX_SET_BITS)? as u8;
        self.checkpoint("post-modebits");
        Ok(())
    }

    /// Film grain of a shown frame.
    pub(super) fn film_grain(&mut self, header: &mut FrameHeader) -> Result<()> {
        if self.sequence().film_grain && header.is_shown() {
            header.film_grain = self.film_grain_fields()?;
            self.checkpoint("post-filmgrain");
        }
        Ok(())
    }

    /// `apply_grain` (implied in single pictures), the model id and seed.
    pub(super) fn film_grain_fields(&mut self) -> Result<Option<FilmGrain>> {
        if !self.sequence().single_picture && !self.bits.read_bit()? {
            return Ok(None);
        }
        Ok(Some(FilmGrain {
            id: self.bits.read_bits(SMALL_INDEX_BITS)? as u8,
            seed: self.bits.read_bits(GRAIN_SEED_BITS)? as u16,
        }))
    }
}
