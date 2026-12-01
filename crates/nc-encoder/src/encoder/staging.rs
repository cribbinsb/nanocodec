//! Input and staging: the public `encode*` entry points, the source buffer
//! callers write into (resampled when pictures are coded smaller than the
//! stream), the look-ahead frame, and the padded source and cropped
//! reconstruction of a codec that codes a larger picture than it shows.

use super::{EncodedFrame, Encoder};
use crate::backend::CodecBackend;
use crate::config::EncoderConfig;
use crate::input::write_raw;
use crate::rate_control::RateController;
use crate::source_scale::scale_source_picture;
use nc_analysis::{Analyzer, FrameAnalysis};
use nc_common::{ExtendedPicture, Picture, PlaneIndex, PlaneView, RawFrame};
use nc_dsp::Dsp;
use std::cell::{OnceCell, RefCell};

impl<B: CodecBackend> Encoder<B> {
    /// Encode one frame, timed one nominal frame after the previous one.
    /// `source` must match the configured dimensions.
    pub fn encode(&mut self, source: &Picture) -> EncodedFrame {
        self.encode_picture(source, None)
    }

    /// [`Encoder::encode`] for a frame captured at `timestamp_us`
    /// (microseconds, any origin). Rate control budgets the frame for the
    /// time since the previous frame, so variable-rate input and dropped
    /// camera frames keep the bitrate in time.
    pub fn encode_at(&mut self, source: &Picture, timestamp_us: i64) -> EncodedFrame {
        self.encode_picture(source, Some(timestamp_us))
    }

    pub(super) fn encode_picture(
        &mut self,
        source: &Picture,
        timestamp_us: Option<i64>,
    ) -> EncodedFrame {
        assert_eq!(
            (source.width(), source.height()),
            (self.config.width, self.config.height),
            "source picture does not match the encoder configuration"
        );
        self.encode_frame(Some(source), timestamp_us)
    }

    /// The picture the next source frame can be written into (its visible
    /// area) before [`Encoder::encode_written`]. This saves the copy that
    /// [`Encoder::encode`] makes into the analyzer's bordered buffer (about
    /// 1% of HEVC encode time on the Jetson).
    pub fn source_mut(&mut self) -> &mut Picture {
        if let Some(spatial) = self.spatial.as_mut() {
            return spatial.source_mut();
        }
        if let Some(scaler) = self.scaler.as_mut() {
            return scaler.input_mut();
        }
        match (&mut self.layer.analyzer, &mut self.layer.input) {
            (Some(analyzer), _) => analyzer.next_frame_mut(),
            (None, Some(input)) => input,
            (None, None) => unreachable!("an encoder without an analyzer owns an input buffer"),
        }
    }

    /// Encode a borrowed camera frame (I420, YV12 or NV12, any strides; see
    /// [`RawFrame`]). It is converted straight into the source buffer of
    /// [`Encoder::source_mut`], so this costs no more than [`Encoder::encode`].
    ///
    /// # Errors
    ///
    /// [`nc_common::Error::InvalidDimensions`] if the frame's planes do not
    /// have the configured size; nothing is encoded then.
    pub fn encode_raw(&mut self, frame: &RawFrame<'_>) -> Result<EncodedFrame, nc_common::Error> {
        self.encode_raw_timed(frame, None)
    }

    /// [`Encoder::encode_raw`] for a frame captured at `timestamp_us` (see
    /// [`Encoder::encode_at`]).
    ///
    /// # Errors
    ///
    /// As [`Encoder::encode_raw`].
    pub fn encode_raw_at(
        &mut self,
        frame: &RawFrame<'_>,
        timestamp_us: i64,
    ) -> Result<EncodedFrame, nc_common::Error> {
        self.encode_raw_timed(frame, Some(timestamp_us))
    }

    pub(super) fn encode_raw_timed(
        &mut self,
        frame: &RawFrame<'_>,
        timestamp_us: Option<i64>,
    ) -> Result<EncodedFrame, nc_common::Error> {
        frame.check(self.config.width, self.config.height)?;
        let dsp = self.dsp;
        write_raw(&dsp, frame, self.source_mut());
        Ok(self.encode_frame(None, timestamp_us))
    }

    /// Before the first frame: hand over the second source frame, which the
    /// caller still encodes in turn. Rate control then sizes the stream's
    /// first key for the camera motion between the two
    /// (`rate.first_key_lookahead`), and a fixed-QP stream offsets it
    /// (`rate.fixed_qp_moving_key`); ignored when the one in force is off,
    /// or after the first frame. The caller waits one frame
    /// longer before the first; the encoder spends one extra source
    /// analysis.
    ///
    /// # Errors
    ///
    /// [`nc_common::Error::InvalidDimensions`] if the frame's planes do not
    /// have the configured size.
    pub fn look_ahead(&mut self, next: &RawFrame<'_>) -> Result<(), nc_common::Error> {
        next.check(self.config.width, self.config.height)?;
        if self.wants_look_ahead() {
            let mut picture = Picture::new(self.config.width, self.config.height, 0)?;
            write_raw(&self.dsp, next, &mut picture);
            if self.scaler.is_some() {
                let mut scaled = Picture::new(self.layer.width, self.layer.height, 0)?;
                scale_source_picture(&self.dsp, &picture, &mut scaled);
                picture = scaled;
            }
            self.lookahead.hold(picture);
        }
        Ok(())
    }

    /// Whether [`Encoder::look_ahead`] would be used: before the first
    /// frame, with rate control and `rate.first_key_lookahead` on, or at
    /// fixed QP with `rate.fixed_qp_moving_key`, unless
    /// `rate.startup_lookahead` is 0. A capture loop holds the first frame
    /// back only then.
    #[must_use]
    pub fn wants_look_ahead(&self) -> bool {
        if !self.lookahead.is_on() {
            return false;
        }
        if let Some(spatial) = self.spatial.as_ref() {
            return spatial.wants_look_ahead(&self.layer);
        }
        self.next_index == 0
            && self.layer.rate_control.as_ref().map_or_else(
                || self.moving_camera.enabled(),
                RateController::wants_startup_motion,
            )
    }

    /// Encode the frame written into [`Encoder::source_mut`].
    pub fn encode_written(&mut self) -> EncodedFrame {
        self.encode_frame(None, None)
    }

    /// [`Encoder::encode_written`] for a frame captured at `timestamp_us`
    /// (see [`Encoder::encode_at`]).
    pub fn encode_written_at(&mut self, timestamp_us: i64) -> EncodedFrame {
        self.encode_frame(None, Some(timestamp_us))
    }

    /// Resample `input`, or the frame written into the scaler's stream-size
    /// buffer, into the buffer [`Encoder::encode_written`] codes.
    pub(super) fn scale_source(&mut self, input: Option<&Picture>) {
        let scaler = self.scaler.as_ref().expect("only with a source scaler");
        let full = input.unwrap_or_else(|| scaler.input());
        let target = match (&mut self.layer.analyzer, &mut self.layer.input) {
            (Some(analyzer), _) => analyzer.next_frame_mut(),
            (None, Some(input)) => input,
            (None, None) => unreachable!("an encoder without an analyzer owns an input buffer"),
        };
        scale_source_picture(&self.dsp, full, target);
    }
}

/// Buffers needed when the codec codes a padded picture.
#[derive(Debug)]
pub(crate) struct Padding {
    source: Option<Picture>,
    visible_recon: OnceCell<Picture>,
    spare_recon: RefCell<Option<Picture>>,
}

impl Padding {
    fn copy_source(&mut self, source: &Picture, (width, height): (usize, usize)) -> &Picture {
        let padded = self.source.get_or_insert_with(|| {
            Picture::new(width, height, 0).expect("the coded dimensions were validated")
        });
        copy_padded(source, padded);
        padded
    }

    /// Bitstream-only callers never need the cropped copy. A caller asking
    /// for reconstruction gets the same picture until the next coded frame.
    pub(super) fn reconstruction(&self, dsp: &Dsp, coded: &Picture) -> &Picture {
        self.visible_recon.get_or_init(|| {
            let mut visible = self
                .spare_recon
                .take()
                .expect("the crop buffer is available");
            copy_visible(dsp, coded, &mut visible);
            visible
        })
    }

    pub(super) fn reconstructed(&mut self) {
        if let Some(visible) = self.visible_recon.take() {
            *self.spare_recon.get_mut() = Some(visible);
        }
    }
}

/// The analysis has already replicated its source edges. Expose those
/// samples for coding when they cover the padded area, then restore the
/// original dimensions before that frame can serve as an analysis reference.
pub(super) enum CodedSource<'a> {
    Picture(&'a Picture),
    Extended(ExtendedPicture<'a, u8>),
}

impl core::ops::Deref for CodedSource<'_> {
    type Target = Picture;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Picture(picture) => picture,
            Self::Extended(picture) => picture,
        }
    }
}

pub(super) fn coded_source<'a>(
    analyzed: Option<&'a mut Picture>,
    input: Option<&'a Picture>,
    padding: Option<&'a mut Padding>,
    (width, height): (usize, usize),
) -> CodedSource<'a> {
    match (analyzed, padding) {
        (Some(source), Some(_)) if source.can_extend_to(width, height) => {
            CodedSource::Extended(source.extended(width, height))
        }
        (analyzed, padding) => {
            let source = analyzed
                .map(|picture| &*picture)
                .or(input)
                .expect("the encoder owns a source buffer");
            CodedSource::Picture(match padding {
                Some(padding) => padding.copy_source(source, (width, height)),
                None => source,
            })
        }
    }
}

pub(super) fn analyzed_frame(
    analyzer: Option<&mut Analyzer>,
) -> (Option<&mut Picture>, Option<&FrameAnalysis>) {
    match analyzer {
        Some(analyzer) => {
            let (source, analysis) = analyzer.frame_and_analysis();
            (Some(source), analysis)
        }
        None => (None, None),
    }
}

/// The padding buffers of pictures of `config`'s size coded at
/// `(coded_width, coded_height)`; `None` when the two are equal.
pub(super) fn padding_buffers(
    config: &EncoderConfig,
    (coded_width, coded_height): (usize, usize),
) -> nc_common::Result<Option<Padding>> {
    if (coded_width, coded_height) == (config.width, config.height) {
        return Ok(None);
    }
    Ok(Some(Padding {
        source: None,
        visible_recon: OnceCell::new(),
        spare_recon: RefCell::new(Some(Picture::new(config.width, config.height, 0)?)),
    }))
}

/// Copy `src` into the larger `dst`, filling the extra columns and rows by
/// repeating the last visible sample (what the padded area should look like
/// to keep its residual small; it is cropped away after decoding).
pub(super) fn copy_padded(src: &Picture, dst: &mut Picture) {
    for index in PlaneIndex::ALL {
        let from = src.plane(index).view();
        let mut to = dst.plane_mut(index).view_mut();
        let (w, h) = (from.width(), from.height());
        for y in 0..to.height() {
            let row = from.row(y.min(h - 1));
            let out = to.row_mut(y);
            out[..w].copy_from_slice(row);
            let last = row[w - 1];
            out[w..].fill(last);
        }
    }
}

/// Copy the top-left (visible) part of `src` into the smaller `dst`.
pub(super) fn copy_visible(dsp: &Dsp, src: &Picture, dst: &mut Picture) {
    for index in PlaneIndex::ALL {
        let from = src.plane(index).view();
        let mut to = dst.plane_mut(index).view_mut();
        dsp.copy_plane(&from, &mut to);
    }
}

/// The top-left `width` x `height` luma of `picture` (its visible area).
pub(super) fn visible_luma(picture: &Picture, (width, height): (usize, usize)) -> PlaneView<'_> {
    picture
        .plane(PlaneIndex::Y)
        .region(0, 0, width, height)
        .expect("the visible area lies inside the picture")
}
