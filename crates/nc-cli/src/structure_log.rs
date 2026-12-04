//! `--structure-log`: per coded input frame, what the adaptive temporal structure's rule reads
//! (its running averages, the inheritance loss and quantizer trend) and the frame's own raw
//! motion signal, as CSV. For offline fitting of the layer decision
//! (`docs/handoff/layer-decision-model.md`); empty fields are values not yet measured.

use std::io::Write;

use nc_encoder::{StillObservation, StructureTrace};

/// The log's header row.
pub const HEADER: &str = "frame,pattern_layers,t_camera,t_compensable,t_still,t_repeat,t_static,\
t_still_motion,t_jitter,inheritance_loss,t_quantizer,camera,compensable,still,repeat,static,\
still_motion";

fn opt(value: Option<f32>) -> String {
    value.map_or_else(String::new, |v| format!("{v:.5}"))
}

/// Write frame `index`'s row.
pub fn write_row(log: &mut impl Write, index: u32, t: &StructureTrace) -> std::io::Result<()> {
    let last = t.last;
    let still_motion = last.and_then(|s| s.still).map(|s| match s {
        StillObservation::Unavailable => -1.0,
        StillObservation::Measured { motion } => motion,
    });
    writeln!(
        log,
        "{index},{},{:.5},{:.5},{:.5},{:.5},{:.5},{},{},{},{},{},{},{},{},{},{}",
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
    )
}
