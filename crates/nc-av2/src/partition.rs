//! Regular AV2 shared-tree intra partition traversal for SB64 and 8×8 leaves.
//!
//! Adapted from pinned AVM v1.0.0 `write_partition`, `partition_plane_context`,
//! and `is_partition_implied_at_boundary`. Below 128×128, AV2 uses binary
//! rectangular partitions: a four-way square split is not legal. Extended partitions, SDP, and screen-content modes must be disabled.
use crate::entropy::{Reader, Writer};
use nc_common::decode::{DecodeError, Result};

const SPLIT: [u16; 16] = [
    4684, 9013, 9134, 13_400, 7807, 17_827, 16_614, 26_863, 10_834, 22_328, 20_784, 29_294, 12_276,
    25_805, 24_669, 31_239,
];
const RECT: [u16; 28] = [
    18_124, 22_595, 14_239, 16_697, 12_505, 19_955, 6156, 9491, 22_174, 25_768, 12_766, 19_879,
    18_914, 22_018, 14_388, 15_263, 18_338, 21_214, 12_690, 13_671, 17_490, 22_631, 10_847, 18_147,
    13_438, 16_847, 6550, 8450,
];

const MODE_SET: &[u16] = &[3905, 1746, 1044, 0];
const Y_DC: &[u16] = &[17_593, 12_693, 11_040, 8670, 6363, 5113, 3908, 0];
const UV_DC: &[u16] = &[23_405, 11_811, 9903, 8015, 6357, 4785, 2340, 0];
const DPCM: &[u16] = &[16_384, 0];

/// Write DC luma/chroma modes for a shared-tree chroma-reference block.
/// All previously coded neighbors must also use non-directional modes.
/// # Errors
/// Propagates entropy coding errors.
pub fn write_dc_modes(writer: &mut Writer, lossless: bool) -> Result<()> {
    if lossless {
        writer.model(0, DPCM, |m| &mut m.dpcm_y)?;
    }
    writer.model(0, MODE_SET, |m| &mut m.mode_set)?;
    writer.model(0, Y_DC, |m| &mut m.y_mode[0])?;
    if lossless {
        writer.model(0, DPCM, |m| &mut m.dpcm_uv)?;
    }
    writer.model(0, UV_DC, |m| &mut m.uv_mode[0])
}

/// Read the restricted DC modes emitted by [`write_dc_modes`].
/// # Errors
/// Rejects non-DC modes, DPCM, or a truncated entropy stream.
pub fn read_dc_modes(reader: &mut Reader<'_>, lossless: bool) -> Result<()> {
    if lossless {
        require(reader.model(DPCM, |m| &mut m.dpcm_y)?, 0)?;
    }
    require(reader.model(MODE_SET, |m| &mut m.mode_set)?, 0)?;
    require(reader.model(Y_DC, |m| &mut m.y_mode[0])?, 0)?;
    if lossless {
        require(reader.model(DPCM, |m| &mut m.dpcm_uv)?, 0)?;
    }
    require(reader.model(UV_DC, |m| &mut m.uv_mode[0])?, 0)
}

// AVM uses the reduced-set uniform seven-symbol CDF even where some choices
// cannot be selected for this block size. Do not shrink the alphabet.
const TX_SPLIT: &[u16] = &[3148, 0];
const TX_TYPE: &[u16] = &[28087, 23406, 18725, 14043, 9362, 4681, 0];

/// Split an 8×8 intra luma transform into four 4×4 transforms.
/// Call after modes and before coefficients, only for lossy `TX_MODE_SELECT`
/// frames with the reduced transform partition set. Chroma remains 4×4.
/// # Errors
/// Propagates entropy coding errors.
pub fn write_tx4_partition(writer: &mut Writer) -> Result<()> {
    writer.model(1, TX_SPLIT, |m| &mut m.tx_split[0])?;
    writer.model(0, TX_TYPE, |m| &mut m.tx_partition[0][0])
}

/// Read the lossy 8×8-to-four-4×4 transform partition.
/// # Errors
/// Rejects other transform partitions or a truncated stream.
pub fn read_tx4_partition(reader: &mut Reader<'_>) -> Result<()> {
    require(reader.model(TX_SPLIT, |m| &mut m.tx_split[0])?, 1)?;
    require(reader.model(TX_TYPE, |m| &mut m.tx_partition[0][0])?, 0)
}

/// Split an inter 8×8 luma transform into four 4×4 transforms.
/// Uses inter contexts with reduced partitions; call only for a non-skipped,
/// lossy block in a `TX_MODE_SELECT` frame.
/// # Errors
/// Propagates entropy coding errors.
pub fn write_inter_tx4_partition(writer: &mut Writer) -> Result<()> {
    writer.model(1, &[375, 0], |m| &mut m.tx_split[1])?;
    writer.model(0, TX_TYPE, |m| &mut m.tx_partition[1][0])
}

/// Read the inter 8×8-to-four-4×4 transform partition.
/// # Errors
/// Rejects other transform partitions and truncated streams.
pub fn read_inter_tx4_partition(reader: &mut Reader<'_>) -> Result<()> {
    require(reader.model(&[375, 0], |m| &mut m.tx_split[1])?, 1)?;
    require(reader.model(TX_TYPE, |m| &mut m.tx_partition[1][0])?, 0)
}

/// Signal a single unsplit lossy 8×8 luma transform.
/// # Errors
/// Propagates entropy errors.
pub fn write_tx8_partition(writer: &mut Writer, is_inter: bool) -> Result<()> {
    let index = usize::from(is_inter);
    writer.model(0, if is_inter { &[375, 0] } else { TX_SPLIT }, |m| {
        &mut m.tx_split[index]
    })
}

/// Decode either TX8 (true) or four TX4s (false) in an 8×8 luma coding block.
/// # Errors
/// Rejects unsupported rectangular transform layouts and malformed symbols.
pub fn read_tx_partition(reader: &mut Reader<'_>, is_inter: bool) -> Result<bool> {
    let index = usize::from(is_inter);
    let split = reader.model(if is_inter { &[375, 0] } else { TX_SPLIT }, |m| {
        &mut m.tx_split[index]
    })?;
    if split == 0 {
        return Ok(true);
    }
    require(reader.model(TX_TYPE, |m| &mut m.tx_partition[index][0])?, 0)?;
    Ok(false)
}

fn require(actual: usize, symbol: usize) -> Result<()> {
    if actual != symbol {
        return Err(DecodeError::Malformed(
            "AV2 unsupported regular partition/mode",
        ));
    }
    Ok(())
}

struct Context {
    width: usize,
    height: usize,
    above: Vec<u8>,
    left: [u8; 16],
}

impl Context {
    fn new(width: usize, height: usize) -> Result<Self> {
        if width == 0
            || height == 0
            || !width.is_multiple_of(8)
            || !height.is_multiple_of(8)
            || width > 65_536
            || height > 65_536
        {
            return Err(DecodeError::Malformed("AV2 regular partition dimensions"));
        }
        Ok(Self {
            width,
            height,
            above: vec![0; width / 4],
            left: [0; 16],
        })
    }

    fn visit<T>(
        &mut self,
        io: &mut T,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        symbol: &mut impl FnMut(&mut T, usize, &[u16], bool, usize) -> Result<()>,
        leaf: &mut impl FnMut(&mut T, usize, usize) -> Result<()>,
    ) -> Result<()> {
        if x >= self.width || y >= self.height {
            return Ok(());
        }
        let has_rows = y + h / 2 < self.height;
        let has_cols = x + w / 2 < self.width;
        // Boundary inference precedes all partition symbols in AVM. For our
        // square/2:1 nodes, inferred splits always lead back to this same set.
        let forced = if has_rows && has_cols {
            None
        } else if w == h {
            Some(has_rows && !has_cols)
        } else if h > w && (!has_rows || !has_cols && x + w / 4 >= self.width) {
            Some(false)
        } else if w > h && (!has_cols || !has_rows && y + h / 4 >= self.height) {
            Some(true)
        } else {
            None
        };
        let split = w != 8 || h != 8;
        let vertical = forced.unwrap_or(w > h);
        if forced.is_none() {
            let bw_log = (w / 4).ilog2() as usize;
            let bh_log = (h / 4).ilog2() as usize;
            let above = (self.above[x / 4] >> bw_log.saturating_sub(1)) & 1;
            let left = (self.left[(y / 4) & 15] >> bh_log.saturating_sub(1)) & 1;
            let raw = usize::from(left * 2 + above);
            let size_ctx = bw_log.max(bh_log).saturating_sub(1);
            if has_rows && has_cols {
                symbol(
                    io,
                    usize::from(split),
                    &[SPLIT[size_ctx * 4 + raw], 0],
                    false,
                    size_ctx * 4 + raw,
                )?;
            }
            if split {
                // Even when the chosen split gives square children, the other
                // rectangular direction remains legal (it can split again).
                let rect_size = if w == h {
                    match w {
                        8 | 16 => 0,
                        32 => 3,
                        64 => 6,
                        _ => unreachable!(),
                    }
                } else if w > h {
                    if w == 64 { 5 } else { 2 }
                } else if h == 64 {
                    4
                } else {
                    1
                };
                symbol(
                    io,
                    usize::from(vertical),
                    &[RECT[rect_size * 4 + raw], 0],
                    true,
                    rect_size * 4 + raw,
                )?;
            }
        }
        if !split {
            leaf(io, x, y)?;
            self.above[x / 4..x / 4 + 2].fill(62);
            self.left[(y / 4) & 15..((y / 4) & 15) + 2].fill(62);
        } else if vertical {
            self.visit(io, x, y, w / 2, h, symbol, leaf)?;
            self.visit(io, x + w / 2, y, w / 2, h, symbol, leaf)?;
        } else {
            self.visit(io, x, y, w, h / 2, symbol, leaf)?;
            self.visit(io, x, y + h / 2, w, h / 2, symbol, leaf)?;
        }
        Ok(())
    }

    fn traverse<T>(
        &mut self,
        io: &mut T,
        mut symbol: impl FnMut(&mut T, usize, &[u16], bool, usize) -> Result<()>,
        mut leaf: impl FnMut(&mut T, usize, usize) -> Result<()>,
    ) -> Result<()> {
        for y in (0..self.height).step_by(64) {
            self.left.fill(0);
            for x in (0..self.width).step_by(64) {
                self.visit(io, x, y, 64, 64, &mut symbol, &mut leaf)?;
            }
        }
        Ok(())
    }
}

/// Write a regular shared-tree partition and invoke `leaf` after each 8×8 node.
/// Coordinates are luma pixels; each leaf owns two 4×4 chroma blocks. The caller
/// writes modes and residuals in the callback, before the next partition node.
/// # Errors
/// Requires positive dimensions divisible by eight; propagates callback errors.
pub fn write_8x8(
    writer: &mut Writer,
    width: usize,
    height: usize,
    leaf: impl FnMut(&mut Writer, usize, usize) -> Result<()>,
) -> Result<()> {
    Context::new(width, height)?.traverse(
        writer,
        |w, symbol, cdf, rect, index| {
            w.model(symbol, cdf, |m| {
                if rect {
                    &mut m.rect[index]
                } else {
                    &mut m.split[index]
                }
            })
        },
        leaf,
    )
}

/// Read the partition subset emitted by [`write_8x8`].
/// # Errors
/// Rejects other partitions, invalid dimensions, and callback errors.
pub fn read_8x8(
    reader: &mut Reader<'_>,
    width: usize,
    height: usize,
    leaf: impl FnMut(&mut Reader<'_>, usize, usize) -> Result<()>,
) -> Result<()> {
    Context::new(width, height)?.traverse(
        reader,
        |r, symbol, cdf, rect, index| {
            require(
                r.model(cdf, |m| {
                    if rect {
                        &mut m.rect[index]
                    } else {
                        &mut m.split[index]
                    }
                })?,
                symbol,
            )
        },
        leaf,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    const REFERENCE_INTER_TX_TRACE: (u64, usize) = (15_431_112_097_797_065_015, 2);
    #[test]
    fn original_avm_inter_transform_partition_trace() {
        let mut hash = 14_695_981_039_346_656_037_u64;
        for (symbol, cdf) in [(1_u64, &[375, 0][..]), (0, TX_TYPE)] {
            for value in std::iter::once(symbol).chain(cdf.iter().map(|&v| u64::from(v))) {
                hash = (hash ^ value).wrapping_mul(1_099_511_628_211);
            }
        }
        assert_eq!((hash, 2), REFERENCE_INTER_TX_TRACE);
        let mut writer = Writer::new();
        write_inter_tx4_partition(&mut writer).unwrap();
        let packet = writer.finish();
        read_inter_tx4_partition(&mut Reader::new(&packet).unwrap()).unwrap();
    }

    const REFERENCE_TX_TRACE: (u64, usize) = (6_304_109_073_305_073_772, 2);

    #[test]
    fn original_avm_transform_partition_trace() {
        let mut hash = 14_695_981_039_346_656_037_u64;
        for (symbol, cdf) in [(1_u64, TX_SPLIT), (0, TX_TYPE)] {
            for value in std::iter::once(symbol).chain(cdf.iter().map(|&v| u64::from(v))) {
                hash = (hash ^ value).wrapping_mul(1_099_511_628_211);
            }
        }
        assert_eq!((hash, 2), REFERENCE_TX_TRACE);
        let mut writer = Writer::new();
        write_dc_modes(&mut writer, false).unwrap();
        write_tx4_partition(&mut writer).unwrap();
        let packet = writer.finish();
        let mut reader = Reader::new(&packet).unwrap();
        read_dc_modes(&mut reader, false).unwrap();
        read_tx4_partition(&mut reader).unwrap();
    }

    const REFERENCE_TRACE: [(u64, usize); 6] = [
        (11_177_593_530_534_780_299, 1),
        (12_533_257_701_386_276_712, 4),
        (8_206_196_605_830_944_025, 6),
        (12_307_546_906_268_168_638, 190),
        (13_929_457_352_609_380_318, 124),
        (8_107_322_983_209_155_998, 796),
    ];

    #[test]
    fn original_avm_partition_symbol_traces() {
        for ((width, height), expected) in
            [(8, 8), (16, 8), (8, 24), (64, 64), (72, 40), (128, 136)]
                .into_iter()
                .zip(REFERENCE_TRACE)
        {
            let mut state = (14_695_981_039_346_656_037_u64, 0);
            Context::new(width, height)
                .unwrap()
                .traverse(
                    &mut state,
                    |state, s, cdf, _, _| {
                        for value in
                            std::iter::once(s as u64).chain(cdf.iter().map(|&v| u64::from(v)))
                        {
                            state.0 = (state.0 ^ value).wrapping_mul(1_099_511_628_211);
                        }
                        state.1 += 1;
                        Ok(())
                    },
                    |_, _, _| Ok(()),
                )
                .unwrap();
            assert_eq!(state, expected, "{width}x{height}");
        }
    }

    #[test]
    fn coverage_and_entropy_with_interleaved_modes() {
        for (width, height) in [(8, 8), (16, 8), (8, 24), (64, 64), (72, 40), (128, 136)] {
            let mut writer = Writer::new();
            let mut encoded = Vec::new();
            write_8x8(&mut writer, width, height, |w, x, y| {
                encoded.push((x, y));
                write_dc_modes(w, true)
            })
            .unwrap();
            let packet = writer.finish();
            let mut reader = Reader::new(&packet).unwrap();
            let mut decoded = Vec::new();
            read_8x8(&mut reader, width, height, |r, x, y| {
                decoded.push((x, y));
                read_dc_modes(r, true)
            })
            .unwrap();
            assert_eq!(encoded, decoded);
            encoded.sort_unstable();
            encoded.dedup();
            assert_eq!(encoded.len(), width * height / 64);
            assert!(encoded.iter().all(|&(x, y)| x < width
                && y < height
                && x.is_multiple_of(8)
                && y.is_multiple_of(8)));
        }
    }
}
