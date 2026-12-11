//! Deterministic floating-point transcendentals: the same bits on every
//! supported machine, ISA and operating system.
//!
//! The standard library's `f32::exp2`, `f64::ln`, `hypot`, `powf`, `sin` and
//! the rest call the platform's C maths library, whose results are not
//! specified to the last bit: two Ubuntu builds of the same glibc version
//! (amd64 and amd64v3) differ by one ulp on about 0.1 % of `exp2` inputs and
//! 13 % of `hypot` inputs, and aarch64, macOS and the browser differ again.
//! A rate-control or mode decision on a knife edge then codes a different
//! stream from the same binary and input on two machines (2026-12-11: AV1
//! slower, one held-out clip, PC against the AWS box). Every value that can
//! reach a stream decision is therefore computed here instead, from the
//! pure-Rust `libm` crate (MIT, a port of musl's maths; `THIRD_PARTY.md`),
//! pinned to one version and built with `force-soft-floats`, so its results
//! depend only on IEEE-754 basic operations (+, −, ×, ÷, square root, and
//! correctly rounded fused multiply-add). `powi` has its own
//! square-and-multiply loop: the standard one lowers to an LLVM intrinsic
//! whose multiplication order is not specified.
//!
//! What is shown (the fingerprint tests, 2026-12-11): identical bits for
//! finite inputs on x86-64 Linux, aarch64 Linux and macOS, and wasm32, in the
//! default floating-point environment (round to nearest, no flush to zero).
//! 32-bit x86 without SSE2 is refused at compile time: libm selects x87 code
//! there (its `exp2` among others), whose extended precision rounds
//! differently.
//!
//! Clippy's `disallowed-methods` (`clippy.toml`) refuses the standard
//! functions in the workspace; a function this trait lacks gets a `det_`
//! wrapper and a fingerprint here. Tools and statistics that never reach a
//! stream allow the standard ones by name.

#[cfg(all(target_arch = "x86", not(target_feature = "sse2")))]
compile_error!(
    "detmath: libm uses x87 code without SSE2, whose results differ from every other target"
);

/// The transcendental functions of `f32` and `f64`, computed
/// deterministically (see the module doc). Each `det_*` method stands in for
/// the standard method of the same name, within an ulp or two of it.
pub trait DetMath: Copy {
    /// e^self.
    #[must_use]
    fn det_exp(self) -> Self;
    /// 2^self.
    #[must_use]
    fn det_exp2(self) -> Self;
    /// e^self − 1, accurate near zero.
    #[must_use]
    fn det_exp_m1(self) -> Self;
    /// Natural logarithm.
    #[must_use]
    fn det_ln(self) -> Self;
    /// Base-2 logarithm.
    #[must_use]
    fn det_log2(self) -> Self;
    /// Base-10 logarithm.
    #[must_use]
    fn det_log10(self) -> Self;
    /// ln(1 + self), accurate near zero.
    #[must_use]
    fn det_ln_1p(self) -> Self;
    /// self^exponent.
    #[must_use]
    fn det_powf(self, exponent: Self) -> Self;
    /// self^exponent by square-and-multiply, in a fixed order.
    #[must_use]
    fn det_powi(self, exponent: i32) -> Self;
    /// √(self² + other²) without overflow or underflow.
    #[must_use]
    fn det_hypot(self, other: Self) -> Self;
    /// Sine (radians).
    #[must_use]
    fn det_sin(self) -> Self;
    /// Cosine (radians).
    #[must_use]
    fn det_cos(self) -> Self;
    /// Hyperbolic tangent.
    #[must_use]
    fn det_tanh(self) -> Self;
    /// Cube root.
    #[must_use]
    fn det_cbrt(self) -> Self;
}

/// `base^exponent` by binary exponentiation, in compiler-rt's
/// `__powidf2` order (so values the standard `powi` gave are kept), with a
/// negative exponent as the reciprocal of the positive power.
macro_rules! powi_impl {
    ($base:expr, $exponent:expr, $one:expr) => {{
        let mut base = $base;
        let mut remaining = $exponent.unsigned_abs();
        let mut result = $one;
        loop {
            if remaining & 1 == 1 {
                result *= base;
            }
            remaining >>= 1;
            if remaining == 0 {
                break;
            }
            base *= base;
        }
        if $exponent < 0 { $one / result } else { result }
    }};
}

impl DetMath for f64 {
    fn det_exp(self) -> f64 {
        libm::exp(self)
    }
    fn det_exp2(self) -> f64 {
        libm::exp2(self)
    }
    fn det_exp_m1(self) -> f64 {
        libm::expm1(self)
    }
    fn det_ln(self) -> f64 {
        libm::log(self)
    }
    fn det_log2(self) -> f64 {
        libm::log2(self)
    }
    fn det_log10(self) -> f64 {
        libm::log10(self)
    }
    fn det_ln_1p(self) -> f64 {
        libm::log1p(self)
    }
    fn det_powf(self, exponent: f64) -> f64 {
        libm::pow(self, exponent)
    }
    fn det_powi(self, exponent: i32) -> f64 {
        powi_impl!(self, exponent, 1.0_f64)
    }
    fn det_hypot(self, other: f64) -> f64 {
        libm::hypot(self, other)
    }
    fn det_sin(self) -> f64 {
        libm::sin(self)
    }
    fn det_cos(self) -> f64 {
        libm::cos(self)
    }
    fn det_tanh(self) -> f64 {
        libm::tanh(self)
    }
    fn det_cbrt(self) -> f64 {
        libm::cbrt(self)
    }
}

impl DetMath for f32 {
    fn det_exp(self) -> f32 {
        libm::expf(self)
    }
    fn det_exp2(self) -> f32 {
        libm::exp2f(self)
    }
    fn det_exp_m1(self) -> f32 {
        libm::expm1f(self)
    }
    fn det_ln(self) -> f32 {
        libm::logf(self)
    }
    fn det_log2(self) -> f32 {
        libm::log2f(self)
    }
    fn det_log10(self) -> f32 {
        libm::log10f(self)
    }
    fn det_ln_1p(self) -> f32 {
        libm::log1pf(self)
    }
    fn det_powf(self, exponent: f32) -> f32 {
        libm::powf(self, exponent)
    }
    fn det_powi(self, exponent: i32) -> f32 {
        powi_impl!(self, exponent, 1.0_f32)
    }
    fn det_hypot(self, other: f32) -> f32 {
        libm::hypotf(self, other)
    }
    fn det_sin(self) -> f32 {
        libm::sinf(self)
    }
    fn det_cos(self) -> f32 {
        libm::cosf(self)
    }
    fn det_tanh(self) -> f32 {
        libm::tanhf(self)
    }
    fn det_cbrt(self) -> f32 {
        libm::cbrtf(self)
    }
}

#[cfg(test)]
mod tests;
