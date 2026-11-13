//! Arbitrary packet and Annex-B sequence input to the public VVC decoder.
#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut decoder = nc_vvc::Decoder::new();
    let _ = decoder.decode(data);

    // Use the shared framing and public streaming API: every supported VCL
    // type, separate picture headers and metadata reach the same stateful
    // path as playback. In particular CRA/GDR must not be mistaken for headers.
    let mut decoder = nc_vvc::Decoder::new();
    if let Ok(units) = nc_common::decode::annex_b_units(data) {
        for nal in units {
            let _ = decoder.push_nal(nal);
            while decoder.next_output().is_some() {}
        }
        let _ = decoder.flush();
        while decoder.next_output().is_some() {}
    }
});
