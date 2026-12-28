//! nanocodec's AV1 backend.
//!
//! Implements [`nc_encoder::CodecBackend`] for AV1 Main profile, 8-bit
//! 4:2:0 (subset: `docs/ARCHITECTURE.md` §7): shown key frames and shown
//! inter frames predicted from one reference slot (the previous frame, the
//! engine's hierarchical-P reference with temporal-layer OBU extensions, or
//! the long-term reference), on square and rectangular partitions of 64x64
//! superblocks; directional, filter and chroma-from-luma intra; sub-pel
//! motion; trellis-quantised residuals with adaptive CDFs; deblocking and
//! CDEF; Wiener loop restoration. The decoder (`decoder/`) aims at full Main
//! profile conformance; the Main tools it does not decode yet are named in
//! `decoder/subset.rs` (docs/FAQ.md#conformance).
//!
//! Module map:
//! - `backend`: block and frame syntax, reconstruction — [`Av1Backend`];
//! - `obu`: OBU framing (temporal-layer extensions), sequence header
//!   (operating points) and frame headers (reference slots);
//! - `display_order`: order hints, hidden pictures and the units that show them;
//! - `modeinfo`: per-4x4 state of coded blocks (contexts, neighbours);
//! - `motion_field`: temporal vectors, kept and projected (both sides);
//! - `mvref`: the reference motion-vector list (`find_mv_stack`);
//! - `mvcoding`: motion-vector difference coding and its bit cost;
//! - `inter`: motion-compensated prediction;
//! - `cdef`: the CDEF loop filter and its strength choice;
//! - `grain`: film grain parameters from the texture coding removed;
//! - `cdf`: adaptive CDFs and the per-frame CDF context;
//! - `coeff`: coefficient coding and its contexts;
//! - `range_coder`: the symbol (range) encoder;
//! - `transform`, `quant`, `predict`: the signal path;
//! - `tables`: constants, mostly generated from libaom.
//!
//! Ported algorithms keep libaom attribution (BSD-2-Clause, Alliance for
//! Open Media) in their module docs; see `THIRD_PARTY.md`.

#![forbid(unsafe_code)]

mod backend;
mod block_size;
mod cdef;
mod cdef_map;
mod cdf;
mod cfl;
mod coeff;
mod decoder_range;
mod display_order;
mod grain;
mod inter;
mod intra;
mod loopfilter;
mod mds3;
mod modeinfo;
mod motion_field;
mod mvcoding;
mod mvref;
mod obu;
mod predict;
mod quant;
mod range_coder;
mod reference_store;
mod restoration;
mod scaled_reference;
mod scan_positions;
mod segment_id;
mod superres;
mod tables;
mod transform;
mod tx_partition;
mod tx_size;
mod tx_type;
mod warp_samples;

pub use backend::decoder::packet::PacketParser;
pub use backend::decoder::{
    Av1StreamExtractor, Decoder, ExtractedTemporalUnit, MAX_OPERATING_POINT,
    filter_temporal_unit_layers, lowest_spatial_operating_point, temporal_unit_layer,
    temporal_unit_layers,
};
pub use backend::{Av1Backend, FRAME_IDS_PARAM};
pub use display_order::temporal_units;
pub use grain::enable_film_grain;
pub use scan_positions::scan_positions;
