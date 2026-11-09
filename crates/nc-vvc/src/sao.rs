//! H.266 §8.8 edge-offset SAO using the existing shared DSP statistics/kernels.
//! Syntax follows `VVenC` (BSD-3-Clause-Clear; `THIRD_PARTY.md`). Four EO classes,
//! independent luma/chroma choices; band offsets and CTU merges are not emitted.
use crate::{coeff::Bins, contexts::Contexts};
use nc_common::{
    Picture, PlaneIndex,
    decode::{DecodeError, Result},
};
use nc_dsp::{Dsp, SaoStats};

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CtuSao {
    pub classes: [Option<u8>; 2],
    pub offsets: [[i8; 4]; 3],
}
/// The samples of the CTB at luma `(x, y)` (`ctu` luma samples square,
/// clipped to the picture) whose `class` neighbours lie in the picture.
fn bounds(
    picture: &Picture,
    plane: PlaneIndex,
    (x, y): (usize, usize),
    ctu: usize,
    class: u8,
) -> (usize, usize, usize, usize) {
    let shift = usize::from(plane != PlaneIndex::Y);
    let (width, height) = (picture.plane(plane).width(), picture.plane(plane).height());
    let horizontal = usize::from(class != 1);
    let vertical = usize::from(class != 0);
    (
        (x >> shift).max(horizontal),
        (y >> shift).max(vertical),
        ((x + ctu) >> shift).min(width - horizontal),
        ((y + ctu) >> shift).min(height - vertical),
    )
}
/// Largest edge-offset magnitude (`sao_offset_abs`, 8-bit).
const MAX_OFFSET: i32 = 7;

/// Each category's offset of least `error + lambda * bits` over magnitudes
/// 0..=7 (signs fixed by category), and the summed cost.
///
/// Only magnitudes up to the ceiling of the error's unconstrained minimum
/// (`sum / count` towards the category's sign) are priced: above it the
/// error grows strictly with the magnitude and the bits never fall, so no
/// larger magnitude costs less, and the first of equal costs is kept as in
/// a full scan.
fn offsets(stats: SaoStats, lambda: f32) -> ([i8; 4], f32) {
    let mut chosen = [0; 4];
    let mut cost = 0.;
    for (i, offset) in chosen.iter_mut().enumerate() {
        let sign: i32 = if i < 2 { 1 } else { -1 };
        let (count, toward) = (stats.count[i], i64::from(sign) * stats.sum[i]);
        let largest = if count <= 0 || toward <= 0 {
            0
        } else {
            (toward as u64)
                .div_ceil(count as u64)
                .min(MAX_OFFSET as u64) as i32
        };
        let (value, rd) = (0..=largest)
            .map(|abs| {
                let value = abs * sign;
                let error =
                    stats.count[i] * i64::from(value * value) - 2 * stats.sum[i] * i64::from(value);
                (
                    value,
                    error as f32 + lambda * ((abs + 1).min(MAX_OFFSET) as f32),
                )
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
/// `lambdas` are the luma and chroma channels' (`Quantizers::chroma_lambda`);
/// CTUs are `ctu` luma samples square, in raster order.
pub(crate) fn decide(
    dsp: &Dsp,
    source: &Picture,
    recon: &Picture,
    lambdas: [f32; 2],
    row_step: usize,
    ctu: usize,
) -> Vec<CtuSao> {
    let mut all = Vec::new();
    for y in (0..recon.height()).step_by(ctu) {
        for x in (0..recon.width()).step_by(ctu) {
            let mut chosen = CtuSao::default();
            for (channel, lambda) in lambdas.into_iter().enumerate() {
                let planes: &[PlaneIndex] = if channel == 0 {
                    &[PlaneIndex::Y]
                } else {
                    &[PlaneIndex::U, PlaneIndex::V]
                };
                let mut best = 0.;
                for class in 0..4 {
                    let mut cost = lambda * 3.; // EO selector and two class bits beyond off.
                    let mut values = [[0; 4]; 3];
                    for &plane in planes {
                        let stats = dsp.sao_edge_stats_sampled(
                            class,
                            &source.plane(plane).view(),
                            &recon.plane(plane).view(),
                            bounds(recon, plane, (x, y), ctu, class),
                            row_step,
                        );
                        let (offsets, rd) = offsets(stats, lambda);
                        values[plane as usize] = offsets;
                        cost += rd;
                    }
                    if cost < best {
                        best = cost;
                        chosen.classes[channel] = Some(class);
                        for &plane in planes {
                            chosen.offsets[plane as usize] = values[plane as usize];
                        }
                    }
                }
            }
            all.push(chosen);
        }
    }
    all
}
/// Apply `params`, one per `ctu`-sample CTU in raster order.
pub(crate) fn apply(dsp: &Dsp, picture: &mut Picture, params: &[CtuSao], ctu: usize) {
    let input = picture.clone();
    let cols = picture.width().div_ceil(ctu);
    for (index, sao) in params.iter().enumerate() {
        let position = (index % cols * ctu, index / cols * ctu);
        for plane in PlaneIndex::ALL {
            if let Some(class) = sao.classes[usize::from(plane != PlaneIndex::Y)] {
                let rect = bounds(&input, plane, position, ctu, class);
                dsp.sao_edge_apply(
                    class,
                    sao.offsets[plane as usize],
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
