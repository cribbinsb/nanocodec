//! Decoder for the VP9 subset this encoder emits (VP9 §8; structure after
//! libvpx `vp9_decodeframe.c` `decode_partition` / `decode_block` and
//! `vp9_decodemv.c`, BSD-3-Clause, see `THIRD_PARTY.md`).
//!
//! It shares prediction, reference vectors, transforms, contexts and the
//! loop filter with the encoder backend, and rejects every syntax element
//! outside the subset (see `header.rs`) with a clean error.

use nc_common::decode::{DecodeError, Result};
use nc_common::{Picture, PlaneIndex};

use crate::bool_coder::BoolReader;
use crate::coeff::{self, Model, PlaneType};
use crate::contexts::{self, EntropyContexts};
use crate::header::FrameHeader;
use crate::inter_pred::BlockPosition;
use crate::recon::{self, TxBlock};
use crate::tables;
use crate::transform::{Steps, TxSize};
use crate::tree;
use crate::types::{
    InterMode, IntraMode, MI_LOG2, MI_PER_SUPERBLOCK, MI_SIZE, MIN_BLOCK_LOG2, ModeInfo,
    ModeInfoGrid, Mv, SUPERBLOCK_LOG2, max_tx_size, size_group, uv_tx_size,
};
use crate::{loopfilter, motion, mvref};

/// Reference slots (`REF_FRAMES`).
const SLOTS: usize = 8;
/// Largest vector component (`MV_UPP`, exclusive), 1/8 samples.
const MV_LIMIT: i32 = 1 << 14;

/// Stateful decoder: eight reference slots, refreshed as each frame says.
#[derive(Debug, Default)]
pub struct Decoder {
    slots: [Option<Picture>; SLOTS],
}

impl Decoder {
    /// A decoder awaiting a key frame.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Decode one frame packet and return the displayed picture. A failed
    /// packet leaves every reference slot unchanged.
    ///
    /// # Errors
    ///
    /// Truncated or malformed data, syntax outside the emitted subset, or
    /// an inter frame without its reference.
    pub fn decode(&mut self, packet: &[u8]) -> Result<Picture> {
        let slot_size = |slot: u8| {
            self.slots[usize::from(slot)]
                .as_ref()
                .map(|p| (p.width(), p.height()))
        };
        let (header, compressed, tile) = FrameHeader::parse(packet, slot_size)?;
        header.check_compressed(compressed)?;
        if !header.width.is_multiple_of(MI_SIZE) || !header.height.is_multiple_of(MI_SIZE) {
            return Err(DecodeError::Unsupported(
                "VP9 dimensions not a multiple of 8",
            ));
        }
        let reference = if header.key {
            None
        } else {
            Some(
                self.slots[usize::from(header.reference_slot)]
                    .as_ref()
                    .ok_or(DecodeError::Malformed("VP9 missing reference"))?,
            )
        };
        let mut frame = FrameDecoder::new(&header, reference, tile)?;
        frame.decode_tile()?;
        let FrameDecoder {
            mut recon, grid, ..
        } = frame;
        loopfilter::apply(&mut recon, &grid, header.filter_level);
        for (slot, picture) in self.slots.iter_mut().enumerate() {
            if header.refresh & (1 << slot) != 0 {
                *picture = Some(recon.clone());
            }
        }
        Ok(recon)
    }
}

/// Decoding state of one frame.
struct FrameDecoder<'a> {
    header: &'a FrameHeader,
    reference: Option<&'a Picture>,
    reader: BoolReader<'a>,
    recon: Picture,
    grid: ModeInfoGrid,
    contexts: EntropyContexts,
    steps: Steps,
    levels: [i32; 32 * 32],
}

impl<'a> FrameDecoder<'a> {
    fn new(
        header: &'a FrameHeader,
        reference: Option<&'a Picture>,
        tile: &'a [u8],
    ) -> Result<Self> {
        let (cols, rows) = (header.width >> MI_LOG2, header.height >> MI_LOG2);
        Ok(Self {
            header,
            reference,
            reader: BoolReader::new(tile)?,
            recon: Picture::new(header.width, header.height, 0)?,
            grid: ModeInfoGrid::new(cols, rows),
            contexts: EntropyContexts::new(cols),
            steps: Steps::new(header.base_q_idx, 0, 0),
            levels: [0; 32 * 32],
        })
    }

    fn decode_tile(&mut self) -> Result<()> {
        for row in (0..self.grid.rows).step_by(MI_PER_SUPERBLOCK) {
            self.contexts.reset_left();
            for col in (0..self.grid.cols).step_by(MI_PER_SUPERBLOCK) {
                self.decode_partition(row, col, SUPERBLOCK_LOG2)?;
            }
        }
        Ok(())
    }

    fn decode_partition(&mut self, row: usize, col: usize, log2: u8) -> Result<()> {
        if row >= self.grid.rows || col >= self.grid.cols {
            return Ok(());
        }
        let half = if log2 == MIN_BLOCK_LOG2 {
            0
        } else {
            1usize << (log2 - MI_LOG2 - 1)
        };
        let ctx = self.contexts.partition(row, col, log2);
        let probs = if self.header.key {
            &tables::KF_PARTITION[ctx]
        } else {
            &tables::PARTITION[ctx]
        };
        let has_rows = row + half < self.grid.rows;
        let has_cols = col + half < self.grid.cols;
        let partition = match (has_rows, has_cols) {
            (true, true) => tree::read(&mut self.reader, tree::PARTITION, probs)?,
            (false, true) | (true, false) => {
                let prob = if has_cols { probs[1] } else { probs[2] };
                if self.reader.read(prob)? {
                    tree::PARTITION_SPLIT
                } else {
                    usize::MAX
                }
            }
            (false, false) => tree::PARTITION_SPLIT,
        };
        match partition {
            tree::PARTITION_NONE => {
                self.decode_block(row, col, log2)?;
                self.contexts.set_partition(row, col, log2);
                Ok(())
            }
            tree::PARTITION_SPLIT if log2 > MIN_BLOCK_LOG2 => {
                for (dr, dc) in [(0, 0), (0, half), (half, 0), (half, half)] {
                    self.decode_partition(row + dr, col + dc, log2 - 1)?;
                }
                Ok(())
            }
            _ => Err(DecodeError::Unsupported(
                "VP9 rectangular or sub-8x8 partition",
            )),
        }
    }

    fn decode_block(&mut self, row: usize, col: usize, log2: u8) -> Result<()> {
        let position = BlockPosition {
            row,
            col,
            size: 1 << (log2 - MI_LOG2),
            rows: self.grid.rows,
            cols: self.grid.cols,
        };
        let skip = self
            .reader
            .read(tables::SKIP[contexts::skip(&self.grid, row, col)])?;
        let lossless = self.header.lossless();
        let tx = if lossless {
            TxSize::Tx4
        } else {
            max_tx_size(log2)
        };
        let mut info = ModeInfo {
            size_log2: log2,
            inter: None,
            y_mode: IntraMode::Dc,
            uv_mode: IntraMode::Dc,
            skip,
            tx_size: tx,
        };
        let is_inter = !self.header.key
            && self
                .reader
                .read(tables::INTRA_INTER[contexts::intra_inter(&self.grid, row, col)])?;
        if is_inter {
            if self
                .reader
                .read(tables::SINGLE_REF[contexts::single_ref_p1(&self.grid, row, col)][0])?
            {
                return Err(DecodeError::Unsupported("VP9 reference other than LAST"));
            }
            let refs = mvref::find(&self.grid, &position, log2);
            let mode = InterMode::from_index(tree::read(
                &mut self.reader,
                tree::INTER_MODE,
                &tables::INTER_MODE[refs.mode_context],
            )?);
            let mv = match mode {
                InterMode::Zero => Mv::ZERO,
                InterMode::Nearest => refs.nearest,
                InterMode::Near => refs.near,
                InterMode::New => {
                    let (dr, dc) = motion::decode(&mut self.reader)?;
                    Mv {
                        row: refs.nearest.row + dr,
                        col: refs.nearest.col + dc,
                    }
                }
            };
            if mv.row.abs() >= MV_LIMIT || mv.col.abs() >= MV_LIMIT {
                return Err(DecodeError::Malformed("VP9 motion vector range"));
            }
            info.inter = Some((mode, mv));
        } else {
            let y_probs = if self.header.key {
                let (above, left) = contexts::key_frame_modes(&self.grid, row, col);
                &tables::KF_Y_MODE[above as usize][left as usize]
            } else {
                &tables::Y_MODE[size_group(log2)]
            };
            info.y_mode = read_intra_mode(&mut self.reader, y_probs)?;
            let uv_probs = if self.header.key {
                &tables::KF_UV_MODE[info.y_mode as usize]
            } else {
                &tables::UV_MODE[info.y_mode as usize]
            };
            info.uv_mode = read_intra_mode(&mut self.reader, uv_probs)?;
        }
        if skip {
            self.contexts
                .clear_block(col * MI_SIZE, row * MI_SIZE, MI_SIZE << (log2 - MI_LOG2));
        }
        let coded = self.reconstruct(&info, &position)?;
        // An inter block whose coefficients are all zero counts as skipped.
        info.skip |= info.is_inter() && !coded;
        self.grid.fill(row, col, info);
        Ok(())
    }

    /// Predict and add residuals; returns whether any coefficient was coded.
    fn reconstruct(&mut self, info: &ModeInfo, position: &BlockPosition) -> Result<bool> {
        let (x, y) = (position.col * MI_SIZE, position.row * MI_SIZE);
        let size = position.size * MI_SIZE;
        let lossless = self.header.lossless();
        if let Some((_, mv)) = info.inter {
            let reference = self
                .reference
                .ok_or(DecodeError::Malformed("VP9 inter block in key frame"))?;
            recon::predict_inter(&mut self.recon, reference, position, mv);
        }
        let mut coded = false;
        for plane in PlaneIndex::ALL {
            let tx = if plane == PlaneIndex::Y || lossless {
                info.tx_size
            } else {
                uv_tx_size(info.size_log2, info.tx_size)
            };
            let mode = if plane == PlaneIndex::Y {
                info.y_mode
            } else {
                info.uv_mode
            };
            let intra = (!info.is_inter()).then_some(mode);
            for block in recon::tx_blocks(plane, x, y, size, tx) {
                if let Some(mode) = intra {
                    recon::predict_intra(
                        &mut self.recon,
                        &block,
                        mode,
                        position.row > 0,
                        position.col > 0,
                    );
                }
                if !info.skip {
                    coded |= self.residual(&block, intra, info.is_inter())?;
                }
            }
        }
        Ok(coded)
    }

    fn residual(&mut self, block: &TxBlock, intra: Option<IntraMode>, inter: bool) -> Result<bool> {
        let lossless = self.header.lossless();
        let ty = recon::tx_type(block.plane, intra, block.tx, lossless);
        let (ux, uy) = (block.x >> 2, block.y >> 2);
        let ctx = self.contexts.coefficient(block.plane, ux, uy, block.tx);
        let model = Model {
            tx: block.tx,
            ty,
            plane: if block.plane == PlaneIndex::Y {
                PlaneType::Y
            } else {
                PlaneType::Uv
            },
            inter,
        };
        let eob = coeff::read(&mut self.reader, &mut self.levels, model, ctx)?;
        self.contexts
            .set_coefficient(block.plane, ux, uy, block.tx, eob > 0);
        if eob > 0 {
            recon::add_residual(
                &mut self.recon,
                block,
                ty,
                lossless,
                &self.levels,
                self.steps,
            );
        }
        Ok(eob > 0)
    }
}

/// An intra mode of the implemented set (DC, V, H, TM).
fn read_intra_mode(reader: &mut BoolReader<'_>, probs: &[u8]) -> Result<IntraMode> {
    let mode = IntraMode::from_index(tree::read(reader, tree::INTRA_MODE, probs)?);
    if matches!(
        mode,
        IntraMode::Dc | IntraMode::V | IntraMode::H | IntraMode::Tm
    ) {
        Ok(mode)
    } else {
        Err(DecodeError::Unsupported("VP9 directional intra mode"))
    }
}
