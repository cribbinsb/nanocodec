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

use nc_common::decode::{DecodeError, annex_b_units};
use nc_encoder::{FramePlan, FrameType, MAX_REFERENCE_SLOTS};

use crate::params::MAX_FRAME_NUM;

/// `nal_ref_idc` of IDR pictures and parameter sets.
pub const NAL_REF_IDC_IDR: u8 = 3;
/// `nal_ref_idc` of T0 P pictures (and every P picture of a flat chain).
pub const NAL_REF_IDC_BASE: u8 = 2;
/// `nal_ref_idc` of the T1 reference pictures of three-layer structures.
pub const NAL_REF_IDC_MIDDLE: u8 = 1;
/// `nal_ref_idc` of non-reference (top-layer) pictures.
pub const NAL_REF_IDC_NONE: u8 = 0;

/// How one picture's slice header and NAL header refer to the DPB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PictureReferences {
    /// `nal_ref_idc` of the slice NAL unit.
    pub nal_ref_idc: u8,
    /// `frame_num` (0 for IDR pictures).
    pub frame_num: u32,
    /// `abs_diff_pic_num_minus1` of a single subtracting
    /// `ref_pic_list_modification` (`modification_of_pic_nums_idc` 0), when
    /// the reference is not the most recent reference picture.
    pub list_modification: Option<u32>,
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
}

impl Default for ReferenceTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl ReferenceTracker {
    /// A tracker before the first IDR picture.
    #[must_use]
    pub fn new() -> Self {
        Self {
            prev_ref_frame_num: 0,
            slot_frame_num: [0; MAX_REFERENCE_SLOTS],
        }
    }

    /// The references of the picture `plan` describes; advances the state.
    pub fn next(&mut self, plan: &FramePlan) -> PictureReferences {
        let refs = &plan.references;
        if plan.frame_type == FrameType::Key {
            self.prev_ref_frame_num = 0;
            self.slot_frame_num = [0; MAX_REFERENCE_SLOTS];
            return PictureReferences {
                nal_ref_idc: NAL_REF_IDC_IDR,
                frame_num: 0,
                list_modification: None,
            };
        }
        let frame_num = (self.prev_ref_frame_num + 1) % MAX_FRAME_NUM;
        let target = self.slot_frame_num[refs.reference.slot];
        let list_modification = (target != self.prev_ref_frame_num).then(|| {
            // PicNum difference (eq. 8-34 with FrameNumWrap, §8.2.4.1).
            let difference = (frame_num + MAX_FRAME_NUM - target) % MAX_FRAME_NUM;
            difference - 1
        });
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
        }
    }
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
        let mut t = ReferenceTracker::new();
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
        let modified: Vec<Option<u32>> = refs.iter().map(|r| r.list_modification).collect();
        assert_eq!(modified, [None, None, None, None, Some(1), None]);
    }

    #[test]
    fn flat_chain_counts_every_frame() {
        let mut t = ReferenceTracker::new();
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
}
