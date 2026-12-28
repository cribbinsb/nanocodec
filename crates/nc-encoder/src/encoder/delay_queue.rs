//! The input queue of a stream with a frame of delay (`crate::delay`): which
//! input waits, what is coded when the next one arrives, and the calls a
//! caller makes for it.
//!
//! An input that arrives with none waiting is copied and waits, unless it is
//! a key or repeats the picture shown. When the next one arrives, the pattern
//! of the mini-GOP decides (`structure.rs`; at a mini-GOP start it is chosen
//! first): where it codes an anchor next, the new input is coded at once and
//! the waiting one after it; where it codes in order, the waiting one is coded
//! and the new one waits. A key cuts a B pattern's mini-GOP, and so does an
//! input that repeats the waiting one: the waiting input is coded in order and
//! the new one right after it, so no picture is coded across a key or beside
//! its own repeat (`crate::delay`, "Repeats").
//!
//! A new stream size (`Encoder::set_resolution`) asked for while an input waits
//! takes effect behind it: that input is coded at its own size, on the next
//! one's arrival as ever, and the next one, a key, at the new size.
//!
//! Frame hold tests every input once, against the picture coded before it: on
//! its arrival when none waits, else once the waiting one is coded. Whether an
//! input repeats the waiting one is asked of the two inputs themselves
//! (`FrameHold::source_repeats`).

use super::EncodedFrame;
use super::Encoder;
use super::SpatialSession;
use super::staging::copy_raw;
use crate::backend::CodecBackend;
use crate::config::{ConfigError, EncoderConfig};
use crate::delay::delays_output;
use crate::hold::Repeat;
use crate::ltr::LongTermReference;
use crate::rate_control::ForcedQuantizer;
use crate::rate_control::api::{CodingPlace, HoldVerdict, Restart, TemporalPattern};
use crate::refresh::RefreshSweep;
use crate::structure::TemporalStructure;
use crate::timeline::FrameTime;
use nc_common::{FrameSource, Picture, RawFrame};

/// How an input is coded.
#[derive(Debug, Clone, Copy)]
pub(super) struct Turn {
    pub place: CodingPlace,
    /// Whether frame hold holds it, where it was tested before its turn
    /// (`None`: it is tested when it is coded).
    pub held: Option<bool>,
    /// Whether the pattern of the mini-GOP it starts was chosen before its
    /// turn.
    pub planned: bool,
}

impl Turn {
    /// In order, as every input of a stream coded without delay.
    pub const IN_ORDER: Self = Self {
        place: CodingPlace::InOrder,
        held: None,
        planned: false,
    };

    /// In order, an input known not to be held, whose pattern was chosen
    /// before if `planned`.
    const fn waited(planned: bool) -> Self {
        Self {
            place: CodingPlace::InOrder,
            held: Some(false),
            planned,
        }
    }

    /// At `place` of a B pattern.
    const fn reordered(place: CodingPlace) -> Self {
        Self {
            place,
            held: Some(false),
            planned: true,
        }
    }
}

/// The copied input and what it waits for.
#[derive(Debug, Clone, Copy)]
enum Waiting {
    /// The next input.
    Next(FrameTime),
    /// Its coding, now due.
    Due(FrameTime, Turn),
}

/// The one input held back.
#[derive(Debug, Default)]
pub(super) struct DelayQueue {
    /// Whether the stream has a frame of delay.
    is_on: bool,
    /// The buffer inputs wait in; `None` in a stream without delay, and while
    /// the input in it is coded.
    buffer: Option<Picture>,
    waiting: Option<Waiting>,
    /// What was set for the waiting input alone.
    oracles: InputOracles,
    /// The buffer of a new stream size, which inputs have from the next one on.
    resized: Option<Picture>,
    /// What was asked for while an input's coding was due: it is for the inputs
    /// after that one, and is applied once it is coded.
    after_due: AfterDue,
}

/// Calls kept until the due input is coded, whose turn was decided before them.
#[derive(Debug, Default)]
struct AfterDue {
    /// [`Encoder::set_key_interval`].
    key_interval: Option<u32>,
    /// [`Encoder::request_keyframe`].
    keyframe: bool,
}

/// What a caller sets for the next input, which may be coded after the one that
/// follows it (`Encoder::force_next_quantizer`, `Encoder::set_next_key_offsets`).
#[derive(Debug, Default)]
struct InputOracles {
    quantizer: Option<ForcedQuantizer>,
    key_offsets: Option<Vec<f64>>,
}

impl DelayQueue {
    /// The queue `config` asks for.
    pub(super) fn new(config: &EncoderConfig) -> Result<Self, ConfigError> {
        if !delays_output(&config.params) {
            return Ok(Self::default());
        }
        Ok(Self {
            is_on: true,
            buffer: Some(input_buffer(config.width, config.height)?),
            ..Self::default()
        })
    }

    /// Whether the stream has a frame of delay.
    pub(super) fn is_on(&self) -> bool {
        self.is_on
    }

    /// Whether an input waits, for the next one or for its coding.
    pub(super) fn holds_input(&self) -> bool {
        self.waiting.is_some()
    }

    /// Keep a new key interval for the inputs after one whose coding is due;
    /// `false` where none is, and it can change now.
    pub(super) fn keep_key_interval(&mut self, frames: u32) -> bool {
        let due = matches!(self.waiting, Some(Waiting::Due(..)));
        if due {
            self.after_due.key_interval = Some(frames);
        }
        due
    }

    /// Keep a requested key for the input after one due to be coded in order (a
    /// key, or a repeat), which would take it; `false` where none is. The picture
    /// between two anchors never takes one (`Encoder::frame_type`).
    pub(super) fn keep_keyframe(&mut self) -> bool {
        let due = matches!(
            self.waiting,
            Some(Waiting::Due(_, turn)) if turn.place == CodingPlace::InOrder
        );
        self.after_due.keyframe |= due;
        due
    }

    /// The inputs after the waiting one are `width` x `height`.
    pub(super) fn resize_after_waiting(
        &mut self,
        width: usize,
        height: usize,
    ) -> Result<(), ConfigError> {
        let kept = self.buffer.as_ref().map(size_of) == Some((width, height));
        self.resized = if kept {
            None
        } else {
            Some(input_buffer(width, height)?)
        };
        Ok(())
    }
}

/// A buffer an input of `width` x `height` waits in.
fn input_buffer(width: usize, height: usize) -> Result<Picture, ConfigError> {
    Picture::new(width, height, 0).map_err(|_| {
        ConfigError::Unsupported("structure.delay_frames: no buffer of the stream size")
    })
}

/// The size of `picture`.
fn size_of(picture: &Picture) -> (usize, usize) {
    (picture.width(), picture.height())
}

impl<B: CodecBackend> Encoder<B> {
    /// Encode the next input of a stream with a frame of delay
    /// (`structure.delay_frames`), captured at `timestamp_us` if known.
    /// `None`: the input was copied and waits for the next one. A picture
    /// leaves at most one input after its own. After every
    /// call [`Encoder::encode_waiting`] codes the input whose turn it then
    /// is, if any, and after the last [`Encoder::finish_delayed`] the one
    /// still waiting. Units go out in the order they are returned;
    /// [`super::FrameMetadata::index`] gives display order, and
    /// [`super::FrameMetadata::input`] the input. A stream without delay
    /// returns every input at once, as [`Encoder::encode_raw`] does,
    /// which a stream with one refuses.
    ///
    /// **Keys.** A key asked for ([`Encoder::request_keyframe`]) is the first
    /// input given after the call, whether another waits or is due then, and it
    /// is returned by the [`Encoder::encode_waiting`] after its own call (by
    /// this one if none waited): it is never held back for a next input. A
    /// scheduled key likewise is the input at its deadline. The input that
    /// waited is coded before it, in order. So a key is always a place to begin:
    /// every picture returned before it is shown before it, and none returned
    /// after it refers to one before it. ([`Encoder::report_loss`] asks for a
    /// repair instead, by the next picture that can be one: `crate::delay`,
    /// "Losses".)
    ///
    /// # Errors
    ///
    /// [`nc_common::Error::InvalidDimensions`] if the frame's planes do not
    /// have the configured size, [`nc_common::Error::OutOfOrder`] while
    /// [`Encoder::encode_waiting`] has a picture to return; nothing is
    /// encoded then.
    pub fn encode_delayed(
        &mut self,
        frame: &RawFrame<'_>,
        timestamp_us: Option<i64>,
    ) -> Result<Option<EncodedFrame>, nc_common::Error> {
        let (width, height) = self.input_size();
        frame.check(width, height)?;
        if !self.delay.is_on() {
            return Ok(Some(self.encode_frame(*frame, timestamp_us)));
        }
        let before = match self.delay.waiting {
            None => None,
            Some(Waiting::Next(before)) => Some(before),
            Some(Waiting::Due(..)) => {
                return Err(nc_common::Error::OutOfOrder(
                    "encode_waiting is called after every input",
                ));
            }
        };
        self.delay.waiting = None;
        if before.is_none() && self.delay.resized.take().is_some() {
            self.switch_resolution((width, height));
        }
        let time = self.date_input(timestamp_us);
        self.frame_time = time;
        // The first input of a new size is a key.
        let resized = self.delay.resized.is_some();
        let key =
            resized || self.force_keyframe || !self.backend.supports_inter() || self.periodic_key();
        if !key {
            self.consider_arrivals(frame, before.is_some());
        }
        Ok(match before {
            None if key || self.repairs_loss() || self.cuts_at(self.next_index) => {
                Some(self.encode_timed(*frame, time, Turn::IN_ORDER))
            }
            None => self.encode_repeat_or_wait(frame, time),
            Some(before) => Some(self.encode_beside_waiting(frame, (before, time), key)),
        })
    }

    /// Decide whether the input that waits, if one does, or else `frame` after it is an
    /// anchor (`anchor_choice.rs`), before a pattern is chosen for the two.
    fn consider_arrivals(&mut self, frame: &RawFrame<'_>, waits: bool) {
        let mut index = self.next_index;
        if waits && let Some(waiting) = self.delay.buffer.take() {
            self.consider_arrival(RawFrame::from_picture(&waiting), index);
            self.delay.buffer = Some(waiting);
            index += 1;
        }
        self.consider_arrival(*frame, index);
    }

    /// [`Self::consider_anchor`] at the size the stream is coded at.
    fn consider_arrival(&mut self, given: RawFrame<'_>, index: u64) {
        if self.scaler.is_none() {
            self.consider_anchor(given, index);
            return;
        }
        self.scale_source(given);
        if let Some(scaled) = self.layer.input.take() {
            self.consider_anchor(RawFrame::from_picture(&scaled), index);
            self.layer.input = Some(scaled);
        }
    }

    /// The size the next input has: the stream's, or the one it is about to
    /// change to ([`Encoder::set_resolution`]).
    #[must_use]
    pub fn input_size(&self) -> (usize, usize) {
        let next = self.delay.resized.as_ref().or(self.delay.buffer.as_ref());
        next.map_or((self.config.width, self.config.height), size_of)
    }

    /// The input `frame` arrives, no key, with none waiting: code it if it
    /// repeats the picture shown, else let it wait.
    fn encode_repeat_or_wait(
        &mut self,
        frame: &RawFrame<'_>,
        time: FrameTime,
    ) -> Option<EncodedFrame> {
        if self.spatial.is_some() {
            let turn = self.spatial_repeat_turn(*frame);
            if turn.is_none() {
                self.wait(frame, Waiting::Next(time));
            }
            return turn.map(|turn| self.encode_spatial_tu(*frame, time, turn));
        }
        let repeat = self.on_input(*frame, |encoder, source| {
            let turn = encoder.repeat_turn(source)?;
            Some(encoder.encode_input(*frame, source, time, turn))
        });
        match &repeat {
            Some(coded) => self.adapt_coded_resolution(&coded.metadata),
            None => self.wait(frame, Waiting::Next(time)),
        }
        repeat
    }

    /// The input `frame` arrives (a `key` or not) while another waits, captured
    /// at the two times: code the one whose turn it is.
    fn encode_beside_waiting(
        &mut self,
        frame: &RawFrame<'_>,
        (before, time): (FrameTime, FrameTime),
        key: bool,
    ) -> EncodedFrame {
        if key || self.repeats_waiting(frame) {
            // A requested key is this input's, not the waiting one's.
            let forced = std::mem::take(&mut self.force_keyframe);
            let coded = self.encode_buffer(before, Turn::waited(false));
            self.force_keyframe = forced;
            self.wait(frame, Waiting::Due(time, Turn::IN_ORDER));
            return coded;
        }
        let pairs = |spatial: &SpatialSession| spatial.structure.pairs_next();
        let pairs = self.spatial.as_deref().is_none_or(pairs);
        let recovers = |sweep: &RefreshSweep| sweep.recovers_at(self.next_index);
        let cuts = self.cuts_at(self.next_index) || self.cuts_at(self.next_index + 1);
        if !pairs || cuts || self.repairs_loss() || self.refresh.as_ref().is_some_and(recovers) {
            // The waiting input is the repair (`crate::delay`, "Losses"), or it or
            // the next one is an anchor (`ltr.rs`), or a sweep's recovery point (`refresh.rs`), or its layers and the next's
            // make no pair.
            let coded = self.encode_buffer(before, Turn::waited(false));
            self.wait(frame, Waiting::Next(time));
            return coded;
        }
        self.hold_trace = None;
        if let Some(hold) = self.hold.as_mut() {
            hold.holds(Repeat::No);
        }
        self.plan_mini_gop(before);
        if self.temporal_structure().next_is_anchor() {
            let anchor = self.encode_timed(*frame, time, Turn::reordered(CodingPlace::Anchor));
            let turn = Turn::reordered(CodingPlace::Between);
            self.delay.waiting = Some(Waiting::Due(before, turn));
            anchor
        } else {
            let coded = self.encode_buffer(before, Turn::waited(true));
            self.wait(frame, Waiting::Next(time));
            coded
        }
    }

    /// Whether the next picture that can be one repairs a reported loss, in a
    /// stream with a long-term reference, or a lost enhancement layer.
    fn repairs_loss(&self) -> bool {
        let layer_repair =
            |spatial: &SpatialSession| spatial.structure.enhancement_repair_pending();
        self.spatial.as_deref().is_some_and(layer_repair)
            || self
                .ltr
                .as_ref()
                .is_some_and(LongTermReference::recovery_pending)
    }

    /// Whether anchors (`ltr.rs`) have picture `index` coded in order.
    fn cuts_at(&self, index: u64) -> bool {
        self.ltr.as_ref().is_some_and(|ltr| ltr.cuts_at(index))
    }

    /// Where the waiting input, captured at `time`, starts a mini-GOP: choose
    /// the mini-GOP's pattern, which says what is coded first.
    fn plan_mini_gop(&mut self, time: FrameTime) {
        self.frame_time = time;
        if let Some(spatial) = self.spatial.as_mut() {
            // Asked as for a unit in order: the pattern decides whether it is.
            spatial.structure.start_unit(CodingPlace::InOrder);
            self.plan_spatial_structure(false);
            return;
        }
        let key_horizon = self.key_horizon(false);
        self.plan_plugged_structure(self.next_index, Restart::Continue, key_horizon);
    }

    /// The structure whose mini-GOPs the stream codes: every spatial layer follows
    /// the base layer's.
    fn temporal_structure(&self) -> &TemporalStructure {
        self.spatial
            .as_ref()
            .map_or(&self.structure, |spatial| spatial.structure.base())
    }

    /// [`Self::repeat_turn`] of an input of a spatial stream, `frame`.
    fn spatial_repeat_turn(&mut self, frame: RawFrame<'_>) -> Option<Turn> {
        self.downscale_lower_sources(frame);
        let spatial = self.spatial.as_mut().expect("a spatial stream");
        spatial.structure.start_unit(CodingPlace::InOrder);
        let verdict = self.spatial_hold_verdict(false, frame);
        matches!(verdict, HoldVerdict::Held | HoldVerdict::Refinement).then_some(Turn {
            held: Some(verdict == HoldVerdict::Held),
            ..Turn::IN_ORDER
        })
    }

    /// How the arriving input `source` is coded at once, in order, if it
    /// repeats the picture shown: frame hold would hold it, or refine it.
    fn repeat_turn(&mut self, source: &mut FrameSource<'_>) -> Option<Turn> {
        // The test measures against the picture it would be coded from.
        self.structure.set_in_order(true);
        let held = self.hold_due(source);
        let refines = self
            .hold_trace
            .is_some_and(|trace| trace.verdict == HoldVerdict::Refinement);
        (held || refines).then_some(Turn {
            held: Some(held),
            ..Turn::IN_ORDER
        })
    }

    /// Whether the arriving input `frame` repeats the waiting one.
    fn repeats_waiting(&self, frame: &RawFrame<'_>) -> bool {
        let step = self.reuse_sample_step();
        self.hold
            .as_ref()
            .zip(self.delay.buffer.as_ref())
            .is_some_and(|(hold, waiting)| hold.source_repeats(&self.dsp, *frame, waiting, step))
    }

    /// At a mini-GOP start of a stream with a frame of delay (`started`, its
    /// pattern): put its first shown picture, `first` in the active layer's count, on
    /// the place of the QP cadence its pattern starts at, whatever pictures came
    /// before it. A pattern coded in order
    /// starts with its T0 picture, on a multiple of its period; a B pattern
    /// with a picture between, one after it, so that the anchors take the finer
    /// places. The count is moved back, by the places returned; a picture that
    /// cuts a B pattern keeps its place, as in a flat stream.
    pub(super) fn align_cadence(&mut self, started: Option<TemporalPattern>, first: u64) -> u64 {
        let place = first.saturating_sub(self.layer.cadence_origin);
        let passed = started.map_or(0, |pattern| places_to_pattern_start(pattern, place));
        self.layer.cadence_origin += passed;
        passed
    }

    /// Count the QP cadence from frame `index` on; the places its count moved back,
    /// as [`Encoder::align_cadence`] returns them.
    pub(super) fn restart_cadence(&mut self, index: u64) -> u64 {
        let passed = index.saturating_sub(self.layer.cadence_origin);
        self.layer.cadence_origin = index;
        passed
    }

    /// Code the waiting input whose turn has come, if one's has
    /// ([`Encoder::encode_delayed`]).
    pub fn encode_waiting(&mut self) -> Option<EncodedFrame> {
        let Some(Waiting::Due(time, turn)) = self.delay.waiting else {
            return None;
        };
        self.delay.waiting = None;
        self.adopt_waiting_size();
        let coded = self.encode_buffer(time, turn);
        let asked = std::mem::take(&mut self.delay.after_due);
        self.force_keyframe |= asked.keyframe;
        if let Some(frames) = asked.key_interval {
            self.change_key_interval(frames);
        }
        Some(coded)
    }

    /// Switch the stream to the size of the input whose turn has come, where that
    /// is a new one.
    fn adopt_waiting_size(&mut self) {
        let waiting = self.delay.buffer.as_ref().expect("a stream with delay");
        let size = size_of(waiting);
        if size != (self.config.width, self.config.height) {
            let queue = std::mem::take(&mut self.delay);
            self.switch_resolution(size);
            self.delay = queue;
        }
    }

    /// After the last input: code the one still waiting for a next one, in
    /// order ([`Encoder::encode_delayed`]), or one whose turn has come as
    /// [`Encoder::encode_waiting`] does.
    pub fn finish_delayed(&mut self) -> Option<EncodedFrame> {
        let Some(Waiting::Next(time)) = self.delay.waiting else {
            return self.encode_waiting();
        };
        self.delay.waiting = None;
        Some(self.encode_buffer(time, Turn::waited(false)))
    }

    /// Copy `frame` to wait for `what`.
    fn wait(&mut self, frame: &RawFrame<'_>, what: Waiting) {
        if let Some(resized) = self.delay.resized.take() {
            self.delay.buffer = Some(resized);
        }
        let buffer = self.delay.buffer.as_mut().expect("a stream with delay");
        copy_raw(&self.dsp, frame, buffer);
        self.delay.waiting = Some(what);
        self.delay.oracles = self.exchange_oracles(InputOracles::default());
    }

    /// Code the copied input, captured at `time`, as `turn` says.
    fn encode_buffer(&mut self, time: FrameTime, turn: Turn) -> EncodedFrame {
        self.hold_trace = None;
        let buffer = self.delay.buffer.take().expect("a stream with delay");
        let own = std::mem::take(&mut self.delay.oracles);
        let arriving = self.exchange_oracles(own);
        let coded = self.encode_timed(RawFrame::from_picture(&buffer), time, turn);
        self.exchange_oracles(arriving);
        self.delay.buffer = Some(buffer);
        coded
    }

    /// Set `oracles` for the picture coded next; those set before.
    fn exchange_oracles(&mut self, oracles: InputOracles) -> InputOracles {
        InputOracles {
            quantizer: std::mem::replace(&mut self.forced_quantizer, oracles.quantizer),
            key_offsets: std::mem::replace(&mut self.key_offsets, oracles.key_offsets),
        }
    }

    /// The display index of the picture being started at `place`, and the
    /// structure told whether it is coded in order.
    pub(super) fn take_index(&mut self, place: CodingPlace) -> u64 {
        self.structure.set_in_order(place == CodingPlace::InOrder);
        let next = self.next_index;
        match place {
            CodingPlace::InOrder => {
                self.next_index += 1;
                next
            }
            // The waiting input keeps the next index.
            CodingPlace::Anchor => next + 1,
            CodingPlace::Between => {
                self.next_index += 2;
                next
            }
        }
    }
}

/// Places the cadence count of a mini-GOP of `pattern` whose first shown
/// picture is on `place` moves back to start where the pattern does; 0 where that
/// would be the key's own place.
fn places_to_pattern_start(pattern: TemporalPattern, place: u64) -> u64 {
    let passed = place.saturating_sub(pattern.first_cadence_place()) % u64::from(pattern.period());
    if passed < place { passed } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_pattern_starts_on_its_place_of_the_cadence() {
        for pattern in TemporalPattern::ALL {
            for place in 1..40 {
                let to = place - places_to_pattern_start(pattern, place);
                assert!(to >= 1, "{pattern:?} {place}");
                let start = u64::from(pattern.reorders());
                let period = u64::from(pattern.period());
                assert!(
                    to % period == start % period || (start == 0 && place < period),
                    "{pattern:?} {place} -> {to}"
                );
            }
        }
    }
}
