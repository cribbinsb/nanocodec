//! H.266 §7.3.10 coding-unit and DC-only residual syntax.
//!
//! Binarization checked against `VVenC` `CABACWriter` (BSD-3-Clause-Clear;
//! see `THIRD_PARTY.md`). One CU/TU per CTU; no partition bins are present.
use crate::{cabac::CabacWriter, contexts::Contexts};

pub(crate) fn block(w: &mut CabacWriter, c: &mut Contexts, levels: [i32; 3]) {
    w.encode_bin(&mut c.mpm, true);
    w.encode_bin(&mut c.planar, true);
    w.encode_bypass(0, 1); // DC is MPM index 1 when every neighbour is DC.
    w.encode_bin(&mut c.chroma_mode, false); // derived luma mode
    w.encode_bin(&mut c.cbf_cb, levels[1] != 0);
    w.encode_bin(&mut c.cbf_cr[usize::from(levels[1] != 0)], levels[2] != 0);
    w.encode_bin(&mut c.cbf_y, levels[0] != 0);
    for (plane, level) in levels.into_iter().enumerate() {
        if level != 0 {
            residual(w, c, usize::from(plane != 0), level);
        }
    }
}

fn residual(w: &mut CabacWriter, c: &mut Contexts, channel: usize, level: i32) {
    w.encode_bin(&mut c.last_x[channel], false);
    w.encode_bin(&mut c.last_y[channel], false);
    let magnitude = level.unsigned_abs();
    w.encode_bin(&mut c.greater1[channel], magnitude > 1);
    if magnitude > 1 {
        w.encode_bin(&mut c.parity[channel], magnitude & 1 != 0);
        w.encode_bin(&mut c.greater2[channel], magnitude > 3);
        if magnitude > 3 {
            remainder(w, (magnitude - 4) >> 1);
        }
    }
    w.encode_bypass(u32::from(level < 0), 1);
}

/// §9.3.3.11: Rice parameter zero, cutoff five; the DC template is empty.
fn remainder(w: &mut CabacWriter, value: u32) {
    const CUTOFF: u32 = 5;
    if value < CUTOFF {
        w.encode_bypass((1 << (value + 1)) - 2, value + 1);
    } else {
        let code = value - CUTOFF;
        let prefix = (code + 1).ilog2();
        w.encode_bypass((1 << (prefix + CUTOFF)) - 1, prefix + CUTOFF);
        w.encode_bypass(code - ((1 << prefix) - 1), prefix + 1);
    }
}
