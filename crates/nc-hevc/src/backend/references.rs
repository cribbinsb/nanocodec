//! Reference pictures and motion-vector prediction: picture order counts,
//! long-term references and reference picture sets, slice reference lists, the
//! AMVP and merge predictors, and the reference syntax's bits.

use super::inter_coding::mvd_bits;
use super::{HevcBackend, cost};
use crate::backend::HevcParams;
use crate::contexts::SliceKind;
use crate::headers::{InterLists, LongTermEntry, ReferenceSet, sps, vps};
use crate::mvpred::{
    AMVP_CANDIDATES, List, MergeList, Motion, ReferenceDistances, SliceLists, amvp_candidates,
    candidate_lists,
};
use nc_common::{BitWriter, nal};
use nc_encoder::{Block, Mv};

/// Predictor lists of the block the engine is currently deciding: the
/// merge list, and the AMVP list of reference `ref_idx`.
#[derive(Debug, Clone, Copy)]
pub(super) struct Predictors {
    block: Block,
    pub(super) ref_idx: u8,
    /// The bits of the unit's flags (kept here: every candidate vector of the
    /// block is priced with them).
    pub(super) flags: UnitFlagBits,
    pub(super) merge: MergeList,
    pub(super) amvp: [Mv; AMVP_CANDIDATES],
}

impl Predictors {
    /// Whether these are lists of `block`; its sides compare as one word.
    fn for_block(&self, block: &Block) -> bool {
        let sides = |b: &Block| u16::from_ne_bytes([b.log2_width, b.log2_height]);
        self.block.x == block.x && self.block.y == block.y && sides(&self.block) == sides(block)
    }
}

/// The predictor lists of the block being decided, one per reference
/// index: the engine switches references within a block
/// (`CodecBackend::select_reference`) and back, and each switch would
/// otherwise derive the lists again.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct PredictorCache {
    /// By `ref_idx`.
    entries: [Option<Predictors>; crate::collocated::MAX_REF_IDX],
    /// The reference index last stored.
    last: Option<u8>,
}

impl PredictorCache {
    /// The lists of `block` for `ref_idx`, if cached.
    pub(super) fn get(&self, block: &Block, ref_idx: u8) -> Option<Predictors> {
        self.entries[usize::from(ref_idx)].filter(|p| p.for_block(block))
    }

    /// As [`Self::get`], by reference.
    pub(super) fn get_ref(&self, block: &Block, ref_idx: u8) -> Option<&Predictors> {
        self.entries[usize::from(ref_idx)]
            .as_ref()
            .filter(|p| p.for_block(block))
    }

    /// The lists last stored.
    pub(super) fn latest(&self) -> Option<Predictors> {
        self.last.and_then(|r| self.entries[usize::from(r)])
    }

    /// Keep `p`; lists of another block are dropped.
    pub(super) fn set(&mut self, p: Predictors) {
        for entry in &mut self.entries {
            if entry.is_some_and(|e| !e.for_block(&p.block)) {
                *entry = None;
            }
        }
        self.entries[usize::from(p.ref_idx)] = Some(p);
        self.last = Some(p.ref_idx);
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
}

/// The per-picture slice type of a stream with B slices (`hevc.b_slice_*`):
/// P pictures where bi-prediction did not pay in the last B picture.
#[derive(Debug, Clone, Copy)]
pub(super) struct BSchedule {
    min_share: f32,
    retry: u32,
    /// P pictures still to code before the next B picture.
    p_left: u32,
}

impl BSchedule {
    pub(super) fn new(params: &HevcParams) -> Self {
        let mut schedule = Self {
            min_share: 0.0,
            retry: 0,
            p_left: 0,
        };
        schedule.configure(params);
        schedule
    }

    pub(super) fn configure(&mut self, params: &HevcParams) {
        self.min_share = params.b_slice_min_share;
        self.retry = params.b_slice_retry.round() as u32;
    }

    /// The next inter picture's slice type, for a stream coding `inter`.
    pub(super) fn slice(&self, inter: SliceKind) -> SliceKind {
        if inter == SliceKind::Bi && self.p_left > 0 {
            SliceKind::Predicted
        } else {
            inter
        }
    }

    /// An inter picture of a B stream was committed as `slice`, with
    /// `bi_share` of its inter area bi-predicted.
    pub(super) fn coded(&mut self, slice: SliceKind, bi_share: f32) {
        if slice == SliceKind::Bi {
            if bi_share < self.min_share {
                self.p_left = self.retry;
            }
        } else {
            self.p_left = self.p_left.saturating_sub(1);
        }
    }
}

/// List 1's AMVP list of one block and reference index.
#[derive(Debug, Clone, Copy)]
pub(super) struct L1Amvp {
    /// The block and `ref_idx_l1`.
    pub(super) key: (Block, u8),
    pub(super) list: [Mv; AMVP_CANDIDATES],
}

/// Short-term entries of a slice's reference picture set: POC distance back
/// (negative: ahead) and whether the picture is used.
#[derive(Debug)]
pub(super) struct SignedEntries(Vec<(i32, bool)>);

impl SignedEntries {
    /// The entries before the picture and those after it, as distances,
    /// nearest first.
    pub(super) fn split(self) -> [Vec<(u32, bool)>; 2] {
        let (mut before, mut after): (Vec<_>, Vec<_>) =
            self.0.into_iter().partition(|&(distance, _)| distance > 0);
        before.sort_unstable();
        after.sort_unstable_by_key(|&(distance, _)| -distance);
        [before, after].map(|side| {
            side.into_iter()
                .map(|(distance, used)| (distance.unsigned_abs(), used))
                .collect()
        })
    }
}

impl HevcBackend {
    /// The recovery point SEI (§D.2.8) of a picture starting an intra-refresh
    /// sweep: decoding from it, pictures are exact from the one the sweep
    /// completes on, `recovery_poc_cnt` pictures later (POC follows the
    /// frame index, as the sweep's count does). None past the POC LSB range
    /// the count must stay within (§D.3.8).
    pub(super) fn recovery_point(&self) -> Option<Vec<u8>> {
        let window = self.refresh.as_ref().filter(|w| w.sweep_start)?;
        let frames = i32::try_from(window.recovery_frames).ok()?;
        if frames >= 1 << (self.info.poc_lsb_bits - 1) {
            return None;
        }
        let mut w = BitWriter::new();
        w.put_se(frames); // recovery_poc_cnt
        w.put_bit(true); // exact_match_flag: clean blocks never read dirty samples
        w.put_bit(false); // broken_link_flag
        Some(nal::sei_rbsp(
            nal::SEI_RECOVERY_POINT,
            &nal::sei_payload_bytes(w),
        ))
    }

    /// The VPS and SPS this picture's coded video sequence needs.
    pub(super) fn sequence_set_bytes(&self) -> Vec<u8> {
        [vps(&self.info), sps(&self.info)].concat()
    }

    /// POC of frame `index`: its distance from the last IDR picture. POC
    /// follows the frame index, not a count of coded pictures: when rate
    /// control drops a top-layer picture its POC is simply absent, and the
    /// SPS reference sets (POC deltas of the structure) stay valid.
    pub(super) fn picture_order_count(&self, index: u64) -> u32 {
        u32::try_from(index - self.key_index)
            .expect("a coded video sequence is shorter than 2^32 frames")
    }

    /// The slice reference set with a long-term slot (§7.4.8): the picture
    /// this one predicts from (used), and, kept for later pictures unless
    /// this one replaces them, those the structure still reads
    /// (`FrameReferences::kept`) and the long-term slot's picture. A recovery picture (predicting from the long-term slot)
    /// replaces every short-term slot, so the pictures it follows, which
    /// the receiver may have lost, leave the set. Returns the short-term
    /// entries (distance, used), nearest first, and the long-term ones.
    ///
    /// With an LTR ([`KeptSlot::LongTerm`]) the long-term slot's picture is a long-term
    /// entry ([`Self::long_term_signalled`]), so its distance is not bound
    /// by the POC LSBs (§8.3.2); otherwise (the second reference,
    /// `refs.second`) it is one more short-term entry.
    ///
    /// The anchor shown after a B picture is an entry at a negative distance
    /// ([`SignedEntries::split`] tells the two sides apart).
    pub(super) fn long_term_set(&self) -> (SignedEntries, Vec<LongTermEntry>) {
        let distance = |slot: usize| self.distance_to(slot);
        let is_long_term = |slot: usize| self.is_long_term(slot);
        let mut set: Vec<(i32, bool)> = Vec::new();
        let mut long_term = Vec::new();
        let mut list = |slot: usize, used: bool| {
            if is_long_term(slot) {
                if long_term.is_empty() {
                    long_term.push(LongTermEntry::new(
                        self.slot_poc[slot],
                        self.poc,
                        self.info.poc_lsb_bits,
                        used,
                    ));
                }
            } else if set.iter().all(|&(listed, _)| listed != distance(slot)) {
                set.push((distance(slot), used));
            }
        };
        list(self.references.reference.slot, true);
        // The second reference (`refs.second`) is the long-term slot's
        // picture, used: its POC distance is larger than the first
        // reference's, so the sorted set lists it second (`ref_idx_l0` 1).
        if let Some(second) = self.references.secondary {
            list(second.slot, true);
        }
        let held = self.info.kept_slot.is_kept().then_some(self.long_term_slot);
        let structure = (0..self.slot_poc.len()).filter(|&s| self.references.kept.contains(s));
        for kept in structure.chain(held) {
            if !self.references.refresh.contains(kept) {
                list(kept, false);
            }
        }
        (SignedEntries(set), long_term)
    }

    /// POC distance back to the picture in `slot` (negative: it follows the
    /// current one).
    fn distance_to(&self, slot: usize) -> i32 {
        self.poc.cast_signed() - self.slot_poc[slot].cast_signed()
    }

    /// How the slice's two lists relate.
    pub(super) fn inter_lists(&self) -> InterLists {
        match self.slice {
            SliceKind::Bi if self.references.secondary_follows() => InterLists::Between,
            SliceKind::Bi => InterLists::Same,
            SliceKind::Predicted | SliceKind::Intra => InterLists::L0,
        }
    }

    /// [`Self::long_term_set`] with the short-term entries split into those
    /// before the picture and those after it; empty where slices name an SPS
    /// set ([`crate::headers::StreamInfo::explicit_reference_sets`]).
    pub(super) fn explicit_reference_set(&self) -> ([Vec<(u32, bool)>; 2], Vec<LongTermEntry>) {
        if !self.info.explicit_reference_sets() {
            return Default::default();
        }
        let (short_term, long_term) = self.long_term_set();
        (short_term.split(), long_term)
    }

    /// Whether the picture in `slot` is a long-term entry of the current
    /// picture: the long-term slot's picture when it is signalled as one.
    fn is_long_term(&self, slot: usize) -> bool {
        self.long_term_signalled() && self.slot_poc[slot] == self.slot_poc[self.long_term_slot]
    }

    /// Whether the current picture names the long-term slot's picture as a
    /// long-term entry (`long_term_ref_pics_present_flag`): with an LTR,
    /// once an earlier picture has, or once neither a reference of the picture
    /// nor one the structure keeps is that same picture. The pictures right
    /// after it is marked predict from it as their short-term reference (or
    /// keep it) and list it so; a picture marked long-term never
    /// returns to short-term (§8.3.2).
    pub(super) fn long_term_signalled(&self) -> bool {
        if !self.info.kept_slot.long_term_refs() {
            return false;
        }
        let held = self.slot_poc[self.long_term_slot];
        if self.long_term_poc == Some(held) {
            return true;
        }
        let refs = &self.references;
        let is_held = |slot: usize| slot != self.long_term_slot && self.slot_poc[slot] == held;
        let read = [Some(refs.reference), refs.secondary];
        let is_read = read.into_iter().flatten().any(|link| is_held(link.slot));
        let is_kept = (0..self.slot_poc.len())
            .any(|s| refs.kept.contains(s) && !refs.refresh.contains(s) && is_held(s));
        !(is_read || is_kept)
    }

    /// The SPS reference picture set of the current picture: its reference
    /// (used), plus slot 0's T0 picture (kept, not used) when predicting from
    /// another slot, since the next T0 predicts from it. Adaptive structures
    /// change the T0 distance per mini-GOP; every combination is in the
    /// stream's set list.
    ///
    /// # Panics
    ///
    /// If the engine's structure produced a set the SPS does not list.
    pub(super) fn reference_set_index(&self, sets: &[ReferenceSet]) -> usize {
        let slot = self.references.reference.slot;
        let used = (self.poc - self.slot_poc[slot], true);
        let kept = (slot != 0).then(|| (self.poc - self.slot_poc[0], false));
        let wanted = || std::iter::once(used).chain(kept);
        sets.iter()
            .position(|set| set.iter().copied().eq(wanted()))
            .expect("the SPS lists every reference set the structure produces")
    }

    pub(super) fn predictors(&self, block: &Block) -> Predictors {
        self.predictors_for(block, self.active_ref)
    }

    /// The merge list of `block` and its list 0 AMVP list for `ref_idx`.
    pub(super) fn predictors_for(&self, block: &Block, ref_idx: u8) -> Predictors {
        let collocated = self.motion.collocated(self.references.collocated_slot());
        let collocated = self.temporal_mvp().then_some(&collocated);
        let (merge, amvp) =
            candidate_lists(&self.grid, collocated, block, (self.slice_lists(), ref_idx));
        Predictors {
            block: *block,
            ref_idx,
            flags: UnitFlagBits::of(block),
            merge,
            amvp,
        }
    }

    /// What the current slice's candidate lists depend on.
    fn slice_lists(&self) -> SliceLists<'_> {
        SliceLists {
            merge_len: self.info.merge_candidates,
            references: &self.reference_list,
            bi: self.slice == SliceKind::Bi,
        }
    }

    /// List 1's AMVP list of `block` for reference `ref_idx` (cached for the
    /// block being priced).
    pub(super) fn l1_amvp(&mut self, block: &Block, ref_idx: u8) -> [Mv; AMVP_CANDIDATES] {
        let key = (*block, ref_idx);
        if let Some(cached) = self.l1_amvp.filter(|c| c.key == key) {
            return cached.list;
        }
        let collocated = self.motion.collocated(self.references.collocated_slot());
        let list = amvp_candidates(
            &self.grid,
            self.temporal_mvp().then_some(&collocated),
            block,
            &self.reference_list,
            (List::L1, ref_idx),
        );
        self.l1_amvp = Some(L1Amvp { key, list });
        list
    }

    /// Estimated bits of a bi-predicted unit of `block` with `motion`:
    /// merge where a candidate is that motion, else AMVP of both lists.
    pub(super) fn bi_mode_bits(&mut self, block: &Block, motion: Motion) -> f32 {
        let l1 = motion.l1.expect("bi-predicted motion");
        let p = self
            .current
            .get(block, motion.ref_idx)
            .unwrap_or_else(|| self.predictors_for(block, motion.ref_idx));
        if let Some((idx, _)) = p.merge.predicting(motion) {
            return p.flags.merge + cost::merge_idx(idx, self.info.merge_candidates);
        }
        let best = |mv: Mv, list: &[Mv]| {
            list.iter()
                .map(|&pred| mvd_bits(mv, pred))
                .fold(f32::INFINITY, f32::min)
        };
        let l1_amvp = self.l1_amvp(block, l1.ref_idx);
        p.flags.amvp
            + cost::INTER_PRED_IDC_BI
            + (cost::FLAG + self.ref_idx_bits())
            + (cost::FLAG + self.ref_idx_l1_bits())
            + best(motion.mv, &p.amvp)
            + best(l1.mv, &l1_amvp)
    }

    /// The reference list of the current P slice: the structure's reference,
    /// and the second reference (`refs.second`) when the engine gave one, by
    /// POC distance, and which is a long-term picture.
    pub(super) fn slice_reference_list(&self) -> ReferenceDistances {
        let distance = |slot: usize| self.distance_to(slot);
        let slot = self.references.reference.slot;
        let primary = distance(slot);
        let list = match self.references.secondary {
            Some(second) if self.references.secondary_follows() => {
                ReferenceDistances::between(primary, -distance(second.slot))
            }
            Some(second) => ReferenceDistances::two(primary, distance(second.slot)),
            None => ReferenceDistances::one(primary),
        };
        // A recovery picture predicts from the long-term picture (§8.5.3.2:
        // its vectors are never scaled).
        if self.is_long_term(slot) {
            list.with_long_term(0)
        } else {
            list
        }
    }

    /// Estimated bits of a uni-predicted AMVP unit's `inter_pred_idc` (B
    /// slices only).
    pub(super) fn uni_inter_pred_idc_bits(&self) -> f32 {
        if self.slice == SliceKind::Bi {
            cost::INTER_PRED_IDC_UNI
        } else {
            0.0
        }
    }

    /// Estimated bits of `ref_idx_l0` in this slice (none with one
    /// reference).
    pub(super) fn ref_idx_bits(&self) -> f32 {
        if self.reference_list.count() > 1 {
            cost::REF_IDX
        } else {
            0.0
        }
    }

    /// Whether `ref_idx_l1` is coded: list 1 has two entries.
    pub(super) fn codes_ref_idx_l1(&self) -> bool {
        self.reference_list.count() > 1 && !self.reference_list.follows()
    }

    /// Estimated bits of `ref_idx_l1`.
    fn ref_idx_l1_bits(&self) -> f32 {
        if self.codes_ref_idx_l1() {
            cost::REF_IDX
        } else {
            0.0
        }
    }

    /// Whether this picture uses temporal motion vector prediction (TMVP,
    /// §8.5.3.2.8). Not under intra refresh: after a loss the decoder's
    /// collocated motion differs from the encoder's, so a merge index would
    /// select a different vector and the clean region would not recover.
    pub(super) fn temporal_mvp(&self) -> bool {
        self.refresh.is_none()
    }
}

/// Estimated bits of an inter unit's flags up to `merge_flag`: its CU's too,
/// or of a half only its own (the shape pays the CU's, which both share).
#[derive(Debug, Clone, Copy)]
pub(super) struct UnitFlagBits {
    /// Merged: as a skipped CU.
    pub(super) merge: f32,
    pub(super) amvp: f32,
}

impl UnitFlagBits {
    fn of(block: &Block) -> Self {
        if block.is_square() {
            Self {
                merge: cost::SKIP_FLAG,
                amvp: cost::SKIP_FLAG + cost::MODE_AND_PART + cost::FLAG,
            }
        } else {
            Self {
                merge: cost::FLAG,
                amvp: cost::FLAG,
            }
        }
    }
}
