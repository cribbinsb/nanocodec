//! Prepared AV2 Main10 and Main12 mixed projection edges shared by the word tiles.

pub(super) const TILE: usize = 8;
pub(super) const LEAD: isize = 9;
pub(super) const EDGE: usize = 64 + LEAD as usize + TILE + 3;

/// A corner at position -1 and forward samples at 0..side, with repeated
/// endpoints for whole-vector loads intersecting the other projected edge.
#[allow(clippy::inline_always)]
#[inline(always)]
pub(super) fn padded<const REVERSED: bool>(side: &[u16], corner: u16) -> [u16; EDGE] {
    let far = if REVERSED {
        side[0]
    } else {
        side[side.len() - 1]
    };
    let mut edge = [far; EDGE];
    edge[..LEAD as usize].fill(corner);
    let active = &mut edge[LEAD as usize..][..side.len()];
    if REVERSED {
        for (dst, &sample) in active.iter_mut().zip(side.iter().rev()) {
            *dst = sample;
        }
    } else {
        active.copy_from_slice(side);
    }
    edge
}
