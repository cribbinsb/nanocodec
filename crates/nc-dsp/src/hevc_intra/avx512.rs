//! ICL HEVC angular lines on the shared VBMI run and 32-word planar graph.
//! Small planar blocks retain their natural four/eight/sixteen-word lanes.
use super::{HevcIntraFns, PlanarEdges, lanes};
use crate::simd::{
    avx2::{I16x4, I16x8, I16x16},
    avx512_i16::I16x32,
};

pub(crate) const KERNELS: HevcIntraFns = HevcIntraFns { angular, planar };

#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vbmi")]
unsafe fn angular(refs: &[u8], n: usize, angle: i32, out: &mut [u8]) {
    // SAFETY: ICL enabled, validated block and angular references.
    unsafe { super::angular_lines::<crate::intra_runs::avx512::Avx512Runs>(refs, n, angle, out) }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn planar(edges: &PlanarEdges<'_>, n: usize, out: &mut [u8]) {
    // SAFETY: enabled ISA, and each selected lane count divides the side.
    unsafe {
        match n {
            4 => lanes::planar::<I16x4>(edges, n, out),
            8 => lanes::planar::<I16x8>(edges, n, out),
            16 => lanes::planar::<I16x16>(edges, n, out),
            _ => lanes::planar::<I16x32>(edges, n, out),
        }
    }
}
