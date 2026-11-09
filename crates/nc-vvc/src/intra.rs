//! H.266 §8.4 planar/DC/axis prediction, reference substitution and MPM syntax.
//! Algorithms checked against `VVenC` (BSD-3-Clause-Clear; `THIRD_PARTY.md`).
use crate::{
    coeff::{Bins, BitCost},
    contexts::Contexts,
    motion::MotionGrid,
    recon,
};
use nc_common::{
    Picture, PlaneIndex,
    decode::{DecodeError, Result},
};
use nc_dsp::Dsp;
use nc_encoder::Block;

pub(crate) const PLANAR: u8 = 0;
pub(crate) const DC: u8 = 1;
pub(crate) const HORIZONTAL: u8 = 18;
pub(crate) const VERTICAL: u8 = 50;
const MODES: [u8; 4] = [PLANAR, DC, HORIZONTAL, VERTICAL];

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

pub(crate) fn mode(
    io: &mut impl Bins,
    c: &mut Contexts,
    candidates: [u8; 6],
    selected: u8,
) -> Result<u8> {
    let index = candidates.iter().position(|&m| m == selected);
    if io.bin(&mut c.mpm, index.is_some())? {
        let mut idx = 0;
        if io.bin(&mut c.planar, index.is_some_and(|i| i > 0))? {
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

pub(crate) fn prediction(
    picture: &Picture,
    grid: Option<&MotionGrid>,
    plane: PlaneIndex,
    block: &Block,
    mode: u8,
) -> Vec<u8> {
    let shift = usize::from(plane != PlaneIndex::Y);
    let (x, y, n) = (block.x >> shift, block.y >> shift, block.size() >> shift);
    let view = picture.plane(plane).view();
    let available = |px: isize, py: isize| {
        px >= 0
            && py >= 0
            && (px as usize) < view.width()
            && (py as usize) < view.height()
            && grid.is_none_or(|g| g.available(px << shift, py << shift))
    };
    // Clockwise reference order: bottom-left up to the corner, then top-right.
    let mut refs = vec![None; 4 * n + 1];
    for (i, v) in refs.iter_mut().enumerate() {
        let (px, py) = if i < 2 * n {
            (x as isize - 1, y as isize + (2 * n - 1 - i) as isize)
        } else {
            (x as isize + (i - 2 * n) as isize - 1, y as isize - 1)
        };
        if available(px, py) {
            *v = Some(i32::from(view.row(py as usize)[px as usize]));
        }
    }
    let mut last = refs.iter().flatten().next().copied().unwrap_or(128);
    let mut r: Vec<i32> = refs
        .into_iter()
        .map(|v| {
            if let Some(v) = v {
                last = v;
            }
            last
        })
        .collect();
    if mode == PLANAR && plane == PlaneIndex::Y && n * n > 32 {
        let raw = r.clone();
        for i in 1..r.len() - 1 {
            r[i] = (raw[i - 1] + 2 * raw[i] + raw[i + 1] + 2) >> 2;
        }
    }
    let corner = r[2 * n];
    let top = &r[2 * n + 1..];
    let left: Vec<_> = r[..2 * n].iter().rev().copied().collect();
    let dc = (top[..n].iter().chain(&left[..n]).sum::<i32>() + n as i32) / (2 * n as i32);
    let scale = (2 * n.ilog2() - 2) >> 2;
    let mut out = vec![0; n * n];
    for dy in 0..n {
        for dx in 0..n {
            let wl = 32 >> ((2 * dx) >> scale).min(31);
            let wt = 32 >> ((2 * dy) >> scale).min(31);
            let value = match mode {
                PLANAR => {
                    let value = (((n - 1 - dx) as i32 * left[dy] + (dx + 1) as i32 * top[n])
                        + ((n - 1 - dy) as i32 * top[dx] + (dy + 1) as i32 * left[n])
                        + n as i32)
                        >> (n.ilog2() + 1);
                    value + ((wl * (left[dy] - value) + wt * (top[dx] - value) + 32) >> 6)
                }
                DC => dc + ((wl * (left[dy] - dc) + wt * (top[dx] - dc) + 32) >> 6),
                VERTICAL => top[dx] + ((wl * (left[dy] - corner) + 32) >> 6),
                HORIZONTAL => left[dy] + ((wt * (top[dx] - corner) + 32) >> 6),
                _ => unreachable!("supported intra prediction mode"),
            };
            out[dy * n + dx] = value.clamp(0, 255) as u8;
        }
    }
    out
}

pub(crate) fn supported(mode: u8) -> Result<u8> {
    if MODES.contains(&mode) {
        Ok(mode)
    } else {
        Err(DecodeError::Unsupported("VVC intra direction"))
    }
}

/// Exact reconstruction SSE plus context-adaptive coefficient bit estimates.
/// The shared engine decides intra versus inter; this selects the codec's intra
/// direction, like the codec-local intra choices in the other backends.
pub(crate) fn choose(
    dsp: &Dsp,
    source: &Picture,
    recon: &Picture,
    grid: Option<&MotionGrid>,
    block: &Block,
    contexts: &Contexts,
    qp: u32,
    lambda: f32,
) -> (u8, f32) {
    let candidates = grid.map_or(mpm(PLANAR, PLANAR), |g| g.intra_mpm(block));
    MODES
        .into_iter()
        .map(|selected| {
            let mut snapshot = contexts.clone();
            let mut bits = BitCost::default();
            mode(&mut bits, &mut snapshot, candidates, selected).expect("valid intra mode");
            let mut distortion = 0u64;
            for plane in PlaneIndex::ALL {
                let shift = usize::from(plane != PlaneIndex::Y);
                let (x, y, n) = (block.x >> shift, block.y >> shift, block.size() >> shift);
                let pred = prediction(recon, grid, plane, block, selected);
                let levels = recon::quantize(dsp, source, plane, x, y, &pred, qp);
                let residual = recon::inverse(dsp, &levels, qp);
                let view = source.plane(plane).view();
                for dy in 0..n {
                    for dx in 0..n {
                        let e = (i32::from(pred[dy * n + dx]) + residual[dy * n + dx])
                            .clamp(0, 255)
                            - i32::from(view.row(y + dy)[x + dx]);
                        distortion += (e * e) as u64;
                    }
                }
                if levels.iter().any(|&v| v != 0) {
                    crate::coeff::code(&mut bits, &mut snapshot.coeff, &levels, n, shift)
                        .expect("valid coefficients");
                }
            }
            (selected, distortion as f32 + lambda * (bits.0 + 3.))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap()
}
