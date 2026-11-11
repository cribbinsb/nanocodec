//! The source of a stream whose pictures are coded smaller than the stream
//! (AV1 superres: [`crate::CodecBackend::frame_size`]; adaptive coded
//! resolution, `resolution.rs`): the caller's frames arrive at the stream
//! size and are resampled to the coded picture size before analysis and
//! coding. The decoder (superres) or the player (render size) scales back.
//!
//! An exact halving, which adaptive resolution runs on every frame while
//! switched down, uses the 2:1 kernel of the analysis pyramid
//! (`Dsp::downscale_2x`, a 2x2 mean centred like the half-size grid; SIMD
//! on every target, checked by nc-checkasm). It codes as well as a smoother
//! [1 3 3 1] filter: 640x360 AV1 at 100 kbps scored at 720p, PSNR-Y /
//! MS-SSIM, box vs ffmpeg bilinear: Park Joy 20.03 / 0.623 vs 20.02 /
//! 0.622, Crowd Run 20.58 / 0.648 vs 20.59 / 0.640, Food Market 27.27 /
//! 0.790 vs 27.14 / 0.784 (docs/handoff/adaptive-resolution.md). Any other ratio, and the rare one-off resampling of
//! reference proxies, uses nc-dsp's scalar Lanczos-3 (`nc_dsp::resample`),
//! centre to centre in every plane.

use nc_common::{Picture, PlaneIndex};
use nc_dsp::Dsp;
use nc_dsp::resample::resample_plane;

/// The stream-size picture the caller writes into, when the coded
/// pictures are smaller.
#[derive(Debug)]
pub(crate) struct SourceScaler {
    input: Picture,
}

impl SourceScaler {
    /// A scaler for frames of the `stream` size coded at the `picture`
    /// size; `None` when the two are equal.
    pub(crate) fn between(
        (width, height): (usize, usize),
        picture: (usize, usize),
    ) -> nc_common::Result<Option<Self>> {
        if (width, height) == picture {
            return Ok(None);
        }
        Ok(Some(Self {
            input: Picture::new(width, height, 0)?,
        }))
    }

    /// The stream-size buffer the next frame is written into.
    pub(crate) fn input_mut(&mut self) -> &mut Picture {
        &mut self.input
    }

    /// The frame written into [`Self::input_mut`].
    pub(crate) fn input(&self) -> &Picture {
        &self.input
    }
}

/// The source frame `src` at the size of `dst`: [`Dsp::downscale_2x`]
/// for planes exactly twice the destination, else [`scale_picture`].
pub(crate) fn scale_source_picture(dsp: &Dsp, src: &Picture, dst: &mut Picture) {
    for plane in PlaneIndex::ALL {
        let (from, mut to) = (src.plane(plane).view(), dst.plane_mut(plane).view_mut());
        if (from.width(), from.height()) == (2 * to.width(), 2 * to.height()) {
            dsp.downscale_2x(&from, &mut to);
        } else {
            resample_plane(&from, &mut to);
        }
    }
}

/// Resample the visible planes of `src` into the visible planes of `dst`.
pub(crate) fn scale_picture(src: &Picture, dst: &mut Picture) {
    for plane in PlaneIndex::ALL {
        resample_plane(
            &src.plane(plane).view(),
            &mut dst.plane_mut(plane).view_mut(),
        );
    }
}
