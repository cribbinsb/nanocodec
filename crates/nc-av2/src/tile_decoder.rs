//! Decoder for the tile subset written by [`crate::block_coder`]: square
//! leaves reached through binary partitions, intra blocks (DC/V/H/Paeth) in
//! key and inter pictures, and inter blocks coded as NEARMV, GLOBALMV or
//! NEWMV with optional residual. Mirrors the encoder's syntax order exactly.
use crate::block_coder::{BLOCK, BLOCK_TX, IS_INTER, LOSSLESS_TX_SIZE, SKIP, block_edges, store};
use crate::block_state::{BlockInfo, BlockState};
use crate::deblock::{self, DeblockParams};
use crate::entropy::Reader;
use crate::intra_modes::{self, Mode};
use crate::mv_refs::{self, InterMode};
use crate::partition::{PartitionReader, SUPERBLOCK};
use crate::tx_size::TxSize;
use crate::{coeff, motion, partition, prediction, transform};
use nc_common::decode::{DecodeError, Result};
use nc_common::{Picture, PlaneIndex};
use nc_dsp::Dsp;

const TX4: usize = 4;
const TX8: usize = 8;

/// Frame-level parameters of one tile.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TileParams {
    pub qindex: u8,
    pub adaptive_cdf: bool,
    /// Applied to the picture after its last block.
    pub deblock: DeblockParams,
}

struct TileDecoder<'r> {
    qindex: u8,
    reference: Option<&'r Picture>,
    state: BlockState,
    recon: Picture,
    dsp: Dsp,
}

/// Decode one tile of a key (`reference` is `None`) or inter picture and
/// deblock it.
/// # Errors
/// Rejects syntax outside the subset and malformed or truncated data.
pub(crate) fn decode(
    data: &[u8],
    width: usize,
    height: usize,
    params: TileParams,
    reference: Option<&Picture>,
) -> Result<Picture> {
    let mut reader = Reader::new(data)?;
    if params.adaptive_cdf {
        reader.enable_adaptation(params.qindex);
    }
    let mut decoder = TileDecoder {
        qindex: params.qindex,
        reference,
        state: BlockState::new(width, height)?,
        recon: Picture::new(width, height, 0)
            .map_err(|_| DecodeError::Malformed("AV2 picture allocation failed"))?,
        dsp: Dsp::new(),
    };
    let mut partitions = PartitionReader::new(width, height)?;
    for y in (0..height).step_by(SUPERBLOCK) {
        for x in (0..width).step_by(SUPERBLOCK) {
            partitions.read_superblock(&mut reader, x, y, &mut |reader, x, y, size| {
                if size != BLOCK {
                    return Err(DecodeError::Unsupported("AV2 block size outside subset"));
                }
                decoder.block(reader, x, y)
            })?;
        }
    }
    if params.deblock.is_on() {
        deblock::filter_picture(
            &mut decoder.recon,
            &decoder.state.edges,
            params.deblock,
            &decoder.dsp,
        );
    }
    Ok(decoder.recon)
}

impl TileDecoder<'_> {
    /// Dequantized inverse transform of `levels` (all-zero blocks skip the transform).
    fn reconstruct<const N: usize>(&self, tx: TxSize, levels: &[i32; N]) -> Result<[i32; N]> {
        let mut residual = [0; N];
        if levels.iter().any(|&c| c != 0) {
            transform::reconstruct(&self.dsp, tx, levels, self.qindex, &mut residual)?;
        }
        Ok(residual)
    }

    fn block(&mut self, reader: &mut Reader<'_>, x: usize, y: usize) -> Result<()> {
        self.state.check_order(x, y)?;
        let is_inter = if self.reference.is_some() {
            let context = self.state.intra_inter_context(x, y, BLOCK);
            reader.model(&IS_INTER[context], |m| &mut m.is_inter[context])? == 1
        } else {
            false
        };
        if is_inter {
            self.inter_block(reader, x, y)
        } else {
            self.intra_block(reader, x, y)
        }
    }

    fn tx8(&self, reader: &mut Reader<'_>, is_inter: bool) -> Result<bool> {
        if self.qindex == 0 {
            return Ok(false);
        }
        partition::read_tx_partition(reader, is_inter)
    }

    fn intra_block(&mut self, reader: &mut Reader<'_>, x: usize, y: usize) -> Result<()> {
        let (above, left) = self.state.mode_neighbours(x, y, BLOCK);
        let (luma, chroma) = intra_modes::read(reader, self.qindex == 0, above, left)?;
        let tx8 = self.tx8(reader, false)?;
        let luma_tx = if tx8 { TxSize::Tx8 } else { TxSize::Tx4 };
        if tx8 {
            let prediction = intra_modes::predict8(self.recon.plane(PlaneIndex::Y), x, y, luma);
            let context = self.state.coeff_context(0, (x, y), TX8, BLOCK, false);
            let mut coefficients = [0; 64];
            coeff::read(reader, &mut coefficients, TxSize::Tx8, context, self.qindex)?;
            let inverse = self.reconstruct::<64>(TxSize::Tx8, &coefficients)?;
            store(
                &mut self.recon,
                PlaneIndex::Y,
                (x, y),
                TX8,
                &sum(&prediction, &inverse),
            );
            self.state
                .update_coeff_context(0, (x, y), TX8, &coefficients);
        } else {
            for (bx, by) in [(x, y), (x + TX4, y), (x, y + TX4), (x + TX4, y + TX4)] {
                self.intra_tx4(reader, 0, (bx, by), luma, false)?;
            }
        }
        let u_nonzero = self.intra_tx4(reader, 1, (x / 2, y / 2), chroma, false)?;
        self.intra_tx4(reader, 2, (x / 2, y / 2), chroma, u_nonzero)?;
        self.state
            .edges
            .record(block_edges((x, y), self.qindex, luma_tx, false));
        self.state.record(
            x,
            y,
            BLOCK,
            BlockInfo {
                is_inter: false,
                skip: false,
                luma_mode: luma,
            },
        );
        self.state.motion.commit_intra(x, y)
    }

    fn intra_tx4(
        &mut self,
        reader: &mut Reader<'_>,
        plane: usize,
        position: (usize, usize),
        mode: Mode,
        u_nonzero: bool,
    ) -> Result<bool> {
        let index = PlaneIndex::ALL[plane];
        let prediction =
            intra_modes::predict4(self.recon.plane(index), position.0, position.1, mode);
        let block = if plane == 0 { BLOCK } else { BLOCK / 2 };
        let context = self
            .state
            .coeff_context(plane, position, TX4, block, u_nonzero);
        let mut coefficients = [0; 16];
        coeff::read(reader, &mut coefficients, TxSize::Tx4, context, self.qindex)?;
        let inverse = self.reconstruct::<16>(TxSize::Tx4, &coefficients)?;
        store(
            &mut self.recon,
            index,
            position,
            TX4,
            &sum(&prediction, &inverse),
        );
        self.state
            .update_coeff_context(plane, position, TX4, &coefficients);
        Ok(coefficients.iter().any(|&c| c != 0))
    }

    fn inter_block(&mut self, reader: &mut Reader<'_>, x: usize, y: usize) -> Result<()> {
        let reference = self.reference.expect("inter blocks only in inter pictures");
        let skip_context = self.state.skip_context(x, y, BLOCK);
        let skip = reader.model(&SKIP[skip_context], |m| &mut m.block_skip[skip_context])? != 0;
        let (mode, mv) = self.read_vector(reader, x, y)?;
        // A skipped block clears its luma contexts to zero whatever the
        // transform layout, so it is decoded as one unsplit transform.
        let tx8 = if skip {
            self.qindex != 0
        } else if self.qindex == 0 {
            if reader.model(&LOSSLESS_TX_SIZE, |m| &mut m.lossless_size[1][1])? != 0 {
                return Err(DecodeError::Unsupported(
                    "AV2 large lossless inter transform",
                ));
            }
            false
        } else {
            self.tx8(reader, true)?
        };
        let residual = (!skip).then_some(&mut *reader);
        self.inter_luma(residual, reference, (x, y), mv, tx8)?;
        let mut residual = (!skip).then_some(reader);
        let mut u_nonzero = false;
        for plane in 1..3 {
            u_nonzero = self.inter_chroma(
                residual.as_deref_mut(),
                reference,
                plane,
                (x, y),
                mv,
                u_nonzero,
            )?;
        }
        let luma_tx = if skip || tx8 { BLOCK_TX } else { TxSize::Tx4 };
        self.state
            .edges
            .record(block_edges((x, y), self.qindex, luma_tx, skip));
        self.state.record(
            x,
            y,
            BLOCK,
            BlockInfo {
                is_inter: true,
                skip,
                luma_mode: Mode::Dc,
            },
        );
        self.state.motion.commit(x, y, mv, mode == InterMode::New)
    }

    /// Read the inter mode, DRL index and vector difference.
    fn read_vector(
        &self,
        reader: &mut Reader<'_>,
        x: usize,
        y: usize,
    ) -> Result<(InterMode, (i32, i32))> {
        let candidates = self.state.motion.candidates(x, y)?;
        let mode = mv_refs::read_inter_mode(reader, candidates.mode_context)?;
        let index = if mode.has_drl() {
            mv_refs::read_drl(reader, candidates)?
        } else {
            0
        };
        let mv = match mode {
            InterMode::Global => (0, 0),
            InterMode::Near => candidates.vectors[index],
            InterMode::New => {
                let delta = motion::read_mv(reader)?;
                let base = candidates.vectors[index];
                (base.0 + delta.0, base.1 + delta.1)
            }
        };
        Ok((mode, mv))
    }

    /// Predict and reconstruct inter luma; `reader` is `None` for a skipped block.
    fn inter_luma(
        &mut self,
        mut reader: Option<&mut Reader<'_>>,
        reference: &Picture,
        (x, y): (usize, usize),
        mv: (i32, i32),
        tx8: bool,
    ) -> Result<()> {
        let mut samples = [0; 64];
        prediction::predict(
            &self.dsp,
            reference.plane(PlaneIndex::Y),
            x,
            y,
            mv,
            0,
            &mut samples,
        )?;
        let luma = samples.map(i32::from);
        if tx8 {
            let mut coefficients = [0; 64];
            let mut inverse = [0; 64];
            if let Some(reader) = reader {
                let mut context = self.state.coeff_context(0, (x, y), TX8, BLOCK, false);
                context.is_inter = true;
                coeff::read(reader, &mut coefficients, TxSize::Tx8, context, self.qindex)?;
                inverse = self.reconstruct::<64>(TxSize::Tx8, &coefficients)?;
            }
            store(
                &mut self.recon,
                PlaneIndex::Y,
                (x, y),
                TX8,
                &sum(&luma, &inverse),
            );
            self.state
                .update_coeff_context(0, (x, y), TX8, &coefficients);
            return Ok(());
        }
        for (bx, by) in [(x, y), (x + TX4, y), (x, y + TX4), (x + TX4, y + TX4)] {
            let (ox, oy) = (bx - x, by - y);
            let predicted: [i32; 16] =
                std::array::from_fn(|i| luma[(oy + i / TX4) * BLOCK + ox + i % TX4]);
            let mut coefficients = [0; 16];
            if let Some(reader) = reader.as_deref_mut() {
                let mut context = self.state.coeff_context(0, (bx, by), TX4, BLOCK, false);
                context.is_inter = true;
                coeff::read(reader, &mut coefficients, TxSize::Tx4, context, self.qindex)?;
            }
            let inverse = self.reconstruct::<16>(TxSize::Tx4, &coefficients)?;
            store(
                &mut self.recon,
                PlaneIndex::Y,
                (bx, by),
                TX4,
                &sum(&predicted, &inverse),
            );
            self.state
                .update_coeff_context(0, (bx, by), TX4, &coefficients);
        }
        Ok(())
    }

    /// Predict and reconstruct one inter chroma plane; returns whether it has
    /// coefficients.
    fn inter_chroma(
        &mut self,
        reader: Option<&mut Reader<'_>>,
        reference: &Picture,
        plane: usize,
        (x, y): (usize, usize),
        mv: (i32, i32),
        u_nonzero: bool,
    ) -> Result<bool> {
        let index = PlaneIndex::ALL[plane];
        let position = (x / 2, y / 2);
        let mut predicted = [0; 16];
        prediction::predict(
            &self.dsp,
            reference.plane(index),
            position.0,
            position.1,
            mv,
            1,
            &mut predicted,
        )?;
        let mut coefficients = [0; 16];
        if let Some(reader) = reader {
            let mut context = self
                .state
                .coeff_context(plane, position, TX4, BLOCK / 2, u_nonzero);
            context.is_inter = true;
            coeff::read(reader, &mut coefficients, TxSize::Tx4, context, self.qindex)?;
        }
        let inverse = self.reconstruct::<16>(TxSize::Tx4, &coefficients)?;
        store(
            &mut self.recon,
            index,
            position,
            TX4,
            &sum(&predicted.map(i32::from), &inverse),
        );
        self.state
            .update_coeff_context(plane, position, TX4, &coefficients);
        Ok(coefficients.iter().any(|&c| c != 0))
    }
}

fn sum<const N: usize>(prediction: &[i32; N], residual: &[i32; N]) -> [i32; N] {
    std::array::from_fn(|i| prediction[i] + residual[i])
}
