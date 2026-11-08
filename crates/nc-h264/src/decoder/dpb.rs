//! The decoded picture buffer for the emitted subset: short-term frames
//! with sliding-window marking (§8.2.5.3) and `frame_num` gap filling
//! (§8.2.5.2), long-term frames from IDR marking or memory management
//! operations (§8.2.5.1, §8.2.5.4), and one-entry P reference lists with
//! optional modification by picture number or long-term picture number
//! (§8.2.4).
//!
//! Memory management operation 5 (which resets `frame_num`) is never
//! emitted and is rejected while parsing.

use nc_common::Picture;

use super::{DecodeError, Result};
use crate::params::MAX_FRAME_NUM;

/// One short-term reference frame. Frames inferred for a `frame_num` gap
/// ("non-existing" frames) have no picture and may not be referenced.
#[derive(Debug)]
struct ShortTermFrame {
    frame_num: u32,
    picture: Option<Picture>,
}

/// One long-term reference frame (`LongTermPicNum` = `LongTermFrameIdx`
/// for frames, eq. 8-29).
#[derive(Debug)]
struct LongTermFrame {
    long_term_frame_idx: u32,
    picture: Picture,
}

/// A `ref_pic_list_modification()` command (§7.3.3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Modification {
    /// `modification_of_pic_nums_idc` 0: subtract `abs_diff_pic_num_minus1 + 1`.
    Subtract(u32),
    /// `modification_of_pic_nums_idc` 1: add `abs_diff_pic_num_minus1 + 1`.
    Add(u32),
    /// `modification_of_pic_nums_idc` 2: the long-term picture with this
    /// `long_term_pic_num`.
    LongTerm(u32),
}

/// A memory management control operation (§7.3.3.3, Table 7-9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mmco {
    /// 1: the short-term picture `difference_of_pic_nums_minus1 + 1` below
    /// the current picture number becomes unused.
    ReleaseShortTerm(u32),
    /// 2: the long-term picture with this `long_term_pic_num` becomes unused.
    ReleaseLongTerm(u32),
    /// 3: a short-term picture (by `difference_of_pic_nums_minus1`) becomes
    /// long-term frame `long_term_frame_idx`.
    ShortTermToLongTerm {
        difference_of_pic_nums_minus1: u32,
        long_term_frame_idx: u32,
    },
    /// 4: `MaxLongTermFrameIdx` from `max_long_term_frame_idx_plus1`.
    MaxLongTermFrameIdx(u32),
    /// 6: the current picture becomes long-term frame `long_term_frame_idx`.
    CurrentToLongTerm(u32),
}

/// How a decoded reference picture is marked (`dec_ref_pic_marking()`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Marking {
    /// An IDR picture, long-term when `long_term_reference_flag` is set.
    Idr { long_term: bool },
    /// The sliding window (`adaptive_ref_pic_marking_mode_flag` 0).
    SlidingWindow,
    /// Memory management operations, in order.
    Adaptive(Vec<Mmco>),
}

/// Short-term reference frames (oldest first) and long-term frames.
#[derive(Debug, Default)]
pub(super) struct Dpb {
    frames: Vec<ShortTermFrame>,
    long_term: Vec<LongTermFrame>,
    /// `MaxLongTermFrameIdx` (`None`: "no long-term frame indices").
    max_long_term_frame_idx: Option<u32>,
    /// `PrevRefFrameNum` (§7.4.3).
    prev_ref_frame_num: u32,
    /// `max_num_ref_frames` of the active SPS.
    max_frames: usize,
    /// `gaps_in_frame_num_value_allowed_flag` of the active SPS.
    gaps_allowed: bool,
}

impl Dpb {
    /// Test hook: overwrite every reference picture with `value`, as a
    /// decoder that lost a frame would hold wrong references (intra-refresh
    /// recovery tests).
    #[cfg(test)]
    pub(super) fn corrupt_pictures(&mut self, value: u8) {
        let short_term = self.frames.iter_mut().filter_map(|f| f.picture.as_mut());
        let long_term = self.long_term.iter_mut().map(|f| &mut f.picture);
        for picture in short_term.chain(long_term) {
            for plane in nc_common::PlaneIndex::ALL {
                picture.plane_mut(plane).view_mut().fill(value);
            }
            picture.extend_borders();
        }
    }
    /// Start a coded video sequence at an IDR picture (§8.2.5.1: every
    /// reference picture is marked unused).
    pub fn start_idr(&mut self, max_frames: usize, gaps_allowed: bool) {
        self.frames.clear();
        self.long_term.clear();
        self.max_long_term_frame_idx = None;
        self.prev_ref_frame_num = 0;
        self.max_frames = max_frames.max(1);
        self.gaps_allowed = gaps_allowed;
    }

    /// Before decoding a non-IDR picture with `frame_num`: infer the frames
    /// of any `frame_num` gap (§8.2.5.2).
    ///
    /// # Errors
    ///
    /// A gap the SPS does not allow.
    pub fn fill_gap(&mut self, frame_num: u32) -> Result<()> {
        let expected = (self.prev_ref_frame_num + 1) % MAX_FRAME_NUM;
        if frame_num == self.prev_ref_frame_num || frame_num == expected {
            return Ok(());
        }
        if !self.gaps_allowed {
            return Err(DecodeError::Malformed("frame_num gap"));
        }
        let mut unused = expected;
        while unused != frame_num {
            self.slide_and_store(unused, None)?;
            unused = (unused + 1) % MAX_FRAME_NUM;
        }
        Ok(())
    }

    /// The reference picture at index 0 of the P list of a picture with
    /// `frame_num`, after `modifications` (§8.2.4.2.1: short-term frames by
    /// descending `PicNum`, then long-term frames by ascending
    /// `LongTermPicNum`; §8.2.4.3).
    ///
    /// # Errors
    ///
    /// An empty list, or a modification naming no usable frame.
    pub fn reference(&self, frame_num: u32, modifications: &[Modification]) -> Result<&Picture> {
        let short_term = |wanted: i64| {
            self.frames
                .iter()
                .find(|f| pic_num(f.frame_num, frame_num) == wanted)
                .and_then(|f| f.picture.as_ref())
        };
        let long_term = |wanted: u32| {
            self.long_term
                .iter()
                .find(|f| f.long_term_frame_idx == wanted)
                .map(|f| &f.picture)
        };
        let picture = match modifications.first() {
            // With one active entry, only the first command fills index 0.
            Some(&Modification::LongTerm(long_term_pic_num)) => long_term(long_term_pic_num),
            Some(&Modification::Subtract(minus1)) => {
                short_term(modified_pic_num(frame_num, -(i64::from(minus1) + 1)))
            }
            Some(&Modification::Add(minus1)) => {
                short_term(modified_pic_num(frame_num, i64::from(minus1) + 1))
            }
            None => match self
                .frames
                .iter()
                .max_by_key(|f| pic_num(f.frame_num, frame_num))
            {
                Some(newest) => newest.picture.as_ref(),
                None => self
                    .long_term
                    .iter()
                    .min_by_key(|f| f.long_term_frame_idx)
                    .map(|f| &f.picture),
            },
        };
        picture.ok_or(DecodeError::Malformed("missing H264 reference"))
    }

    /// Mark the decoded reference picture with `frame_num` (§8.2.5.1).
    ///
    /// # Errors
    ///
    /// Operations naming absent pictures or out-of-range indices, or more
    /// reference frames than `max_num_ref_frames`.
    pub fn mark(&mut self, frame_num: u32, picture: Picture, marking: &Marking) -> Result<()> {
        match marking {
            Marking::Idr { long_term: true } => {
                self.max_long_term_frame_idx = Some(0);
                self.long_term.push(LongTermFrame {
                    long_term_frame_idx: 0,
                    picture,
                });
                self.prev_ref_frame_num = frame_num;
            }
            Marking::Idr { long_term: false } | Marking::SlidingWindow => {
                self.slide_and_store(frame_num, Some(picture))?;
            }
            Marking::Adaptive(operations) => {
                let mut current = Some(picture);
                for &operation in operations {
                    self.apply(operation, frame_num, &mut current)?;
                }
                if let Some(picture) = current {
                    self.frames.push(ShortTermFrame {
                        frame_num,
                        picture: Some(picture),
                    });
                }
                if self.frames.len() + self.long_term.len() > self.max_frames {
                    return Err(DecodeError::Malformed("too many H264 reference frames"));
                }
                self.prev_ref_frame_num = frame_num;
            }
        }
        Ok(())
    }

    /// One memory management operation of the picture with `frame_num`
    /// (§8.2.5.4); `current` is taken when it becomes long-term.
    fn apply(
        &mut self,
        operation: Mmco,
        frame_num: u32,
        current: &mut Option<Picture>,
    ) -> Result<()> {
        match operation {
            Mmco::ReleaseShortTerm(difference_of_pic_nums_minus1) => {
                // §8.2.5.4.1
                let index = self.short_term_index(frame_num, difference_of_pic_nums_minus1)?;
                self.frames.remove(index);
            }
            Mmco::ReleaseLongTerm(long_term_pic_num) => {
                // §8.2.5.4.2
                let index = self
                    .long_term
                    .iter()
                    .position(|f| f.long_term_frame_idx == long_term_pic_num)
                    .ok_or(DecodeError::Malformed("MMCO 2 picture"))?;
                self.long_term.remove(index);
            }
            Mmco::ShortTermToLongTerm {
                difference_of_pic_nums_minus1,
                long_term_frame_idx,
            } => {
                // §8.2.5.4.3
                let index = self.short_term_index(frame_num, difference_of_pic_nums_minus1)?;
                let picture = self.frames[index]
                    .picture
                    .take()
                    .ok_or(DecodeError::Malformed("MMCO 3 on a non-existing frame"))?;
                self.frames.remove(index);
                self.store_long_term(long_term_frame_idx, picture)?;
            }
            Mmco::MaxLongTermFrameIdx(plus1) => {
                // §8.2.5.4.4
                self.max_long_term_frame_idx = plus1.checked_sub(1);
                let max = self.max_long_term_frame_idx;
                self.long_term
                    .retain(|f| max.is_some_and(|max| f.long_term_frame_idx <= max));
            }
            Mmco::CurrentToLongTerm(long_term_frame_idx) => {
                // §8.2.5.4.6
                let picture = current
                    .take()
                    .ok_or(DecodeError::Malformed("MMCO 6 repeated"))?;
                self.store_long_term(long_term_frame_idx, picture)?;
            }
        }
        Ok(())
    }

    /// Index of the short-term frame `difference_of_pic_nums_minus1 + 1`
    /// picture numbers below the current one (eq. 8-39).
    fn short_term_index(
        &self,
        frame_num: u32,
        difference_of_pic_nums_minus1: u32,
    ) -> Result<usize> {
        let wanted = i64::from(frame_num) - (i64::from(difference_of_pic_nums_minus1) + 1);
        self.frames
            .iter()
            .position(|f| pic_num(f.frame_num, frame_num) == wanted)
            .ok_or(DecodeError::Malformed("MMCO short-term picture"))
    }

    /// Store `picture` as long-term frame `long_term_frame_idx`, replacing
    /// the frame that had the index (§8.2.5.4.3, §8.2.5.4.6).
    fn store_long_term(&mut self, long_term_frame_idx: u32, picture: Picture) -> Result<()> {
        if self
            .max_long_term_frame_idx
            .is_none_or(|max| long_term_frame_idx > max)
        {
            return Err(DecodeError::Malformed("LongTermFrameIdx above the maximum"));
        }
        self.long_term
            .retain(|f| f.long_term_frame_idx != long_term_frame_idx);
        self.long_term.push(LongTermFrame {
            long_term_frame_idx,
            picture,
        });
        Ok(())
    }

    /// Sliding-window marking (§8.2.5.3) followed by storing a short-term
    /// frame.
    fn slide_and_store(&mut self, frame_num: u32, picture: Option<Picture>) -> Result<()> {
        if self.frames.len() + self.long_term.len() >= self.max_frames {
            // The smallest FrameNumWrap is the oldest frame; long-term frames
            // are never removed by the window.
            let oldest = (0..self.frames.len())
                .min_by_key(|&i| pic_num(self.frames[i].frame_num, frame_num))
                .ok_or(DecodeError::Malformed("H264 DPB full of long-term frames"))?;
            self.frames.remove(oldest);
        }
        self.frames.push(ShortTermFrame { frame_num, picture });
        self.prev_ref_frame_num = frame_num;
        Ok(())
    }
}

/// `PicNum` (= `FrameNumWrap`, eq. 8-27/8-28) of a frame seen from a
/// picture with `current` `frame_num`.
fn pic_num(frame_num: u32, current: u32) -> i64 {
    let (frame_num, current) = (i64::from(frame_num), i64::from(current));
    if frame_num > current {
        frame_num - i64::from(MAX_FRAME_NUM)
    } else {
        frame_num
    }
}

/// The picture number a short-term modification command names (eq.
/// 8-34..8-36), with `picNumL0Pred` = `CurrPicNum` = `frame_num` for the
/// first command; `difference` is `abs_diff_pic_num_minus1 + 1`, negative
/// for `modification_of_pic_nums_idc` 0.
fn modified_pic_num(frame_num: u32, difference: i64) -> i64 {
    let max = i64::from(MAX_FRAME_NUM);
    let pred = i64::from(frame_num);
    let no_wrap = (pred + difference).rem_euclid(max);
    if no_wrap > pred {
        no_wrap - max
    } else {
        no_wrap
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(value: u8) -> Picture {
        let mut p = Picture::new(16, 16, 0).unwrap();
        p.plane_mut(nc_common::PlaneIndex::Y).view_mut().fill(value);
        p
    }

    fn value(p: &Picture) -> u8 {
        p.plane(nc_common::PlaneIndex::Y).view().row(0)[0]
    }

    #[test]
    fn gap_frame_does_not_evict_the_referenced_t0() {
        // L1T3 with T1 dropped: T0 at frame_num 0, next T0 at 2.
        let mut dpb = Dpb::default();
        dpb.start_idr(2, true);
        dpb.mark(0, picture(10), &Marking::Idr { long_term: false })
            .unwrap();
        dpb.fill_gap(2).unwrap();
        let reference = dpb.reference(2, &[Modification::Subtract(1)]).unwrap();
        assert_eq!(value(reference), 10);
        dpb.mark(2, picture(20), &Marking::SlidingWindow).unwrap();
        dpb.fill_gap(4).unwrap();
        assert_eq!(
            value(dpb.reference(4, &[Modification::Subtract(1)]).unwrap()),
            20
        );
    }

    #[test]
    fn default_list_is_the_most_recent_across_a_wrap() {
        let mut dpb = Dpb::default();
        dpb.start_idr(2, false);
        dpb.mark(15, picture(1), &Marking::SlidingWindow).unwrap();
        dpb.mark(0, picture(2), &Marking::SlidingWindow).unwrap();
        assert_eq!(value(dpb.reference(1, &[]).unwrap()), 2);
        assert_eq!(
            value(dpb.reference(1, &[Modification::Subtract(1)]).unwrap()),
            1
        );
        assert!(dpb.fill_gap(3).is_err());
    }

    #[test]
    fn non_existing_frames_cannot_be_referenced() {
        let mut dpb = Dpb::default();
        dpb.start_idr(2, true);
        dpb.mark(0, picture(1), &Marking::Idr { long_term: false })
            .unwrap();
        dpb.fill_gap(2).unwrap();
        assert!(dpb.reference(2, &[Modification::Subtract(0)]).is_err());
    }

    #[test]
    fn long_term_frame_survives_the_window_and_is_selected_by_number() {
        let mut dpb = Dpb::default();
        dpb.start_idr(2, true);
        dpb.mark(0, picture(1), &Marking::Idr { long_term: true })
            .unwrap();
        assert_eq!(value(dpb.reference(1, &[]).unwrap()), 1);
        for frame_num in 1..5 {
            dpb.mark(
                frame_num,
                picture(10 + frame_num as u8),
                &Marking::SlidingWindow,
            )
            .unwrap();
        }
        assert_eq!(value(dpb.reference(5, &[]).unwrap()), 14);
        let long_term = [Modification::LongTerm(0)];
        assert_eq!(value(dpb.reference(5, &long_term).unwrap()), 1);
        // A lost frame 5: the gap frame replaces 4; the long-term one stays.
        dpb.fill_gap(6).unwrap();
        assert_eq!(value(dpb.reference(6, &long_term).unwrap()), 1);
        // Frame 6 releases the gap frame and replaces the long-term frame.
        let marking =
            Marking::Adaptive(vec![Mmco::ReleaseShortTerm(0), Mmco::CurrentToLongTerm(0)]);
        dpb.mark(6, picture(60), &marking).unwrap();
        assert_eq!(value(dpb.reference(7, &[]).unwrap()), 60);
        assert!(dpb.reference(7, &[Modification::Subtract(1)]).is_err());
    }

    #[test]
    fn long_term_index_above_the_maximum_is_rejected() {
        let mut dpb = Dpb::default();
        dpb.start_idr(2, false);
        dpb.mark(0, picture(1), &Marking::Idr { long_term: false })
            .unwrap();
        let marking = Marking::Adaptive(vec![Mmco::CurrentToLongTerm(0)]);
        assert!(dpb.mark(1, picture(2), &marking).is_err());
        let mut dpb = Dpb::default();
        dpb.start_idr(2, false);
        dpb.mark(0, picture(1), &Marking::Idr { long_term: false })
            .unwrap();
        let marking = Marking::Adaptive(vec![
            Mmco::MaxLongTermFrameIdx(1),
            Mmco::ShortTermToLongTerm {
                difference_of_pic_nums_minus1: 0,
                long_term_frame_idx: 0,
            },
        ]);
        dpb.mark(1, picture(2), &marking).unwrap();
        assert_eq!(value(dpb.reference(2, &[]).unwrap()), 2);
        assert_eq!(
            value(dpb.reference(2, &[Modification::LongTerm(0)]).unwrap()),
            1
        );
    }
}
