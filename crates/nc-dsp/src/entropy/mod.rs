//! Entropy-coding kernels: AV1's (and AV2's) arithmetic-decoder symbol
//! kernels ([`av1_symbol`]) and AV1's coefficient-base contexts of dense
//! transforms (`av1_level_map`).

#[allow(unsafe_code)]
pub(crate) mod av1_level_map;
pub mod av1_symbol;
