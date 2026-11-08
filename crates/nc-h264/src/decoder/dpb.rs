//! The decoded picture buffer for the emitted subset: short-term frames
//! only, sliding-window marking (§8.2.5.3), `frame_num` gap filling
//! (§8.2.5.2) and one-entry P reference lists with optional picture-number
//! modification (§8.2.4).
//!
//! Long-term references and memory management operations are never
//! emitted and are rejected while parsing.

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

/// A `ref_pic_list_modification()` command (§7.3.3.1) for picture numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Modification {
    /// `modification_of_pic_nums_idc` 0: subtract `abs_diff_pic_num_minus1 + 1`.
    Subtract(u32),
    /// `modification_of_pic_nums_idc` 1: add `abs_diff_pic_num_minus1 + 1`.
    Add(u32),
}

/// Short-term reference frames, oldest first.
#[derive(Debug, Default)]
pub(super) struct Dpb {
    frames: Vec<ShortTermFrame>,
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
        for picture in self.frames.iter_mut().filter_map(|f| f.picture.as_mut()) {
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
            self.store(unused, None);
            unused = (unused + 1) % MAX_FRAME_NUM;
        }
        Ok(())
    }

    /// The reference picture at index 0 of the P list of a picture with
    /// `frame_num`, after `modifications` (§8.2.4.2.1 initialisation by
    /// descending `PicNum`, then §8.2.4.3.1).
    ///
    /// # Errors
    ///
    /// An empty list, or a modification naming no usable frame.
    pub fn reference(&self, frame_num: u32, modifications: &[Modification]) -> Result<&Picture> {
        let frame = match modifications.first() {
            // With one active entry, only the first command fills index 0.
            Some(&command) => {
                let wanted = modified_pic_num(frame_num, command);
                self.frames
                    .iter()
                    .find(|f| pic_num(f.frame_num, frame_num) == wanted)
            }
            None => self
                .frames
                .iter()
                .max_by_key(|f| pic_num(f.frame_num, frame_num)),
        };
        frame
            .and_then(|f| f.picture.as_ref())
            .ok_or(DecodeError::Malformed("missing H264 reference"))
    }

    /// Mark a decoded reference picture (IDR or sliding window).
    pub fn store_reference(&mut self, frame_num: u32, picture: Picture) {
        self.store(frame_num, Some(picture));
    }

    /// Sliding-window marking (§8.2.5.3) followed by storing the frame.
    fn store(&mut self, frame_num: u32, picture: Option<Picture>) {
        if self.frames.len() >= self.max_frames {
            // The smallest FrameNumWrap is the oldest frame.
            let oldest = (0..self.frames.len())
                .min_by_key(|&i| pic_num(self.frames[i].frame_num, frame_num))
                .expect("a full DPB has frames");
            self.frames.remove(oldest);
        }
        self.frames.push(ShortTermFrame { frame_num, picture });
        self.prev_ref_frame_num = frame_num;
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

/// The picture number a modification command names (eq. 8-34..8-36), with
/// `picNumL0Pred` = `CurrPicNum` = `frame_num` for the first command.
fn modified_pic_num(frame_num: u32, command: Modification) -> i64 {
    let max = i64::from(MAX_FRAME_NUM);
    let pred = i64::from(frame_num);
    let no_wrap = match command {
        Modification::Subtract(minus1) => {
            let v = pred - (i64::from(minus1) + 1);
            if v < 0 { v + max } else { v }
        }
        Modification::Add(minus1) => {
            let v = pred + i64::from(minus1) + 1;
            if v >= max { v - max } else { v }
        }
    };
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
        dpb.store_reference(0, picture(10));
        dpb.fill_gap(2).unwrap();
        let reference = dpb.reference(2, &[Modification::Subtract(1)]).unwrap();
        assert_eq!(value(reference), 10);
        dpb.store_reference(2, picture(20));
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
        dpb.store_reference(15, picture(1));
        dpb.store_reference(0, picture(2));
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
        dpb.store_reference(0, picture(1));
        dpb.fill_gap(2).unwrap();
        assert!(dpb.reference(2, &[Modification::Subtract(0)]).is_err());
    }
}
