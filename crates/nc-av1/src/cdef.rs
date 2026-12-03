//! CDEF, the constrained directional enhancement filter (AV1 §7.15), and the
//! encoder's choice of its strengths.
//!
//! The filter must match decoders bit-exactly. The frame-level structure
//! here is ported from libaom (`av1/common/cdef.c`; BSD-2-Clause, Alliance
//! for Open Media); the strength adjustment (`nc_dsp::cdef_adjust_strength`,
//! shared with AV2 and the decoders), the direction search and the block
//! filter are `nc_dsp::Dsp::cdef_find_dir`
//! and `nc_dsp::Dsp::cdef_filter` (SIMD, same libaom semantics), the filter
//! reading a padded 16-bit copy of the unfiltered plane. Directions come
//! from the unfiltered luma and are found once per call, for every plane,
//! and only when a primary strength is in use (they are unused otherwise).
//!
//! Frames default to one strength set (`cdef_bits = 0`); the optional
//! two-set path selects luma off/model per 64x64 filter block, and key
//! frames may search up to eight sets ([`search_sets`], AV2's multi-set
//! pattern: `nc_encoder::select_joint_strength_sets`). Their chroma, and
//! [`choose_chroma`]'s, is scored one source band at a time, every plane
//! and candidate of a band before the next, so NV12 chroma is split once
//! per band rather than once per candidate; AV2's search (`nc-av2`
//! `cdef.rs` `unit_errors`) follows the same pattern in its own copy, its
//! units, strengths and filter driver being AV2's.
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

use std::ops::Range;

use nc_common::{
    BitDepth, Picture, PlaneIndex, PlaneView, PlaneViewMut, SourceFetch, SourcePlane, plane_rows,
};
use nc_dsp::{CDEF_PADDING, CdefBlock, CdefSets, CdefSource, Dsp, Moments};

use crate::cdef_map::{self, CdefMap, CdefScratch};

/// Normative CDEF filter-block size, independent of coding partitions.
const FILTER_BLOCK_SIZE: usize = 64;
/// Luma samples covered by one normatively filtered unit.
const FILTER_UNIT_SIZE: usize = 8;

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

/// Largest `cdef_bits` (AV1 §5.9.19: `f(2)`).
pub const MAX_CDEF_BITS: usize = 3;
/// Most strength sets a frame codes (`1 << cdef_bits`).
pub const MAX_STRENGTH_SETS: usize = 1 << MAX_CDEF_BITS;
/// Header bits of one strength set: two 4-bit primaries, two 2-bit
/// secondaries.
const SET_HEADER_BITS: f64 = 12.0;

/// A frame's coded strength sets (AV1 §5.9.19): `1 << cdef_bits` of them,
/// sharing the first set's damping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CdefStrengthSets {
    sets: [CdefParams; MAX_STRENGTH_SETS],
    bits: u8,
}

impl CdefStrengthSets {
    /// One strength set for the whole frame (`cdef_bits = 0`).
    #[must_use]
    pub fn one(params: CdefParams) -> Self {
        Self::of(&[params])
    }

    /// The sets `list` (1..=[`MAX_STRENGTH_SETS`]), padded to a power of two
    /// with the last one (the padding is never indexed).
    ///
    /// # Panics
    ///
    /// Panics if `list` is empty or longer than [`MAX_STRENGTH_SETS`].
    #[must_use]
    pub fn of(list: &[CdefParams]) -> Self {
        assert!((1..=MAX_STRENGTH_SETS).contains(&list.len()));
        let bits = index_bits(list.len());
        let last = list[list.len() - 1];
        Self {
            sets: std::array::from_fn(|i| list.get(i).copied().unwrap_or(last)),
            bits,
        }
    }

    /// `cdef_bits`: the width of each filter block's `cdef_idx`.
    #[must_use]
    pub fn bits(&self) -> u8 {
        self.bits
    }

    /// The coded sets, `cdef_idx` order.
    #[must_use]
    pub fn sets(&self) -> &[CdefParams] {
        &self.sets[..1 << self.bits]
    }

    /// Write `cdef_params()`' strengths (AV1 §5.9.19).
    pub fn write(&self, w: &mut nc_common::BitWriter) {
        let first = self.sets[0];
        w.put_bits(u32::from(first.damping_minus_3), 2); // cdef_damping_minus_3
        w.put_bits(u32::from(self.bits), 2); // cdef_bits
        for strength in self.sets() {
            debug_assert_eq!(strength.damping_minus_3, first.damping_minus_3);
            w.put_bits(u32::from(strength.y_pri), 4);
            w.put_bits(u32::from(strength.y_sec), 2);
            w.put_bits(u32::from(strength.uv_pri), 4);
            w.put_bits(u32::from(strength.uv_sec), 2);
        }
    }
}

/// `cdef_bits` that indexes `count` sets.
fn index_bits(count: usize) -> u8 {
    count.next_power_of_two().trailing_zeros() as u8
}

impl CdefParams {
    fn luma_off(self) -> bool {
        self.y_pri == 0 && self.y_sec == 0
    }

    fn chroma_off(self) -> bool {
        self.uv_pri == 0 && self.uv_sec == 0
    }
}

/// The quantiser model of SVT-AV1, shared with AV2 through the engine.
pub use nc_encoder::cdef_strengths_from_q as strengths_from_q;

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
/// leaves less squared error against `source` (registered row stride, default4).
/// `recon` is the unfiltered frame; it is not modified.
#[must_use]
pub fn choose_luma(
    dsp: &Dsp,
    source: &mut SourceFetch<'_>,
    recon: &Picture,
    map: &CdefMap,
    params: CdefParams,
    candidate: (u8, u8),
    row_step: usize,
    storage: &mut CdefSource,
) -> LumaSearch {
    if candidate == (0, 0) {
        return LumaSearch {
            strength: candidate,
            units: None,
            filtered: None,
        };
    }
    let unfiltered = recon.plane(PlaneIndex::Y).view();
    let (width, height) = (unfiltered.width(), unfiltered.height());
    let units = Units::of(dsp, &unfiltered, map, candidate.0 != 0);
    let input = &mut *storage;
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
    filter_plane(dsp, input, &mut out, &units.list, trial, PlaneIndex::Y);
    let filtered_view = PlaneView::new(&filtered, width, width, height).expect("same buffer");
    let luma = (&mut *source, PlaneIndex::Y);
    let filtered_error = sampled_sse(dsp, &filtered_view, luma, row_step);
    let better = filtered_error < sampled_sse(dsp, &unfiltered, (source, PlaneIndex::Y), row_step);
    LumaSearch {
        strength: if better { candidate } else { (0, 0) },
        units: Some(units),
        filtered: better.then_some(filtered),
    }
}

/// Choose the frame's chroma strength among `candidates` (plus off), whichever
/// leaves the least squared U+V error against `source` on every `row_step`-th
/// chroma row. SVT-AV1's level-7 CDEF search (flat-IPP P frames of low
/// picture variance at M12) searches UV strengths instead of taking the QP
/// model, which at high quality is off. `recon` is not modified; ties keep
/// the earlier candidate, with off first.
#[must_use]
pub fn choose_chroma(
    dsp: &Dsp,
    source: &mut SourceFetch<'_>,
    recon: &Picture,
    map: &CdefMap,
    params: CdefParams,
    candidates: &[(u8, u8)],
    row_step: usize,
    storage: &mut CdefSource,
) -> (u8, u8) {
    let with_directions = candidates.iter().any(|&(pri, _)| pri != 0);
    let units = Units::of(
        dsp,
        &recon.plane(PlaneIndex::Y).view(),
        map,
        with_directions,
    );
    // Off leaves the reconstruction as it is; each candidate filters a copy
    // of a band of it in one buffer per plane. Every plane and candidate of
    // a source band is scored before the next band: NV12 chroma is split
    // into the fetch's one band buffer (U and V together), which a
    // plane-then-candidate pass over the whole plane split again per
    // candidate and per plane. The integer sums do not depend on the order.
    let mut errors = vec![0u64; candidates.len()];
    let mut off_error = 0;
    let mut filtered = Vec::new();
    let step = row_step.max(1);
    for (band, band_units) in units_by_band(source, &units.list) {
        for plane in [PlaneIndex::U, PlaneIndex::V] {
            let unfiltered = recon.plane(plane).view();
            let rows = plane_rows(plane, &band, unfiltered.height());
            let sampled = rows.start.next_multiple_of(step)..rows.end;
            if sampled.is_empty() {
                continue;
            }
            let original = source.fetch_plane_rows(plane, band.clone());
            off_error += band_sse(dsp, &unfiltered, &original, &sampled, step);
            fill_band(storage, &unfiltered, &rows);
            for (error, &strength) in errors.iter_mut().zip(candidates) {
                let view = if strength == (0, 0) {
                    unfiltered
                } else {
                    let trial = CdefParams {
                        uv_pri: strength.0,
                        uv_sec: strength.1,
                        ..params
                    };
                    let mut out = band_copy(&mut filtered, &unfiltered, &rows);
                    filter_plane(dsp, storage, &mut out, band_units, trial, plane);
                    plane_like(&filtered, &unfiltered)
                };
                *error += band_sse(dsp, &view, &original, &sampled, step);
            }
        }
    }
    let mut best = ((0, 0), off_error);
    for (&strength, &error) in candidates.iter().zip(&errors) {
        if error < best.1 {
            best = (strength, error);
        }
    }
    best.0
}

/// The source bands ([`SourceFetch::bands`]) with the units of `units`
/// (raster order) whose top row lies in each.
fn units_by_band<'u>(
    source: &SourceFetch<'_>,
    mut units: &'u [Unit],
) -> Vec<(Range<usize>, &'u [Unit])> {
    source
        .bands()
        .map(|band| {
            let (inside, rest) = units.split_at(units.partition_point(|unit| unit.y < band.end));
            units = rest;
            (band, inside)
        })
        .collect()
}

/// Squared error of `plane` (all of a plane of the reconstruction, or a
/// filtered copy) against that plane of the source on every `row_step`-th
/// row, the source fetched a band at a time (integer sums: the whole
/// plane's).
fn sampled_sse(
    dsp: &Dsp,
    plane: &PlaneView<'_>,
    (source, index): (&mut SourceFetch<'_>, PlaneIndex),
    row_step: usize,
) -> u64 {
    let step = row_step.max(1);
    let mut sse = 0;
    for band in source.bands() {
        let rows = plane_rows(index, &band, plane.height());
        let sampled = rows.start.next_multiple_of(step)..rows.end;
        if !sampled.is_empty() {
            let original = source.fetch_plane_rows(index, band);
            sse += band_sse(dsp, plane, &original, &sampled, step);
        }
    }
    sse
}

/// Squared error of `plane` (a plane of the reconstruction, or a filtered
/// copy) against `original` (the source of the same band) on every
/// `step`-th row of `sampled` (plane rows, its start on the step).
fn band_sse(
    dsp: &Dsp,
    plane: &PlaneView<'_>,
    original: &SourcePlane<'_>,
    sampled: &Range<usize>,
    step: usize,
) -> u64 {
    let mut sse = 0;
    // A band's rows lie in the input or in its edge blocks, so its parts
    // are side by side, each with every sampled row.
    for part in original.parts(0..plane.width(), sampled.clone()) {
        let ours = plane
            .sub_view(part.x, sampled.start, part.view.width(), sampled.len())
            .expect("the band lies inside the plane");
        sse += rows_sse(dsp, &ours, &part.view, step);
    }
    sse
}

/// Hold `unfiltered`'s plane `rows` in `storage` with the rows above and
/// below that their filter reads, as the filter's input.
fn fill_band(storage: &mut CdefSource, unfiltered: &PlaneView<'_>, rows: &Range<usize>) {
    storage.start(unfiltered.width(), unfiltered.height());
    storage.drop_rows_before(rows.start.saturating_sub(CDEF_PADDING));
    storage.fill_rows_to(unfiltered, rows.end + CDEF_PADDING);
}

/// `buffer` as a plane of `unfiltered`'s size holding its `rows` (the
/// others are not read), for a trial filtering of those rows.
fn band_copy<'b>(
    buffer: &'b mut Vec<u8>,
    unfiltered: &PlaneView<'_>,
    rows: &Range<usize>,
) -> PlaneViewMut<'b> {
    let (width, height) = (unfiltered.width(), unfiltered.height());
    // Only grows: every sample a trial reads is copied first.
    if buffer.len() < width * height {
        buffer.resize(width * height, 0);
    }
    for y in rows.clone() {
        buffer[y * width..(y + 1) * width].copy_from_slice(unfiltered.row(y));
    }
    PlaneViewMut::new(&mut buffer[..width * height], width, width, height)
        .expect("a plane-sized buffer")
}

/// The first plane-sized part of `buffer`, as a plane of `like`'s size.
fn plane_like<'b>(buffer: &'b [u8], like: &PlaneView<'_>) -> PlaneView<'b> {
    let (width, height) = (like.width(), like.height());
    PlaneView::new(&buffer[..width * height], width, width, height).expect("a plane-sized buffer")
}

/// Squared error of `plane` against `reference` on every `step`-th row
/// from their first.
fn rows_sse(dsp: &Dsp, plane: &PlaneView<'_>, reference: &PlaneView<'_>, step: usize) -> u64 {
    let rows = plane.height().div_ceil(step);
    let a = PlaneView::new(plane.data(), plane.stride() * step, plane.width(), rows)
        .expect("subsampled view fits inside plane");
    let b = PlaneView::new(
        reference.data(),
        reference.stride() * step,
        reference.width(),
        rows,
    )
    .expect("subsampled view fits inside reference");
    dsp.sse(&a, &b)
}

/// The per-filter-block luma choice of [`choose_superblocks`]: whether
/// each 64x64 filter block keeps the model's luma filter (its sampled
/// squared error, unfiltered minus filtered, is positive).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LumaChoices {
    /// Whether each filter block keeps the luma filter.
    pub selected: Vec<bool>,
}

impl LumaChoices {
    fn from_gains(gains: &[i64]) -> Self {
        Self {
            selected: gains.iter().map(|&gain| gain > 0).collect(),
        }
    }
}

/// How [`BandCdef`] chooses each 64x64 filter block's luma filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LumaChoice {
    /// The frame's one strength set everywhere (`cdef_bits` 0).
    Fixed,
    /// The model's luma in the filter blocks a cached selection marks, off
    /// elsewhere.
    Selected(Vec<bool>),
    /// The model's luma or off, chosen independently in each filter block
    /// by the squared error against the source sampled on every
    /// `row_step`th row (the registered stride, default 4).
    Search { row_step: usize },
}

/// The planes a [`BandCdef`] filters. The frame's strengths
/// ([`BandCdef::params`]) are signalled in full either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilteredPlanes {
    /// Luma and chroma: the picture becomes what a decoder outputs.
    All,
    /// Luma only, for a picture nothing reads once its luma choice is
    /// searched (the search measures filtered luma; the chroma strengths
    /// are the model's, measured nowhere).
    LumaOnly,
}

/// What a [`BandCdef`] chose once its last band is filtered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BandLuma {
    /// [`LumaChoice::Fixed`].
    Fixed,
    /// [`LumaChoice::Selected`], with its selection.
    Selected(Vec<bool>),
    /// [`LumaChoice::Search`], with its choices.
    Searched(LumaChoices),
}

/// A frame's CDEF whose strengths are known before it is filtered (every
/// strength choice but a key frame's searches), applied one band of 64
/// luma rows at a time through the band driver the decoder uses
/// ([`cdef_map::apply_band`]): a superblock row behind coding, or every
/// band at frame end. Chroma takes the frame's strength in every filter
/// block; a searched block's luma is filtered, measured against the source
/// and put back from the band's line buffer where the filter does not pay.
/// Directions and all filter inputs come from the unfiltered (deblocked)
/// reconstruction.
#[derive(Debug, Clone)]
pub struct BandCdef {
    params: CdefParams,
    sets: CdefSets,
    luma: LumaChoice,
    /// Filter blocks per band.
    columns: usize,
    /// Each filter block's sampled error saving from the luma filter
    /// ([`LumaChoice::Search`]; empty otherwise).
    gains: Vec<i64>,
    /// The searched units of the band being measured.
    blocks: Vec<CdefBlock>,
}

impl BandCdef {
    /// Begin the CDEF of `recon` with `params` and `luma`, giving each
    /// filter block of `map` its strength set.
    pub fn new(
        recon: &Picture,
        map: &mut CdefMap,
        (params, planes): (CdefParams, FilteredPlanes),
        luma: LumaChoice,
        scratch: &mut CdefScratch<u8>,
    ) -> Self {
        let mut model = band_strengths(params);
        if planes == FilteredPlanes::LumaOnly {
            (model.chroma_primary, model.chroma_secondary) = (0, 0);
        }
        let off = nc_dsp::CdefStrengths {
            luma_primary: 0,
            luma_secondary: 0,
            ..model
        };
        let sets = match &luma {
            LumaChoice::Selected(selected) => {
                map.set_block_indices(|block| i8::from(selected[block]));
                CdefSets::new(&[off, model], 3 + params.damping_minus_3)
            }
            LumaChoice::Fixed | LumaChoice::Search { .. } => {
                map.set_block_indices(|_| 0);
                CdefSets::new(&[model], 3 + params.damping_minus_3)
            }
        };
        let luma_plane = recon.plane(PlaneIndex::Y);
        let columns = luma_plane.width().div_ceil(FILTER_BLOCK_SIZE);
        let blocks = columns * luma_plane.height().div_ceil(FILTER_BLOCK_SIZE);
        let gains = match luma {
            LumaChoice::Search { .. } => vec![0; blocks],
            LumaChoice::Fixed | LumaChoice::Selected(_) => Vec::new(),
        };
        scratch.start(recon);
        Self {
            params,
            sets,
            luma,
            columns,
            gains,
            blocks: Vec::new(),
        }
    }

    /// Whether the luma choice is searched: [`Self::filter_band`] then
    /// measures the samples it filters.
    pub fn searches(&self) -> bool {
        matches!(self.luma, LumaChoice::Search { .. })
    }

    /// The frame's strengths (luma: the model a filter block may turn off).
    pub fn params(&self) -> CdefParams {
        self.params
    }

    /// Filter band `band` of `recon` in place; bands go from the top down,
    /// each once the rows it reads below it are deblocked.
    pub fn filter_band(
        &mut self,
        dsp: &Dsp,
        (source, recon): (&mut SourceFetch<'_>, &mut Picture),
        map: &CdefMap,
        band: usize,
        scratch: &mut CdefScratch<u8>,
    ) {
        cdef_map::apply_band(
            dsp.at(BitDepth::EIGHT),
            recon,
            map,
            &self.sets,
            band,
            scratch,
        );
        let LumaChoice::Search { row_step } = self.luma else {
            return;
        };
        // Units the luma filter leaves alone save nothing either way: every
        // coded unit is measured, as its gain is 0 where nothing changed.
        if self.params.luma_off() || scratch.units().is_empty() {
            return;
        }
        self.blocks.clear();
        self.blocks
            .extend(scratch.units().iter().map(|unit| CdefBlock {
                x: unit.x,
                y: unit.y,
                pri: 0,
                dir: 0,
            }));
        let gains = &mut self.gains[band * self.columns..(band + 1) * self.columns];
        let mut luma = recon.plane_mut(PlaneIndex::Y).view_mut();
        let unfiltered = scratch.unfiltered_luma();
        add_luma_gains(
            source,
            unfiltered,
            &luma.as_view(),
            &self.blocks,
            row_step,
            gains,
        );
        restore_unselected(unfiltered, &mut luma, &self.blocks, gains);
    }

    /// The choice made, once every band is filtered.
    pub fn finish(self) -> BandLuma {
        match self.luma {
            LumaChoice::Fixed => BandLuma::Fixed,
            LumaChoice::Selected(selected) => BandLuma::Selected(selected),
            LumaChoice::Search { .. } => BandLuma::Searched(LumaChoices::from_gains(&self.gains)),
        }
    }
}

/// Choose luma off/model independently in each 64x64 filter block and apply
/// the result to every band ([`BandCdef`] with [`LumaChoice::Search`]).
#[cfg(test)]
pub fn choose_superblocks(
    dsp: &Dsp,
    source: &mut SourceFetch<'_>,
    recon: &mut Picture,
    map: &mut CdefMap,
    params: CdefParams,
    row_step: usize,
    scratch: &mut CdefScratch<u8>,
) -> LumaChoices {
    let mut cdef = BandCdef::new(
        recon,
        map,
        (params, FilteredPlanes::All),
        LumaChoice::Search { row_step },
        scratch,
    );
    for band in 0..map.bands() {
        cdef.filter_band(dsp, (&mut *source, recon), map, band, scratch);
    }
    match cdef.finish() {
        BandLuma::Searched(choices) => choices,
        BandLuma::Fixed | BandLuma::Selected(_) => unreachable!("a search chooses"),
    }
}

/// Reapply a cached local choice: luma with `params` in the filter blocks
/// `selected` marks and off elsewhere, chroma with `params` everywhere,
/// through the band driver the decoder uses ([`cdef_map::apply`]): one
/// pass per unit (direction, luma, both chroma blocks) on the coded units
/// of `map`, whose filter-block indices it sets.
pub fn apply_selected(
    dsp: &Dsp,
    recon: &mut Picture,
    map: &mut CdefMap,
    params: CdefParams,
    selected: &[bool],
    scratch: &mut CdefScratch<u8>,
) {
    let model = band_strengths(params);
    let sets = [
        nc_dsp::CdefStrengths {
            luma_primary: 0,
            luma_secondary: 0,
            ..model
        },
        model,
    ];
    map.set_block_indices(|block| i8::from(selected[block]));
    let damping = 3 + params.damping_minus_3;
    cdef_map::apply(dsp.at(BitDepth::EIGHT), recon, map, &sets, damping, scratch);
}

/// How [`search_sets`] searches.
#[derive(Debug, Clone, Copy)]
pub struct SetSearch {
    /// Most strength sets the frame may code (1..=[`MAX_STRENGTH_SETS`]).
    pub max_sets: usize,
    /// Every `row_period`-th row of 8x8 units measures the candidates.
    pub row_period: usize,
    /// Squared error per bit of the sets' header and indices.
    pub lambda: f64,
}

/// A multi-set choice: the frame's sets and each 64x64 filter block's
/// `cdef_idx` among them (raster order; 0 where no unit is coded).
#[derive(Debug, Clone)]
pub struct SetChoice {
    /// The frame's strength sets.
    pub sets: CdefStrengthSets,
    /// Each filter block's set.
    pub indices: Vec<u8>,
}

/// Choose up to `search.max_sets` strength sets and each filter block's
/// set, AV2's multi-set search on AV1's filter: every luma and chroma
/// candidate of the shared grid around the quantiser model (`luma_model`,
/// `chroma_model`; [`nc_encoder::cdef_set_candidates`]) is measured per
/// filter block on the units of every `row_period`-th unit row, and
/// [`nc_encoder::select_joint_strength_sets`] picks the sets by distortion
/// plus λ times header and `cdef_idx` bits. Then filter `recon` with them
/// through the decoder's band driver, setting `map`'s indices. `None` when
/// no unit is coded.
#[must_use]
pub fn search_sets(
    dsp: &Dsp,
    (source, recon): (&mut SourceFetch<'_>, &mut Picture),
    map: &mut CdefMap,
    (damping_minus_3, luma_model, chroma_model): (u8, (u8, u8), (u8, u8)),
    search: SetSearch,
    (storage, scratch): (&mut CdefSource, &mut CdefScratch<u8>),
) -> Option<SetChoice> {
    let unfiltered = recon.plane(PlaneIndex::Y).view();
    let units = filtered_units(dsp, &unfiltered, map, true);
    if units.is_empty() {
        return None;
    }
    let columns = unfiltered.width().div_ceil(FILTER_BLOCK_SIZE);
    let blocks = columns * unfiltered.height().div_ceil(FILTER_BLOCK_SIZE);
    let block_of = |unit: &Unit| unit.y / FILTER_BLOCK_SIZE * columns + unit.x / FILTER_BLOCK_SIZE;
    // One error-table row per filter block with a coded unit.
    let mut rows = vec![usize::MAX; blocks];
    let mut coded = Vec::new();
    for unit in &units {
        let block = block_of(unit);
        if rows[block] == usize::MAX {
            rows[block] = coded.len();
            coded.push(block);
        }
    }
    let period = search.row_period.max(1);
    let sampled: Vec<Unit> = units
        .iter()
        .filter(|unit| (unit.y / FILTER_UNIT_SIZE).is_multiple_of(period))
        .copied()
        .collect();
    let luma = nc_encoder::cdef_set_candidates(
        luma_model,
        &nc_encoder::CDEF_SET_LUMA_PRIMARIES,
        &nc_encoder::CDEF_SET_LUMA_SECONDARIES,
    );
    let chroma = nc_encoder::cdef_set_candidates(
        chroma_model,
        &nc_encoder::CDEF_SET_CHROMA_PRIMARIES,
        &nc_encoder::CDEF_SET_CHROMA_SECONDARIES,
    );
    let set = |y: (u8, u8), uv: (u8, u8)| CdefParams {
        damping_minus_3,
        y_pri: y.0,
        y_sec: y.1,
        uv_pri: uv.0,
        uv_sec: uv.1,
    };
    let row = |unit: &Unit| rows[block_of(unit)];
    let mut filtered = Vec::new();
    let mut measure = |planes: &[PlaneIndex], candidates: &[(u8, u8)], storage: &mut CdefSource| {
        set_errors(
            dsp,
            (&mut *source, &*recon),
            &sampled,
            (planes, candidates, &set),
            (coded.len(), &row),
            (storage, &mut filtered),
        )
    };
    let luma_errors = measure(&[PlaneIndex::Y], &luma, storage);
    let chroma_errors = measure(&[PlaneIndex::U, PlaneIndex::V], &chroma, storage);
    let selection = nc_encoder::select_joint_strength_sets(
        (&luma_errors, luma.len()),
        (&chroma_errors, chroma.len()),
        period as u64,
        search.max_sets.clamp(1, MAX_STRENGTH_SETS),
        search.lambda,
        |n| {
            let bits = index_bits(n);
            f64::from(1_u32 << bits) * SET_HEADER_BITS + f64::from(bits) * coded.len() as f64
        },
    );
    let list: Vec<CdefParams> = selection
        .sets
        .iter()
        .map(|&pair| set(luma[pair / chroma.len()], chroma[pair % chroma.len()]))
        .collect();
    let sets = CdefStrengthSets::of(&list);
    let mut indices = vec![0_u8; blocks];
    for (&block, &choice) in coded.iter().zip(&selection.choices) {
        indices[block] = choice as u8;
    }
    map.set_block_indices(|block| indices[block] as i8);
    let strengths: Vec<_> = sets.sets().iter().map(|&set| band_strengths(set)).collect();
    cdef_map::apply(
        dsp.at(BitDepth::EIGHT),
        recon,
        map,
        &strengths,
        3 + damping_minus_3,
        scratch,
    );
    Some(SetChoice { sets, indices })
}

/// [`search_sets`]' error table of `units` on `planes`: per error-table row
/// (`row(unit)` of `rows`) the squared error of each of `candidates` (made
/// a set by `set`, luma then chroma strength).
///
/// Luma, read in place in every layout, is scored over the whole plane
/// (the longest filter batches); chroma a source band at a time, every
/// plane and candidate of a band before the next, as [`choose_chroma`]:
/// the fetch then splits each NV12 chroma row once.
fn set_errors(
    dsp: &Dsp,
    (source, recon): (&mut SourceFetch<'_>, &Picture),
    units: &[Unit],
    (planes, candidates, set): (
        &[PlaneIndex],
        &[(u8, u8)],
        &impl Fn((u8, u8), (u8, u8)) -> CdefParams,
    ),
    (rows, row): (usize, &impl Fn(&Unit) -> usize),
    (storage, filtered): (&mut CdefSource, &mut Vec<u8>),
) -> Vec<u64> {
    let mut errors = vec![0; rows * candidates.len()];
    let groups = if planes == [PlaneIndex::Y] {
        vec![(0..recon.plane(PlaneIndex::Y).height(), units)]
    } else {
        units_by_band(source, units)
    };
    for (band, band_units) in groups {
        if band_units.is_empty() {
            continue;
        }
        for &plane in planes {
            let unfiltered = recon.plane(plane).view();
            let measured = PlaneErrors {
                unfiltered: &unfiltered,
                plane,
                rows: plane_rows(plane, &band, unfiltered.height()),
            };
            fill_band(storage, &unfiltered, &measured.rows);
            for (index, &strength) in candidates.iter().enumerate() {
                let params = if plane == PlaneIndex::Y {
                    set(strength, (0, 0))
                } else {
                    set((0, 0), strength)
                };
                let buffers = (&*storage, &mut *filtered);
                let units = (&mut *source, band_units);
                measured.add(dsp, buffers, units, params, |unit, error| {
                    errors[row(unit) * candidates.len() + index] += error;
                });
            }
        }
    }
    errors
}

/// One plane's measurement for [`search_sets`]: its unfiltered
/// reconstruction and the plane rows measured (those of the units given).
struct PlaneErrors<'a> {
    unfiltered: &'a PlaneView<'a>,
    plane: PlaneIndex,
    rows: Range<usize>,
}

impl PlaneErrors<'_> {
    /// Filter `units` of the plane with `params` from `storage` (its
    /// unfiltered samples of the rows) into `buffer` (one for every candidate) and
    /// report each unit's squared error against the source, fetched a row
    /// of units at a time. Strengths of zero filter nothing: the unfiltered
    /// plane is measured as it is.
    fn add(
        &self,
        dsp: &Dsp,
        (storage, buffer): (&CdefSource, &mut Vec<u8>),
        (source, units): (&mut SourceFetch<'_>, &[Unit]),
        params: CdefParams,
        mut report: impl FnMut(&Unit, u64),
    ) {
        let (width, height) = (self.unfiltered.width(), self.unfiltered.height());
        let strength = if self.plane == PlaneIndex::Y {
            (params.y_pri, params.y_sec)
        } else {
            (params.uv_pri, params.uv_sec)
        };
        let filtered = if strength == (0, 0) {
            *self.unfiltered
        } else {
            let mut out = band_copy(buffer, self.unfiltered, &self.rows);
            filter_plane(dsp, storage, &mut out, units, params, self.plane);
            plane_like(buffer, self.unfiltered)
        };
        let shift = usize::from(self.plane != PlaneIndex::Y);
        let side = FILTER_UNIT_SIZE >> shift;
        let inside = "CDEF units start inside the plane";
        for row_units in units.chunk_by(|a, b| a.y == b.y) {
            let top = row_units[0].y;
            let original = source.fetch_plane_rows(self.plane, top..top + FILTER_UNIT_SIZE);
            for unit in row_units {
                let (x, y) = (unit.x >> shift, unit.y >> shift);
                // A unit at the right or bottom edge may be cut by the frame.
                let (w, h) = (side.min(width - x), side.min(height - y));
                let original = original.block(x, y, w, h);
                let measured = filtered.sub_view(x, y, w, h).expect(inside);
                report(unit, dsp.sse(&original, &measured));
            }
        }
    }
}

/// `params` as the band driver's strength set (decoded secondaries).
fn band_strengths(params: CdefParams) -> nc_dsp::CdefStrengths {
    nc_dsp::CdefStrengths {
        luma_primary: params.y_pri,
        luma_secondary: secondary(params.y_sec) as u8,
        chroma_primary: params.uv_pri,
        chroma_secondary: secondary(params.uv_sec) as u8,
    }
}

/// Each 64x64 filter block's sampled squared error unfiltered minus
/// filtered with the model (positive: the filter helps).
/// Outside the active 8x8 filter units, model and off samples are identical.
/// Their SSE terms cancel exactly. Accumulate only those units, retaining the
/// original sampling phase relative to each 64x64 filter block.
fn add_luma_gains(
    source: &mut SourceFetch<'_>,
    band: &CdefSource,
    filtered: &PlaneView<'_>,
    blocks: &[CdefBlock],
    row_step: usize,
    gains: &mut [i64],
) {
    let (width, height) = (filtered.width(), filtered.height());
    let unfiltered = band.view();
    let first_row = band.first_row();
    for row_blocks in blocks.chunk_by(|a, b| a.y == b.y) {
        let y0 = row_blocks[0].y;
        let y_end = (y0 + FILTER_UNIT_SIZE).min(height);
        let original = source.fetch_plane_rows(PlaneIndex::Y, y0..y_end);
        // A unit's row of the source: the unit lies in the input or in an
        // edge block, a whole row of the plane need not be one piece.
        let source_row =
            |x: usize, right: usize, y: usize| original.block(x, y, right - x, 1).row(0);
        if row_step == 4 && y0 + 4 < y_end {
            let u0 = unfiltered.row(y0 - first_row);
            let f0 = filtered.row(y0);
            let u4 = unfiltered.row(y0 + 4 - first_row);
            let f4 = filtered.row(y0 + 4);
            for block in row_blocks {
                let x = block.x;
                let right = (x + FILTER_UNIT_SIZE).min(width);
                let gain = row_gain(source_row(x, right, y0), &u0[x..right], &f0[x..right])
                    + row_gain(source_row(x, right, y0 + 4), &u4[x..right], &f4[x..right]);
                gains[x / FILTER_BLOCK_SIZE] += i64::from(gain);
            }
            continue;
        }
        let phase = (y0 % FILTER_BLOCK_SIZE) % row_step;
        let mut y = y0 + (row_step - phase) % row_step;
        while y < y_end {
            let unf_row = unfiltered.row(y - first_row);
            let flt_row = filtered.row(y);
            for block in row_blocks {
                let x = block.x;
                let right = (x + FILTER_UNIT_SIZE).min(width);
                gains[x / FILTER_BLOCK_SIZE] += i64::from(row_gain(
                    source_row(x, right, y),
                    &unf_row[x..right],
                    &flt_row[x..right],
                ));
            }
            y += row_step;
        }
    }
}

/// Squared error against `original` of `off` minus that of `model`, over
/// one row of a unit. A whole unit's row (fixed width) compiles to a few
/// vector operations; a row cut by the frame edge takes the general loop.
fn row_gain(original: &[u8], off: &[u8], model: &[u8]) -> i32 {
    fn unit_row(samples: &[u8]) -> Option<&[u8; FILTER_UNIT_SIZE]> {
        samples.try_into().ok()
    }
    let gain = |((&original, &off), &model): ((&u8, &u8), &u8)| {
        let off_error = i32::from(original) - i32::from(off);
        let model_error = i32::from(original) - i32::from(model);
        off_error * off_error - model_error * model_error
    };
    match (unit_row(original), unit_row(off), unit_row(model)) {
        (Some(original), Some(off), Some(model)) => {
            original.iter().zip(off).zip(model).map(gain).sum()
        }
        _ => original.iter().zip(off).zip(model).map(gain).sum(),
    }
}

/// Restore the units of filter blocks that keep luma off, while their
/// unfiltered samples are still in the line buffer.
fn restore_unselected(
    band: &CdefSource,
    luma: &mut PlaneViewMut<'_>,
    blocks: &[CdefBlock],
    gains: &[i64],
) {
    let (width, height) = (luma.width(), luma.height());
    let unfiltered = band.view();
    let first_row = band.first_row();
    for block in blocks {
        if gains[block.x / FILTER_BLOCK_SIZE] > 0 {
            continue;
        }
        let right = (block.x + FILTER_UNIT_SIZE).min(width);
        for y in block.y..(block.y + FILTER_UNIT_SIZE).min(height) {
            luma.row_mut(y)[block.x..right]
                .copy_from_slice(&unfiltered.row(y - first_row)[block.x..right]);
        }
    }
}

/// Apply CDEF to `recon` in place (AV1 §7.15). `search` is this frame's
/// [`choose_luma`] result, if it ran: its units and filtered luma are
/// reused where they match `params`. (Tests; the encoder reuses its storage
/// through [`apply_with_source`].)
#[cfg(test)]
pub fn apply(recon: &mut Picture, map: &CdefMap, params: CdefParams, search: Option<&LumaSearch>) {
    apply_with_source(
        &Dsp::new(),
        recon,
        map,
        params,
        search,
        &mut CdefSource::new(),
    );
}

pub fn apply_with_source(
    dsp: &Dsp,
    recon: &mut Picture,
    map: &CdefMap,
    params: CdefParams,
    search: Option<&LumaSearch>,
    storage: &mut CdefSource,
) {
    if params.luma_off() && params.chroma_off() {
        return;
    }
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
        computed = Units::of(dsp, &recon.plane(PlaneIndex::Y).view(), map, primary);
        &computed
    };
    // The search filtered the luma with exactly these parameters when it
    // chose its candidate.
    let filtered_luma = search
        .filter(|s| s.strength == (params.y_pri, params.y_sec))
        .and_then(|s| s.filtered.as_deref());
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
        filter_plane_in_place(dsp, storage, &mut out, &units.list, params, plane);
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
    fn of(dsp: &Dsp, luma: &PlaneView<'_>, map: &CdefMap, with_directions: bool) -> Self {
        Self {
            list: filtered_units(dsp, luma, map, with_directions),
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
    map: &CdefMap,
    with_directions: bool,
) -> Vec<Unit> {
    // Sized up front (collecting the unsized iterator grew the list a few
    // times per frame).
    let mut units = Vec::with_capacity(map.coded_count());
    units.extend(map.coded_units().map(|(x, y)| {
        let (dir, var) = if with_directions {
            dsp.cdef_find_dir(luma, (x, y))
        } else {
            (0, 0)
        };
        Unit { x, y, dir, var }
    }));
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
    let (filter, blocks) = plane_blocks(units, params, plane);
    dsp.cdef_filter_blocks(
        filter.size,
        input,
        &blocks,
        filter.sec,
        filter.damping,
        output,
    );
}

/// [`filter_plane`] in place: `plane` is both the unfiltered input and the
/// output, with `storage` holding the unfiltered samples. The rows are
/// copied into `storage` one 64x64 filter-block row at a time, just before
/// that band is filtered, instead of the whole plane up front: each band is
/// copied while it is in cache and read back soon after.
fn filter_plane_in_place(
    dsp: &Dsp,
    storage: &mut CdefSource,
    plane_view: &mut PlaneViewMut<'_>,
    units: &[Unit],
    params: CdefParams,
    plane: PlaneIndex,
) {
    let (filter, blocks) = plane_blocks(units, params, plane);
    // One filter-block row of this plane (64 luma rows, 32 chroma rows).
    let band = FILTER_BLOCK_SIZE * filter.size / FILTER_UNIT_SIZE;
    storage.start(plane_view.width(), plane_view.height());
    let mut rest = blocks.as_slice();
    while let Some(first) = rest.first() {
        let band_start = first.y / band * band;
        let band_end = band_start + band;
        let (now, later) = rest.split_at(rest.partition_point(|block| block.y < band_end));
        // The band's blocks read up to CDEF_PADDING rows below it; rows
        // above it were copied, still unfiltered, with the previous band.
        storage.drop_rows_before(first.y.saturating_sub(CDEF_PADDING));
        let last = now
            .last()
            .expect("the current band includes its first block");
        storage.fill_rows_to(&plane_view.as_view(), last.y + filter.size + CDEF_PADDING);
        dsp.cdef_filter_blocks(
            filter.size,
            storage,
            now,
            filter.sec,
            filter.damping,
            plane_view,
        );
        rest = later;
    }
}

/// Block size, secondary strength and damping shared by a plane's blocks.
#[derive(Debug, Clone, Copy)]
struct PlaneFilter {
    size: usize,
    sec: u8,
    damping: u8,
}

/// The blocks of one plane that `params` changes, in raster order (as
/// `units`), with their adjusted strengths and directions.
fn plane_blocks(
    units: &[Unit],
    params: CdefParams,
    plane: PlaneIndex,
) -> (PlaneFilter, Vec<CdefBlock>) {
    let chroma = plane != PlaneIndex::Y;
    let shift = usize::from(chroma);
    let size = 8 >> shift;
    let damping = 3 + params.damping_minus_3 - u8::from(chroma);
    let (pri, sec) = if chroma {
        (i32::from(params.uv_pri), secondary(params.uv_sec))
    } else {
        (i32::from(params.y_pri), secondary(params.y_sec))
    };
    // Sized for every unit up front: collecting the filtered units grew
    // the list a few times per plane and strength. With the unit list
    // sized too: AV1 Faster -0.5 %, Veryfast -0.6 % instructions (x86
    // callgrind, 2026-11-20).
    let mut blocks = Vec::with_capacity(units.len());
    blocks.extend(units.iter().filter_map(|unit| {
        let adjusted = if chroma {
            pri
        } else {
            i32::from(nc_dsp::cdef_adjust_strength(pri as u8, unit.var))
        };
        // Skipped blocks: the output already holds the unfiltered samples.
        (adjusted != 0 || sec != 0).then(|| CdefBlock {
            x: unit.x >> shift,
            y: unit.y >> shift,
            pri: adjusted as u8,
            dir: if pri == 0 { 0 } else { unit.dir },
        })
    }));
    let filter = PlaneFilter {
        size,
        sec: sec as u8,
        damping,
    };
    (filter, blocks)
}

/// Superblock side of the picture-variance estimate.
const VARIANCE_BLOCK: usize = 64;
/// Side of the quadrants whose means the estimate averages.
const VARIANCE_QUADRANT: usize = 32;
/// Side of the blocks `Dsp::moments_8x8_row` sums.
const MOMENTS_BLOCK: usize = 8;

/// Sum and sum of squares of one quadrant's sampled (even-row) samples. A
/// quadrant's 16 x 32 samples sum to at most 2^17 and their squares to at
/// most 2^25, so 32 bits are exact.
#[derive(Debug, Clone, Copy, Default)]
struct QuadrantSums {
    sum: u32,
    square_sum: u32,
}

/// Exact RTC `BLOCK_MEAN_PREC_SUB` picture variance, in 8-bit sample squared units.
/// Preserve all three levels of fixed-point truncation and edge replication.
///
/// Only even rows are sampled. Superblocks inside the picture sum them with
/// `Dsp::moments_8x8_row` over a view of the even rows; superblocks that
/// cross the right or bottom edge replicate edge samples and use
/// [`edge_quadrant_sums`].
pub fn picture_variance(dsp: &Dsp, source: &mut SourceFetch<'_>) -> u32 {
    const _: () = assert!(nc_common::SOURCE_BAND == VARIANCE_BLOCK);
    let width = source.coded_size().0;
    let inner_columns = width / VARIANCE_BLOCK * VARIANCE_BLOCK;
    let mut moments = vec![Moments::default(); inner_columns / MOMENTS_BLOCK];
    let mut row_sums = vec![[QuadrantSums::default(); 4]; inner_columns / VARIANCE_BLOCK];
    let mut total = 0_u64;
    let mut count = 0;
    // One band (superblock row) at a time, in the band's coordinates: a
    // superblock past the bottom edge is in the last band, whose last row
    // is the picture's.
    for band in source.bands() {
        let luma = source.fetch_plane_rows(PlaneIndex::Y, band.clone());
        let inner_row = band.len() == VARIANCE_BLOCK;
        if inner_row {
            // The inner superblocks, in the parts the source lies in
            // (whole superblocks each: the cuts are superblock columns).
            for part in luma.parts(0..inner_columns, band.clone()) {
                let columns = part.view.width();
                let even_rows = PlaneView::new(
                    part.view.data(),
                    2 * part.view.stride(),
                    columns,
                    band.len().div_ceil(2),
                )
                .expect("even rows of a valid view");
                let first = part.x / VARIANCE_BLOCK;
                inner_row_sums(
                    dsp,
                    &even_rows,
                    0,
                    &mut moments[..columns / MOMENTS_BLOCK],
                    &mut row_sums[first..first + columns / VARIANCE_BLOCK],
                );
            }
        }
        for left in (0..width).step_by(VARIANCE_BLOCK) {
            let quadrants = if inner_row && left + VARIANCE_BLOCK <= width {
                row_sums[left / VARIANCE_BLOCK]
            } else {
                // The superblock as far as the coded picture goes: the
                // sums repeat its last column and row past it.
                let columns = VARIANCE_BLOCK.min(width - left);
                let block = luma.block(left, band.start, columns, band.len());
                std::array::from_fn(|q| edge_quadrant_sums(&block, 0, 0, q))
            };
            let mut mean = 0_u64;
            let mut square_sum = 0_u64;
            for quadrant in quadrants {
                square_sum += u64::from(quadrant.square_sum);
                // 8x8 Q8 means are sum<<3; 16x16 averaging is exact.
                // The 32x32 truncation leaves floor(quadrant_sum/2).
                mean += u64::from(quadrant.sum >> 1);
            }
            mean >>= 2;
            // All three Q16 square-mean averages are exact: sum<<11 /64.
            total += ((square_sum << 5) - mean * mean) >> 16;
            count += 1;
        }
    }
    (total / count) as u32
}

/// Quadrant sums of every inner superblock in the superblock row at `top`:
/// four rows of 8x8 moments over the even rows (16 picture rows each pair).
fn inner_row_sums(
    dsp: &Dsp,
    even_rows: &PlaneView<'_>,
    top: usize,
    moments: &mut [Moments],
    row_sums: &mut [[QuadrantSums; 4]],
) {
    const BLOCKS_PER_QUADRANT: usize = VARIANCE_QUADRANT / MOMENTS_BLOCK;
    row_sums.fill([QuadrantSums::default(); 4]);
    let block_rows = VARIANCE_BLOCK / 2 / MOMENTS_BLOCK;
    for block_row in 0..block_rows {
        let rows = even_rows
            .sub_view(
                0,
                top / 2 + block_row * MOMENTS_BLOCK,
                moments.len() * MOMENTS_BLOCK,
                MOMENTS_BLOCK,
            )
            .expect("inner superblock rows lie inside the picture");
        dsp.moments_8x8_row(&rows, moments);
        let lower = block_row / (block_rows / 2);
        for (i, m) in moments.iter().enumerate() {
            let column = i % (2 * BLOCKS_PER_QUADRANT) / BLOCKS_PER_QUADRANT;
            let sums = &mut row_sums[i / (2 * BLOCKS_PER_QUADRANT)][2 * lower + column];
            sums.sum += m.sum;
            sums.square_sum += m.sum_sq;
        }
    }
}

/// Quadrant `quadrant` (raster order) of the superblock at `left`, `top`,
/// replicating the last column and row past the picture's edge.
fn edge_quadrant_sums(
    luma: &PlaneView<'_>,
    left: usize,
    top: usize,
    quadrant: usize,
) -> QuadrantSums {
    let qx = left + (quadrant % 2) * VARIANCE_QUADRANT;
    let qy = top + (quadrant / 2) * VARIANCE_QUADRANT;
    let mut sums = QuadrantSums::default();
    for dy in (0..VARIANCE_QUADRANT).step_by(2) {
        let row = luma.row((qy + dy).min(luma.height() - 1));
        for dx in 0..VARIANCE_QUADRANT {
            let value = u32::from(row[(qx + dx).min(luma.width() - 1)]);
            sums.sum += value;
            sums.square_sum += value * value;
        }
    }
    sums
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modeinfo::{ModeInfo, ModeInfoGrid};

    #[test]
    fn strength_sets_pad_to_a_power_of_two() {
        let set = |y_pri| CdefParams {
            y_pri,
            ..CdefParams::default()
        };
        let one = CdefStrengthSets::one(set(1));
        assert_eq!((one.bits(), one.sets().len()), (0, 1));
        let three = CdefStrengthSets::of(&[set(1), set(2), set(3)]);
        assert_eq!(three.bits(), 2);
        assert_eq!(three.sets(), &[set(1), set(2), set(3), set(3)]);
        let eight = CdefStrengthSets::of(&[set(4); MAX_STRENGTH_SETS]);
        assert_eq!(eight.bits() as usize, MAX_CDEF_BITS);
    }

    /// The coded units of `grid` as the block layer records them: every
    /// 4x4 cell that is not `skip`.
    fn map_of(grid: &ModeInfoGrid) -> CdefMap {
        let mut map = CdefMap::default();
        map.start_frame(grid.mi_cols, grid.mi_rows);
        for row in 0..grid.mi_rows {
            for (col, cell) in grid.row(row).iter().enumerate() {
                if !cell.skip {
                    map.coded_block::<u8>((col, row), (1, 1));
                }
            }
        }
        map
    }

    /// [`apply_selected`] with fresh buffers.
    fn apply_selected_fresh(
        recon: &mut Picture,
        grid: &ModeInfoGrid,
        params: CdefParams,
        selected: &[bool],
    ) {
        let mut map = map_of(grid);
        apply_selected(
            &Dsp::new(),
            recon,
            &mut map,
            params,
            selected,
            &mut CdefScratch::default(),
        );
    }
    use nc_common::BitWriter;

    fn choose_fresh(
        source: &Picture,
        recon: &mut Picture,
        map: &mut CdefMap,
        params: CdefParams,
        row_step: usize,
    ) -> Vec<bool> {
        choose_superblocks(
            &Dsp::new(),
            &mut SourceFetch::whole(nc_common::Source::from(source)),
            recon,
            map,
            params,
            row_step,
            &mut CdefScratch::default(),
        )
        .selected
    }

    fn same_pixels(a: &Picture, b: &Picture) {
        for plane in PlaneIndex::ALL {
            assert!(
                a.plane(plane)
                    .view()
                    .rows()
                    .zip(b.plane(plane).view().rows())
                    .all(|(left, right)| left == right)
            );
        }
    }

    #[test]
    fn reusable_workspace_matches_fresh_inputs_across_frames_sizes_and_modes() {
        let mut reused = CdefSource::new();
        let mut band_scratch = CdefScratch::default();
        for (frame, (width, height)) in [(72, 72), (72, 72), (128, 64), (8, 8), (64, 128), (72, 72)]
            .into_iter()
            .enumerate()
        {
            let mut recon = Picture::new(width, height, 0).unwrap();
            for plane in PlaneIndex::ALL {
                let mut view = recon.plane_mut(plane).view_mut();
                for y in 0..view.height() {
                    for (x, value) in view.row_mut(y).iter_mut().enumerate() {
                        *value = (x * 17 + y * 31 + frame * 47 + plane as usize * 59) as u8;
                    }
                }
            }
            let mut source = recon.clone();
            for value in source.plane_mut(PlaneIndex::Y).view_mut().row_mut(0) {
                *value = value.wrapping_add(7);
            }
            let grid = ModeInfoGrid::new(width / 4, height / 4);
            let params = CdefParams {
                damping_minus_3: 2,
                y_pri: 5,
                y_sec: 1,
                uv_pri: 3,
                uv_sec: 2,
            };
            let mut actual = recon.clone();
            let mut expected = recon.clone();
            apply_with_source(
                &Dsp::new(),
                &mut actual,
                &map_of(&grid),
                params,
                None,
                &mut reused,
            );
            apply(&mut expected, &map_of(&grid), params, None);
            same_pixels(&actual, &expected);
            assert_eq!((reused.width(), reused.height()), (width / 2, height / 2));
            let found = choose_luma(
                &Dsp::new(),
                &mut SourceFetch::whole(nc_common::Source::from(&source)),
                &recon,
                &map_of(&grid),
                params,
                (5, 1),
                4,
                &mut reused,
            );
            let fresh = choose_luma(
                &Dsp::new(),
                &mut SourceFetch::whole(nc_common::Source::from(&source)),
                &recon,
                &map_of(&grid),
                params,
                (5, 1),
                4,
                &mut CdefSource::new(),
            );
            assert_eq!(found.strength, fresh.strength);
            assert_eq!(found.filtered, fresh.filtered);
            let mut actual = recon.clone();
            let mut expected = recon.clone();
            let selected = choose_superblocks(
                &Dsp::new(),
                &mut SourceFetch::whole(nc_common::Source::from(&source)),
                &mut actual,
                &mut map_of(&grid),
                params,
                3,
                &mut band_scratch,
            )
            .selected;
            let selected_fresh = choose_superblocks(
                &Dsp::new(),
                &mut SourceFetch::whole(nc_common::Source::from(&source)),
                &mut expected,
                &mut map_of(&grid),
                params,
                3,
                &mut CdefScratch::default(),
            )
            .selected;
            assert_eq!(selected, selected_fresh);
            same_pixels(&actual, &expected);
            let mut actual = recon.clone();
            let mut expected = recon.clone();
            apply_selected(
                &Dsp::new(),
                &mut actual,
                &mut map_of(&grid),
                params,
                &selected,
                &mut band_scratch,
            );
            apply_selected_fresh(&mut expected, &grid, params, &selected);
            same_pixels(&actual, &expected);
        }
    }

    fn hierarchical_variance_oracle(luma: &PlaneView<'_>) -> u32 {
        let mut total = 0_u64;
        let mut count = 0;
        for top in (0..luma.height()).step_by(64) {
            for left in (0..luma.width()).step_by(64) {
                let mut means = [0_u64; 64];
                let mut squares = [0_u64; 64];
                for by in 0..8 {
                    for bx in 0..8 {
                        let index = by * 8 + bx;
                        for dy in (0..8).step_by(2) {
                            let row = luma.row((top + by * 8 + dy).min(luma.height() - 1));
                            for dx in 0..8 {
                                let value =
                                    u64::from(row[(left + bx * 8 + dx).min(luma.width() - 1)]);
                                means[index] += value;
                                squares[index] += value * value;
                            }
                        }
                        means[index] <<= 3;
                        squares[index] <<= 11;
                    }
                }
                for side in [8, 4, 2] {
                    for y in 0..side / 2 {
                        for x in 0..side / 2 {
                            let indices = [
                                y * 2 * side + x * 2,
                                y * 2 * side + x * 2 + 1,
                                (y * 2 + 1) * side + x * 2,
                                (y * 2 + 1) * side + x * 2 + 1,
                            ];
                            means[y * side / 2 + x] =
                                indices.iter().map(|&i| means[i]).sum::<u64>() >> 2;
                            squares[y * side / 2 + x] =
                                indices.iter().map(|&i| squares[i]).sum::<u64>() >> 2;
                        }
                    }
                }
                total += (squares[0] - means[0] * means[0]) >> 16;
                count += 1;
            }
        }
        (total / count) as u32
    }

    /// [`picture_variance`] of a picture whose luma is `luma`.
    fn variance_of(luma: &PlaneView<'_>) -> u32 {
        let mut picture = Picture::new(luma.width(), luma.height(), 0).unwrap();
        picture.plane_mut(PlaneIndex::Y).view_mut().copy_from(luma);
        let source = nc_common::Source::from(&picture);
        picture_variance(&Dsp::new(), &mut SourceFetch::whole(source))
    }

    #[test]
    fn quadrant_variance_equals_fixed_point_hierarchy() {
        for (width, height) in [(8, 8), (64, 64), (72, 72), (200, 120), (128, 192)] {
            for seed in 0..8_u32 {
                let mut state = seed + 1;
                let pixels: Vec<u8> = (0..width * height)
                    .map(|_| {
                        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        ((state >> 24) % (32 + seed * 31).min(256)) as u8
                    })
                    .collect();
                let view = PlaneView::new(&pixels, width, width, height).unwrap();
                assert_eq!(
                    variance_of(&view),
                    hierarchical_variance_oracle(&view),
                    "{width}x{height}, seed{seed}"
                );
            }
        }
    }

    #[test]
    fn reference_variance_scale_and_classification_boundary() {
        for (amplitude, expected) in [(37, 342), (38, 361)] {
            let pixels: Vec<u8> = (0..4096)
                .map(|i| if i % 2 == 0 { 0 } else { amplitude })
                .collect();
            let view = PlaneView::new(&pixels, 64, 64, 64).unwrap();
            assert_eq!(variance_of(&view), expected);
        }
        let edge: Vec<u8> = (0..72 * 72)
            .map(|i| if i % 72 % 2 == 0 { 0 } else { 40 })
            .collect();
        assert_eq!(
            variance_of(&PlaneView::new(&edge, 72, 72, 72).unwrap()),
            246
        );
    }

    #[test]
    fn strength_table_has_exact_legacy_and_two_set_syntax() {
        let params = CdefParams {
            damping_minus_3: 2,
            y_pri: 1,
            y_sec: 2,
            uv_pri: 3,
            uv_sec: 1,
        };
        let mut one = BitWriter::new();
        CdefStrengthSets::one(params).write(&mut one);
        assert_eq!(one.into_bytes(), [0x81, 0x8d]);
        let mut two = BitWriter::new();
        CdefStrengthSets::of(&[
            params,
            CdefParams {
                y_pri: 0,
                y_sec: 0,
                ..params
            },
        ])
        .write(&mut two);
        two.byte_align_zero();
        assert_eq!(two.into_bytes(), [0x91, 0x8d, 0x00, 0xd0]);
    }

    #[test]
    fn sparse_selection_matches_dense_sse_for_every_sampling_stride() {
        let (width, height) = (200, 120);
        let mut recon = Picture::new(width, height, 0).unwrap();
        let mut source = recon.clone();
        for y in 0..height {
            for x in 0..width {
                let value = (80 + (x * 3 + y * 7 + (x ^ y) % 5) % 80) as u8;
                recon.plane_mut(PlaneIndex::Y).view_mut().row_mut(y)[x] = value;
                let noise = ((x * 13 + y * 19) % 11) as i32 - 5;
                source.plane_mut(PlaneIndex::Y).view_mut().row_mut(y)[x] =
                    (i32::from(value) + noise).clamp(0, 255) as u8;
            }
        }
        let mut grid = ModeInfoGrid::new(width / 4, height / 4);
        for row in 0..grid.mi_rows {
            for col in 0..grid.mi_cols {
                if (row / 2 + col / 2).is_multiple_of(5) {
                    grid.fill(
                        row,
                        col,
                        ModeInfo {
                            skip: true,
                            ..ModeInfo::default()
                        },
                    );
                }
            }
        }
        let params = CdefParams {
            damping_minus_3: 1,
            y_pri: 8,
            y_sec: 2,
            uv_pri: 0,
            uv_sec: 0,
        };
        let mut model = recon.clone();
        apply(&mut model, &map_of(&grid), params, None);
        let original = source.plane(PlaneIndex::Y).view();
        let unfiltered = recon.plane(PlaneIndex::Y).view();
        let filtered: Vec<u8> = model
            .plane(PlaneIndex::Y)
            .view()
            .rows()
            .flatten()
            .copied()
            .collect();
        let mut map = map_of(&grid);
        for row_step in 1..=8 {
            let sparse = choose_superblocks(
                &Dsp::new(),
                &mut SourceFetch::whole(nc_common::Source::from(&source)),
                &mut recon.clone(),
                &mut map,
                params,
                row_step,
                &mut CdefScratch::default(),
            )
            .selected;
            let mut dense = Vec::new();
            for top in (0..height).step_by(FILTER_BLOCK_SIZE) {
                for left in (0..width).step_by(FILTER_BLOCK_SIZE) {
                    let mut improvement = 0_i64;
                    for y in (top..(top + FILTER_BLOCK_SIZE).min(height)).step_by(row_step) {
                        for x in left..(left + FILTER_BLOCK_SIZE).min(width) {
                            let value = i32::from(original.row(y)[x]);
                            let off = value - i32::from(unfiltered.row(y)[x]);
                            let model = value - i32::from(filtered[y * width + x]);
                            improvement += i64::from(off * off - model * model);
                        }
                    }
                    dense.push(improvement > 0);
                }
            }
            assert_eq!(sparse, dense, "row stride{row_step}");
        }
    }

    #[test]
    fn local_choices_equal_independent_full_frame_filters_including_edges() {
        for (width, height, row_step) in [(192, 128, 1), (200, 120, 4), (200, 120, 8)] {
            let mut recon = Picture::new(width, height, 0).unwrap();
            for plane in PlaneIndex::ALL {
                let mut out = recon.plane_mut(plane).view_mut();
                for y in 0..out.height() {
                    for (x, value) in out.row_mut(y).iter_mut().enumerate() {
                        *value = (80 + (x * 3 + y * 7 + (x ^ y) % 5) % 80) as u8;
                    }
                }
            }
            let grid = ModeInfoGrid::new(width / 4, height / 4);
            let params = CdefParams {
                damping_minus_3: 1,
                y_pri: 8,
                y_sec: 2,
                uv_pri: 3,
                uv_sec: 1,
            };
            let mut model = recon.clone();
            apply(&mut model, &map_of(&grid), params, None);
            let mut off = recon.clone();
            apply(
                &mut off,
                &map_of(&grid),
                CdefParams {
                    y_pri: 0,
                    y_sec: 0,
                    ..params
                },
                None,
            );
            let mut source = off.clone();
            for y in 0..height {
                for x in 0..width {
                    if (x / FILTER_BLOCK_SIZE + y / FILTER_BLOCK_SIZE).is_multiple_of(2) {
                        source.plane_mut(PlaneIndex::Y).view_mut().row_mut(y)[x] =
                            model.plane(PlaneIndex::Y).view().row(y)[x];
                    }
                }
            }
            let mut actual = recon.clone();
            let selected = choose_fresh(&source, &mut actual, &mut map_of(&grid), params, row_step);
            let mut cached = recon.clone();
            apply_selected_fresh(&mut cached, &grid, params, &selected);
            same_pixels(&cached, &actual);
            assert!(selected.iter().any(|&choice| choice));
            assert!(selected.iter().any(|&choice| !choice));
            let columns = width.div_ceil(FILTER_BLOCK_SIZE);
            for plane in PlaneIndex::ALL {
                let out = actual.plane(plane).view();
                for y in 0..out.height() {
                    for (x, &value) in out.row(y).iter().enumerate() {
                        let model_chosen = plane != PlaneIndex::Y
                            || selected[y / FILTER_BLOCK_SIZE * columns + x / FILTER_BLOCK_SIZE];
                        let expected = if model_chosen { &model } else { &off };
                        assert_eq!(value, expected.plane(plane).view().row(y)[x]);
                    }
                }
            }
            let mut skipped = grid;
            for row in 0..skipped.mi_rows {
                for col in 0..skipped.mi_cols {
                    skipped.fill(
                        row,
                        col,
                        ModeInfo {
                            skip: true,
                            ..ModeInfo::default()
                        },
                    );
                }
            }
            let mut all_skipped = recon.clone();
            assert!(
                choose_fresh(
                    &source,
                    &mut all_skipped,
                    &mut map_of(&skipped),
                    params,
                    row_step
                )
                .iter()
                .all(|&v| !v)
            );
            for plane in PlaneIndex::ALL {
                for (a, b) in all_skipped
                    .plane(plane)
                    .view()
                    .rows()
                    .zip(recon.plane(plane).view().rows())
                {
                    assert_eq!(a, b);
                }
            }
        }
    }
}
