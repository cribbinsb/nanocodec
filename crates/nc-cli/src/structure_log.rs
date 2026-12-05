//! `--structure-log`: per coded input frame, what the adaptive temporal structure's rule reads
//! (its running averages, the inheritance loss and quantizer trend) and the frame's own raw
//! motion signal, as CSV. For offline fitting of the layer decision
//! (`docs/handoff/layer-decision-model.md`); empty fields are values not yet measured.

use std::io::Write;
use std::path::Path;

use nc_encoder::{StillObservation, StructureTrace};

use crate::stdio::{self, Output};

/// The log, when `--structure-log` asked for one.
pub(crate) struct StructureLog(Option<Output>);

impl StructureLog {
    /// The log at `path` with its header written; nothing without a path.
    pub(crate) fn open(path: Option<&Path>) -> Result<Self, String> {
        let mut log = path.map(stdio::create).transpose()?;
        if let Some(log) = &mut log {
            writeln!(log, "{HEADER}").map_err(|error| error.to_string())?;
        }
        Ok(Self(log))
    }

    /// Frame `index`'s row, its trace taken only when the log is open.
    pub(crate) fn row(
        &mut self,
        index: u32,
        trace: impl FnOnce() -> StructureTrace,
    ) -> Result<(), String> {
        match &mut self.0 {
            Some(log) => write_row(log, index, &trace()).map_err(|error| error.to_string()),
            None => Ok(()),
        }
    }

    /// Flush the log.
    pub(crate) fn finish(&mut self) -> Result<(), String> {
        self.0
            .as_mut()
            .map_or(Ok(()), |log| log.flush().map_err(|error| error.to_string()))
    }
}

/// The log's header row.
pub(crate) const HEADER: &str = "frame,pattern_layers,t_camera,t_compensable,t_still,t_repeat,t_static,\
t_still_motion,t_jitter,inheritance_loss,t_quantizer,camera,compensable,still,repeat,static,\
still_motion,ev_moving,ev_support,ev_competitive,ev_isolated,ev_sad_gain";

fn opt(value: Option<f32>) -> String {
    value.map_or_else(String::new, |v| format!("{v:.5}"))
}

/// Write frame `index`'s row.
fn write_row(log: &mut impl Write, index: u32, t: &StructureTrace) -> std::io::Result<()> {
    let last = t.last;
    let evidence = last.and_then(|s| s.evidence);
    let still_motion = last.and_then(|s| s.still).map(|s| match s {
        StillObservation::Unavailable => -1.0,
        StillObservation::Measured { motion } => motion,
    });
    writeln!(
        log,
        "{index},{},{:.5},{:.5},{:.5},{:.5},{:.5},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
        t.pattern_layers,
        t.camera_motion,
        t.compensable,
        t.still_fraction,
        t.repeat_share,
        t.static_fraction,
        opt(t.still_motion),
        opt(t.camera_jitter),
        opt(t.inheritance_loss),
        opt(t.quantizer),
        opt(last.map(|s| s.camera_motion)),
        opt(last.and_then(|s| s.compensable)),
        opt(last.and_then(|s| s.still_fraction)),
        last.and_then(|s| s.repeat)
            .map_or("", |r| if r { "1" } else { "0" }),
        opt(last.and_then(|s| s.static_fraction)),
        opt(still_motion),
        opt(evidence.map(|e| e.moving)),
        opt(evidence.map(|e| e.support)),
        opt(evidence.map(|e| e.competitive)),
        opt(evidence.map(|e| e.isolated)),
        opt(evidence.map(|e| e.sad_gain)),
    )
}
