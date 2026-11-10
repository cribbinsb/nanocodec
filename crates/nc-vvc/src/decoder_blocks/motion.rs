//! H.266 multi-reference spatial/history motion derivation for general P pictures.
//! Uses the existing sixteenth-sample vector type; BSD-Clear `VVdeC` `UnitTools` reference.
use super::{Inter, Unit};
use crate::motion::Mv16;
use nc_common::decode::{DecodeError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Motion {
    pub reference: u8,
    pub vector: Mv16,
}

pub(crate) fn derive(
    units: &mut [Unit],
    dimensions: [usize; 2],
    ctu_log2: u8,
    merge_log2: u8,
    references: &[i32],
    maximum: u8,
) -> Result<()> {
    let stride = dimensions[0].div_ceil(4);
    let mut grid = vec![None; stride * dimensions[1].div_ceil(4)];
    let mut history = Vec::with_capacity(5);
    let mut row = usize::MAX;
    for unit in units {
        if unit.channel != 0 {
            continue;
        }
        let n = unit.node;
        if n.y >> ctu_log2 != row {
            row = n.y >> ctu_log2;
            history.clear();
        }
        let at = |x: usize, y: usize| {
            if x < dimensions[0] && y < dimensions[1] {
                grid[(y >> 2) * stride + (x >> 2)]
            } else {
                None
            }
        };
        let positions = [
            (n.x + n.width - 1, n.y.wrapping_sub(1)),
            (n.x.wrapping_sub(1), n.y + n.height - 1),
            (n.x + n.width, n.y.wrapping_sub(1)),
            (n.x.wrapping_sub(1), n.y + n.height),
            (n.x.wrapping_sub(1), n.y.wrapping_sub(1)),
        ];
        let spatial = positions.map(|(x, y)| at(x, y));
        let resolved = match unit.inter {
            None => None,
            Some(Inter::Merge(index)) => {
                let eligible = std::array::from_fn(|i| {
                    let (x, y) = positions[i];
                    spatial[i].filter(|_| {
                        x >> merge_log2 != n.x >> merge_log2 || y >> merge_log2 != n.y >> merge_log2
                    })
                });
                Some(merge(eligible, &history, references.len(), maximum)[usize::from(index)])
            }
            Some(Inter::Amvp {
                reference,
                mvp,
                mvd,
            }) => {
                let predictor = amvp(spatial, &history, reference, references)[usize::from(mvp)];
                Some(Motion {
                    reference,
                    vector: Mv16 {
                        x: wrap_component(predictor.x + 4 * mvd[0]),
                        y: wrap_component(predictor.y + 4 * mvd[1]),
                    },
                })
            }
        };
        if let Some(motion) = resolved {
            if usize::from(motion.reference) >= references.len() {
                return Err(DecodeError::Malformed("VVC unavailable motion reference"));
            }
            if (n.x + n.width) >> merge_log2 > n.x >> merge_log2
                && (n.y + n.height) >> merge_log2 > n.y >> merge_log2
            {
                history.retain(|&old| old != motion);
                if history.len() == 5 {
                    history.remove(0);
                }
                history.push(motion);
            }
        }
        unit.motion = resolved;
        for y in (n.y..n.y + n.height).step_by(4) {
            for x in (n.x..n.x + n.width).step_by(4) {
                grid[(y >> 2) * stride + (x >> 2)] = resolved;
            }
        }
    }
    Ok(())
}

fn merge(
    [above, left, right, below, corner]: [Option<Motion>; 5],
    history: &[Motion],
    references: usize,
    maximum: u8,
) -> Vec<Motion> {
    let differs = |a: Option<Motion>, b: Option<Motion>| a.filter(|&a| b != Some(a));
    let mut list: Vec<_> = [
        above,
        differs(left, above),
        differs(right, above),
        differs(below, left),
    ]
    .into_iter()
    .flatten()
    .collect();
    if list.len() < 4 {
        list.extend(differs(differs(corner, left), above));
    }
    let maximum = usize::from(maximum);
    list.truncate(maximum);
    for (age, &candidate) in history.iter().rev().enumerate() {
        if list.len() >= maximum.saturating_sub(1) {
            break;
        }
        if age >= 2 || (Some(candidate) != left && Some(candidate) != above) {
            list.push(candidate);
        }
    }
    if list.len() > 1 && list.len() < maximum {
        let sum = Mv16 {
            x: list[0].vector.x + list[1].vector.x,
            y: list[0].vector.y + list[1].vector.y,
        }
        .round(1);
        list.push(Motion {
            reference: list[0].reference,
            vector: Mv16 {
                x: sum.x >> 1,
                y: sum.y >> 1,
            },
        });
    }
    let zero_start = list.len();
    while list.len() < maximum {
        let index = list.len() - zero_start;
        list.push(Motion {
            reference: if index < references { index as u8 } else { 0 },
            vector: Mv16::ZERO,
        });
    }
    list
}
fn amvp(
    [above, left, right, below, corner]: [Option<Motion>; 5],
    history: &[Motion],
    reference: u8,
    references: &[i32],
) -> [Mv16; 2] {
    let same = |motion: Option<Motion>| {
        motion
            .filter(|m| {
                references.get(usize::from(m.reference)) == references.get(usize::from(reference))
            })
            .map(|m| m.vector.round(2))
    };
    let first = same(below).or_else(|| same(left));
    let second = same(right).or_else(|| same(above)).or_else(|| same(corner));
    let mut list: Vec<_> = first
        .into_iter()
        .chain(second.filter(|&m| first != Some(m)))
        .collect();
    for &candidate in history.iter().take(4) {
        if list.len() == 2 {
            break;
        }
        list.extend(same(Some(candidate)));
    }
    list.resize(2, Mv16::ZERO);
    [list[0], list[1]]
}

// H.266 §8.5.2.14 uses signed 18-bit modular reduction for decoded MVD sums,
// unlike the saturating clip used when deriving an affine model.
fn wrap_component(value: i32) -> i32 {
    const STORAGE_BITS: u32 = 18;
    (value << (32 - STORAGE_BITS)) >> (32 - STORAGE_BITS)
}

#[cfg(test)]
#[path = "motion_tests.rs"]
mod tests;
