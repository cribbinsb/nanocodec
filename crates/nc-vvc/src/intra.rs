//! H.266 §8.4 planar/DC/angular prediction, shared candidate ranking and MPM syntax.
//! Algorithms checked against `VVenC` (BSD-3-Clause-Clear; `THIRD_PARTY.md`).
use crate::{
    coeff::{Bins, BitCost},
    contexts::Contexts,
    motion::MotionGrid,
    recon, transform_tree,
};
use nc_common::{
    Picture, PlaneIndex, PlaneView, PlaneViewMut, Source,
    decode::{DecodeError, Result},
};
use nc_dsp::Dsp;
use nc_encoder::Block;

pub(crate) const PLANAR: u8 = 0;
pub(crate) const DC: u8 = 1;
pub(crate) const HORIZONTAL: u8 = 18;
pub(crate) const VERTICAL: u8 = 50;
const CORE_MODES: [u8; 4] = [PLANAR, DC, HORIZONTAL, VERTICAL];

/// The 4:2:2 chroma intra mode of each mode 0 to 66 (H.266 §8.4.3,
/// Table 20): directions re-spaced for chroma's halved width.
pub(crate) const CHROMA_422_MODES: [u8; 67] = [
    0, 1, 61, 62, 63, 64, 65, 66, 2, 3, 5, 6, 8, 10, 12, 13, 14, 16, 18, 20, 22, 23, 24, 26, 28,
    30, 31, 33, 34, 35, 36, 37, 38, 39, 40, 41, 41, 42, 43, 43, 44, 44, 45, 45, 46, 47, 48, 48, 49,
    49, 50, 51, 51, 52, 52, 53, 54, 55, 55, 56, 56, 57, 57, 58, 59, 59, 60,
];

pub(crate) fn mpm(left: u8, above: u8) -> [u8; 6] {
    if left <= DC && above <= DC {
        return [PLANAR, DC, VERTICAL, HORIZONTAL, 46, 54];
    }
    let (lo, hi) = (left.min(above), left.max(above));
    let prev = |a: u8| ((u32::from(a) + 61) % 64 + 2) as u8;
    let next = |a: u8| ((u32::from(a) - 1) % 64 + 2) as u8;
    if lo <= DC || left == above {
        return [
            PLANAR,
            hi,
            prev(hi),
            next(hi),
            prev(prev(hi)),
            next(next(hi)),
        ];
    }
    let tail = match hi - lo {
        1 => [prev(lo), next(hi), prev(prev(lo))],
        62.. => [next(lo), prev(hi), next(next(lo))],
        2 => [next(lo), prev(lo), next(hi)],
        _ => [prev(lo), next(lo), prev(hi)],
    };
    [PLANAR, left, above, tail[0], tail[1], tail[2]]
}

/// §7.3.11.5 luma direction syntax; `isp`: the CU uses intra
/// sub-partitions, which selects `intra_luma_not_planar_flag`'s context
/// (§9.3.4.2.2: ctxInc = !`intra_subpartitions_mode_flag`).
pub(crate) fn mode(
    io: &mut impl Bins,
    c: &mut Contexts,
    candidates: [u8; 6],
    selected: u8,
    isp: bool,
) -> Result<u8> {
    let index = candidates.iter().position(|&m| m == selected);
    if io.bin(&mut c.mpm, index.is_some())? {
        let mut idx = 0;
        if io.bin(
            &mut c.planar[usize::from(!isp)],
            index.is_some_and(|i| i > 0),
        )? {
            idx = 1;
            while idx < 5 && io.bypass(u32::from(index.is_some_and(|i| i > idx)), 1)? != 0 {
                idx += 1;
            }
        }
        Ok(candidates[idx])
    } else {
        let mut sorted = candidates;
        sorted.sort_unstable();
        let rem = u32::from(selected) - sorted.iter().filter(|&&m| m < selected).count() as u32;
        // 61 remaining modes: truncated binary, with three five-bit codewords.
        let prefix = if rem < 3 { rem } else { u32::midpoint(rem, 3) };
        let prefix = io.bypass(prefix, 5)?;
        let rem = if prefix < 3 {
            prefix
        } else {
            (prefix << 1) + io.bypass((rem + 3) & 1, 1)? - 3
        };
        let mut decoded = rem as u8;
        for m in sorted {
            if decoded >= m {
                decoded += 1;
            }
        }
        Ok(decoded)
    }
}

/// Exact signalling estimate of [`mode`] without sub-partitions; the two
/// context bins occur at most once.
pub(crate) fn mode_bits(c: &Contexts, candidates: [u8; 6], selected: u8) -> f32 {
    if let Some(index) = candidates.iter().position(|&m| m == selected) {
        c.mpm.bits(true)
            + c.planar[1].bits(index != 0)
            + if index == 0 { 0. } else { index.min(4) as f32 }
    } else {
        let remaining =
            usize::from(selected) - candidates.iter().filter(|&&m| m < selected).count();
        c.mpm.bits(false) + if remaining < 3 { 5. } else { 6. }
    }
}

/// The bits of luma mode `selected` of a `size` CU with MPM list
/// `candidates`, without sub-partitions: a MIP prediction's flag and mode,
/// or a direction's [`mode_bits`] after a zero `intra_mip_flag` when the
/// SPS enables MIP (`mip_ctx`, its context).
pub(crate) fn luma_mode_bits(
    c: &Contexts,
    (candidates, mip_ctx): ([u8; 6], Option<usize>),
    selected: u8,
    size: (usize, usize),
) -> f32 {
    let flag = |mip: bool| mip_ctx.map_or(0., |ctx| c.mip[ctx].bits(mip));
    match crate::mip::Mip::of(selected) {
        Some(mip) => flag(true) + crate::mip::mode_bins(size, mip.mode),
        None => flag(false) + mode_bits(c, candidates, selected),
    }
}

/// Exact bit cost of [`mode`] into `bits` without cloning all of [`Contexts`].
#[inline]
pub(crate) fn price_mode(
    bits: &mut BitCost,
    c: &Contexts,
    candidates: [u8; 6],
    selected: u8,
    isp: bool,
) {
    let index = candidates.iter().position(|&m| m == selected);
    let mut mpm_ctx = c.mpm;
    if bits.bin(&mut mpm_ctx, index.is_some()).expect("bit cost") {
        let mut planar_ctx = c.planar[usize::from(!isp)];
        if bits
            .bin(&mut planar_ctx, index.is_some_and(|i| i > 0))
            .expect("bit cost")
        {
            let mut idx = 1;
            while idx < 5
                && bits
                    .bypass(u32::from(index.is_some_and(|i| i > idx)), 1)
                    .expect("bit cost")
                    != 0
            {
                idx += 1;
            }
        }
    } else {
        let rem = u32::from(selected) - candidates.iter().filter(|&&m| m < selected).count() as u32;
        let prefix = if rem < 3 { rem } else { u32::midpoint(rem, 3) };
        let prefix = bits.bypass(prefix, 5).expect("bit cost");
        if prefix >= 3 {
            bits.bypass((rem + 3) & 1, 1).expect("bit cost");
        }
    }
}

/// The largest intra block side: a 64x64 CU of 64-point transforms
/// (`transform_tree`) predicts as one block.
pub(crate) const MAX_SIDE: usize = 64;
/// The longest reference edge is twice the largest block.
const MAX_EDGE: usize = 2 * MAX_SIDE;
/// The side from which the dispatched square predictor gives way to the
/// general one (`Dsp::vvc_intra_predict_rect`); directions are searched on
/// blocks up to this side ([`choose`]).
const SQUARE_KERNEL_MAX_SIDE: usize = 32;
/// The edge length of [`References`]: blocks up to 32x32. Edges sized for
/// 64x64 blocks everywhere, copied with every reference set, cost 0.5% of a
/// crowd encode's instructions without 64-point transforms (x86 callgrind).
const SMALL_EDGE: usize = 2 * SQUARE_KERNEL_MAX_SIDE;
/// Samples of the largest searched block: the direction search's buffers
/// (zeroing 64x64 ones for every candidate cost 3.4% of a crowd encode's
/// instructions, x86 callgrind).
const SEARCH_SAMPLES: usize = SQUARE_KERNEL_MAX_SIDE * SQUARE_KERNEL_MAX_SIDE;
/// The value of every reference sample when none is available (8-bit).
const SUBSTITUTE: i32 = 128;
/// The samples of a reference chain with edges of `edge` samples (both
/// edges and the corner).
const fn chain_len(edge: usize) -> usize {
    2 * edge + 1
}
/// The samples of a `w` x `h` block's reference chain.
const fn chain_len_of((w, h): (usize, usize)) -> usize {
    2 * w + 2 * h + 1
}

/// Availability runs of a reference chain with edges of `edge` samples: a
/// cell's worth of samples on each edge (at most `edge` / chroma cell, a
/// chroma cell being half a luma one) and the corner.
const fn runs_len(edge: usize) -> usize {
    2 * (edge / (crate::motion::GRID_SIZE / 2)) + 1
}

#[derive(Clone)]
struct Edges<const EDGE: usize> {
    top: [i32; EDGE],
    left: [i32; EDGE],
    corner: i32,
}

impl<const EDGE: usize> Edges<EDGE> {
    /// The edges of a `w` x `h` block from its reference `chain` (bottom-left
    /// to top-right: `2h` left samples, the corner, `2w` top samples); past
    /// twice its side each edge repeats its last sample.
    fn of(chain: &[i32], (w, h): (usize, usize)) -> Self {
        let corner = 2 * h;
        let mut top = [0; EDGE];
        top[..2 * w].copy_from_slice(&chain[corner + 1..=corner + 2 * w]);
        top[2 * w..].fill(chain[corner + 2 * w]);
        let mut left = [0; EDGE];
        for (sample, &value) in left.iter_mut().zip(chain[..corner].iter().rev()) {
            *sample = value;
        }
        left[corner..].fill(chain[0]);
        Self {
            top,
            left,
            corner: chain[corner],
        }
    }

    /// The edges of `chain` after the [1, 2, 1] filter (§8.4.5.2.8); the
    /// chain's ends stay.
    fn smoothed<const CHAIN: usize>(chain: &[i32; CHAIN], (w, h): (usize, usize)) -> Self {
        let mut filtered = *chain;
        let len = chain_len_of((w, h));
        for i in 1..len - 1 {
            filtered[i] = (chain[i - 1] + 2 * chain[i] + chain[i + 1] + 2) >> 2;
        }
        Self::of(&filtered, (w, h))
    }
}

/// A block's intra reference samples, with edges of `EDGE` samples: blocks
/// up to `EDGE / 2` a side. `CHAIN` and `RUNS` size the working memory of
/// [`Self::new`] ([`chain_len`], [`runs_len`] of `EDGE`).
pub(crate) struct EdgeReferences<const EDGE: usize, const CHAIN: usize, const RUNS: usize> {
    raw: Edges<EDGE>,
    /// The [1, 2, 1]-filtered edges (§8.4.5.2.8), for luma blocks of more
    /// than 32 samples.
    smooth: Option<Edges<EDGE>>,
    /// The block's width and height in this plane's samples.
    size: (usize, usize),
    luma: bool,
}

/// The references of blocks up to 32x32 (every searched block).
pub(crate) type References =
    EdgeReferences<SMALL_EDGE, { chain_len(SMALL_EDGE) }, { runs_len(SMALL_EDGE) }>;
/// The references of a 64x64 block (`vvc.tx64`).
type LargeReferences = EdgeReferences<MAX_EDGE, { chain_len(MAX_EDGE) }, { runs_len(MAX_EDGE) }>;

/// Whether `selected` on a `w` x `h` `luma` block uses the [1, 2,
/// 1]-filtered reference edges (§8.4.5.2.8). A square block from 8x8 filters
/// for planar and the three integer diagonals; a rectangle's wide angles
/// and size threshold take the general rule.
#[inline]
fn needs_filtered_edges(luma: bool, (w, h): (usize, usize), selected: u8) -> bool {
    luma && if w == h {
        w >= 8 && matches!(selected, PLANAR | 2 | 34 | 66)
    } else {
        nc_dsp::vvc_intra_filter_references((w, h), selected)
    }
}

/// Whether a `w` x `h` luma block filters any of its references: blocks of
/// more than 32 samples (planar), §8.4.5.2.8.
const fn filters_any((w, h): (usize, usize)) -> bool {
    w * h > FILTER_MIN_AREA
}

/// The largest luma block whose references are never filtered (§8.4.5.2.8:
/// planar filters above 32 samples, and so do the directions that filter).
const FILTER_MIN_AREA: usize = 32;

/// The DSP mode of direction `selected` on a `luma` or chroma block.
#[inline]
const fn dsp_mode(selected: u8, luma: bool) -> nc_dsp::VvcIntraMode {
    match selected {
        PLANAR => nc_dsp::VvcIntraMode::Planar,
        DC => nc_dsp::VvcIntraMode::Dc,
        HORIZONTAL => nc_dsp::VvcIntraMode::Horizontal,
        VERTICAL => nc_dsp::VvcIntraMode::Vertical,
        _ => nc_dsp::VvcIntraMode::Angular {
            direction: selected,
            luma,
        },
    }
}

/// Gather and substitute the reference chain (bottom-left to top-right:
/// `2h` left samples, the corner, `2w` top samples) of transform unit `tu`
/// of `cu` in `plane`, and the unit's size in that plane.
fn gather_chain<const CHAIN: usize>(
    picture: &Picture,
    grid: Option<&MotionGrid>,
    plane: PlaneIndex,
    tu: &Block,
    cu: &Block,
) -> ([i32; CHAIN], (usize, usize)) {
    let view = picture.plane(plane).view();
    let area = ChainArea {
        origin: (0, 0),
        size: (view.width(), view.height()),
        view,
    };
    gather_chain_in(&area, grid, plane, tu, cu)
}

/// The samples a reference chain reads: `view`, whose top-left sample is
/// at `origin` in a plane of `size` samples (the chain stops at the
/// plane's edges).
struct ChainArea<'a> {
    view: PlaneView<'a>,
    origin: (usize, usize),
    size: (usize, usize),
}

impl<'a> ChainArea<'a> {
    /// The luma samples around source block `tu` that its chain reads
    /// (one column left, one row above, twice its sides right and below,
    /// within the coded picture).
    fn of_source(source: &Source<'a>, tu: &Block) -> Self {
        let plane = source.plane(PlaneIndex::Y);
        let size = (plane.width(), plane.height());
        let origin = (tu.x.saturating_sub(1), tu.y.saturating_sub(1));
        let end = (
            (tu.x + 2 * tu.width()).min(size.0),
            (tu.y + 2 * tu.height()).min(size.1),
        );
        let view = plane.block(origin.0, origin.1, end.0 - origin.0, end.1 - origin.1);
        Self { view, origin, size }
    }
}

/// [`gather_chain`] from the samples of `area`.
fn gather_chain_in<const CHAIN: usize>(
    area: &ChainArea<'_>,
    grid: Option<&MotionGrid>,
    plane: PlaneIndex,
    tu: &Block,
    cu: &Block,
) -> ([i32; CHAIN], (usize, usize)) {
    let shift = usize::from(plane != PlaneIndex::Y);
    let (x, y) = (tu.x >> shift, tu.y >> shift);
    let (block_w, block_h) = (tu.width() >> shift, tu.height() >> shift);
    let view = &area.view;
    let (width, height) = area.size;
    let (origin_x, origin_y) = area.origin;
    let data = view.data();
    let stride = view.stride();
    let unit = crate::motion::GRID_SIZE >> shift;
    debug_assert!(x.is_multiple_of(unit) && y.is_multiple_of(unit));
    let mut chain = [0; CHAIN];
    let corner = 2 * block_h;
    let left_runs = corner / unit;
    let top_runs = 2 * block_w / unit;
    let mut known = 0u128;

    if x > 0 {
        let col = x - 1;
        let luma_x = col << shift;
        for r in 0..left_runs {
            let start = r * unit;
            let bottom = y + corner - 1 - start;
            let avail = bottom < height
                && grid.is_none_or(|g| {
                    let luma_y = bottom << shift;
                    g.available(luma_x as isize, luma_y as isize)
                        || transform_tree::decoded_before(cu, tu, luma_x, luma_y)
                });
            if avail {
                let mut idx = (bottom - origin_y) * stride + col - origin_x;
                for sample in &mut chain[start..start + unit] {
                    *sample = i32::from(data[idx]);
                    idx = idx.wrapping_sub(stride);
                }
                known |= 1u128 << r;
            }
        }
        if y > 0 {
            let luma_y = (y - 1) << shift;
            let avail = grid.is_none_or(|g| {
                g.available(luma_x as isize, luma_y as isize)
                    || transform_tree::decoded_before(cu, tu, luma_x, luma_y)
            });
            if avail {
                chain[corner] = i32::from(data[(y - 1 - origin_y) * stride + col - origin_x]);
                known |= 1u128 << left_runs;
            }
        }
    }

    if y > 0 {
        let top_row = view.row(y - 1 - origin_y);
        let luma_y = (y - 1) << shift;
        for r in 0..top_runs {
            let left = x + r * unit;
            let avail = left < width
                && grid.is_none_or(|g| {
                    let luma_x = left << shift;
                    g.available(luma_x as isize, luma_y as isize)
                        || transform_tree::decoded_before(cu, tu, luma_x, luma_y)
                });
            if avail {
                let start = corner + 1 + r * unit;
                for (sample, &value) in chain[start..start + unit]
                    .iter_mut()
                    .zip(&top_row[left - origin_x..left - origin_x + unit])
                {
                    *sample = i32::from(value);
                }
                known |= 1u128 << (left_runs + 1 + r);
            }
        }
    }

    let total_runs = left_runs + 1 + top_runs;
    let all_known = (1u128 << total_runs) - 1;
    if known == all_known {
        return (chain, (block_w, block_h));
    }
    if known == 0 {
        chain[..=corner + 2 * block_w].fill(SUBSTITUTE);
        return (chain, (block_w, block_h));
    }
    let run_span = |r: usize| match r.cmp(&left_runs) {
        std::cmp::Ordering::Less => (r * unit, unit),
        std::cmp::Ordering::Equal => (corner, 1),
        std::cmp::Ordering::Greater => (corner + 1 + (r - left_runs - 1) * unit, unit),
    };
    let first_start = run_span(known.trailing_zeros() as usize).0;
    let first_val = chain[first_start];
    let mut missing = !known & all_known;
    while missing != 0 {
        let r = missing.trailing_zeros() as usize;
        missing &= missing - 1;
        let (start, len) = run_span(r);
        let fill = if start == 0 {
            first_val
        } else {
            chain[start - 1]
        };
        chain[start..start + len].fill(fill);
    }
    (chain, (block_w, block_h))
}

impl<const EDGE: usize, const CHAIN: usize, const RUNS: usize> EdgeReferences<EDGE, CHAIN, RUNS> {
    /// The references of transform unit `tu` (luma coordinates) of coding
    /// unit `cu` in `plane`: samples of coded CUs (`grid`; `None`: every
    /// sample in the picture, for source-based estimates) and of the TUs
    /// of `cu` decoded before `tu`.
    pub(crate) fn new(
        picture: &Picture,
        grid: Option<&MotionGrid>,
        plane: PlaneIndex,
        tu: &Block,
        cu: &Block,
    ) -> Self {
        Self::check_fits(plane, tu);
        let (chain, size) = gather_chain::<CHAIN>(picture, grid, plane, tu, cu);
        Self::of_chain(&chain, size, plane)
    }

    /// The luma references of transform unit `tu` of `cu` from the source
    /// (every sample in the picture is available): the key-frame planner
    /// estimates before any reconstruction exists.
    pub(crate) fn of_source(source: &Source<'_>, tu: &Block, cu: &Block) -> Self {
        Self::check_fits(PlaneIndex::Y, tu);
        let area = ChainArea::of_source(source, tu);
        let (chain, size) = gather_chain_in::<CHAIN>(&area, None, PlaneIndex::Y, tu, cu);
        Self::of_chain(&chain, size, PlaneIndex::Y)
    }

    /// Asserts that edges of `EDGE` samples hold the chain of `tu` in `plane`.
    fn check_fits(plane: PlaneIndex, tu: &Block) {
        let shift = usize::from(plane != PlaneIndex::Y);
        let longest = tu.width().max(tu.height()) >> shift;
        debug_assert!(CHAIN == chain_len(EDGE) && RUNS == runs_len(EDGE));
        assert!(
            2 * longest <= EDGE,
            "a {longest}-sample side needs longer edges"
        );
    }

    /// The references made from the gathered `chain` of a `size` unit.
    fn of_chain(chain: &[i32; CHAIN], size: (usize, usize), plane: PlaneIndex) -> Self {
        let raw = Edges::of(chain, size);
        let luma = plane == PlaneIndex::Y;
        let smooth = (luma && filters_any(size)).then(|| Edges::smoothed(chain, size));
        Self {
            raw,
            smooth,
            size,
            luma,
        }
    }

    /// The unfiltered edges (top, left: twice the side each) and corner.
    pub(crate) fn raw_edges(&self) -> (&[i32], &[i32], i32) {
        (&self.raw.top, &self.raw.left, self.raw.corner)
    }

    pub(crate) fn predict(&self, dsp: &Dsp, selected: u8, out: &mut [u8]) {
        if let Some(mip) = crate::mip::Mip::of(selected) {
            predict_mip(dsp, self.size, mip, &self.raw, out);
            return;
        }
        let (mode, edges) = self.mode(selected);
        predict_edges::<EDGE>(dsp, self.size, mode, edges, out);
    }

    /// The DSP mode of direction `selected` and the references it reads.
    fn mode(&self, selected: u8) -> (nc_dsp::VvcIntraMode, &Edges<EDGE>) {
        // Fractional luma interpolation is handled by DSP.
        let filtered = needs_filtered_edges(self.luma, self.size, selected);
        let edges = match &self.smooth {
            Some(smooth) if filtered => smooth,
            _ => &self.raw,
        };
        (dsp_mode(selected, self.luma), edges)
    }
}

/// Predict a `size` block in DSP `mode` from `edges` into `out`: square
/// blocks up to 32x32 take the dispatched square predictor, larger and
/// rectangular ones the general one.
#[inline]
fn predict_edges<const EDGE: usize>(
    dsp: &Dsp,
    (w, h): (usize, usize),
    mode: nc_dsp::VvcIntraMode,
    edges: &Edges<EDGE>,
    out: &mut [u8],
) {
    // Only large references hold blocks past the square kernel's sides
    // (decided at compile time for the others).
    if w != h || (EDGE > SMALL_EDGE && w > SQUARE_KERNEL_MAX_SIDE) {
        dsp.vvc_intra_predict_rect((w, h), mode, &edges.top, &edges.left, edges.corner, out);
    } else {
        dsp.vvc_intra_predict(w, mode, &edges.top, &edges.left, edges.corner, out);
    }
}

/// The MIP prediction `mip` of a `w` x `h` block from its unfiltered,
/// substituted `edges` (§8.4.5.2.2), through the shared kernel.
fn predict_mip<const EDGE: usize>(
    dsp: &Dsp,
    (w, h): (usize, usize),
    mip: crate::mip::Mip,
    edges: &Edges<EDGE>,
    out: &mut [u8],
) {
    dsp.vvc_mip_predict(
        (w, h),
        mip.mode,
        mip.transposed,
        &edges.top[..w],
        &edges.left[..h],
        out,
    );
}

/// Predict one `tu` of `cu` into `out` using only the single edge set
/// `selected` needs (skipping [1, 2, 1] smoothing when not used).
fn predict_single<const EDGE: usize, const CHAIN: usize>(
    dsp: &Dsp,
    picture: &Picture,
    grid: Option<&MotionGrid>,
    plane: PlaneIndex,
    (tu, cu): (&Block, &Block),
    selected: u8,
    out: &mut [u8],
) {
    let luma = plane == PlaneIndex::Y;
    let (chain, size) = gather_chain::<CHAIN>(picture, grid, plane, tu, cu);
    if let Some(mip) = crate::mip::Mip::of(selected) {
        predict_mip(dsp, size, mip, &Edges::<EDGE>::of(&chain, size), out);
        return;
    }
    let edges = if needs_filtered_edges(luma, size, selected) {
        Edges::<EDGE>::smoothed(&chain, size)
    } else {
        Edges::<EDGE>::of(&chain, size)
    };
    predict_edges::<EDGE>(dsp, size, dsp_mode(selected, luma), &edges, out);
}

/// The prediction of transform unit `tu` of `cu` (§8.4.5.1: intra
/// prediction runs per transform block), written into `out` (resized to
/// the unit's samples in `plane`).
pub(crate) fn prediction_into(
    dsp: &Dsp,
    picture: &Picture,
    grid: Option<&MotionGrid>,
    plane: PlaneIndex,
    (tu, cu): (&Block, &Block),
    mode: u8,
    out: &mut Vec<u8>,
) {
    let shift = usize::from(plane != PlaneIndex::Y);
    let (w, h) = (tu.width() >> shift, tu.height() >> shift);
    out.resize(w * h, 0);
    if w.max(h) > SQUARE_KERNEL_MAX_SIDE {
        predict_single::<MAX_EDGE, { chain_len(MAX_EDGE) }>(
            dsp,
            picture,
            grid,
            plane,
            (tu, cu),
            mode,
            out,
        );
    } else {
        predict_single::<SMALL_EDGE, { chain_len(SMALL_EDGE) }>(
            dsp,
            picture,
            grid,
            plane,
            (tu, cu),
            mode,
            out,
        );
    }
}

/// The prediction of transform unit `tu` of `cu` (§8.4.5.1: intra
/// prediction runs per transform block).
pub(crate) fn prediction(
    dsp: &Dsp,
    picture: &Picture,
    grid: Option<&MotionGrid>,
    plane: PlaneIndex,
    (tu, cu): (&Block, &Block),
    mode: u8,
) -> Vec<u8> {
    let mut out = Vec::new();
    prediction_into(dsp, picture, grid, plane, (tu, cu), mode, &mut out);
    out
}

/// The predictions of transform unit `tu` of `cu` in each of `modes`
/// (row-major, the unit's samples) into `out`, one buffer per mode, from
/// one gathering of the references (the final decision stage's intra
/// screen tries several modes per unit).
pub(crate) fn predictions_into(
    dsp: &Dsp,
    picture: &Picture,
    grid: Option<&MotionGrid>,
    (tu, cu): (&Block, &Block),
    modes: &[u8],
    out: &mut [Vec<u8>],
) {
    let (w, h) = (tu.width(), tu.height());
    for buffer in out.iter_mut() {
        buffer.resize(w * h, 0);
    }
    if w.max(h) > SQUARE_KERNEL_MAX_SIDE {
        let references = LargeReferences::new(picture, grid, PlaneIndex::Y, tu, cu);
        for (&mode, buffer) in modes.iter().zip(out) {
            references.predict(dsp, mode, buffer);
        }
    } else {
        let references = References::new(picture, grid, PlaneIndex::Y, tu, cu);
        for (&mode, buffer) in modes.iter().zip(out) {
            references.predict(dsp, mode, buffer);
        }
    }
}

pub(crate) fn supported(mode: u8) -> Result<u8> {
    if mode < 67 {
        Ok(mode)
    } else {
        Err(DecodeError::Unsupported("VVC intra direction"))
    }
}

/// Which luma directions get full RD.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DirectionSearch {
    /// The four core modes and the cheapest `angular_candidates` others by
    /// the SATD proxy ([`shortlist_directions`]), whose first pass visits
    /// every `coarse_step`-th angular direction (a power of two); with a
    /// non-zero `rd_candidates`, only that many of them, cheapest first;
    /// with a non-zero `rd_margin_permille`, only those whose proxy is
    /// within that many ‰ of the cheapest.
    Ranked {
        angular_candidates: usize,
        coarse_step: u8,
        rd_candidates: usize,
        rd_margin_permille: u32,
    },
    /// The four core modes and the six MPMs, without a proxy sweep: HEVC's
    /// `hevc.coarse_inter_intra` for intra CUs in P frames; with a non-zero
    /// `rd_candidates`, only that many of them get full RD, the cheapest by
    /// the SATD proxy (HEVC Default codes its single cheapest).
    CoreAndMpm { rd_candidates: usize },
    /// DC alone, the mode the engine's intra test priced, without RD: HEVC's
    /// `hevc.inter_intra_dc_only` for intra CUs in P frames.
    DcOnly,
    /// A key shape's part (`vvc.shape_inherited_modes`): planar, DC, the
    /// part's MPMs and the best `modes` of the square leaf it splits,
    /// without the angular sweep; with a non-zero `rd_candidates`, only that
    /// many of them, the cheapest by the SATD proxy, get full RD.
    Inherited {
        modes: InheritedModes,
        rd_candidates: usize,
    },
}

/// The most directions a key leaf hands to the parts of its shapes.
pub(crate) const MAX_INHERITED: usize = 4;

/// A key leaf's best directions, cheapest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct InheritedModes {
    modes: [u8; MAX_INHERITED],
    len: u8,
}

impl InheritedModes {
    /// The first `count` (at most [`MAX_INHERITED`]) of `choice`'s ranked
    /// directions.
    pub(crate) fn of(choice: &LumaChoice, count: usize) -> Self {
        let len = count.min(usize::from(choice.ranked.len));
        Self {
            modes: choice.ranked.modes,
            len: len as u8,
        }
    }

    /// The first `count` of these directions.
    pub(crate) fn first(self, count: usize) -> Self {
        Self {
            len: self.len.min(count as u8),
            ..self
        }
    }

    fn as_slice(&self) -> &[u8] {
        &self.modes[..usize::from(self.len)]
    }
}

/// First angular direction (2) and the number of intra modes (67).
const FIRST_ANGULAR: u8 = 2;
const MODES: u8 = 67;

/// The directions given full RD: the four core modes plus the
/// `angular_candidates` cheapest others by `proxy` (SATD plus signalling),
/// and of those only the `rd_candidates` cheapest by `proxy` when it is
/// non-zero (core modes included: a smooth block's angular proxies, or an
/// edge's core ones, rarely win the full RD), and of those only the ones
/// within `rd_margin_permille` ‰ of the cheapest proxy when that is
/// non-zero (VTM's fast intra search likewise drops directions whose SATD
/// cost is far above the best before its RD stage).
fn shortlist_directions(
    angular_candidates: usize,
    coarse_step: u8,
    (rd_candidates, rd_margin_permille): (usize, u32),
    mut proxy: impl FnMut(u8) -> f32,
) -> Vec<u8> {
    let mut costs = [None; MODES as usize];
    let mut cost = |m: u8| *costs[usize::from(m)].get_or_insert_with(|| proxy(m));
    let exhaustive = usize::from(MODES) - CORE_MODES.len();
    let kept = if angular_candidates >= exhaustive {
        nc_encoder::shortlist_intra(CORE_MODES, 0..MODES, angular_candidates, &mut cost)
    } else {
        coarse_to_fine(angular_candidates, coarse_step, &mut cost)
    };
    let by_count = rd_candidates != 0 && kept.len() > rd_candidates;
    if !by_count && rd_margin_permille == 0 {
        return kept;
    }
    let ranked: Vec<(u8, f32)> = kept.into_iter().map(|m| (m, cost(m))).collect();
    let count = if by_count { rd_candidates } else { 0 };
    nc_encoder::IntraCut::new(count, rd_margin_permille as f32)
        .survivors(ranked)
        .into_iter()
        .map(|(m, _)| m)
        .collect()
}

/// The core modes and the `angular_candidates` cheapest angular directions,
/// coarse to fine as VTM's fast intra search: the proxy visits every
/// `coarse_step`-th angular direction, then, halving the step down to one,
/// the two directions that far from each direction kept so far, and keeps
/// the cheapest `angular_candidates` of those seen. Neighbouring directions
/// predict nearly alike, so a direction whose neighbours both ranked poorly
/// rarely wins: a step of 2 skips about a quarter of the proxy predictions,
/// 4 about half.
fn coarse_to_fine(
    angular_candidates: usize,
    coarse_step: u8,
    cost: &mut impl FnMut(u8) -> f32,
) -> Vec<u8> {
    let mut kept = nc_encoder::shortlist_intra(
        CORE_MODES,
        (FIRST_ANGULAR..MODES).step_by(usize::from(coarse_step.max(1))),
        angular_candidates,
        &mut *cost,
    );
    let mut distance = coarse_step / 2;
    while distance > 0 {
        let neighbours: Vec<u8> = kept[CORE_MODES.len()..]
            .iter()
            .flat_map(|&m| [m.checked_sub(distance), m.checked_add(distance)])
            .flatten()
            .filter(|m| (FIRST_ANGULAR..MODES).contains(m))
            .collect();
        kept = nc_encoder::shortlist_intra(
            CORE_MODES,
            kept[CORE_MODES.len()..].iter().copied().chain(neighbours),
            angular_candidates,
            &mut *cost,
        );
        distance /= 2;
    }
    kept
}

/// The key-frame planner's leaf cost (`CodecBackend::intra_leaf_cost`):
/// luma only, DC predicted from the source neighbours (the reconstruction
/// does not exist yet), transformed, quantised and priced as coded, as
/// HEVC's `key_leaf_cost`. The direction search refines the chosen leaves.
/// A CU of several transform units sums them.
pub(crate) fn leaf_cost(
    dsp: &Dsp,
    source: &Source<'_>,
    (block, max_tb_log2): (&Block, u8),
    contexts: &Contexts,
    quant: recon::Quant,
    lambda: f32,
    scratch: &mut recon::QuantScratch,
) -> f32 {
    let mut coeff_snapshot = None;
    let mut bits = BitCost::default();
    price_mode(&mut bits, contexts, mpm(PLANAR, PLANAR), DC, false);
    let distortion: u64 = transform_tree::units(block, max_tb_log2)
        .map(|tu| {
            let pricing = (
                DC,
                quant,
                &mut bits,
                &contexts.coeff,
                &mut coeff_snapshot,
                &mut *scratch,
            );
            if tu.width().max(tu.height()) > SQUARE_KERNEL_MAX_SIDE {
                let references = LargeReferences::of_source(source, &tu, block);
                luma_cost(dsp, source, &references, &tu, pricing).0
            } else {
                let references = References::of_source(source, &tu, block);
                luma_cost(dsp, source, &references, &tu, pricing).0
            }
        })
        .sum();
    distortion as f32 + lambda * bits.0
}

/// Luma reconstruction SSE of `block` predicted in direction `selected`
/// at `quant`, and whether it codes a residual; adds its coefficient bits
/// to `bits` (lazily cloning `coeff_base` into `coeff_snapshot` only when
/// the block actually codes a residual).
fn luma_cost<const EDGE: usize, const CHAIN: usize, const RUNS: usize>(
    dsp: &Dsp,
    source: &Source<'_>,
    references: &EdgeReferences<EDGE, CHAIN, RUNS>,
    block: &Block,
    (selected, quant, bits, coeff_base, coeff_snapshot, scratch): (
        u8,
        recon::Quant,
        &mut BitCost,
        &crate::coeff_contexts::CoeffContexts,
        &mut Option<crate::coeff_contexts::CoeffContexts>,
        &mut recon::QuantScratch,
    ),
) -> (u64, bool) {
    let (x, y, w, h) = (block.x, block.y, block.width(), block.height());
    // A 64x64 block (the key-frame planner's leaf cost with `vvc.tx64`)
    // takes a heap buffer; searched blocks a stack one.
    let mut buffer = [0u8; SEARCH_SAMPLES];
    let mut large = Vec::new();
    let pred = if w * h <= SEARCH_SAMPLES {
        &mut buffer[..w * h]
    } else {
        large.resize(w * h, 0);
        &mut large[..]
    };
    references.predict(dsp, selected, pred);
    let levels = recon::quantize_rect(
        dsp,
        source,
        PlaneIndex::Y,
        (x, y, w),
        pred,
        quant,
        None,
        scratch,
    );
    let mut predicted = PlaneViewMut::new(pred, w, w, h).unwrap();
    recon::add(dsp, &mut predicted, levels, quant.scaling());
    let source = source.plane(PlaneIndex::Y).block(x, y, w, h);
    let coded = levels.iter().any(|&v| v != 0);
    if coded {
        let coeff = coeff_snapshot.get_or_insert_with(|| coeff_base.clone());
        crate::coeff::emit_rect(bits, coeff, dsp, levels, (w, h), 0);
    }
    let sse = dsp
        .variance(
            nc_dsp::BlockSize::new(w, h).unwrap(),
            &source,
            &predicted.as_view(),
        )
        .sse;
    (u64::from(sse), coded)
}

/// The directions' SATD proxy for full-RD shortlists: the prediction's
/// SATD against the source plus √λ times the direction's bits.
struct DirectionProxy<'a> {
    dsp: &'a Dsp,
    references: &'a References,
    /// A square block's edges borrowed for the dispatched predictor, which
    /// may write horizontal directions transposed (`None` for a rectangle).
    square: Option<SquareEdges<'a>>,
    source: &'a nc_common::PlaneView<'a>,
    /// A square source transposed: SATD is transpose invariant, so
    /// horizontal directions are ranked in the kernel's transposed layout
    /// without transposing each prediction.
    transposed: [u8; SEARCH_SAMPLES],
    prediction: [u8; SEARCH_SAMPLES],
    sqrt_lambda: f32,
    /// The `intra_mip_flag` context when the SPS enables MIP.
    mip_ctx: Option<usize>,
}

/// The raw and (luma from 8x8) smoothed edges of a square block.
struct SquareEdges<'a> {
    raw: nc_dsp::VvcIntraRefs<'a>,
    smooth: Option<nc_dsp::VvcIntraRefs<'a>>,
}

impl<'a> DirectionProxy<'a> {
    fn new(
        dsp: &'a Dsp,
        references: &'a References,
        source: &'a nc_common::PlaneView<'a>,
        lambda: f32,
    ) -> Self {
        let (w, h) = references.size;
        let mut transposed = [0u8; SEARCH_SAMPLES];
        let square = (w == h).then(|| {
            nc_dsp::transpose_square(source, &mut transposed);
            let borrow_edges = |edges: &'a Edges<SMALL_EDGE>| {
                nc_dsp::VvcIntraRefs::new(w, &edges.top, &edges.left, edges.corner)
            };
            SquareEdges {
                raw: borrow_edges(&references.raw),
                smooth: references.smooth.as_ref().map(borrow_edges),
            }
        });
        Self {
            dsp,
            references,
            square,
            source,
            transposed,
            prediction: [0; SEARCH_SAMPLES],
            sqrt_lambda: lambda.sqrt(),
            mip_ctx: None,
        }
    }

    /// The proxy cost of direction `m` with MPM list `candidates`.
    fn cost(&mut self, m: u8, contexts: &Contexts, candidates: [u8; 6]) -> f32 {
        let (w, h) = self.references.size;
        let mip = crate::mip::Mip::of(m);
        let transposed = if let Some(square) = self.square.as_ref().filter(|_| mip.is_none()) {
            let edges = match square.smooth {
                Some(smooth) if needs_filtered_edges(true, (w, h), m) => smooth,
                _ => square.raw,
            };
            self.dsp.vvc_intra_predict_oriented_with_refs(
                dsp_mode(m, true),
                edges,
                &mut self.prediction[..w * h],
            )
        } else {
            self.references
                .predict(self.dsp, m, &mut self.prediction[..w * h]);
            false
        };
        let predicted = nc_common::PlaneView::new(&self.prediction, w, w, h).unwrap();
        let source_transposed = nc_common::PlaneView::new(&self.transposed, w, w, h).unwrap();
        let source = if transposed {
            &source_transposed
        } else {
            self.source
        };
        self.dsp
            .satd(nc_dsp::BlockSize::new(w, h).unwrap(), source, &predicted) as f32
            + self.sqrt_lambda * luma_mode_bits(contexts, (candidates, self.mip_ctx), m, (w, h))
    }
}

/// The directions [`choose`] prices in full under `search`, for `block`
/// with MPM list `candidates` and `references`.
fn rd_directions(
    dsp: &Dsp,
    (references, source_luma): (&References, &nc_common::PlaneView<'_>),
    contexts: &Contexts,
    candidates: [u8; 6],
    lambda: f32,
    search: DirectionSearch,
) -> Vec<u8> {
    let (modes, rd_candidates) = match search {
        DirectionSearch::DcOnly => return vec![DC],
        DirectionSearch::Ranked {
            angular_candidates,
            coarse_step,
            rd_candidates,
            rd_margin_permille,
        } => {
            let mut proxy = DirectionProxy::new(dsp, references, source_luma, lambda);
            return shortlist_directions(
                angular_candidates,
                coarse_step,
                (rd_candidates, rd_margin_permille),
                |m| proxy.cost(m, contexts, candidates),
            );
        }
        DirectionSearch::Inherited {
            modes: inherited,
            rd_candidates,
        } => {
            let mut modes = vec![PLANAR, DC];
            for &m in inherited.as_slice().iter().chain(&candidates) {
                if !modes.contains(&m) {
                    modes.push(m);
                }
            }
            (modes, rd_candidates)
        }
        DirectionSearch::CoreAndMpm { rd_candidates } => {
            let mut modes = CORE_MODES.to_vec();
            modes.extend(candidates.iter().filter(|m| !CORE_MODES.contains(m)));
            (modes, rd_candidates)
        }
    };
    if rd_candidates == 0 || modes.len() <= rd_candidates {
        return modes;
    }
    let mut proxy = DirectionProxy::new(dsp, references, source_luma, lambda);
    nc_encoder::rank_intra(modes, rd_candidates, |m| {
        proxy.cost(m, contexts, candidates)
    })
    .into_iter()
    .map(|(m, _)| m)
    .collect()
}

/// Exact luma reconstruction SSE plus context-adaptive coefficient and mode
/// bit estimates. Chroma follows separately (`chroma::choose`).
///
/// A 64x64 CU is priced on its top-left 32x32 quadrant, whose references
/// all lie outside the CU. Without 64-point transforms that is its first
/// transform unit: pricing the others would need each candidate's earlier
/// units reconstructed first. (Not measured separately; screened with the
/// 64x64 CTUs, docs/handoff/vvc.md.) With them (`vvc.tx64`) the quadrant
/// stands in for the whole: a 64x64 prediction takes the general scalar
/// predictor (`Dsp::vvc_intra_predict_rect`), and pricing every candidate
/// direction with it cost +7% of a bodycam encode's instructions (CBR 300,
/// 30 frames, x86 callgrind).
/// The shared engine decides intra versus inter; this selects the codec's intra
/// direction, like the codec-local intra choices in the other backends.
/// Returns the best direction, its cost and whether it codes a luma
/// residual, and the runner-up direction (intra sub-partitions try both).
pub(crate) fn choose(
    dsp: &Dsp,
    source: &Source<'_>,
    recon: &Picture,
    grid: Option<&MotionGrid>,
    block: &Block,
    contexts: &Contexts,
    quantizers: &recon::Quantizers,
    lambda: f32,
    (search, mip): (DirectionSearch, Option<crate::mip::Search>),
    scratch: &mut recon::QuantScratch,
) -> LumaChoice {
    let candidates = grid.map_or(mpm(PLANAR, PLANAR), |g| g.intra_mpm(block));
    // MIP is searched on CUs of one transform unit (`mip::Search::tries`).
    let mip = mip.filter(|m| m.tries(block));
    let cu = block;
    let block = &transform_tree::units(cu, transform_tree::MAX_TB_LOG2)
        .next()
        .expect("a CU has a transform unit");
    let references = References::new(recon, grid, PlaneIndex::Y, block, cu);
    let source_luma =
        source
            .plane(PlaneIndex::Y)
            .block(block.x, block.y, block.width(), block.height());
    let mut selected = rd_directions(
        dsp,
        (&references, &source_luma),
        contexts,
        candidates,
        lambda,
        search,
    );
    if let Some(mip) = mip {
        let mut proxy = DirectionProxy::new(dsp, &references, &source_luma, lambda);
        proxy.mip_ctx = Some(mip.ctx);
        let modes =
            crate::mip::Mip::all((block.width(), block.height())).map(crate::mip::Mip::direction);
        let ranked = nc_encoder::rank_intra(modes, mip.rd_candidates, |m: u8| {
            proxy.cost(m, contexts, candidates)
        });
        selected.extend(ranked.into_iter().map(|(m, _)| m));
    }
    let size = (block.width(), block.height());
    let mut costs: Vec<(u8, f32, bool)> = selected
        .into_iter()
        .map(|selected| {
            let mut coeff_snapshot = None;
            let mut bits = BitCost::default();
            match (mip, crate::mip::Mip::of(selected)) {
                (Some(m), Some(_)) => {
                    bits.0 += luma_mode_bits(contexts, (candidates, Some(m.ctx)), selected, size);
                }
                (Some(m), None) => {
                    price_mode(&mut bits, contexts, candidates, selected, false);
                    bits.0 += contexts.mip[m.ctx].bits(false);
                }
                (None, _) => price_mode(&mut bits, contexts, candidates, selected, false),
            }
            let quant = quantizers.plane(PlaneIndex::Y, true);
            let pricing = (
                selected,
                quant,
                &mut bits,
                &contexts.coeff,
                &mut coeff_snapshot,
                &mut *scratch,
            );
            let (distortion, residual) = luma_cost(dsp, source, &references, block, pricing);
            (selected, distortion as f32 + lambda * bits.0, residual)
        })
        .collect();
    costs.sort_by(|a, b| a.1.total_cmp(&b.1));
    let (mode, cost, residual) = costs[0];
    let mut ranked = InheritedModes::default();
    for (slot, &(m, ..)) in ranked.modes.iter_mut().zip(&costs) {
        *slot = m;
        ranked.len += 1;
    }
    LumaChoice {
        mode,
        cost,
        residual,
        runner_up: costs.get(1).map(|&(m, ..)| m),
        ranked,
    }
}

/// A CU's chosen whole-CU luma direction ([`choose`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LumaChoice {
    pub(crate) mode: u8,
    /// Its rate-distortion cost (first transform unit, scaled as `choose`
    /// prices it).
    pub(crate) cost: f32,
    /// Whether it codes a luma residual.
    pub(crate) residual: bool,
    /// The second cheapest direction, if any was priced.
    pub(crate) runner_up: Option<u8>,
    /// The cheapest priced directions, cheapest first (a key leaf's, for
    /// its shapes' parts: [`DirectionSearch::Inherited`]).
    pub(crate) ranked: InheritedModes,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_proxy_margin_keeps_directions_near_the_cheapest() {
        // Planar costs 100, DC 105, every other direction 100 more per step
        // from DC: a 10% margin keeps planar and DC only.
        let proxy = |m: u8| {
            if m == PLANAR {
                100.
            } else {
                105. + 100. * f32::from(m.abs_diff(DC))
            }
        };
        let mut all = shortlist_directions(2, 4, (0, 0), proxy);
        let mut near = shortlist_directions(2, 4, (0, 100), proxy);
        all.sort_unstable();
        near.sort_unstable();
        assert!(all.len() > 2);
        assert_eq!(near, [PLANAR, DC]);
    }

    #[test]
    fn diagonal_content_selects_angular_and_preserves_core_rd_candidates() {
        let mut picture = Picture::new(64, 64, 0).unwrap();
        for plane in PlaneIndex::ALL {
            let mut view = picture.plane_mut(plane).view_mut();
            for y in 0..view.height() {
                for (x, value) in view.row_mut(y).iter_mut().enumerate() {
                    *value = if plane == PlaneIndex::Y {
                        40 + (((x + y) / 4) % 2) as u8 * 160
                    } else {
                        128
                    };
                }
            }
        }
        let dsp = Dsp::new();
        let block = Block::square(16, 16, 4);
        let contexts = Contexts::new(22, false);
        let evaluate = |budget| {
            choose(
                &dsp,
                &nc_common::Source::from(&picture),
                &picture,
                None,
                &block,
                &contexts,
                &recon::Quantizers::defaults(22),
                5.7,
                (
                    DirectionSearch::Ranked {
                        angular_candidates: budget,
                        coarse_step: 2,
                        rd_candidates: 0,
                        rd_margin_permille: 0,
                    },
                    None,
                ),
                &mut recon::QuantScratch::default(),
            )
        };
        let core = evaluate(0);
        let ranked = evaluate(8);
        let exhaustive = evaluate(63);
        assert!(
            !CORE_MODES.contains(&ranked.mode),
            "selected {}",
            ranked.mode
        );
        assert!(
            ranked.cost < core.cost,
            "ranked {} core {}",
            ranked.cost,
            core.cost
        );
        assert!(exhaustive.cost <= ranked.cost);
    }

    #[test]
    fn mpm_lists_are_valid_and_estimates_match_binarization() {
        for left in 0..67 {
            for above in 0..67 {
                let candidates = mpm(left, above);
                let mut sorted = candidates;
                sorted.sort_unstable();
                assert!(sorted.iter().all(|&m| m < 67));
                assert!(sorted.windows(2).all(|v| v[0] != v[1]));
            }
        }
        for left in [0, 1, 2, 18, 34, 50, 66] {
            for above in [0, 1, 2, 18, 34, 50, 66] {
                let candidates = mpm(left, above);
                let contexts = Contexts::new(37, false);
                for selected in 0..67 {
                    let mut snapshot = contexts.clone();
                    let mut bits = BitCost::default();
                    assert_eq!(
                        mode(&mut bits, &mut snapshot, candidates, selected, false).unwrap(),
                        selected
                    );
                    assert!((mode_bits(&contexts, candidates, selected) - bits.0).abs() < 1e-5);
                }
            }
        }
    }
}
