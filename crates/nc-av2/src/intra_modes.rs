//! Basic AV2 intra modes for uniform 8×8 blocks with fixed frame CDFs.
//!
//! Mode ordering follows pinned AVM v1.0.0 `get_y_intra_mode_set`,
//! `get_uv_intra_mode_set` and the original bitstream writers (BSD-3-Clause-Clear).
//! Directional neighbors refer to the block above the rightmost sample and
//! left of the bottommost sample; these coincide with ordinary neighbors for
//! uniform 8×8 leaves. Sequence optional intra tools must be disabled.
use crate::entropy::{Reader, Writer};
use nc_common::decode::{DecodeError, Result};

/// Supported prediction directions; syntax indices depend on neighbors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Mean of available reconstructed edges.
    #[default]
    Dc,
    /// Copy the above edge (zero-angle vertical prediction).
    Vertical,
    /// Copy the left edge (zero-angle horizontal prediction).
    Horizontal,
    /// Nearest edge to the planar extrapolation.
    Paeth,
}
impl Mode {
    /// Modes available to the initial bounded mode search.
    pub const ALL: [Self; 4] = [Self::Dc, Self::Vertical, Self::Horizontal, Self::Paeth];
    /// Whether this mode enters the directional context count.
    #[must_use]
    pub const fn directional(self) -> bool {
        matches!(self, Self::Vertical | Self::Horizontal)
    }
}

const MODE_SET: &[u16] = &[3905, 1746, 1044, 0];
const Y_MODE: [[u16; 8]; 3] = [
    [17_593, 12_693, 11_040, 8670, 6363, 5113, 3908, 0],
    [22_654, 17_811, 15_953, 13_641, 12_621, 7185, 5599, 0],
    [27_132, 23_764, 22_312, 20_646, 20_024, 12_443, 7161, 0],
];
const UV_MODE: [[u16; 8]; 2] = [
    [23_405, 11_811, 9903, 8015, 6357, 4785, 2340, 0],
    [11_486, 9158, 4560, 3457, 2420, 1610, 1277, 0],
];
const DPCM: &[u16] = &[16_384, 0];

fn context(above: Option<Mode>, left: Option<Mode>) -> usize {
    usize::from(above.is_some_and(Mode::directional))
        + usize::from(left.is_some_and(Mode::directional))
}

fn first_direction(above: Option<Mode>, left: Option<Mode>) -> Mode {
    left.filter(|mode| mode.directional())
        .or_else(|| above.filter(|mode| mode.directional()))
        .unwrap_or(Mode::Vertical)
}

fn y_index(mode: Mode, first: Mode) -> usize {
    match mode {
        Mode::Dc => 0,
        Mode::Paeth => 4,
        _ if mode == first => 5,
        _ => 6,
    }
}

fn from_y_index(index: usize, first: Mode) -> Result<Mode> {
    match index {
        0 => Ok(Mode::Dc),
        4 => Ok(Mode::Paeth),
        5 => Ok(first),
        6 => Ok(if first == Mode::Vertical {
            Mode::Horizontal
        } else {
            Mode::Vertical
        }),
        _ => Err(DecodeError::Unsupported(
            "AV2 intra mode outside DC/H/V/Paeth subset",
        )),
    }
}

fn uv_index(mode: Mode, luma: Mode) -> usize {
    if !luma.directional() {
        return y_index(mode, Mode::Vertical);
    }
    match mode {
        _ if mode == luma => 0,
        Mode::Dc => 1,
        Mode::Paeth => 5,
        _ => 6,
    }
}

fn from_uv_index(index: usize, luma: Mode) -> Result<Mode> {
    if !luma.directional() {
        return from_y_index(index, Mode::Vertical);
    }
    match index {
        0 => Ok(luma),
        1 => Ok(Mode::Dc),
        5 => Ok(Mode::Paeth),
        6 => Ok(if luma == Mode::Vertical {
            Mode::Horizontal
        } else {
            Mode::Vertical
        }),
        _ => Err(DecodeError::Unsupported(
            "AV2 chroma mode outside DC/H/V/Paeth subset",
        )),
    }
}

/// Approximate bits of DC luma and chroma modes under fixed CDFs, for the
/// engine's intra/inter ranking.
#[must_use]
pub fn dc_bits(above: Option<Mode>, left: Option<Mode>) -> f32 {
    use crate::mv_refs::fixed_symbol_bits;
    fixed_symbol_bits(MODE_SET, 0)
        + fixed_symbol_bits(
            &Y_MODE[context(above, left)],
            y_index(Mode::Dc, Mode::Vertical),
        )
        + fixed_symbol_bits(&UV_MODE[0], uv_index(Mode::Dc, Mode::Dc))
}

#[cfg(test)]
fn symbols(
    lossless: bool,
    above: Option<Mode>,
    left: Option<Mode>,
    luma: Mode,
    chroma: Mode,
    mut symbol: impl FnMut(usize, &[u16]) -> Result<()>,
) -> Result<()> {
    if lossless {
        symbol(0, DPCM)?;
    }
    symbol(0, MODE_SET)?;
    symbol(
        y_index(luma, first_direction(above, left)),
        &Y_MODE[context(above, left)],
    )?;
    if lossless {
        symbol(0, DPCM)?;
    }
    symbol(
        uv_index(chroma, luma),
        &UV_MODE[usize::from(luma.directional())],
    )
}

/// Write luma and chroma modes with DPCM disabled, chroma-from-luma disabled, and no MRL.
/// # Errors
/// Propagates entropy coding errors.
pub fn write(
    writer: &mut Writer,
    lossless: bool,
    above: Option<Mode>,
    left: Option<Mode>,
    luma: Mode,
    chroma: Mode,
) -> Result<()> {
    if lossless {
        writer.model(0, DPCM, |m| &mut m.dpcm_y)?;
    }
    writer.model(0, MODE_SET, |m| &mut m.mode_set)?;
    writer.model(
        y_index(luma, first_direction(above, left)),
        &Y_MODE[context(above, left)],
        |m| &mut m.y_mode[context(above, left)],
    )?;
    if lossless {
        writer.model(0, DPCM, |m| &mut m.dpcm_uv)?;
    }
    writer.model(
        uv_index(chroma, luma),
        &UV_MODE[usize::from(luma.directional())],
        |m| &mut m.uv_mode[usize::from(luma.directional())],
    )
}

/// Decode the supported luma/chroma modes using actual neighboring modes.
/// # Errors
/// Rejects unsupported modes/DPCM and truncated syntax.
pub fn read(
    reader: &mut Reader<'_>,
    lossless: bool,
    above: Option<Mode>,
    left: Option<Mode>,
) -> Result<(Mode, Mode)> {
    if lossless && reader.model(DPCM, |m| &mut m.dpcm_y)? != 0 {
        return Err(DecodeError::Unsupported("AV2 intra DPCM"));
    }
    if reader.model(MODE_SET, |m| &mut m.mode_set)? != 0 {
        return Err(DecodeError::Unsupported("AV2 intra directional mode set"));
    }
    let luma = from_y_index(
        reader.model(&Y_MODE[context(above, left)], |m| {
            &mut m.y_mode[context(above, left)]
        })?,
        first_direction(above, left),
    )?;
    if lossless && reader.model(DPCM, |m| &mut m.dpcm_uv)? != 0 {
        return Err(DecodeError::Unsupported("AV2 chroma DPCM"));
    }
    let chroma = from_uv_index(
        reader.model(&UV_MODE[usize::from(luma.directional())], |m| {
            &mut m.uv_mode[usize::from(luma.directional())]
        })?,
        luma,
    )?;
    Ok((luma, chroma))
}

/// Predict one 4×4 transform from already reconstructed samples.
/// Call after reconstructing each preceding transform, including inside an 8×8 block.
/// # Panics
/// Panics if the complete 4×4 block lies outside the plane.
#[must_use]
pub fn predict4(plane: &nc_common::Plane, x: usize, y: usize, mode: Mode) -> [i32; 16] {
    predict_block::<16>(plane, x, y, mode, 4)
}

/// Predict an unsplit 8×8 transform with the shared edge predictor.
/// # Panics
/// Panics if the complete block lies outside the plane.
#[must_use]
pub fn predict8(plane: &nc_common::Plane, x: usize, y: usize, mode: Mode) -> [i32; 64] {
    predict_block::<64>(plane, x, y, mode, 8)
}
fn predict_block<const N: usize>(
    plane: &nc_common::Plane,
    x: usize,
    y: usize,
    mode: Mode,
    size: usize,
) -> [i32; N] {
    use nc_dsp::intra_prediction::{IntraEdges, IntraMode};
    let mode = match mode {
        Mode::Dc => IntraMode::Dc,
        Mode::Vertical => IntraMode::Vertical,
        Mode::Horizontal => IntraMode::Horizontal,
        Mode::Paeth => IntraMode::Paeth,
    };
    let mut samples = [0; N];
    let mut output = nc_common::PlaneViewMut::new(&mut samples, size, size, size)
        .expect("complete scratch block");
    IntraEdges::new(plane, x, y, size).predict(mode, &mut output);
    samples.map(i32::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    const REFERENCE_PIXELS: u64 = 18_203_240_803_125_398_559;
    #[test]
    fn shared_prediction_matches_original_avm_pixels() {
        let mut plane = nc_common::Plane::new(16, 72, 0).unwrap();
        let mut hash = 14_695_981_039_346_656_037u64;
        for seed in 0..32 {
            for y in 0..72 {
                for x in 0..16 {
                    plane.view_mut().row_mut(y)[x] =
                        (x * 19 + y * 37 + x * y * 3 + seed * 13) as u8;
                }
            }
            for (x, y) in [(0, 0), (4, 0), (0, 4), (4, 4), (4, 64)] {
                for mode in Mode::ALL {
                    for pixel in predict4(&plane, x, y, mode) {
                        hash = (hash ^ pixel as u64).wrapping_mul(1_099_511_628_211);
                    }
                }
            }
        }
        assert_eq!(hash, REFERENCE_PIXELS);
    }

    const REFERENCE_TRACE: (u64, usize) = (12_253_148_367_770_241_149, 3200);
    #[test]
    fn matches_original_avm_mode_trace() {
        let neighbors = [
            None,
            Some(Mode::Dc),
            Some(Mode::Vertical),
            Some(Mode::Horizontal),
            Some(Mode::Paeth),
        ];
        let mut hash = 14_695_981_039_346_656_037u64;
        let mut count = 0;
        for lossless in [false, true] {
            for above in neighbors {
                for left in neighbors {
                    for luma in Mode::ALL {
                        for chroma in Mode::ALL {
                            symbols(lossless, above, left, luma, chroma, |symbol, cdf| {
                                hash = (hash ^ symbol as u64).wrapping_mul(1_099_511_628_211);
                                for &value in cdf {
                                    hash =
                                        (hash ^ u64::from(value)).wrapping_mul(1_099_511_628_211);
                                }
                                count += 1;
                                Ok(())
                            })
                            .unwrap();
                        }
                    }
                }
            }
        }
        assert_eq!((hash, count), REFERENCE_TRACE);
    }

    #[test]
    fn all_neighbor_and_mode_combinations_roundtrip() {
        let neighbors = [
            None,
            Some(Mode::Dc),
            Some(Mode::Vertical),
            Some(Mode::Horizontal),
            Some(Mode::Paeth),
        ];
        let mut writer = Writer::default();
        for lossless in [false, true] {
            for above in neighbors {
                for left in neighbors {
                    for luma in Mode::ALL {
                        for chroma in Mode::ALL {
                            write(&mut writer, lossless, above, left, luma, chroma).unwrap();
                        }
                    }
                }
            }
        }
        let packet = writer.finish();
        let mut reader = Reader::new(&packet).unwrap();
        for lossless in [false, true] {
            for above in neighbors {
                for left in neighbors {
                    for luma in Mode::ALL {
                        for chroma in Mode::ALL {
                            assert_eq!(
                                read(&mut reader, lossless, above, left).unwrap(),
                                (luma, chroma)
                            );
                        }
                    }
                }
            }
        }
    }
}
