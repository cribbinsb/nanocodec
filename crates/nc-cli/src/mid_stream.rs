//! The encoder's mid-stream changes, as a live caller makes them between
//! frames: `--rate-change`, `--resize`, `--key-interval-change`,
//! `--intra-refresh-change` and `--keyframe`, parsed and applied before the input frame each names.

use nc_encoder::{CodecBackend, Encoder, IntraRefresh};

use crate::{EncodeArgs, rate_control};

/// Every `--resize FRAME:WxH`, in frame order.
pub(crate) fn parse_resizes(args: &[String]) -> Result<Vec<(u32, usize, usize)>, String> {
    let mut resizes = args
        .windows(2)
        .filter(|pair| pair[0] == "--resize")
        .map(|pair| {
            let spec = pair[1].as_str();
            let bad = || format!("bad --resize {spec} (FRAME:WxH)");
            let (frame, size) = spec.split_once(':').ok_or_else(bad)?;
            let (width, height) = size.split_once('x').ok_or_else(bad)?;
            Ok((
                frame.parse().map_err(|_| bad())?,
                width.parse().map_err(|_| bad())?,
                height.parse().map_err(|_| bad())?,
            ))
        })
        .collect::<Result<Vec<_>, String>>()?;
    resizes.sort_unstable();
    Ok(resizes)
}

/// Every `--intra-refresh-change FRAME:FRAMES`, in frame order.
pub(crate) fn parse_refresh_changes(args: &[String]) -> Result<Vec<(u32, u32)>, String> {
    parse_frame_counts(args, "--intra-refresh-change")
}

/// Every `--key-interval-change FRAME:N`, in frame order.
pub(crate) fn parse_key_interval_changes(args: &[String]) -> Result<Vec<(u32, u32)>, String> {
    parse_frame_counts(args, "--key-interval-change")
}

/// Every `flag FRAME:FRAMES`, in frame order.
fn parse_frame_counts(args: &[String], flag: &str) -> Result<Vec<(u32, u32)>, String> {
    let mut changes = args
        .windows(2)
        .filter(|pair| pair[0] == flag)
        .map(|pair| {
            let spec = pair[1].as_str();
            let bad = || format!("bad {flag} {spec} (FRAME:FRAMES)");
            let (frame, frames) = spec.split_once(':').ok_or_else(bad)?;
            Ok((
                frame.parse().map_err(|_| bad())?,
                frames.parse().map_err(|_| bad())?,
            ))
        })
        .collect::<Result<Vec<_>, String>>()?;
    changes.sort_unstable();
    Ok(changes)
}

/// Every `--keyframe FRAME`, in frame order.
pub(crate) fn parse_keyframes(args: &[String]) -> Result<Vec<u32>, String> {
    let mut frames = args
        .windows(2)
        .filter(|pair| pair[0] == "--keyframe")
        .map(|pair| {
            pair[1]
                .parse()
                .map_err(|_| format!("bad --keyframe {} (FRAME)", pair[1]))
        })
        .collect::<Result<Vec<u32>, String>>()?;
    frames.sort_unstable();
    Ok(frames)
}

/// The mid-stream changes (`--rate-change`, `--resize`, `--intra-refresh-change`,
/// `--key-interval-change`, `--keyframe`) still to apply.
pub(crate) struct PendingChanges<'a> {
    rate: std::iter::Peekable<std::slice::Iter<'a, rate_control::RateChange>>,
    resize: std::iter::Peekable<std::slice::Iter<'a, (u32, usize, usize)>>,
    refresh: std::iter::Peekable<std::slice::Iter<'a, (u32, u32)>>,
    key_interval: std::iter::Peekable<std::slice::Iter<'a, (u32, u32)>>,
    keyframes: std::iter::Peekable<std::slice::Iter<'a, u32>>,
}

impl<'a> PendingChanges<'a> {
    pub(crate) fn new(args: &'a EncodeArgs) -> Self {
        Self {
            rate: args.rate_changes.iter().peekable(),
            resize: args.resizes.iter().peekable(),
            refresh: args.refresh_changes.iter().peekable(),
            key_interval: args.key_interval_changes.iter().peekable(),
            keyframes: args.keyframes.iter().peekable(),
        }
    }

    /// Apply the changes due before input frame `index`.
    pub(crate) fn apply<B: CodecBackend>(
        &mut self,
        index: u32,
        encoder: &mut Encoder<B>,
    ) -> Result<(), String> {
        while let Some(change) = self.rate.next_if(|change| change.frame <= index) {
            encoder
                .set_rate_control(change.config)
                .map_err(|error| error.to_string())?;
        }
        while let Some(&(_, width, height)) = self.resize.next_if(|resize| resize.0 <= index) {
            encoder
                .set_resolution(width, height)
                .map_err(|error| error.to_string())?;
        }
        while let Some(&(_, frames)) = self.refresh.next_if(|change| change.0 <= index) {
            let refresh = (frames > 0).then_some(IntraRefresh { period: frames });
            encoder
                .set_intra_refresh(refresh)
                .map_err(|error| error.to_string())?;
        }
        while let Some(&(_, frames)) = self.key_interval.next_if(|change| change.0 <= index) {
            encoder
                .set_key_interval(frames)
                .map_err(|error| error.to_string())?;
        }
        // A request, as BrowserEncoder::request_keyframe: rate-control history is kept.
        if self.keyframes.next_if(|&&frame| frame <= index).is_some() {
            while self.keyframes.next_if(|&&frame| frame <= index).is_some() {}
            encoder.request_keyframe();
        }
        Ok(())
    }
}
