//! The key interval as a feature of key-frame settings: `ln(N / 300)`, with
//! `N` the frames between scheduled keys.
//!
//! Why: a key's value scales with the frames that predict from it, and the
//! CPU of its searches amortises over them, so a key-frame setting tuned for
//! one interval is wrong at another. Settings that read this feature take it
//! as one term of a linear function whose weight is 0 by default (today's
//! constant setting): `rate.key_level_finer_ln_interval` and
//! `planner.key_rd_margin_ln_interval`.

/// The interval the constant settings were tuned at (10 s at 30 fps, the
/// BD-rate sweeps' key period): the feature is 0 there.
const REFERENCE_FRAMES: f64 = 300.0;
/// An open-ended GOP (no scheduled key, or intra refresh) counts as this
/// many seconds of frames.
const OPEN_GOP_SECONDS: f64 = 10.0;

/// `ln(N / REFERENCE_FRAMES)` for a key period of `period` frames at `fps`
/// (0 or `u32::MAX`: open-ended, [`OPEN_GOP_SECONDS`] of frames).
pub(crate) fn ln_interval(period: u64, fps: f64) -> f64 {
    let frames = if period == 0 || period >= u64::from(u32::MAX) {
        OPEN_GOP_SECONDS * fps
    } else {
        period as f64
    };
    (frames.max(1.0) / REFERENCE_FRAMES).ln()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_at_the_reference_interval() {
        assert_eq!(ln_interval(300, 30.0), 0.0);
    }

    #[test]
    fn open_ended_gops_count_as_ten_seconds() {
        assert_eq!(ln_interval(0, 30.0), 0.0);
        assert_eq!(ln_interval(u64::MAX, 30.0), 0.0);
        assert!((ln_interval(150, 30.0) - 0.5f64.ln()).abs() < 1e-12);
    }
}
