//! Basic VP9 DC, vertical, horizontal and true-motion intra prediction.
//! Missing neighbors and clipping follow pinned libvpx v1.16.0
//! `vp9_reconintra.c` and `vpx_dsp/intrapred.c` (`WebM` Project, BSD-3-Clause;
//! see `THIRD_PARTY.md`). Small fixed edge arrays avoid heap allocation.
use crate::tables;
use nc_common::{Picture, PlaneIndex};

pub(crate) fn predict(
    picture: &Picture,
    plane: PlaneIndex,
    x: usize,
    y: usize,
    size: usize,
    mode: usize,
) -> [i32; 64] {
    let view = picture.plane(plane).view();
    assert!(matches!(size, 4 | 8), "VP9 basic intra block size");
    let mut top = [127; 8];
    let mut left = [129; 8];
    if y != 0 {
        for (i, sample) in top[..size].iter_mut().enumerate() {
            *sample = i32::from(view.row(y - 1)[x + i]);
        }
    }
    if x != 0 {
        for (i, sample) in left[..size].iter_mut().enumerate() {
            *sample = i32::from(view.row(y + i)[x - 1]);
        }
    }
    let corner = if y == 0 {
        127
    } else if x == 0 {
        129
    } else {
        i32::from(view.row(y - 1)[x - 1])
    };
    let count = size * (usize::from(x != 0) + usize::from(y != 0));
    let sum = if y != 0 {
        top[..size].iter().sum::<i32>()
    } else {
        0
    } + if x != 0 {
        left[..size].iter().sum::<i32>()
    } else {
        0
    };
    let dc = if count == 0 {
        128
    } else {
        (sum + count as i32 / 2) / count as i32
    };
    let mut output = [0; 64];
    for row in 0..size {
        for col in 0..size {
            output[row * size + col] = match mode {
                1 => top[col],
                2 => left[row],
                9 => (left[row] + top[col] - corner).clamp(0, 255),
                _ => dc,
            };
        }
    }
    output
}

pub(crate) fn choose(
    source: &Picture,
    recon: &Picture,
    plane: PlaneIndex,
    x: usize,
    y: usize,
    size: usize,
    qindex: u8,
) -> usize {
    let input = source.plane(plane).view();
    let step = i64::from(tables::AC_QUANT[usize::from(qindex)]);
    [0, 1, 2, 9]
        .into_iter()
        .min_by_key(|&mode| {
            let prediction = predict(recon, plane, x, y, size, mode);
            let mut error = 0i64;
            for row in 0..size {
                for col in 0..size {
                    let diff = i64::from(input.row(y + row)[x + col])
                        - i64::from(prediction[row * size + col]);
                    error += diff * diff;
                }
            }
            // Initial rate estimate; tuned entropy-aware mode costs follow benchmarks.
            error + step * step / 64 * if mode == 0 { 1 } else { 4 }
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Original pinned libvpx C predictors. Rows: size4/8, then y0/8, x0/8.
    // Columns: DC, vertical, horizontal, true motion. Missing-edge samples use
    // vp9_reconintra.c's 127 top /129 left and corner rules.
    const HASHES: [[u64; 4]; 8] = [
        [
            0x2751_0c20_2f07_4065,
            0x0455_c457_5113_eb55,
            0xa7e3_b991_fd4e_e675,
            0xa7e3_b991_fd4e_e675,
        ],
        [
            0x4b61_fc26_5cf3_36d5,
            0x0455_c457_5113_eb55,
            0x1125_326b_434d_bf45,
            0x1125_326b_434d_bf45,
        ],
        [
            0xf8d3_023a_e0f7_5765,
            0xfadb_3913_d041_5c65,
            0xa7e3_b991_fd4e_e675,
            0xfadb_3913_d041_5c65,
        ],
        [
            0xe409_1442_64f9_1425,
            0x9171_9e77_a450_37e5,
            0xa61b_f299_671e_8285,
            0x405f_50a4_4e66_6dc9,
        ],
        [
            0xf906_f6dd_6775_0825,
            0xf0a2_1970_66cf_87e5,
            0x28e7_4ba5_f02e_fd65,
            0x28e7_4ba5_f02e_fd65,
        ],
        [
            0x8a0f_f3c2_a411_60e5,
            0xf0a2_1970_66cf_87e5,
            0x39d2_6a8c_1160_9365,
            0x39d2_6a8c_1160_9365,
        ],
        [
            0x2ea1_4f85_6798_3325,
            0xdad3_d411_aa4e_1b25,
            0x28e7_4ba5_f02e_fd65,
            0xdad3_d411_aa4e_1b25,
        ],
        [
            0x485a_4ade_4fd0_9425,
            0x4cdd_a5f8_7651_3d25,
            0xcbcd_7061_8ff2_e265,
            0x9e80_9edb_545b_6a85,
        ],
    ];

    #[test]
    fn matches_original_c_for_all_neighbor_availability() {
        let mut picture = Picture::new(32, 32, 0).unwrap();
        for plane in PlaneIndex::ALL {
            let mut view = picture.plane_mut(plane).view_mut();
            for y in 0..view.height() {
                for x in 0..view.width() {
                    view.row_mut(y)[x] = ((x * 37 + y * 67 + x * y * 7) % 256) as u8;
                }
            }
            let mut case = 0;
            for size in [4, 8] {
                for y in [0, 8] {
                    for x in [0, 8] {
                        for (index, mode) in [0, 1, 2, 9].into_iter().enumerate() {
                            let output = predict(&picture, plane, x, y, size, mode);
                            let hash = output[..size * size]
                                .iter()
                                .fold(14_695_981_039_346_656_037_u64, |h, &v| {
                                    (h ^ v as u64).wrapping_mul(1_099_511_628_211)
                                });
                            assert_eq!(
                                hash, HASHES[case][index],
                                "case{case} mode{mode} {plane:?}"
                            );
                            assert!(output[size * size..].iter().all(|&v| v == 0));
                        }
                        case += 1;
                    }
                }
            }
        }
    }

    #[test]
    fn eight_sample_mode_search_detects_vertical_structure() {
        let mut source = Picture::new(16, 16, 0).unwrap();
        let mut recon = Picture::new(16, 16, 0).unwrap();
        for x in 0..8 {
            let value = if x % 2 == 0 { 20 } else { 230 };
            recon.plane_mut(PlaneIndex::Y).view_mut().row_mut(7)[x] = value;
            for y in 8..16 {
                source.plane_mut(PlaneIndex::Y).view_mut().row_mut(y)[x] = value;
            }
        }
        assert_eq!(choose(&source, &recon, PlaneIndex::Y, 0, 8, 8, 100), 1);
        source.plane_mut(PlaneIndex::Y).view_mut().fill(128);
        recon.plane_mut(PlaneIndex::Y).view_mut().fill(128);
        assert_eq!(choose(&source, &recon, PlaneIndex::Y, 8, 8, 8, 0), 0);
    }
}
