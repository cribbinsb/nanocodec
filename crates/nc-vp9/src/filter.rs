//! VP9 scalar in-loop deblocking for fixed 8×8 blocks and 4×4 transforms.
//!
//! Thresholds, tap arithmetic and edge scheduling follow libvpx v1.16.0
//! `vpx_dsp/loopfilter.c` and `vp9/common/vp9_loopfilter.c` (`WebM` Project,
//! BSD-3-Clause; see `THIRD_PARTY.md`). The frame uses one filter level with
//! segmentation and reference/mode deltas disabled. Filtering runs after all
//! intra prediction, before storing the reference picture.

use nc_common::decode::{DecodeError, Result};
use nc_common::{Picture, Plane, PlaneIndex};

#[derive(Clone, Copy)]
struct Limits {
    inside: i32,
    boundary: i32,
    variance: i32,
}

impl Limits {
    fn new(level: u8, sharpness: u8) -> Self {
        let shift = u32::from(sharpness > 0) + u32::from(sharpness > 4);
        let mut inside = i32::from(level) >> shift;
        if sharpness > 0 {
            inside = inside.min(9 - i32::from(sharpness));
        }
        inside = inside.max(1);
        Self {
            inside,
            boundary: 2 * (i32::from(level) + 2) + inside,
            variance: i32::from(level >> 4),
        }
    }
}

fn filter_line(samples: [u8; 8], wide: bool, limits: Limits) -> [u8; 8] {
    let [p3, p2, p1, p0, q0, q1, q2, q3] = samples.map(i32::from);
    let differences = [
        (p3 - p2).abs(),
        (p2 - p1).abs(),
        (p1 - p0).abs(),
        (q1 - q0).abs(),
        (q2 - q1).abs(),
        (q3 - q2).abs(),
    ];
    if differences.into_iter().any(|d| d > limits.inside)
        || 2 * (p0 - q0).abs() + (p1 - q1).abs() / 2 > limits.boundary
    {
        return samples;
    }
    let flat = [
        (p1 - p0).abs(),
        (p2 - p0).abs(),
        (p3 - p0).abs(),
        (q1 - q0).abs(),
        (q2 - q0).abs(),
        (q3 - q0).abs(),
    ]
    .into_iter()
    .all(|d| d <= 1);
    if wide && flat {
        return [
            p3,
            (3 * p3 + 2 * p2 + p1 + p0 + q0 + 4) >> 3,
            (2 * p3 + p2 + 2 * p1 + p0 + q0 + q1 + 4) >> 3,
            (p3 + p2 + p1 + 2 * p0 + q0 + q1 + q2 + 4) >> 3,
            (p2 + p1 + p0 + 2 * q0 + q1 + q2 + q3 + 4) >> 3,
            (p1 + p0 + q0 + 2 * q1 + q2 + 2 * q3 + 4) >> 3,
            (p0 + q0 + q1 + 2 * q2 + 3 * q3 + 4) >> 3,
            q3,
        ]
        .map(|v| v as u8);
    }
    let high_variance = (p1 - p0).abs() > limits.variance || (q1 - q0).abs() > limits.variance;
    let outer = if high_variance {
        (p1 - q1).clamp(-128, 127)
    } else {
        0
    };
    let adjustment = (outer + 3 * (q0 - p0)).clamp(-128, 127);
    let q_adjust = (adjustment + 4).clamp(-128, 127) >> 3;
    let p_adjust = (adjustment + 3).clamp(-128, 127) >> 3;
    let outer_adjust = if high_variance {
        0
    } else {
        (q_adjust + 1) >> 1
    };
    [
        p3,
        p2,
        (p1 + outer_adjust).clamp(0, 255),
        (p0 + p_adjust).clamp(0, 255),
        (q0 - q_adjust).clamp(0, 255),
        (q1 - outer_adjust).clamp(0, 255),
        q2,
        q3,
    ]
    .map(|v| v as u8)
}

fn edge(
    plane: &mut Plane,
    x: usize,
    y: usize,
    vertical: bool,
    wide: bool,
    length: usize,
    limits: Limits,
) {
    let mut view = plane.view_mut();
    for offset in 0..length {
        let samples = std::array::from_fn(|tap| {
            if vertical {
                view.as_view().row(y + offset)[x + tap - 4]
            } else {
                view.as_view().row(y + tap - 4)[x + offset]
            }
        });
        let filtered = filter_line(samples, wide, limits);
        // The outermost taps are never changed by filter4/filter8.
        for (tap, &value) in filtered.iter().enumerate().take(7).skip(1) {
            if vertical {
                view.row_mut(y + offset)[x + tap - 4] = value;
            } else {
                view.row_mut(y + tap - 4)[x + offset] = value;
            }
        }
    }
}

fn superblock(
    plane: &mut Plane,
    sx: usize,
    sy: usize,
    subsampling: usize,
    mi_stride: usize,
    skipped_inter: &[bool],
    limits: Limits,
    luma_tx8: bool,
    large_blocks: &[bool],
) {
    let end_x = (sx + (64 >> subsampling)).min(plane.width());
    let end_y = (sy + (64 >> subsampling)).min(plane.height());
    // Chroma's masks and skip flag use the top-left luma MI of each 16×16
    // group, even though each actual chroma prediction block is only 4×4.
    let internal = |x: usize, y: usize| {
        let index = ((y << subsampling) / 8) * mi_stride + ((x << subsampling) / 8);
        skipped_inter.is_empty() || !skipped_inter[index]
    };
    let large = |x: usize, y: usize| {
        let index = ((y << subsampling) / 8) * mi_stride + ((x << subsampling) / 8);
        !large_blocks.is_empty() && large_blocks[index]
    };
    for y in (sy..end_y).step_by(8) {
        for x in (sx..end_x).step_by(8) {
            let length = (end_y - y).min(8);
            if x != 0 && !(subsampling == 0 && large(x, y) && x % 16 == 8 && !internal(x, y)) {
                edge(
                    plane,
                    x,
                    y,
                    true,
                    (luma_tx8 && (subsampling == 0 || large(x, y))) || x.is_multiple_of(32),
                    length,
                    limits,
                );
            }
            if !(luma_tx8 && (subsampling == 0 || large(x, y)))
                && x + 4 < plane.width()
                && internal(x, y)
            {
                edge(plane, x + 4, y, true, false, length, limits);
            }
        }
    }
    for y in (sy..end_y).step_by(8) {
        for x in (sx..end_x).step_by(8) {
            let length = (end_x - x).min(8);
            if y != 0 && !(subsampling == 0 && large(x, y) && y % 16 == 8 && !internal(x, y)) {
                edge(
                    plane,
                    x,
                    y,
                    false,
                    (luma_tx8 && (subsampling == 0 || large(x, y))) || y.is_multiple_of(32),
                    length,
                    limits,
                );
            }
            // The 420 mask removes the final partial column for BOTH internal
            // directions, and the final partial row for horizontal internals.
            if !(luma_tx8 && (subsampling == 0 || large(x, y)))
                && y + 4 < plane.height()
                && (subsampling == 0 || x + 8 <= plane.width())
                && internal(x, y)
            {
                edge(plane, x, y + 4, false, false, length, limits);
            }
        }
    }
}

/// Filter the current fixed-8×8, TX4×4, 8-bit 4:2:0 emitted subset in place.
///
/// `skipped_inter` is raster order over luma 8×8 blocks; each true entry means
/// both inter prediction and coefficient skip. Coding edges are still filtered;
/// only internal edges are omitted. An empty map means no inter skips.
/// # Errors
/// Rejects unsupported geometry, threshold fields or a short block map before
/// mutating pixels. Reference/mode deltas and segmentation must be disabled.
pub fn apply(
    picture: &mut Picture,
    level: u8,
    sharpness: u8,
    skipped_inter: &[bool],
) -> Result<()> {
    apply_size(picture, level, sharpness, skipped_inter, false, &[])
}

/// Mixed 8x8/16x16 inter blocks, with TX8 except 8x8-block chroma (TX4).
pub(crate) fn apply_inter_blocks(
    picture: &mut Picture,
    level: u8,
    skipped_inter: &[bool],
    large_blocks: &[bool],
) -> Result<()> {
    apply_size(picture, level, 0, skipped_inter, true, large_blocks)
}

fn apply_size(
    picture: &mut Picture,
    level: u8,
    sharpness: u8,
    skipped_inter: &[bool],
    luma_tx8: bool,
    large_blocks: &[bool],
) -> Result<()> {
    let width = picture.width();
    let height = picture.height();
    let mi_stride = width / 8;
    if !width.is_multiple_of(8)
        || !height.is_multiple_of(8)
        || level > 63
        || sharpness > 7
        || (!large_blocks.is_empty() && large_blocks.len() != mi_stride * (height / 8))
        || (!skipped_inter.is_empty() && skipped_inter.len() != mi_stride * (height / 8))
    {
        return Err(DecodeError::Unsupported(
            "VP9 loop-filter subset dimensions, level, sharpness or block map",
        ));
    }
    if level == 0 {
        return Ok(());
    }
    let limits = Limits::new(level, sharpness);
    // VP9 filters vertical then horizontal edges within each superblock,
    // then advances in raster order. Whole-frame separate passes differ where
    // a horizontal edge meets the next superblock's vertical boundary.
    for sy in (0..height).step_by(64) {
        for sx in (0..width).step_by(64) {
            for plane in PlaneIndex::ALL {
                let subsampling = usize::from(plane != PlaneIndex::Y);
                superblock(
                    picture.plane_mut(plane),
                    sx >> subsampling,
                    sy >> subsampling,
                    subsampling,
                    mi_stride,
                    skipped_inter,
                    limits,
                    luma_tx8,
                    large_blocks,
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_original_c_taps_across_thresholds() {
        // Original pinned filter4/filter8 and update_sharpness: 20,000 lines
        // cover both strengths, every level/sharpness, flat/rough and clipping.
        let mut state = 0x52f1_9ab3u32;
        let mut random = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        };
        let mut hash = 14_695_981_039_346_656_037_u64;
        for i in 0..20000 {
            let base = (random() & 255) as i32;
            let samples = std::array::from_fn(|j| {
                let value = random();
                let offset = if i % 3 != 0 {
                    (value % 33) as i32 - 16
                } else {
                    ((if j < 4 { 0 } else { 8 }) + value % 2) as i32
                };
                (base + offset).clamp(0, 255) as u8
            });
            let filtered = filter_line(
                samples,
                i & 1 != 0,
                Limits::new((i % 64) as u8, ((i / 64) % 8) as u8),
            );
            for value in filtered {
                hash = (hash ^ u64::from(value)).wrapping_mul(1_099_511_628_211);
            }
        }
        assert_eq!(hash, 0x0855_8ee7_daaf_344f);
    }

    #[test]
    fn thresholds_and_noop_edges() {
        let limits = Limits::new(32, 0);
        assert_eq!(
            (limits.inside, limits.boundary, limits.variance),
            (32, 100, 2)
        );
        let limits = Limits::new(63, 7);
        assert_eq!(
            (limits.inside, limits.boundary, limits.variance),
            (2, 132, 3)
        );
        assert_eq!(filter_line([100; 8], true, limits), [100; 8]);
        let edge = [0, 0, 0, 0, 255, 255, 255, 255];
        assert_eq!(filter_line(edge, true, limits), edge);
    }
    const FRAME_HASHES: [[u64; 3]; 16] = [
        [
            0x3366_e6ca_4b8f_c372,
            0xfe6d_d51e_81cd_b325,
            0x9896_84da_e3cf_99d5,
        ],
        [
            0x3366_e6ca_4b8f_c372,
            0xfe6d_d51e_81cd_b325,
            0x9896_84da_e3cf_99d5,
        ],
        [
            0x32f9_8fe7_ab5b_1145,
            0xfe6d_d51e_81cd_b325,
            0x9896_84da_e3cf_99d5,
        ],
        [
            0x32f9_8fe7_ab5b_1145,
            0xfe6d_d51e_81cd_b325,
            0x9896_84da_e3cf_99d5,
        ],
        [
            0xdf64_77a9_9dc9_092e,
            0xe879_5d3d_1bb6_89bc,
            0x8a2d_7909_af3e_0356,
        ],
        [
            0xdf64_77a9_9dc9_092e,
            0xe879_5d3d_1bb6_89bc,
            0x8a2d_7909_af3e_0356,
        ],
        [
            0xf47d_ddd8_1c41_cbe9,
            0xb985_56f7_d7eb_8bd5,
            0xc34c_e780_6f63_a3b5,
        ],
        [
            0xb818_3ea8_307d_1c77,
            0xb985_56f7_d7eb_8bd5,
            0xc34c_e780_6f63_a3b5,
        ],
        [
            0xb443_a53b_8f3f_a7a1,
            0xbe69_2699_2236_8bbd,
            0x0f63_99d1_4bfd_ed45,
        ],
        [
            0x25a1_3826_1301_9bb5,
            0xbe69_2699_2236_8bbd,
            0x0f63_99d1_4bfd_ed45,
        ],
        [
            0x2491_0b17_4726_218a,
            0xf4ef_11ac_daba_fb23,
            0x3971_dae2_21f1_4993,
        ],
        [
            0x32af_7d2a_bcd1_d32a,
            0x965c_e83a_effb_b189,
            0x5e23_dc53_01c9_6375,
        ],
        [
            0x2c4b_8389_efe1_f0a8,
            0x078c_18c7_5af0_a7ed,
            0x39f4_7635_10ed_1509,
        ],
        [
            0x4940_a38d_9731_152c,
            0xb87f_0b37_c63c_b9bd,
            0xb4f4_f254_ab0f_3695,
        ],
        [
            0xde11_0665_0b1b_7901,
            0x3000_9fb9_2f9d_0505,
            0x9fa2_1166_4e05_8a6f,
        ],
        [
            0xb36b_0b93_54e4_61f1,
            0x15f3_b876_0e0b_1713,
            0x79d7_a651_8428_0e58,
        ],
    ];

    const FRAME_HASHES_8: [[u64; 3]; 16] = [
        [
            0x32f9_8fe7_ab5b_1145,
            0xfe6d_d51e_81cd_b325,
            0x9896_84da_e3cf_99d5,
        ],
        [
            0x32f9_8fe7_ab5b_1145,
            0xfe6d_d51e_81cd_b325,
            0x9896_84da_e3cf_99d5,
        ],
        [
            0x32f9_8fe7_ab5b_1145,
            0xfe6d_d51e_81cd_b325,
            0x9896_84da_e3cf_99d5,
        ],
        [
            0x32f9_8fe7_ab5b_1145,
            0xfe6d_d51e_81cd_b325,
            0x9896_84da_e3cf_99d5,
        ],
        [
            0x0e26_3b09_22e5_7583,
            0xe879_5d3d_1bb6_89bc,
            0x8a2d_7909_af3e_0356,
        ],
        [
            0x0e26_3b09_22e5_7583,
            0xe879_5d3d_1bb6_89bc,
            0x8a2d_7909_af3e_0356,
        ],
        [
            0x0e26_3b09_22e5_7583,
            0xb985_56f7_d7eb_8bd5,
            0xc34c_e780_6f63_a3b5,
        ],
        [
            0x0e26_3b09_22e5_7583,
            0xb985_56f7_d7eb_8bd5,
            0xc34c_e780_6f63_a3b5,
        ],
        [
            0xbbab_4c0c_729e_05d7,
            0xbe69_2699_2236_8bbd,
            0x0f63_99d1_4bfd_ed45,
        ],
        [
            0xbbab_4c0c_729e_05d7,
            0xbe69_2699_2236_8bbd,
            0x0f63_99d1_4bfd_ed45,
        ],
        [
            0xbbab_4c0c_729e_05d7,
            0xf4ef_11ac_daba_fb23,
            0x3971_dae2_21f1_4993,
        ],
        [
            0xbbab_4c0c_729e_05d7,
            0x965c_e83a_effb_b189,
            0x5e23_dc53_01c9_6375,
        ],
        [
            0x828d_8760_c22f_ac99,
            0x078c_18c7_5af0_a7ed,
            0x39f4_7635_10ed_1509,
        ],
        [
            0x828d_8760_c22f_ac99,
            0xb87f_0b37_c63c_b9bd,
            0xb4f4_f254_ab0f_3695,
        ],
        [
            0x828d_8760_c22f_ac99,
            0x3000_9fb9_2f9d_0505,
            0x9fa2_1166_4e05_8a6f,
        ],
        [
            0x828d_8760_c22f_ac99,
            0x15f3_b876_0e0b_1713,
            0x79d7_a651_8428_0e58,
        ],
    ];

    const FRAME_HASHES_MIXED: [[u64; 3]; 16] = [
        [
            0x32f9_8fe7_ab5b_1145,
            0xfe6d_d51e_81cd_b325,
            0x9896_84da_e3cf_99d5,
        ],
        [
            0x32f9_8fe7_ab5b_1145,
            0xfe6d_d51e_81cd_b325,
            0x9896_84da_e3cf_99d5,
        ],
        [
            0x32f9_8fe7_ab5b_1145,
            0xfe6d_d51e_81cd_b325,
            0x9896_84da_e3cf_99d5,
        ],
        [
            0x32f9_8fe7_ab5b_1145,
            0xfe6d_d51e_81cd_b325,
            0x9896_84da_e3cf_99d5,
        ],
        [
            0x0e26_3b09_22e5_7583,
            0xb985_56f7_d7eb_8bd5,
            0xc34c_e780_6f63_a3b5,
        ],
        [
            0x0e26_3b09_22e5_7583,
            0xb985_56f7_d7eb_8bd5,
            0xc34c_e780_6f63_a3b5,
        ],
        [
            0xf061_71df_c485_b6a5,
            0xb985_56f7_d7eb_8bd5,
            0xc34c_e780_6f63_a3b5,
        ],
        [
            0xf061_71df_c485_b6a5,
            0xb985_56f7_d7eb_8bd5,
            0xc34c_e780_6f63_a3b5,
        ],
        [
            0xbbab_4c0c_729e_05d7,
            0x985a_7734_a583_dfcc,
            0x9a93_dd7c_d45c_1392,
        ],
        [
            0xbbab_4c0c_729e_05d7,
            0xcd30_176d_1759_38d8,
            0xc0a0_e74e_13ff_3036,
        ],
        [
            0xeba7_02ff_6c64_a492,
            0xa94f_2ff3_b3b1_b116,
            0x667c_60b8_e972_5aa4,
        ],
        [
            0xeba7_02ff_6c64_a492,
            0xe185_4dd7_6721_88fe,
            0xcd81_794d_d641_83fc,
        ],
        [
            0x828d_8760_c22f_ac99,
            0x22f3_e9d9_2d97_8360,
            0x5859_d6c6_f263_74af,
        ],
        [
            0x828d_8760_c22f_ac99,
            0x6899_8d03_3429_104b,
            0xfd80_ceb3_397d_c3cb,
        ],
        [
            0xfa58_6b24_d50f_511e,
            0xe29c_86c1_2372_7111,
            0x764b_3f18_e02b_0f58,
        ],
        [
            0xfa58_6b24_d50f_511e,
            0xe9e4_3ccd_4e5d_7c19,
            0x6039_840f_6ace_c071,
        ],
    ];

    #[test]
    fn matches_original_libvpx_frame_filter() {
        // Original vp9_adjust_mask, ss00/ss11 traversal and vpx_lpf_*_c
        // kernels compiled from v1.16.0. Constant-level fixed8/TX4 and TX8-luma masks.
        // FNV hashes cover every visible sample; no raw frames are retained.

        for (tx8, mixed, hashes) in [
            (false, false, &FRAME_HASHES),
            (true, false, &FRAME_HASHES_8),
            (true, true, &FRAME_HASHES_MIXED),
        ] {
            let mut case = 0;
            for (width, height) in [(8, 8), (16, 16), (72, 40), (128, 72)] {
                for skips in [false, true] {
                    for sharpness in [0, 7] {
                        let mut picture = Picture::new(width, height, 0).unwrap();
                        for plane in PlaneIndex::ALL {
                            let p = plane as usize;
                            let mut view = picture.plane_mut(plane).view_mut();
                            for y in 0..view.height() {
                                for x in 0..view.width() {
                                    view.row_mut(y)[x] =
                                        (80 + ((x / 4 * 3 + y / 4 * 5 + p * 7) % 80) + (x + y) % 2)
                                            as u8;
                                }
                            }
                        }
                        let large: Vec<bool> = (0..width / 8 * (height / 8))
                            .map(|i| {
                                let (row, col) = (i / (width / 8), i % (width / 8));
                                mixed
                                    && (row / 2 * 2 + 1) * 8 < height
                                    && (col / 2 * 2 + 1) * 8 < width
                                    && (row / 2 + col / 2) % 3 != 1
                            })
                            .collect();
                        let map: Vec<bool> = (0..(width / 8) * (height / 8))
                            .map(|i| {
                                let (mut row, mut col) = (i / (width / 8), i % (width / 8));
                                if large[i] {
                                    row = row / 2 * 2;
                                    col = col / 2 * 2;
                                }
                                skips && (row * 7 + col * 3) % 5 < 2
                            })
                            .collect();
                        apply_size(
                            &mut picture,
                            if sharpness == 0 { 24 } else { 63 },
                            sharpness,
                            &map,
                            tx8,
                            &large,
                        )
                        .unwrap();
                        for plane in PlaneIndex::ALL {
                            let hash = picture
                                .plane(plane)
                                .view()
                                .rows()
                                .flatten()
                                .fold(14_695_981_039_346_656_037_u64, |h, &v| {
                                    (h ^ u64::from(v)).wrapping_mul(1_099_511_628_211)
                                });
                            assert_eq!(
                                hash, hashes[case][plane as usize],
                                "case {case}, plane {plane:?}"
                            );
                        }
                        case += 1;
                    }
                }
            }
        }
    }
}
