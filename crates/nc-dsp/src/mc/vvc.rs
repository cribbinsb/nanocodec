//! H.266 decoder-side inter tools on prepared predictions: bidirectional
//! optical flow ([`bdof`]), motion-vector refinement ([`dmvr`]), prediction
//! refinement with optical flow ([`optical_flow`]), geometric-partition masks
//! ([`geo`]) and their per-instance SIMD dispatch ([`refinement`]).

pub(crate) mod bdof;
pub(crate) mod dmvr;
pub(crate) mod geo;
pub(crate) mod optical_flow;
pub(crate) mod refinement;
