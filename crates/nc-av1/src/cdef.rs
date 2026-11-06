//! CDEF, the constrained directional enhancement filter (AV1 §7.15), and the
//! encoder's choice of its strengths.
//!
//! The filter must match decoders bit-exactly. The strength adjustment here
//! is ported from libaom (`av1/common/cdef_block.c`: `adjust_strength`;
//! `av1/common/cdef.c`; BSD-2-Clause, Alliance for Open Media); the
//! direction search and the block filter are `nc_dsp::Dsp::cdef_find_dir`
//! and `nc_dsp::Dsp::cdef_filter` (SIMD, same libaom semantics), the filter
//! reading a padded 16-bit copy of the unfiltered plane. Directions come
//! from the unfiltered luma and are found once per call, for every plane,
//! and only when a primary strength is in use (they are unused otherwise).
//!
//! Frames carry one strength set (`cdef_bits = 0`, so no per-block syntax).
//! 8x8 blocks whose four 4x4 units are all `skip` are left unfiltered, as
//! decoders do; the non-skipped ones are listed once per call, so a 64x64
//! filter block with none (libaom `cdef_count == 0`) costs nothing.
//!
//! Strength choice follows SVT-AV1's real-time level 9
//! (`docs/reference/svt-av1-m12-rtc.md` §4): chroma strength from the
//! quantiser model `svt_pick_cdef_from_qp`; luma strength searched over
//! {off, the quantiser model's choice} on "base" frames only, measuring
//! distortion on every 4th row, and reused on the other frames; damping
//! `3 + (base_q_idx >> 6)`.

use nc_common::{Picture, PlaneIndex, PlaneView, PlaneViewMut};
use nc_dsp::{CdefSource, Dsp};

use crate::modeinfo::ModeInfoGrid;

/// Every 4th row is measured when choosing the luma strength (SVT
/// `subsampling_factor 4`).
const SEARCH_ROW_STEP: usize = 4;
/// Frames whose luma strength is searched: every 4th frame (SVT's
/// pseudo-layer "base" frames in flat IPP); the others reuse it.
pub const SEARCH_PERIOD: u64 = 4;

/// One frame's CDEF parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CdefParams {
    /// `CdefDamping - 3` (0..3).
    pub damping_minus_3: u8,
    /// Luma primary strength (0..15).
    pub y_pri: u8,
    /// Luma secondary strength as coded (0..3; 3 means 4).
    pub y_sec: u8,
    /// Chroma primary strength (0..15).
    pub uv_pri: u8,
    /// Chroma secondary strength as coded (0..3; 3 means 4).
    pub uv_sec: u8,
}

/// Secondary strength from its coded value (AV1: 3 means 4).
fn secondary(coded: u8) -> i32 {
    i32::from(coded) + i32::from(coded == 3)
}

impl CdefParams {
    /// Write `cdef_params()` (AV1 §5.9.19) with `cdef_bits = 0`.
    pub fn write(self, w: &mut nc_common::BitWriter) {
        w.put_bits(u32::from(self.damping_minus_3), 2); // cdef_damping_minus_3
        w.put_bits(0, 2); // cdef_bits: one strength set for the frame
        w.put_bits(u32::from(self.y_pri), 4); // cdef_y_pri_strength[0]
        w.put_bits(u32::from(self.y_sec), 2); // cdef_y_sec_strength[0]
        w.put_bits(u32::from(self.uv_pri), 4); // cdef_uv_pri_strength[0]
        w.put_bits(u32::from(self.uv_sec), 2); // cdef_uv_sec_strength[0]
    }

    fn luma_off(self) -> bool {
        self.y_pri == 0 && self.y_sec == 0
    }

    fn chroma_off(self) -> bool {
        self.uv_pri == 0 && self.uv_sec == 0
    }
}

/// The quantiser model of SVT-AV1 (`svt_pick_cdef_from_qp`, camera content):
/// (primary, coded secondary) for luma and chroma from the AC step `q`.
#[must_use]
pub fn strengths_from_q(q: f32, intra: bool) -> ((u8, u8), (u8, u8)) {
    let poly = |a: f32, b: f32, c: f32| (q * q * a + q * b + c).round();
    let (y1, y2, uv1, uv2) = if intra {
        (
            poly(0.000_003_373_197_4, 0.008_070_594, 0.018_763_4),
            poly(0.000_002_916_734_3, 0.002_779_862_4, 0.007_940_5),
            poly(-0.000_013_079_1, 0.012_892_405, -0.007_483_88),
            poly(0.000_003_265_178_3, 0.000_355_201_83, 0.002_280_92),
        )
    } else {
        (
            poly(-0.000_002_359_394_6, 0.006_861_518_6, 0.027_098_86),
            poly(-0.000_000_576_297_34, 0.001_399_334_5, 0.038_310_67),
            poly(-0.000_000_709_506_9, 0.003_462_884_6, 0.008_870_99),
            poly(0.000_000_238_740_85, 0.000_282_235_85, 0.055_763_07),
        )
    };
    let pri = |v: f32| v.clamp(0.0, 15.0) as u8;
    let sec = |v: f32| v.clamp(0.0, 3.0) as u8;
    ((pri(y1), sec(y2)), (pri(uv1), sec(uv2)))
}

/// What [`choose_luma`] found on a frame, for [`apply`] on the same frame to
/// reuse instead of repeating it.
#[derive(Debug, Clone)]
pub struct LumaSearch {
    /// The chosen luma strength: (primary, coded secondary).
    pub strength: (u8, u8),
    /// The units the search listed, if it listed them.
    units: Option<Units>,
    /// The luma filtered with `strength`, when that is not off.
    filtered: Option<Vec<u8>>,
}

/// Choose the luma strength of a base frame: off or `candidate`, whichever
/// leaves less squared error against `source` (every 4th row measured).
/// `recon` is the unfiltered frame; it is not modified.
#[must_use]
pub fn choose_luma(
    source: &Picture,
    recon: &Picture,
    skips: &ModeInfoGrid,
    params: CdefParams,
    candidate: (u8, u8),
) -> LumaSearch {
    if candidate == (0, 0) {
        return LumaSearch {
            strength: candidate,
            units: None,
            filtered: None,
        };
    }
    let dsp = Dsp::new();
    let src = source.plane(PlaneIndex::Y).view();
    let unfiltered = recon.plane(PlaneIndex::Y).view();
    let (width, height) = (unfiltered.width(), unfiltered.height());
    let units = Units::of(&dsp, &unfiltered, skips, candidate.0 != 0);
    let mut input = CdefSource::new();
    input.fill_from(&unfiltered);
    let mut filtered = Vec::with_capacity(width * height);
    for row in unfiltered.rows() {
        filtered.extend_from_slice(row);
    }
    let trial = CdefParams {
        y_pri: candidate.0,
        y_sec: candidate.1,
        ..params
    };
    let mut out = PlaneViewMut::new(&mut filtered, width, width, height)
        .expect("a buffer of the plane's size");
    filter_plane(&dsp, &input, &mut out, &units.list, trial, PlaneIndex::Y);
    let sse = |plane: &PlaneView<'_>| -> u64 {
        (0..height)
            .step_by(SEARCH_ROW_STEP)
            .map(|r| {
                plane
                    .row(r)
                    .iter()
                    .zip(src.row(r))
                    .map(|(&a, &b)| {
                        let d = i64::from(a) - i64::from(b);
                        (d * d) as u64
                    })
                    .sum::<u64>()
            })
            .sum()
    };
    let filtered_view = PlaneView::new(&filtered, width, width, height).expect("same buffer");
    let better = sse(&filtered_view) < sse(&unfiltered);
    LumaSearch {
        strength: if better { candidate } else { (0, 0) },
        units: Some(units),
        filtered: better.then_some(filtered),
    }
}

/// Apply CDEF to `recon` in place (AV1 §7.15). `search` is this frame's
/// [`choose_luma`] result, if it ran: its units and filtered luma are
/// reused where they match `params`.
pub fn apply(
    recon: &mut Picture,
    skips: &ModeInfoGrid,
    params: CdefParams,
    search: Option<&LumaSearch>,
) {
    if params.luma_off() && params.chroma_off() {
        return;
    }
    let dsp = Dsp::new();
    // Directions come from the unfiltered luma, even when only chroma is
    // filtered, so they are found before any plane changes.
    let primary =
        (!params.luma_off() && params.y_pri != 0) || (!params.chroma_off() && params.uv_pri != 0);
    let found = search
        .and_then(|s| s.units.as_ref())
        .filter(|units| units.with_directions || !primary);
    let computed;
    let units = if let Some(units) = found {
        units
    } else {
        computed = Units::of(&dsp, &recon.plane(PlaneIndex::Y).view(), skips, primary);
        &computed
    };
    // The search filtered the luma with exactly these parameters when it
    // chose its candidate.
    let filtered_luma = search
        .filter(|s| s.strength == (params.y_pri, params.y_sec))
        .and_then(|s| s.filtered.as_deref());
    let mut input = CdefSource::new();
    for plane in PlaneIndex::ALL {
        let off = if plane == PlaneIndex::Y {
            params.luma_off()
        } else {
            params.chroma_off()
        };
        if off {
            continue;
        }
        let mut out = recon.plane_mut(plane).view_mut();
        if let (PlaneIndex::Y, Some(luma)) = (plane, filtered_luma) {
            let (width, height) = (out.width(), out.height());
            out.copy_from(
                &PlaneView::new(luma, width, width, height).expect("a luma-sized buffer"),
            );
            continue;
        }
        input.fill_from(&out.as_view());
        filter_plane(&dsp, &input, &mut out, &units.list, params, plane);
    }
}

/// The units of a frame that CDEF filters, in raster order, and whether
/// their directions were found.
#[derive(Debug, Clone)]
struct Units {
    list: Vec<Unit>,
    with_directions: bool,
}

impl Units {
    /// List the units; directions are found in the unfiltered `luma` when
    /// `with_directions`, otherwise left 0, which is what a zero primary
    /// strength uses.
    fn of(dsp: &Dsp, luma: &PlaneView<'_>, skips: &ModeInfoGrid, with_directions: bool) -> Self {
        Self {
            list: filtered_units(dsp, luma, skips, with_directions),
            with_directions,
        }
    }
}

/// An 8x8 luma unit CDEF filters (not all `skip`), at luma sample
/// (`x`, `y`), with its direction and directional contrast.
#[derive(Debug, Clone, Copy)]
struct Unit {
    x: usize,
    y: usize,
    dir: u8,
    var: i32,
}

/// The units of a frame that CDEF filters, in raster order (see
/// [`Units::of`]).
fn filtered_units(
    dsp: &Dsp,
    luma: &PlaneView<'_>,
    skips: &ModeInfoGrid,
    with_directions: bool,
) -> Vec<Unit> {
    let mut units = Vec::new();
    for mi_row in (0..skips.mi_rows).step_by(2) {
        for mi_col in (0..skips.mi_cols).step_by(2) {
            if is_skip_8x8(skips, mi_row, mi_col) {
                continue;
            }
            let (x, y) = (mi_col * 4, mi_row * 4);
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

/// Filter every listed unit of one plane from `input` into `output`.
fn filter_plane(
    dsp: &Dsp,
    input: &CdefSource,
    output: &mut PlaneViewMut<'_>,
    units: &[Unit],
    params: CdefParams,
    plane: PlaneIndex,
) {
    let chroma = plane != PlaneIndex::Y;
    let shift = usize::from(chroma);
    let size = 8 >> shift;
    let damping = 3 + params.damping_minus_3 - u8::from(chroma);
    let (pri, sec) = if chroma {
        (i32::from(params.uv_pri), secondary(params.uv_sec))
    } else {
        (i32::from(params.y_pri), secondary(params.y_sec))
    };
    for unit in units {
        let adjusted = if chroma {
            pri
        } else {
            adjust_strength(pri, unit.var)
        };
        if adjusted == 0 && sec == 0 {
            continue; // the output already holds the unfiltered samples
        }
        let dir = if pri == 0 { 0 } else { unit.dir };
        dsp.cdef_filter(
            size,
            input,
            (unit.x >> shift, unit.y >> shift),
            (adjusted as u8, sec as u8),
            dir,
            damping,
            output,
        );
    }
}

/// libaom `is_8x8_block_skip`: all four 4x4 units of the 8x8 are `skip`.
fn is_skip_8x8(skips: &ModeInfoGrid, mi_row: usize, mi_col: usize) -> bool {
    (mi_row..(mi_row + 2).min(skips.mi_rows))
        .all(|r| (mi_col..(mi_col + 2).min(skips.mi_cols)).all(|c| skips.at(r, c).skip))
}

/// libaom `adjust_strength`: scale the luma primary strength by the block's
/// directional contrast.
fn adjust_strength(strength: i32, var: i32) -> i32 {
    if var == 0 {
        return 0;
    }
    let i = if var >> 6 != 0 {
        (31 - (var >> 6).leading_zeros() as i32).min(12)
    } else {
        0
    };
    (strength * (4 + i) + 8) >> 4
}
