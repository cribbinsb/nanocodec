//! Arbitrary packet input to the public VVC subset decoder.
#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut decoder = nc_vvc::Decoder::new();
    let _ = decoder.decode(data);
});
