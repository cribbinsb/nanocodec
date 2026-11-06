//! Instruction-set selection.
//!
//! x86-64 detects AVX2 at run time. `AArch64` always has NEON. WebAssembly has
//! no run-time detection: SIMD128 is available exactly when the crate was
//! compiled with `-C target-feature=+simd128`.

use std::fmt;

/// An instruction set a kernel implementation targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Isa {
    /// Portable Rust; the reference every other implementation must match.
    Scalar,
    /// x86-64 AVX2 (implies SSE4.1/SSSE3).
    Avx2,
    /// `AArch64` Advanced SIMD.
    Neon,
    /// WebAssembly 128-bit SIMD.
    Simd128,
}

impl Isa {
    /// Every ISA, scalar first.
    pub const ALL: [Isa; 4] = [Isa::Scalar, Isa::Avx2, Isa::Neon, Isa::Simd128];

    /// Whether this ISA can run here (this CPU, this build).
    #[must_use]
    pub fn is_supported(self) -> bool {
        match self {
            Isa::Scalar => true,
            Isa::Avx2 => avx2_supported(),
            Isa::Neon => cfg!(target_arch = "aarch64"),
            Isa::Simd128 => cfg!(all(target_arch = "wasm32", target_feature = "simd128")),
        }
    }

    /// The fastest supported ISA.
    #[must_use]
    pub fn best() -> Isa {
        [Isa::Avx2, Isa::Neon, Isa::Simd128]
            .into_iter()
            .find(|isa| isa.is_supported())
            .unwrap_or(Isa::Scalar)
    }

    /// Short lowercase name, for logs and benchmark tables.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Isa::Scalar => "scalar",
            Isa::Avx2 => "avx2",
            Isa::Neon => "neon",
            Isa::Simd128 => "simd128",
        }
    }
}

impl fmt::Display for Isa {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[cfg(target_arch = "x86_64")]
fn avx2_supported() -> bool {
    std::arch::is_x86_feature_detected!("avx2")
}

#[cfg(not(target_arch = "x86_64"))]
fn avx2_supported() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::Isa;

    #[test]
    fn scalar_is_always_supported_and_best_is_supported() {
        assert!(Isa::Scalar.is_supported());
        assert!(Isa::best().is_supported());
    }
}
