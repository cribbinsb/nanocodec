//! Basic AV2 intra modes (DC, V, H, Paeth) for square blocks of 8×8 and up.
//!
//! Mode ordering follows pinned AVM v1.0.0 `get_y_intra_mode_set`,
//! `get_uv_intra_mode_set` and the original bitstream writers (BSD-3-Clause-Clear).
//! Directional neighbors refer to the block above the rightmost sample and
//! left of the bottommost sample. The luma list starts with the
//! non-directional modes (DC and Paeth keep their indices whatever the
//! block), then the distinct directional neighbour modes, then a default
//! order beginning V, H. Blocks above 64 samples insert angle-delta variants
//! of the neighbour modes after them, so there V or H is only codable when it
//! is a neighbour's mode or no neighbour is directional. Sequence optional
//! intra tools must be disabled.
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

/// Luma mode-list index of DC (non-directional, list independent).
const DC_INDEX: usize = 0;
/// Luma mode-list index of Paeth (non-directional, list independent).
const PAETH_INDEX: usize = 4;
/// First list index after the five non-directional modes.
const FIRST_DIRECTIONAL_INDEX: usize = 5;
/// Second directional list index.
const SECOND_DIRECTIONAL_INDEX: usize = 6;
/// Blocks larger than this many samples insert derived angular modes into
/// the luma list (AVM `is_large_block`).
const DERIVED_MODES_MIN_AREA: usize = 64;

fn other_direction(mode: Mode) -> Mode {
    if mode == Mode::Vertical {
        Mode::Horizontal
    } else {
        Mode::Vertical
    }
}

/// The directional modes at luma list indices five and six (AVM
/// `get_y_intra_mode_set`), `None` where the list holds a mode outside the
/// subset.
#[derive(Debug, Clone, Copy)]
struct DirectionalList {
    first: Mode,
    second: Option<Mode>,
}

impl DirectionalList {
    fn new(above: Option<Mode>, left: Option<Mode>, block_log2: u32) -> Self {
        let directional = |mode: Option<Mode>| mode.filter(|m| m.directional());
        let (left, above) = (directional(left), directional(above));
        let first = left.or(above).unwrap_or(Mode::Vertical);
        let distinct = match (left, above) {
            (Some(a), Some(b)) if a != b => 2,
            (None, None) => 0,
            _ => 1,
        };
        let large = (1_usize << (2 * block_log2)) > DERIVED_MODES_MIN_AREA;
        // With one directional neighbour, a large block's next entry is a
        // derived angle of it rather than the default list's other direction.
        let second = (distinct != 1 || !large).then(|| other_direction(first));
        Self { first, second }
    }

    fn index(self, mode: Mode) -> Option<usize> {
        match mode {
            Mode::Dc => Some(DC_INDEX),
            Mode::Paeth => Some(PAETH_INDEX),
            _ if mode == self.first => Some(FIRST_DIRECTIONAL_INDEX),
            _ if Some(mode) == self.second => Some(SECOND_DIRECTIONAL_INDEX),
            _ => None,
        }
    }

    fn mode(self, index: usize) -> Result<Mode> {
        match index {
            DC_INDEX => Ok(Mode::Dc),
            PAETH_INDEX => Ok(Mode::Paeth),
            FIRST_DIRECTIONAL_INDEX => Ok(self.first),
            SECOND_DIRECTIONAL_INDEX => self.second.ok_or(DecodeError::Unsupported(
                "AV2 derived intra mode outside DC/H/V/Paeth subset",
            )),
            _ => Err(DecodeError::Unsupported(
                "AV2 intra mode outside DC/H/V/Paeth subset",
            )),
        }
    }
}

/// Whether luma `mode` is codable for a block of side `1 << block_log2` with
/// these neighbour modes.
#[must_use]
pub fn luma_allowed(mode: Mode, above: Option<Mode>, left: Option<Mode>, block_log2: u32) -> bool {
    DirectionalList::new(above, left, block_log2)
        .index(mode)
        .is_some()
}

/// Chroma list for a non-directional luma mode: the luma list of a block
/// with no directional neighbours.
const NON_DIRECTIONAL_LUMA_LIST: DirectionalList = DirectionalList {
    first: Mode::Vertical,
    second: Some(Mode::Horizontal),
};

fn uv_index(mode: Mode, luma: Mode) -> usize {
    if !luma.directional() {
        return NON_DIRECTIONAL_LUMA_LIST
            .index(mode)
            .expect("every subset mode has a chroma index");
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
        return NON_DIRECTIONAL_LUMA_LIST.mode(index);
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
        + fixed_symbol_bits(&Y_MODE[context(above, left)], DC_INDEX)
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
    let index = DirectionalList::new(above, left, SMALL_BLOCK_LOG2)
        .index(luma)
        .expect("8x8 blocks code every subset mode");
    symbol(index, &Y_MODE[context(above, left)])?;
    if lossless {
        symbol(0, DPCM)?;
    }
    symbol(
        uv_index(chroma, luma),
        &UV_MODE[usize::from(luma.directional())],
    )
}

/// Neighbour modes and size of the block whose modes are coded.
#[derive(Debug, Clone, Copy)]
pub struct ModeContext {
    /// Luma mode of the block above the rightmost sample.
    pub above: Option<Mode>,
    /// Luma mode of the block left of the bottommost sample.
    pub left: Option<Mode>,
    /// Luma block side, log2.
    pub block_log2: u32,
}

/// Side (log2) of the uniform blocks of the standalone picture coders.
const SMALL_BLOCK_LOG2: u32 = 3;

/// Write luma and chroma modes with DPCM disabled, chroma-from-luma disabled, and no MRL.
/// # Errors
/// Rejects a luma mode the block's list cannot express ([`luma_allowed`])
/// and propagates entropy coding errors.
pub fn write(
    writer: &mut Writer,
    lossless: bool,
    above: Option<Mode>,
    left: Option<Mode>,
    luma: Mode,
    chroma: Mode,
) -> Result<()> {
    write_block(
        writer,
        lossless,
        ModeContext {
            above,
            left,
            block_log2: SMALL_BLOCK_LOG2,
        },
        luma,
        chroma,
    )
}

/// [`write`] for a block of any supported size.
/// # Errors
/// As [`write`].
pub fn write_block(
    writer: &mut Writer,
    lossless: bool,
    context: ModeContext,
    luma: Mode,
    chroma: Mode,
) -> Result<()> {
    let ModeContext {
        above,
        left,
        block_log2,
    } = context;
    let index = DirectionalList::new(above, left, block_log2)
        .index(luma)
        .ok_or(DecodeError::Unsupported(
            "AV2 luma mode outside the block's list",
        ))?;
    if lossless {
        writer.model(0, DPCM, |m| &mut m.dpcm_y)?;
    }
    writer.model(0, MODE_SET, |m| &mut m.mode_set)?;
    let y_context = self::context(above, left);
    writer.model(index, &Y_MODE[y_context], |m| &mut m.y_mode[y_context])?;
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
    read_block(
        reader,
        lossless,
        ModeContext {
            above,
            left,
            block_log2: SMALL_BLOCK_LOG2,
        },
    )
}

/// [`read`] for a block of any supported size.
/// # Errors
/// As [`read`].
pub fn read_block(
    reader: &mut Reader<'_>,
    lossless: bool,
    context: ModeContext,
) -> Result<(Mode, Mode)> {
    let ModeContext {
        above,
        left,
        block_log2,
    } = context;
    if lossless && reader.model(DPCM, |m| &mut m.dpcm_y)? != 0 {
        return Err(DecodeError::Unsupported("AV2 intra DPCM"));
    }
    if reader.model(MODE_SET, |m| &mut m.mode_set)? != 0 {
        return Err(DecodeError::Unsupported("AV2 intra directional mode set"));
    }
    let y_context = self::context(above, left);
    let luma = DirectionalList::new(above, left, block_log2)
        .mode(reader.model(&Y_MODE[y_context], |m| &mut m.y_mode[y_context])?)?;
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
/// Predict one `side`×`side` transform (`output.len() == side * side`) from
/// already reconstructed samples of `plane`.
/// # Panics
/// Panics if the block lies outside the plane or `side` is not 4..64.
pub fn predict(plane: &nc_common::Plane, (x, y): (usize, usize), mode: Mode, output: &mut [u8]) {
    let side = output.len().isqrt();
    let mut view =
        nc_common::PlaneViewMut::new(output, side, side, side).expect("square output block");
    nc_dsp::intra_prediction::IntraEdges::new(plane, x, y, side).predict(mode.into(), &mut view);
}

impl From<Mode> for nc_dsp::intra_prediction::IntraMode {
    fn from(mode: Mode) -> Self {
        match mode {
            Mode::Dc => Self::Dc,
            Mode::Vertical => Self::Vertical,
            Mode::Horizontal => Self::Horizontal,
            Mode::Paeth => Self::Paeth,
        }
    }
}

fn predict_block<const N: usize>(
    plane: &nc_common::Plane,
    x: usize,
    y: usize,
    mode: Mode,
    size: usize,
) -> [i32; N] {
    debug_assert_eq!(size * size, N);
    let mut samples = [0; N];
    predict(plane, (x, y), mode, &mut samples);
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
