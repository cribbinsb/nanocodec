//! QP-dependent chroma QP offsets in H.264 syntax: the engine chroma policy
//! (`nc_encoder::chroma_policy`).
//!
//! H.264 carries `chroma_qp_index_offset` only in the PPS (§7.4.2.2), and
//! its Table 8-15 map is fixed, so a QP-dependent target needs a
//! different offset at different picture QPs, and the policy's error gap
//! moves it from picture to picture. Each key frame therefore sends one PPS
//! per offset the policy can use, and every slice names the PPS of its
//! picture's offset (`pic_parameter_set_id`, §7.4.3). A lost frame never
//! leaves a later one with the wrong PPS: they all arrive with the key.

use nc_encoder::chroma_policy::ChromaPolicy;

use crate::tables::chroma_qp;

/// Luma QPs the policy is evaluated at (8-bit H.264, §7.4.2.2).
const QP_RANGE: std::ops::RangeInclusive<u8> = 0..=51;
/// `chroma_qp_index_offset` range (§7.4.2.2).
const OFFSET_LIMIT: i32 = 12;

/// The policy and the distinct offsets it uses over every luma QP and
/// error gap, one PPS each.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ChromaOffsets {
    policy: ChromaPolicy,
    /// The distinct offsets, ascending: PPS `k` carries `offsets[k]`.
    offsets: Vec<i8>,
}

impl ChromaOffsets {
    /// The offsets of the engine chroma policy.
    pub(crate) fn new(policy: ChromaPolicy) -> Self {
        // The offset falls as the policy gets finer, so the gap's extremes
        // bound a QP's offsets.
        let [finest, coarsest] = policy.gap_extremes();
        let mut offsets: Vec<i8> = QP_RANGE
            .flat_map(|qp| policy_offset(finest, qp)..=policy_offset(coarsest, qp))
            .collect();
        offsets.sort_unstable();
        offsets.dedup();
        Self { policy, offsets }
    }

    /// The policy the offsets realise.
    pub(crate) fn policy(&self) -> ChromaPolicy {
        self.policy
    }

    /// Every PPS's offset, in PPS order.
    pub(crate) fn offsets(&self) -> &[i8] {
        &self.offsets
    }

    /// The PPS index and offset of a picture at luma QP `qp` after a picture
    /// of luma/chroma error ratio `error_ratio`.
    pub(crate) fn at(&self, qp: u8, error_ratio: Option<f64>) -> (usize, i8) {
        let policy = self.policy.after_error_ratio(error_ratio);
        let offset = policy_offset(policy, qp.min(*QP_RANGE.end()));
        let index = self
            .offsets
            .binary_search(&offset)
            .expect("every offset the policy reaches has a PPS");
        (index, offset)
    }
}

/// `pic_parameter_set_id` of PPS `index` of the parameter-set generation
/// `parameter_set_id` (0 or 1, alternating across resolution changes):
/// the generations interleave so neither overwrites the other's PPSs.
pub(crate) fn pps_id(parameter_set_id: u32, index: usize) -> u32 {
    parameter_set_id + 2 * index as u32
}

/// The offset whose Table 8-15 chroma QP at luma `qp` is nearest the
/// policy's chroma QP (ties to the smallest offset).
fn policy_offset(policy: ChromaPolicy, qp: u8) -> i8 {
    policy.closest_qp_offset(-OFFSET_LIMIT..=OFFSET_LIMIT, f64::from(qp), |offset| {
        f64::from(chroma_qp(qp, offset as i8))
    }) as i8
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_common::detmath::DetMath;

    #[test]
    fn offsets_reach_the_policy_where_table_8_15_allows() {
        let offsets = ChromaOffsets::new(ChromaPolicy::ctc_map(0.0));
        // Chroma follows luma to QP 36, then gets finer by half a QP per QP.
        for (qp, chroma) in [(20, 20), (36, 36), (38, 37), (42, 39)] {
            let (_, offset) = offsets.at(qp, None);
            assert_eq!(chroma_qp(qp, offset), chroma, "QP {qp}");
        }
        // Table 8-15 tops out at 39: high QPs take its coarsest chroma.
        let (_, offset) = offsets.at(51, None);
        assert_eq!(chroma_qp(51, offset), 39);
        assert!(offsets.offsets().len() <= 13);
        let (index, offset) = offsets.at(40, None);
        assert_eq!(offsets.offsets()[index], offset);
    }

    #[test]
    fn every_error_gap_has_its_pps() {
        let mut params = nc_encoder::ParamOverrides::default();
        params.set("chroma.policy", 2.0);
        let offsets = ChromaOffsets::new(ChromaPolicy::from_params(&params).unwrap());
        assert!(offsets.policy().reads_error_ratio());
        for qp in QP_RANGE {
            let of_gap = |db: f64| offsets.at(qp, Some(10f64.det_powf(db / 10.0))).1;
            for db in -10..40 {
                // Cleaner chroma is quantised no coarser, and `at` finds its PPS.
                assert!(of_gap(f64::from(db) + 1.0) <= of_gap(f64::from(db)));
            }
        }
        // The pivot leaves the ratio alone.
        assert_eq!(offsets.at(26, Some(10.0)), offsets.at(26, None));
    }

    #[test]
    fn generations_never_share_a_pps_id() {
        assert_eq!((pps_id(0, 0), pps_id(1, 0), pps_id(0, 3)), (0, 1, 6));
    }
}
