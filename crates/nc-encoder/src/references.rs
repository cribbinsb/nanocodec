//! The reconstructions the encoder keeps: one per reference slot of the
//! temporal structure (`structure.rs`), plus the picture being coded.
//!
//! Slots hold indices into a small pool, so a key frame that refreshes
//! every slot, or a frame that refreshes none (a droppable top-layer frame),
//! costs no picture copies. A flat chain uses one slot and two pictures,
//! alternating exactly like a swap of "current" and "previous".

use nc_analysis::link::{MAX_REFERENCE_SLOTS, SlotMask};
use nc_common::Picture;

/// Reconstructed pictures by reference slot.
#[derive(Debug)]
pub(crate) struct ReferencePool {
    pictures: Vec<Picture>,
    /// The picture each slot holds.
    slots: [usize; MAX_REFERENCE_SLOTS],
    /// Slots in use (the rest are never read or refreshed).
    slot_count: usize,
    /// The picture being coded; no slot holds it.
    current: usize,
    /// The most recently finished picture.
    last: usize,
}

impl ReferencePool {
    /// A pool for `slot_count` slots of `width` x `height` pictures with
    /// `border` samples of border.
    ///
    /// # Errors
    ///
    /// If the picture dimensions are invalid.
    pub(crate) fn new(
        width: usize,
        height: usize,
        border: usize,
        slot_count: usize,
    ) -> nc_common::Result<Self> {
        debug_assert!((1..=MAX_REFERENCE_SLOTS).contains(&slot_count));
        let pictures = (0..=slot_count)
            .map(|_| Picture::new(width, height, border))
            .collect::<nc_common::Result<Vec<_>>>()?;
        Ok(Self {
            pictures,
            slots: [0; MAX_REFERENCE_SLOTS],
            slot_count,
            current: 1,
            last: 0,
        })
    }

    /// The reference in `slot` and the picture to reconstruct into.
    pub(crate) fn frame(&mut self, slot: usize) -> (&Picture, &mut Picture) {
        let (reference, current) = (self.slots[slot], self.current);
        debug_assert_ne!(reference, current);
        if reference < current {
            let (low, high) = self.pictures.split_at_mut(current);
            (&low[reference], &mut high[0])
        } else {
            let (low, high) = self.pictures.split_at_mut(reference);
            (&high[0], &mut low[current])
        }
    }

    /// Finish the current picture: extend its borders for prediction, make
    /// it the reference of every slot in `refresh`, and pick a free picture
    /// for the next frame.
    pub(crate) fn finish(&mut self, refresh: SlotMask) {
        self.pictures[self.current].extend_borders();
        for slot in 0..self.slot_count {
            if refresh.contains(slot) {
                self.slots[slot] = self.current;
            }
        }
        self.last = self.current;
        let held = &self.slots[..self.slot_count];
        self.current = (0..self.pictures.len())
            .find(|i| !held.contains(i))
            .expect("one picture more than slots, so one is always free");
    }

    /// The most recently finished picture.
    pub(crate) fn last(&self) -> &Picture {
        &self.pictures[self.last]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(pool: &mut ReferencePool, slot: usize, value: u8) {
        let (_, current) = pool.frame(slot);
        current
            .plane_mut(nc_common::PlaneIndex::Y)
            .view_mut()
            .row_mut(0)[0] = value;
    }

    fn first_sample(picture: &Picture) -> u8 {
        picture.plane(nc_common::PlaneIndex::Y).view().row(0)[0]
    }

    #[test]
    fn non_reference_frames_keep_slots_and_become_last() {
        let mut pool = ReferencePool::new(16, 16, 0, 2).unwrap();
        mark(&mut pool, 0, 10);
        pool.finish(SlotMask::ALL);
        mark(&mut pool, 0, 20);
        pool.finish(SlotMask::NONE);
        assert_eq!(first_sample(pool.last()), 20);
        assert_eq!(first_sample(pool.frame(0).0), 10);
        assert_eq!(first_sample(pool.frame(1).0), 10);
        mark(&mut pool, 0, 30);
        pool.finish(SlotMask::only(1));
        assert_eq!(first_sample(pool.frame(0).0), 10);
        assert_eq!(first_sample(pool.frame(1).0), 30);
    }
}
