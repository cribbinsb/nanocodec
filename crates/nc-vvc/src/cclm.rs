//! H.266 cross-component linear model (CCLM) chroma prediction
//! (§8.4.5.2.14): template selection and luma gathering, shared by our
//! decoder and encoder; the model arithmetic is shared DSP
//! (`vvc_cclm_predict`).
//!
//! AV1's chroma-from-luma (`cfl_*` kernels) is the same family but not the
//! same arithmetic: it signals its scale and adds it to the AC of averaged
//! luma, while CCLM derives a scale and offset from the two smallest and two
//! largest of four neighbour pairs and applies them to downsampled luma.
//!
//! Luma is downsampled to the chroma grid (§8.4.5.2.14): 4:2:0 by the
//! six-tap (or collocated five-tap) filter, 4:2:2 by the horizontal
//! `[1 2 1]` filter, which is the six-tap filter of one row taken twice,
//! and 4:4:4 not at all.
use nc_common::{BitDepth, Picture, PlaneIndex, PlaneView, Sample};
use nc_dsp::{vvc_cclm_downsample, vvc_cclm_downsample_collocated, vvc_cclm_predict};

/// The largest chroma transform block side (64 in 4:4:4).
const MAX_CHROMA_SIDE: usize = 64;

#[derive(Debug)]
pub(crate) struct CclmScratch<T: Sample> {
    luma: Box<[T; MAX_CHROMA_SIDE * MAX_CHROMA_SIDE]>,
    key: (u16, u16, u8, u8),
    pair_count: u8,
    coords: [(isize, isize); 4],
    pair_luma: [T; 4],
    valid: bool,
}

impl<T: Sample> Default for CclmScratch<T> {
    fn default() -> Self {
        Self {
            luma: Box::new([T::default(); MAX_CHROMA_SIDE * MAX_CHROMA_SIDE]),
            key: (0, 0, 0, 0),
            pair_count: 0,
            coords: [(0, 0); 4],
            pair_luma: [T::default(); 4],
            valid: false,
        }
    }
}

impl<T: Sample> CclmScratch<T> {
    #[inline]
    pub(crate) fn invalidate(&mut self) {
        self.valid = false;
    }
}

/// How luma is downsampled to chroma: the subsampling (log2 `SubWidthC`,
/// `SubHeightC`), whether the left and above neighbours are available,
/// `sps_chroma_vertical_collocated_flag` and the CTU size (log2).
#[derive(Clone, Copy)]
struct Downsampling {
    subsampling: (usize, usize),
    left: bool,
    above: bool,
    collocated: bool,
    ctu_log2: u8,
}

#[inline]
fn downsample_point<T: Sample>(
    luma: &PlaneView<'_, T>,
    (nx, ny): (usize, usize),
    d: Downsampling,
    (cx, cy): (isize, isize),
) -> T {
    let (w_max, h_max) = (luma.width() as isize - 1, luma.height() as isize - 1);
    let sample = |px: isize, py: isize| {
        let sx = (nx as isize + px).clamp(0, w_max) as usize;
        let sy = (ny as isize + py).clamp(0, h_max) as usize;
        luma.row(sy)[sx]
    };
    let (sub_x, sub_y) = d.subsampling;
    if sub_x == 0 {
        return sample(cx, cy);
    }
    let (px, mut py) = (cx << sub_x, cy << sub_y);
    // One luma row: 4:2:2, or 4:2:0's row above a CTU.
    let single_row = sub_y == 0 || (cy == -1 && ny.is_multiple_of(1 << d.ctu_log2));
    if single_row {
        py = cy;
    }
    let lx = if cx == 0 && !d.left { px } else { px - 1 };
    if d.collocated && !single_row {
        let uy = if cy == 0 && !d.above { py } else { py - 1 };
        vvc_cclm_downsample_collocated([
            sample(px, uy),
            sample(lx, py),
            sample(px, py),
            sample(px + 1, py),
            sample(px, py + 1),
        ])
    } else {
        let dy = if single_row { py } else { py + 1 };
        vvc_cclm_downsample([
            sample(lx, py),
            sample(px, py),
            sample(px + 1, py),
            sample(lx, dy),
            sample(px, dy),
            sample(px + 1, dy),
        ])
    }
}

fn downsample_block<T: Sample>(
    luma: &PlaneView<'_, T>,
    (nx, ny): (usize, usize),
    (width, height): (usize, usize),
    d: Downsampling,
    dst: &mut [T],
) {
    let collocated = d.collocated;
    let interior_x = nx > 0 && nx + 2 * width < luma.width();
    let interior_y = ny + 2 * height <= luma.height() && (!collocated || ny > 0);
    if d.subsampling == (1, 1) && interior_x && interior_y {
        for dy in 0..height {
            let py = ny + 2 * dy;
            let row0 = luma.row(py);
            let out_row = &mut dst[dy * width..(dy + 1) * width];
            if collocated {
                let uy = if dy == 0 && !d.above { py } else { py - 1 };
                let row_up = luma.row(uy);
                let row_dn = luma.row((py + 1).min(luma.height() - 1));
                for (dx, slot) in out_row.iter_mut().enumerate() {
                    let px = nx + 2 * dx;
                    let lx = if dx == 0 && !d.left { px } else { px - 1 };
                    *slot = vvc_cclm_downsample_collocated([
                        row_up[px],
                        row0[lx],
                        row0[px],
                        row0[px + 1],
                        row_dn[px],
                    ]);
                }
            } else {
                let row1 = luma.row(py + 1);
                for (dx, slot) in out_row.iter_mut().enumerate() {
                    let px = nx + 2 * dx;
                    let lx = if dx == 0 && !d.left { px } else { px - 1 };
                    *slot = vvc_cclm_downsample([
                        row0[lx],
                        row0[px],
                        row0[px + 1],
                        row1[lx],
                        row1[px],
                        row1[px + 1],
                    ]);
                }
            }
        }
        return;
    }
    for dy in 0..height {
        for dx in 0..width {
            dst[dy * width + dx] = downsample_point(luma, (nx, ny), d, (dx as isize, dy as isize));
        }
    }
}

/// The CCLM modes (`IntraPredModeC` 81 to 83, numbered here from 67, as
/// our decoder's units hold them): both templates, the left one only and
/// the above one only.
pub(crate) const LM: u8 = 67;
pub(crate) const LM_LEFT: u8 = 68;
pub(crate) const LM_TOP: u8 = 69;

/// Whether chroma direction `direction` is a CCLM mode.
pub(crate) fn is_cclm(direction: u8) -> bool {
    (LM..=LM_TOP).contains(&direction)
}

/// What one CCLM prediction depends on besides the picture.
pub(crate) struct Template<'a> {
    /// The CCLM mode: [`LM`], [`LM_LEFT`] or [`LM_TOP`].
    pub mode: u8,
    /// log2 `SubWidthC`, `SubHeightC`.
    pub subsampling: (usize, usize),
    /// `sps_chroma_vertical_collocated_flag`.
    pub collocated: bool,
    /// log2 of the CTU size.
    pub ctu_log2: u8,
    /// Whether the chroma sample at `(x, y)` (chroma coordinates) is
    /// available for prediction.
    pub available: &'a dyn Fn(isize, isize) -> bool,
}

/// CCLM prediction (H.266 §8.4.5.2.14) of chroma `plane` of luma `block`
/// at `depth`, reusing the downsampled luma block and template points
/// across `Cb` and `Cr` of the same transform unit.
pub(crate) fn predict_cached<T: Sample>(
    cache: &mut CclmScratch<T>,
    picture: &Picture<T>,
    template: &Template<'_>,
    block: nc_encoder::Block,
    (plane, depth): (PlaneIndex, BitDepth),
    out: &mut [T],
) {
    let n = block;
    let (sub_x, sub_y) = template.subsampling;
    let (x, y) = (n.x >> sub_x, n.y >> sub_y);
    let (width, height) = (n.width() >> sub_x, n.height() >> sub_y);
    let available = template.available;
    let key = (n.x as u16, n.y as u16, width as u8, height as u8);
    let chroma = picture.plane(plane).view();
    if !(cache.valid && cache.key == key) {
        let left = available(x as isize - 1, y as isize);
        let above = available(x as isize, y as isize - 1);
        let luma = picture.plane(PlaneIndex::Y).view();
        let flags = Downsampling {
            subsampling: template.subsampling,
            left,
            above,
            collocated: template.collocated,
            ctu_log2: template.ctu_log2,
        };
        let mut top_count = if above && template.mode != LM_LEFT {
            width
        } else {
            0
        };
        let mut left_count = if left && template.mode != LM_TOP {
            height
        } else {
            0
        };
        if top_count > 0 && template.mode == LM_TOP {
            top_count += (width..width + width.min(height))
                .take_while(|&dx| available((x + dx) as isize, y as isize - 1))
                .count();
        }
        if left_count > 0 && template.mode == LM_LEFT {
            left_count += (height..height + width.min(height))
                .take_while(|&dy| available(x as isize - 1, (y + dy) as isize))
                .count();
        }
        let mut pair_count = 0usize;
        for (top, count, other) in [
            (true, top_count, left_count),
            (false, left_count, top_count),
        ] {
            if count == 0 {
                continue;
            }
            let single = usize::from(other == 0);
            let start = count >> (2 + single);
            let step = (count >> (1 + single)).max(1);
            for i in 0..count.min(2 << single) {
                let position = start + i * step;
                let coord = if top {
                    (position as isize, -1)
                } else {
                    (-1, position as isize)
                };
                cache.coords[pair_count] = coord;
                cache.pair_luma[pair_count] = downsample_point(&luma, (n.x, n.y), flags, coord);
                pair_count += 1;
            }
        }
        downsample_block(
            &luma,
            (n.x, n.y),
            (width, height),
            flags,
            &mut cache.luma[..width * height],
        );
        cache.key = key;
        cache.pair_count = pair_count as u8;
        cache.valid = true;
    }
    let pair_count = usize::from(cache.pair_count);
    let mut pairs = [[T::default(); 2]; 4];
    for (i, slot) in pairs[..pair_count].iter_mut().enumerate() {
        let (cx, cy) = cache.coords[i];
        let value = chroma.row((y as isize + cy) as usize)[(x as isize + cx) as usize];
        *slot = [cache.pair_luma[i], value];
    }
    vvc_cclm_predict(
        &cache.luma[..width * height],
        &pairs[..pair_count],
        out,
        depth,
    );
}

/// Code the chroma direction `selected` of a CU whose luma direction is
/// `luma` (§7.3.11.5): with `sps_cclm_enabled_flag` (`enabled`) first
/// `cclm_mode_flag` and, for a CCLM mode, `cclm_mode_idx` (truncated
/// unary, its first bin context coded, the second bypass); then, for any
/// other direction, `intra_chroma_pred_mode` (`chroma::code`). Our CUs are
/// in a single tree, where CCLM is always allowed (§7.4.11.5 `CclmEnabled`).
pub(crate) fn code_mode(
    io: &mut impl crate::coeff::Bins,
    contexts: &mut crate::contexts::Contexts,
    enabled: bool,
    luma: u8,
    selected: u8,
) -> nc_common::decode::Result<u8> {
    if !enabled || !io.bin(&mut contexts.cclm[0], is_cclm(selected))? {
        return crate::chroma::code(io, contexts, luma, selected);
    }
    if !io.bin(&mut contexts.cclm[1], selected != LM)? {
        return Ok(LM);
    }
    Ok(LM_LEFT + io.bypass(u32::from(selected == LM_TOP), 1)? as u8)
}

/// The bits of [`code_mode`] coding `selected`, at the contexts as they
/// stand.
pub(crate) fn mode_bits(
    contexts: &crate::contexts::Contexts,
    enabled: bool,
    luma: u8,
    selected: u8,
) -> f32 {
    /// Bypass bins of `intra_chroma_pred_mode` after its first bin.
    const EXPLICIT_BINS: f32 = 2.;
    let lm = is_cclm(selected);
    let flag = if enabled {
        contexts.cclm[0].bits(lm)
    } else {
        0.
    };
    if lm {
        let more = selected != LM;
        return flag + contexts.cclm[1].bits(more) + f32::from(u8::from(more));
    }
    let explicit = selected != luma;
    flag + contexts.chroma_mode.bits(explicit) + if explicit { EXPLICIT_BINS } else { 0. }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chroma_modes_round_trip_with_and_without_cclm() {
        let luma = crate::intra::VERTICAL;
        for enabled in [false, true] {
            let mut modes = vec![luma];
            modes.extend(crate::chroma::candidates(luma));
            if enabled {
                modes.extend([LM, LM_LEFT, LM_TOP]);
            }
            for selected in modes {
                let mut writer = crate::cabac::CabacWriter::new();
                let mut contexts = crate::contexts::Contexts::new(32, false);
                code_mode(&mut writer, &mut contexts, enabled, luma, selected).unwrap();
                writer.encode_terminate(true);
                let mut bits = writer.finish();
                bits.trailing_bits();
                let bytes = bits.into_bytes();
                let mut reader = crate::decoder_cabac::Reader::new(&bytes).unwrap();
                let mut contexts = crate::contexts::Contexts::new(32, false);
                let read = code_mode(&mut reader, &mut contexts, enabled, luma, 0).unwrap();
                assert_eq!(read, selected, "enabled {enabled}");
                let mut priced = crate::coeff::BitCost::default();
                let contexts = crate::contexts::Contexts::new(32, false);
                code_mode(&mut priced, &mut contexts.clone(), enabled, luma, selected).unwrap();
                let modelled = mode_bits(&contexts, enabled, luma, selected);
                assert!((priced.0 - modelled).abs() < 1e-4, "{selected}: {modelled}");
            }
        }
    }
}
