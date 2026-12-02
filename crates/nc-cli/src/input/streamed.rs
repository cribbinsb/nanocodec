//! A raw input that cannot be mapped (stdin, a pipe or a FIFO): each frame
//! is read once, straight into the encoder's source buffer
//! ([`Encoder::source_mut`]), so the read is the only copy.
//!
//! Planar layouts read each plane in place (YV12 with its chroma planes
//! swapped). NV12 chroma is read one superblock row at a time into a small
//! buffer and split into the two chroma planes from there, never a whole
//! frame.
//!
//! The input is only ever read in order: the look-ahead frame is read ahead
//! and replayed, never fetched by seeking.

use std::io::{Cursor, IoSliceMut, Read};

use nc_common::{NV12_CHROMA_BYTES, Picture, PlaneIndex, PlaneView, chroma_len, yuv};
use nc_dsp::Dsp;
use nc_encoder::{CodecBackend, EncodedFrame, Encoder};

use super::InputFormat;
use crate::stdio::Input;

/// Luma rows of NV12 chroma read and split at a time: one 64-sample
/// superblock row (the largest block of every codec), so the buffer stays
/// a few KiB to a few tens of KiB.
const NV12_LUMA_ROWS_PER_READ: usize = 64;

/// The streamed input and the layout of its frames.
pub(super) struct StreamedInput {
    input: Replayed,
    format: InputFormat,
    /// NV12 only: the chroma rows being split, and the kernels that split
    /// them.
    nv12: Option<(Vec<u8>, Dsp)>,
}

impl StreamedInput {
    pub(super) fn new(input: Input, format: InputFormat) -> Self {
        Self {
            input: Replayed {
                replay: Cursor::new(Vec::new()),
                input,
            },
            format,
            nv12: (format == InputFormat::Nv12).then(|| (Vec::new(), Dsp::new())),
        }
    }

    /// Read the next `size` frame into the encoder and encode it, or `None`
    /// at the end of the input.
    pub(super) fn encode_next<B: CodecBackend>(
        &mut self,
        encoder: &mut Encoder<B>,
        size: (usize, usize),
        timestamp_us: Option<i64>,
    ) -> Result<Option<EncodedFrame>, String> {
        let expected = super::frame_bytes(size);
        let got = self.read_frame(encoder.source_mut())?;
        match got {
            0 => Ok(None),
            _ if got == expected => Ok(Some(match timestamp_us {
                Some(t) => encoder.encode_written_at(t),
                None => encoder.encode_written(),
            })),
            _ => Err(format!(
                "truncated input frame: expected {expected} bytes, got {got}"
            )),
        }
    }

    /// Read the next `frames` frames of `bytes` bytes ahead, to be replayed
    /// by the following reads: `None` (nothing kept back) if the input ends
    /// first.
    pub(super) fn read_ahead(
        &mut self,
        frames: usize,
        bytes: usize,
    ) -> Result<Option<&[u8]>, String> {
        let mut ahead = Vec::with_capacity(frames * bytes);
        (&mut self.input)
            .take((frames * bytes) as u64)
            .read_to_end(&mut ahead)
            .map_err(|e| e.to_string())?;
        let whole = ahead.len() == frames * bytes;
        self.input.replay = Cursor::new(ahead);
        Ok(whole.then(|| self.input.replay.get_ref().as_slice()))
    }

    /// Read one frame into the visible area of `picture`; the bytes read,
    /// fewer than a frame only at the end of the input.
    fn read_frame(&mut self, picture: &mut Picture) -> Result<usize, String> {
        let chroma_order = match self.format {
            InputFormat::I420 => [PlaneIndex::U, PlaneIndex::V],
            InputFormat::Yv12 => [PlaneIndex::V, PlaneIndex::U],
            InputFormat::Nv12 => return self.read_nv12(picture),
        };
        let mut got = 0;
        for index in [PlaneIndex::Y].into_iter().chain(chroma_order) {
            let mut plane = picture.plane_mut(index).view_mut();
            let read = yuv::read_plane(&mut self.input, &mut plane).map_err(|e| e.to_string())?;
            got += read;
            if read < plane.width() * plane.height() {
                break;
            }
        }
        Ok(got)
    }

    /// [`StreamedInput::read_frame`] for NV12: luma in place, then the
    /// interleaved chroma a superblock row at a time.
    fn read_nv12(&mut self, picture: &mut Picture) -> Result<usize, String> {
        let mut luma = picture.plane_mut(PlaneIndex::Y).view_mut();
        let mut got = yuv::read_plane(&mut self.input, &mut luma).map_err(|e| e.to_string())?;
        if got < luma.width() * luma.height() {
            return Ok(got);
        }
        let (rows, dsp) = self.nv12.as_mut().expect("an NV12 reader keeps its buffer");
        let [_, cb, cr] = picture.planes_mut();
        let (width, height) = (cb.width(), cb.height());
        let row_bytes = NV12_CHROMA_BYTES * width;
        let chunk_rows = chroma_len(NV12_LUMA_ROWS_PER_READ);
        rows.resize(row_bytes * chunk_rows, 0);
        for first in (0..height).step_by(chunk_rows) {
            let count = chunk_rows.min(height - first);
            let chunk = &mut rows[..row_bytes * count];
            let read = read_up_to(&mut self.input, chunk)?;
            got += read;
            if read < chunk.len() {
                break;
            }
            let interleaved = PlaneView::new(chunk, row_bytes, row_bytes, count)
                .expect("the buffer holds whole rows");
            let (mut cb, mut cr) = (cb.view_mut(), cr.view_mut());
            dsp.deinterleave_uv(
                &interleaved,
                &mut cb
                    .sub_view_mut(0, first, width, count)
                    .expect("rows inside the plane"),
                &mut cr
                    .sub_view_mut(0, first, width, count)
                    .expect("rows inside the plane"),
            );
        }
        Ok(got)
    }
}

/// Fill `buffer` from `input`; the bytes read, fewer only at its end.
fn read_up_to(input: &mut impl Read, buffer: &mut [u8]) -> Result<usize, String> {
    let mut got = 0;
    while got < buffer.len() {
        match input.read(&mut buffer[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(got)
}

/// The input, after any bytes read ahead and handed back for replay.
struct Replayed {
    replay: Cursor<Vec<u8>>,
    input: Input,
}

impl Read for Replayed {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self.replay.read(buf)? {
            0 => self.input.read(buf),
            read => Ok(read),
        }
    }

    fn read_vectored(&mut self, bufs: &mut [IoSliceMut<'_>]) -> std::io::Result<usize> {
        match self.replay.read_vectored(bufs)? {
            0 => self.input.read_vectored(bufs),
            read => Ok(read),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{InputFormat, StreamedInput};
    use nc_common::{Picture, PlaneIndex};
    use std::io::{BufReader, Cursor, Read};

    fn streamed(data: Vec<u8>, format: InputFormat) -> StreamedInput {
        let input: Box<dyn Read> = Box::new(Cursor::new(data));
        StreamedInput::new(BufReader::new(input), format)
    }

    fn planes(picture: &Picture) -> Vec<Vec<u8>> {
        PlaneIndex::ALL
            .iter()
            .map(|&p| picture.plane(p).view().rows().flatten().copied().collect())
            .collect()
    }

    /// A 4x130 frame: NV12 chroma spans three reads of 32 chroma rows.
    const SIZE: (usize, usize) = (4, 130);

    fn frames(format: InputFormat) -> (Vec<u8>, Vec<Vec<u8>>) {
        let luma: Vec<u8> = (0..SIZE.0 * SIZE.1).map(|i| i as u8).collect();
        let chroma = (SIZE.0 / 2) * (SIZE.1 / 2);
        let cb: Vec<u8> = (0..chroma).map(|i| (i * 3) as u8).collect();
        let cr: Vec<u8> = (0..chroma).map(|i| (i * 5 + 1) as u8).collect();
        let mut packed = luma.clone();
        match format {
            InputFormat::I420 => packed.extend(cb.iter().chain(&cr)),
            InputFormat::Yv12 => packed.extend(cr.iter().chain(&cb)),
            InputFormat::Nv12 => packed.extend(cb.iter().zip(&cr).flat_map(|(&b, &r)| [b, r])),
        }
        (packed, vec![luma, cb, cr])
    }

    #[test]
    fn every_layout_reads_the_same_picture() {
        for format in [InputFormat::I420, InputFormat::Yv12, InputFormat::Nv12] {
            let (packed, expected) = frames(format);
            let mut input = streamed(packed.clone(), format);
            let mut picture = Picture::new(SIZE.0, SIZE.1, 8).unwrap();
            assert_eq!(
                input.read_frame(&mut picture),
                Ok(packed.len()),
                "{format:?}"
            );
            assert_eq!(planes(&picture), expected, "{format:?}");
            assert_eq!(input.read_frame(&mut picture), Ok(0), "{format:?}");
        }
    }

    #[test]
    fn a_truncated_frame_reads_short() {
        for format in [InputFormat::I420, InputFormat::Nv12] {
            let (mut packed, _) = frames(format);
            packed.pop();
            let len = packed.len();
            let mut picture = Picture::new(SIZE.0, SIZE.1, 8).unwrap();
            assert_eq!(streamed(packed, format).read_frame(&mut picture), Ok(len));
        }
    }

    #[test]
    fn read_ahead_replays_then_forwards_the_input() {
        let (packed, expected) = frames(InputFormat::I420);
        let data: Vec<u8> = packed.iter().chain(&packed).copied().collect();
        let mut input = streamed(data, InputFormat::I420);
        let ahead = input.read_ahead(2, packed.len()).unwrap().unwrap();
        assert_eq!(&ahead[packed.len()..], &packed[..]);
        let mut picture = Picture::new(SIZE.0, SIZE.1, 8).unwrap();
        for _ in 0..2 {
            assert_eq!(input.read_frame(&mut picture), Ok(packed.len()));
            assert_eq!(planes(&picture), expected);
        }
        assert_eq!(input.read_frame(&mut picture), Ok(0));
    }
}
