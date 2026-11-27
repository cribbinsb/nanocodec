//! VP9 coefficient tokens for every transform size: scan orders, band and
//! neighbour contexts, default probability models and the Pareto tail
//! (VP9 §9.3; libvpx `vp9_detokenize.c` / `vp9_tokenize.c`, BSD-3-Clause,
//! see `THIRD_PARTY.md`).
//!
//! Levels are passed in raster order; the caller supplies the entropy
//! context (0..=2 nonzero neighbours). The encoder dequantizes; the
//! decoder's [`read`] dequantizes as it reads, as libvpx does.

use nc_dsp::{Av1Coefficient, Dsp};

use crate::bool_coder::{BitSink, BoolReader};
use crate::probs::{BandCounts, Counts, EOB_MODEL_TOKEN, FrameContext};
use crate::recorder::{TileRecorder, coef_model, coef_slot};
use crate::tables::{self, BandProbs};
use crate::transform::{TxSize, TxType};

/// Largest magnitude the 8-bit `CATEGORY6` token can carry.
pub(crate) const MAX_LEVEL: i32 = 16_450;

// Leaves represent 2, 3, 4, and categories 1..6, respectively.
const TAIL_TREE: [[i8; 2]; 8] = [
    [1, 3],
    [-1, 2],
    [-2, -3],
    [4, 5],
    [-4, -5],
    [6, 7],
    [-6, -7],
    [-8, -9],
];
const TAIL_CODES: [(u8, u32); 9] = [
    (0, 2),
    (2, 3),
    (3, 3),
    (4, 3),
    (5, 3),
    (12, 4),
    (13, 4),
    (14, 4),
    (15, 4),
];
const BASE: [i32; 9] = [2, 3, 4, 5, 7, 11, 19, 35, 67];
const EXTRA: [&[u8]; 9] = [
    &[],
    &[],
    &[],
    &[159],
    &[165, 145],
    &[173, 148, 140],
    &[176, 155, 140, 135],
    &[180, 157, 141, 134, 130],
    &tables::CATEGORY6,
];

/// The extra-bit probabilities of each token category at one bit depth.
pub(crate) type Categories = [&'static [u8]; 9];

/// [`EXTRA`] with category 6 as 10-bit streams code it: 16 extra bits.
const EXTRA_10: Categories = {
    let mut extra = EXTRA;
    extra[8] = tables::CATEGORY6_HIGH12.split_at(2).1;
    extra
};

/// [`EXTRA`] with category 6 as 12-bit streams code it: 18 extra bits.
const EXTRA_12: Categories = {
    let mut extra = EXTRA;
    extra[8] = &tables::CATEGORY6_HIGH12;
    extra
};

/// The token categories of `depth` (`cat6_prob` and `cat6_bits` of
/// `decode_coefs`: category 6 carries `14 + BitDepth − 8` extra bits).
pub(crate) fn categories(depth: nc_common::BitDepth) -> &'static Categories {
    match depth.bits() {
        10 => &EXTRA_10,
        12 => &EXTRA_12,
        _ => &EXTRA,
    }
}

/// Plane type of the probability model (`PLANE_TYPES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlaneType {
    Y = 0,
    Uv = 1,
}

/// One transform block's scan and neighbour lists, and its end-of-block
/// table ([`nc_dsp::eob_table`]: each raster position's scan index plus one).
struct ScanOrder {
    scan: &'static [u16],
    neighbors: &'static [u16],
    eob: &'static [u16],
}

/// The scan index of every raster position of `scan`.
const fn inverted<const N: usize>(scan: &[u16; N]) -> [u16; N] {
    let mut inverse = [0; N];
    let mut c = 0;
    while c < N {
        inverse[scan[c] as usize] = c as u16;
        c += 1;
    }
    inverse
}

const DEFAULT_SCAN_4X4_INVERSE: [u16; 16] = inverted(&tables::DEFAULT_SCAN_4X4);
const ROW_SCAN_4X4_INVERSE: [u16; 16] = inverted(&tables::ROW_SCAN_4X4);
const COL_SCAN_4X4_INVERSE: [u16; 16] = inverted(&tables::COL_SCAN_4X4);
const DEFAULT_SCAN_8X8_INVERSE: [u16; 64] = inverted(&tables::DEFAULT_SCAN_8X8);
const ROW_SCAN_8X8_INVERSE: [u16; 64] = inverted(&tables::ROW_SCAN_8X8);
const COL_SCAN_8X8_INVERSE: [u16; 64] = inverted(&tables::COL_SCAN_8X8);
const DEFAULT_SCAN_16X16_INVERSE: [u16; 256] = inverted(&tables::DEFAULT_SCAN_16X16);
const ROW_SCAN_16X16_INVERSE: [u16; 256] = inverted(&tables::ROW_SCAN_16X16);
const COL_SCAN_16X16_INVERSE: [u16; 256] = inverted(&tables::COL_SCAN_16X16);
const DEFAULT_SCAN_32X32_INVERSE: [u16; 1024] = inverted(&tables::DEFAULT_SCAN_32X32);

const DEFAULT_SCAN_4X4_EOB: [u16; 16] = nc_dsp::eob_table(&tables::DEFAULT_SCAN_4X4);
const ROW_SCAN_4X4_EOB: [u16; 16] = nc_dsp::eob_table(&tables::ROW_SCAN_4X4);
const COL_SCAN_4X4_EOB: [u16; 16] = nc_dsp::eob_table(&tables::COL_SCAN_4X4);
const DEFAULT_SCAN_8X8_EOB: [u16; 64] = nc_dsp::eob_table(&tables::DEFAULT_SCAN_8X8);
const ROW_SCAN_8X8_EOB: [u16; 64] = nc_dsp::eob_table(&tables::ROW_SCAN_8X8);
const COL_SCAN_8X8_EOB: [u16; 64] = nc_dsp::eob_table(&tables::COL_SCAN_8X8);
const DEFAULT_SCAN_16X16_EOB: [u16; 256] = nc_dsp::eob_table(&tables::DEFAULT_SCAN_16X16);
const ROW_SCAN_16X16_EOB: [u16; 256] = nc_dsp::eob_table(&tables::ROW_SCAN_16X16);
const COL_SCAN_16X16_EOB: [u16; 256] = nc_dsp::eob_table(&tables::COL_SCAN_16X16);
const DEFAULT_SCAN_32X32_EOB: [u16; 1024] = nc_dsp::eob_table(&tables::DEFAULT_SCAN_32X32);

impl ScanOrder {
    /// The end of block of raster-order `levels`: one past the scan index
    /// of the last nonzero level (the shared kernel, `Dsp::last_nonzero_wide`).
    fn end_of_block(&self, dsp: &Dsp, levels: &[i32]) -> usize {
        dsp.last_nonzero_wide(&levels[..self.eob.len()], self.eob)
    }
}

/// The end of block of raster-order `levels` of a `tx` transform of type
/// `ty`: one past the scan index of the last nonzero level. Callers find
/// it once per coded block and pass it to [`cost`] and [`write`]: the
/// search was about 3% of VP9 Default's instructions while each of them
/// repeated it.
pub(crate) fn end_of_block(dsp: &Dsp, levels: &[i32], tx: TxSize, ty: TxType) -> usize {
    scan_order(tx, ty).end_of_block(dsp, levels)
}

/// `vp9_scan_orders[tx][tx_type]`: row scan for vertical ADST, column scan
/// for horizontal ADST, otherwise (and always at 32x32) the default scan.
fn scan_order(tx: TxSize, ty: TxType) -> ScanOrder {
    use tables::{
        COL_SCAN_4X4, COL_SCAN_4X4_NEIGHBORS, COL_SCAN_8X8, COL_SCAN_8X8_NEIGHBORS, COL_SCAN_16X16,
        COL_SCAN_16X16_NEIGHBORS, DEFAULT_SCAN_4X4, DEFAULT_SCAN_4X4_NEIGHBORS, DEFAULT_SCAN_8X8,
        DEFAULT_SCAN_8X8_NEIGHBORS, DEFAULT_SCAN_16X16, DEFAULT_SCAN_16X16_NEIGHBORS,
        DEFAULT_SCAN_32X32, DEFAULT_SCAN_32X32_NEIGHBORS, ROW_SCAN_4X4, ROW_SCAN_4X4_NEIGHBORS,
        ROW_SCAN_8X8, ROW_SCAN_8X8_NEIGHBORS, ROW_SCAN_16X16, ROW_SCAN_16X16_NEIGHBORS,
    };
    let (scan, neighbors, eob): (&'static [u16], &'static [u16], &'static [u16]) = match (tx, ty) {
        (TxSize::Tx4, TxType::AdstDct) => {
            (&ROW_SCAN_4X4, &ROW_SCAN_4X4_NEIGHBORS, &ROW_SCAN_4X4_EOB)
        }
        (TxSize::Tx4, TxType::DctAdst) => {
            (&COL_SCAN_4X4, &COL_SCAN_4X4_NEIGHBORS, &COL_SCAN_4X4_EOB)
        }
        (TxSize::Tx4, _) => (
            &DEFAULT_SCAN_4X4,
            &DEFAULT_SCAN_4X4_NEIGHBORS,
            &DEFAULT_SCAN_4X4_EOB,
        ),
        (TxSize::Tx8, TxType::AdstDct) => {
            (&ROW_SCAN_8X8, &ROW_SCAN_8X8_NEIGHBORS, &ROW_SCAN_8X8_EOB)
        }
        (TxSize::Tx8, TxType::DctAdst) => {
            (&COL_SCAN_8X8, &COL_SCAN_8X8_NEIGHBORS, &COL_SCAN_8X8_EOB)
        }
        (TxSize::Tx8, _) => (
            &DEFAULT_SCAN_8X8,
            &DEFAULT_SCAN_8X8_NEIGHBORS,
            &DEFAULT_SCAN_8X8_EOB,
        ),
        (TxSize::Tx16, TxType::AdstDct) => (
            &ROW_SCAN_16X16,
            &ROW_SCAN_16X16_NEIGHBORS,
            &ROW_SCAN_16X16_EOB,
        ),
        (TxSize::Tx16, TxType::DctAdst) => (
            &COL_SCAN_16X16,
            &COL_SCAN_16X16_NEIGHBORS,
            &COL_SCAN_16X16_EOB,
        ),
        (TxSize::Tx16, _) => (
            &DEFAULT_SCAN_16X16,
            &DEFAULT_SCAN_16X16_NEIGHBORS,
            &DEFAULT_SCAN_16X16_EOB,
        ),
        (TxSize::Tx32, _) => (
            &DEFAULT_SCAN_32X32,
            &DEFAULT_SCAN_32X32_NEIGHBORS,
            &DEFAULT_SCAN_32X32_EOB,
        ),
    };
    ScanOrder {
        scan,
        neighbors,
        eob,
    }
}

#[inline]
fn band(tx: TxSize, c: usize) -> usize {
    usize::from(if tx == TxSize::Tx4 {
        tables::BANDS_4X4[c]
    } else {
        tables::BANDS_8X8_PLUS[c]
    })
}

/// `vp9_pt_energy_class` of a token magnitude.
#[inline]
fn energy(magnitude: i32) -> u8 {
    match magnitude {
        0 => 0,
        1 => 1,
        2 => 2,
        3..=4 => 3,
        5..=10 => 4,
        _ => 5,
    }
}

/// Context of scan position `c` from its two already-coded neighbours.
#[inline]
fn context(cache: &[u8], c: usize, initial: usize, neighbors: &[u16]) -> usize {
    if c == 0 {
        initial
    } else {
        let a = cache[usize::from(neighbors[2 * c])];
        let b = cache[usize::from(neighbors[2 * c + 1])];
        usize::from((1 + a + b) >> 1)
    }
}

/// The probability model of one transform block.
#[derive(Clone, Copy)]
pub(crate) struct Model {
    pub tx: TxSize,
    pub ty: TxType,
    pub plane: PlaneType,
    pub inter: bool,
}

impl Model {
    /// The model of a `tx` / `ty` transform block of `plane`.
    pub(crate) fn of(plane: nc_common::PlaneIndex, tx: TxSize, ty: TxType, inter: bool) -> Self {
        let plane = if plane == nc_common::PlaneIndex::Y {
            PlaneType::Y
        } else {
            PlaneType::Uv
        };
        Self {
            tx,
            ty,
            plane,
            inter,
        }
    }
}

/// The frame's band/context probabilities for one model, and its counts.
pub(crate) struct Coder<'a> {
    pub probs: &'a BandProbs,
    pub counts: &'a mut BandCounts,
}

impl<'a> Coder<'a> {
    /// The model's probabilities and counts within the frame's.
    pub(crate) fn new(model: Model, context: &'a FrameContext, counts: &'a mut Counts) -> Self {
        let (t, p, r) = (
            model.tx as usize,
            model.plane as usize,
            usize::from(model.inter),
        );
        Self {
            probs: &context.coef[t][p][r],
            counts: &mut counts.coef[t][p][r],
        }
    }
}

/// Emit a magnitude above one: its Pareto tail bits (each with the tail
/// node it codes, `Some(0..PARETO_NODES)`; their probabilities follow the
/// pivot) and its category's extra bits (`None`: fixed probabilities).
#[inline]
fn write_magnitude(emit: &mut impl FnMut(bool, u8, Option<usize>), value: i32, pivot: u8) {
    let token = if value <= 4 {
        (value - 2) as usize
    } else if value < 11 {
        if value < 7 { 3 } else { 4 }
    } else if value < 35 {
        if value < 19 { 5 } else { 6 }
    } else if value < 67 {
        7
    } else {
        8
    };
    let (code, length) = TAIL_CODES[token];
    let probs = &tables::PARETO[usize::from(pivot) - 1];
    let mut node = 0;
    for shift in (0..length).rev() {
        let bit = (code >> shift) & 1 != 0;
        emit(bit, probs[node], Some(node));
        let child = TAIL_TREE[node][usize::from(bit)];
        if child < 0 {
            break;
        }
        node = child as usize;
    }
    let offset = value - BASE[token];
    for (i, &probability) in EXTRA[token].iter().enumerate() {
        emit(
            (offset >> (EXTRA[token].len() - 1 - i)) & 1 != 0,
            probability,
            None,
        );
    }
}

/// Read the Pareto tail and its energy class with libvpx's direct
/// branches. The same branch that picks a magnitude range gives the class
/// for the next coefficients, including for high-depth category 6.
#[inline]
fn read_magnitude(reader: &mut BoolReader<'_>, pivot: u8, categories: &Categories) -> (i32, u8) {
    let probs = &tables::PARETO[usize::from(pivot) - 1];
    if !reader.read(probs[0]) {
        return if reader.read(probs[1]) {
            (3 + i32::from(reader.read(probs[2])), 3)
        } else {
            (2, 2)
        };
    }

    let (category, energy) = if !reader.read(probs[3]) {
        (3 + usize::from(reader.read(probs[4])), 4)
    } else if !reader.read(probs[5]) {
        (5 + usize::from(reader.read(probs[6])), 5)
    } else {
        (7 + usize::from(reader.read(probs[7])), 5)
    };
    let mut offset = 0;
    for &probability in categories[category] {
        offset = (offset << 1) | i32::from(reader.read(probability));
    }
    (BASE[category] + offset, energy)
}

/// Emit the token bits of raster-order `levels`, whose end of block is
/// `eob` ([`end_of_block`]), with neighbour context `initial`, counting
/// them when `counts` is given.
#[inline]
fn emit_tokens(
    levels: &[i32],
    eob: usize,
    model: Model,
    probs: &BandProbs,
    counts: Option<&mut BandCounts>,
    initial: usize,
    emit: &mut impl FnMut(bool, u8, Option<Node>),
) {
    // As in read_tokens, an all-zero block codes only the DC EOB
    // branch. The scan and cache are needed only after that branch.
    if eob == 0 {
        if let Some(counts) = counts {
            let count = &mut counts[0][initial];
            count.eob_branch += 1;
            count.tokens[EOB_MODEL_TOKEN] += 1;
        }
        emit(
            false,
            probs[0][initial][0],
            Some(Node {
                band: 0,
                ctx: initial,
                index: 0,
            }),
        );
        return;
    }
    // The token cache is sized to the transform: rate estimation calls this
    // for every candidate, and zeroing a 32x32 cache for every 4x4 block
    // was most of its cost in WASM profiles.
    match model.tx {
        TxSize::Tx4 => emit_tokens_sized::<16>(levels, eob, model, probs, counts, initial, emit),
        TxSize::Tx8 => emit_tokens_sized::<64>(levels, eob, model, probs, counts, initial, emit),
        TxSize::Tx16 => emit_tokens_sized::<256>(levels, eob, model, probs, counts, initial, emit),
        TxSize::Tx32 => emit_tokens_sized::<1024>(levels, eob, model, probs, counts, initial, emit),
    }
}

/// One past the last nonzero level of `levels` in `order`'s scan (0: none).
fn scanned_eob(levels: &[i32], order: &ScanOrder) -> usize {
    order
        .scan
        .iter()
        .rposition(|&p| levels[usize::from(p)] != 0)
        .map_or(0, |c| c + 1)
}

/// [`emit_tokens`] with a token cache of `AREA` (the transform's area).
#[inline]
fn emit_tokens_sized<const AREA: usize>(
    levels: &[i32],
    eob: usize,
    model: Model,
    probs: &BandProbs,
    mut counts: Option<&mut BandCounts>,
    initial: usize,
    emit: &mut impl FnMut(bool, u8, Option<Node>),
) {
    debug_assert_eq!(model.tx.area(), AREA);
    let order = scan_order(model.tx, model.ty);
    debug_assert_eq!(eob, scanned_eob(levels, &order));
    let bands: &[u8] = if AREA == 16 {
        &tables::BANDS_4X4
    } else {
        &tables::BANDS_8X8_PLUS
    };
    let mut cache = [0u8; AREA];
    let mut needs_eob = true;
    for (c, &position) in order.scan[..eob].iter().enumerate() {
        let b = usize::from(bands[c]);
        let ctx = context(&cache, c, initial, order.neighbors);
        let probs = &probs[b][ctx];
        let mut count = counts.as_deref_mut().map(|counts| &mut counts[b][ctx]);
        if needs_eob {
            if let Some(count) = count.as_deref_mut() {
                count.eob_branch += 1;
            }
            emit(
                true,
                probs[0],
                Some(Node {
                    band: b,
                    ctx,
                    index: 0,
                }),
            );
        }
        let value = levels[usize::from(position)];
        let magnitude = value.abs();
        debug_assert!(magnitude <= MAX_LEVEL);
        if let Some(count) = count {
            count.tokens[magnitude.min(2) as usize] += 1;
        }
        emit(
            magnitude != 0,
            probs[1],
            Some(Node {
                band: b,
                ctx,
                index: 1,
            }),
        );
        needs_eob = magnitude != 0;
        if magnitude != 0 {
            emit(
                magnitude > 1,
                probs[2],
                Some(Node {
                    band: b,
                    ctx,
                    index: PIVOT_NODE,
                }),
            );
            if magnitude > 1 {
                write_magnitude(
                    &mut |bit, prob, tail| {
                        emit(
                            bit,
                            prob,
                            tail.map(|k| Node {
                                band: b,
                                ctx,
                                index: FIRST_TAIL_NODE + k,
                            }),
                        );
                    },
                    magnitude,
                    probs[2],
                );
            }
            emit(value < 0, 128, None);
            cache[usize::from(position)] = energy(magnitude);
        }
    }
    if eob < AREA {
        debug_assert!(needs_eob);
        let b = usize::from(bands[eob]);
        let ctx = context(&cache, eob, initial, order.neighbors);
        if let Some(counts) = counts {
            let count = &mut counts[b][ctx];
            count.eob_branch += 1;
            count.tokens[EOB_MODEL_TOKEN] += 1;
        }
        emit(
            false,
            probs[b][ctx][0],
            Some(Node {
                band: b,
                ctx,
                index: 0,
            }),
        );
    }
}

/// A decision of one band/context model: its nodes 0 and 1, the pivot
/// node ([`PIVOT_NODE`]) and the Pareto tail nodes the pivot sets
/// (`FIRST_TAIL_NODE + k`), all of whose probabilities forward updates
/// may change.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Node {
    pub band: usize,
    pub ctx: usize,
    pub index: usize,
}

/// Node 2 of a model: "one" or more; it also selects the Pareto tail.
pub(crate) const PIVOT_NODE: usize = 2;
/// [`Node::index`] of tail node 0 (`tables::PARETO`'s first column).
pub(crate) const FIRST_TAIL_NODE: usize = 3;

/// Write (into the tile recorder) and count raster-order `levels`, whose
/// end of block is `eob` ([`end_of_block`]), with neighbour context
/// `initial`.
pub(crate) fn write(
    recorder: &mut TileRecorder,
    (levels, eob): (&[i32], usize),
    model: Model,
    coder: &mut Coder<'_>,
    initial: usize,
) {
    let (plane, reference) = (model.plane as usize, usize::from(model.inter));
    emit_tokens(
        levels,
        eob,
        model,
        coder.probs,
        Some(coder.counts),
        initial,
        &mut |bit, prob, node| match node {
            Some(n) if n.index < PIVOT_NODE => recorder.write_coef(
                bit,
                prob,
                coef_slot(model.tx, plane, reference, n.band, n.ctx, n.index),
            ),
            Some(n) => recorder.write_pivot(
                bit,
                prob,
                coef_model(model.tx, plane, reference, n.band, n.ctx),
                n.index - PIVOT_NODE,
            ),
            None => recorder.write(bit, prob),
        },
    );
}

/// The shared rate-aware trimming (`nc_encoder::trim_levels`) of a block's
/// `levels` (raster) from its `coefficients`, at `lambda` (sample SSE per
/// bit), with distortion in coefficient units as the trellis prices it
/// (`trellis::TrellisQuantizer::quantize`). Returns the new end of block.
pub(crate) fn rate_trim(
    dsp: &Dsp,
    trim: &nc_encoder::RateTrim,
    (levels, coefficients): (&mut [i32], &[i16]),
    (tx, ty): (TxSize, TxType),
    steps: crate::transform::Steps,
    lambda: f64,
) -> usize {
    let order = scan_order(tx, ty);
    let eob = order.end_of_block(dsp, levels);
    let shift = tx.dequant_shift();
    // Coefficients are 8x orthonormal (32x32: 4x, as the trellis's).
    let scale_log2 = if tx == TxSize::Tx32 { 2 } else { 3 };
    let to_sse = 1.0 / f64::from(1_u32 << (2 * scale_log2));
    nc_encoder::trim_levels(trim, levels, order.scan, eob, lambda, |p, magnitude| {
        let dequantized = (i64::from(magnitude) * i64::from(steps.step(p))) >> shift;
        nc_encoder::dequantized_removal_sse(
            i64::from(coefficients[p].unsigned_abs()),
            dequantized,
            to_sse,
        )
    })
}

/// Drop trailing ±1 levels of raster-order `levels` that stand at least
/// `min_gap` scan positions after the previous nonzero level, from the end
/// backwards (SVT-AV1 `shave_coeff`, as HEVC's `shave_isolated_ones`: an
/// isolated high-frequency ±1 pays its end-of-block placement and zero
/// tokens for almost no distortion; it is mostly noise). The first nonzero
/// level is always kept. Returns the end of the remaining scan.
pub(crate) fn shave_isolated_ones(
    dsp: &Dsp,
    levels: &mut [i32],
    tx: TxSize,
    ty: TxType,
    min_gap: usize,
) -> usize {
    let order = scan_order(tx, ty);
    nc_encoder::shave_isolated_ones(levels, order.scan, min_gap, |levels, end| {
        // Find the tail with the shared SIMD scan. Then walk backwards
        // through the prefix once, without clearing and rescanning it.
        if end == order.scan.len() {
            return order.end_of_block(dsp, levels).checked_sub(1);
        }
        order.scan[..end]
            .iter()
            .rposition(|&position| levels[usize::from(position)] != 0)
    })
}

/// Estimated bits of coding `levels`, whose end of block is `eob` (as
/// [`write`], without counting).
pub(crate) fn cost(
    (levels, eob): (&[i32], usize),
    model: Model,
    probs: &BandProbs,
    initial: usize,
) -> f32 {
    if eob == 0 {
        return crate::tree::bit_cost(false, probs[0][initial][0]);
    }
    match model.tx {
        TxSize::Tx4 => cost_sized::<16>(levels, eob, model, probs, initial),
        TxSize::Tx8 => cost_sized::<64>(levels, eob, model, probs, initial),
        TxSize::Tx16 => cost_sized::<256>(levels, eob, model, probs, initial),
        TxSize::Tx32 => cost_sized::<1024>(levels, eob, model, probs, initial),
    }
}

/// [`cost`] with a token cache of `AREA`, avoiding closure/Node/counts overhead
/// and peeling DC (`c == 0`) out of the neighbour-context loop.
fn cost_sized<const AREA: usize>(
    levels: &[i32],
    eob: usize,
    model: Model,
    probs: &BandProbs,
    initial: usize,
) -> f32 {
    use crate::tree::bit_cost;
    debug_assert_eq!(model.tx.area(), AREA);
    let order = scan_order(model.tx, model.ty);
    debug_assert_eq!(eob, scanned_eob(levels, &order));
    let bands: &[u8] = if AREA == 16 {
        &tables::BANDS_4X4
    } else {
        &tables::BANDS_8X8_PLUS
    };
    let mut cache = [0u8; AREA];
    let mut bits = 0.0_f32;
    let sign_bits = bit_cost(false, 128);
    // c == 0 (DC): band 0, ctx = initial, needs_eob = true.
    let mut needs_eob = {
        let p = &probs[0][initial];
        bits += bit_cost(true, p[0]);
        let position = usize::from(order.scan[0]);
        let magnitude = levels[position].abs();
        debug_assert!(magnitude <= MAX_LEVEL);
        bits += bit_cost(magnitude != 0, p[1]);
        if magnitude != 0 {
            bits += bit_cost(magnitude > 1, p[2]);
            if magnitude > 1 {
                write_magnitude(
                    &mut |bit, prob, _| bits += bit_cost(bit, prob),
                    magnitude,
                    p[2],
                );
            }
            bits += sign_bits;
            cache[position] = energy(magnitude);
            true
        } else {
            false
        }
    };
    let neighbors = order.neighbors;
    for c in 1..eob {
        let b = usize::from(bands[c]);
        let a = cache[usize::from(neighbors[2 * c])];
        let nb = cache[usize::from(neighbors[2 * c + 1])];
        let ctx = usize::from((1 + a + nb) >> 1);
        let p = &probs[b][ctx];
        if needs_eob {
            bits += bit_cost(true, p[0]);
        }
        let position = usize::from(order.scan[c]);
        let magnitude = levels[position].abs();
        debug_assert!(magnitude <= MAX_LEVEL);
        bits += bit_cost(magnitude != 0, p[1]);
        needs_eob = magnitude != 0;
        if magnitude != 0 {
            bits += bit_cost(magnitude > 1, p[2]);
            if magnitude > 1 {
                write_magnitude(
                    &mut |bit, prob, _| bits += bit_cost(bit, prob),
                    magnitude,
                    p[2],
                );
            }
            bits += sign_bits;
            cache[position] = energy(magnitude);
        }
    }
    if eob < AREA {
        debug_assert!(needs_eob);
        let b = usize::from(bands[eob]);
        let a = cache[usize::from(neighbors[2 * eob])];
        let nb = cache[usize::from(neighbors[2 * eob + 1])];
        let ctx = usize::from((1 + a + nb) >> 1);
        bits += bit_cost(false, probs[b][ctx][0]);
    }
    bits
}

/// Scratch of [`read`]: the energy class of each coded position
/// (`token_cache`). Every position a context reads was coded earlier in
/// the scan, so it is never cleared.
pub(crate) struct TokenCache([u8; 32 * 32]);

impl TokenCache {
    pub(crate) fn new() -> Self {
        Self([0; 32 * 32])
    }
}

/// The decoder's dequantizer of one transform block (`dqv`, `dq_shift`):
/// a coefficient is `(|level| * step) >> shift` with the level's sign;
/// the levels' token categories are those of the stream's depth.
#[derive(Clone, Copy)]
pub(crate) struct Dequantizer {
    pub dc: i32,
    pub ac: i32,
    pub shift: u32,
    pub categories: &'static Categories,
}

/// A dequantized coefficient (`i16` at 8 bits, `i32` deeper): the product
/// is taken in 64 bits (a 12-bit level has 18 extra bits) and stored
/// truncated, as libvpx's `(int)` and `tran_low_t` do; a valid stream's
/// value fits (§8.6.2).
#[inline]
fn dequantize<C: Av1Coefficient>(magnitude: i32, step: i32, shift: u32, negative: bool) -> C {
    let value = ((i64::from(magnitude) * i64::from(step)) >> shift) as i32;
    C::from_i32(if negative {
        value.wrapping_neg()
    } else {
        value
    })
}

/// Where a block's coded coefficients lie.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Extent {
    /// End of block: scan positions coded.
    pub eob: usize,
    /// Raster rows up to the last one holding a nonzero coefficient.
    pub rows: usize,
    /// Raster columns up to the last one holding a nonzero coefficient.
    pub columns: usize,
}

/// Scan and dequantization invariants shared by an inter block-plane.
/// Intra callers still prepare these per transform because their type can vary.
pub(crate) struct ReadSetup {
    order: ScanOrder,
    bands: &'static [u8],
    row_shift: u8,
    column_mask: usize,
    dequantizer: Dequantizer,
}

impl ReadSetup {
    pub(crate) fn new(model: Model, dequantizer: Dequantizer) -> Self {
        let row_shift = model.tx.log2();
        Self {
            order: scan_order(model.tx, model.ty),
            bands: if model.tx == TxSize::Tx4 {
                &tables::BANDS_4X4
            } else {
                &tables::BANDS_8X8_PLUS
            },
            row_shift,
            column_mask: (1 << row_shift) - 1,
            dequantizer,
        }
    }

    /// Clear only scan positions visited by the preceding transform block.
    pub(crate) fn clear<C: Av1Coefficient>(&self, coefficients: &mut [C], eob: usize) {
        for &position in &self.order.scan[..eob] {
            coefficients[usize::from(position)] = C::default();
        }
    }
}

/// Read a block's levels and store them dequantized, in raster order,
/// into `coefficients`, which must be zero on entry (the caller clears
/// what it read with [`clear`]); returns where they lie.
pub(crate) fn read<C: Av1Coefficient>(
    reader: &mut BoolReader<'_>,
    coefficients: &mut [C],
    cache: &mut TokenCache,
    model: Model,
    coder: &mut Coder<'_>,
    context: (usize, Dequantizer),
) -> Extent {
    let (initial, dequantizer) = context;
    let setup = ReadSetup::new(model, dequantizer);
    read_prepared(reader, coefficients, cache, &setup, coder, initial)
}

/// Read one transform with block-plane invariants already resolved.
/// Reader state is still committed once per transform, exactly as in `read`.
#[allow(
    clippy::inline_always,
    reason = "keep the token loop with its caller so prepared plane invariants can stay in registers"
)]
#[inline(always)]
pub(crate) fn read_prepared<C: Av1Coefficient>(
    reader: &mut BoolReader<'_>,
    coefficients: &mut [C],
    cache: &mut TokenCache,
    setup: &ReadSetup,
    coder: &mut Coder<'_>,
    initial: usize,
) -> Extent {
    // The token loop works on a local copy of the reader, written back once
    // (libvpx `decode_coefs` keeps `value`, `count` and `range` in locals):
    // through the reference, every read reloaded and stored its state.
    let mut local = *reader;
    let extent = read_tokens(&mut local, coefficients, cache, setup, coder, initial);
    *reader = local;
    extent
}

#[allow(
    clippy::inline_always,
    reason = "inlined into `read`, the local reader copy stays in registers"
)]
#[inline(always)]
fn read_tokens<C: Av1Coefficient>(
    reader: &mut BoolReader<'_>,
    coefficients: &mut [C],
    cache: &mut TokenCache,
    setup: &ReadSetup,
    coder: &mut Coder<'_>,
    initial: usize,
) -> Extent {
    // Most non-skip inter transform blocks have eob == 0 (`BANDS_*[0] == 0`):
    // check the DC EOB branch before materialising scan/cache state.
    let first_prob = coder.probs[0][initial][0];
    let first_counts = &mut coder.counts[0][initial];
    first_counts.eob_branch += 1;
    if !reader.read(first_prob) {
        first_counts.tokens[EOB_MODEL_TOKEN] += 1;
        return Extent {
            eob: 0,
            rows: 0,
            columns: 0,
        };
    }
    let ReadSetup {
        order,
        bands,
        row_shift,
        column_mask,
        dequantizer,
    } = setup;
    let (mut rows, mut columns) = (0, 0);
    let cache = &mut cache.0;
    let mut needs_eob = false;
    let mut step = dequantizer.dc;
    let mut ctx = initial;
    let positions = order
        .scan
        .iter()
        .zip(*bands)
        .zip(order.neighbors.as_chunks::<2>().0);
    for (c, ((&position, &band), neighbors)) in positions.enumerate() {
        if c > 0 {
            // `get_coef_context`: the two already-coded neighbours.
            let a = cache[usize::from(neighbors[0])];
            let b = cache[usize::from(neighbors[1])];
            ctx = usize::from((1 + a + b) >> 1);
        }
        let band = usize::from(band);
        let probs = &coder.probs[band][ctx];
        let counts = &mut coder.counts[band][ctx];
        if needs_eob {
            counts.eob_branch += 1;
            if !reader.read(probs[0]) {
                counts.tokens[EOB_MODEL_TOKEN] += 1;
                return Extent {
                    eob: c,
                    rows,
                    columns,
                };
            }
        }
        needs_eob = reader.read(probs[1]);
        let position = usize::from(position);
        if needs_eob {
            let more = reader.read(probs[2]);
            counts.tokens[1 + usize::from(more)] += 1;
            // At most the largest category's 14 (8-bit) to 18 (12-bit)
            // extra bits.
            let (magnitude, energy) = if more {
                read_magnitude(reader, probs[2], dequantizer.categories)
            } else {
                (1, 1)
            };
            // §8.6.2 makes a valid stream's dequantized value fit 8 +
            // `BitDepth` bits (libvpx's 8-bit `dqcoeff` is `int16_t`); a
            // corrupt one wraps, as every inverse treated it.
            let negative = reader.read_bit();
            coefficients[position] = dequantize(magnitude, step, dequantizer.shift, negative);
            cache[position] = energy;
            rows = rows.max((position >> *row_shift) + 1);
            columns = columns.max((position & *column_mask) + 1);
        } else {
            counts.tokens[0] += 1;
            cache[position] = 0;
        }
        step = dequantizer.ac;
    }
    Extent {
        eob: order.scan.len(),
        rows,
        columns,
    }
}

/// Zero the coefficients [`read`] may have set for an end of block `eob`.
pub(crate) fn clear<C: Av1Coefficient>(coefficients: &mut [C], model: Model, eob: usize) {
    for &position in &scan_order(model.tx, model.ty).scan[..eob] {
        coefficients[usize::from(position)] = C::default();
    }
}

#[path = "coeff_trellis.rs"]
pub(crate) mod trellis;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shaving_drops_only_isolated_trailing_ones() {
        let scan = scan_order(TxSize::Tx8, TxType::DctDct).scan;
        let at = |c: usize| usize::from(scan[c]);
        let mut levels = [0; 64];
        levels[at(0)] = 3;
        levels[at(2)] = 1;
        levels[at(20)] = -1;
        levels[at(40)] = 1;
        assert_eq!(
            shave_isolated_ones(&Dsp::new(), &mut levels, TxSize::Tx8, TxType::DctDct, 8),
            3
        );
        // Both far ±1 levels go; the one 2 positions after the DC stays.
        assert_eq!((levels[at(40)], levels[at(20)], levels[at(2)]), (0, 0, 1));
        let mut lone = [0; 64];
        lone[at(30)] = 1;
        assert_eq!(
            shave_isolated_ones(&Dsp::new(), &mut lone, TxSize::Tx8, TxType::DctDct, 8),
            31
        );
        assert_eq!(lone[at(30)], 1, "the first level is always kept");
    }

    #[test]
    fn every_size_round_trips_sparse_and_extreme_levels() {
        for tx in [TxSize::Tx4, TxSize::Tx8, TxSize::Tx16, TxSize::Tx32] {
            for ty in [TxType::DctDct, TxType::AdstDct, TxType::DctAdst] {
                for (plane, inter) in [(PlaneType::Y, false), (PlaneType::Uv, true)] {
                    let model = Model {
                        tx,
                        ty,
                        plane,
                        inter,
                    };
                    let area = tx.area();
                    let cases: Vec<Vec<i32>> = vec![
                        vec![0; area],
                        (0..area)
                            .map(|i| [0, 1, -2, 5, -19, 67, -MAX_LEVEL][i % 7])
                            .collect(),
                        (0..area).map(|i| i32::from(i == area - 1) * 3).collect(),
                    ];
                    for initial in 0..3 {
                        let mut writer = crate::recorder::TileRecorder::default();
                        let (context, mut counts) = (FrameContext::default(), Counts::default());
                        let eobs: Vec<usize> = cases
                            .iter()
                            .map(|l| {
                                let mut coder = Coder::new(model, &context, &mut counts);
                                let eob = end_of_block(&Dsp::new(), l, model.tx, model.ty);
                                write(&mut writer, (l, eob), model, &mut coder, initial);
                                eob
                            })
                            .collect();
                        let packet =
                            writer.finish(&context.coef, [0; crate::segmentation::TREE_PROBS]);
                        let mut reader = BoolReader::new(&packet).unwrap();
                        let mut decoded = vec![0i16; area];
                        let mut cache = TokenCache::new();
                        for (levels, eob) in cases.iter().zip(eobs) {
                            let mut coder = Coder::new(model, &context, &mut counts);
                            let extent = read(
                                &mut reader,
                                &mut decoded,
                                &mut cache,
                                model,
                                &mut coder,
                                (
                                    initial,
                                    Dequantizer {
                                        dc: 1,
                                        ac: 1,
                                        shift: 0,
                                        categories: categories(nc_common::BitDepth::EIGHT),
                                    },
                                ),
                            );
                            assert_eq!(extent.eob, eob);
                            let side = tx.side();
                            let rows = levels
                                .iter()
                                .rposition(|&level| level != 0)
                                .map_or(0, |last| last / side + 1);
                            assert_eq!(extent.rows, rows);
                            assert!(
                                decoded
                                    .iter()
                                    .map(|&c| i32::from(c))
                                    .eq(levels.iter().copied())
                            );
                            clear(&mut decoded, model, eob);
                            assert!(decoded.iter().all(|&l| l == 0));
                        }
                    }
                }
            }
        }
    }
}
