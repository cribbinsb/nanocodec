//! Spatial direct prediction of a macroblock in a B slice (H.264
//! §8.4.1.2.2): the motion of `B_Skip` and `B_Direct_16x16`, derived from
//! the neighbours and from which parts of the following picture stand still.
//!
//! Each list has one picture here, so `refIdxLX` is 0 where a neighbour A, B
//! or C predicts from list X, and the list is unused where none does (both
//! are used, with zero vectors, where no neighbour predicts from either). The
//! vector is the 16x16 prediction in that list, except in quadrants the
//! following picture codes as still (`colZeroFlag`), where it is zero.
//!
//! Spatial and not temporal direct (§8.4.1.2.3): that one always averages
//! both lists and scales the vector of the following picture, which has none
//! to give in intra blocks. This one follows the neighbours' choice of list and
//! needs one bit of the following picture per 8x8 block
//! ([`StillQuadrants`]; one vector per block suffices as
//! `direct_8x8_inference_flag` is 1 and no partition is smaller).

use nc_encoder::Mv;

use crate::mbinfo::{BVectors, LISTS, MbInfo, Neighbours};
use crate::mvpred::{median_prediction, neighbours_16x16};

/// Quarter samples a vector component may have in a still quadrant
/// (`colZeroFlag`, §8.4.1.2.2: "in the range of -1 to 1, inclusive").
const STILL_VECTOR_MAX: u16 = 1;

/// Which 8x8 quadrants of a picture stand still, as the picture coded before
/// it in display order reads them (`colZeroFlag`): one mask per macroblock,
/// bit per quadrant, raster.
#[derive(Debug, Default)]
pub struct StillQuadrants(Vec<u8>);

impl StillQuadrants {
    /// Record the picture coded as `mbs`, a P picture.
    pub fn record(&mut self, mbs: &[Option<MbInfo>]) {
        self.0.clear();
        self.0
            .extend(mbs.iter().map(|mb| mb.as_ref().map_or(0, still_mask)));
    }

    /// The mask of macroblock `index`.
    pub fn at(&self, index: usize) -> u8 {
        self.0[index]
    }
}

/// The quadrants of `mb` that predict from reference index 0 with a vector
/// within [`STILL_VECTOR_MAX`] of zero.
fn still_mask(mb: &MbInfo) -> u8 {
    let motion = &mb.motion[0];
    if motion.ref_idx != 0 {
        return 0;
    }
    let still =
        |mv: Mv| mv.x.unsigned_abs() <= STILL_VECTOR_MAX && mv.y.unsigned_abs() <= STILL_VECTOR_MAX;
    motion
        .mvs
        .iter()
        .enumerate()
        .fold(0, |mask, (quadrant, &mv)| {
            mask | u8::from(still(mv)) << quadrant
        })
}

/// What a macroblock's neighbours predict for it in a B slice.
#[derive(Debug, Clone, Copy)]
pub struct BPredictors {
    /// The motion of `B_Skip` and `B_Direct_16x16`.
    pub direct: BVectors,
    /// The predicted vector of a 16x16 partition in each list (§8.4.1.3).
    pub mvp: [Mv; LISTS],
}

impl BPredictors {
    /// Those of the macroblock with neighbours `nb` whose collocated one in
    /// the following picture is still in the quadrants `still` (0 where that
    /// picture is a long-term one, §8.4.1.2.2).
    pub fn derive(nb: &Neighbours<'_>, still: u8) -> Self {
        let around = [neighbours_16x16::<0>(nb), neighbours_16x16::<1>(nb)];
        let used = around.map(|n| n.iter().any(|n| n.uses_list()));
        let mvp = around.map(|n| median_prediction(n, 0));
        let direct = if used == [false; LISTS] {
            [Some([Mv::ZERO; 4]); LISTS]
        } else {
            core::array::from_fn(|list| {
                used[list].then(|| {
                    core::array::from_fn(|quadrant| {
                        if (still >> quadrant) & 1 != 0 {
                            Mv::ZERO
                        } else {
                            mvp[list]
                        }
                    })
                })
            })
        };
        Self { direct, mvp }
    }

    /// The vector of the derived motion in each list, where it has one
    /// throughout the macroblock.
    pub fn uniform_direct(&self) -> Option<[Option<Mv>; LISTS]> {
        let one = |mvs: &[Mv; 4]| mvs.iter().all(|&mv| mv == mvs[0]);
        self.direct
            .iter()
            .flatten()
            .all(one)
            .then(|| self.direct.map(|mvs| mvs.map(|mvs| mvs[0])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mbinfo::{ListMotion, b_motion};
    use crate::syntax::skip_info;

    const MOVING: Mv = Mv { x: 6, y: -3 };

    fn b_record(vectors: BVectors) -> MbInfo {
        skip_info(b_motion(&vectors, [[[0; 2]; 4]; LISTS]))
    }

    #[test]
    fn lists_no_neighbour_uses_are_left_out() {
        let left = b_record([None, Some([MOVING; 4])]);
        let nb = Neighbours {
            left: Some(&left),
            ..Neighbours::default()
        };
        let predictors = BPredictors::derive(&nb, 0);
        assert_eq!(predictors.direct, [None, Some([MOVING; 4])]);
        assert_eq!(predictors.uniform_direct(), Some([None, Some(MOVING)]));
    }

    #[test]
    fn without_inter_neighbours_both_lists_stand_still() {
        let expected = [Some([Mv::ZERO; 4]); LISTS];
        let nothing = BPredictors::derive(&Neighbours::default(), 0);
        assert_eq!(nothing.direct, expected);
    }

    #[test]
    fn still_quadrants_of_the_following_picture_zero_the_vector() {
        let mut following = skip_info([
            ListMotion::new(0, [Mv { x: 1, y: -1 }, MOVING, Mv { x: 2, y: 0 }, Mv::ZERO]),
            ListMotion::UNUSED,
        ]);
        let mut still = StillQuadrants::default();
        still.record(&[Some(following)]);
        assert_eq!(still.at(0), 0b1001);
        let left = b_record([Some([MOVING; 4]); LISTS]);
        let nb = Neighbours {
            left: Some(&left),
            ..Neighbours::default()
        };
        let quadrants = [Mv::ZERO, MOVING, MOVING, Mv::ZERO];
        let predictors = BPredictors::derive(&nb, still.at(0));
        assert_eq!(predictors.direct, [Some(quadrants); LISTS]);
        assert_eq!(predictors.uniform_direct(), None);
        // The long-term picture (index 1) and intra blocks never count.
        following.motion[0].ref_idx = 1;
        still.record(&[Some(following), None]);
        assert_eq!([still.at(0), still.at(1)], [0, 0]);
    }
}
