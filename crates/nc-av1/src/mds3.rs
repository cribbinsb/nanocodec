//! SVT-AV1's light-PD1 "MDS3" shortcuts for inter blocks
//! (`docs/reference/svt-av1-m12-rtc.md` §3, `full_loop_core_light_pd1`):
//!
//! - **Coefficient shaving** (`shave_coeff`): trailing ±1 levels separated
//!   from the rest by at least 8 zeros (in scan order) are dropped.
//! - **Chroma energy skip** (`lpd1_chroma_energy_skip`): chroma residuals
//!   with tiny energy are not transformed.
//!
//! Historical measurements (quick clips, 10 s intra period, vs the same
//! encoder without them):
//! - SVT's transform-skip score (`lpd1_should_perform_tx`, `lpd1_tx` level 3
//!   thresholds): +2.8% BD-rate (PSNR-YUV) overall, +12% on bodycam.
//!   Now available with explicit controls behind default-off `av1.pre_tx_skip`.
//! - SVT's block-skip check (`lpd1_blk_skip_luma_rd`, 75% margin) with the
//!   linear EOB rate (`coeff_rate_est_lvl 0`): −21 points on the static
//!   clip but unstable on high motion at coarse quantisers (crowd curves
//!   degenerated: residuals dropped, quality decaying, intra refresh
//!   costs). It needs SVT's own λ scale to be safe; revisit with the
//!   rate–distortion λ calibration.

/// Shaving needs at least this many zeros before a trailing ±1.
const SHAVE_MIN_ZERO_RUN: usize = 8;
/// Chroma energy skip: SAD over every other row below `5/8` per sample of
/// the block area (SVT `5 · area_uv / 8`).
const CHROMA_SKIP_SAD_NUM: u32 = 5;
const CHROMA_SKIP_SAD_DEN: u32 = 8;

/// Drop trailing ±1 levels that follow a run of at least 8 zeros in scan
/// order. Returns the new end of block.
#[must_use]
pub fn shave_trailing_ones(scan: &[u16], levels: &mut [i32], mut eob: usize) -> usize {
    while eob > 0 {
        let last = usize::from(scan[eob - 1]);
        if levels[last].abs() != 1 {
            break;
        }
        let previous = scan[..eob - 1]
            .iter()
            .rposition(|&p| levels[usize::from(p)] != 0);
        let zeros = previous.map_or(eob - 1, |p| eob - 2 - p);
        if zeros < SHAVE_MIN_ZERO_RUN {
            break;
        }
        levels[last] = 0;
        eob = previous.map_or(0, |p| p + 1);
    }
    eob
}

/// Whether a chroma residual (`n`x`n`, row-major) is too weak to code.
#[must_use]
pub fn skip_chroma_residual(residual: &[i16], n: usize) -> bool {
    let sad: u32 = (0..n)
        .step_by(2)
        .map(|r| {
            residual[r * n..(r + 1) * n]
                .iter()
                .map(|&v| u32::from(v.unsigned_abs()))
                .sum::<u32>()
        })
        .sum();
    sad * CHROMA_SKIP_SAD_DEN < CHROMA_SKIP_SAD_NUM * (n * n) as u32
}

/// Pinned SVT light-PD1 pre-transform score. Neighbour bonuses apply only
/// with low prediction energy and both neighbours available. Low-qindex
/// penalties protect detail, especially in luma-dominant input.
#[must_use]
pub fn pre_tx_skip_score(
    low_energy: bool,
    neighbours: Option<(bool, bool)>,
    rd_skip: bool,
    qindex: u32,
    luma_dominant: bool,
) -> i32 {
    let mut score = 0;
    if low_energy {
        score += 50;
        if let Some((both_skip, both_nearest)) = neighbours {
            score += if both_skip { 20 } else { 0 };
            score += if both_nearest { 15 } else { 0 };
            score += if both_skip && both_nearest { 15 } else { 0 };
        }
    }
    if rd_skip {
        score += 150;
    }
    score
        - match (qindex, luma_dominant) {
            (0..32, true) => 200,
            (0..32, false) => 20,
            (32..64, true) => 100,
            (64..128, true) => 60,
            _ => 0,
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pre_transform_score_keeps_energy_neighbour_and_rd_signals_separate() {
        assert_eq!(
            pre_tx_skip_score(false, Some((true, true)), false, 128, true),
            0
        );
        assert_eq!(pre_tx_skip_score(true, None, false, 128, true), 50);
        assert_eq!(
            pre_tx_skip_score(true, Some((true, false)), false, 128, true),
            70
        );
        assert_eq!(
            pre_tx_skip_score(true, Some((false, true)), false, 128, true),
            65
        );
        assert_eq!(
            pre_tx_skip_score(true, Some((true, true)), false, 128, true),
            100
        );
        assert_eq!(pre_tx_skip_score(false, None, true, 128, true), 150);
        assert_eq!(
            pre_tx_skip_score(true, Some((true, true)), true, 128, true),
            250
        );
    }

    #[test]
    fn pre_transform_quantizer_protection_matches_source_boundaries() {
        for (q, penalty) in [
            (31, 200),
            (32, 100),
            (63, 100),
            (64, 60),
            (127, 60),
            (128, 0),
        ] {
            assert_eq!(pre_tx_skip_score(false, None, true, q, true), 150 - penalty);
            assert_eq!(
                pre_tx_skip_score(false, None, true, q, false),
                if q < 32 { 130 } else { 150 }
            );
        }
    }

    #[test]
    fn shaving_drops_isolated_trailing_ones() {
        let scan: Vec<u16> = (0..16).collect();
        let mut levels = vec![0i32; 16];
        levels[0] = 5;
        levels[12] = 1;
        let eob = shave_trailing_ones(&scan, &mut levels, 13);
        assert_eq!((eob, levels[12]), (1, 0));
        // A ±1 close to other levels stays.
        levels[3] = -1;
        assert_eq!(shave_trailing_ones(&scan, &mut levels, 4), 4);
    }
}
