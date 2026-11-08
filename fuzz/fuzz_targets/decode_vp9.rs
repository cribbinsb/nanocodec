//! Arbitrary packet input to the public VP9 subset decoder.
#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut decoder = nc_vp9::stream::Decoder::new();
    let _ = decoder.decode(data);
});
