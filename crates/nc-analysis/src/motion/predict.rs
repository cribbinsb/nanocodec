//! The predictive superblock search (owner's analysis redesign,
//! 2026-12-03; `docs/handoff/fast-analysis.md` "Predictive search"): the
//! search of a superblock the zero-vector gates send to the hierarchical
//! path, built to find the hierarchical search's vector, or a better one,
//! from far fewer positions, and to pay for a wide search only where the
//! cheap answer is unexpectedly bad.
//!
//! 1. **Free stage.** The vectors known before any search are measured as
//!    full-pel grid positions (every block keeps its own best, as in the
//!    hierarchical search's window): zero, the left, top and top-right
//!    superblocks' 64x64 vectors and their median, last frame's vectors of
//!    this superblock (its 64x64 centre and four 32x32 vectors, already
//!    scaled to this frame's reference distance) and the camera motion at
//!    the superblock's centre. An equal SAD keeps the earlier: zero, then
//!    the neighbours' median, the cheapest vectors to code (no raster-order
//!    bias).
//! 2. **Descent.** A square ring of `predict_radius` (0: the cross of the
//!    four nearest positions) around the best 64x64 vector, re-centred
//!    while the 64x64 best moves and its SAD plus vector cost falls, at
//!    most `predict_steps` rings. Where nothing triggers, this is the
//!    superblock's whole full-pel stage: no window.
//! 3. **Trigger.** The recovery runs where the descent was still moving on
//!    its last ring, or where the 64x64 SAD per sample is above the floor
//!    and above `predict_trigger` times what the neighbourhood leads one to
//!    expect: the lower median of the searched left, top and top-right
//!    superblocks' and last frame's co-located 64x64 SAD per sample (with
//!    none of them known, the floor alone).
//! 4. **Recovery**: the coarse walk at quarter resolution from the best
//!    vector (`LevelSearch::walk`), the half-level refinement of its
//!    vector, then either the hierarchical search's full-pel window around
//!    it (`predict_window`) or, where that vector beats the best so far,
//!    the descent from it.
//!
//! **Audit** (owner, 2026-12-03: "run a larger search X% of the [time] on
//! HQ frames, if the results are from where the small search would not
//! find, increase X, else lower X to some minimum"; `predict_audit`): on
//! base frames a share X of the superblocks, on a lattice that moves every
//! frame, also runs the hierarchical search; every block keeps the better
//! of the two (the audit is never wasted). After each audited frame
//! [`AuditState`] doubles X where the hierarchical search won on more than
//! [`AUDIT_RAISE_RATE`] of the audited superblocks (its 64x64 cost below
//! the predictive one's by more than [`AUDIT_WIN_MARGIN`]) and halves it
//! otherwise, between [`AUDIT_FLOOR`] and 1.
//!
//! Sub-superblock motion (quadrants, mixed motion) is searched afterwards
//! exactly as in the hierarchical search.

use std::cell::Cell;

use nc_common::PlaneView;

use super::level_search::Walk;
use super::{
    AT_16, AT_64, FINE_LIMIT, HME_SCALE, HmeSads, HmeSeed, HmeTrace, SB, SbBest, SbSearchContext,
    to_quarter, unpack,
};
use crate::mv::Mv;

/// Free candidates at most: zero, three neighbours and their median, last
/// frame's four 32x32 vectors and 64x64 centre, the camera.
const FREE_CANDIDATES: usize = 11;
/// Largest descent ring radius (5x5 square).
pub const MAX_PREDICT_RADIUS: i16 = 2;
/// Most descent rings.
pub const MAX_PREDICT_STEPS: u8 = 3;
/// Positions of one descent ring at most (the square at the largest radius,
/// less its centre).
const RING_CAPACITY: usize =
    (2 * MAX_PREDICT_RADIUS as usize + 1) * (2 * MAX_PREDICT_RADIUS as usize + 1) - 1;
/// Luma samples of an 8x8 block: the grid's SADs are luma SADs (even rows
/// doubled), so a per-sample value divides by these.
const BLOCK_SAMPLES: usize = 64;
/// Quarter-sample units per luma sample: vectors are coded in quarter
/// samples by every codec this engine drives.
const QUARTER_UNITS: u32 = 4;

/// The audit's smallest share: a 720p frame's 240 superblocks give about
/// 15 audits a base frame, enough to see a class of motion the predictive
/// search misses within a few base frames.
pub const AUDIT_FLOOR: f32 = 1.0 / 16.0;
/// The audit's share on a stream's first audited frame, before any
/// evidence: a quarter, so a sequence that needs it gets there in two.
const AUDIT_START: f32 = 0.25;
/// The share of audited superblocks the hierarchical search must win on
/// for the share to rise: the predictive search is accepted with misses on
/// about 4 % of superblocks where nothing is wrong (the diagnostic,
/// docs/handoff/fast-analysis.md "Predictive search"), so a rate above that
/// says this sequence's motion is one it misses.
pub const AUDIT_RAISE_RATE: f32 = 0.05;
/// The hierarchical search wins an audit when its 64x64 cost is below the
/// predictive one's divided by this: a clear win, not a tie broken by noise
/// (the misses the diagnostic finds average 4-8 % of the cost).
pub const AUDIT_WIN_MARGIN: f32 = 1.05;

/// The audit lattice's offset from one superblock row to the next: a
/// diagonal lattice spreads the picks over the picture rather than lining
/// them up in columns.
const AUDIT_ROW_OFFSET: usize = 3;

/// Whether the hierarchical search's 64x64 cost `full` wins against the
/// predictive search's `predicted` ([`AUDIT_WIN_MARGIN`]).
pub(super) fn audit_won(predicted: u32, full: u32) -> bool {
    full as f32 * AUDIT_WIN_MARGIN < predicted as f32
}

/// The audit's share of superblocks, learned per stream (module docs,
/// "Audit"); state of the analyzer, updated after each audited frame.
#[derive(Debug, Clone, Copy)]
pub struct AuditState {
    share: f32,
}

impl Default for AuditState {
    fn default() -> Self {
        Self { share: AUDIT_START }
    }
}

impl AuditState {
    /// The share of superblocks to audit on the next audited frame.
    #[must_use]
    pub fn share(&self) -> f32 {
        self.share
    }

    /// Learn from a frame's superblocks (`None`: no audit there).
    pub fn update(&mut self, audits: impl Iterator<Item = Option<bool>>) {
        let (mut count, mut won) = (0u32, 0u32);
        for audit in audits.flatten() {
            count += 1;
            won += u32::from(audit);
        }
        if count == 0 {
            return;
        }
        self.share = if won as f32 > AUDIT_RAISE_RATE * count as f32 {
            (self.share * 2.0).min(1.0)
        } else {
            (self.share * 0.5).max(AUDIT_FLOOR)
        };
    }
}

/// Which stage of the predictive search gave the superblock its result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PredictStage {
    /// The best free candidate, the descent never moved it.
    #[default]
    Free = 0,
    /// The descent moved it.
    Descent = 1,
    /// Triggered: the coarse walk and a descent from its vector.
    Walk = 2,
    /// Triggered, and the walk's first window looked like repetitive
    /// texture: the whole coarse window was searched instead.
    Widened = 3,
}

/// Where the predictive search spent its positions, and how it ended.
#[derive(Debug, Clone, Copy)]
pub(super) struct Predicted {
    pub(super) best: SbBest,
    /// The full-pel centre the sub-superblock searches start from, and the
    /// next frame's temporal seed for this superblock.
    pub(super) centre: Mv,
    pub(super) hme: (HmeSads, HmeTrace),
    pub(super) stage: PredictStage,
}

/// The positions a superblock's search measured, as the diagnostic counts
/// them: full-pel grid positions (each 64x64, every block size at once)
/// and quarter-level scan positions.
#[derive(Debug, Default)]
pub(super) struct PositionCounts {
    pub(super) full: Cell<u16>,
    pub(super) coarse: Cell<u16>,
}

impl PositionCounts {
    pub(super) fn add_full(&self, positions: usize) {
        self.full
            .set(self.full.get().saturating_add(positions as u16));
    }

    pub(super) fn add_coarse(&self, positions: usize) {
        self.coarse
            .set(self.coarse.get().saturating_add(positions as u16));
    }

    /// The counts so far, then zero.
    pub(super) fn take(&self) -> [u16; 2] {
        [self.full.take(), self.coarse.take()]
    }
}

/// Bits to code a vector difference: per component the length of an
/// Exp-Golomb code of its size in quarter samples, the shape every codec's
/// vector coding shares closely enough to rank candidates.
pub(crate) fn vector_bits(difference: Mv) -> u32 {
    let component = |v: i16| {
        let value = u32::from(v.unsigned_abs()) * QUARTER_UNITS;
        2 * (u32::BITS - (value + 1).leading_zeros()) - 1
    };
    component(difference.x) + component(difference.y)
}

/// A SAD plus the vector's cost against `predictor`, at `per_bit` SAD a bit.
pub(crate) fn priced(sad: u32, mv: Mv, predictor: Mv, per_bit: f32) -> u32 {
    let bits = vector_bits(Mv::new(mv.x - predictor.x, mv.y - predictor.y));
    sad.saturating_add((bits as f32 * per_bit).round() as u32)
}

/// Largest factor the reference distance scales the descent's steps and
/// the walk's budget by (`PredictConfig::distance_scale`): the cadences'
/// longest distance.
pub const MAX_DISTANCE_SCALE: u32 = 4;
/// Reach of [`Local`] around its origin: the descent's rings at the largest
/// radius, step count and distance scale stay inside.
const LOCAL_REACH: i16 = MAX_PREDICT_RADIUS * MAX_PREDICT_STEPS as i16 * MAX_DISTANCE_SCALE as i16;
const LOCAL_SIDE: usize = 2 * LOCAL_REACH as usize + 1;
const _: () = assert!(LOCAL_SIDE <= u64::BITS as usize);

/// The full-pel positions a descent has measured around its origin, one
/// bit each (a list would cost a scan per position).
struct Local {
    origin: Mv,
    rows: [u64; LOCAL_SIDE],
}

impl Local {
    fn new(origin: Mv) -> Self {
        Self {
            origin,
            rows: [0; LOCAL_SIDE],
        }
    }

    /// Note `mv` as measured: false if it was. Positions outside the reach
    /// are never noted (and never asked about by the descent).
    fn insert(&mut self, mv: Mv) -> bool {
        let (dx, dy) = (mv.x - self.origin.x, mv.y - self.origin.y);
        if dx.abs() > LOCAL_REACH || dy.abs() > LOCAL_REACH {
            return true;
        }
        let row = &mut self.rows[(dy + LOCAL_REACH) as usize];
        let bit = 1u64 << (dx + LOCAL_REACH);
        let new = *row & bit == 0;
        *row |= bit;
        new
    }
}

impl SbSearchContext<'_, '_> {
    /// The vector predictor the search prices vectors against: the median
    /// of the left, top and top-right superblocks' vectors where all three
    /// are known, else the first known one, else zero.
    pub(super) fn vector_predictor(&self) -> Mv {
        match self.neighbours {
            [Some(a), Some(b), Some(c)] => Mv::median3(a, b, c),
            other => other.into_iter().flatten().next().unwrap_or(Mv::ZERO),
        }
    }

    /// Whether the audit picks this superblock: on an audited frame, one in
    /// every `1 / share` superblocks along a lattice whose phase moves each
    /// frame, so every superblock is audited in turn.
    pub(super) fn audit_picks(&self) -> bool {
        let audit = self.inputs.config.predict.audit;
        if !(audit.enabled && audit.frame) || audit.share <= 0.0 {
            return false;
        }
        let period = (1.0 / audit.share).round().max(1.0) as usize;
        (self.sb_col + AUDIT_ROW_OFFSET * self.sb_row + audit.phase as usize).is_multiple_of(period)
    }

    /// The factor the reference distance scales the descent's steps and
    /// the walk's budget by, and divides the walk's trigger by (1 unless
    /// `distance_scale`).
    fn distance_scale(&self) -> u32 {
        let config = self.inputs.config;
        config.distance_factor(config.predict.distance_scale)
    }

    /// The predictive search of this superblock (module docs).
    pub(super) fn predicted(&self, src: &PlaneView<'_>) -> Predicted {
        let visible = self.visible();
        let predictor = self.vector_predictor();
        let mut best = SbBest::default();
        // 1. The free candidates, each once, in their fixed order: equal
        // SADs keep the earlier (zero, then the neighbours' median).
        let mut free = [Mv::ZERO; FREE_CANDIDATES];
        let mut count = 0;
        for mv in self.free_candidates(predictor).into_iter().flatten() {
            if !free[..count].contains(&mv) {
                free[count] = mv;
                count += 1;
            }
        }
        let free = &free[..count];
        self.evaluate_positions(src, free, &visible, &mut best);
        // 3. The trigger, first on the best candidate: a descent from a
        // candidate that is already unexpectedly bad would only be redone
        // around the walk's vector.
        let start = unpack(best.0.tag[AT_64]);
        let samples = (self.visible_blocks() * BLOCK_SAMPLES).max(1) as f32;
        if self.unexpected(best.sad_64() as f32 / samples) {
            return self.recover(src, start, &visible, best, free);
        }
        // 2. The descent from the best of them, then the trigger again.
        let mut local = Local::new(start);
        for &mv in free {
            local.insert(mv);
        }
        let (centre, moved, converged) = self.descend(src, &visible, &mut best, &mut local);
        if !converged || self.unexpected(best.sad_64() as f32 / samples) {
            return self.recover(src, centre, &visible, best, free);
        }
        let (zero, best_quarter) = self.level_search().first_window_sads(to_quarter(centre));
        // Even rows of a 16x16 quarter block: 16 bits hold either SAD.
        let hme = (
            HmeSads {
                zero: zero as u16,
                best: best_quarter as u16,
            },
            HmeTrace {
                seed: HmeSeed::Predicted,
                quarter: to_quarter(centre).scaled(HME_SCALE),
            },
        );
        self.sub_superblock(src, centre, &visible, &mut best, free);
        Predicted {
            best,
            centre,
            hme,
            stage: if moved {
                PredictStage::Descent
            } else {
                PredictStage::Free
            },
        }
    }

    /// The descent (module docs, step 2) from `best`'s 64x64 vector: the
    /// vector it ends on, whether it moved, and whether it settled (a
    /// descent still moving on its last ring follows motion the candidates
    /// missed: the recovery runs).
    fn descend(
        &self,
        src: &PlaneView<'_>,
        visible: &[u16; 64],
        best: &mut SbBest,
        local: &mut Local,
    ) -> (Mv, bool, bool) {
        let config = self.inputs.config;
        let predictor = self.vector_predictor();
        let per_bit = config.mv_cost_per_bit;
        let mut centre = unpack(best.0.tag[AT_64]);
        let mut cost = priced(best.sad_64(), centre, predictor, per_bit);
        let radius = config.predict.radius;
        // Radius 0 is the cross of the four nearest positions.
        let reach = radius.max(1);
        let mut moved = false;
        let steps = u32::from(config.predict.steps) * self.distance_scale();
        for _ in 0..steps {
            let mut ring = [Mv::ZERO; RING_CAPACITY];
            let mut n = 0;
            for dy in -reach..=reach {
                for dx in -reach..=reach {
                    if radius == 0 && dx != 0 && dy != 0 {
                        continue;
                    }
                    let mv = Mv::new(centre.x + dx, centre.y + dy).clamped(FINE_LIMIT);
                    if local.insert(mv) {
                        ring[n] = mv;
                        n += 1;
                    }
                }
            }
            if n == 0 {
                return (centre, moved, true);
            }
            self.evaluate_positions(src, &ring[..n], visible, best);
            let next = unpack(best.0.tag[AT_64]);
            let next_cost = priced(best.sad_64(), next, predictor, per_bit);
            if next == centre || next_cost >= cost {
                return (centre, moved, true);
            }
            (centre, cost, moved) = (next, next_cost, true);
        }
        (centre, moved, steps == 0)
    }

    /// Step 4 (module docs): the coarse walk from full-pel `centre`, the
    /// half level's refinement of its vector, and the descent from that
    /// vector where it beats `best` (which holds the `free` candidates and
    /// the first descent).
    fn recover(
        &self,
        src: &PlaneView<'_>,
        centre: Mv,
        visible: &[u16; 64],
        mut best: SbBest,
        free: &[Mv],
    ) -> Predicted {
        let levels = self.level_search();
        let walk: Walk = levels.walk(to_quarter(centre), self.distance_scale() as usize);
        let quarter_luma = walk.quarter.scaled(HME_SCALE);
        let found = if self.level1 {
            levels.hme_level1(walk.quarter)
        } else {
            quarter_luma
        }
        .clamped(FINE_LIMIT);
        let mut end = centre;
        if self.inputs.config.predict.window {
            self.window_around(src, found, centre, visible, &mut best);
            end = found;
        } else if found != centre && !free.contains(&found) {
            self.evaluate(src, found, visible, &mut best);
            if unpack(best.0.tag[AT_64]) == found {
                let mut local = Local::new(found);
                local.insert(found);
                end = self.descend(src, visible, &mut best, &mut local).0;
            }
        }
        let hme = (
            HmeSads {
                zero: walk.zero as u16,
                best: walk.sad as u16,
            },
            HmeTrace {
                seed: HmeSeed::Predicted,
                quarter: quarter_luma,
            },
        );
        self.sub_superblock(src, end, visible, &mut best, free);
        Predicted {
            best,
            centre: end,
            hme,
            stage: if walk.widened {
                PredictStage::Widened
            } else {
                PredictStage::Walk
            },
        }
    }

    /// The full-pel window around `found` (the hierarchical search's, after
    /// its HME), less `measured`, which `best` already holds.
    fn window_around(
        &self,
        src: &PlaneView<'_>,
        found: Mv,
        measured: Mv,
        visible: &[u16; 64],
        best: &mut SbBest,
    ) {
        let config = self.inputs.config;
        let mut batch = [Mv::ZERO; 4];
        let mut pending = 0;
        for dy in config.window_y() {
            for dx in config.window_x() {
                let mv = Mv::new(found.x + dx, found.y + dy).clamped(FINE_LIMIT);
                if mv == measured {
                    continue;
                }
                batch[pending] = mv;
                pending += 1;
                if pending == batch.len() {
                    self.evaluate_x4(src, batch, visible, best);
                    pending = 0;
                }
            }
        }
        self.evaluate_positions(src, &batch[..pending], visible, best);
    }

    /// The free candidates (module docs, step 1), clamped to the full-pel
    /// reach, possibly repeated, `None` where one is unknown; zero first,
    /// then the cheapest to code (the neighbours' median).
    fn free_candidates(&self, predictor: Mv) -> [Option<Mv>; FREE_CANDIDATES] {
        let [left, top, top_right] = self.neighbours;
        let median = self
            .neighbours
            .iter()
            .all(Option::is_some)
            .then_some(predictor);
        let [t0, t1, t2, t3] = self.temporal;
        let last = self
            .inputs
            .last_hme
            .map(|grid| *grid.get(self.sb_col, self.sb_row));
        let global = self.inputs.last_global;
        let camera = (global != crate::global::GlobalMotion::NONE).then(|| {
            let centre = (
                (self.sb_col * SB + SB / 2) as f32,
                (self.sb_row * SB + SB / 2) as f32,
            );
            global.mv_at(centre.0, centre.1)
        });
        [
            Some(Mv::ZERO),
            median,
            left,
            top,
            top_right,
            last,
            t0,
            t1,
            t2,
            t3,
            camera,
        ]
        .map(|mv| mv.map(|mv| mv.clamped(FINE_LIMIT)))
    }

    /// Whether a 64x64 SAD of `per_sample` a luma sample is above what the
    /// superblock's neighbourhood leads one to expect (module docs, step 3).
    fn unexpected(&self, per_sample: f32) -> bool {
        let config = self.inputs.config;
        if per_sample <= config.predict.floor_per_sample {
            return false;
        }
        let mut known = [0f32; 4];
        let mut n = 0;
        for value in self
            .neighbour_sads
            .into_iter()
            .chain(std::iter::once(self.last_sad_per_sample()))
            .flatten()
        {
            known[n] = value;
            n += 1;
        }
        if n == 0 {
            return true;
        }
        let known = &mut known[..n];
        known.sort_by(f32::total_cmp);
        // The neighbourhood is this frame's, as bad as this superblock where
        // a whole frame at a long reference distance missed its motion (the
        // seeds were extrapolated over the distance): the trigger is divided
        // by the distance factor (at the default 1.25 and distance 4, about
        // every superblock above the floor walks). Distance 1 is unchanged.
        let factor = self.distance_scale() as f32;
        per_sample > config.predict.trigger / factor * known[(n - 1) / 2]
    }

    /// Last frame's SAD per luma sample of this superblock with its four
    /// 32x32 vectors, where last frame searched it (a superblock the gates
    /// bypassed stores nothing: all zero).
    fn last_sad_per_sample(&self) -> Option<f32> {
        let field = self.inputs.last_32x32?;
        let (c, r) = (2 * self.sb_col as isize, 2 * self.sb_row as isize);
        let mut total = 0u32;
        let mut stored = false;
        for (dc, dr) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            let block = field.blocks.try_get(c + dc, r + dr)?;
            total += block.whole_sad;
            stored |= block.whole_sad != 0 || block.mv != Mv::ZERO;
        }
        let samples = (self.visible_blocks() * BLOCK_SAMPLES).max(1) as f32;
        stored.then(|| total as f32 / samples)
    }
}

/// [`super::SearchCompare`]'s per-16x16 comparison of two searches' bests:
/// the sums of their 16x16 SADs and priced costs, and how many blocks kept
/// the same vector, were cheaper with the first, and with the second.
pub(super) fn compare_16x16(
    [first, second]: [&SbBest; 2],
    predictor: Mv,
    per_bit: f32,
) -> ([u32; 2], [u32; 2], [u8; 3]) {
    let mut sads = [0u32; 2];
    let mut costs = [0u32; 2];
    let mut counts = [0u8; 3];
    for i in AT_16..AT_16 + 16 {
        let (a, b) = (first.block(i), second.block(i));
        let (ca, cb) = (
            priced(a.sad, a.mv, predictor, per_bit),
            priced(b.sad, b.mv, predictor, per_bit),
        );
        sads[0] += a.sad;
        sads[1] += b.sad;
        costs[0] += ca;
        costs[1] += cb;
        let slot = if a.mv == b.mv {
            0
        } else if ca <= cb {
            1
        } else {
            2
        };
        counts[slot] += 1;
    }
    (sads, costs, counts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vector_bits_grow_with_size() {
        assert_eq!(vector_bits(Mv::ZERO), 2);
        assert!(vector_bits(Mv::new(1, 0)) > vector_bits(Mv::ZERO));
        assert!(vector_bits(Mv::new(8, 0)) > vector_bits(Mv::new(1, 0)));
        assert_eq!(vector_bits(Mv::new(-3, 0)), vector_bits(Mv::new(3, 0)));
    }

    #[test]
    fn local_notes_each_position_once() {
        let mut local = Local::new(Mv::new(5, -3));
        assert!(local.insert(Mv::new(6, -3)));
        assert!(!local.insert(Mv::new(6, -3)));
        assert!(local.insert(Mv::new(5 - LOCAL_REACH, -3 + LOCAL_REACH)));
        assert!(!local.insert(Mv::new(5 - LOCAL_REACH, -3 + LOCAL_REACH)));
    }
}
