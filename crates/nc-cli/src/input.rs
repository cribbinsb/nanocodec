//! Raw input file layouts (`--input-format`): planar I420 (the default),
//! YV12, or semi-planar NV12, tightly packed frame after frame.
//!
//! A regular file is memory-mapped ([`mapped`]) and each frame is handed to
//! [`Encoder::encode_raw`] as a borrowed [`RawFrame`] pointing into the
//! mapping, the same path a camera capture loop uses: the CLI copies
//! nothing. A pipe or FIFO (the evaluation harness streams decoded clips
//! through one) cannot be mapped; each frame is read once into the reader's
//! one packed frame buffer ([`streamed`]) and handed over the same way.

mod mapped;
mod streamed;

use std::fs::File;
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
    /// A pipe, FIFO or stdin, read in order.
    Streamed(StreamedInput),
}

impl FrameReader {
    /// A reader of `format` frames from `path` (stdin for `-`): mapped when
    /// it is a regular file, streamed otherwise.
    pub fn open(path: &Path, format: InputFormat) -> Result<Self, String> {
        Ok(Self {
            input: Input::open(path)?,
            format,
        })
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
        let Some(frame) = self.next_frame(size)? else {
            return Ok(None);
        };
        match timestamp_us {
            Some(t) => encoder.encode_raw_at(&frame, t),
            None => encoder.encode_raw(&frame),
        }
        .map(Some)
        .map_err(|e| e.to_string())
    }

    /// Read the next frame and give it to an encoder with a frame
    /// of delay ([`Encoder::encode_delayed`]): the picture that coded, if one,
    /// into `coded`. False at the end of the input.
    pub fn encode_next_delayed<B: CodecBackend>(
        &mut self,
        encoder: &mut Encoder<B>,
        timestamp_us: Option<i64>,
        coded: &mut Option<EncodedFrame>,
    ) -> Result<bool, String> {
        let Some(frame) = self.next_frame(encoder.input_size())? else {
            return Ok(false);
        };
        *coded = encoder
            .encode_delayed(&frame, timestamp_us)
            .map_err(|e| e.to_string())?;
        Ok(true)
    }

    /// The next frame, of `size`, or `None` at the end of the input.
    fn next_frame(&mut self, size: (usize, usize)) -> Result<Option<RawFrame<'_>>, String> {
        let bytes = frame_bytes(size);
        let next = match &mut self.input {
            Input::Mapped(mapped) => mapped.next_frame(bytes)?,
            Input::Streamed(streamed) => streamed.next_frame(bytes)?,
        };
        next.map(|data| packed_frame(self.format, data, size))
            .transpose()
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
            Input::Streamed(streamed) => streamed.read_ahead(bytes)?,
        };
        let Some(data) = second else {
            return Ok(());
        };
        let frame = packed_frame(self.format, data, size)?;
        encoder.look_ahead(&frame).map_err(|e| e.to_string())
    }
}

impl Input {
    /// Open `path` once and keep that handle: a regular file is mapped, a
    /// pipe, FIFO or device is streamed from the same handle. A second open
    /// of a FIFO waits for a second writer, and a writer that connects once
    /// fails when the first handle closes (it hung `frame_cost.py` feeders:
    /// both ends then wait forever).
    fn open(path: &Path) -> Result<Self, String> {
        if stdio::is_stdio(path) {
            return Ok(Self::Streamed(StreamedInput::new(stdio::open_raw(path)?)));
        }
        let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(match MappedInput::map(&file, path)? {
            Some(mapped) => Self::Mapped(mapped),
            None => Self::Streamed(StreamedInput::new(stdio::raw_file(file))),
        })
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

    /// The input opens: a regular file is mapped, a FIFO is streamed from
    /// its one open handle.
    #[cfg(unix)]
    mod open_once {
        use super::super::Input;
        use std::io::Write;
        use std::path::{Path, PathBuf};
        use std::sync::mpsc;
        use std::time::Duration;

        /// Bytes of a test frame.
        const FRAME: usize = 6;
        /// Frames the writer sends.
        const FRAMES: usize = 5;
        /// Long enough for a few small reads; a reader that opened the FIFO a
        /// second time waits forever for a second writer and trips it.
        const TIMEOUT: Duration = Duration::from_secs(20);

        fn scratch(name: &str) -> PathBuf {
            std::env::temp_dir().join(format!("nanocodec-cli-input-{}-{name}", std::process::id()))
        }

        /// Every frame of `path` (bytes), read on a thread bounded by
        /// [`TIMEOUT`] so a hung open fails the test instead of hanging it.
        fn read_all(path: &Path) -> Vec<Vec<u8>> {
            let (send, receive) = mpsc::channel();
            let path = path.to_path_buf();
            std::thread::spawn(move || {
                let read = || -> Result<Vec<Vec<u8>>, String> {
                    let mut input = Input::open(&path)?;
                    let mut frames = Vec::new();
                    loop {
                        let next = match &mut input {
                            Input::Mapped(mapped) => mapped.next_frame(FRAME)?,
                            Input::Streamed(streamed) => streamed.next_frame(FRAME)?,
                        };
                        match next {
                            Some(frame) => frames.push(frame.to_vec()),
                            None => return Ok(frames),
                        }
                    }
                };
                // The receiver is gone only if the test already failed.
                let _ = send.send(read());
            });
            receive
                .recv_timeout(TIMEOUT)
                .expect("the reader hung: the input was opened twice")
                .unwrap()
        }

        fn frames() -> Vec<u8> {
            (0..FRAMES * FRAME).map(|i| (i / FRAME) as u8).collect()
        }

        #[test]
        fn a_fifo_whose_writer_connects_once_is_read_to_its_end() {
            let path = scratch("once.fifo");
            let made = std::process::Command::new("mkfifo")
                .arg(&path)
                .status()
                .unwrap();
            assert!(made.success());
            // The writer connects exactly once (its open waits for the
            // reader's), writes every frame and closes: the reader must take
            // them all from that one connection.
            let writer_path = path.clone();
            let writer = std::thread::spawn(move || {
                let mut fifo = std::fs::OpenOptions::new().write(true).open(&writer_path)?;
                fifo.write_all(&frames())
            });
            let read = read_all(&path);
            std::fs::remove_file(&path).unwrap();
            writer
                .join()
                .unwrap()
                .expect("the writer's one connection held");
            assert_eq!(read.len(), FRAMES);
            assert_eq!(read.concat(), frames());
        }

        #[test]
        fn a_regular_file_is_mapped() {
            let path = scratch("regular.yuv");
            std::fs::write(&path, frames()).unwrap();
            let input = Input::open(&path).unwrap();
            assert!(matches!(input, Input::Mapped(_)));
            drop(input);
            assert_eq!(read_all(&path).concat(), frames());
            std::fs::remove_file(&path).unwrap();
        }
    }
}
