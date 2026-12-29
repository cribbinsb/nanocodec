//! `--anchor-log`: where a reader may begin. One CSV row `frame,kind` for every key frame,
//! anchor and small anchor (`nc_encoder::FrameMetadata::anchor`, `small_anchor`), `frame` counting input frames: the
//! stream itself does not say which of its pictures are anchors.

use std::io::Write;
use std::path::Path;

use nc_encoder::{FrameMetadata, FrameType};

use crate::stdio;

/// The log, where one is asked for.
pub(crate) struct AnchorLog(Option<stdio::Output>);

impl AnchorLog {
    pub(crate) fn create(path: Option<&Path>) -> Result<Self, String> {
        let mut out = path.map(stdio::create).transpose()?;
        if let Some(out) = &mut out {
            writeln!(out, "frame,kind").map_err(|e| e.to_string())?;
        }
        Ok(Self(out))
    }

    /// A unit whose picture is `shows` was written. Rows are few: each is flushed.
    pub(crate) fn write(&mut self, shows: &FrameMetadata) -> Result<(), String> {
        let kind = match &shows.frame_type {
            FrameType::Key => "key",
            _ if shows.anchor => "anchor",
            _ if shows.small_anchor => "small_anchor",
            FrameType::Inter => return Ok(()),
        };
        let Some(out) = &mut self.0 else {
            return Ok(());
        };
        writeln!(out, "{},{kind}", shows.input)
            .and_then(|()| out.flush())
            .map_err(|e| e.to_string())
    }
}
