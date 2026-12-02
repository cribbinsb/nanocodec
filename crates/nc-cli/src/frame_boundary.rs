//! The per-frame measurement boundary: one out-of-line call after each input
//! frame is fully handled (encoded, written, logged), and after each picture
//! `decode` shows (written), so a profiler can cut an encode's or a decode's
//! cost frame by frame without a patched build.
//!
//! `tools/dev/frame_cost.py` runs callgrind with
//! `--dump-after=*frame_boundary*frame_done*`: dump k then holds exactly the
//! work of input frame k (frame 0's dump also holds start-up), and the
//! frame's temporal layer comes from the `--rate-log` `temporal_layer`
//! column. The call does nothing else: its cost is one call per frame.

/// Marks the end of input frame (or shown picture) `index`. Never inlined, so the symbol stays
/// in release (fat LTO) builds for `--dump-after` to match; `black_box` keeps
/// the call from being folded away as empty.
#[inline(never)]
pub fn frame_done(index: u32) {
    std::hint::black_box(index);
}
