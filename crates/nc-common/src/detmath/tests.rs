//! Pins every `DetMath` function bit for bit, so a platform, compiler or
//! `libm` upgrade that changes one result fails here instead of changing a
//! stream. The same tests run on x86-64, aarch64 and wasm32.

use super::DetMath;
use crate::{FNV1A_OFFSET, SplitMix64, fnv1a_step};

/// Inputs per function and float type.
const INPUTS: usize = 4096;

/// A uniform value in `[low, high)` from 53 random bits.
fn uniform(rng: &mut SplitMix64, low: f64, high: f64) -> f64 {
    #[allow(clippy::cast_precision_loss, reason = "53 bits are exact in f64")]
    let unit = (rng.next_u64() >> 11) as f64 / (1_u64 << 53) as f64;
    low + unit * (high - low)
}

/// A `powi` exponent from a draw in `[-8, 9)`, of either float type.
fn exponent(draw: impl Into<f64>) -> i32 {
    #[allow(clippy::cast_possible_truncation, reason = "a small exponent draw")]
    let whole = draw.into().floor() as i32;
    whole
}

/// The FNV-1a fold of `f(a, b)`'s bits over `INPUTS` inputs drawn from
/// `a_range` and `b_range` (seeded by `seed`), for one float type.
macro_rules! fingerprint {
    ($ty:ty, $bits:ty, $seed:expr, $a_range:expr, $b_range:expr, $f:expr) => {{
        let mut rng = SplitMix64::new($seed);
        let mut hash = FNV1A_OFFSET;
        for _ in 0..INPUTS {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "f32 inputs are rounded draws"
            )]
            let a = uniform(&mut rng, $a_range.0, $a_range.1) as $ty;
            #[allow(
                clippy::cast_possible_truncation,
                reason = "f32 inputs are rounded draws"
            )]
            let b = uniform(&mut rng, $b_range.0, $b_range.1) as $ty;
            let value: $ty = $f(a, b);
            hash = fnv1a_step(hash, u64::from(value.to_bits() as $bits));
        }
        hash
    }};
}

/// Each function's fingerprint over its domain, for f64 then f32.
#[allow(clippy::too_many_lines, reason = "one line per function and type")]
fn fingerprints() -> Vec<(&'static str, u64)> {
    const UNUSED: (f64, f64) = (0.0, 1.0);
    macro_rules! both {
        ($out:ident, $name:literal, $seed:expr, $a:expr, $b:expr, $f:expr) => {
            $out.push((
                concat!($name, " f64"),
                fingerprint!(f64, u64, $seed, $a, $b, $f),
            ));
            $out.push((
                concat!($name, " f32"),
                fingerprint!(f32, u32, $seed, $a, $b, $f),
            ));
        };
    }
    let mut out = Vec::new();
    both!(out, "exp", 1, (-40.0, 40.0), UNUSED, |a: _, _| {
        DetMath::det_exp(a)
    });
    both!(out, "exp2", 2, (-40.0, 40.0), UNUSED, |a: _, _| {
        DetMath::det_exp2(a)
    });
    both!(out, "exp_m1", 3, (-2.0, 2.0), UNUSED, |a: _, _| {
        DetMath::det_exp_m1(a)
    });
    both!(
        out,
        "ln",
        4,
        (1e-6, 1e6),
        UNUSED,
        |a: _, _| DetMath::det_ln(a)
    );
    both!(out, "log2", 5, (1e-6, 4.0), UNUSED, |a: _, _| {
        DetMath::det_log2(a)
    });
    both!(out, "log10", 6, (1e-3, 1e9), UNUSED, |a: _, _| {
        DetMath::det_log10(a)
    });
    both!(out, "ln_1p", 7, (-0.9, 10.0), UNUSED, |a: _, _| {
        DetMath::det_ln_1p(a)
    });
    both!(
        out,
        "powf",
        8,
        (1e-3, 100.0),
        (-4.0, 4.0),
        DetMath::det_powf
    );
    both!(out, "powi", 9, (-4.0, 4.0), (-8.0, 9.0), |a: _, b: _| {
        DetMath::det_powi(a, exponent(b))
    });
    both!(
        out,
        "hypot",
        10,
        (-1e3, 1e3),
        (-1e3, 1e3),
        DetMath::det_hypot
    );
    both!(out, "sin", 11, (-10.0, 10.0), UNUSED, |a: _, _| {
        DetMath::det_sin(a)
    });
    both!(out, "cos", 12, (-10.0, 10.0), UNUSED, |a: _, _| {
        DetMath::det_cos(a)
    });
    both!(out, "tanh", 13, (-10.0, 10.0), UNUSED, |a: _, _| {
        DetMath::det_tanh(a)
    });
    both!(out, "cbrt", 14, (-1e3, 1e3), UNUSED, |a: _, _| {
        DetMath::det_cbrt(a)
    });
    out
}

/// The fingerprints this crate's `libm` gives (x86-64, aarch64 and wasm32
/// alike); regenerate from the failure message only for a deliberate change.
const EXPECTED: [(&str, u64); 28] = [
    ("exp f64", 0xa1aa_6f29_935d_d369),
    ("exp f32", 0xe23c_d75e_aa04_0028),
    ("exp2 f64", 0xe00a_c717_a4c0_15da),
    ("exp2 f32", 0xe055_e7df_947f_c4fd),
    ("exp_m1 f64", 0x5c35_d16d_1150_3b23),
    ("exp_m1 f32", 0xda5d_fc88_e29f_63b3),
    ("ln f64", 0x07d7_62ab_0e8c_b4f5),
    ("ln f32", 0x8174_2ab3_ea3b_64e6),
    ("log2 f64", 0x0258_e5cf_ecf3_2c87),
    ("log2 f32", 0xe194_b33c_0b1b_6837),
    ("log10 f64", 0x15de_8278_4a89_b95e),
    ("log10 f32", 0x1816_5156_b9d6_0764),
    ("ln_1p f64", 0x65d0_c407_5f69_4015),
    ("ln_1p f32", 0xb766_8cc1_b89b_79a6),
    ("powf f64", 0x2506_6b71_a035_acb9),
    ("powf f32", 0x131a_56bf_245b_c6c4),
    ("powi f64", 0xc4f4_3c4e_2b40_5644),
    ("powi f32", 0xdd94_2b47_3845_a088),
    ("hypot f64", 0x2270_9644_ecd6_8358),
    ("hypot f32", 0xf148_d976_3d05_b739),
    ("sin f64", 0x30bb_6de8_6223_cc0b),
    ("sin f32", 0x8bd6_4a73_3657_8b42),
    ("cos f64", 0xc851_85b4_feeb_35d1),
    ("cos f32", 0x685f_7fb1_3d56_c832),
    ("tanh f64", 0x7f19_2cce_63e4_b587),
    ("tanh f32", 0x130e_8d96_0da8_49c4),
    ("cbrt f64", 0x8c9e_50b6_aaf6_83c8),
    ("cbrt f32", 0xe6bc_445d_a9bb_8627),
];

#[test]
fn every_function_gives_its_pinned_bits() {
    let actual = fingerprints();
    let listing = actual
        .iter()
        .map(|(name, hash)| format!("    (\"{name}\", {hash:#018x}),"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        actual.iter().eq(EXPECTED.iter()),
        "fingerprints changed; now:\n{listing}"
    );
}

/// Inputs on which the PC's and the AWS box's glibc 2.43 builds (amd64 and
/// amd64v3) gave results one ulp apart (2026-12-11), with the bits this
/// module gives for them on every platform.
#[test]
fn inputs_where_system_libms_disagreed_are_pinned() {
    // (input bits, result bits)
    let exp2_cases: [(u64, u64); 4] = [
        (0xc017_fbb3_bed6_367a, 0x3f90_0bee_feba_8425),
        (0xc017_c126_9392_9975, 0x3f90_b203_dbb6_ed48),
        (0xbf81_97bd_2087_5f04, 0x3fef_cf5e_1626_e7de),
        (0xc009_60b5_b7dd_517f, 0x3fbc_6631_fdaa_0ddb),
    ];
    let hypot_cases: [((u64, u64), u64); 4] = [
        (
            (0x3f73_1550_ca1c_ef24, 0x3ff0_05b9_983c_a248),
            0x3ff0_05c4_f585_c254,
        ),
        (
            (0x3f78_b1dd_5d3d_c8b8, 0x3ff0_0768_8f35_9289),
            0x3ff0_077b_9504_13f7,
        ),
        (
            (0x3fb9_fd15_69f4_9060, 0x3ff0_7cbe_cd2f_c91b),
            0x3ff0_912d_b4ee_df67,
        ),
        (
            (0x3fcd_dd2a_e8e1_d649, 0x3ff1_1eb1_9bee_de70),
            0x3ff1_85ac_5672_28b6,
        ),
    ];
    let exp2_actual: Vec<u64> = exp2_cases
        .iter()
        .map(|&(x, _)| f64::from_bits(x).det_exp2().to_bits())
        .collect();
    let hypot_actual: Vec<u64> = hypot_cases
        .iter()
        .map(|&((x, y), _)| f64::from_bits(x).det_hypot(f64::from_bits(y)).to_bits())
        .collect();
    assert!(
        exp2_cases
            .iter()
            .map(|c| c.1)
            .eq(exp2_actual.iter().copied())
            && hypot_cases
                .iter()
                .map(|c| c.1)
                .eq(hypot_actual.iter().copied()),
        "exp2 now {exp2_actual:#018x?}, hypot now {hypot_actual:#018x?}"
    );
}

#[test]
fn powi_matches_repeated_multiplication_for_small_exponents() {
    let x = 1.7_f64;
    assert_eq!(x.det_powi(0), 1.0);
    assert_eq!(x.det_powi(1), x);
    assert_eq!(x.det_powi(2), x * x);
    assert_eq!(x.det_powi(3), x * (x * x));
    assert_eq!(x.det_powi(-2), 1.0 / (x * x));
}
