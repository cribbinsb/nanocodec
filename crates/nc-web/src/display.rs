//! Display of a stream with a frame of delay (`structure.delay_frames`): its
//! pictures are decoded as their packets arrive and shown by the page's clock,
//! one input after their own.
//!
//! [`BrowserDecoder::decode_delayed`] takes a packet with a label (the page's
//! source tick) and copies out every picture the decoder outputs, which
//! `nc_common::DisplayLabels` names; [`BrowserDecoder::show_due`] puts on
//! display the newest one whose time has come, and
//! [`BrowserDecoder::release_due`] has the decoder give up waiting for a picture
//! that was lost or never coded. Everything else of `BrowserDecoder` (`psnr`,
//! `rgba_frame`, `analysis_frame`, ...) then speaks of the picture on display.

use std::collections::VecDeque;

use nc_common::decode::DecodeError;
#[cfg(feature = "analysis")]
use nc_common::stream_stats::{self, StreamStats};
use nc_common::{DisplayLabels, Picture, PictureRecycler, ShownPicture};
use wasm_bindgen::prelude::*;

#[cfg(feature = "analysis")]
use crate::with_decoder;
use crate::{BrowserDecoder, DecoderKind, js_error};

/// A picture in display order.
#[derive(Debug)]
struct Labelled {
    label: i64,
    picture: Picture,
    layer: ShownLayer,
    /// Its analysis records, packed.
    #[cfg(feature = "analysis")]
    records: Vec<i16>,
}

/// Where a shown picture stands in its stream, as the decoder says while it is the
/// latest: by the time it is on display the decoder may be at another size.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ShownLayer {
    /// The stream's size, which is larger than a lower spatial layer's.
    pub stream_size: (usize, usize),
    pub spatial_id: u8,
}

/// The pictures of a stream with a frame of delay.
#[derive(Debug, Default)]
pub(crate) struct OrderedDisplay {
    /// The labels of the packets whose pictures the decoder holds.
    labels: DisplayLabels,
    /// Pictures the decoder has output, not yet due.
    ready: VecDeque<Labelled>,
    on_display: Option<Labelled>,
    spare: PictureRecycler,
    #[cfg(feature = "analysis")]
    records: DecodedRecords,
}

impl OrderedDisplay {
    /// The picture on display.
    pub(crate) fn shown(&self) -> Option<ShownPicture<'_>> {
        let shown = self.on_display.as_ref()?;
        Some(ShownPicture::whole(&shown.picture))
    }

    /// Where it stands in its stream.
    pub(crate) fn shown_layer(&self) -> Option<ShownLayer> {
        self.on_display.as_ref().map(|shown| shown.layer)
    }

    /// Its packed analysis records.
    #[cfg(feature = "analysis")]
    pub(crate) fn records(&self) -> Option<&[i16]> {
        self.on_display.as_ref().map(|shown| &shown.records[..])
    }

    /// The decoder has output `picture`.
    fn output(
        &mut self,
        picture: ShownPicture<'_>,
        layer: ShownLayer,
    ) -> Result<(), nc_common::Error> {
        let mut copy = self.spare.take(picture.width(), picture.height(), 0)?;
        picture.copy_to(&mut copy);
        let label = self.labels.shown().unwrap_or_default();
        self.ready.push_back(Labelled {
            label,
            picture: copy,
            layer,
            #[cfg(feature = "analysis")]
            records: self.records.take(label),
        });
        Ok(())
    }

    /// Whether the decoder holds a picture whose time has come by `due`.
    fn holds_due(&self, due: i64) -> bool {
        self.labels
            .clone()
            .shown()
            .is_some_and(|label| label <= due)
    }

    /// Put the newest picture due by `due` on display; whether there is a new one.
    fn show(&mut self, due: i64) -> bool {
        let mut changed = false;
        while self.ready.front().is_some_and(|next| next.label <= due) {
            let previous = std::mem::replace(&mut self.on_display, self.ready.pop_front());
            if let Some(previous) = previous {
                self.spare.give(previous.picture);
            }
            changed = true;
        }
        changed
    }
}

/// The analysis records of the pictures decoded and not yet output. A decoder
/// keeps those of the picture it decoded last, which here need not be the one
/// it outputs.
#[cfg(feature = "analysis")]
#[derive(Debug, Default)]
struct DecodedRecords {
    waiting: Vec<(i64, Vec<i16>)>,
    /// Those of the latest picture that a packet coding none can show.
    hidden: Vec<i16>,
}

#[cfg(feature = "analysis")]
impl DecodedRecords {
    /// The packet labelled `label` coded the pictures of `decoded`, in decoding
    /// order. The one it shows is the last; the one before it (AV1's and VP9's
    /// anchor, in the same spatial layer) is shown by the next packet, which codes nothing.
    fn decoded(&mut self, label: i64, decoded: &[Vec<stream_stats::BlockRecord>]) {
        let pack = |records: &[stream_stats::BlockRecord]| {
            let mut packed = Vec::new();
            stream_stats::pack_records(records, &mut packed);
            packed
        };
        if let [.., hidden, _] | [hidden] = decoded {
            self.hidden = pack(hidden);
        }
        let shown = match decoded {
            [] | [_] => self.hidden.clone(),
            [.., last] => pack(last),
        };
        self.waiting.push((label, shown));
    }

    /// The records of the picture `label`, output now.
    fn take(&mut self, label: i64) -> Vec<i16> {
        let place = self.waiting.iter().position(|&(own, _)| own == label);
        let records = place.map(|place| self.waiting.swap_remove(place).1);
        // Those of pictures that were never output.
        self.waiting.retain(|&(own, _)| own > label);
        records.unwrap_or_default()
    }
}

/// A display label from JS (an integer).
#[allow(clippy::cast_possible_truncation, reason = "labels are source ticks")]
fn label_of(value: f64) -> i64 {
    value.round() as i64
}

#[wasm_bindgen]
impl BrowserDecoder {
    /// Decode one packet of a stream with a frame of delay, which shows the
    /// picture `label` names (its source tick: labels order the pictures).
    /// [`Self::show_due`] puts it on display when its time comes.
    /// # Errors
    /// As [`Self::decode`].
    pub fn decode_delayed(&mut self, packet: &[u8], label: f64) -> Result<(), JsValue> {
        self.decode_labelled(packet, label_of(label))
            .map_err(js_error)
    }

    /// The pictures up to label `due` are due: if the decoder still holds one, for
    /// a picture before it that never came, it has waited long enough.
    /// # Errors
    /// As [`Self::finish`].
    pub fn release_due(&mut self, due: f64) -> Result<(), JsValue> {
        if !self.ordered.holds_due(label_of(due)) {
            return Ok(());
        }
        self.finish()?;
        self.show_next()
            .and_then(|_| self.take_output())
            .map_err(js_error)
    }

    /// Put the newest decoded picture labelled `due` or earlier on display;
    /// `false` when there is no new one: the display keeps its picture.
    pub fn show_due(&mut self, due: f64) -> bool {
        self.ordered.show(label_of(due))
    }

    /// The label of the picture [`Self::show_due`] put on display (-1 before any).
    #[must_use]
    #[wasm_bindgen(getter)]
    #[allow(clippy::cast_precision_loss, reason = "labels are source ticks")]
    pub fn shown_label(&self) -> f64 {
        let shown = self.ordered.on_display.as_ref();
        shown.map_or(-1.0, |shown| shown.label as f64)
    }
}

impl BrowserDecoder {
    /// [`Self::decode_delayed`].
    pub(crate) fn decode_labelled(&mut self, packet: &[u8], label: i64) -> Result<(), DecodeError> {
        #[cfg(feature = "analysis")]
        let recording = self.record_history();
        self.decode_packet(packet)?;
        #[cfg(feature = "analysis")]
        if recording {
            self.take_history(label);
        }
        self.ordered.labels.decoded(label);
        self.take_output()?;
        if let Some(waiting) = self.waiting() {
            self.ordered.labels.keep(waiting);
        }
        Ok(())
    }

    /// Copy out the picture the decoder shows and those after it that it has output.
    fn take_output(&mut self) -> Result<(), DecodeError> {
        let mut shown = self.last_shown;
        while shown {
            // Taken out so the decoder's picture can be borrowed while it is copied.
            let mut ordered = std::mem::take(&mut self.ordered);
            let copied = self.decoder_shown().map(|picture| {
                let layer = ShownLayer {
                    stream_size: self
                        .decoder_stream_size()
                        .unwrap_or((picture.width(), picture.height())),
                    spatial_id: self.decoder_spatial_id(),
                };
                ordered.output(picture, layer)
            });
            self.ordered = ordered;
            copied
                .transpose()
                .map_err(|_| DecodeError::Unsupported("browser display dimensions"))?;
            shown = self.show_next()?;
        }
        Ok(())
    }

    /// How many decoded pictures wait for one shown before them; `None` where the
    /// decoder does not say (AV2). AV1 and VP9 packets come in display order.
    fn waiting(&self) -> Option<usize> {
        match &self.inner {
            DecoderKind::H264(d) => Some(d.waiting()),
            DecoderKind::Hevc(d) => Some(d.waiting()),
            DecoderKind::Vvc(d) => Some(d.waiting()),
            DecoderKind::Av1(_) | DecoderKind::Vp9(_) => Some(0),
            DecoderKind::Av2(_) => None,
        }
    }

    /// With analysis on, have the decoder keep the records of every picture of the
    /// next packet; whether it is on.
    #[cfg(feature = "analysis")]
    fn record_history(&mut self) -> bool {
        with_decoder!(&mut self.inner, d => {
            let on = d.stats().is_some();
            if on {
                d.collect_stats(StreamStats::with_history());
            }
            on
        })
    }

    /// Take those records of the packet labelled `label`.
    #[cfg(feature = "analysis")]
    fn take_history(&mut self, label: i64) {
        let stats = with_decoder!(&mut self.inner, d => {
            let stats = d.take_stats();
            d.collect_stats(StreamStats::records_only());
            stats
        });
        if let Some(stats) = stats {
            self.ordered.records.decoded(label, stats.history());
        }
    }
}
