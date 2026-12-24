//! The pictures of an encode in coding order: one per input in most
//! streams, and with `structure.delay_frames` fewer or two, as inputs
//! wait for the next one. The writers that need
//! display order (reconstructions, squared errors) get it back from
//! [`DisplayOrder`].

use nc_common::{DisplayTurn, Picture, PlaneIndex};
use nc_encoder::{CodecBackend, EncodedFrame, Encoder};

use crate::EncodeArgs;
use crate::frame_timestamp;
use crate::input::FrameReader;
use crate::mid_stream::PendingChanges;
use crate::set_input_oracles;

/// One picture the encoder produced (or decided not to code).
pub(crate) struct CodedPicture {
    /// The input frame it codes.
    pub(crate) index: u32,
    /// That input's capture time, when timed.
    pub(crate) timestamp: Option<i64>,
    pub(crate) frame: EncodedFrame,
}

/// Feeds the inputs and returns the pictures.
pub(crate) struct CodingOrder<'a> {
    args: &'a EncodeArgs,
    changes: PendingChanges<'a>,
    /// Inputs given so far.
    given: u32,
    delayed: bool,
}

impl<'a> CodingOrder<'a> {
    /// The pictures of the stream `args` describe.
    pub(crate) fn new<B: CodecBackend>(args: &'a EncodeArgs, encoder: &Encoder<B>) -> Self {
        Self {
            args,
            changes: PendingChanges::new(args),
            given: 0,
            delayed: nc_encoder::delays_output(&encoder.config().params),
        }
    }

    /// The next picture in coding order, or `None` after the last.
    pub(crate) fn next<B: CodecBackend>(
        &mut self,
        encoder: &mut Encoder<B>,
        input: &mut FrameReader,
    ) -> Result<Option<CodedPicture>, String> {
        if let Some(frame) = encoder.encode_waiting() {
            return self.picture(frame).map(Some);
        }
        while self.given < self.args.frames {
            let index = self.given;
            self.changes.apply(index, encoder)?;
            set_input_oracles(self.args, index, encoder)?;
            let timestamp = frame_timestamp(self.args.timestamps.as_deref(), index)?;
            let ended = || format!("input ended after {index} frames");
            self.given += 1;
            if !self.delayed {
                let frame = input.encode_next(encoder, timestamp)?.ok_or_else(ended)?;
                return Ok(Some(CodedPicture {
                    index,
                    timestamp,
                    frame,
                }));
            }
            let mut coded = None;
            if !input.encode_next_delayed(encoder, timestamp, &mut coded)? {
                return Err(ended());
            }
            if let Some(frame) = coded {
                return self.picture(frame).map(Some);
            }
        }
        encoder
            .finish_delayed()
            .map(|frame| self.picture(frame))
            .transpose()
    }

    /// `frame` of a stream with a frame of delay.
    fn picture(&self, frame: EncodedFrame) -> Result<CodedPicture, String> {
        let index = u32::try_from(frame.metadata.input).map_err(|_| "too many frames")?;
        Ok(CodedPicture {
            index,
            timestamp: frame_timestamp(self.args.timestamps.as_deref(), index)?,
            frame,
        })
    }
}

/// Puts reconstructions back in display order ([`DisplayTurn`], as the decoders
/// do): one coded early waits, copied,
/// for the input shown before it, and the picture shown last is kept for an
/// input that is not coded. The two copies' buffers are kept, and the picture
/// between two anchors, which the later anchor follows at once, is not copied.
pub(crate) struct DisplayOrder {
    /// Whose turn it is, by input frame.
    turn: DisplayTurn,
    /// The input whose turn comes early, and whether its picture waits in
    /// `early`; else it is lost.
    waiting: Option<(u32, bool)>,
    early: Option<Picture>,
    shown: Option<Picture>,
}

/// Inputs a frame of delay codes before one shown earlier.
const REORDERED: usize = 1;

impl Default for DisplayOrder {
    fn default() -> Self {
        let mut turn = DisplayTurn::default();
        // The first input is a key, shown first.
        turn.start_sequence(true);
        Self {
            turn,
            waiting: None,
            early: None,
            shown: None,
        }
    }
}

impl DisplayOrder {
    /// `picture`, of input `index`, was coded: call `show` for every picture
    /// whose turn it now is, with whether it is one coded for that input or the
    /// one before it again.
    pub(crate) fn coded(
        &mut self,
        index: u32,
        picture: &Picture,
        mut show: impl FnMut(u32, &Picture, bool) -> Result<(), String>,
    ) -> Result<(), String> {
        if !self.is_next(index) {
            keep(&mut self.early, picture);
            self.waiting = Some((index, true));
            return Ok(());
        }
        show(index, picture, true)?;
        if self.waiting != Some((index + 1, true)) {
            keep(&mut self.shown, picture);
        }
        self.pass(index, show)
    }

    /// Input `index` was held or dropped, or its picture lost: `show` the picture
    /// shown before it again, in its turn. Before the first picture (a lost key)
    /// nothing is shown.
    pub(crate) fn not_coded(
        &mut self,
        index: u32,
        mut show: impl FnMut(u32, &Picture, bool) -> Result<(), String>,
    ) -> Result<(), String> {
        if !self.is_next(index) {
            self.waiting = Some((index, false));
            return Ok(());
        }
        if let Some(shown) = &self.shown {
            show(index, shown, false)?;
        }
        self.pass(index, show)
    }

    /// What stands in for input `index` decodes as the picture that waits
    /// (`CodecBackend::STAND_IN_REPEATS_ANCHOR`): `show` that one, now and in its own turn.
    pub(crate) fn repeated_early(
        &mut self,
        index: u32,
        mut show: impl FnMut(u32, &Picture, bool) -> Result<(), String>,
    ) -> Result<(), String> {
        debug_assert!(self.is_next(index), "an input is left out in its turn");
        let early = self.early.as_ref().ok_or("no picture waits")?;
        show(index, early, true)?;
        self.pass(index, show)
    }

    fn is_next(&self, index: u32) -> bool {
        self.turn.is_next(index.into(), REORDERED)
    }

    /// Input `index` has been shown: `show` the picture coded early if it is
    /// now its turn.
    fn pass(
        &mut self,
        index: u32,
        mut show: impl FnMut(u32, &Picture, bool) -> Result<(), String>,
    ) -> Result<(), String> {
        self.turn.shown(index.into());
        let Some((index, coded)) = self.waiting.filter(|&(index, _)| self.is_next(index)) else {
            return Ok(());
        };
        self.waiting = None;
        if coded {
            std::mem::swap(&mut self.early, &mut self.shown);
        }
        if let Some(shown) = &self.shown {
            show(index, shown, coded)?;
        }
        self.turn.shown(index.into());
        Ok(())
    }
}

/// Copy `picture`'s samples into `slot`, whose buffer is used again where it has
/// the picture's size.
fn keep(slot: &mut Option<Picture>, picture: &Picture) {
    let size = |of: &Picture| PlaneIndex::ALL.map(|p| (of.plane(p).width(), of.plane(p).height()));
    let Some(kept) = slot.as_mut().filter(|kept| size(kept) == size(picture)) else {
        *slot = Some(picture.clone());
        return;
    };
    for plane in PlaneIndex::ALL {
        let from = picture.plane(plane).view();
        let mut to = kept.plane_mut(plane).view_mut();
        for row in 0..from.height() {
            to.row_mut(row).copy_from_slice(from.row(row));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::DisplayOrder;
    use nc_common::{Picture, PlaneIndex};

    #[test]
    fn pictures_coded_early_are_shown_in_their_turn() {
        let picture = Picture::new(16, 16, 0).unwrap();
        let mut order = DisplayOrder::default();
        let mut shown = Vec::new();
        for index in [0, 2, 1, 4, 3, 5] {
            order
                .coded(index, &picture, |i, _, _| {
                    shown.push(i);
                    Ok(())
                })
                .unwrap();
        }
        assert_eq!(shown, [0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn a_lost_key_only_takes_its_turn() {
        let picture = Picture::new(16, 16, 0).unwrap();
        let mut order = DisplayOrder::default();
        let mut shown = Vec::new();
        let mut show = |index: u32, _: &Picture, coded: bool| {
            shown.push((index, coded));
            Ok(())
        };
        // The key and a pair that needs it are lost; a new key repairs them.
        for lost in [0, 2, 1] {
            order.not_coded(lost, &mut show).unwrap();
        }
        order.coded(3, &picture, &mut show).unwrap();
        order.not_coded(4, &mut show).unwrap();
        assert_eq!(shown, [(3, true), (4, false)]);
    }

    #[test]
    fn a_stand_in_that_decodes_as_a_picture_shows_the_waiting_one_twice() {
        let mut order = DisplayOrder::default();
        let mut shown = Vec::new();
        let mut show = |index: u32, picture: &Picture, coded: bool| {
            shown.push((index, picture.width(), coded));
            Ok(())
        };
        let picture = |width| Picture::new(width, 16, 0).unwrap();
        order.coded(0, &picture(16), &mut show).unwrap();
        order.coded(2, &picture(32), &mut show).unwrap();
        order.repeated_early(1, &mut show).unwrap();
        order.coded(3, &picture(48), &mut show).unwrap();
        assert_eq!(
            shown,
            [(0, 16, true), (1, 32, true), (2, 32, true), (3, 48, true)]
        );
    }

    #[test]
    fn an_input_not_coded_shows_the_picture_before_it_again() {
        let grey = |level: u8| {
            let mut picture = Picture::new(16, 16, 0).unwrap();
            picture
                .plane_mut(PlaneIndex::Y)
                .view_mut()
                .row_mut(0)
                .fill(level);
            picture
        };
        let level = |picture: &Picture| picture.plane(PlaneIndex::Y).view().row(0)[0];
        let mut order = DisplayOrder::default();
        let mut shown = Vec::new();
        let mut show = |index: u32, picture: &Picture, coded: bool| {
            shown.push((index, level(picture), coded));
            Ok(())
        };
        order.coded(0, &grey(0), &mut show).unwrap();
        order.coded(2, &grey(2), &mut show).unwrap();
        order.coded(1, &grey(1), &mut show).unwrap();
        // The picture between was coded last; the anchor is the one shown.
        order.not_coded(3, &mut show).unwrap();
        order.not_coded(4, &mut show).unwrap();
        order.coded(5, &grey(5), &mut show).unwrap();
        order.not_coded(6, &mut show).unwrap();
        // A picture between, dropped after its anchor.
        order.coded(8, &grey(8), &mut show).unwrap();
        order.not_coded(7, &mut show).unwrap();
        let levels: Vec<u8> = shown.iter().map(|&(_, level, _)| level).collect();
        assert_eq!(levels, [0, 1, 2, 2, 2, 5, 5, 5, 8]);
        assert!(shown.iter().map(|&(index, _, _)| index).eq(0..9));
        let repeated = shown.iter().filter(|(_, _, coded)| !coded);
        assert!(repeated.map(|&(index, _, _)| index).eq([3, 4, 6, 7]));
    }
}
