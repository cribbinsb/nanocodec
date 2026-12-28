//! Changing times from one scale to another, and decoding times from times of
//! showing.

/// `time` of `from` units per second in `to` units per second, rounded.
/// Both scales are positive.
pub(crate) fn rescale(time: i64, from: u32, to: u32) -> i64 {
    if from == to {
        return time;
    }
    let (from, to) = (i128::from(from), i128::from(to));
    let scaled = (i128::from(time) * to + from / 2).div_euclid(from);
    // A time of 2^53 one-second units in the finest scale does not fit.
    i64::try_from(scaled).unwrap_or(if time < 0 { i64::MIN / 4 } else { i64::MAX / 4 })
}

/// When each packet is decoded: as the caller said, else the times the
/// packets are shown at, in ascending order.
pub(crate) fn decode_times(times: impl Iterator<Item = (i64, Option<i64>)> + Clone) -> Vec<i64> {
    if let Some(given) = times.clone().map(|(_, dts)| dts).collect() {
        return given;
    }
    let mut shown: Vec<i64> = times.map(|(pts, _)| pts).collect();
    shown.sort_unstable();
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_round_to_the_nearest_and_never_overflow() {
        assert_eq!(rescale(-312, 48_000, 1000), -6);
        assert_eq!(rescale(1001, 30_000, 1000), 33);
        assert_eq!(rescale(7, 30, 30), 7);
        assert!(rescale(1 << 53, 1, u32::MAX) > 0);
        assert!(rescale(-(1 << 53), 1, u32::MAX) < 0);
    }

    #[test]
    fn decoding_times_are_the_callers_or_ascend() {
        let given = [(4, Some(1)), (3, Some(2))];
        assert_eq!(decode_times(given.into_iter()), [1, 2]);
        let shown = [(0, None), (2, None), (1, None)];
        assert_eq!(decode_times(shown.into_iter()), [0, 1, 2]);
    }
}
