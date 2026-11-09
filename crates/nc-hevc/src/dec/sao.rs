//! Sample adaptive offset: the CTB syntax (H.265 §7.3.8.3, semantics
//! §7.4.9.3) and the picture-level filter (§8.7.3) with slice, tile and
//! picture boundary rules and the PCM / lossless exemptions.

use nc_common::{Picture, PlaneIndex, PlaneView, PlaneViewMut};
use nc_dsp::{Dsp, SAO_EO_NEIGHBOURS};

use super::cabac::Engine;
use super::ctx::{self, Contexts};
use super::picture::{PictureState, flag};

/// `sao_offset_abs` maximum for 8-bit video: `(1 << (Min(bitDepth, 10) − 5)) − 1`.
const MAX_OFFSET: u32 = 7;
/// `sao_band_position` bits.
const BAND_POSITION_BITS: u32 = 5;
/// `sao_eo_class` bits.
const EO_CLASS_BITS: u32 = 2;
/// `bandShift = bitDepth − 5`.
const BAND_SHIFT: u32 = 3;
/// Number of bands.
const BANDS: u8 = 32;
/// `edgeIdx` remapping of §8.7.3.2: 0, 1, 2 become 1, 2, 0.
const EDGE_REMAP: [usize; 5] = [1, 2, 0, 3, 4];

/// `SaoTypeIdx` and its parameters for one component of a CTB.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Kind {
    #[default]
    Off,
    /// Band offset from `sao_band_position`.
    Band(u8),
    /// Edge offset of `SaoEoClass`.
    Edge(u8),
}

/// One component's SAO: kind and `SaoOffsetVal[1..=4]`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Component {
    pub kind: Kind,
    pub offsets: [i8; 4],
}

/// The SAO parameters of a CTB, per component.
pub(super) type CtbSao = [Component; 3];

/// Where the CTB being parsed sits relative to its slice and tile.
#[derive(Debug, Clone, Copy)]
pub(super) struct Neighbours {
    /// Left / above CTB in the same slice and tile: merge candidates.
    pub left: Option<usize>,
    pub up: Option<usize>,
    /// `slice_sao_luma_flag`, `slice_sao_chroma_flag`.
    pub enabled: [bool; 2],
}

/// `sao(rx, ry)` (§7.3.8.3) for the CTB at raster address `ctb`.
pub(super) fn parse(
    e: &mut Engine<'_>,
    ctx: &mut Contexts,
    pic: &mut PictureState,
    ctb: usize,
    n: Neighbours,
) {
    if let Some(left) = n.left
        && e.bin(ctx.at(ctx::SAO_MERGE, 0))
    {
        pic.sao[ctb] = pic.sao[left];
        return;
    }
    if let Some(up) = n.up
        && e.bin(ctx.at(ctx::SAO_MERGE, 0))
    {
        pic.sao[ctb] = pic.sao[up];
        return;
    }
    let mut sao = CtbSao::default();
    for c in 0..3 {
        if !n.enabled[usize::from(c > 0)] {
            continue;
        }
        // Cr shares Cb's type and edge class.
        let kind = if c == 2 {
            sao[1].kind
        } else if !e.bin(ctx.at(ctx::SAO_TYPE, 0)) {
            Kind::Off
        } else if e.bypass() {
            Kind::Edge(0)
        } else {
            Kind::Band(0)
        };
        if kind == Kind::Off {
            continue;
        }
        let mut magnitudes = [0i8; 4];
        for m in &mut magnitudes {
            let mut v = 0;
            while v < MAX_OFFSET && e.bypass() {
                v += 1;
            }
            *m = v as i8;
        }
        let mut component = Component {
            kind,
            offsets: magnitudes,
        };
        match kind {
            Kind::Band(_) => {
                for o in &mut component.offsets {
                    if *o != 0 && e.bypass() {
                        *o = -*o;
                    }
                }
                component.kind = Kind::Band(e.bypass_bits(BAND_POSITION_BITS) as u8);
            }
            Kind::Edge(class) => {
                // Categories 1 and 2 add, 3 and 4 subtract (§7.4.9.3.2).
                component.offsets[2] = -component.offsets[2];
                component.offsets[3] = -component.offsets[3];
                let class = if c == 0 || c == 1 {
                    e.bypass_bits(EO_CLASS_BITS) as u8
                } else {
                    class
                };
                component.kind = Kind::Edge(class);
            }
            Kind::Off => {}
        }
        sao[c] = component;
    }
    pic.sao[ctb] = sao;
}

/// Apply SAO to the deblocked picture (§8.7.3).
pub(super) fn apply(dsp: &Dsp, pic: &mut PictureState, tiles_cross: bool) {
    if !pic
        .sao
        .iter()
        .any(|s| s.iter().any(|c| c.kind != Kind::Off))
    {
        return;
    }
    let source = pic.samples.clone();
    let layout = &pic.layout;
    let any_exempt = pic.info.iter().any(|b| b.flags & flag::NO_FILTER != 0);
    for ctb in 0..layout.ctb_w * layout.ctb_h {
        let params = pic.sao[ctb];
        if params.iter().all(|c| c.kind == Kind::Off) {
            continue;
        }
        let allowed = neighbour_ctbs(pic, ctb, tiles_cross);
        for (c, plane) in PlaneIndex::ALL.into_iter().enumerate() {
            let component = params[c];
            if component.kind == Kind::Off {
                continue;
            }
            let shift = usize::from(c > 0);
            filter_ctb(
                dsp, pic, &source, plane, shift, ctb, component, &allowed, any_exempt,
            );
        }
    }
}

/// Whether each of the 3x3 CTBs around `ctb` (row-major, `[1][1]` itself)
/// may be read by its edge offsets: not across a slice or tile boundary
/// whose loop filtering is disabled (§8.7.3.2). Positions outside the
/// picture count as allowed here; picture bounds are checked separately.
fn neighbour_ctbs(pic: &PictureState, ctb: usize, tiles_cross: bool) -> [[bool; 3]; 3] {
    let layout = &pic.layout;
    let (cx, cy) = (ctb % layout.ctb_w, ctb / layout.ctb_w);
    let slice_of = |c: usize| {
        let x = (c % layout.ctb_w) << layout.log2_ctb;
        let y = (c / layout.ctb_w) << layout.log2_ctb;
        usize::from(pic.info[pic.block(x, y)].slice.saturating_sub(1))
    };
    let own = slice_of(ctb);
    let mut allowed = [[false; 3]; 3];
    for (dy, row) in allowed.iter_mut().enumerate() {
        for (dx, a) in row.iter_mut().enumerate() {
            let (nx, ny) = (cx as isize + dx as isize - 1, cy as isize + dy as isize - 1);
            if nx < 0 || ny < 0 || nx as usize >= layout.ctb_w || ny as usize >= layout.ctb_h {
                *a = true;
                continue;
            }
            let n = ny as usize * layout.ctb_w + nx as usize;
            let other = slice_of(n);
            // The later slice's flag governs a slice boundary.
            let slice_ok = other == own
                || if other < own {
                    pic.slices[own].loop_filter_across_slices
                } else {
                    pic.slices[other].loop_filter_across_slices
                };
            let tile_ok = tiles_cross || layout.tile_of[n] == layout.tile_of[ctb];
            *a = slice_ok && tile_ok;
        }
    }
    allowed
}

/// SAO of one component of one CTB.
#[allow(clippy::too_many_arguments)]
fn filter_ctb(
    dsp: &Dsp,
    pic: &mut PictureState,
    source: &Picture,
    plane: PlaneIndex,
    shift: usize,
    ctb: usize,
    component: Component,
    allowed: &[[bool; 3]; 3],
    any_exempt: bool,
) {
    let layout = &pic.layout;
    let size = (1usize << layout.log2_ctb) >> shift;
    let (pw, ph) = (pic.width >> shift, pic.height >> shift);
    let x0 = (ctb % layout.ctb_w) * size;
    let y0 = (ctb / layout.ctb_w) * size;
    let (x1, y1) = ((x0 + size).min(pw), (y0 + size).min(ph));
    let src = source.plane(plane).view();
    let exempt: Vec<bool> = if any_exempt {
        let mut v = Vec::with_capacity((x1 - x0) * (y1 - y0));
        for y in y0..y1 {
            for x in x0..x1 {
                v.push(pic.info[pic.block(x << shift, y << shift)].flags & flag::NO_FILTER != 0);
            }
        }
        v
    } else {
        Vec::new()
    };
    let any_exempt = exempt.iter().any(|&e| e);
    let mut dst = pic.samples.plane_mut(plane).view_mut();
    let offsets = component.offsets.map(i32::from);
    match component.kind {
        Kind::Off => {}
        Kind::Band(position) => {
            let mut table = [0usize; BANDS as usize];
            for k in 0..4u8 {
                table[usize::from((k + position) % BANDS)] = usize::from(k) + 1;
            }
            for y in y0..y1 {
                let row = src.row(y);
                let out = dst.row_mut(y);
                for x in x0..x1 {
                    if any_exempt && exempt[(y - y0) * (x1 - x0) + x - x0] {
                        continue;
                    }
                    let s = row[x];
                    let band = table[usize::from(s >> BAND_SHIFT)];
                    if band != 0 {
                        out[x] = (i32::from(s) + offsets[band - 1]).clamp(0, 255) as u8;
                    }
                }
            }
        }
        Kind::Edge(class) if !any_exempt && allowed.iter().flatten().all(|&a| a) => {
            // Nothing restricts the neighbours but the picture edge: the
            // nc-dsp kernel over the CTB less the samples whose neighbours
            // leave the picture.
            let [(ax, ay), (bx, by)] = SAO_EO_NEIGHBOURS[usize::from(class)];
            let reach =
                |a: isize, b: isize| (usize::from(a < 0 || b < 0), usize::from(a > 0 || b > 0));
            let (left, right) = reach(ax, bx);
            let (top, bottom) = reach(ay, by);
            let rect = (
                x0.max(left),
                y0.max(top),
                x1.min(pw - right),
                y1.min(ph - bottom),
            );
            dsp.sao_edge_apply(class, component.offsets, &src, &mut dst, rect);
        }
        Kind::Edge(class) => {
            let area = Area {
                x0,
                y0,
                x1,
                y1,
                size,
                pw,
                ph,
            };
            edge_checked(&src, &mut dst, area, &exempt, class, offsets, allowed);
        }
    }
}

/// One CTB's samples of a plane and the plane's size.
#[derive(Debug, Clone, Copy)]
struct Area {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    size: usize,
    pw: usize,
    ph: usize,
}

/// Edge offset of a CTB whose neighbours are restricted by slice or tile
/// boundaries or that holds exempt (PCM, lossless) samples: each sample on
/// the CTB border checks its neighbours.
fn edge_checked(
    src: &PlaneView<'_>,
    dst: &mut PlaneViewMut<'_>,
    area: Area,
    exempt: &[bool],
    class: u8,
    offsets: [i32; 4],
    allowed: &[[bool; 3]; 3],
) {
    let Area {
        x0,
        y0,
        x1,
        y1,
        size,
        pw,
        ph,
    } = area;
    let any_exempt = !exempt.is_empty();
    let [(ax, ay), (bx, by)] = SAO_EO_NEIGHBOURS[usize::from(class)];
    let region = |v: isize, lo: usize, hi: usize| -> usize {
        if v < lo as isize {
            0
        } else if v >= hi as isize {
            2
        } else {
            1
        }
    };
    let row_at = |v: isize| src.row(v.clamp(0, ph as isize - 1) as usize);
    for y in y0..y1 {
        // Only samples on the CTB's border can have a neighbour
        // outside it; interior ones skip the checks.
        let border_row = y == y0 || y + 1 == y1;
        let (row_a, row, row_b) = (row_at(y as isize + ay), src.row(y), row_at(y as isize + by));
        let out = dst.row_mut(y);
        for x in x0..x1 {
            if any_exempt && exempt[(y - y0) * (x1 - x0) + x - x0] {
                continue;
            }
            let (xa, xb) = (x as isize + ax, x as isize + bx);
            let border = border_row || x == x0 || x + 1 == x1;
            let ok = |xn: isize, yn: isize| {
                xn >= 0
                    && yn >= 0
                    && (xn as usize) < pw
                    && (yn as usize) < ph
                    && allowed[region(yn, y0, y0 + size)][region(xn, x0, x0 + size)]
            };
            if border && !(ok(xa, y as isize + ay) && ok(xb, y as isize + by)) {
                continue;
            }
            let s = i32::from(row[x]);
            let a = i32::from(row_a[xa as usize]);
            let b = i32::from(row_b[xb as usize]);
            let edge = EDGE_REMAP[(2 + (s - a).signum() + (s - b).signum()) as usize];
            if edge != 0 {
                out[x] = (s + offsets[edge - 1]).clamp(0, 255) as u8;
            }
        }
    }
}
