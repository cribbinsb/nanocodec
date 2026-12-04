//! Frame hold: an input frame that would not change the picture is not
//! coded at all; the decoder keeps showing the last frame.
//!
//! Cameras and pipelines repeat frames (a 15 fps source sent at 30 fps, a
//! stalled capture, a frozen screen). Coding a repeat costs a frame header
//! and, worse, counts as a frame everywhere: rate control budgets it,
//! the temporal-layer pattern and key period advance on it, and in a layered
//! structure it can take a base-layer place. A held frame takes no place:
//! no coded unit, no frame index, and no state change except time. Rate
//! control drains the buffers for its interval and spreads the inter budget
//! it saved over the next coded frames (`RateController::hold_frame`), so
//! the frame after a hold is budgeted like any other. At fixed QP the
//! stream is the one the input without the repeats would give; under rate
//! control it differs only in that spreading (the input without repeats
//! hands a long interval's whole budget to one frame). All codecs signal it
//! the same way, by sending nothing: a decoder shows a picture until the
//! next one arrives (H.264/HEVC/VVC carry no timing in the elementary
//! stream, containers carry timestamps; AV1/VP9/AV2 `show_existing_frame`
//! would need the last frame in a reference slot, which a top-layer frame
//! never is, and would still cost a unit).
//!
//! **Decision.** Holding a frame shows the last coded frame instead, so the
//! input is compared with the last coded frame's source (not the previous
//! input, so slow change cannot creep through a run of holds), per 8x8 luma
//! block, from the frame's pre-analysis, which its analysis reuses: the
//! test adds no pass over the picture. Only an exact repeat is held (the
//! analysis' SADs are measured against the reconstruction and hold its
//! coding error, so they do not say whether the source changed): every
//! block's sum and spread equal the last coded frame's, a test that costs
//! nothing and rejects almost every changed frame, and the marks of its
//! marked luma rows (a 64-bit hash of the samples of one 8-line block row
//! in four, `nc_analysis::row_marks`) equal that frame's too, since the
//! statistics alone keep any permutation within a block (an alternating
//! pattern swapped every frame was held as a still picture: AV1 Medium,
//! review 2026-12-02). No pixels of an input are kept for it (owner,
//! 2026-12-02): a block-preserving change confined to the rows between
//! marked rows is not seen, which real content does not do. Once the luma
//! passes, the chroma must repeat too: the mark of all of both chroma
//! planes, as the input stores them, equals the last coded frame's
//! (`row_marks::chroma_mark`; a frame whose luma repeated and whose U went
//! 128 -> 190 was held and its colour frozen, review 2026-12-04). Like the
//! luma test, this compares sources (the scene's history), never the
//! reconstruction the analysis' SADs are measured against. A mark costs a
//! pass over the chroma, so only the inputs the test can read are marked
//! ([`decide`]): one whose luma repeats, and a coded frame while the next
//! input could be held (a repeat within `hold.recur_frames`). The last coded
//! frame's mark is kept with its analysis and serves every held frame after
//! it. Content that never repeats (any camera's noise) marks nothing. A
//! repeat whose last coded frame has no mark is not held; it still counts
//! for recurrence, so the next repeat is compared.
//!
//! A frame is held whole or not at all.
//!
//! **Recurrence.** Only a repeat source is held: a repeat counts when another
//! came at most `hold.recur_frames` input frames before it, so the first
//! repeat of a run is coded and an isolated one always is. Coding a repeat
//! costs a near-empty frame; holding one shifts rate control (its interval's
//! budget moves to the frames after it). Clips often duplicate their first
//! frame: holding that repeat right after the first key lost 0.6-6.3%
//! `J_real` on five of six such held-out clips (AV1, `broad_independent_v1`:
//! `cevo_indoor_night` -6.3%, `nyc_crowd` -3.8%), while the gains on repeat
//! sources (every 2nd or 4th frame) need every repeat after the first.
//!
//! **Refinement.** When the last key or high-quality frame (base layer,
//! cadence base) was coded much coarser than the current inter level (a
//! starved key, a rate dip), a frame is coded even if nothing moved: the
//! reuse term (`reuse.rs`) refines still content only in coded frames, and
//! holding would freeze the poor picture. Upper-layer and cadence frames are
//! coarser by design and do not count.
//!
//! **Spare-budget refinement** (`hold.refine_fullness`, rate control only).
//! A scene that becomes exactly still after motion (a webcam whose subject
//! stops or leaves) is otherwise held at the quality it had while it moved,
//! with the budget of every held frame unspent: the inter level does not
//! move while nothing is coded, so the coarser-key test above never fires
//! (scene-sanity 2026-11-22, the demo's waving-hand scene, 854x480 CBR
//! 400 kbps: the still room stayed at 35-37 dB luma for its 2.5 s, against
//! 42-43 dB with every frame coded, at 348-354 against 400 kbps). With it, a
//! repeat that would be held, and that repeats a repeat (the source has
//! stopped; a repeat source alternates new and repeated frames and keeps
//! its holds), is coded instead, as an ordinary inter frame
//! that rate control budgets (the held time's budget included) and the reuse
//! term refines, while the receiver's buffer is below that share of its
//! capacity, so the bits stay under the CBR ceiling. The first refinement
//! frames cost little: rate control lowers the inter level only as cheap
//! frames leave budget unspent, and over several frames. So refinement ends
//! after [`REFINE_PATIENCE`] refinement frames in a row each take under
//! [`REFINE_DONE_SHARE`] of an inter budget without the inter level getting
//! finer (the level floor or the quality cap reached): the repeats after
//! them are held until a frame that is not a repeat is coded.
//!
//! **Repeat frames** (`hold.code_skip`). Encoders that code every input
//! frame (the reference encoders of the benchmark procedure) are compared
//! with streams that carry one picture per input frame. With it on, a held
//! frame is coded instead as a repeat frame: an ordinary inter frame in the
//! structure (it takes a frame index, a layer place and a key-period place,
//! refreshes its reference slots and rate control charges its bits), every
//! block of which the backend codes as its skip at the zero vector on the
//! primary reference, with no residual (H.264 `P_Skip`, HEVC/VVC skip CUs,
//! AV1/AV2/VP9 skip blocks), at the largest leaf size, with the in-loop
//! filters off, so its picture is a copy of the reference and it costs the
//! codec's frame header plus a few bits a block. A frame is coded as a
//! repeat only where its reference is the frame just before it (a flat
//! chain, or a layered frame one frame on from its reference) and intra
//! refresh is off; elsewhere the held frame is coded as usual, so the
//! decoder never shows an older picture. A repeat frame is not a
//! refinement frame: it leaves spare-budget refinement where it was.

use core::ops::Range;
use nc_analysis::preanalysis::PreAnalysis;
use nc_analysis::row_marks::chroma_mark;
use nc_analysis::{Analyzer, FrameAnalysis};
use nc_common::RawFrame;

use crate::config::{EncoderConfig, TimingSignal};
use crate::params::HoldParams;

/// Share of an inter budget under which a refinement frame counts as having
/// nothing left to refine (module doc, "Spare-budget refinement"): a still
/// frame coded at the level it was already refined to is little more than
/// its skip flags.
const REFINE_DONE_SHARE: f64 = 0.1;
/// Cheap refinement frames in a row at an unchanged level that end
/// refinement (module doc): rate control's level follows unspent budget over
/// a few frames, and a cheap frame costs little more than its skip flags.
const REFINE_PATIENCE: u32 = 8;

/// Whether an encoder for `config` holds frames: `hold.enable`, unless the
/// stream signals a constant frame rate ([`TimingSignal::Constant`]), which
/// a frame left out would contradict.
#[must_use]
pub fn holds_frames(config: &EncoderConfig) -> bool {
    HoldParams::from_overrides(&config.params).enable >= 0.5
        && config.signal.timing != TimingSignal::Constant
}

/// The timing `config`'s headers signal, [`TimingSignal::Nominal`] resolved:
/// a constant rate unless frames may be held, whose gaps a constant picture
/// interval would contradict. Backends only see the resolved value.
#[must_use]
pub fn signalled_timing(config: &EncoderConfig) -> TimingSignal {
    match config.signal.timing {
        TimingSignal::Nominal if holds_frames(config) => TimingSignal::Variable,
        TimingSignal::Nominal => TimingSignal::Constant,
        timing => timing,
    }
}

/// When frames are held (`hold.*` parameters), and the input frames since
/// the last repeat.
#[derive(Debug, Clone)]
pub(crate) struct FrameHold {
    /// Largest ratio of the last key or high-quality frame's step to the
    /// current one.
    coarser_ratio: f64,
    /// Most input frames from one repeat to the next for the second to be
    /// held.
    recur_frames: u32,
    /// Input frames since the last repeat (`None` before the first).
    since_repeat: Option<u32>,
    /// Buffer fullness below which a held repeat is coded as a refinement
    /// (`hold.refine_fullness`; 0: never).
    refine_fullness: f64,
    /// Whether the last refinement frame still gained (or none was coded
    /// since the last frame that was not a repeat).
    refine_gaining: bool,
    /// Whether the frame being coded is a held repeat coded as a refinement.
    refining: bool,
    /// Whether the last input repeated the one before it too (a still
    /// source, not a repeat source alternating new and repeated frames).
    still_run: bool,
    /// The inter level after the last refinement frame (`None`: none yet).
    refine_level: Option<u32>,
    /// Cheap refinement frames in a row at an unchanged level.
    refine_idle: u32,
    /// What a held frame becomes (`hold.code_skip`).
    held_as: HeldAs,
}

/// What a held frame becomes in the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeldAs {
    /// Nothing is sent.
    Nothing,
    /// A repeat frame (module doc, "Repeat frames").
    Repeat,
}

impl FrameHold {
    /// The hold policy of `config`, or `None` when it holds no frames.
    pub fn new(config: &EncoderConfig) -> Option<Self> {
        let params = HoldParams::from_overrides(&config.params);
        holds_frames(config).then(|| Self {
            coarser_ratio: f64::from(params.refine_octaves).exp2(),
            // The range [0, 64] makes the cast exact.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            recur_frames: params.recur_frames.round() as u32,
            since_repeat: None,
            refine_fullness: f64::from(params.refine_fullness),
            refine_gaining: true,
            refining: false,
            still_run: false,
            refine_level: None,
            refine_idle: 0,
            held_as: if params.code_skip >= 0.5 {
                HeldAs::Repeat
            } else {
                HeldAs::Nothing
            },
        })
    }

    /// Whether a held frame is coded as a repeat frame instead of sending
    /// nothing (module doc, "Repeat frames").
    pub fn emits_repeats(&self) -> bool {
        self.held_as == HeldAs::Repeat
    }

    /// Whether a repeat that [`Self::holds`] is coded instead as a
    /// refinement frame, at the receiver's buffer `fullness` (share of its
    /// capacity; `None` without rate control): module doc, "Spare-budget
    /// refinement". Call once per held repeat, before it is coded or held.
    pub fn refine_instead(&mut self, fullness: Option<f64>) -> bool {
        self.refining = self.still_run
            && self.refine_gaining
            && fullness.is_some_and(|f| f < self.refine_fullness);
        self.refining
    }

    /// Note a coded frame: its bits as a share of an inter budget and rate
    /// control's inter level for it. A frame that is not a refinement
    /// re-arms refinement; [`REFINE_PATIENCE`] cheap refinements in a row at
    /// an unchanged level end it.
    pub fn coded(&mut self, budget_share: f64, level: Option<u32>) {
        if self.refining {
            let finer = match (level, self.refine_level) {
                (Some(now), Some(before)) => now < before,
                _ => true,
            };
            let idle = budget_share < REFINE_DONE_SHARE && !finer;
            self.refine_idle = if idle { self.refine_idle + 1 } else { 0 };
            self.refine_gaining = self.refine_idle < REFINE_PATIENCE;
            self.refine_level = level;
        } else {
            self.refine_gaining = true;
            self.refine_level = None;
            self.refine_idle = 0;
        }
        self.refining = false;
    }

    /// Whether to hold an input frame, given how it repeats the last coded
    /// picture ([`Repeat::of`]): only an exact repeat that recurs (module
    /// doc, "Recurrence"); a repeat whose chroma was not compared counts for
    /// recurrence only. Call once per input frame.
    pub fn holds(&mut self, repeat: Repeat) -> bool {
        let repeated = repeat != Repeat::No;
        let since = self.since_repeat.map(|n| n.saturating_add(1));
        self.since_repeat = if repeated { Some(0) } else { since };
        // A repeat right after a repeat: the source has stopped (a repeat
        // source alternates new and repeated frames).
        self.still_run = repeated && since == Some(1);
        repeat == Repeat::Exact && since.is_some_and(|n| n <= self.recur_frames)
    }

    /// Whether a frame coded now needs its chroma marked: the next input
    /// would be held if it repeats it ([`Self::holds`] after this input's
    /// call).
    #[must_use]
    pub fn next_may_hold(&self) -> bool {
        self.since_repeat
            .is_some_and(|n| n.saturating_add(1) <= self.recur_frames)
    }

    /// Whether the luma of the frame with pre-analysis `next` repeats the
    /// last coded frame's, whose pre-analysis is `last` (the chroma is
    /// [`Repeat::of`]'s). `steps` are the current inter level's quantizer
    /// step and the last key or high-quality frame's (sample units).
    pub fn luma_repeats(&self, next: &PreAnalysis, last: &PreAnalysis, steps: (f64, f64)) -> bool {
        let rows = 0..next.rows();
        self.may_repeat(steps) && Self::rows_repeat(next, last, rows)
    }

    /// [`Self::repeats`]' test of the quantizer steps alone: a last frame
    /// much coarser than the current level is refined, never held.
    #[must_use]
    pub fn may_repeat(&self, (step, last_step): (f64, f64)) -> bool {
        last_step <= step * self.coarser_ratio
    }

    /// [`Self::repeats`]' block test over block rows `rows` of `next`
    /// against the last coded frame's pre-analysis: equal block statistics
    /// and equal row marks (module doc, "Decision"). Frame hold reads the
    /// pre-analysis as it is measured and stops at the first changed block
    /// (`Analyzer::pre_analyze_next_while`).
    pub fn rows_repeat(next: &PreAnalysis, last: &PreAnalysis, rows: Range<usize>) -> bool {
        // A picture of another shape repeats nothing, even one of the same
        // area.
        let shape = |pre: &PreAnalysis| (pre.cols(), pre.rows());
        shape(last) == shape(next)
            && next
                .row_moments(rows.clone())
                .zip(last.row_moments(rows.clone()))
                .all(|(ours, theirs)| ours == theirs)
            && next
                .row_marks
                .as_ref()
                .zip(last.row_marks.as_ref())
                .is_some_and(|(ours, theirs)| ours.equal_over(theirs, rows))
    }
}

/// How an input repeats the last coded frame (module doc, "Decision").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Repeat {
    /// It differs.
    No,
    /// Its luma repeats; its chroma was not compared (the last coded frame
    /// has no chroma mark).
    LumaOnly,
    /// Luma and chroma repeat: showing the last coded frame instead would
    /// not change the picture.
    Exact,
}

impl Repeat {
    /// How the input with pre-analysis `next`, whose luma repeats
    /// (`luma`), repeats the last coded frame (pre-analysis `last`): its
    /// chroma mark against that frame's.
    #[must_use]
    pub fn of(luma: bool, next: Option<&PreAnalysis>, last: Option<&PreAnalysis>) -> Self {
        let marks = next.zip(last).map(|(n, l)| (n.chroma_mark, l.chroma_mark));
        match marks {
            _ if !luma => Self::No,
            Some((Some(ours), Some(theirs))) if ours == theirs => Self::Exact,
            Some((Some(_), Some(_))) => Self::No,
            _ => Self::LumaOnly,
        }
    }
}

/// Frame hold's decision on the begun input `frame`, whose luma repeats the
/// last coded frame's (`luma`, from `analyzer`'s pre-analysis of it), with
/// the receiver's buffer at `fullness` (`None` without rate control):
/// whether it is held. Marks its chroma where this decision or the next
/// reads the mark (module doc, "Decision").
pub(crate) fn decide(
    hold: &mut FrameHold,
    analyzer: &mut Analyzer,
    frame: RawFrame<'_>,
    luma: bool,
    fullness: Option<f64>,
) -> bool {
    let mark = || chroma_mark(frame.stored_chroma());
    if luma {
        analyzer.set_next_chroma_mark(mark());
    }
    let last = analyzer.analysis().map(FrameAnalysis::pre);
    let repeat = Repeat::of(luma, analyzer.next_pre(), last);
    let held = hold.holds(repeat) && !hold.refine_instead(fullness);
    if !held && !luma && hold.next_may_hold() {
        analyzer.set_next_chroma_mark(mark());
    }
    held
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Codec, FrameRate, StreamSignal};
    use crate::params::ParamOverrides;
    use nc_analysis::grid::Grid;
    use nc_analysis::preanalysis::BlockStats;
    use nc_analysis::row_marks::RowMarks;

    fn config(timing: TimingSignal) -> EncoderConfig {
        EncoderConfig {
            codec: Codec::H264,
            width: 64,
            height: 64,
            frame_rate: FrameRate { num: 30, den: 1 },
            quantizer: 30,
            intra_period: 30,
            temporal_layers: 1,
            block_log2: 4,
            key_qp_offset: None,
            signal: StreamSignal {
                timing,
                ..StreamSignal::default()
            },
            params: ParamOverrides::default(),
        }
    }

    fn policy() -> FrameHold {
        FrameHold::new(&config(TimingSignal::Nominal)).unwrap()
    }

    /// The chroma mark of the tests' frames.
    const CHROMA: u64 = 3;

    /// A one-row pre-analysis of blocks with these SADs and sums.
    fn pre(blocks: &[(u16, u16)]) -> PreAnalysis {
        let cells = blocks
            .iter()
            .map(|&(sad, sum)| BlockStats::new(sum, 0, Some(sad), false))
            .collect();
        PreAnalysis::from_blocks(Grid::from_cells(blocks.len(), 1, cells), 0.)
    }

    #[test]
    fn a_constant_rate_stream_holds_nothing() {
        assert!(holds_frames(&config(TimingSignal::Variable)));
        assert!(!holds_frames(&config(TimingSignal::Constant)));
        let mut off = config(TimingSignal::Nominal);
        off.params = ParamOverrides::default().coding_every_frame();
        assert!(!holds_frames(&off));
    }

    #[test]
    fn nominal_timing_is_constant_unless_frames_are_held() {
        let mut off = config(TimingSignal::Nominal);
        off.params = ParamOverrides::default().coding_every_frame();
        assert_eq!(signalled_timing(&off), TimingSignal::Constant);
        let mut on = config(TimingSignal::Nominal);
        on.params.set("hold.enable", 1.0);
        assert_eq!(signalled_timing(&on), TimingSignal::Variable);
        on.signal.timing = TimingSignal::Constant;
        assert_eq!(signalled_timing(&on), TimingSignal::Constant);
    }

    #[test]
    fn only_exact_repeats_hold() {
        let marked = |blocks: &[(u16, u16)], mark: Option<u64>| {
            let mut pre = pre(blocks);
            pre.row_marks = mark.map(|mark| RowMarks::new(vec![mark]));
            pre.chroma_mark = Some(CHROMA);
            pre
        };
        let last = marked(&[(0, 100), (0, 200)], Some(7));
        let other = |next: &PreAnalysis| policy().luma_repeats(next, &last, (16., 16.));
        assert!(other(&marked(&[(500, 100), (500, 200)], Some(7))));
        assert!(!other(&marked(&[(0, 100), (0, 201)], Some(7))));
        // Equal statistics with different samples (a permutation within
        // each block) are not a repeat.
        assert!(!other(&marked(&[(500, 100), (500, 200)], Some(8))));
        // Nor is a frame whose rows were not marked.
        assert!(!other(&marked(&[(500, 100), (500, 200)], None)));
    }

    #[test]
    fn a_luma_repeat_holds_only_with_the_same_chroma() {
        let chroma = |mark| {
            let mut pre = pre(&[(0, 100)]);
            pre.chroma_mark = mark;
            pre
        };
        let (last, same, other) = (chroma(Some(CHROMA)), chroma(Some(CHROMA)), chroma(Some(4)));
        let of =
            |luma, next: &PreAnalysis, last: &PreAnalysis| Repeat::of(luma, Some(next), Some(last));
        assert_eq!(of(true, &same, &last), Repeat::Exact);
        assert_eq!(of(true, &other, &last), Repeat::No);
        assert_eq!(of(false, &same, &last), Repeat::No);
        // A last coded frame without a mark: the chroma is not compared.
        assert_eq!(of(true, &same, &chroma(None)), Repeat::LumaOnly);
        // Such a repeat counts for recurrence, never holds, and asks for
        // the coded frame's mark.
        let mut hold = policy();
        assert!(!hold.next_may_hold());
        assert!(!hold.holds(Repeat::LumaOnly));
        assert!(hold.next_may_hold());
        assert!(!hold.holds(Repeat::LumaOnly));
        assert!(hold.holds(Repeat::Exact));
    }

    #[test]
    fn only_recurring_repeats_hold() {
        let mut hold = policy();
        // An isolated repeat (a duplicated first frame) is coded.
        assert!(!hold.holds(Repeat::Exact));
        for _ in 0..8 {
            assert!(!hold.holds(Repeat::No));
        }
        assert!(!hold.holds(Repeat::Exact));
        // A repeat within `recur_frames` inputs of the last one is held.
        for _ in 0..7 {
            assert!(!hold.holds(Repeat::No));
        }
        assert!(hold.holds(Repeat::Exact));
        assert!(!hold.holds(Repeat::No));
        assert!(hold.holds(Repeat::Exact));
    }

    #[test]
    fn spare_budget_refinement_codes_repeats_until_they_stop_gaining() {
        assert!(!policy().refine_instead(Some(0.)), "off by default");
        let mut on = config(TimingSignal::Nominal);
        on.params.set("hold.refine_fullness", 0.5);
        let mut hold = FrameHold::new(&on).unwrap();
        // A repeat source (every other input) keeps its holds.
        hold.holds(Repeat::Exact);
        hold.holds(Repeat::No);
        assert!(hold.holds(Repeat::Exact));
        assert!(!hold.refine_instead(Some(0.2)), "a repeat source is held");
        // A still source: a repeat of a repeat.
        assert!(hold.holds(Repeat::Exact));
        assert!(!hold.refine_instead(Some(0.5)), "the buffer has no room");
        assert!(
            !hold.refine_instead(None),
            "fixed QP has no budget to spend"
        );
        assert!(hold.refine_instead(Some(0.2)));
        hold.coded(0.05, Some(40));
        assert!(
            hold.refine_instead(Some(0.2)),
            "the first refinement starts a run"
        );
        hold.coded(0.05, Some(38));
        assert!(
            hold.refine_instead(Some(0.2)),
            "cheap, but the level got finer"
        );
        hold.coded(0.4, Some(38));
        assert!(hold.refine_instead(Some(0.2)), "still spending");
        for _ in 1..REFINE_PATIENCE {
            hold.coded(0.05, Some(38));
            assert!(
                hold.refine_instead(Some(0.2)),
                "patient while cheap at one level"
            );
        }
        hold.coded(0.05, Some(38));
        assert!(
            !hold.refine_instead(Some(0.2)),
            "cheap at an unchanged level: done"
        );
        hold.coded(0.05, Some(38));
        assert!(hold.refine_instead(Some(0.2)), "a coded change re-arms it");
    }

    #[test]
    fn a_much_coarser_last_frame_is_coded_to_be_refined() {
        let mut same = pre(&[(0, 100)]);
        same.row_marks = Some(RowMarks::new(vec![7]));
        same.chroma_mark = Some(CHROMA);
        assert!(policy().luma_repeats(&same, &same, (10., 20.)));
        assert!(!policy().luma_repeats(&same, &same, (10., 20.5)));
    }
}
