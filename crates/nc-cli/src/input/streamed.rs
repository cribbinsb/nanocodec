//! A raw input that cannot be mapped (stdin, a pipe or a FIFO): each frame
//! is read once into the reader's one frame buffer, tightly packed in the
//! input's own layout, and encoded from there exactly as a mapped frame is
//! ([`Encoder::encode_raw`](nc_encoder::Encoder::encode_raw) reads it in
//! place). The read from the pipe is the only copy; no layout is converted
//! here (the encoder's fetch splits NV12 chroma as it codes).
//!
//! The input is only ever read in order. The look-ahead needs the second
//! frame before the first is encoded: the first is then read into the frame
//! buffer as usual and the second into a buffer of its own, which becomes
//! the frame buffer when its turn comes (the first's is freed), so two
//! frames are held only while the first is encoded.

use std::io::Read;

use crate::stdio::Input;

/// The streamed input and the frame read from it.
pub(super) struct StreamedInput {
    input: Input,
    /// The frame being encoded, as the input packs it; reused frame to frame.
    frame: Vec<u8>,
    /// Frames read ahead of their turn ([`StreamedInput::read_ahead`]).
    ahead: Ahead,
}

/// What was read ahead of its turn.
enum Ahead {
    /// Nothing: the next frame comes from the input.
    Nothing,
    /// The frame buffer holds the next frame, and `second` the one after it
    /// (as much of each as the input had).
    FirstAndSecond { second: Vec<u8> },
    /// The frame after the one last returned waits in `second`.
    Second { second: Vec<u8> },
}

impl StreamedInput {
    pub(super) fn new(input: Input) -> Self {
        Self {
            input,
            frame: Vec::new(),
            ahead: Ahead::Nothing,
        }
    }

    /// The next frame of `bytes` bytes, `None` at the end of the input; an
    /// error for a truncated last frame (as `MappedInput::next_frame`).
    pub(super) fn next_frame(&mut self, bytes: usize) -> Result<Option<&[u8]>, String> {
        match std::mem::replace(&mut self.ahead, Ahead::Nothing) {
            Ahead::Nothing => fill(&mut self.input, &mut self.frame, bytes)?,
            Ahead::FirstAndSecond { second } => self.ahead = Ahead::Second { second },
            // The first frame's buffer is freed here.
            Ahead::Second { second } => self.frame = second,
        }
        match self.frame.len() {
            0 => Ok(None),
            got if got == bytes => Ok(Some(&self.frame)),
            got => Err(format!(
                "truncated input frame: expected {bytes} bytes, got {got}"
            )),
        }
    }

    /// Read the next two frames of `bytes` bytes ahead and return the
    /// second, `None` if the input ends before or within it. Both are still
    /// returned in turn by [`StreamedInput::next_frame`] (a truncated one is
    /// reported there). Call it once, before the first frame is read.
    pub(super) fn read_ahead(&mut self, bytes: usize) -> Result<Option<&[u8]>, String> {
        fill(&mut self.input, &mut self.frame, bytes)?;
        let mut second = Vec::new();
        if self.frame.len() == bytes {
            fill(&mut self.input, &mut second, bytes)?;
        }
        let whole = second.len() == bytes;
        self.ahead = Ahead::FirstAndSecond { second };
        match &self.ahead {
            Ahead::FirstAndSecond { second } if whole => Ok(Some(second)),
            _ => Ok(None),
        }
    }
}

/// Read up to `bytes` bytes of `input` into `frame` (all of it: fewer only
/// at the end of the input), reusing its allocation.
fn fill(input: &mut impl Read, frame: &mut Vec<u8>, bytes: usize) -> Result<(), String> {
    frame.resize(bytes, 0);
    let mut got = 0;
    while got < bytes {
        match input.read(&mut frame[got..]) {
            Ok(0) => break,
            Ok(read) => got += read,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    frame.truncate(got);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::StreamedInput;
    use std::io::{BufReader, Cursor, Read};

    /// Bytes of a test frame.
    const FRAME: usize = 6;

    fn streamed(data: Vec<u8>) -> StreamedInput {
        let input: Box<dyn Read> = Box::new(Cursor::new(data));
        StreamedInput::new(BufReader::new(input))
    }

    /// `count` frames, frame `n` filled with `n + 1`.
    fn frames(count: usize) -> Vec<u8> {
        (0..count * FRAME).map(|i| (i / FRAME + 1) as u8).collect()
    }

    #[test]
    fn frames_come_in_order_from_one_buffer() {
        let mut input = streamed(frames(3));
        let mut buffers = Vec::new();
        for n in 1..=3 {
            let frame = input.next_frame(FRAME).unwrap().unwrap();
            assert_eq!(frame, [n; FRAME]);
            buffers.push(frame.as_ptr());
        }
        assert_eq!(input.next_frame(FRAME), Ok(None));
        assert!(buffers.iter().all(|&buffer| buffer == buffers[0]));
    }

    #[test]
    fn a_truncated_frame_is_an_error() {
        let mut data = frames(2);
        data.pop();
        let mut input = streamed(data);
        assert!(input.next_frame(FRAME).unwrap().is_some());
        assert!(input.next_frame(FRAME).is_err());
    }

    #[test]
    fn read_ahead_hands_over_the_second_frame_and_keeps_the_order() {
        let mut input = streamed(frames(4));
        assert_eq!(input.read_ahead(FRAME).unwrap(), Some(&[2; FRAME][..]));
        for n in 1..=4 {
            assert_eq!(input.next_frame(FRAME).unwrap(), Some(&[n; FRAME][..]));
        }
        assert_eq!(input.next_frame(FRAME), Ok(None));
    }

    #[test]
    fn read_ahead_of_a_short_input_hands_nothing_over() {
        // One frame: it is still returned, then the input ends.
        let mut one = streamed(frames(1));
        assert_eq!(one.read_ahead(FRAME), Ok(None));
        assert_eq!(one.next_frame(FRAME).unwrap(), Some(&[1; FRAME][..]));
        assert_eq!(one.next_frame(FRAME), Ok(None));
        // A truncated second frame: reported when it is read in turn.
        let mut data = frames(2);
        data.pop();
        let mut truncated = streamed(data);
        assert_eq!(truncated.read_ahead(FRAME), Ok(None));
        assert!(truncated.next_frame(FRAME).unwrap().is_some());
        assert!(truncated.next_frame(FRAME).is_err());
        // No input at all.
        let mut empty = streamed(Vec::new());
        assert_eq!(empty.read_ahead(FRAME), Ok(None));
        assert_eq!(empty.next_frame(FRAME), Ok(None));
    }
}
