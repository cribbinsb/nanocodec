//! Output order of decoded frames (§C.4.5.3 "bumping", simplified): frames
//! wait until more than the stream's reorder depth are pending or nothing can
//! come before them any more (`nc_common::DisplayQueue`), then leave
//! in picture order count order; an IDR picture or memory management
//! operation 5 first outputs every earlier frame.

use std::sync::Arc;

#[cfg(test)]
use nc_common::ShownPicture;
use nc_common::{BitDepths, ColourInfo, DisplayQueue, PacketTag, Picture, Sample};

/// One decoded frame with what its output order depends on. It shares the
/// decoder's picture (no copy); the decoder reuses the buffer once every
/// frame and reference holding it is dropped.
#[derive(Debug, Clone)]
pub(super) struct DecodedFrame<T: Sample = u8> {
    /// The decoded picture, with the stream's padding and border; 4:0:0
    /// streams have mid-grey chroma.
    pub picture: Arc<Picture<T>>,
    /// Top-left luma sample of the cropping window.
    pub origin: (usize, usize),
    /// Luma size of the cropping window.
    pub size: (usize, usize),
    /// `PicOrderCnt()` of the frame (0 after memory management operation 5).
    pub poc: i64,
    /// Whether the frame starts a new output sequence (IDR or MMCO 5).
    pub new_sequence: bool,
    /// Whether it is shown first in its sequence: an IDR frame, or the I
    /// frame decoding began at.
    pub leads: bool,
    /// Frames that may precede this one in decoding order but follow it in
    /// output order (`max_num_reorder_frames`, or the DPB size).
    pub reorder_depth: usize,
    /// Luma and chroma bit depths.
    pub depths: BitDepths,
    /// The tag of the packet that started the frame.
    pub tag: PacketTag,
    /// The colour the SPS signals.
    pub colour: ColourInfo,
    /// Whether the SPS codes luma only.
    pub monochrome: bool,
}

impl<T: Sample> DecodedFrame<T> {
    /// The visible (cropped) samples; `None` for a cropping window outside
    /// the picture (rejected when the SPS is parsed).
    #[cfg(test)]
    pub fn view(&self) -> Option<ShownPicture<'_, T>> {
        ShownPicture::window(&self.picture, self.origin, self.size)
    }
}

/// Frames waiting for output.
#[derive(Debug)]
pub(super) struct OutputQueue<T: Sample = u8> {
    pending: DisplayQueue<DecodedFrame<T>>,
}

impl<T: Sample> Default for OutputQueue<T> {
    fn default() -> Self {
        Self {
            pending: DisplayQueue::default(),
        }
    }
}

impl<T: Sample> OutputQueue<T> {
    /// Add a decoded frame; returns the frames now due, in output order.
    pub fn push(&mut self, frame: DecodedFrame<T>) -> Vec<DecodedFrame<T>> {
        let mut due = Vec::new();
        if frame.new_sequence {
            due = self.flush();
            // An IDR picture has count 0 (§8.2.1) and leads its sequence, as
            // does the I picture decoding began at;
            // after memory management operation 5 pictures with negative
            // counts may still follow.
            self.pending.start_sequence(frame.leads);
        }
        self.pending.push(frame.poc, frame.reorder_depth, frame);
        due.extend(std::iter::from_fn(|| self.pending.next_due()));
        due
    }

    /// Every pending frame, in output order (end of stream, or due by the
    /// caller's clock).
    pub fn flush(&mut self) -> Vec<DecodedFrame<T>> {
        self.pending.release()
    }

    /// The buffers of the frames pending.
    pub fn pictures(&self) -> impl Iterator<Item = &Arc<Picture<T>>> {
        self.pending.iter().map(|frame| &frame.picture)
    }

    /// Frames pending.
    pub fn len(&self) -> usize {
        self.pending.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(poc: i64, new_sequence: bool, value: u8) -> DecodedFrame {
        let mut picture = Picture::new(2, 2, 0).unwrap();
        picture
            .plane_mut(nc_common::PlaneIndex::Y)
            .view_mut()
            .fill(value);
        DecodedFrame {
            picture: Arc::new(picture),
            origin: (0, 0),
            size: (2, 2),
            poc,
            new_sequence,
            leads: new_sequence,
            reorder_depth: 1,
            depths: BitDepths::EIGHT,
            tag: PacketTag::default(),
            colour: ColourInfo::default(),
            monochrome: false,
        }
    }

    fn values(frames: &[DecodedFrame]) -> Vec<u8> {
        frames
            .iter()
            .map(|f| f.view().unwrap().plane(nc_common::PlaneIndex::Y).row(0)[0])
            .collect()
    }

    #[test]
    fn frames_leave_in_order_count_order() {
        let mut queue = OutputQueue::default();
        assert_eq!(values(&queue.push(frame(0, true, 0))), [0]);
        assert!(queue.push(frame(2, false, 2)).is_empty());
        assert_eq!(values(&queue.push(frame(1, false, 1))), [1, 2]);
        assert!(queue.push(frame(4, false, 4)).is_empty());
        assert_eq!(values(&queue.push(frame(0, true, 5))), [4, 5]);
        assert!(queue.flush().is_empty());
    }
}
