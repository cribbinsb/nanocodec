//! libFuzzer entry for the RTP receiver: raw datagrams through
//! `nc_rtp::Depacketizer`, as the C API and the browser module push them.
//!
//! The first byte selects the payload format and the options, the rest is
//! datagrams separated by `common::PACKET_SEPARATOR`.
#![no_main]
#![forbid(unsafe_code)]

mod common;

use libfuzzer_sys::fuzz_target;
use nc_rtp::{Depacketizer, DepacketizerConfig, PayloadFormat};

const FORMATS: [PayloadFormat; 5] = [
    PayloadFormat::H264,
    PayloadFormat::Hevc,
    PayloadFormat::Vvc,
    PayloadFormat::Av1,
    PayloadFormat::Vp9,
];
/// Bits of the first byte above the format index.
const DELIVER_AFTER_LOSS: u8 = 0x10;
const DESCRIPTOR: u8 = 0x20;
const SMALL_WINDOW: u8 = 0x40;

fuzz_target!(|data: &[u8]| {
    let Some((&options, data)) = data.split_first() else {
        return;
    };
    let format = FORMATS[usize::from(options & 0x0F) % FORMATS.len()];
    let mut config = DepacketizerConfig::new(format);
    config.deliver_after_loss = options & DELIVER_AFTER_LOSS != 0;
    config.dependency_descriptor_id = (options & DESCRIPTOR != 0).then_some(1);
    if options & SMALL_WINDOW != 0 {
        config.reorder_window = 2;
    }
    let mut receiver = Depacketizer::new(config);
    for datagram in common::packets(data) {
        // A malformed datagram is dropped; the stream goes on.
        let _ = receiver.push(datagram);
        while receiver.pop().is_some() {}
    }
    receiver.flush();
    while receiver.pop().is_some() {}
    std::hint::black_box((receiver.take_lost_frames(), receiver.stats()));
});
