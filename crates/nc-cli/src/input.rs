//! Raw input file layouts (`--input-format`): planar I420 (the default),
//! YV12, or semi-planar NV12, tightly packed frame after frame.
//!
//! A regular file is memory-mapped ([`mapped`]) and each frame is handed to
//! [`Encoder::encode_raw`] as a borrowed [`RawFrame`] pointing into the
//! mapping, the same path a camera capture loop uses: the CLI copies
//! nothing. A pipe or FIFO (the evaluation harness streams decoded clips
//! through one) cannot be mapped; it is read once, straight into the
//! encoder's source buffer ([`streamed`]).

mod mapped;
mod streamed;

use std::path::Path;

use nc_common::{RawFrame, chroma_len};
use nc_encoder::{CodecBackend, EncodedFrame, Encoder};

use crate::stdio;
use mapped::MappedInput;
use streamed::StreamedInput;

/// Layout of the raw input file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputFormat {
    /// Y, Cb, Cr planes.
    I420,
    /// Y, Cr, Cb planes.
    Yv12,
    /// Y plane, then interleaved Cb, Cr pairs.
    Nv12,
}

impl InputFormat {
    /// Parse an `--input-format` value.
    pub fn parse(text: &str) -> Result<Self, String> {
        match text {
            "i420" => Ok(Self::I420),
            "yv12" => Ok(Self::Yv12),
            "nv12" => Ok(Self::Nv12),
            other => Err(format!(
                "unsupported --input-format '{other}' (i420, yv12, nv12)"
            )),
        }
    }
}

/// Reads frames of one layout and encodes them.
pub struct FrameReader {
    input: Input,
    format: InputFormat,
}

/// Where frames come from.
enum Input {
    /// A regular file, read in place.
    Mapped(MappedInput),
    /// A pipe, FIFO or stdin, read in order (boxed: it carries the NV12
    /// kernels' dispatch table).
    Streamed(Box<StreamedInput>),
}

impl FrameReader {
    /// A reader of `format` frames from `path` (stdin for `-`): mapped when
    /// it is a regular file, streamed otherwise.
    pub fn open(path: &Path, format: InputFormat) -> Result<Self, String> {
        let input = match MappedInput::open(path)? {
            Some(mapped) => Input::Mapped(mapped),
            None => Input::Streamed(Box::new(StreamedInput::new(stdio::open_raw(path)?, format))),
        };
        Ok(Self { input, format })
    }

    /// Read the next frame and encode it (captured at `timestamp_us`, if
    /// known), or `None` at the end of the input. Frames have the encoder's
    /// configured size.
    pub fn encode_next<B: CodecBackend>(
        &mut self,
        encoder: &mut Encoder<B>,
        timestamp_us: Option<i64>,
    ) -> Result<Option<EncodedFrame>, String> {
        let size = (encoder.config().width, encoder.config().height);
        match &mut self.input {
            Input::Streamed(streamed) => streamed.encode_next(encoder, size, timestamp_us),
            Input::Mapped(mapped) => {
                let Some(data) = mapped.next_frame(frame_bytes(size))? else {
                    return Ok(None);
                };
                let frame = packed_frame(self.format, data, size)?;
                match timestamp_us {
                    Some(t) => encoder.encode_raw_at(&frame, t),
                    None => encoder.encode_raw(&frame),
                }
                .map(Some)
                .map_err(|e| e.to_string())
            }
        }
    }

    /// Hand the second frame to `encoder` before the first is encoded
    /// ([`Encoder::look_ahead`]), if it wants one. The first call of
    /// [`FrameReader::encode_next`] still returns the first frame; an input
    /// of one frame hands nothing over.
    pub fn look_ahead_second<B: CodecBackend>(
        &mut self,
        encoder: &mut Encoder<B>,
    ) -> Result<(), String> {
        if !encoder.wants_look_ahead() {
            return Ok(());
        }
        let size = (encoder.config().width, encoder.config().height);
        let bytes = frame_bytes(size);
        let second = match &mut self.input {
            Input::Mapped(mapped) => mapped.peek_frame(1, bytes),
            Input::Streamed(streamed) => {
                streamed.read_ahead(2, bytes)?.map(|ahead| &ahead[bytes..])
            }
        };
        let Some(data) = second else {
            return Ok(());
        };
        let frame = packed_frame(self.format, data, size)?;
        encoder.look_ahead(&frame).map_err(|e| e.to_string())
    }
}

/// Bytes of one tightly packed `width` x `height` frame; every layout
/// carries two chroma planes' worth of samples.
fn frame_bytes((width, height): (usize, usize)) -> usize {
    width * height + 2 * chroma_len(width) * chroma_len(height)
}

/// One tightly packed frame of `format`.
fn packed_frame(
    format: InputFormat,
    data: &[u8],
    (width, height): (usize, usize),
) -> Result<RawFrame<'_>, String> {
    match format {
        InputFormat::I420 => RawFrame::packed_i420(data, width, height),
        InputFormat::Nv12 => RawFrame::packed_nv12(data, width, height),
        InputFormat::Yv12 => packed_yv12(data, width, height),
    }
    .map_err(|e| e.to_string())
}

/// A tightly packed YV12 frame (Y, then Cr, then Cb).
fn packed_yv12(data: &[u8], width: usize, height: usize) -> nc_common::Result<RawFrame<'_>> {
    // Read it as I420 and swap the chroma planes back.
    match RawFrame::packed_i420(data, width, height)? {
        RawFrame::I420 { y, u: cr, v: cb } => Ok(RawFrame::yv12(y, cr, cb)),
        RawFrame::Nv12 { .. } => unreachable!("packed_i420 builds a planar frame"),
    }
}

#[cfg(test)]
mod tests {
    use super::{InputFormat, packed_yv12};
    use nc_common::RawFrame;

    #[test]
    fn parses_formats() {
        assert_eq!(InputFormat::parse("nv12"), Ok(InputFormat::Nv12));
        assert!(InputFormat::parse("rgb").is_err());
    }

    #[test]
    fn yv12_reads_cr_before_cb() {
        let data = [0, 0, 0, 0, 9, 4]; // 2x2 luma, Cr 9, Cb 4
        let RawFrame::I420 { u, v, .. } = packed_yv12(&data, 2, 2).unwrap() else {
            panic!("planar")
        };
        assert_eq!((u.row(0)[0], v.row(0)[0]), (4, 9));
    }
}
