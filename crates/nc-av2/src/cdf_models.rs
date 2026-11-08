//! Mutable per-tile AV2 models for optional within-tile adaptation.
//!
//! Models preserve AVM identities even for equal defaults. Reset for each
//! tile/frame while cross-frame context is disabled. Clone snapshots together
//! with the entropy writer for speculative RD coding; never update live state
//! during rejected trials. Chroma DC signs in the current subset are bypass:
//! the separate sign plane defaults are retained for explicit future use.
use crate::entropy::Cdf;
#[path = "cdf_defaults.rs"]
mod defaults;
#[derive(Clone, Copy)]
struct Initial<const N: usize> {
    inverse: [u16; N],
    rates: [u8; 3],
}
impl<const N: usize> Initial<N> {
    fn build(self) -> Cdf<N> {
        Cdf::new(self.inverse, self.rates).expect("independently verified AVM defaults")
    }
}
/// Probability models for 8x8 coding leaves with TX4/TX8 transforms.
/// Axes are named in field documentation; there is no pointer/value deduplication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileCdfs {
    /// AVM `av2_default_txb_skip_cdfs[q][1][0][a]` (q selected at construction; a/b are array axes).
    pub inter_skip: [Cdf<2>; 10],
    /// AVM `default_inter_ext_tx_cdf[3][a][0]` (q selected at construction; a/b are array axes).
    pub inter_tx: [Cdf<2>; 3],
    /// AVM `av2_default_txb_skip_cdfs[q][0][0][a]` (q selected at construction; a/b are array axes).
    pub skip: [Cdf<2>; 10],
    /// AVM `av2_default_v_txb_skip_cdfs[q][a]` (q selected at construction; a/b are array axes).
    pub v_skip: [Cdf<2>; 12],
    /// AVM `av2_default_eob_multi16_cdfs[q][a]` (q selected at construction; a/b are array axes).
    pub eob: [Cdf<5>; 3],
    /// AVM `av2_default_eob_extra_cdfs[q]` (q selected at construction; a/b are array axes).
    pub extra: Cdf<2>,
    /// AVM `av2_default_dc_sign_cdfs[q][a][0][b]` (q selected at construction; a/b are array axes).
    pub sign: [[Cdf<2>; 3]; 2],
    /// AVM `av2_default_coeff_base_eob_multi_cdfs[q][0][a]` (q selected at construction; a/b are array axes).
    pub base_eob: [Cdf<3>; 4],
    /// AVM `av2_default_coeff_base_lf_eob_multi_cdfs[q][0][a]` (q selected at construction; a/b are array axes).
    pub base_lf_eob: [Cdf<5>; 4],
    /// AVM `av2_default_coeff_base_eob_multi_uv_cdfs[q][a]` (q selected at construction; a/b are array axes).
    pub uv_base_eob: [Cdf<3>; 4],
    /// AVM `av2_default_coeff_base_lf_eob_multi_uv_cdfs[q][a]` (q selected at construction; a/b are array axes).
    pub uv_base_lf_eob: [Cdf<5>; 4],
    /// AVM `av2_default_coeff_base_multi_cdfs[q][0][a][0]` (q selected at construction; a/b are array axes).
    pub base: [Cdf<4>; 20],
    /// AVM `av2_default_coeff_base_lf_multi_cdfs[q][0][a][0]` (q selected at construction; a/b are array axes).
    pub base_lf: [Cdf<6>; 33],
    /// AVM `av2_default_coeff_base_multi_uv_cdfs[q][a]` (q selected at construction; a/b are array axes).
    pub uv_base: [Cdf<4>; 12],
    /// AVM `av2_default_coeff_base_lf_multi_uv_cdfs[q][a]` (q selected at construction; a/b are array axes).
    pub uv_base_lf: [Cdf<6>; 12],
    /// AVM `av2_default_coeff_lps_multi_cdfs[q][a]` (q selected at construction; a/b are array axes).
    pub br: [Cdf<4>; 7],
    /// AVM `av2_default_coeff_lps_lf_multi_cdfs[q][a]` (q selected at construction; a/b are array axes).
    pub br_lf: [Cdf<4>; 14],
    /// AVM `av2_default_coeff_lps_multi_uv_cdfs[q][a]` (q selected at construction; a/b are array axes).
    pub uv_br: [Cdf<4>; 4],
    /// AVM `av2_default_txb_skip_cdfs[q][1][1][a]` (q selected at construction; a/b are array axes).
    pub inter_skip8: [Cdf<2>; 10],
    /// AVM `av2_default_txb_skip_cdfs[q][0][1][a]` (q selected at construction; a/b are array axes).
    pub skip8: [Cdf<2>; 10],
    /// AVM `av2_default_eob_multi64_cdfs[q][a]` (q selected at construction; a/b are array axes).
    pub eob8: [Cdf<7>; 3],
    /// AVM `default_inter_ext_tx_cdf[3][a][1]` (q selected at construction; a/b are array axes).
    pub inter_tx8: [Cdf<2>; 3],
    /// AVM `av2_default_coeff_base_eob_multi_cdfs[q][1][a]` (q selected at construction; a/b are array axes).
    pub base_eob8: [Cdf<3>; 4],
    /// AVM `av2_default_coeff_base_lf_eob_multi_cdfs[q][1][a]` (q selected at construction; a/b are array axes).
    pub base_lf_eob8: [Cdf<5>; 4],
    /// AVM `av2_default_coeff_base_multi_cdfs[q][1][a][0]` (q selected at construction; a/b are array axes).
    pub base8: [Cdf<4>; 20],
    /// AVM `av2_default_coeff_base_lf_multi_cdfs[q][1][a][0]` (q selected at construction; a/b are array axes).
    pub base_lf8: [Cdf<6>; 33],
    /// AVM `default_do_split_cdf[0][a]` (q selected at construction; a/b are array axes).
    pub split: [Cdf<2>; 16],
    /// AVM `default_rect_type_cdf[0][a]` (q selected at construction; a/b are array axes).
    pub rect: [Cdf<2>; 28],
    /// AVM `default_y_mode_set_cdf` (q selected at construction; a/b are array axes).
    pub mode_set: Cdf<4>,
    /// AVM `default_y_mode_idx_cdf[a]` (q selected at construction; a/b are array axes).
    pub y_mode: [Cdf<8>; 3],
    /// AVM `default_uv_mode_cdf[a]` (q selected at construction; a/b are array axes).
    pub uv_mode: [Cdf<8>; 2],
    /// AVM `default_dpcm_cdf` (q selected at construction; a/b are array axes).
    pub dpcm_y: Cdf<2>,
    /// AVM `default_dpcm_uv_cdf` (q selected at construction; a/b are array axes).
    pub dpcm_uv: Cdf<2>,
    /// AVM `default_txfm_do_partition_cdf[0][a][1]` (q selected at construction; a/b are array axes).
    pub tx_split: [Cdf<2>; 2],
    /// AVM `default_txfm_4way_partition_type_reduced_cdf[0][a][b]` (q selected at construction; a/b are array axes).
    pub tx_partition: [[Cdf<7>; 14]; 2],
    /// AVM `default_lossless_tx_size_cdf[a][b]` (q selected at construction; a/b are array axes).
    pub lossless_size: [[Cdf<2>; 2]; 4],
    /// AVM `default_lossless_inter_tx_type_cdf` (q selected at construction; a/b are array axes).
    pub lossless_inter_tx: Cdf<2>,
    /// AVM `default_skip_txfm_cdfs[a]` (q selected at construction; a/b are array axes).
    pub block_skip: [Cdf<2>; 3],
    /// AVM `default_intra_inter_cdf[a]` (q selected at construction; a/b are array axes).
    pub is_inter: [Cdf<2>; 4],
    /// AVM `default_inter_single_mode_cdf[a]` (q selected at construction; a/b are array axes).
    pub inter_mode: [Cdf<3>; 5],
    /// AVM `default_drl_cdf[0][a]` (q selected at construction; a/b are array axes).
    pub drl: [Cdf<2>; 5],
    /// AVM `default_nmv_context.joint_shell_set_cdf` (q selected at construction; a/b are array axes).
    pub mv_set: Cdf<2>,
    /// AVM `default_nmv_context.joint_shell_class_cdf_0[MV_PRECISION_QTR_PEL]` (q selected at construction; a/b are array axes).
    pub mv_class_low: Cdf<8>,
    /// AVM `default_nmv_context.joint_shell_class_cdf_1[MV_PRECISION_QTR_PEL]` (q selected at construction; a/b are array axes).
    pub mv_class_high: Cdf<8>,
    /// AVM `default_nmv_context.shell_offset_low_class_cdf[a]` (q selected at construction; a/b are array axes).
    pub mv_low_offset: [Cdf<2>; 2],
    /// AVM `default_nmv_context.shell_offset_class2_cdf` (q selected at construction; a/b are array axes).
    pub mv_class2_offset: Cdf<2>,
    /// AVM `default_nmv_context.shell_offset_other_class_cdf[0][a]` (q selected at construction; a/b are array axes).
    pub mv_offset: [Cdf<2>; 16],
    /// AVM `default_nmv_context.col_mv_greater_flags_cdf[a]` (q selected at construction; a/b are array axes).
    pub mv_col_greater: [Cdf<2>; 2],
    /// AVM `default_nmv_context.col_mv_index_cdf[a]` (q selected at construction; a/b are array axes).
    pub mv_col_index: [Cdf<2>; 4],
}
impl TileCdfs {
    /// Fresh normative defaults for one tile at the frame base quantizer.
    #[must_use]
    pub fn new(qindex: u8) -> Self {
        let q = if qindex <= 90 {
            0
        } else if qindex <= 140 {
            1
        } else if qindex <= 190 {
            2
        } else {
            3
        };
        Self {
            inter_skip: defaults::INTER_SKIP[q].map(Initial::build),
            inter_tx: defaults::INTER_TX.map(Initial::build),
            skip: defaults::SKIP[q].map(Initial::build),
            v_skip: defaults::V_SKIP[q].map(Initial::build),
            eob: defaults::EOB[q].map(Initial::build),
            extra: defaults::EXTRA[q].build(),
            sign: defaults::SIGN[q].map(|value| value.map(Initial::build)),
            base_eob: defaults::BASE_EOB[q].map(Initial::build),
            base_lf_eob: defaults::BASE_LF_EOB[q].map(Initial::build),
            uv_base_eob: defaults::UV_BASE_EOB[q].map(Initial::build),
            uv_base_lf_eob: defaults::UV_BASE_LF_EOB[q].map(Initial::build),
            base: defaults::BASE[q].map(Initial::build),
            base_lf: defaults::BASE_LF[q].map(Initial::build),
            uv_base: defaults::UV_BASE[q].map(Initial::build),
            uv_base_lf: defaults::UV_BASE_LF[q].map(Initial::build),
            br: defaults::BR[q].map(Initial::build),
            br_lf: defaults::BR_LF[q].map(Initial::build),
            uv_br: defaults::UV_BR[q].map(Initial::build),
            inter_skip8: defaults::INTER_SKIP8[q].map(Initial::build),
            skip8: defaults::SKIP8[q].map(Initial::build),
            eob8: defaults::EOB8[q].map(Initial::build),
            inter_tx8: defaults::INTER_TX8.map(Initial::build),
            base_eob8: defaults::BASE_EOB8[q].map(Initial::build),
            base_lf_eob8: defaults::BASE_LF_EOB8[q].map(Initial::build),
            base8: defaults::BASE8[q].map(Initial::build),
            base_lf8: defaults::BASE_LF8[q].map(Initial::build),
            split: defaults::SPLIT.map(Initial::build),
            rect: defaults::RECT.map(Initial::build),
            mode_set: defaults::MODE_SET.build(),
            y_mode: defaults::Y_MODE.map(Initial::build),
            uv_mode: defaults::UV_MODE.map(Initial::build),
            dpcm_y: defaults::DPCM_Y.build(),
            dpcm_uv: defaults::DPCM_UV.build(),
            tx_split: defaults::TX_SPLIT.map(Initial::build),
            tx_partition: defaults::TX_PARTITION.map(|value| value.map(Initial::build)),
            lossless_size: defaults::LOSSLESS_SIZE.map(|value| value.map(Initial::build)),
            lossless_inter_tx: defaults::LOSSLESS_INTER_TX.build(),
            block_skip: defaults::BLOCK_SKIP.map(Initial::build),
            is_inter: defaults::IS_INTER.map(Initial::build),
            inter_mode: defaults::INTER_MODE.map(Initial::build),
            drl: defaults::DRL.map(Initial::build),
            mv_set: defaults::MV_SET.build(),
            mv_class_low: defaults::MV_CLASS_LOW.build(),
            mv_class_high: defaults::MV_CLASS_HIGH.build(),
            mv_low_offset: defaults::MV_LOW_OFFSET.map(Initial::build),
            mv_class2_offset: defaults::MV_CLASS2_OFFSET.build(),
            mv_offset: defaults::MV_OFFSET.map(Initial::build),
            mv_col_greater: defaults::MV_COL_GREATER.map(Initial::build),
            mv_col_index: defaults::MV_COL_INDEX.map(Initial::build),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::entropy::Writer;
    fn trace<const N: usize>(cdf: &mut Cdf<N>, hash: &mut u64) {
        let mut writer = Writer::new();
        for step in 0..65 {
            writer.symbol((step * 7 + step / 3) % N, cdf).unwrap();
            for &value in cdf.inverse() {
                *hash = (*hash ^ u64::from(value)).wrapping_mul(1_099_511_628_211);
            }
        }
    }
    #[test]
    #[allow(clippy::too_many_lines)]
    fn original_c_update_traces_and_reset() {
        for (q, expected) in [0, 91, 141, 191].into_iter().zip(defaults::TRACE_HASHES) {
            let mut models = TileCdfs::new(q);
            let snapshot = models.clone();
            let mut hash = 14_695_981_039_346_656_037;
            for v0 in &mut models.inter_skip {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.inter_tx {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.skip {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.v_skip {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.eob {
                trace(v0, &mut hash);
            }
            trace(&mut models.extra, &mut hash);
            for v0 in &mut models.sign {
                for v1 in v0 {
                    trace(v1, &mut hash);
                }
            }
            for v0 in &mut models.base_eob {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.base_lf_eob {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.uv_base_eob {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.uv_base_lf_eob {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.base {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.base_lf {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.uv_base {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.uv_base_lf {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.br {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.br_lf {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.uv_br {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.inter_skip8 {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.skip8 {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.eob8 {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.inter_tx8 {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.base_eob8 {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.base_lf_eob8 {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.base8 {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.base_lf8 {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.split {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.rect {
                trace(v0, &mut hash);
            }
            trace(&mut models.mode_set, &mut hash);
            for v0 in &mut models.y_mode {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.uv_mode {
                trace(v0, &mut hash);
            }
            trace(&mut models.dpcm_y, &mut hash);
            trace(&mut models.dpcm_uv, &mut hash);
            for v0 in &mut models.tx_split {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.tx_partition {
                for v1 in v0 {
                    trace(v1, &mut hash);
                }
            }
            for v0 in &mut models.lossless_size {
                for v1 in v0 {
                    trace(v1, &mut hash);
                }
            }
            trace(&mut models.lossless_inter_tx, &mut hash);
            for v0 in &mut models.block_skip {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.is_inter {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.inter_mode {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.drl {
                trace(v0, &mut hash);
            }
            trace(&mut models.mv_set, &mut hash);
            trace(&mut models.mv_class_low, &mut hash);
            trace(&mut models.mv_class_high, &mut hash);
            for v0 in &mut models.mv_low_offset {
                trace(v0, &mut hash);
            }
            trace(&mut models.mv_class2_offset, &mut hash);
            for v0 in &mut models.mv_offset {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.mv_col_greater {
                trace(v0, &mut hash);
            }
            for v0 in &mut models.mv_col_index {
                trace(v0, &mut hash);
            }
            assert_eq!(hash, expected);
            assert_ne!(models, snapshot);
            assert_eq!(TileCdfs::new(q), snapshot);
            models = snapshot.clone();
            assert_eq!(models, snapshot);
        }
    }
    #[test]
    fn equal_defaults_have_independent_state() {
        let mut models = TileCdfs::new(100);
        let uv = models.dpcm_uv.clone();
        let sign_uv = models.sign[1].clone();
        Writer::new().symbol(0, &mut models.dpcm_y).unwrap();
        Writer::new().symbol(1, &mut models.sign[0][0]).unwrap();
        assert_eq!(models.dpcm_uv, uv);
        assert_eq!(models.sign[1], sign_uv);
        assert_ne!(models.dpcm_y.inverse(), models.dpcm_uv.inverse());
    }
    #[test]
    fn quantizer_category_boundaries() {
        for (a, b) in [(0, 90), (91, 140), (141, 190), (191, 255)] {
            assert_eq!(TileCdfs::new(a), TileCdfs::new(b));
        }
        for (a, b) in [(90, 91), (140, 141), (190, 191)] {
            assert_ne!(TileCdfs::new(a), TileCdfs::new(b));
        }
    }
}
