//! Container output (`--output` ending `.mp4`, `.m4v`, `.mkv` or `.webm`):
//! the encoder's units, each with its real presentation time, through
//! `nc_mux`.
//!
//! Raw Annex-B carries no timestamps: an input frame the encoder holds
//! (`nc_encoder` `hold.rs`) leaves no trace in it, so a raw stream of a
//! repeat-frame source plays fast once remuxed at its nominal rate. A
//! container keeps every coded frame's time, the held time included.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use nc_encoder::{Codec, FrameRate};
use nc_mux::{Container, FileWriter, Movie, VideoPacket, VideoTrack};

/// The container `path`'s extension names, if any; an error when it cannot
/// carry `codec`.
pub(crate) fn container_for(path: &Path, codec: Codec) -> Result<Option<Container>, String> {
    let container = Container::from_path(path);
    if let Some(container) = container {
        container.check(codec).map_err(|e| e.to_string())?;
    }
    Ok(container)
}

/// The units presentation times count: `units_per_second` per second, each
/// time `unit` of them (frame `n` of a nominal 30000/1001 stream is at
/// `n` x 1001 of 30000 per second).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TimeBase {
    /// Ticks per second.
    pub units_per_second: u32,
    /// Ticks per time value.
    unit: u32,
}

impl TimeBase {
    /// One time value per nominal frame of `rate`.
    pub(crate) fn frames(rate: FrameRate) -> Self {
        Self {
            units_per_second: rate.num,
            unit: rate.den,
        }
    }

    /// Microsecond time values.
    pub(crate) const MICROSECONDS: Self = Self {
        units_per_second: 1_000_000,
        unit: 1,
    };

    /// `pts` in ticks; past every time a container takes, its largest.
    fn ticks(self, pts: u64) -> i64 {
        i64::try_from(pts.saturating_mul(u64::from(self.unit))).unwrap_or(i64::MAX)
    }
}

/// A container file being written.
pub(crate) struct Writer {
    file: FileWriter<BufWriter<File>>,
    time_base: TimeBase,
}

impl Writer {
    /// Create `path` for `container` with `track`, whose time scale is
    /// `time_base`'s.
    pub(crate) fn create(
        path: &Path,
        container: Container,
        track: VideoTrack,
        time_base: TimeBase,
    ) -> Result<Self, String> {
        if crate::stdio::is_stdio(path) {
            return Err(
                "MP4 and Matroska output need a file (headers are completed at the end)".into(),
            );
        }
        let file = File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let file = FileWriter::new(BufWriter::new(file), container, Movie::new(track))
            .map_err(|e| e.to_string())?;
        Ok(Self { file, time_base })
    }

    /// Append the encoder's unit `data`, presented at `pts`.
    pub(crate) fn write_frame(&mut self, data: &[u8], pts: u64, key: bool) -> Result<(), String> {
        let packet = VideoPacket::new(data, self.time_base.ticks(pts), key);
        self.file.write_video(&packet).map_err(|e| e.to_string())
    }

    /// Complete the file; the last frame shows until `end_pts`.
    pub(crate) fn finish(self, end_pts: u64) -> Result<(), String> {
        let end = self.time_base.ticks(end_pts);
        self.file.finish(end).map(drop).map_err(|e| e.to_string())
    }
}
