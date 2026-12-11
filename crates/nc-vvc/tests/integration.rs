//! The VVC backend: engine round trips and standard-decoder conformance.
//!
//! One test binary for the crate (`autotests = false`, one `[[test]]` in
//! Cargo.toml): a binary per file spent most of the test build linking.
//! `tools/ci/check_test_modules.py` fails if a `tests/*.rs` file is not a
//! module here, since Cargo would otherwise skip it silently.
mod conformance;
mod roundtrip;
mod unread_disposable;
