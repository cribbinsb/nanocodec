//! The decoder's picture buffer for the emitted subset: picture order count
//! (HEVC §8.3.1), short-term reference picture sets (§8.3.2) and the one
//! list-0 reference with its collocated motion.
//!
//! Every decoded picture is kept until a later picture's reference picture
//! set leaves it out, so streams with sub-layers removed (§10) decode with
//! the same reference sets: entries that are only kept for later pictures
//! ("foll") may be missing, the used entry may not.

use nc_common::Picture;
use nc_common::decode::DecodeError;

use crate::collocated::Collocated;
use crate::grid::Grid;

/// `MaxPicOrderCntLsb` (`log2_max_pic_order_cnt_lsb_minus4` = 4).
const MAX_POC_LSB: i32 = 256;

/// One decoded picture kept for reference.
#[derive(Debug)]
struct StoredPicture {
    poc: i32,
    picture: Picture,
    grid: Grid,
    /// POC distance this picture's vectors span (its own reference).
    motion_distance: i32,
}

/// A reference picture set entry: POC distance back, and whether the
/// current picture uses it.
pub(super) type SetEntry = (u32, bool);

/// The reference of the current picture.
pub(super) struct Reference<'a> {
    pub picture: &'a Picture,
    pub collocated: Collocated<'a>,
}

/// Decoded pictures and POC state.
#[derive(Debug, Default)]
pub(super) struct Dpb {
    pictures: Vec<StoredPicture>,
    /// `prevTid0Pic`'s POC LSB and MSB (§8.3.1).
    prev_tid0: (i32, i32),
}

impl Dpb {
    /// Test hook: overwrite every reference picture with `value`, as a
    /// decoder that lost a frame would hold wrong references (intra-refresh
    /// recovery tests).
    #[cfg(test)]
    pub(super) fn corrupt_pictures(&mut self, value: u8) {
        for stored in &mut self.pictures {
            for plane in nc_common::PlaneIndex::ALL {
                stored.picture.plane_mut(plane).view_mut().fill(value);
            }
            stored.picture.extend_borders();
        }
    }
    /// The POC of a picture with `poc_lsb` (§8.3.1); an IDR picture resets
    /// the buffer and has POC 0.
    pub fn picture_order_count(&mut self, idr: bool, poc_lsb: u32) -> i32 {
        if idr {
            self.pictures.clear();
            self.prev_tid0 = (0, 0);
            return 0;
        }
        let lsb = poc_lsb as i32;
        let (prev_lsb, prev_msb) = self.prev_tid0;
        let msb = if lsb < prev_lsb && prev_lsb - lsb >= MAX_POC_LSB / 2 {
            prev_msb + MAX_POC_LSB
        } else if lsb > prev_lsb && lsb - prev_lsb > MAX_POC_LSB / 2 {
            prev_msb - MAX_POC_LSB
        } else {
            prev_msb
        };
        msb + lsb
    }

    /// Apply the reference picture set of a picture at `poc` (§8.3.2):
    /// keep only the pictures it lists, and return the first used one.
    ///
    /// # Errors
    ///
    /// No used entry, or a used picture that is not available.
    pub fn apply_set(&mut self, poc: i32, set: &[SetEntry]) -> Result<Reference<'_>, DecodeError> {
        let wanted = |p: &StoredPicture| set.iter().any(|&(d, _)| poc - d as i32 == p.poc);
        self.pictures.retain(wanted);
        let &(distance, _) = set.iter().find(|e| e.1).ok_or(DecodeError::Unsupported(
            "reference set without a used picture",
        ))?;
        let target = poc - distance as i32;
        let stored = self
            .pictures
            .iter()
            .find(|p| p.poc == target)
            .ok_or(DecodeError::Malformed("missing reference picture"))?;
        Ok(Reference {
            picture: &stored.picture,
            collocated: Collocated {
                grid: &stored.grid,
                col_distance: stored.motion_distance,
                cur_distance: poc - stored.poc,
            },
        })
    }

    /// Keep a decoded picture. `motion_distance` is the POC distance to its
    /// reference (unused for intra pictures); `tid0` marks a `TemporalId` 0
    /// picture that is not a sub-layer non-reference picture, which anchors
    /// later POC derivation.
    pub fn store(
        &mut self,
        poc: i32,
        poc_lsb: u32,
        (picture, grid): (Picture, Grid),
        motion_distance: i32,
        tid0: bool,
    ) {
        if tid0 {
            self.prev_tid0 = (poc_lsb as i32, poc - poc_lsb as i32);
        }
        self.pictures.push(StoredPicture {
            poc,
            picture,
            grid,
            motion_distance,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture() -> (Picture, Grid) {
        (Picture::new(16, 16, 0).unwrap(), Grid::new(16, 16))
    }

    #[test]
    fn poc_wraps_through_the_previous_t0() {
        let mut dpb = Dpb::default();
        assert_eq!(dpb.picture_order_count(true, 0), 0);
        dpb.store(252, 252, picture(), 4, true);
        assert_eq!(dpb.picture_order_count(false, 0), 256);
        assert_eq!(dpb.picture_order_count(false, 254), 254);
    }

    #[test]
    fn sets_keep_listed_pictures_and_tolerate_missing_foll() {
        let mut dpb = Dpb::default();
        dpb.picture_order_count(true, 0);
        dpb.store(0, 0, picture(), 1, true);
        dpb.store(2, 2, picture(), 2, false);
        // L1T3 position 3 of an extracted T0+T1 stream: uses POC 2, keeps 0.
        let reference = dpb.apply_set(3, &[(1, true), (3, false)]).unwrap();
        assert_eq!(reference.collocated.col_distance, 2);
        assert_eq!(reference.collocated.cur_distance, 1);
        assert_eq!(dpb.pictures.len(), 2);
        // T0 at POC 4 drops POC 2.
        assert!(dpb.apply_set(4, &[(4, true)]).is_ok());
        assert_eq!(dpb.pictures.len(), 1);
        assert!(dpb.apply_set(5, &[(2, true)]).is_err());
    }
}
