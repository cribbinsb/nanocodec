//! AV2 CDEF, the constrained directional enhancement filter (AVM v1.0.0
//! `av2/common/cdef.c`, `av2/common/cdef_block.c`): the frame-header
//! parameters and their syntax (`setup_cdef` in `av2/decoder/decodeframe.c`,
//! `encode_cdef` in `av2/encoder/bitstream.c`), the picture filter shared by
//! the encoder reconstruction and our decoder, and the encoder's choice of
//! strengths.
//!
//! The filter runs after deblocking, on the whole picture, before it becomes
//! the reference. For 8-bit video AVM's block filter equals AV1's (same
//! directions, taps, `constrain`, damping, rounding and `adjust_strength`;
//! AVM clamps to the taps' range only when both strengths are on, which
//! cannot change a result), so the kernels are nc-dsp's `cdef_find_dir` and
//! `cdef_filter`, reading a padded copy of the unfiltered plane. AVM also
//! reads only unfiltered samples (its line and column buffers save them
//! before each 64×64 filter block changes them) and marks samples outside
//! the picture `CDEF_VERY_LARGE`, which the padding reproduces.
//!
//! Our subset codes one strength set per frame (`nb_cdef_strengths = 1`),
//! so no block carries a CDEF index (`read_cdef` in
//! `av2/decoder/decodemv.c` reads a symbol only for two or more sets), and
//! the sequence disables CDEF on skipped transforms: an 8×8 block whose four
//! 4×4 units all skipped their luma transforms is left unfiltered
//! (`av2_cdef_compute_sb_list`, `is_8x8_block_skip`). Lossless frames have
//! no CDEF syntax.
//!
//! Strength choice: SVT-AV1's quantiser model ([`nc_encoder::cdef_strengths_from_q`])
//! proposes a luma and a chroma strength; each is kept only if it lowers the
//! squared error against the source on a quarter of the filter units.

use nc_common::decode::{BitReader, DecodeError, Result};
use nc_common::{BitWriter, Picture, PlaneIndex, PlaneView, PlaneViewMut};
use nc_dsp::{CdefSource, Dsp};

use crate::block_state::BlockState;

/// Luma side of the unit CDEF filters (`CDEF_BLOCKSIZE` / `CDEF_NBLOCKS`).
const UNIT: usize = 8;
/// Smallest damping (`cdef_damping_minus_3` codes the excess).
const MIN_DAMPING: u8 = 3;
/// Largest damping.
const MAX_DAMPING: u8 = MIN_DAMPING + (1 << DAMPING_BITS) - 1;
/// Width of `cdef_damping_minus_3`.
const DAMPING_BITS: u32 = 2;
/// Width of `nb_cdef_strengths - 1`.
const STRENGTH_COUNT_BITS: u32 = 3;
/// Secondary strengths per primary strength (`CDEF_SEC_STRENGTHS`): a coded
/// strength is `primary * 4 + secondary`.
const SECONDARY_STRENGTHS: u8 = 4;
/// Largest primary strength (`CDEF_PRI_STRENGTHS - 1`).
const MAX_PRIMARY: u8 = 15;
/// Largest coded secondary strength (3 means 4).
const MAX_CODED_SECONDARY: u8 = SECONDARY_STRENGTHS - 1;
/// Width of a full coded strength (`CDEF_STRENGTH_BITS`).
const STRENGTH_BITS: u32 = 6;
/// Coded strengths below this value use the short form (`less_4`).
const SHORT_STRENGTH_LIMIT: u32 = 4;
/// Width of a short-form coded strength.
const SHORT_STRENGTH_BITS: u32 = 2;

/// One plane type's strength: primary 0..=15, secondary as coded 0..=3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Strength {
    /// Primary (directional) strength.
    pub primary: u8,
    /// Secondary strength as coded; 3 means 4.
    pub secondary: u8,
}

impl Strength {
    /// No filtering.
    pub const OFF: Self = Self {
        primary: 0,
        secondary: 0,
    };

    fn is_off(self) -> bool {
        self == Self::OFF
    }

    fn is_valid(self) -> bool {
        self.primary <= MAX_PRIMARY && self.secondary <= MAX_CODED_SECONDARY
    }

    /// The secondary strength the filter applies (`sec_strength += sec == 3`).
    fn secondary_value(self) -> u8 {
        self.secondary + u8::from(self.secondary == MAX_CODED_SECONDARY)
    }

    fn coded(self) -> u32 {
        u32::from(self.primary * SECONDARY_STRENGTHS + self.secondary)
    }

    fn from_coded(value: u32) -> Self {
        let value = value as u8;
        Self {
            primary: value / SECONDARY_STRENGTHS,
            secondary: value % SECONDARY_STRENGTHS,
        }
    }

    /// `encode_cdef`: a `less_4` flag, then two or six bits.
    fn write(self, bits: &mut BitWriter) {
        let coded = self.coded();
        let short = coded < SHORT_STRENGTH_LIMIT;
        bits.put_bit(short);
        bits.put_bits(
            coded,
            if short {
                SHORT_STRENGTH_BITS
            } else {
                STRENGTH_BITS
            },
        );
    }

    fn read(bits: &mut BitReader<'_>) -> Result<Self> {
        let width = if bits.read_bit()? {
            SHORT_STRENGTH_BITS
        } else {
            STRENGTH_BITS
        };
        Ok(Self::from_coded(bits.read_bits(width)?))
    }
}

/// The frame's CDEF parameters: off (`cdef_frame_enable = 0`) or one
/// strength set with its damping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CdefParams {
    enabled: bool,
    damping: u8,
    luma: Strength,
    chroma: Strength,
}

impl CdefParams {
    /// No CDEF in this frame.
    pub const OFF: Self = Self {
        enabled: false,
        damping: MIN_DAMPING,
        luma: Strength::OFF,
        chroma: Strength::OFF,
    };

    /// One strength set with luma damping `damping` (3..=6; chroma uses one
    /// less).
    ///
    /// # Errors
    ///
    /// Rejects a damping or strength outside its syntax range.
    pub fn new(damping: u8, luma: Strength, chroma: Strength) -> Result<Self> {
        if !(MIN_DAMPING..=MAX_DAMPING).contains(&damping) || !luma.is_valid() || !chroma.is_valid()
        {
            return Err(DecodeError::Malformed("AV2 CDEF parameter out of range"));
        }
        Ok(Self {
            enabled: true,
            damping,
            luma,
            chroma,
        })
    }

    /// Whether the frame codes CDEF parameters (`cdef_frame_enable`).
    #[must_use]
    pub fn is_on(self) -> bool {
        self.enabled
    }

    /// Whether filtering can change any sample.
    fn filters(self) -> bool {
        self.enabled && !(self.luma.is_off() && self.chroma.is_off())
    }

    fn strength(self, plane: PlaneIndex) -> Strength {
        if plane == PlaneIndex::Y {
            self.luma
        } else {
            self.chroma
        }
    }

    /// Write `setup_cdef`'s syntax. A single-picture sequence infers
    /// `cdef_frame_enable = 1`, so an off frame codes zero strengths there;
    /// it also infers adaptive CDEF on skipped transforms, coded off.
    pub fn write(self, bits: &mut BitWriter, single_picture: bool) {
        let coded = if single_picture {
            Self {
                enabled: true,
                ..self
            }
        } else {
            bits.put_bit(self.enabled);
            self
        };
        if !coded.enabled {
            return;
        }
        bits.put_bits(u32::from(coded.damping - MIN_DAMPING), DAMPING_BITS);
        bits.put_bits(0, STRENGTH_COUNT_BITS); // one strength set
        if single_picture {
            bits.put_bit(false); // cdef_on_skip_txfm_frame_enable
        }
        coded.luma.write(bits);
        coded.chroma.write(bits);
    }

    /// Read `setup_cdef`'s syntax (see [`Self::write`]).
    ///
    /// # Errors
    ///
    /// Rejects truncation and syntax outside the subset: several strength
    /// sets, or CDEF on skipped transforms.
    pub fn read(bits: &mut BitReader<'_>, single_picture: bool) -> Result<Self> {
        if !single_picture && !bits.read_bit()? {
            return Ok(Self::OFF);
        }
        let damping = bits.read_bits(DAMPING_BITS)? as u8 + MIN_DAMPING;
        if bits.read_bits(STRENGTH_COUNT_BITS)? != 0 {
            return Err(DecodeError::Unsupported("AV2 several CDEF strength sets"));
        }
        if single_picture && bits.read_bit()? {
            return Err(DecodeError::Unsupported("AV2 CDEF on skipped transforms"));
        }
        let luma = Strength::read(bits)?;
        let chroma = Strength::read(bits)?;
        let params = Self::new(damping, luma, chroma)?;
        // A single picture's zero strengths are how it codes "off".
        Ok(
            if single_picture && !params.filters() && damping == MIN_DAMPING {
                Self::OFF
            } else {
                params
            },
        )
    }
}

/// An 8×8 luma unit CDEF filters, at luma sample (`x`, `y`), with its
/// direction and directional contrast (`var`).
#[derive(Debug, Clone, Copy)]
struct Unit {
    x: usize,
    y: usize,
    dir: u8,
    var: i32,
}

/// The units of a picture CDEF filters, in raster order: every 8×8 block
/// that is not all skipped (`av2_cdef_compute_sb_list`). Directions come
/// from the unfiltered luma when `with_directions`, otherwise they are 0,
/// which is what a zero primary strength uses.
fn filtered_units(
    dsp: &Dsp,
    luma: &PlaneView<'_>,
    state: &BlockState,
    with_directions: bool,
) -> Vec<Unit> {
    let mut units = Vec::new();
    for y in (0..luma.height()).step_by(UNIT) {
        for x in (0..luma.width()).step_by(UNIT) {
            if state.skips_transform(x, y) {
                continue;
            }
            let (dir, var) = if with_directions {
                dsp.cdef_find_dir(luma, (x, y))
            } else {
                (0, 0)
            };
            units.push(Unit { x, y, dir, var });
        }
    }
    units
}

/// Whether any plane filters with a primary strength (which needs the
/// units' directions).
fn needs_directions(luma: Strength, chroma: Strength) -> bool {
    luma.primary != 0 || chroma.primary != 0
}

/// Filter the finished (deblocked) picture in place with `params`, using
/// the block skip flags recorded in `state`.
pub(crate) fn filter_picture(
    picture: &mut Picture,
    state: &BlockState,
    params: CdefParams,
    dsp: &Dsp,
    storage: &mut CdefSource,
) {
    if !params.filters() {
        return;
    }
    let units = filtered_units(
        dsp,
        &picture.plane(PlaneIndex::Y).view(),
        state,
        needs_directions(params.luma, params.chroma),
    );
    apply(picture, &units, params, dsp, storage);
}

fn apply(
    picture: &mut Picture,
    units: &[Unit],
    params: CdefParams,
    dsp: &Dsp,
    storage: &mut CdefSource,
) {
    for plane in PlaneIndex::ALL {
        let strength = params.strength(plane);
        if strength.is_off() {
            continue;
        }
        let mut view = picture.plane_mut(plane).view_mut();
        storage.fill_from(&view.as_view());
        filter_units(
            dsp,
            storage,
            &mut view,
            units,
            params.damping,
            strength,
            plane,
        );
    }
}

/// `av2_cdef_filter_fb` for one plane: filter every listed unit from the
/// padded unfiltered `input` into `output`.
fn filter_units(
    dsp: &Dsp,
    input: &CdefSource,
    output: &mut PlaneViewMut<'_>,
    units: &[Unit],
    damping: u8,
    strength: Strength,
    plane: PlaneIndex,
) {
    let chroma = plane != PlaneIndex::Y;
    let shift = usize::from(chroma);
    let size = UNIT >> shift;
    let damping = damping - u8::from(chroma);
    let secondary = strength.secondary_value();
    for unit in units {
        let primary = if chroma {
            strength.primary
        } else {
            adjust_strength(strength.primary, unit.var)
        };
        if primary == 0 && secondary == 0 {
            continue; // the output already holds the unfiltered samples
        }
        let dir = if strength.primary == 0 { 0 } else { unit.dir };
        dsp.cdef_filter(
            size,
            input,
            (unit.x >> shift, unit.y >> shift),
            (primary, secondary),
            dir,
            damping,
            output,
        );
    }
}

/// AVM `adjust_strength`: scale the luma primary strength by the block's
/// directional contrast.
fn adjust_strength(strength: u8, var: i32) -> u8 {
    /// Contrast below `1 << VAR_SHIFT` counts as the lowest class.
    const VAR_SHIFT: u32 = 6;
    /// Highest contrast class (`AVMMIN(get_msb(var >> 6), 12)`).
    const MAX_CLASS: i32 = 12;
    /// Strength scale of the lowest class, in sixteenths.
    const BASE_SCALE: i32 = 4;
    if var == 0 {
        return 0;
    }
    let scaled = var >> VAR_SHIFT;
    let class = if scaled == 0 {
        0
    } else {
        (scaled.ilog2() as i32).min(MAX_CLASS)
    };
    ((i32::from(strength) * (BASE_SCALE + class) + 8) >> 4) as u8
}

/// Every `SEARCH_ROW_PERIOD`-th row of units measures a candidate strength.
const SEARCH_ROW_PERIOD: usize = 4;
/// AC steps (AV1 `ac_qlookup` scale) from which the damping grows by one:
/// AV1's `3 + (base_q_idx >> 6)` (SVT-AV1 real time) at qindex 64, 128, 192.
const DAMPING_STEPS: [f32; 3] = [72.0, 177.0, 552.0];

/// The encoder's frame parameters: the quantiser model's luma and chroma
/// strengths, each kept only where it lowers the squared error against
/// `source` on every [`SEARCH_ROW_PERIOD`]-th row of units; then filter
/// `picture` (deblocked, it becomes the reference) with them.
///
/// `step` is the frame's AC quantiser step on AV1's `ac_qlookup` scale.
/// Skipping the search on the other rows saves three quarters of the trial
/// filtering; whole rows of units keep the sample representative of the
/// picture's content.
pub(crate) fn choose_and_filter(
    source: &Picture,
    picture: &mut Picture,
    state: &BlockState,
    step: f32,
    intra: bool,
    dsp: &Dsp,
    storage: &mut CdefSource,
) -> CdefParams {
    let q = step.min(nc_encoder::CDEF_MODEL_MAX_Q);
    let (luma, chroma) = nc_encoder::cdef_strengths_from_q(q, intra);
    let model = (
        Strength {
            primary: luma.0,
            secondary: luma.1,
        },
        Strength {
            primary: chroma.0,
            secondary: chroma.1,
        },
    );
    if model.0.is_off() && model.1.is_off() {
        return CdefParams::OFF;
    }
    let damping = MIN_DAMPING + DAMPING_STEPS.iter().filter(|&&s| q >= s).count() as u8;
    let units = filtered_units(
        dsp,
        &picture.plane(PlaneIndex::Y).view(),
        state,
        needs_directions(model.0, model.1),
    );
    let sampled: Vec<Unit> = units
        .iter()
        .filter(|unit| (unit.y / UNIT).is_multiple_of(SEARCH_ROW_PERIOD))
        .copied()
        .collect();
    let keep = |planes: &[PlaneIndex], strength: Strength, storage: &mut CdefSource| {
        !strength.is_off()
            && planes
                .iter()
                .map(|&plane| {
                    trial_gain(
                        source, picture, &sampled, damping, strength, plane, dsp, storage,
                    )
                })
                .sum::<i64>()
                > 0
    };
    let luma = if keep(&[PlaneIndex::Y], model.0, storage) {
        model.0
    } else {
        Strength::OFF
    };
    let chroma = if keep(&[PlaneIndex::U, PlaneIndex::V], model.1, storage) {
        model.1
    } else {
        Strength::OFF
    };
    if luma.is_off() && chroma.is_off() {
        return CdefParams::OFF;
    }
    let params = CdefParams::new(damping, luma, chroma).expect("strengths within syntax range");
    apply(picture, &units, params, dsp, storage);
    params
}

/// Uniformly random parameters (or off), so `debug.random_decisions`
/// streams exercise every strength and damping.
pub(crate) fn random_params(random: &mut nc_encoder::DebugRng) -> CdefParams {
    /// Chance (of 256) that a random frame leaves CDEF off.
    const OFF_CHANCE: u64 = 32;
    if random.chance(OFF_CHANCE) {
        return CdefParams::OFF;
    }
    let mut strength = || Strength {
        primary: random.below(u64::from(MAX_PRIMARY) + 1) as u8,
        secondary: random.below(u64::from(SECONDARY_STRENGTHS)) as u8,
    };
    let (luma, chroma) = (strength(), strength());
    let damping = MIN_DAMPING + random.below(u64::from(MAX_DAMPING - MIN_DAMPING) + 1) as u8;
    CdefParams::new(damping, luma, chroma).expect("strengths within syntax range")
}

/// Squared error removed by filtering `units` of `plane` with `strength`
/// (unfiltered error minus filtered error, against `source`).
#[allow(clippy::too_many_arguments)]
fn trial_gain(
    source: &Picture,
    picture: &Picture,
    units: &[Unit],
    damping: u8,
    strength: Strength,
    plane: PlaneIndex,
    dsp: &Dsp,
    storage: &mut CdefSource,
) -> i64 {
    let unfiltered = picture.plane(plane).view();
    let (width, height) = (unfiltered.width(), unfiltered.height());
    let mut filtered = Vec::with_capacity(width * height);
    for row in unfiltered.rows() {
        filtered.extend_from_slice(row);
    }
    storage.fill_from(&unfiltered);
    let mut out =
        PlaneViewMut::new(&mut filtered, width, width, height).expect("a plane-sized buffer");
    filter_units(dsp, storage, &mut out, units, damping, strength, plane);
    let filtered = out.as_view();
    let original = source.plane(plane).view();
    let shift = usize::from(plane != PlaneIndex::Y);
    let side = UNIT >> shift;
    let mut gain = 0i64;
    for unit in units {
        let (x, y) = (unit.x >> shift, unit.y >> shift);
        for row in y..y + side {
            let reference = &original.row(row)[x..x + side];
            let before = &unfiltered.row(row)[x..x + side];
            let after = &filtered.row(row)[x..x + side];
            for ((&s, &b), &a) in reference.iter().zip(before).zip(after) {
                let (db, da) = (i64::from(b) - i64::from(s), i64::from(a) - i64::from(s));
                gain += db * db - da * da;
            }
        }
    }
    gain
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_syntax_roundtrips() {
        let sets = [
            CdefParams::OFF,
            CdefParams::new(3, Strength::OFF, Strength::OFF).unwrap(),
            CdefParams::new(
                5,
                Strength {
                    primary: 0,
                    secondary: 3,
                },
                Strength {
                    primary: 15,
                    secondary: 3,
                },
            )
            .unwrap(),
            CdefParams::new(
                6,
                Strength {
                    primary: 4,
                    secondary: 1,
                },
                Strength::OFF,
            )
            .unwrap(),
        ];
        for single_picture in [false, true] {
            for params in sets {
                let mut bits = BitWriter::new();
                params.write(&mut bits, single_picture);
                bits.put_bits(0x5, 3);
                bits.byte_align_zero();
                let bytes = bits.into_bytes();
                let mut reader = BitReader::new(&bytes);
                let read = CdefParams::read(&mut reader, single_picture).unwrap();
                let expected = if single_picture && !params.filters() {
                    CdefParams::OFF
                } else {
                    params
                };
                assert_eq!(read, expected);
                assert_eq!(reader.read_bits(3).unwrap(), 0x5);
            }
        }
    }

    #[test]
    fn rejects_out_of_range_parameters() {
        let strong = Strength {
            primary: 16,
            secondary: 0,
        };
        assert!(CdefParams::new(3, strong, Strength::OFF).is_err());
        assert!(CdefParams::new(7, Strength::OFF, Strength::OFF).is_err());
        assert!(CdefParams::new(2, Strength::OFF, Strength::OFF).is_err());
    }

    #[test]
    fn adjust_strength_matches_avm_classes() {
        assert_eq!(adjust_strength(15, 0), 0);
        assert_eq!(adjust_strength(15, 63), (15 * 4 + 8) >> 4);
        assert_eq!(adjust_strength(15, 64), (15 * 4 + 8) >> 4);
        assert_eq!(adjust_strength(15, 128), (15 * 5 + 8) >> 4);
        assert_eq!(adjust_strength(15, i32::MAX), 15);
    }
}
