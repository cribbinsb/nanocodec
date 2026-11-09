//! H.266 §8.8 edge-offset SAO using the existing shared DSP statistics/kernels.
//! Syntax follows `VVenC` (BSD-3-Clause-Clear; `THIRD_PARTY.md`). Four EO classes,
//! independent luma/chroma choices; band offsets and CTU merges are not emitted.
use crate::headers::CTU_SIZE;
use crate::{coeff::Bins, contexts::Contexts};
use nc_common::{
    Picture, PlaneIndex,
    decode::{DecodeError, Result},
};
use nc_dsp::{Dsp, SaoStats};

/// Edge-offset classes: horizontal, vertical, 135° and 45° (§7.4.9.3.2).
const CLASSES: u8 = 4;
/// Classes are searched on key frames and every this many frames, and
/// reused in between (HEVC's `sao::SEARCH_INTERVAL`).
pub(crate) const SEARCH_INTERVAL: u64 = 4;

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CtuSao {
    pub classes: [Option<u8>; 2],
    pub offsets: [[i8; 4]; 3],
}
fn bounds(
    picture: &Picture,
    plane: PlaneIndex,
    x: usize,
    y: usize,
    class: u8,
) -> (usize, usize, usize, usize) {
    let shift = usize::from(plane != PlaneIndex::Y);
    let (width, height) = (picture.plane(plane).width(), picture.plane(plane).height());
    let horizontal = usize::from(class != 1);
    let vertical = usize::from(class != 0);
    (
        (x >> shift).max(horizontal),
        (y >> shift).max(vertical),
        ((x + CTU_SIZE) >> shift).min(width - horizontal),
        ((y + CTU_SIZE) >> shift).min(height - vertical),
    )
}
fn offsets(stats: SaoStats, lambda: f32) -> ([i8; 4], f32) {
    let mut chosen = [0; 4];
    let mut cost = 0.;
    for (i, offset) in chosen.iter_mut().enumerate() {
        let sign = if i < 2 { 1 } else { -1 };
        let (value, rd) = (0..=7)
            .map(|abs| {
                let value = abs * sign;
                let error =
                    stats.count[i] * i64::from(value * value) - 2 * stats.sum[i] * i64::from(value);
                (value, error as f32 + lambda * ((abs + 1).min(7) as f32))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap();
        *offset = value as i8;
        cost += rd;
    }
    (chosen, cost)
}
/// Choose each CTU's edge-offset classes and offsets. Statistics read every
/// `row_step`-th row (1..=4, weighted back to the full count: HEVC's
/// `hevc.sao_stats_row_step`), which leaves the classification unchanged.
///
/// `reuse` (HEVC's search/reuse split, after SVT-AV1's CDEF strength reuse):
/// on frames between searches, each CTU only re-derives offsets for the
/// class its co-located CTU chose on the last search frame, and stays off
/// where that one was off.
pub(crate) fn decide(
    dsp: &Dsp,
    source: &Picture,
    recon: &Picture,
    lambda: f32,
    row_step: usize,
    reuse: Option<&[CtuSao]>,
) -> Vec<CtuSao> {
    let ctus = recon.width().div_ceil(CTU_SIZE) * recon.height().div_ceil(CTU_SIZE);
    // A search from another picture size cannot be reused: search again.
    let reuse = reuse.filter(|previous| previous.len() == ctus);
    let mut all = Vec::with_capacity(ctus);
    for y in (0..recon.height()).step_by(CTU_SIZE) {
        for x in (0..recon.width()).step_by(CTU_SIZE) {
            let mut ctu = CtuSao::default();
            let reused = reuse.map(|previous| previous[all.len()].classes);
            for channel in 0..2 {
                let classes = match reused {
                    None => 0..CLASSES,
                    Some(previous) => previous[channel].map_or(0..0, |c| c..c + 1),
                };
                let planes: &[PlaneIndex] = if channel == 0 {
                    &[PlaneIndex::Y]
                } else {
                    &[PlaneIndex::U, PlaneIndex::V]
                };
                let mut best = 0.;
                for class in classes {
                    let mut cost = lambda * 3.; // EO selector and two class bits beyond off.
                    let mut values = [[0; 4]; 3];
                    for &plane in planes {
                        let stats = dsp.sao_edge_stats_sampled(
                            class,
                            &source.plane(plane).view(),
                            &recon.plane(plane).view(),
                            bounds(recon, plane, x, y, class),
                            row_step,
                        );
                        let (offsets, rd) = offsets(stats, lambda);
                        values[plane as usize] = offsets;
                        cost += rd;
                    }
                    if cost < best {
                        best = cost;
                        ctu.classes[channel] = Some(class);
                        for &plane in planes {
                            ctu.offsets[plane as usize] = values[plane as usize];
                        }
                    }
                }
            }
            all.push(ctu);
        }
    }
    all
}
pub(crate) fn apply(dsp: &Dsp, picture: &mut Picture, params: &[CtuSao]) {
    let input = picture.clone();
    let cols = picture.width() / CTU_SIZE;
    for (index, ctu) in params.iter().enumerate() {
        let (x, y) = (index % cols * CTU_SIZE, index / cols * CTU_SIZE);
        for plane in PlaneIndex::ALL {
            if let Some(class) = ctu.classes[usize::from(plane != PlaneIndex::Y)] {
                let rect = bounds(&input, plane, x, y, class);
                dsp.sao_edge_apply(
                    class,
                    ctu.offsets[plane as usize],
                    &input.plane(plane).view(),
                    &mut picture.plane_mut(plane).view_mut(),
                    rect,
                );
            }
        }
    }
}
pub(crate) fn code(
    io: &mut impl Bins,
    c: &mut Contexts,
    source: CtuSao,
    x: usize,
    y: usize,
) -> Result<CtuSao> {
    if (x > 0 && io.bin(&mut c.sao_merge, false)?) || (y > 0 && io.bin(&mut c.sao_merge, false)?) {
        return Err(DecodeError::Unsupported("VVC SAO merge"));
    }
    let mut decoded = CtuSao::default();
    for plane in 0..3 {
        let channel = usize::from(plane != 0);
        let enabled = if plane == 2 {
            decoded.classes[1].is_some()
        } else {
            io.bin(&mut c.sao_type, source.classes[channel].is_some())?
        };
        if !enabled {
            continue;
        }
        if plane != 2 && io.bypass(1, 1)? == 0 {
            return Err(DecodeError::Unsupported("VVC SAO band offset"));
        }
        for i in 0..4 {
            let mut abs = 0;
            while abs < 7
                && io.bypass(u32::from(source.offsets[plane][i].unsigned_abs() > abs), 1)? != 0
            {
                abs += 1;
            }
            decoded.offsets[plane][i] = abs as i8 * if i < 2 { 1 } else { -1 };
        }
        if plane != 2 {
            decoded.classes[channel] =
                Some(io.bypass(u32::from(source.classes[channel].unwrap_or(0)), 2)? as u8);
        }
    }
    Ok(decoded)
}
