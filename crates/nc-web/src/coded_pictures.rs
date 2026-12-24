//! What a [`BrowserEncoder`](crate::BrowserEncoder) hands the page: one record
//! per source frame, in the order a receiver takes them, each with the unit that
//! shows it (`nc_encoder::SentUnits`), empty where nothing was coded.
//!
//! Without a frame of delay every input gives its record at once. With one
//! (`structure.delay_frames`) a record comes when its picture leaves, at most one
//! input later, and in AV1 and VP9 the unit of a picture between two others also
//! codes the one shown after it. The page counts bytes by the picture they are
//! spent on, so each record says how many are its own.

use std::collections::VecDeque;

use nc_encoder::{EncodedFrame, FrameMetadata, FrameType, SentUnit, SentUnits, rtp_layer_frames};
use nc_rtp::LayerFrame;

/// One source frame as the stream carries it.
#[derive(Debug, Default)]
pub(crate) struct CodedPicture {
    /// The unit that shows it; empty for a repeat.
    pub packet: Vec<u8>,
    /// Its place among the encoder's inputs.
    pub input: u64,
    /// The bytes that code it, in this unit or the one before.
    pub coded_bytes: usize,
    /// It is a key frame.
    pub key: bool,
    /// Its input coded nothing: it repeated the picture (`hold.rs`) or was
    /// dropped, and the decoder keeps showing its last frame.
    pub repeat: bool,
    pub temporal_layer: u8,
    /// Its quantizer, if it was coded.
    pub quantizer: Option<u32>,
    /// The unit's layer pictures, for `RtpSender`.
    pub rtp_frames: Vec<LayerFrame>,
    /// `(frame number, temporal unit, spatial id)` of each picture coded in it, for
    /// loss feedback by frame number; none for a unit that only shows one.
    pub sent_frames: Vec<(u64, u64, u8)>,
}

/// Turns the engine's frames into [`CodedPicture`]s.
#[derive(Debug)]
pub(crate) struct CodedPictures {
    units: SentUnits,
    ready: VecDeque<CodedPicture>,
    /// `(input, bytes)` of the pictures coded and not yet shown.
    coded: Vec<(u64, usize)>,
    /// Bytes of the units sent less those of the pictures coded: the framing that the
    /// pair of a stream with spatial layers gets only as units.
    framing: isize,
}

impl CodedPictures {
    pub(crate) fn new(units: SentUnits) -> Self {
        Self {
            units,
            ready: VecDeque::new(),
            coded: Vec::new(),
            framing: 0,
        }
    }

    /// The engine returned `frame`.
    pub(crate) fn push(&mut self, frame: EncodedFrame) {
        let metadata = frame.metadata;
        let bytes = frame.data.len();
        let units = self.units.push(frame);
        let shown = units.iter().any(|unit| unit.shows.input == metadata.input);
        let mut spent_on = metadata.input;
        if !metadata.codes_picture() && !shown {
            self.ready.push_back(unsent(&metadata));
            // The bytes that end a dropped picture's place show the anchor after it.
            spent_on = units.first().map_or(spent_on, |unit| unit.shows.input);
        }
        if bytes > 0 {
            self.coded.push((spent_on, bytes));
            self.framing -= bytes.cast_signed();
        }
        for unit in units {
            self.framing += unit.data.len().cast_signed();
            let mut picture = self.sent(unit);
            if self.coded.is_empty() {
                let framing = std::mem::take(&mut self.framing);
                picture.coded_bytes = picture.coded_bytes.saturating_add_signed(framing);
            }
            self.ready.push_back(picture);
        }
    }

    /// The next record.
    pub(crate) fn next(&mut self) -> Option<CodedPicture> {
        self.ready.pop_front()
    }

    fn sent(&mut self, unit: SentUnit) -> CodedPicture {
        let shows = unit.shows;
        let mut coded_bytes = 0;
        self.coded.retain(|&(input, bytes)| {
            let own = input == shows.input;
            coded_bytes += if own { bytes } else { 0 };
            !own
        });
        let codes = shows.codes_picture();
        CodedPicture {
            input: shows.input,
            coded_bytes,
            key: codes && shows.frame_type == FrameType::Key,
            repeat: false,
            temporal_layer: shows.temporal_layer,
            quantizer: codes.then_some(shows.quantizer),
            rtp_frames: rtp_layer_frames(&unit),
            sent_frames: sent_frames(&unit),
            packet: unit.data,
        }
    }
}

/// The record of an input for which nothing is sent.
fn unsent(metadata: &FrameMetadata) -> CodedPicture {
    CodedPicture {
        input: metadata.input,
        repeat: true,
        temporal_layer: metadata.temporal_layer,
        ..CodedPicture::default()
    }
}

/// [`CodedPicture::sent_frames`] of `unit`.
fn sent_frames(unit: &SentUnit) -> Vec<(u64, u64, u8)> {
    if unit.layers.is_empty() {
        let pictures = unit.codes.iter();
        return pictures.map(|&picture| (unit.number, picture, 0)).collect();
    }
    // A layer holds its pictures of both inputs of a pair: feedback on it is on each.
    let layers = unit.layers.iter();
    layers
        .flat_map(|layer| {
            let pictures = unit.codes.iter();
            pictures.map(|&picture| (layer.picture_index, picture, layer.spatial_id))
        })
        .collect()
}
