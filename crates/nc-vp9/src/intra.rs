//! Native VP9 intra and shared tile syntax/reconstruction.
//!
//! Intra uses 8x8 coding blocks with selectable 4x4 hybrid transforms. Forward
//! tiles add adaptive 8x8/16x16 blocks with cached motion prediction and TX8 DCT.

use nc_common::decode::{DecodeError, Result};
use nc_common::{Picture, PlaneIndex};

use crate::bool_coder::{BoolReader, BoolWriter};
use crate::header::{KeyframeHeader, parse_keyframe, write_keyframe};
use crate::{coeff, dct, hybrid, lossless, motion, prediction, search, tables};

/// A native coded frame and the exact encoder reconstruction.
#[derive(Debug)]
pub struct EncodedFrame {
    /// Raw VP9 frame packet, without IVF framing.
    pub packet: Vec<u8>,
    /// Reconstructed pixels to compare with independent decoders.
    pub reconstruction: Picture,
}

pub(crate) fn dimensions(width: usize, height: usize) -> Result<()> {
    if width == 0
        || height == 0
        || width > 4096
        || height > 4096
        || !width.is_multiple_of(8)
        || !height.is_multiple_of(8)
    {
        return Err(DecodeError::Unsupported(
            "VP9 initial subset requires multiples of 8 up to 4096",
        ));
    }
    Ok(())
}

/// Encode one 8-bit 4:2:0 picture as a lossless, one-tile keyframe.
/// # Errors
/// Rejects unsupported dimensions and allocation failures.
pub fn encode_lossless(source: &Picture) -> Result<EncodedFrame> {
    encode_keyframe(source, 0)
}

/// Encode a one-tile keyframe at native qindex 0..255 (zero is lossless).
/// # Errors
/// Rejects unsupported dimensions and allocation failures.
pub fn encode_keyframe(source: &Picture, qindex: u8) -> Result<EncodedFrame> {
    dimensions(source.width(), source.height())?;
    let mut compressed = BoolWriter::new();
    if qindex != 0 {
        compressed.write(false, 128); // ONLY_4X4 transform mode, two-bit literal 0
        compressed.write(false, 128);
    }
    compressed.write(false, 128); // default 4x4 coefficient probabilities
    for _ in 0..3 {
        compressed.write(false, 252);
    } // default skip probabilities
    let compressed = compressed.finish();
    let header = KeyframeHeader {
        width: source.width() as u32,
        height: source.height() as u32,
        render_size: (source.width() as u32, source.height() as u32),
        show_frame: true,
        error_resilient: true,
        color_space: 1,
        full_range: false,
        refresh_context: false,
        parallel_decoding: true,
        context_index: 0,
        filter_level: qindex / 8,
        sharpness: 0,
        filter_deltas_enabled: false,
        filter_deltas: [1, 0, -1, -1, 0, 0],
        quantizer: qindex,
        quantizer_deltas: [0; 3],
    };
    let mut tile = Tile::new(
        source.width(),
        source.height(),
        Syntax::Write(BoolWriter::new()),
        Some(source),
        qindex,
    )?;
    tile.process()?;
    crate::filter::apply(&mut tile.reconstruction, header.filter_level, 0, &[])?;
    let Syntax::Write(writer) = tile.syntax else {
        unreachable!()
    };
    let mut packet = write_keyframe(&header, compressed.len())?;
    packet.extend(compressed);
    packet.extend(writer.finish());
    Ok(EncodedFrame {
        packet,
        reconstruction: tile.reconstruction,
    })
}

/// Decode nanocodec's current lossless intra subset into an owned picture.
/// # Errors
/// Rejects unsupported tools, invalid/truncated syntax and excessive dimensions.
pub fn decode_lossless(packet: &[u8]) -> Result<Picture> {
    if parse_keyframe(packet)?.header.quantizer != 0 {
        return Err(DecodeError::Unsupported("VP9 frame is not lossless"));
    }
    decode_keyframe(packet)
}

/// Decode the current DC-intra, 4x4-transform subset at any quantizer.
/// # Errors
/// Rejects unsupported tools, invalid/truncated syntax and excessive dimensions.
pub fn decode_keyframe(packet: &[u8]) -> Result<Picture> {
    let frame = parse_keyframe(packet)?;
    let h = frame.header;
    dimensions(h.width as usize, h.height as usize)?;
    if h.quantizer_deltas != [0; 3]
        || h.filter_deltas_enabled
        || (h.quantizer == 0 && h.filter_level != 0)
    {
        return Err(DecodeError::Unsupported(
            "VP9 decoder requires no quantizer/filter deltas and no lossless filtering",
        ));
    }
    let mut compressed = BoolReader::new(frame.compressed_header)?;
    if h.quantizer != 0 && (compressed.read(128)? || compressed.read(128)?) {
        return Err(DecodeError::Unsupported(
            "VP9 transform mode other than ONLY_4X4",
        ));
    }
    if compressed.read(128)? {
        return Err(DecodeError::Unsupported(
            "VP9 coefficient probability updates",
        ));
    }
    for _ in 0..3 {
        if compressed.read(252)? {
            return Err(DecodeError::Unsupported("VP9 skip probability updates"));
        }
    }
    let mut tile = Tile::new(
        h.width as usize,
        h.height as usize,
        Syntax::Read(BoolReader::new(frame.tile)?),
        None,
        h.quantizer,
    )?;
    tile.process()?;
    crate::filter::apply(&mut tile.reconstruction, h.filter_level, h.sharpness, &[])?;
    Ok(tile.reconstruction)
}

/// Shared structural traversal; decoding checks rather than assumes the subset.
pub(crate) enum Syntax<'a> {
    Write(BoolWriter),
    Read(BoolReader<'a>),
}

impl Syntax<'_> {
    fn bit(&mut self, value: bool, probability: u8) -> Result<bool> {
        match self {
            Self::Write(writer) => {
                writer.write(value, probability);
                Ok(value)
            }
            Self::Read(reader) => reader.read(probability),
        }
    }

    fn intra_mode(&mut self, selected: usize, probs: &[u8; 9]) -> Result<usize> {
        if !self.bit(selected != 0, probs[0])? {
            return Ok(0);
        }
        if !self.bit(selected != 9, probs[1])? {
            return Ok(9);
        }
        if !self.bit(selected != 1, probs[2])? {
            return Ok(1);
        }
        self.fixed(false, probs[3])?;
        self.fixed(false, probs[4])?;
        Ok(2)
    }

    fn fixed(&mut self, expected: bool, probability: u8) -> Result<()> {
        match self {
            Self::Write(writer) => writer.write(expected, probability),
            Self::Read(reader) => {
                if reader.read(probability)? != expected {
                    return Err(DecodeError::Unsupported(
                        "VP9 partition/prediction outside initial subset",
                    ));
                }
            }
        }
        Ok(())
    }
}

pub(crate) struct Tile<'a> {
    pub(crate) syntax: Syntax<'a>,
    source: Option<&'a Picture>,
    reference: Option<&'a Picture>,
    search: search::Search,
    inter_tx8: bool,
    current_size: usize,
    pub(crate) large_blocks: Vec<bool>,
    #[cfg(test)]
    diagnostic_skips: Option<Vec<bool>>,
    inter_prediction: [[u8; 256]; 3],
    inter_coefficients8: [[i32; 64]; 6],
    inter_coefficients4: [[i32; 16]; 6],
    pub(crate) reconstruction: Picture,
    qindex: u8,
    vectors: Vec<(i32, i32)>,
    motion_counters: Vec<usize>,
    intra_modes: Vec<usize>,
    current_modes: [usize; 2],
    pub(crate) skipped: Vec<bool>,
    block_nonzero: bool,
    current_skip: bool,
    current_motion: (i32, i32),
    partition_above: Vec<u8>,
    partition_left: Vec<u8>,
    nonzero_above: [Vec<bool>; 3],
    nonzero_left: [Vec<bool>; 3],
}

impl<'a> Tile<'a> {
    pub(crate) fn new(
        width: usize,
        height: usize,
        syntax: Syntax<'a>,
        source: Option<&'a Picture>,
        qindex: u8,
    ) -> Result<Self> {
        Ok(Self {
            syntax,
            source,
            reference: None,
            search: search::Search::new(qindex),
            inter_tx8: false,
            current_size: 8,
            large_blocks: vec![false; width / 8 * (height / 8)],
            #[cfg(test)]
            diagnostic_skips: None,
            inter_prediction: [[0; 256]; 3],
            inter_coefficients8: [[0; 64]; 6],
            inter_coefficients4: [[0; 16]; 6],
            qindex,
            vectors: vec![(0, 0); width / 8 * (height / 8)],
            motion_counters: vec![0; width / 8 * (height / 8)],
            intra_modes: vec![0; width / 8 * (height / 8)],
            current_modes: [0; 2],
            skipped: vec![false; width / 8 * (height / 8)],
            block_nonzero: false,
            current_skip: false,
            current_motion: (0, 0),
            reconstruction: Picture::new(width, height, 0)?,
            partition_above: vec![0; width / 8],
            partition_left: vec![0; height / 8],
            nonzero_above: std::array::from_fn(|p| vec![false; width / if p == 0 { 4 } else { 8 }]),
            nonzero_left: std::array::from_fn(|p| vec![false; height / if p == 0 { 4 } else { 8 }]),
        })
    }

    pub(crate) fn set_search_params(&mut self, params: search::SearchParams) {
        self.search.set_params(params);
    }

    pub(crate) fn set_inter_transform8(&mut self, enabled: bool) {
        self.inter_tx8 = enabled;
    }

    pub(crate) fn set_reference(&mut self, reference: &'a Picture) {
        self.reference = Some(reference);
    }

    pub(crate) fn process(&mut self) -> Result<()> {
        for y in (0..self.reconstruction.height()).step_by(64) {
            for x in (0..self.reconstruction.width()).step_by(64) {
                self.partition(x, y, 64)?;
            }
        }
        Ok(())
    }

    fn partition(&mut self, x: usize, y: usize, size: usize) -> Result<()> {
        if x >= self.reconstruction.width() || y >= self.reconstruction.height() {
            return Ok(());
        }
        let level = size.ilog2() as usize - 3;
        let ctx = level * 4
            + usize::from((self.partition_above[x / 8] >> level) & 1)
            + 2 * usize::from((self.partition_left[y / 8] >> level) & 1);
        let probabilities = if self.reference.is_some() {
            tables::INTER_PARTITION[ctx]
        } else {
            tables::PARTITION[ctx]
        };
        let half = size / 2;
        let rows = y + half < self.reconstruction.height();
        let cols = x + half < self.reconstruction.width();
        let merged = if size == 16 && rows && cols && self.inter_tx8 {
            if let (Some(source), Some(reference)) = (self.source, self.reference) {
                self.search
                    .merge_motion(source, reference, x, y, self.nearest(x, y, 16))?
            } else {
                None
            }
        } else {
            None
        };
        let mut split = size > 8 && merged.is_none();
        match (rows, cols) {
            (true, true) => {
                if size == 16 && self.inter_tx8 {
                    split = self.syntax.bit(split, probabilities[0])?;
                } else {
                    self.syntax.fixed(split, probabilities[0])?;
                }
                if split {
                    self.syntax.fixed(true, probabilities[1])?;
                    self.syntax.fixed(true, probabilities[2])?;
                }
            }
            (false, true) => self.syntax.fixed(true, probabilities[1])?,
            (true, false) => self.syntax.fixed(true, probabilities[2])?,
            (false, false) => {}
        }
        if split {
            for (dx, dy) in [(0, 0), (half, 0), (0, half), (half, half)] {
                self.partition(x + dx, y + dy, half)?;
            }
        } else {
            self.block(x, y, size, merged)?;
            // libvpx partition_context_lookup: 16x16=1100, 8x8=1110.
            let mask = if size == 16 { 12 } else { 14 };
            self.partition_above[x / 8..(x + size) / 8].fill(mask);
            self.partition_left[y / 8..(y + size) / 8].fill(mask);
        }
        Ok(())
    }

    fn nearest(&self, x: usize, y: usize, size: usize) -> (i32, i32) {
        let stride = self.reconstruction.width() / 8;
        let index = y / 8 * stride + x / 8;
        let above = (y != 0).then(|| index - stride);
        let left = (x != 0).then(|| index - 1);
        let mv = above.or(left).map_or((0, 0), |i| self.vectors[i]);
        (
            mv.0.clamp(
                -(y as i32) * 8 - 128,
                (self.reconstruction.height() - y - size) as i32 * 8 + 128,
            ),
            mv.1.clamp(
                -(x as i32) * 8 - 128,
                (self.reconstruction.width() - x - size) as i32 * 8 + 128,
            ),
        )
    }

    fn block(&mut self, x: usize, y: usize, size: usize, merged: Option<(i32, i32)>) -> Result<()> {
        self.current_size = size;
        let stride = self.reconstruction.width() / 8;
        let index = y / 8 * stride + x / 8;
        let context = usize::from(y != 0 && self.skipped[index - stride])
            + usize::from(x != 0 && self.skipped[index - 1]);
        let above = (y != 0).then(|| index - stride);
        let left = (x != 0).then(|| index - 1);
        let predictor = self.nearest(x, y, size);
        let selected = if let Some(mv) = merged {
            mv
        } else if let (Some(source), Some(reference)) = (self.source, self.reference) {
            self.search.find(source, reference, x, y, predictor)?.0
        } else {
            (0, 0)
        };
        if self.source.is_some() && self.reference.is_some() {
            self.cache_inter_prediction(x, y, selected)?;
        }
        let skip = self.exact_prediction(x, y)
            || (self.source.is_some()
                && self.reference.is_some()
                && self.prepare_inter_coefficients(x, y));
        #[cfg(test)]
        let skip = self
            .diagnostic_skips
            .as_ref()
            .map_or(skip, |flags| flags[index]);
        self.current_skip = self.syntax.bit(skip, [192, 128, 64][context])?;
        self.block_nonzero = false;
        if self.reference.is_some() {
            self.syntax.fixed(true, 9)?;
            self.syntax
                .fixed(false, if x == 0 && y == 0 { 142 } else { 238 })?;
            let counter: usize = [above, left]
                .into_iter()
                .flatten()
                .map(|i| self.motion_counters[i])
                .sum();
            let context = [2, 3, 4, 1, 3, 0, 0][counter];
            self.inter_motion(index, predictor, selected, context)?;
            if self.source.is_none() {
                self.cache_inter_prediction(x, y, self.current_motion)?;
            }
        } else {
            self.code_intra_modes(x, y, index, above, left)?;
        }
        for plane in PlaneIndex::ALL {
            let sub = usize::from(plane != PlaneIndex::Y);
            let plane_size = size >> sub;
            let step = if self.inter_tx8 && plane_size >= 8 {
                8
            } else {
                4
            };
            for dy in (0..plane_size).step_by(step) {
                for dx in (0..plane_size).step_by(step) {
                    let (px, py) = ((x >> sub) + dx, (y >> sub) + dy);
                    if step == 8 {
                        self.transform8(plane, px, py)?;
                    } else {
                        self.transform(plane, px, py)?;
                    }
                }
            }
        }
        // VP9 marks residual-free inter blocks skipped after reconstruction;
        // this effective flag also enters the next block's skip context.
        self.skipped[index] =
            self.current_skip || (self.reference.is_some() && !self.block_nonzero);
        for dy in 0..size / 8 {
            for dx in 0..size / 8 {
                let i = index + dy * stride + dx;
                self.vectors[i] = self.vectors[index];
                self.motion_counters[i] = self.motion_counters[index];
                self.skipped[i] = self.skipped[index];
                self.large_blocks[i] = size == 16;
            }
        }
        Ok(())
    }

    fn code_intra_modes(
        &mut self,
        x: usize,
        y: usize,
        index: usize,
        above: Option<usize>,
        left: Option<usize>,
    ) -> Result<()> {
        let above_mode = above.map_or(0, |i| self.intra_modes[i]);
        let left_mode = left.map_or(0, |i| self.intra_modes[i]);
        let selected = self.source.map_or(0, |source| {
            prediction::choose(
                source,
                &self.reconstruction,
                PlaneIndex::Y,
                x,
                y,
                8,
                self.qindex,
            )
        });
        let luma = self
            .syntax
            .intra_mode(selected, &tables::Y_MODES[above_mode][left_mode])?;
        self.intra_modes[index] = luma;
        let selected = self.source.map_or(0, |source| {
            prediction::choose(
                source,
                &self.reconstruction,
                PlaneIndex::U,
                x / 2,
                y / 2,
                4,
                self.qindex,
            )
        });
        let chroma = self.syntax.intra_mode(selected, &tables::UV_MODES[luma])?;
        self.current_modes = [luma, chroma];
        Ok(())
    }

    fn inter_motion(
        &mut self,
        index: usize,
        predictor: (i32, i32),
        selected: (i32, i32),
        context: usize,
    ) -> Result<()> {
        // libvpx vp9_inter_mode_tree: ZERO=0, NEAREST=10, NEW=111.
        // Prefer nearest even for zero vectors; default ZERO probability is tiny.
        let nonzero_mode = self.syntax.bit(
            selected == predictor || selected != (0, 0),
            tables::INTER_MODES[context][0],
        )?;
        let new = nonzero_mode
            && self
                .syntax
                .bit(selected != predictor, tables::INTER_MODES[context][1])?;
        self.current_motion = if new {
            self.syntax.fixed(true, tables::INTER_MODES[context][2])?;
            match &mut self.syntax {
                Syntax::Write(writer) => {
                    motion::encode(writer, selected.0 - predictor.0, selected.1 - predictor.1)?;
                    selected
                }
                Syntax::Read(reader) => {
                    let difference = motion::decode(reader)?;
                    (predictor.0 + difference.0, predictor.1 + difference.1)
                }
            }
        } else if nonzero_mode {
            predictor
        } else {
            (0, 0)
        };
        if self.current_motion.0.abs() > 512 || self.current_motion.1.abs() > 512 {
            return Err(DecodeError::Unsupported("VP9 motion outside emitted range"));
        }
        self.vectors[index] = self.current_motion;
        self.motion_counters[index] = if new {
            1
        } else if nonzero_mode {
            0
        } else {
            3
        };
        Ok(())
    }

    fn cache_inter_prediction(&mut self, x: usize, y: usize, mv: (i32, i32)) -> Result<()> {
        let reference = self.reference.expect("inter reference");
        for plane in PlaneIndex::ALL {
            let sub = usize::from(plane != PlaneIndex::Y);
            let size = self.current_size >> sub;
            motion::predict_bilinear(
                reference.plane(plane),
                (x >> sub) as i32,
                (y >> sub) as i32,
                mv.0,
                mv.1,
                sub as u8,
                size,
                size,
                &mut self.inter_prediction[plane as usize],
            )?;
        }
        Ok(())
    }

    fn exact_prediction(&self, x: usize, y: usize) -> bool {
        let (Some(source), Some(_)) = (self.source, self.reference) else {
            return false;
        };
        for plane in PlaneIndex::ALL {
            let sub = usize::from(plane != PlaneIndex::Y);
            let size = self.current_size >> sub;
            let prediction = &self.inter_prediction[plane as usize];
            let view = source.plane(plane).view();
            for row in 0..size {
                if view.row((y >> sub) + row)[(x >> sub)..(x >> sub) + size]
                    != prediction[row * size..(row + 1) * size]
                {
                    return false;
                }
            }
        }
        true
    }

    fn coefficient_index(plane: PlaneIndex, x: usize, y: usize) -> usize {
        if plane == PlaneIndex::Y {
            (y % 8 / 4) * 2 + x % 8 / 4
        } else {
            3 + plane as usize
        }
    }

    /// Quantize once before emitting skip syntax; reuse coefficients for coding.
    fn prepare_inter_coefficients(&mut self, x: usize, y: usize) -> bool {
        let source = self.source.expect("encoder source");
        let mut all_zero = true;
        for plane in PlaneIndex::ALL {
            let view = source.plane(plane).view();
            let sub = usize::from(plane != PlaneIndex::Y);
            let size = self.current_size >> sub;
            if self.inter_tx8 && size >= 8 {
                for dy in (0..size).step_by(8) {
                    for dx in (0..size).step_by(8) {
                        let (bx, by) = ((x >> sub) + dx, (y >> sub) + dy);
                        let samples = self.prediction8(plane, bx, by);
                        let residual = std::array::from_fn(|i| {
                            i32::from(view.row(by + i / 8)[bx + i % 8]) - i32::from(samples[i])
                        });
                        let coefficients = crate::dct8::quantize(&residual, self.qindex);
                        all_zero &= coefficients.iter().all(|&c| c == 0);
                        let index = self.coefficient_index8(plane, bx, by);
                        self.inter_coefficients8[index] = coefficients;
                    }
                }
                continue;
            }
            let sub = usize::from(plane != PlaneIndex::Y);
            for dy in (0..8 >> sub).step_by(4) {
                for dx in (0..8 >> sub).step_by(4) {
                    let (bx, by) = ((x >> sub) + dx, (y >> sub) + dy);
                    let prediction = self.prediction(plane, bx, by);
                    let residual = std::array::from_fn(|i| {
                        i32::from(view.row(by + i / 4)[bx + i % 4]) - prediction[i]
                    });
                    let coefficients = if self.qindex == 0 {
                        lossless::forward(&residual)
                    } else {
                        dct::quantize(&residual, self.qindex)
                    };
                    all_zero &= coefficients.iter().all(|&c| c == 0);
                    self.inter_coefficients4[Self::coefficient_index(plane, bx, by)] = coefficients;
                }
            }
        }
        all_zero
    }

    fn coefficient_index8(&self, plane: PlaneIndex, x: usize, y: usize) -> usize {
        if plane == PlaneIndex::Y {
            (y % self.current_size / 8) * 2 + x % self.current_size / 8
        } else {
            3 + plane as usize
        }
    }

    fn prediction8(&self, plane: PlaneIndex, x: usize, y: usize) -> [u8; 64] {
        let size = self.current_size >> usize::from(plane != PlaneIndex::Y);
        std::array::from_fn(|i| {
            self.inter_prediction[plane as usize][(y % size + i / 8) * size + x % size + i % 8]
        })
    }

    fn transform8(&mut self, plane: PlaneIndex, x: usize, y: usize) -> Result<()> {
        let samples = self.prediction8(plane, x, y);
        let p = plane as usize;
        let index = self.coefficient_index8(plane, x, y);
        let context = usize::from(self.nonzero_above[p][x / 4..x / 4 + 2].iter().any(|&v| v))
            + usize::from(self.nonzero_left[p][y / 4..y / 4 + 2].iter().any(|&v| v));
        let (coefficients, nonzero) = if self.current_skip {
            ([0; 64], false)
        } else {
            match &mut self.syntax {
                Syntax::Write(writer) => {
                    let coefficients = self.inter_coefficients8[index];
                    let nonzero = coeff::encode(
                        writer,
                        &coefficients,
                        usize::from(p != 0),
                        context,
                        true,
                        0,
                    )?;
                    (coefficients, nonzero)
                }
                Syntax::Read(reader) => {
                    coeff::decode(reader, usize::from(p != 0), context, true, 0)?
                }
            }
        };
        let residual = if nonzero {
            crate::dct8::reconstruct(&coefficients, self.qindex)?
        } else {
            [0; 64]
        };
        let mut output = self.reconstruction.plane_mut(plane).view_mut();
        for row in 0..8 {
            for col in 0..8 {
                output.row_mut(y + row)[x + col] = (i32::from(samples[row * 8 + col])
                    + residual[row * 8 + col])
                    .clamp(0, 255) as u8;
            }
        }
        self.block_nonzero |= nonzero;
        self.nonzero_above[p][x / 4..x / 4 + 2].fill(nonzero);
        self.nonzero_left[p][y / 4..y / 4 + 2].fill(nonzero);
        Ok(())
    }

    fn prediction(&self, plane: PlaneIndex, x: usize, y: usize) -> [i32; 16] {
        if self.reference.is_some() {
            let size = if plane == PlaneIndex::Y { 8 } else { 4 };
            let samples = &self.inter_prediction[plane as usize];
            std::array::from_fn(|i| {
                i32::from(samples[(y % size + i / 4) * size + x % size + i % 4])
            })
        } else {
            let samples = prediction::predict(
                &self.reconstruction,
                plane,
                x,
                y,
                4,
                self.current_modes[usize::from(plane != PlaneIndex::Y)],
            );
            std::array::from_fn(|i| samples[i])
        }
    }

    fn transform(&mut self, plane: PlaneIndex, x: usize, y: usize) -> Result<()> {
        let prediction = self.prediction(plane, x, y);
        let transform = if self.reference.is_none() && plane == PlaneIndex::Y {
            match self.current_modes[0] {
                1 => hybrid::Transform::AdstDct,
                2 => hybrid::Transform::DctAdst,
                9 => hybrid::Transform::AdstAdst,
                _ => hybrid::Transform::DctDct,
            }
        } else {
            hybrid::Transform::DctDct
        };
        let scan = if self.qindex == 0 {
            0
        } else {
            match transform {
                hybrid::Transform::AdstDct => 1,
                hybrid::Transform::DctAdst => 2,
                _ => 0,
            }
        };
        let p = plane as usize;
        let context =
            usize::from(self.nonzero_above[p][x / 4]) + usize::from(self.nonzero_left[p][y / 4]);
        let (coefficients, nonzero) = if self.current_skip {
            ([0; 16], false)
        } else {
            match &mut self.syntax {
                Syntax::Write(writer) => {
                    let coefficients = if self.reference.is_some() {
                        self.inter_coefficients4[Self::coefficient_index(plane, x, y)]
                    } else {
                        let source = self.source.expect("encoder source").plane(plane).view();
                        let residual = std::array::from_fn(|i| {
                            i32::from(source.row(y + i / 4)[x + i % 4]) - prediction[i]
                        });
                        if self.qindex == 0 {
                            lossless::forward(&residual)
                        } else if transform == hybrid::Transform::DctDct {
                            dct::quantize(&residual, self.qindex)
                        } else {
                            hybrid::quantize(&residual, self.qindex, transform)
                        }
                    };
                    let nonzero = coeff::encode(
                        writer,
                        &coefficients,
                        usize::from(p != 0),
                        context,
                        self.reference.is_some(),
                        scan,
                    )?;
                    (coefficients, nonzero)
                }
                Syntax::Read(reader) => coeff::decode(
                    reader,
                    usize::from(p != 0),
                    context,
                    self.reference.is_some(),
                    scan,
                )?,
            }
        };
        // Own 8-bit 4x4 encodes cannot exceed this conservative bound.
        // Reject hostile coefficient amplitudes before inverse-transform math.
        if coefficients.iter().any(|&c| !(-4096..=4096).contains(&c)) {
            return Err(DecodeError::Unsupported(
                "VP9 coefficient amplitude outside initial subset",
            ));
        }
        let residual = if !nonzero {
            [0; 16]
        } else if self.qindex == 0 {
            lossless::inverse(&coefficients)
        } else if transform == hybrid::Transform::DctDct {
            dct::reconstruct(&coefficients, self.qindex)?
        } else {
            hybrid::reconstruct(&coefficients, self.qindex, transform)?
        };
        let mut output = self.reconstruction.plane_mut(plane).view_mut();
        for dy in 0..4 {
            for dx in 0..4 {
                output.row_mut(y + dy)[x + dx] =
                    (prediction[dy * 4 + dx] + residual[dy * 4 + dx]).clamp(0, 255) as u8;
            }
        }
        self.block_nonzero |= nonzero;
        self.nonzero_above[p][x / 4] = nonzero;
        self.nonzero_left[p][y / 4] = nonzero;
        Ok(())
    }
}

#[cfg(test)]
#[path = "diagnostics.rs"]
mod diagnostics;
