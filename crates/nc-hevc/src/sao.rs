//! Sample adaptive offset, edge offset only (HEVC §7.3.8.3, §8.7.3).
//!
//! Per CTB and component, SAO classifies every deblocked sample by its two
//! neighbours along one of four directions (the edge-offset class) into
//! "local minimum, concave edge, convex edge, local maximum" (categories 1
//! to 4) and adds a per-category offset — positive for 1 and 2, negative
//! for 3 and 4. Cb and Cr share their class; each has its own offsets.
//!
//! The encoder's choice follows SVT-AV1's cheap CDEF strength reuse
//! (`docs/reference/svt-av1-m12-rtc.md` §4): on *search* frames (key frames
//! and every [`SEARCH_INTERVAL`]-th frame) every class is evaluated; other
//! frames reuse the class chosen for the co-located CTB on the last search
//! frame and only derive its offsets. Offsets are the rounded mean
//! difference to the source per category; a CTB uses SAO, merges with its
//! left or upper neighbour's parameters, or turns SAO off, whichever costs
//! least in squared error plus λ times the signalling bits.

use nc_common::{Picture, PlaneIndex};

use crate::cabac::CabacWriter;
use crate::contexts::Contexts;
use crate::headers::LOG2_CTB;

/// Edge-offset classes (`sao_eo_class`): neighbour displacements `(a, b)`.
const CLASS_NEIGHBOURS: [[(isize, isize); 2]; 4] = [
    [(-1, 0), (1, 0)],  // 0: horizontal
    [(0, -1), (0, 1)],  // 1: vertical
    [(-1, -1), (1, 1)], // 2: 135°
    [(1, -1), (-1, 1)], // 3: 45°
];
/// Number of edge-offset classes.
const CLASSES: usize = 4;
/// Categories with an offset (1..4; 0 means no change).
const CATEGORIES: usize = 4;
/// Largest `sao_offset_abs` for 8-bit video: `(1 << (8 − 5)) − 1`.
const MAX_OFFSET: i32 = 7;
/// Search all classes every this many frames (and on key frames).
pub const SEARCH_INTERVAL: u64 = 4;

/// Edge-offset parameters of one component, or of chroma (shared class).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EdgeOffset {
    /// `sao_eo_class`.
    pub class: u8,
    /// Offsets of categories 1..4 per component (Y, or Cb and Cr), signed
    /// as applied: 1 and 2 are ≥ 0, 3 and 4 are ≤ 0.
    pub offsets: [[i8; CATEGORIES]; 2],
}

/// SAO parameters of one CTB.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CtbSao {
    /// Luma edge offset, `None` for off.
    pub luma: Option<EdgeOffset>,
    /// Chroma edge offset (Cb and Cr), `None` for off.
    pub chroma: Option<EdgeOffset>,
}

/// How a CTB's parameters are signalled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// `sao_merge_left_flag`: copy the left CTB.
    MergeLeft,
    /// `sao_merge_up_flag`: copy the CTB above.
    MergeUp,
    /// Coded explicitly.
    Explicit,
}

/// The SAO decision of a picture.
#[derive(Debug, Clone, Default)]
pub struct PictureSao {
    /// Per CTB in raster order: parameters and how they are signalled.
    pub ctbs: Vec<(CtbSao, Signal)>,
    /// CTB columns.
    pub cols: usize,
}

/// Sum of (source − deblocked) and sample count per category, per class.
#[derive(Debug, Clone, Copy, Default)]
struct ClassStats {
    sum: [i64; CATEGORIES],
    count: [i64; CATEGORIES],
}

impl ClassStats {
    /// Best offsets and the squared-error change they give.
    fn best_offsets(&self) -> ([i8; CATEGORIES], i64) {
        let mut offsets = [0i8; CATEGORIES];
        let mut delta = 0;
        for (cat, offset) in offsets.iter_mut().enumerate() {
            let n = self.count[cat];
            if n == 0 {
                continue;
            }
            let mean = (self.sum[cat] as f64 / n as f64).round() as i32;
            // Categories 1, 2 only brighten; 3, 4 only darken (§7.4.9.3.2).
            let o = if cat < 2 {
                mean.clamp(0, MAX_OFFSET)
            } else {
                mean.clamp(-MAX_OFFSET, 0)
            };
            *offset = o as i8;
            delta += self.delta(cat, o);
        }
        (offsets, delta)
    }

    /// Squared-error change of applying offset `o` to category `cat`.
    fn delta(&self, cat: usize, o: i32) -> i64 {
        let o = i64::from(o);
        self.count[cat] * o * o - 2 * o * self.sum[cat]
    }

    fn delta_of(&self, offsets: [i8; CATEGORIES]) -> i64 {
        (0..CATEGORIES)
            .map(|c| self.delta(c, i32::from(offsets[c])))
            .sum()
    }
}

/// Category (0 = none, 1..4) of the sample `c` with neighbours `a`, `b`
/// (§8.7.3.2: `edgeIdx = 2 + Sign(c − a) + Sign(c − b)`, remapped so that
/// 0, 1, 2 become 1, 2, 0).
fn category(c: u8, a: u8, b: u8) -> usize {
    let edge = 2 + i32::from(c).cmp(&i32::from(a)) as i32 + i32::from(c).cmp(&i32::from(b)) as i32;
    match edge {
        0 => 1,
        1 => 2,
        2 => 0,
        e => e as usize,
    }
}

/// Visit every sample of the CTB `(cx, cy)` (in plane samples, side `ctb`)
/// that has both neighbours of `class` inside the picture.
fn for_each_sample(
    plane: &nc_common::Plane,
    cx: usize,
    cy: usize,
    ctb: usize,
    class: usize,
    mut f: impl FnMut(usize, usize, usize),
) {
    let (w, h) = (plane.width(), plane.height());
    let view = plane.view();
    let [(ax, ay), (bx, by)] = CLASS_NEIGHBOURS[class];
    for y in cy..(cy + ctb).min(h) {
        let inside_y = |d: isize| (y as isize + d) >= 0 && ((y as isize + d) as usize) < h;
        if !inside_y(ay) || !inside_y(by) {
            continue;
        }
        let (row, row_a, row_b) = (
            view.row(y),
            view.row((y as isize + ay) as usize),
            view.row((y as isize + by) as usize),
        );
        // Columns whose two neighbours are inside the picture.
        let x0 = cx.max(usize::from(ax < 0 || bx < 0));
        let x1 = (cx + ctb).min(w - usize::from(ax > 0 || bx > 0));
        for (x, &c) in row.iter().enumerate().take(x1).skip(x0) {
            let (xa, xb) = ((x as isize + ax) as usize, (x as isize + bx) as usize);
            let cat = category(c, row_a[xa], row_b[xb]);
            if cat != 0 {
                f(x, y, cat - 1);
            }
        }
    }
}

/// Edge-offset statistics of one CTB of one plane for `class`.
fn stats(
    source: &nc_common::Plane,
    deblocked: &nc_common::Plane,
    cx: usize,
    cy: usize,
    ctb: usize,
    class: usize,
) -> ClassStats {
    let (src, rec) = (source.view(), deblocked.view());
    let mut s = ClassStats::default();
    for_each_sample(deblocked, cx, cy, ctb, class, |x, y, cat| {
        s.sum[cat] += i64::from(src.row(y)[x]) - i64::from(rec.row(y)[x]);
        s.count[cat] += 1;
    });
    s
}

/// Approximate bits of explicit edge-offset parameters for one component
/// (type, class, four truncated-unary offsets).
fn edge_bits(offsets: &[[i8; CATEGORIES]], with_class: bool) -> f64 {
    let type_and_class = 2.0 + if with_class { 2.0 } else { 0.0 };
    let offset_bits: f64 = offsets
        .iter()
        .flatten()
        .map(|&o| f64::from(i32::from(o).abs().min(MAX_OFFSET - 1) + 1))
        .sum();
    type_and_class + offset_bits
}

/// Decide the SAO parameters of a picture from the deblocked
/// reconstruction. `reuse` is the per-CTB classes of the last search frame
/// (`None` on a search frame).
pub fn decide(
    source: &Picture,
    deblocked: &Picture,
    lambda: f64,
    reuse: Option<&[(Option<u8>, Option<u8>)]>,
) -> PictureSao {
    let ctb = 1usize << LOG2_CTB;
    let (w, h) = (deblocked.width(), deblocked.height());
    let cols = w.div_ceil(ctb);
    let rows = h.div_ceil(ctb);
    let mut ctbs: Vec<(CtbSao, Signal)> = Vec::with_capacity(cols * rows);
    for ry in 0..rows {
        for rx in 0..cols {
            let index = ry * cols + rx;
            let (reuse_luma, reuse_chroma) = reuse.map_or((None, None), |r| r[index]);
            let luma_component = Component {
                source,
                deblocked,
                planes: &[PlaneIndex::Y],
                rect: (rx * ctb, ry * ctb, ctb),
            };
            let chroma_component = Component {
                source,
                deblocked,
                planes: &[PlaneIndex::U, PlaneIndex::V],
                rect: (rx * ctb / 2, ry * ctb / 2, ctb / 2),
            };
            let (luma, mut luma_stats) = decide_component(
                &luma_component,
                lambda,
                reuse.map_or(Classes::Search, |_| Classes::reuse(reuse_luma)),
            );
            let (chroma, mut chroma_stats) = decide_component(
                &chroma_component,
                lambda,
                reuse.map_or(Classes::Search, |_| Classes::reuse(reuse_chroma)),
            );
            let own = CtbSao { luma, chroma };
            // Cost of the CTB's own parameters vs copying a neighbour's.
            let mut cost_of = |p: &CtbSao| -> f64 {
                cost_with(p.luma, &mut luma_stats, &luma_component)
                    + cost_with(p.chroma, &mut chroma_stats, &chroma_component)
            };
            let own_bits = edge_bits_of(&own);
            let own_cost = cost_of(&own)
                + lambda * (own_bits + f64::from(u8::from(rx > 0)) + f64::from(u8::from(ry > 0)));
            let mut choice = (own, Signal::Explicit, own_cost);
            if rx > 0 {
                let left = ctbs[index - 1].0;
                let c = cost_of(&left) + lambda;
                if c < choice.2 {
                    choice = (left, Signal::MergeLeft, c);
                }
            }
            if ry > 0 {
                let up = ctbs[index - cols].0;
                let c = cost_of(&up) + lambda * f64::from(1 + u8::from(rx > 0));
                if c < choice.2 {
                    choice = (up, Signal::MergeUp, c);
                }
            }
            ctbs.push((choice.0, choice.1));
        }
    }
    PictureSao { ctbs, cols }
}

/// Which edge-offset classes to evaluate for a component of a CTB.
#[derive(Debug, Clone, Copy)]
enum Classes {
    /// All four (a search frame).
    Search,
    /// Only the class reused from the last search frame.
    Only(u8),
    /// None: SAO was off there on the last search frame.
    Off,
}

impl Classes {
    fn reuse(class: Option<u8>) -> Self {
        class.map_or(Classes::Off, Classes::Only)
    }
}

/// Per-class statistics of a component's planes (one or two); `None` for
/// a class not evaluated (a reuse frame evaluates only the reused class).
type ComponentStats = [Option<[ClassStats; 2]>; CLASSES];

/// One component of one CTB: the planes and their CTB rectangle.
struct Component<'a> {
    source: &'a Picture,
    deblocked: &'a Picture,
    planes: &'a [PlaneIndex],
    rect: (usize, usize, usize),
}

impl Component<'_> {
    fn stats(&self, class: usize) -> [ClassStats; 2] {
        let (cx, cy, ctb) = self.rect;
        let mut out = [ClassStats::default(); 2];
        for (o, &plane) in out.iter_mut().zip(self.planes) {
            *o = stats(
                self.source.plane(plane),
                self.deblocked.plane(plane),
                cx,
                cy,
                ctb,
                class,
            );
        }
        out
    }
}

/// Squared-error change of applying `p` (a neighbour's parameters when
/// costing a merge); statistics of a class not yet evaluated are gathered
/// here, so a merge is never costed against missing statistics.
fn cost_with(p: Option<EdgeOffset>, stats: &mut ComponentStats, component: &Component) -> f64 {
    p.map_or(0.0, |e| {
        let class = usize::from(e.class);
        let s = *stats[class].get_or_insert_with(|| component.stats(class));
        (s[0].delta_of(e.offsets[0]) + s[1].delta_of(e.offsets[1])) as f64
    })
}

fn edge_bits_of(p: &CtbSao) -> f64 {
    let luma = p.luma.map_or(1.0, |e| edge_bits(&e.offsets[..1], true));
    let chroma = p.chroma.map_or(1.0, |e| edge_bits(&e.offsets, true));
    luma + chroma
}

/// The best edge offset (or off) for one component of one CTB, and the
/// statistics of every class computed (for merge costing).
fn decide_component(
    component: &Component,
    lambda: f64,
    classes: Classes,
) -> (Option<EdgeOffset>, ComponentStats) {
    let mut all = ComponentStats::default();
    let classes: Vec<usize> = match classes {
        Classes::Search => (0..CLASSES).collect(),
        Classes::Only(c) => vec![usize::from(c)],
        Classes::Off => vec![],
    };
    // Off costs the one-bin type.
    let mut best: (Option<EdgeOffset>, f64) = (None, lambda);
    for class in classes {
        let mut offsets = [[0i8; CATEGORIES]; 2];
        let mut delta = 0;
        let s = component.stats(class);
        for (i, s) in s.iter().enumerate().take(component.planes.len()) {
            let (o, d) = s.best_offsets();
            offsets[i] = o;
            delta += d;
        }
        all[class] = Some(s);
        let bits = edge_bits(&offsets[..component.planes.len()], true);
        let cost = delta as f64 + lambda * bits;
        if cost < best.1 {
            best = (
                Some(EdgeOffset {
                    class: class as u8,
                    offsets,
                }),
                cost,
            );
        }
    }
    (best.0, all)
}

/// Apply `sao` to `recon` (deblocked on entry, SAO output on return).
/// Classification reads the deblocked samples (§8.7.3.1), so a copy of
/// each plane is taken first.
pub fn apply(recon: &mut Picture, sao: &PictureSao) {
    let ctb = 1usize << LOG2_CTB;
    for plane in [PlaneIndex::Y, PlaneIndex::U, PlaneIndex::V] {
        let shift = usize::from(plane != PlaneIndex::Y);
        let input = recon.plane(plane).clone();
        let mut out = recon.plane_mut(plane).view_mut();
        for (index, (params, _)) in sao.ctbs.iter().enumerate() {
            let edge = if plane == PlaneIndex::Y {
                params.luma
            } else {
                params.chroma
            };
            let Some(e) = edge else { continue };
            let offsets = e.offsets[usize::from(plane == PlaneIndex::V)];
            let (cx, cy) = (
                ((index % sao.cols) * ctb) >> shift,
                ((index / sao.cols) * ctb) >> shift,
            );
            for_each_sample(
                &input,
                cx,
                cy,
                ctb >> shift,
                usize::from(e.class),
                |x, y, cat| {
                    let v = &mut out.row_mut(y)[x];
                    *v = (i32::from(*v) + i32::from(offsets[cat])).clamp(0, 255) as u8;
                },
            );
        }
    }
}

/// The per-CTB classes `(luma, chroma)` of a decision, for reuse.
#[must_use]
pub fn classes(sao: &PictureSao) -> Vec<(Option<u8>, Option<u8>)> {
    sao.ctbs
        .iter()
        .map(|(p, _)| (p.luma.map(|e| e.class), p.chroma.map(|e| e.class)))
        .collect()
}

/// `sao()` syntax of the CTB at CTB position `(rx, ry)` (§7.3.8.3), with
/// both slice SAO flags set.
pub fn write(w: &mut CabacWriter, ctx: &mut Contexts, sao: &PictureSao, rx: usize, ry: usize) {
    let (params, signal) = sao.ctbs[ry * sao.cols + rx];
    if rx > 0 {
        w.encode_bin(&mut ctx.sao_merge_flag, signal == Signal::MergeLeft);
        if signal == Signal::MergeLeft {
            return;
        }
    }
    if ry > 0 {
        w.encode_bin(&mut ctx.sao_merge_flag, signal == Signal::MergeUp);
        if signal == Signal::MergeUp {
            return;
        }
    }
    write_component(w, ctx, params.luma, 1);
    write_component(w, ctx, params.chroma, 2);
}

/// Type, offsets and class of luma (`planes` 1) or chroma (Cb then Cr; Cr
/// inherits type and class).
fn write_component(
    w: &mut CabacWriter,
    ctx: &mut Contexts,
    edge: Option<EdgeOffset>,
    planes: usize,
) {
    // sao_type_idx: truncated rice cMax 2, first bin context coded.
    w.encode_bin(&mut ctx.sao_type_idx, edge.is_some());
    let Some(e) = edge else { return };
    w.encode_bypass(1, 1); // second bin: edge (2) rather than band (1)
    for (component, offsets) in e.offsets[..planes].iter().enumerate() {
        for &o in offsets {
            // sao_offset_abs: truncated unary, cMax 7, bypass.
            let a = i32::from(o).unsigned_abs();
            for _ in 0..a {
                w.encode_bypass(1, 1);
            }
            if a < MAX_OFFSET as u32 {
                w.encode_bypass(0, 1);
            }
        }
        if component == 0 {
            // sao_eo_class_luma / sao_eo_class_chroma (FL, 2 bits).
            w.encode_bypass(u32::from(e.class), 2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn categories_follow_the_specification() {
        assert_eq!(category(10, 20, 20), 1); // local minimum
        assert_eq!(category(10, 10, 20), 2); // concave edge
        assert_eq!(category(10, 10, 10), 0); // flat
        assert_eq!(category(20, 20, 10), 3); // convex edge
        assert_eq!(category(20, 10, 10), 4); // local maximum
    }
}
