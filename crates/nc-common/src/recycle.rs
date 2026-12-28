//! Reuse of picture buffers across frames.
//!
//! A decoder allocates a reconstruction and an output picture per frame and
//! drops pictures as references are replaced. [`Picture::new`] zeroes every
//! sample (borders included), which costs as much as a frame copy; keeping
//! released pictures for the next frame of the same geometry avoids both
//! the allocation and the zeroing. A reused picture holds stale samples, so
//! only code that writes every sample it later reads may take one.
//!
//! The pictures are charged to the decoder's [`MemoryAccount`], spare ones too:
//! when it has no room for another, spares of other sizes are freed first.

use crate::error::{Error, Result};
use crate::limits::MemoryAccount;
use crate::picture::{ChromaFormat, Picture, PlaneIndex};
use crate::plane::ROW_ALIGNMENT;
use crate::sample::Sample;

/// Most pictures kept: up to a full 16-picture DPB/reorder window in flight
/// without re-zeroing frame allocations across GOP boundaries.
const MAX_SPARE_PICTURES: usize = 16;

/// Released pictures kept for reuse by later frames.
#[derive(Debug)]
pub struct PictureRecycler<T: Sample = u8> {
    spare: Vec<Picture<T>>,
    account: MemoryAccount,
}

impl<T: Sample> Default for PictureRecycler<T> {
    fn default() -> Self {
        Self::charging(&MemoryAccount::default())
    }
}

impl<T: Sample> PictureRecycler<T> {
    /// A recycler whose pictures are charged to `account`.
    #[must_use]
    pub fn charging(account: &MemoryAccount) -> Self {
        Self {
            spare: Vec::new(),
            account: account.clone(),
        }
    }

    /// A `width` x `height` picture with `luma_border` (as [`Picture::new`]):
    /// a released one of exactly that geometry if available, its samples
    /// stale, else a new zeroed one.
    ///
    /// # Errors
    ///
    /// As [`Picture::new`].
    pub fn take(&mut self, width: usize, height: usize, luma_border: usize) -> Result<Picture<T>> {
        self.take_with_format(width, height, ChromaFormat::Yuv420, luma_border)
    }

    /// [`PictureRecycler::take`] of a picture in chroma `format` (as
    /// [`Picture::with_format`]).
    ///
    /// # Errors
    ///
    /// As [`Picture::with_format`]; [`Error::LimitExceeded`] when the account
    /// has no room, before anything is allocated.
    pub fn take_with_format(
        &mut self,
        width: usize,
        height: usize,
        format: ChromaFormat,
        luma_border: usize,
    ) -> Result<Picture<T>> {
        let spare = self
            .spare
            .iter()
            .position(|p| {
                p.chroma_format() == format && has_geometry(p, width, height, luma_border)
            })
            .map(|index| self.spare.swap_remove(index));
        let needed = match &spare {
            Some(_) => 0,
            None => Picture::<T>::bytes_of((width, height), format, luma_border)?,
        };
        // A decoder charges its per-block state just before, so that even a
        // spare picture may pass the limit.
        while !self.account.has_room(needed) {
            if self.spare.pop().is_none() {
                return Err(Error::LimitExceeded("memory"));
            }
        }
        match spare {
            Some(picture) => Ok(picture),
            None => Picture::with_format(width, height, format, luma_border)
                .map(|picture| picture.charged_to(&self.account)),
        }
    }

    /// Keep `picture` for a later [`PictureRecycler::take`] (dropped when
    /// enough are kept already).
    pub fn give(&mut self, picture: Picture<T>) {
        if self.spare.len() < MAX_SPARE_PICTURES {
            self.spare.push(picture);
        }
    }
}

/// Whether `picture` is what `Picture::new(width, height, luma_border)`
/// would allocate (same size and padding, so the same strides).
fn has_geometry<T: Sample>(
    picture: &Picture<T>,
    width: usize,
    height: usize,
    luma_border: usize,
) -> bool {
    let luma = picture.plane(PlaneIndex::Y);
    (picture.width(), picture.height()) == (width, height)
        && luma.border_y() == luma_border
        && luma.border_x() == luma_border.next_multiple_of(ROW_ALIGNMENT / T::BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuses_only_matching_geometry() {
        let mut recycler = PictureRecycler::<u8>::default();
        let mut picture = recycler.take(16, 8, 4).unwrap();
        picture.plane_mut(PlaneIndex::Y).view_mut().row_mut(0)[0] = 7;
        recycler.give(picture);
        // Another border or size gets a fresh, zeroed picture.
        assert_eq!(
            recycler
                .take(16, 8, 0)
                .unwrap()
                .plane(PlaneIndex::Y)
                .view()
                .row(0)[0],
            0
        );
        assert_eq!(
            recycler
                .take(16, 10, 4)
                .unwrap()
                .plane(PlaneIndex::Y)
                .view()
                .row(0)[0],
            0
        );
        // The same geometry gets the released picture back, samples stale.
        let reused = recycler.take(16, 8, 4).unwrap();
        assert_eq!(reused.plane(PlaneIndex::Y).view().row(0)[0], 7);
        assert!(recycler.spare.is_empty());
    }

    #[test]
    fn spares_make_room_before_the_limit_refuses() {
        let mut allowance = crate::Allowance::default();
        let one = Picture::<u8>::bytes_of((64, 64), ChromaFormat::Yuv420, 0).unwrap();
        allowance.set_limits(crate::DecodeLimits {
            memory: Some(2 * one as u64),
            ..crate::DecodeLimits::default()
        });
        let mut recycler = PictureRecycler::<u8>::charging(allowance.memory());
        let held = recycler.take(64, 64, 0).unwrap();
        assert_eq!(allowance.memory().held(), held.allocated_bytes() as u64);
        let spare = recycler.take(64, 64, 0).unwrap();
        assert!(matches!(
            recycler.take(64, 64, 0),
            Err(Error::LimitExceeded("memory"))
        ));
        recycler.give(spare);
        // A smaller picture fits once the spare one is freed.
        let small = recycler.take(32, 32, 0).unwrap();
        assert!(recycler.spare.is_empty());
        drop((held, small));
        assert_eq!(allowance.memory().held(), 0);
    }

    #[test]
    fn keeps_a_bounded_number() {
        let mut recycler = PictureRecycler::<u8>::default();
        for _ in 0..2 * MAX_SPARE_PICTURES {
            recycler.give(Picture::new(8, 8, 0).unwrap());
        }
        assert_eq!(recycler.spare.len(), MAX_SPARE_PICTURES);
    }
}
