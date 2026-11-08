//! H.264 signalling of the engine's temporal structure (`DESIGN_NOTES.md`
//! §6.1): `nal_ref_idc`, `frame_num` and the one reference list
//! modification a layered structure needs.
//!
//! - **Reference marking** is the sliding window (§8.2.5.3) with
//!   `max_num_ref_frames` equal to the engine's slot count. The last
//!   `max_num_ref_frames` reference pictures are then exactly the pictures
//!   the slots hold, so no memory management operations are needed.
//! - **Top-layer frames** are non-reference (`nal_ref_idc` 0, §7.4.1) and
//!   carry no `dec_ref_pic_marking()`. T1 frames of three layers use
//!   `nal_ref_idc` 1 and T0 frames 2 (IDR pictures and parameter sets 3), so
//!   an extractor keeps T0 by dropping NAL units with `nal_ref_idc` < 2 and
//!   T0+T1 by dropping those with 0.
//! - **`frame_num`** is the previous reference picture's plus one (§7.4.3).
//!   Dropping T1 pictures leaves one `frame_num` gap per mini-GOP, so
//!   three-layer streams set `gaps_in_frame_num_value_allowed_flag`; the
//!   inferred "non-existing" frame (§8.2.5.2) only fills the DPB slot the
//!   dropped T1 frame held, and the old T0 survives until the next T0 is
//!   marked, exactly as in the full stream.
//! - **The reference list** (§8.2.4.2.1) starts with the most recent
//!   reference picture. When the slot to predict from holds an older one (a
//!   T0 frame referencing the previous T0 over a T1), a
//!   `ref_pic_list_modification()` moves it to index 0 by picture-number
//!   difference (§8.2.4.3.1). The difference is the same in the full and in
//!   the extracted streams, so one syntax serves both.
//! - **Long-term reference** (`ltr.interval`, the engine's `ltr.rs`; flat
//!   chains only): slot 1 holds a long-term picture with
//!   `LongTermFrameIdx` 0, `max_num_ref_frames` is 2 and `frame_num` gaps are
//!   allowed, so a stream with lost frames stays conforming (the receiver
//!   infers "non-existing" frames for the gap, §8.2.5.2, and its DPB matches
//!   the encoder's). The IDR picture sets `long_term_reference_flag`
//!   (§8.2.5.1: it becomes long-term frame 0 and `MaxLongTermFrameIdx` 0,
//!   so no MMCO 4 is needed). A picture marked for slot 1 carries
//!   `adaptive_ref_pic_marking_mode_flag` 1 with MMCO 1 (release the
//!   previous short-term picture, which no slot holds any more) and MMCO 6
//!   (current picture → long-term frame 0, replacing the old one,
//!   §8.2.5.4.1/§8.2.5.4.6); every other reference picture uses the sliding
//!   window, which never removes the long-term picture. The initial list
//!   (§8.2.4.2.1) puts the short-term picture first, so a recovery picture
//!   predicting from the long-term one moves it to index 0 with
//!   `modification_of_pic_nums_idc` 2 (`long_term_pic_num` 0, §8.2.4.3.2).

use nc_common::decode::{DecodeError, annex_b_units};
use nc_encoder::{FramePlan, FrameType, LONG_TERM_SLOT, MAX_REFERENCE_SLOTS};

use crate::params::MAX_FRAME_NUM;

/// `nal_ref_idc` of IDR pictures and parameter sets.
pub const NAL_REF_IDC_IDR: u8 = 3;
/// `nal_ref_idc` of T0 P pictures (and every P picture of a flat chain).
pub const NAL_REF_IDC_BASE: u8 = 2;
/// `nal_ref_idc` of the T1 reference pictures of three-layer structures.
pub const NAL_REF_IDC_MIDDLE: u8 = 1;
/// `nal_ref_idc` of non-reference (top-layer) pictures.
pub const NAL_REF_IDC_NONE: u8 = 0;

/// `LongTermFrameIdx` (and so `LongTermPicNum`, §8.2.4.1) of the one
/// long-term picture.
pub const LONG_TERM_FRAME_IDX: u32 = 0;

/// The one `ref_pic_list_modification()` command (§7.3.3.1) that moves the
/// reference to index 0 when it is not there initially.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListModification {
    /// `modification_of_pic_nums_idc` 0 with this `abs_diff_pic_num_minus1`:
    /// an older short-term picture.
    Subtract(u32),
    /// `modification_of_pic_nums_idc` 2 with this `long_term_pic_num`: the
    /// long-term picture.
    LongTerm(u32),
}

/// How a reference picture is marked (`dec_ref_pic_marking()`, §7.3.3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Marking {
    /// IDR: `long_term_reference_flag` 0. P: the sliding window.
    ShortTerm,
    /// IDR: `long_term_reference_flag` 1. P: MMCO 1 releasing the short-term
    /// picture with this `difference_of_pic_nums_minus1` (if any), then
    /// MMCO 6 making the current picture long-term frame
    /// [`LONG_TERM_FRAME_IDX`].
    LongTerm {
        /// `difference_of_pic_nums_minus1` of the short-term picture to
        /// release.
        release: Option<u32>,
    },
}

/// How one picture's slice header and NAL header refer to the DPB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PictureReferences {
    /// `nal_ref_idc` of the slice NAL unit.
    pub nal_ref_idc: u8,
    /// `frame_num` (0 for IDR pictures).
    pub frame_num: u32,
    /// The list modification, when the reference is not at index 0 of the
    /// initial list.
    pub list_modification: Option<ListModification>,
    /// Marking of a reference picture (ignored for non-reference ones).
    pub marking: Marking,
}

impl PictureReferences {
    /// Whether the picture is a reference picture (it then carries
    /// `dec_ref_pic_marking()`).
    #[must_use]
    pub fn is_reference(&self) -> bool {
        self.nal_ref_idc != NAL_REF_IDC_NONE
    }
}

/// Tracks `frame_num` and which `frame_num` each slot holds.
#[derive(Debug, Clone)]
pub struct ReferenceTracker {
    /// `frame_num` of the most recent reference picture (`PrevRefFrameNum`).
    prev_ref_frame_num: u32,
    /// `frame_num` of the picture each engine slot holds.
    slot_frame_num: [u32; MAX_REFERENCE_SLOTS],
    /// Whether slot [`LONG_TERM_SLOT`] holds a long-term picture (see the
    /// module notes); otherwise every picture is short-term.
    long_term: bool,
    /// Whether each slot holds the long-term picture.
    slot_long_term: [bool; MAX_REFERENCE_SLOTS],
    /// `frame_num` of the short-term picture of a long-term stream, if the
    /// DPB holds one (none right after a long-term mark).
    short_term: Option<u32>,
}

impl Default for ReferenceTracker {
    fn default() -> Self {
        Self::new(false)
    }
}

impl ReferenceTracker {
    /// A tracker before the first IDR picture; `long_term` keeps slot
    /// [`LONG_TERM_SLOT`] as a long-term picture (flat chains only).
    #[must_use]
    pub fn new(long_term: bool) -> Self {
        Self {
            prev_ref_frame_num: 0,
            slot_frame_num: [0; MAX_REFERENCE_SLOTS],
            long_term,
            slot_long_term: [false; MAX_REFERENCE_SLOTS],
            short_term: None,
        }
    }

    /// The references of the picture `plan` describes; advances the state.
    pub fn next(&mut self, plan: &FramePlan) -> PictureReferences {
        let refs = &plan.references;
        if plan.frame_type == FrameType::Key {
            self.prev_ref_frame_num = 0;
            self.slot_frame_num = [0; MAX_REFERENCE_SLOTS];
            self.slot_long_term = [self.long_term; MAX_REFERENCE_SLOTS];
            self.short_term = None;
            return PictureReferences {
                nal_ref_idc: NAL_REF_IDC_IDR,
                frame_num: 0,
                list_modification: None,
                marking: if self.long_term {
                    Marking::LongTerm { release: None }
                } else {
                    Marking::ShortTerm
                },
            };
        }
        let frame_num = (self.prev_ref_frame_num + 1) % MAX_FRAME_NUM;
        if self.long_term {
            return self.next_with_long_term(plan, frame_num);
        }
        let target = self.slot_frame_num[refs.reference.slot];
        let list_modification = (target != self.prev_ref_frame_num)
            .then(|| ListModification::Subtract(pic_num_difference(frame_num, target) - 1));
        let nal_ref_idc = if refs.refresh.is_empty() {
            NAL_REF_IDC_NONE
        } else if refs.position.layer == 0 {
            NAL_REF_IDC_BASE
        } else {
            NAL_REF_IDC_MIDDLE
        };
        if nal_ref_idc != NAL_REF_IDC_NONE {
            self.prev_ref_frame_num = frame_num;
            for (slot, held) in self.slot_frame_num.iter_mut().enumerate() {
                if refs.refresh.contains(slot) {
                    *held = frame_num;
                }
            }
        }
        PictureReferences {
            nal_ref_idc,
            frame_num,
            list_modification,
            marking: Marking::ShortTerm,
        }
    }

    /// An inter picture of a flat chain with a long-term reference: every
    /// picture refreshes slot 0, a marked one also slot 1 (`ltr.rs`).
    fn next_with_long_term(&mut self, plan: &FramePlan, frame_num: u32) -> PictureReferences {
        let refs = &plan.references;
        debug_assert!(
            refs.refresh.contains(0),
            "long-term streams are flat chains"
        );
        // The DPB holds at most the long-term picture and one short-term
        // picture, which is first in the initial list (§8.2.4.2.1).
        let list_modification = (self.slot_long_term[refs.reference.slot]
            && self.short_term.is_some())
        .then_some(ListModification::LongTerm(LONG_TERM_FRAME_IDX));
        let marking = if refs.refresh.contains(LONG_TERM_SLOT) {
            let release = self
                .short_term
                .take()
                .map(|held| pic_num_difference(frame_num, held) - 1);
            self.slot_long_term = [true; MAX_REFERENCE_SLOTS];
            Marking::LongTerm { release }
        } else {
            // The sliding window removes the previous short-term picture.
            self.short_term = Some(frame_num);
            self.slot_long_term[0] = false;
            Marking::ShortTerm
        };
        self.prev_ref_frame_num = frame_num;
        for (slot, held) in self.slot_frame_num.iter_mut().enumerate() {
            if refs.refresh.contains(slot) {
                *held = frame_num;
            }
        }
        PictureReferences {
            nal_ref_idc: NAL_REF_IDC_BASE,
            frame_num,
            list_modification,
            marking,
        }
    }
}

/// `CurrPicNum − PicNum` of a short-term picture with `frame_num` `held`
/// seen from the picture with `frame_num` `current` (eq. 8-28, §8.2.4.1).
fn pic_num_difference(current: u32, held: u32) -> u32 {
    (current + MAX_FRAME_NUM - held) % MAX_FRAME_NUM
}

/// `nal_unit_type` of coded slices (Table 7-1).
const NAL_TYPE_SLICES: [u8; 2] = [1, 5];

/// The temporal layer of an emitted access unit in a structure of
/// `temporal_layers` layers, from its slice's `nal_ref_idc` (see the module
/// notes): what an extractor compares against the highest layer it keeps.
///
/// # Errors
///
/// Malformed Annex B framing, or an access unit without a slice.
pub fn access_unit_layer(access_unit: &[u8], temporal_layers: u8) -> Result<u8, DecodeError> {
    let slice = annex_b_units(access_unit)?
        .into_iter()
        .filter_map(|unit| unit.first().copied())
        .find(|header| NAL_TYPE_SLICES.contains(&(header & 0x1f)))
        .ok_or(DecodeError::Malformed("access unit without a slice"))?;
    let top = temporal_layers.saturating_sub(1);
    Ok(match slice >> 5 {
        idc if idc == NAL_REF_IDC_NONE => top,
        idc if idc == NAL_REF_IDC_MIDDLE => 1.min(top),
        _ => 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_encoder::{FrameReferences, LayerPosition, ReferenceLink, SlotMask};

    fn plan(index: u64, key: bool, layer: u8, slot: usize, refresh: SlotMask) -> FramePlan {
        FramePlan {
            index,
            frame_type: if key {
                FrameType::Key
            } else {
                FrameType::Inter
            },
            quantizer: 30,
            references: FrameReferences {
                position: LayerPosition {
                    layer,
                    layers: 3,
                    position: 0,
                    period: 4,
                },
                reference: ReferenceLink { slot, distance: 1 },
                refresh,
            },
        }
    }

    #[test]
    fn three_layers_number_frames_and_modify_only_t0() {
        let mut t = ReferenceTracker::new(false);
        let gop = [
            plan(0, true, 0, 0, SlotMask::ALL),
            plan(1, false, 2, 0, SlotMask::NONE),
            plan(2, false, 1, 0, SlotMask::only(1)),
            plan(3, false, 2, 1, SlotMask::NONE),
            plan(4, false, 0, 0, SlotMask::only(0)),
            plan(5, false, 2, 0, SlotMask::NONE),
        ];
        let refs: Vec<PictureReferences> = gop.iter().map(|p| t.next(p)).collect();
        let frame_nums: Vec<u32> = refs.iter().map(|r| r.frame_num).collect();
        assert_eq!(frame_nums, [0, 1, 1, 2, 2, 3]);
        let idc: Vec<u8> = refs.iter().map(|r| r.nal_ref_idc).collect();
        assert_eq!(idc, [3, 0, 1, 0, 2, 0]);
        let modified: Vec<_> = refs.iter().map(|r| r.list_modification).collect();
        let subtract_one = Some(ListModification::Subtract(1));
        assert_eq!(modified, [None, None, None, None, subtract_one, None]);
    }

    #[test]
    fn flat_chain_counts_every_frame() {
        let mut t = ReferenceTracker::new(false);
        let mut flat = |index, key| {
            t.next(&FramePlan {
                index,
                frame_type: if key {
                    FrameType::Key
                } else {
                    FrameType::Inter
                },
                quantizer: 30,
                references: FrameReferences::FLAT,
            })
        };
        assert_eq!(flat(0, true).frame_num, 0);
        for i in 1..20u32 {
            let r = flat(u64::from(i), false);
            assert_eq!(r.frame_num, i % MAX_FRAME_NUM);
            assert_eq!(r.nal_ref_idc, NAL_REF_IDC_BASE);
            assert_eq!(r.list_modification, None);
        }
    }

    #[test]
    fn long_term_marks_recovers_and_releases_the_short_term_picture() {
        let mut t = ReferenceTracker::new(true);
        let mut frame = |key: bool, slot: usize, refresh: SlotMask| {
            let mut p = plan(0, key, 0, slot, refresh);
            p.references.position.layers = 1;
            t.next(&p)
        };
        let key = frame(true, 0, SlotMask::ALL);
        assert_eq!(key.marking, Marking::LongTerm { release: None });
        // The first P picture predicts from the long-term IDR, alone in the DPB.
        let p1 = frame(false, 0, SlotMask::only(0));
        assert_eq!(
            (p1.list_modification, p1.marking),
            (None, Marking::ShortTerm)
        );
        let p2 = frame(false, 0, SlotMask::only(0));
        assert_eq!(
            (p2.list_modification, p2.marking),
            (None, Marking::ShortTerm)
        );
        // Mark frame_num 3: release frame_num 2 (difference 1), go long-term.
        let mark = frame(false, 0, SlotMask::ALL);
        assert_eq!(mark.marking, Marking::LongTerm { release: Some(0) });
        let p4 = frame(false, 0, SlotMask::only(0));
        assert_eq!(p4.list_modification, None);
        // Recovery: predict from slot 1 while a short-term picture exists.
        let recovery = frame(false, LONG_TERM_SLOT, SlotMask::only(0));
        let long_term = Some(ListModification::LongTerm(LONG_TERM_FRAME_IDX));
        assert_eq!(recovery.list_modification, long_term);
        assert_eq!(recovery.marking, Marking::ShortTerm);
        assert_eq!(recovery.frame_num, 5);
    }
}
