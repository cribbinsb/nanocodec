//! Inter sample prediction (H.265 §8.5.3.3): fractional sample
//! interpolation at 14-bit intermediate precision (§8.5.3.3.3) and the
//! default and explicit weighted sample prediction (§8.5.3.3.4).
//!
//! Uni-directional prediction with default weights is the encoder's case;
//! it goes through the nc-dsp kernels (`crate::inter`) whenever the block
//! splits into power-of-two pieces, which gives the same samples. Bi-
//! prediction, explicit weights and 2- or 6-sample chroma sides use the
//! scalar path here.

#![allow(
    clippy::many_single_char_names,
    reason = "H.265 sample and block variables keep their specification names (x, y, w, h, n)"
)]

use nc_common::{Picture, Plane, PlaneIndex};
use nc_dsp::Dsp;
use nc_encoder::Mv;

use super::slice::Weight;

/// Luma interpolation filter `fL[xFrac]` (Table 8-11).
const LUMA_FILTER: [[i32; 8]; 4] = [
    [0, 0, 0, 64, 0, 0, 0, 0],
    [-1, 4, -10, 58, 17, -5, 1, 0],
    [-1, 4, -11, 40, 40, -11, 4, -1],
    [0, 1, -5, 17, 58, -10, 4, -1],
];
/// Chroma interpolation filter `fC[xFrac]` (Table 8-12).
const CHROMA_FILTER: [[i32; 4]; 8] = [
    [0, 64, 0, 0],
    [-2, 58, 10, -2],
    [-4, 54, 16, -2],
    [-6, 46, 28, -4],
    [-4, 36, 36, -4],
    [-4, 28, 46, -6],
    [-2, 16, 54, -4],
    [-2, 10, 58, -2],
];
/// `shift2` (second interpolation stage) and `shift3` (integer samples
/// raised to 14 bits) for 8-bit samples.
const SHIFT2: u32 = 6;
const SHIFT3: u32 = 6;
/// `shift1 = 14 − bitDepth` of weighted prediction, `shift2 = 15 − bitDepth`.
const UNI_SHIFT: u32 = 6;
const BI_SHIFT: u32 = 7;

/// One list's contribution to a prediction block.
#[derive(Debug, Clone, Copy)]
pub(super) struct Source<'a> {
    pub picture: &'a Picture,
    pub mv: Mv,
    /// Explicit weights, `None` for default weighted prediction.
    pub weight: Option<Weight>,
}

/// Explicit weighting denominators (`luma_log2_weight_denom`,
/// `ChromaLog2WeightDenom`).
pub(super) type Denominators = [u32; 2];

/// Working memory reused across prediction blocks, so that no block pays
/// for clearing buffers it overwrites anyway.
#[derive(Debug, Default)]
pub(super) struct Buffers {
    samples: Vec<u8>,
    preds: [Vec<i16>; 2],
}

/// A buffer of at least `len` elements; contents are stale.
fn at_least<T: Copy + Default>(v: &mut Vec<T>, len: usize) -> &mut [T] {
    if v.len() < len {
        v.resize(len, T::default());
    }
    &mut v[..len]
}

/// Predict the `w`x`h` luma block at `(x, y)` and its chroma into `dst`
/// from one or two sources.
pub(super) fn predict(
    dsp: &Dsp,
    buffers: &mut Buffers,
    dst: &mut Picture,
    (x, y): (usize, usize),
    (w, h): (usize, usize),
    sources: &[Source<'_>],
    denominators: Denominators,
) {
    let explicit = sources.iter().any(|s| s.weight.is_some());
    for (c, plane) in PlaneIndex::ALL.into_iter().enumerate() {
        let shift = usize::from(c > 0);
        let (px, py, pw, ph) = (x >> shift, y >> shift, w >> shift, h >> shift);
        if sources.len() == 1
            && !explicit
            && fast_uni(
                dsp,
                &mut buffers.samples,
                sources[0].picture.plane(plane),
                dst.plane_mut(plane),
                (px, py),
                (pw, ph),
                sources[0].mv,
                c > 0,
            )
        {
            continue;
        }
        for (pred, source) in buffers.preds.iter_mut().zip(sources) {
            interpolate(
                source.picture.plane(plane),
                (px, py),
                (pw, ph),
                source.mv,
                c > 0,
                at_least(pred, pw * ph),
            );
        }
        let [first, second] = &buffers.preds;
        let preds = [
            &first[..],
            if sources.len() == 2 {
                &second[..]
            } else {
                &first[..]
            },
        ];
        let mut view = dst.plane_mut(plane).view_mut();
        let denom = denominators[usize::from(c > 0)];
        let weights = [0, 1].map(|i| sources.get(i).and_then(|s| s.weight).unwrap_or_default());
        for row in 0..ph {
            let out = &mut view.row_mut(py + row)[px..px + pw];
            let a = &preds[0][row * pw..(row + 1) * pw];
            let b = &preds[1][row * pw..(row + 1) * pw];
            for (i, o) in out.iter_mut().enumerate() {
                let (pa, pb) = (i32::from(a[i]), i32::from(b[i]));
                *o = clip(if explicit {
                    if sources.len() == 2 {
                        explicit_bi(pa, pb, &weights[0], &weights[1], c, denom)
                    } else {
                        explicit_uni(pa, &weights[0], c, denom)
                    }
                } else if sources.len() == 2 {
                    (pa + pb + (1 << (BI_SHIFT - 1))) >> BI_SHIFT
                } else {
                    (pa + (1 << (UNI_SHIFT - 1))) >> UNI_SHIFT
                });
            }
        }
    }
}

/// Equation 8-252 (explicit, one list).
fn explicit_uni(p: i32, w: &Weight, c: usize, denom: u32) -> i32 {
    let log2wd = denom + UNI_SHIFT;
    ((p * w.weight[c] + (1 << (log2wd - 1))) >> log2wd) + w.offset[c]
}

/// Equation 8-253 (explicit, both lists).
fn explicit_bi(a: i32, b: i32, w0: &Weight, w1: &Weight, c: usize, denom: u32) -> i32 {
    let log2wd = denom + UNI_SHIFT;
    (a * w0.weight[c] + b * w1.weight[c] + ((w0.offset[c] + w1.offset[c] + 1) << log2wd))
        >> (log2wd + 1)
}

fn clip(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

/// Default uni-prediction through the nc-dsp kernels, when both sides
/// split into power-of-two pieces of at least 4 samples (interpolation is
/// separable per sample, so pieces predict exactly as the whole block).
/// Returns whether it ran.
fn fast_uni(
    dsp: &Dsp,
    buffer: &mut Vec<u8>,
    reference: &Plane,
    dst: &mut Plane,
    (x, y): (usize, usize),
    (w, h): (usize, usize),
    mv: Mv,
    chroma: bool,
) -> bool {
    let pieces = |n: usize| -> Option<[usize; 2]> {
        match n {
            4 | 8 | 16 | 32 | 64 => Some([n, 0]),
            12 | 24 | 48 => Some([n * 2 / 3, n / 3]),
            _ => None,
        }
    };
    let (Some(ws), Some(hs)) = (pieces(w), pieces(h)) else {
        return false;
    };
    let mut view = dst.view_mut();
    let mut oy = 0;
    for ph in hs.into_iter().filter(|&n| n > 0) {
        let mut ox = 0;
        for pw in ws.into_iter().filter(|&n| n > 0) {
            let out = at_least(buffer, pw * ph);
            let (bx, by) = (x + ox, y + oy);
            if chroma {
                crate::inter::predict_chroma(dsp, reference, bx, by, pw, ph, mv, out);
            } else {
                crate::inter::predict_luma(dsp, reference, bx, by, pw, ph, mv, out);
            }
            for (r, line) in out.chunks_exact(pw).enumerate() {
                view.row_mut(by + r)[bx..bx + pw].copy_from_slice(line);
            }
            ox += pw;
        }
        oy += ph;
    }
    true
}

/// 14-bit prediction samples `predSamplesLX` of a `w`x`h` block at plane
/// position `(x, y)` displaced by `mv` (§8.5.3.3.3.1 luma, .3.3.3.2
/// chroma), reading reference samples clamped to the picture.
fn interpolate(
    reference: &Plane,
    (x, y): (usize, usize),
    (w, h): (usize, usize),
    mv: Mv,
    chroma: bool,
    out: &mut [i16],
) {
    let (frac_bits, taps, before) = if chroma { (3, 4, 1) } else { (2, 8, 3) };
    let (mx, my) = (i32::from(mv.x), i32::from(mv.y));
    let (fx, fy) = (
        (mx & ((1 << frac_bits) - 1)) as usize,
        (my & ((1 << frac_bits) - 1)) as usize,
    );
    let x0 = x as i32 + (mx >> frac_bits) - before;
    let y0 = y as i32 + (my >> frac_bits) - before;
    let coefficients = |f: usize| -> &[i32] {
        if chroma {
            &CHROMA_FILTER[f]
        } else {
            &LUMA_FILTER[f]
        }
    };
    let (cx, cy) = (coefficients(fx), coefficients(fy));
    let view = reference.view();
    let (max_x, max_y) = (reference.width() as i32 - 1, reference.height() as i32 - 1);
    let cols: Vec<usize> = (0..w + taps - 1)
        .map(|i| (x0 + i as i32).clamp(0, max_x) as usize)
        .collect();
    let row_of = |i: usize| view.row((y0 + i as i32).clamp(0, max_y) as usize);
    let b = before as usize;
    match (fx, fy) {
        (0, 0) => {
            for r in 0..h {
                let row = row_of(r + b);
                for c in 0..w {
                    out[r * w + c] = (i32::from(row[cols[c + b]]) << SHIFT3) as i16;
                }
            }
        }
        (_, 0) => {
            for r in 0..h {
                let row = row_of(r + b);
                for c in 0..w {
                    let s: i32 = (0..taps).map(|k| cx[k] * i32::from(row[cols[c + k]])).sum();
                    out[r * w + c] = s as i16;
                }
            }
        }
        (0, _) => {
            for r in 0..h {
                for c in 0..w {
                    let s: i32 = (0..taps)
                        .map(|k| cy[k] * i32::from(row_of(r + k)[cols[c + b]]))
                        .sum();
                    out[r * w + c] = s as i16;
                }
            }
        }
        _ => {
            let rows = h + taps - 1;
            let mut temp = vec![0i32; rows * w];
            for r in 0..rows {
                let row = row_of(r);
                for c in 0..w {
                    temp[r * w + c] = (0..taps).map(|k| cx[k] * i32::from(row[cols[c + k]])).sum();
                }
            }
            for r in 0..h {
                for c in 0..w {
                    let s: i32 = (0..taps).map(|k| cy[k] * temp[(r + k) * w + c]).sum();
                    out[r * w + c] = (s >> SHIFT2) as i16;
                }
            }
        }
    }
}
