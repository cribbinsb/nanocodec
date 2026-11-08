//! Initial native VP9 keyframes: 8x8 DC blocks with 4x4 transforms.
//!
//! This is a complete, deliberately restricted frame path, independent of the
//! shared mode-decision engine. It establishes bit-exact syntax/reconstruction
//! before adding selectable prediction, inter frames and engine integration.

use nc_common::decode::{DecodeError, Result};
use nc_common::{Picture, PlaneIndex};

use crate::bool_coder::{BoolReader, BoolWriter};
use crate::header::{KeyframeHeader, parse_keyframe, write_keyframe};
use crate::{coeff, dct, lossless, tables};

/// A native coded frame and the exact encoder reconstruction.
#[derive(Debug)]
pub struct EncodedFrame {
    /// Raw VP9 frame packet, without IVF framing.
    pub packet: Vec<u8>,
    /// Reconstructed pixels to compare with independent decoders.
    pub reconstruction: Picture,
}

fn dimensions(width: usize, height: usize) -> Result<()> {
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
        filter_level: 0,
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
    if h.quantizer_deltas != [0; 3] || h.filter_level != 0 {
        return Err(DecodeError::Unsupported(
            "VP9 decoder currently requires unfiltered frames without quantizer deltas",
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
    Ok(tile.reconstruction)
}

/// Shared structural traversal; decoding checks rather than assumes the subset.
enum Syntax<'a> {
    Write(BoolWriter),
    Read(BoolReader<'a>),
}

impl Syntax<'_> {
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

struct Tile<'a> {
    syntax: Syntax<'a>,
    source: Option<&'a Picture>,
    reconstruction: Picture,
    qindex: u8,
    partition_above: Vec<u8>,
    partition_left: Vec<u8>,
    nonzero_above: [Vec<bool>; 3],
    nonzero_left: [Vec<bool>; 3],
}

impl<'a> Tile<'a> {
    fn new(
        width: usize,
        height: usize,
        syntax: Syntax<'a>,
        source: Option<&'a Picture>,
        qindex: u8,
    ) -> Result<Self> {
        Ok(Self {
            syntax,
            source,
            qindex,
            reconstruction: Picture::new(width, height, 0)?,
            partition_above: vec![0; width / 8],
            partition_left: vec![0; height / 8],
            nonzero_above: std::array::from_fn(|p| vec![false; width / if p == 0 { 4 } else { 8 }]),
            nonzero_left: std::array::from_fn(|p| vec![false; height / if p == 0 { 4 } else { 8 }]),
        })
    }

    fn process(&mut self) -> Result<()> {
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
        let probabilities = tables::PARTITION[ctx];
        let half = size / 2;
        let rows = y + half < self.reconstruction.height();
        let cols = x + half < self.reconstruction.width();
        let split = size > 8;
        match (rows, cols) {
            (true, true) => {
                self.syntax.fixed(split, probabilities[0])?;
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
            self.block(x, y)?;
            // 8x8 blocks leave the 4x4 split bit clear (libvpx mask 0b1110).
            self.partition_above[x / 8] = 14;
            self.partition_left[y / 8] = 14;
        }
        Ok(())
    }

    fn block(&mut self, x: usize, y: usize) -> Result<()> {
        self.syntax.fixed(false, 192)?; // all blocks carry coefficient syntax: skip context 0
        self.syntax.fixed(false, tables::Y_DC)?; // neighboring modes are also DC
        self.syntax.fixed(false, tables::UV_DC)?;
        for plane in PlaneIndex::ALL {
            let size = if plane == PlaneIndex::Y { 8 } else { 4 };
            let px = if plane == PlaneIndex::Y { x } else { x / 2 };
            let py = if plane == PlaneIndex::Y { y } else { y / 2 };
            for dy in (0..size).step_by(4) {
                for dx in (0..size).step_by(4) {
                    self.transform(plane, px + dx, py + dy)?;
                }
            }
        }
        Ok(())
    }

    fn transform(&mut self, plane: PlaneIndex, x: usize, y: usize) -> Result<()> {
        let prediction = dc_prediction(&self.reconstruction, plane, x, y);
        let p = plane as usize;
        let context =
            usize::from(self.nonzero_above[p][x / 4]) + usize::from(self.nonzero_left[p][y / 4]);
        let (coefficients, nonzero) = match &mut self.syntax {
            Syntax::Write(writer) => {
                let source = self.source.expect("encoder source").plane(plane).view();
                let residual = std::array::from_fn(|i| {
                    i32::from(source.row(y + i / 4)[x + i % 4]) - prediction
                });
                let coefficients = if self.qindex == 0 {
                    lossless::forward(&residual)
                } else {
                    dct::quantize(&residual, self.qindex)
                };
                let nonzero = coeff::encode(writer, &coefficients, usize::from(p != 0), context)?;
                (coefficients, nonzero)
            }
            Syntax::Read(reader) => coeff::decode(reader, usize::from(p != 0), context)?,
        };
        // Own 8-bit 4x4 encodes cannot exceed this conservative bound.
        // Reject hostile coefficient amplitudes before inverse-transform math.
        if coefficients.iter().any(|&c| !(-4096..=4096).contains(&c)) {
            return Err(DecodeError::Unsupported(
                "VP9 coefficient amplitude outside initial subset",
            ));
        }
        let residual = if self.qindex == 0 {
            lossless::inverse(&coefficients)
        } else {
            dct::reconstruct(&coefficients, self.qindex)?
        };
        let mut output = self.reconstruction.plane_mut(plane).view_mut();
        for dy in 0..4 {
            for dx in 0..4 {
                output.row_mut(y + dy)[x + dx] =
                    (prediction + residual[dy * 4 + dx]).clamp(0, 255) as u8;
            }
        }
        self.nonzero_above[p][x / 4] = nonzero;
        self.nonzero_left[p][y / 4] = nonzero;
        Ok(())
    }
}

fn dc_prediction(picture: &Picture, plane: PlaneIndex, x: usize, y: usize) -> i32 {
    let view = picture.plane(plane).view();
    let mut total = 0;
    let mut count = 0;
    if y != 0 {
        for dx in 0..4 {
            total += i32::from(view.row(y - 1)[x + dx]);
        }
        count += 4;
    }
    if x != 0 {
        for dy in 0..4 {
            total += i32::from(view.row(y + dy)[x - 1]);
        }
        count += 4;
    }
    if count == 0 {
        128
    } else {
        (total + count / 2) / count
    }
}
