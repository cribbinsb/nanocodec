//! Reuse of decoded picture buffers. Every picture the decoder allocates
//! stays listed here; one is free again when the list holds its only
//! reference (the DPB released it, or it was never a reference). Reusing
//! it skips the allocation and zeroing of a padded frame per picture:
//! reconstruction writes every sample of the coded area anyway.

use std::sync::Arc;

use nc_common::Picture;

use super::Result;
use super::sps::MAX_DPB_FRAMES;

/// Buffers kept beyond the DPB's own: the current picture and one spare.
const SPARE_PICTURES: usize = 2;

/// The decoder's picture buffers.
#[derive(Debug, Default)]
pub(super) struct PicturePool {
    pictures: Vec<Arc<Picture>>,
}

impl PicturePool {
    /// A `width` x `height` picture with a `border`: a free buffer of that
    /// size, or a new one. Its samples are stale.
    pub fn take(&mut self, width: usize, height: usize, border: usize) -> Result<Picture> {
        // Free buffers of another size (after a resolution change) go.
        self.pictures
            .retain(|p| Arc::strong_count(p) > 1 || (p.width(), p.height()) == (width, height));
        let free = self.pictures.iter().position(|p| Arc::strong_count(p) == 1);
        if let Some(index) = free {
            let shared = self.pictures.swap_remove(index);
            if let Ok(picture) = Arc::try_unwrap(shared) {
                return Ok(picture);
            }
        }
        Ok(Picture::new(width, height, border)?)
    }

    /// Share `picture` (a reference picture) and keep track of it.
    pub fn share(&mut self, picture: Picture) -> Arc<Picture> {
        let shared = Arc::new(picture);
        self.keep(shared.clone());
        shared
    }

    /// Return a picture nothing else uses.
    pub fn give_back(&mut self, picture: Picture) {
        self.keep(Arc::new(picture));
    }

    fn keep(&mut self, shared: Arc<Picture>) {
        self.pictures.push(shared);
        // Bound memory: drop free buffers beyond what a full DPB needs.
        while self.pictures.len() > MAX_DPB_FRAMES + SPARE_PICTURES {
            match self.pictures.iter().position(|p| Arc::strong_count(p) == 1) {
                Some(index) => {
                    self.pictures.swap_remove(index);
                }
                None => break,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn released_pictures_are_reused() {
        let mut pool = PicturePool::default();
        let picture = pool.take(16, 16, 0).unwrap();
        let shared = pool.share(picture);
        let pointer = shared
            .plane(nc_common::PlaneIndex::Y)
            .view()
            .data()
            .as_ptr();
        // Still referenced: a new buffer.
        let other = pool.take(16, 16, 0).unwrap();
        assert_ne!(
            other.plane(nc_common::PlaneIndex::Y).view().data().as_ptr(),
            pointer
        );
        drop(shared);
        let reused = pool.take(16, 16, 0).unwrap();
        assert_eq!(
            reused
                .plane(nc_common::PlaneIndex::Y)
                .view()
                .data()
                .as_ptr(),
            pointer
        );
    }
}
