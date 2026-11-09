//! H.266 §9.3 grouped diagonal coefficient scans, prepared at compile time.
//!
//! Like HEVC's cached scans, these tables keep syntax traversal out of the
//! per-candidate allocation path. All emitted square transforms use 4x4 groups.

/// Coefficients of one 4x4 coefficient group: [`positions`] visits the
/// groups in [`groups`] order, this many positions each.
pub(crate) const GROUP_SIZE: usize = 16;

const fn diagonal<const N: usize>(side: usize) -> [usize; N] {
    assert!(N == side * side);
    let mut order = [0; N];
    let (mut sum, mut index) = (0, 0);
    while sum < 2 * side - 1 {
        let mut x = sum.saturating_sub(side - 1);
        while x <= sum && x < side {
            order[index] = (sum - x) * side + x;
            index += 1;
            x += 1;
        }
        sum += 1;
    }
    order
}
const D1: [usize; 1] = diagonal(1);
const D2: [usize; 4] = diagonal(2);
const D4: [usize; 16] = diagonal(4);
const D8: [usize; 64] = diagonal(8);

pub(crate) const fn groups(side: usize) -> &'static [usize] {
    match side {
        4 => &D1,
        8 => &D2,
        16 => &D4,
        32 => &D8,
        _ => panic!("unsupported VVC transform size"),
    }
}
const fn grouped<const N: usize>(side: usize) -> [usize; N] {
    assert!(N == side * side);
    let groups = groups(side);
    let mut order = [0; N];
    let mut index = 0;
    while index < N {
        let group = groups[index / 16];
        let local = D4[index % 16];
        order[index] =
            (group / (side / 4) * 4 + local / 4) * side + group % (side / 4) * 4 + local % 4;
        index += 1;
    }
    order
}
const S4: [usize; 16] = grouped(4);
const S8: [usize; 64] = grouped(8);
const S16: [usize; 256] = grouped(16);
const S32: [usize; 1024] = grouped(32);

pub(crate) fn positions(side: usize) -> &'static [usize] {
    match side {
        4 => &S4,
        8 => &S8,
        16 => &S16,
        32 => &S32,
        _ => panic!("unsupported VVC transform size"),
    }
}

/// The inverse of a grouped scan: each raster position's scan index.
const fn inverse<const N: usize>(scan: &[usize; N]) -> [usize; N] {
    let mut out = [0; N];
    let mut index = 0;
    while index < N {
        out[scan[index]] = index;
        index += 1;
    }
    out
}
const I4: [usize; 16] = inverse(&S4);
const I8: [usize; 64] = inverse(&S8);
const I16: [usize; 256] = inverse(&S16);
const I32: [usize; 1024] = inverse(&S32);

/// The scan index of each raster position (the inverse of [`positions`]).
pub(crate) fn indices(side: usize) -> &'static [usize] {
    match side {
        4 => &I4,
        8 => &I8,
        16 => &I16,
        32 => &I32,
        _ => panic!("unsupported VVC transform size"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouped_scans_cover_each_coefficient_once() {
        assert_eq!(S4, [0, 4, 1, 8, 5, 2, 12, 9, 6, 3, 13, 10, 7, 14, 11, 15]);
        for side in [4, 8, 16, 32] {
            for (index, &position) in positions(side).iter().enumerate() {
                assert_eq!(indices(side)[position], index);
            }
            let mut sorted = positions(side).to_vec();
            sorted.sort_unstable();
            assert_eq!(sorted, (0..side * side).collect::<Vec<_>>());
            for group in positions(side).as_chunks::<16>().0 {
                let origin = group[0];
                assert!(group.iter().all(
                    |&p| p / side / 4 == origin / side / 4 && p % side / 4 == origin % side / 4
                ));
            }
        }
    }
}
