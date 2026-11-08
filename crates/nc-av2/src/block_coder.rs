//! Block syntax and reconstruction of one AV2 tile on the shared engine path.
//!
//! The engine chooses partitions and each leaf's prediction (intra, or inter
//! with a quarter-sample vector); this coder writes the AVM v1.0.0 syntax
//! for that choice (`write_modes_b`, `write_inter_mode`, `pack_txb_tokens`
//! counterparts), decides between coding and dropping the residual by rate
//! and distortion, and writes the reconstruction into the engine's picture.
//! [`crate::tile_decoder`] reads exactly this subset.
use crate::block_state::{BlockInfo, BlockState};
use crate::deblock::{BlockEdges, DeblockParams};
use crate::entropy::Writer;
use crate::intra_modes::{self, Mode};
use crate::mv_refs::{self, Candidates, InterMode};
use crate::partition::PartitionWriter;
use crate::tx_size::TxSize;
use crate::{coeff, motion, partition, prediction, transform};
use nc_common::decode::Result;
use nc_common::{Picture, PlaneIndex};
use nc_dsp::Dsp;

/// `intra_inter` CDFs by context (AVM `default_intra_inter_cdf`).
pub(crate) const IS_INTER: [[u16; 2]; 4] = [[31246, 0], [18387, 0], [22313, 0], [4972, 0]];
/// `skip_txfm` CDFs by context (AVM `default_skip_txfm_cdfs`).
pub(crate) const SKIP: [[u16; 2]; 3] = [[6903, 0], [18452, 0], [28170, 0]];
/// Lossless inter blocks code one `lossless_tx_size` symbol (always 4×4).
pub(crate) const LOSSLESS_TX_SIZE: [u16; 2] = [16384, 0];
/// The only coding-block size of this increment.
pub(crate) const BLOCK: usize = 8;
/// The block's largest transform: a skipped block's single (implied) one.
pub(crate) const BLOCK_TX: TxSize = TxSize::Tx8;
/// The 4:2:0 chroma transform of an 8×8 block (AVM `av2_get_max_uv_txsize`).
const CHROMA_TX: TxSize = TxSize::Tx4;
const TX4: usize = 4;
const TX8: usize = 8;

/// Frame-level choices of the block coder.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CoderOptions {
    /// Update CDFs within the tile.
    pub adaptive_cdf: bool,
    /// Code lossy luma as one 8×8 transform instead of four 4×4.
    pub tx8: bool,
    /// Lagrange multiplier per squared quantizer pixel step for residual RD.
    pub lambda_per_step_squared: f64,
}

/// One block's luma plus chroma samples and quantized coefficients.
#[derive(Debug, Clone)]
struct Residual {
    /// Luma coefficients: one 8×8 or four raster 4×4 transforms.
    luma: Vec<[i32; 16]>,
    luma8: [i32; 64],
    chroma: [[i32; 16]; 2],
    /// Reconstructed samples: 8×8 luma, then 4×4 U and V.
    pixels: ([u8; 64], [[u8; 16]; 2]),
    distortion: u64,
}

impl Residual {
    fn is_zero(&self, tx8: bool) -> bool {
        let luma_zero = if tx8 {
            self.luma8.iter().all(|&c| c == 0)
        } else {
            self.luma.iter().flatten().all(|&c| c == 0)
        };
        luma_zero && self.chroma.iter().flatten().all(|&c| c == 0)
    }
}

/// Encoder state of one tile.
#[derive(Debug)]
pub(crate) struct BlockCoder {
    qindex: u8,
    key: bool,
    options: CoderOptions,
    writer: Writer,
    partitions: PartitionWriter,
    state: BlockState,
    dsp: Dsp,
}

impl BlockCoder {
    /// Start a tile of `width` x `height` at `qindex`.
    /// # Errors
    /// Rejects unsupported dimensions.
    pub fn new(
        width: usize,
        height: usize,
        qindex: u8,
        key: bool,
        options: CoderOptions,
    ) -> Result<Self> {
        let mut writer = Writer::new();
        if options.adaptive_cdf {
            writer.enable_adaptation(qindex);
        }
        Ok(Self {
            qindex,
            key,
            options: CoderOptions {
                tx8: options.tx8 && qindex != 0,
                ..options
            },
            writer,
            partitions: PartitionWriter::new(width, height)?,
            state: BlockState::new(width, height)?,
            dsp: Dsp::new(),
        })
    }

    /// The motion state, for candidate vectors before a block is coded.
    pub fn candidates(&self, x: usize, y: usize) -> Result<Candidates> {
        self.state.motion.candidates(x, y)
    }

    /// Approximate bits of the prediction-type syntax of a block at `(x, y)`:
    /// `intra_inter`, plus DC modes for an intra block.
    pub fn prediction_type_bits(&self, x: usize, y: usize, is_inter: bool) -> f32 {
        let context = self.state.intra_inter_context(x, y, BLOCK);
        let mut bits = mv_refs::fixed_symbol_bits(&IS_INTER[context], usize::from(is_inter));
        if !is_inter {
            let (above, left) = self.state.mode_neighbours(x, y, BLOCK);
            bits += intra_modes::dc_bits(above, left);
        }
        bits
    }

    /// Start the superblock at column `x`.
    pub fn begin_superblock(&mut self, x: usize) {
        self.partitions.begin_superblock(x);
    }

    /// Code the engine's partition decision for a square node.
    /// # Errors
    /// Rejects decisions the syntax cannot express.
    pub fn write_partition(&mut self, x: usize, y: usize, size: usize, split: bool) -> Result<()> {
        self.partitions.write(&mut self.writer, x, y, size, split)
    }

    /// Squared-error cost of one bit.
    pub fn lambda(&self) -> f64 {
        let step = pixel_step(self.qindex);
        self.options.lambda_per_step_squared * step * step
    }

    /// Code an intra block (DC/V/H/Paeth chosen here) into `recon`.
    /// # Errors
    /// Propagates syntax errors.
    pub fn encode_intra(
        &mut self,
        x: usize,
        y: usize,
        source: &Picture,
        recon: &mut Picture,
    ) -> Result<()> {
        self.state.check_order(x, y)?;
        let luma = crate::intra::choose_mode(source, recon, x, y, false);
        let chroma = crate::intra::choose_mode(source, recon, x / 2, y / 2, true);
        if !self.key {
            let context = self.state.intra_inter_context(x, y, BLOCK);
            self.writer
                .model(0, &IS_INTER[context], |m| &mut m.is_inter[context])?;
        }
        let (above, left) = self.state.mode_neighbours(x, y, BLOCK);
        let lossless = self.qindex == 0;
        intra_modes::write(&mut self.writer, lossless, above, left, luma, chroma)?;
        if !lossless {
            if self.options.tx8 {
                partition::write_tx8_partition(&mut self.writer, false)?;
            } else {
                partition::write_tx4_partition(&mut self.writer)?;
            }
        }
        if self.options.tx8 {
            let prediction = intra_modes::predict8(recon.plane(PlaneIndex::Y), x, y, luma);
            let residual = difference8(source, (x, y), &prediction);
            let coefficients = self.quantize::<64>(TxSize::Tx8, &residual)?;
            let context = self.state.coeff_context(0, (x, y), TX8, BLOCK, false);
            coeff::write(
                &mut self.writer,
                &coefficients,
                TxSize::Tx8,
                context,
                self.qindex,
            )?;
            let inverse = self.reconstruct::<64>(TxSize::Tx8, &coefficients)?;
            store(
                recon,
                PlaneIndex::Y,
                (x, y),
                TX8,
                &add(&prediction, &inverse),
            );
            self.state
                .update_coeff_context(0, (x, y), TX8, &coefficients);
        } else {
            for (bx, by) in quadrants(x, y) {
                self.intra_tx4(0, (bx, by), luma, false, source, recon)?;
            }
        }
        let u_nonzero = self.intra_tx4(1, (x / 2, y / 2), chroma, false, source, recon)?;
        self.intra_tx4(2, (x / 2, y / 2), chroma, u_nonzero, source, recon)?;
        self.state
            .edges
            .record(block_edges((x, y), self.qindex, self.luma_tx(), false));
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

    /// One intra 4×4 transform; returns whether it has coefficients.
    fn intra_tx4(
        &mut self,
        plane: usize,
        position: (usize, usize),
        mode: Mode,
        u_nonzero: bool,
        source: &Picture,
        recon: &mut Picture,
    ) -> Result<bool> {
        let index = PlaneIndex::ALL[plane];
        let prediction = intra_modes::predict4(recon.plane(index), position.0, position.1, mode);
        let residual = difference4(source, index, position, &prediction);
        let coefficients = self.quantize::<16>(TxSize::Tx4, &residual)?;
        let block = if plane == 0 { BLOCK } else { BLOCK / 2 };
        let context = self
            .state
            .coeff_context(plane, position, TX4, block, u_nonzero);
        coeff::write(
            &mut self.writer,
            &coefficients,
            TxSize::Tx4,
            context,
            self.qindex,
        )?;
        let inverse = self.reconstruct::<16>(TxSize::Tx4, &coefficients)?;
        store(recon, index, position, TX4, &add(&prediction, &inverse));
        self.state
            .update_coeff_context(plane, position, TX4, &coefficients);
        Ok(coefficients.iter().any(|&c| c != 0))
    }

    /// Code an inter block predicted with `mv` (row, column; eighth-pel luma)
    /// into `recon`, dropping the residual when that is cheaper.
    /// # Errors
    /// Propagates prediction and syntax errors.
    pub fn encode_inter(
        &mut self,
        x: usize,
        y: usize,
        mv: (i32, i32),
        source: &Picture,
        reference: &Picture,
        recon: &mut Picture,
    ) -> Result<()> {
        self.state.check_order(x, y)?;
        let candidates = self.state.motion.candidates(x, y)?;
        let (mode, index) = choose_signalling(candidates, mv);
        let prediction = self.predict(reference, (x, y), mv)?;
        let coded = self.residual(source, (x, y), &prediction)?;
        let skipped = prediction_only(source, (x, y), &prediction);
        let skip = if coded.is_zero(self.options.tx8) {
            true
        } else if self.qindex == 0 {
            false
        } else {
            let block = InterBlock {
                x,
                y,
                mv,
                mode,
                index,
                candidates,
            };
            let coded_cost = self.trial_cost(&block, Some(&coded))?;
            let skip_cost = self.trial_cost(&block, None)? + skipped.distortion as f64;
            skip_cost < coded_cost + coded.distortion as f64
        };
        let block = InterBlock {
            x,
            y,
            mv,
            mode,
            index,
            candidates,
        };
        let chosen = if skip { &skipped } else { &coded };
        self.write_inter(&block, (!skip).then_some(chosen))?;
        store(
            recon,
            PlaneIndex::Y,
            (x, y),
            BLOCK,
            &chosen.pixels.0.map(i32::from),
        );
        for (plane, pixels) in chosen.pixels.1.iter().enumerate() {
            store(
                recon,
                PlaneIndex::ALL[plane + 1],
                (x / 2, y / 2),
                TX4,
                &pixels.map(i32::from),
            );
        }
        let luma_tx = if skip { BLOCK_TX } else { self.luma_tx() };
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

    /// Bits of writing `block` (with `residual`, or skipped) from the current state.
    fn trial_cost(&mut self, block: &InterBlock, residual: Option<&Residual>) -> Result<f64> {
        let checkpoint = self.writer.checkpoint();
        let saved = self.state.save_coeff_contexts(block.x, block.y, BLOCK);
        let before = self.writer.bits();
        self.write_inter(block, residual)?;
        let bits = self.writer.bits() - before;
        self.writer.restore(&checkpoint);
        self.state.restore_coeff_contexts(&saved);
        Ok(bits * self.lambda())
    }

    fn write_inter(&mut self, block: &InterBlock, residual: Option<&Residual>) -> Result<()> {
        let InterBlock {
            x,
            y,
            mv,
            mode,
            index,
            candidates,
        } = *block;
        let context = self.state.intra_inter_context(x, y, BLOCK);
        self.writer
            .model(1, &IS_INTER[context], |m| &mut m.is_inter[context])?;
        let skip_context = self.state.skip_context(x, y, BLOCK);
        self.writer
            .model(usize::from(residual.is_none()), &SKIP[skip_context], |m| {
                &mut m.block_skip[skip_context]
            })?;
        mv_refs::write_inter_mode(&mut self.writer, candidates.mode_context, mode)?;
        if mode.has_drl() {
            mv_refs::write_drl(&mut self.writer, candidates, index)?;
        }
        if mode == InterMode::New {
            let base = candidates.vectors[index];
            motion::write_mv(&mut self.writer, mv.0 - base.0, mv.1 - base.1)?;
        }
        let zero = Residual::zero();
        let coefficients = residual.unwrap_or(&zero);
        if residual.is_some() {
            if self.qindex == 0 {
                self.writer
                    .model(0, &LOSSLESS_TX_SIZE, |m| &mut m.lossless_size[1][1])?;
            } else if self.options.tx8 {
                partition::write_tx8_partition(&mut self.writer, true)?;
            } else {
                partition::write_inter_tx4_partition(&mut self.writer)?;
            }
        }
        if self.options.tx8 {
            if residual.is_some() {
                let mut context = self.state.coeff_context(0, (x, y), TX8, BLOCK, false);
                context.is_inter = true;
                coeff::write(
                    &mut self.writer,
                    &coefficients.luma8,
                    TxSize::Tx8,
                    context,
                    self.qindex,
                )?;
            }
            self.state
                .update_coeff_context(0, (x, y), TX8, &coefficients.luma8);
        } else {
            for ((bx, by), luma) in quadrants(x, y).into_iter().zip(&coefficients.luma) {
                if residual.is_some() {
                    let mut context = self.state.coeff_context(0, (bx, by), TX4, BLOCK, false);
                    context.is_inter = true;
                    coeff::write(&mut self.writer, luma, TxSize::Tx4, context, self.qindex)?;
                }
                self.state.update_coeff_context(0, (bx, by), TX4, luma);
            }
        }
        let mut u_nonzero = false;
        for (plane, chroma) in coefficients.chroma.iter().enumerate() {
            let plane = plane + 1;
            if residual.is_some() {
                let mut context =
                    self.state
                        .coeff_context(plane, (x / 2, y / 2), TX4, BLOCK / 2, u_nonzero);
                context.is_inter = true;
                coeff::write(&mut self.writer, chroma, TxSize::Tx4, context, self.qindex)?;
            }
            u_nonzero = chroma.iter().any(|&c| c != 0);
            self.state
                .update_coeff_context(plane, (x / 2, y / 2), TX4, chroma);
        }
        Ok(())
    }

    /// Luma 8×8 and chroma 4×4 bilinear prediction.
    fn predict(
        &self,
        reference: &Picture,
        (x, y): (usize, usize),
        mv: (i32, i32),
    ) -> Result<Prediction> {
        let mut luma = [0; 64];
        prediction::predict(
            &self.dsp,
            reference.plane(PlaneIndex::Y),
            x,
            y,
            mv,
            0,
            &mut luma,
        )?;
        let mut chroma = [[0; 16]; 2];
        for (plane, samples) in chroma.iter_mut().enumerate() {
            prediction::predict(
                &self.dsp,
                reference.plane(PlaneIndex::ALL[plane + 1]),
                x / 2,
                y / 2,
                mv,
                1,
                samples,
            )?;
        }
        Ok(Prediction { luma, chroma })
    }

    /// Quantize the prediction residual and reconstruct it.
    fn residual(
        &self,
        source: &Picture,
        (x, y): (usize, usize),
        prediction: &Prediction,
    ) -> Result<Residual> {
        let luma_prediction = prediction.luma.map(i32::from);
        let mut residual = Residual::zero();
        let mut luma = [0; 64];
        if self.options.tx8 {
            let difference = difference8(source, (x, y), &luma_prediction);
            residual.luma8 = self.quantize::<64>(TxSize::Tx8, &difference)?;
            let inverse = self.reconstruct::<64>(TxSize::Tx8, &residual.luma8)?;
            luma = add(&luma_prediction, &inverse);
        } else {
            for (quadrant, (bx, by)) in quadrants(x, y).into_iter().enumerate() {
                let (ox, oy) = (bx - x, by - y);
                let predicted: [i32; 16] =
                    std::array::from_fn(|i| luma_prediction[(oy + i / 4) * BLOCK + ox + i % 4]);
                let difference = difference4(source, PlaneIndex::Y, (bx, by), &predicted);
                let coefficients = self.quantize::<16>(TxSize::Tx4, &difference)?;
                let reconstructed = add(
                    &predicted,
                    &self.reconstruct::<16>(TxSize::Tx4, &coefficients)?,
                );
                for i in 0..16 {
                    luma[(oy + i / 4) * BLOCK + ox + i % 4] = reconstructed[i];
                }
                residual.luma[quadrant] = coefficients;
            }
        }
        residual.pixels.0 = luma.map(|v| v as u8);
        for plane in 0..2 {
            let index = PlaneIndex::ALL[plane + 1];
            let predicted = prediction.chroma[plane].map(i32::from);
            let difference = difference4(source, index, (x / 2, y / 2), &predicted);
            residual.chroma[plane] = self.quantize::<16>(TxSize::Tx4, &difference)?;
            let reconstructed = add(
                &predicted,
                &self.reconstruct::<16>(TxSize::Tx4, &residual.chroma[plane])?,
            );
            residual.pixels.1[plane] = reconstructed.map(|v| v as u8);
        }
        residual.distortion = distortion(source, (x, y), &residual.pixels);
        Ok(residual)
    }

    /// Forward transform and quantization of a `tx` residual.
    fn quantize<const N: usize>(&self, tx: TxSize, residual: &[i32; N]) -> Result<[i32; N]> {
        let mut levels = [0; N];
        transform::quantize_residual(&self.dsp, tx, residual, self.qindex, &mut levels)?;
        Ok(levels)
    }

    /// Dequantized inverse transform of `levels` (all-zero blocks skip the transform).
    fn reconstruct<const N: usize>(&self, tx: TxSize, levels: &[i32; N]) -> Result<[i32; N]> {
        let mut residual = [0; N];
        if levels.iter().any(|&c| c != 0) {
            transform::reconstruct(&self.dsp, tx, levels, self.qindex, &mut residual)?;
        }
        Ok(residual)
    }

    /// The luma transform of coded residuals.
    fn luma_tx(&self) -> TxSize {
        if self.options.tx8 {
            TxSize::Tx8
        } else {
            TxSize::Tx4
        }
    }

    /// Deblock the finished reconstruction `recon` of this tile.
    pub fn deblock(&self, recon: &mut Picture, params: DeblockParams) {
        crate::deblock::filter_picture(recon, &self.state.edges, params, &self.dsp);
    }

    /// Finish the tile's entropy coding.
    pub fn finish(self) -> Vec<u8> {
        self.writer.finish()
    }
}

/// An inter block's signalling, fixed before residual trials.
#[derive(Debug, Clone, Copy)]
struct InterBlock {
    x: usize,
    y: usize,
    mv: (i32, i32),
    mode: InterMode,
    index: usize,
    candidates: Candidates,
}

struct Prediction {
    luma: [u8; 64],
    chroma: [[u8; 16]; 2],
}

impl Residual {
    fn zero() -> Self {
        Self {
            luma: vec![[0; 16]; 4],
            luma8: [0; 64],
            chroma: [[0; 16]; 2],
            pixels: ([0; 64], [[0; 16]; 2]),
            distortion: 0,
        }
    }
}

/// Deblocking record of the 8×8 block at `position`.
pub(crate) fn block_edges(
    (x, y): (usize, usize),
    qindex: u8,
    luma_tx: TxSize,
    skipped_inter: bool,
) -> BlockEdges {
    BlockEdges {
        x,
        y,
        size: BLOCK,
        luma_tx,
        chroma_tx: CHROMA_TX,
        skipped_inter,
        qindex,
    }
}

/// The cheapest way to signal `mv`: NEARMV when it is a DRL candidate,
/// GLOBALMV for zero, otherwise NEWMV from the nearest candidate.
pub(crate) fn choose_signalling(candidates: Candidates, mv: (i32, i32)) -> (InterMode, usize) {
    let count = usize::from(candidates.count);
    let mut best = if mv == (0, 0) {
        Some((InterMode::Global, 0))
    } else {
        None
    };
    for (index, &vector) in candidates.vectors[..count].iter().enumerate() {
        if vector == mv {
            let near = (InterMode::Near, index);
            best = Some(match best {
                Some(current)
                    if mv_refs::mode_bits(candidates, current.0, current.1)
                        <= mv_refs::mode_bits(candidates, near.0, near.1) =>
                {
                    current
                }
                _ => near,
            });
        }
    }
    best.unwrap_or_else(|| {
        let index = (0..count)
            .min_by_key(|&i| {
                let v = candidates.vectors[i];
                (mv.0 - v.0).abs() + (mv.1 - v.1).abs()
            })
            .unwrap_or(0);
        (InterMode::New, index)
    })
}

/// The skipped-residual alternative: prediction only.
fn prediction_only(
    source: &Picture,
    position: (usize, usize),
    prediction: &Prediction,
) -> Residual {
    let mut residual = Residual::zero();
    residual.pixels = (prediction.luma, prediction.chroma);
    residual.distortion = distortion(source, position, &residual.pixels);
    residual
}

/// Quantizer step in reconstructed-sample units (AV2 transforms carry an
/// extra factor of eight over the Q3 table).
pub(crate) fn pixel_step(qindex: u8) -> f64 {
    const Q3_PER_SAMPLE: f64 = 64.0;
    f64::from(transform::quantizer_step_q3(qindex)) / Q3_PER_SAMPLE
}

fn quadrants(x: usize, y: usize) -> [(usize, usize); 4] {
    [(x, y), (x + TX4, y), (x, y + TX4), (x + TX4, y + TX4)]
}

fn add<const N: usize>(prediction: &[i32; N], residual: &[i32; N]) -> [i32; N] {
    std::array::from_fn(|i| (prediction[i] + residual[i]).clamp(0, 255))
}

fn difference8(source: &Picture, (x, y): (usize, usize), prediction: &[i32; 64]) -> [i32; 64] {
    let view = source.plane(PlaneIndex::Y).view();
    std::array::from_fn(|i| i32::from(view.row(y + i / TX8)[x + i % TX8]) - prediction[i])
}

fn difference4(
    source: &Picture,
    plane: PlaneIndex,
    (x, y): (usize, usize),
    prediction: &[i32; 16],
) -> [i32; 16] {
    let view = source.plane(plane).view();
    std::array::from_fn(|i| i32::from(view.row(y + i / TX4)[x + i % TX4]) - prediction[i])
}

/// Write a `size` x `size` block of clamped samples into `plane` of `picture`.
pub(crate) fn store(
    picture: &mut Picture,
    plane: PlaneIndex,
    (x, y): (usize, usize),
    size: usize,
    samples: &[i32],
) {
    let mut view = picture.plane_mut(plane).view_mut();
    for (row, values) in samples.chunks_exact(size).enumerate() {
        for (sample, &value) in view.row_mut(y + row)[x..x + size].iter_mut().zip(values) {
            *sample = value.clamp(0, 255) as u8;
        }
    }
}

/// Luma plus chroma squared error of reconstructed `pixels` at `(x, y)`.
fn distortion(source: &Picture, (x, y): (usize, usize), pixels: &([u8; 64], [[u8; 16]; 2])) -> u64 {
    let sse = |plane: PlaneIndex, (px, py): (usize, usize), size: usize, samples: &[u8]| -> u64 {
        let view = source.plane(plane).view();
        samples
            .chunks_exact(size)
            .enumerate()
            .flat_map(|(row, values)| {
                view.row(py + row)[px..px + size]
                    .iter()
                    .zip(values)
                    .map(|(&a, &b)| (i64::from(a) - i64::from(b)).pow(2) as u64)
            })
            .sum()
    };
    sse(PlaneIndex::Y, (x, y), BLOCK, &pixels.0)
        + sse(PlaneIndex::U, (x / 2, y / 2), TX4, &pixels.1[0])
        + sse(PlaneIndex::V, (x / 2, y / 2), TX4, &pixels.1[1])
}
