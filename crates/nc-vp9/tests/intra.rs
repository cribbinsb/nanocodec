//! Native intra subset integration and malformed-input checks.
use nc_common::{Picture, yuv};
use nc_vp9::header::parse_keyframe;
use nc_vp9::intra::{decode_keyframe, encode_keyframe};

fn bytes(picture: &Picture) -> Vec<u8> {
    let mut output = Vec::new();
    yuv::write_frame(&mut output, picture).unwrap();
    output
}

fn source(width: usize, height: usize) -> Picture {
    let mut picture = Picture::new(width, height, 0).unwrap();
    let packed: Vec<_> = (0..picture.packed_frame_len())
        .map(|i| (i * 31 + i / 7) as u8)
        .collect();
    yuv::read_frame(&mut packed.as_slice(), &mut picture).unwrap();
    picture
}

#[test]
fn lossless_and_lossy_reconstruction_agree_at_superblock_edges() {
    for (width, height) in [(8, 8), (72, 40), (128, 72)] {
        let input = source(width, height);
        for qindex in [0, 1, 100, 255] {
            let encoded = encode_keyframe(&input, qindex).unwrap();
            let decoded = decode_keyframe(&encoded.packet).unwrap();
            assert_eq!(bytes(&decoded), bytes(&encoded.reconstruction));
            if qindex == 0 {
                assert_eq!(bytes(&decoded), bytes(&input));
            }
        }
    }
}

#[test]
fn rejects_unsupported_sizes_and_incomplete_coding() {
    assert!(encode_keyframe(&source(10, 8), 0).is_err());
    let encoded = encode_keyframe(&source(16, 16), 100).unwrap();
    let parsed = parse_keyframe(&encoded.packet).unwrap();
    let tile_start = encoded.packet.len() - parsed.tile.len();
    for length in 0..=tile_start {
        assert!(decode_keyframe(&encoded.packet[..length]).is_err());
    }
    assert!(decode_keyframe(&encoded.packet[..encoded.packet.len() / 2]).is_err());
}

#[test]
fn corrupt_packets_return_errors_or_bounded_pictures_without_panicking() {
    let encoded = encode_keyframe(&source(8, 8), 255).unwrap();
    for byte in 0..encoded.packet.len() {
        let mut packet = encoded.packet.clone();
        packet[byte] ^= 0xff;
        // Unknown syntax need not be decodable; the safety contract is no panic.
        let result = decode_keyframe(&packet);
        if let Ok(frame) = result {
            assert!(frame.width() <= 4096 && frame.height() <= 4096);
        }
    }
}

#[test]
fn forward_sequences_reset_references_and_preserve_lossless_pixels() {
    use nc_vp9::stream::{Decoder, Encoder};
    for (width, height) in [(8, 8), (72, 40), (128, 72)] {
        for qindex in [0, 100, 255] {
            let mut encoder = Encoder::new();
            let mut decoder = Decoder::new();
            for frame in 0..8 {
                let mut input = source(width, height);
                input
                    .plane_mut(nc_common::PlaneIndex::Y)
                    .view_mut()
                    .row_mut(0)[0] = frame * 30;
                let encoded = encoder.encode(&input, qindex, frame == 5).unwrap();
                assert_eq!(encoded.packet[0] & 4 == 0, frame == 0 || frame == 5);
                let decoded = decoder.decode(&encoded.packet).unwrap();
                assert_eq!(bytes(&decoded), bytes(&encoded.reconstruction));
                if qindex == 0 {
                    assert_eq!(bytes(&decoded), bytes(&input));
                }
                // A failed input must not discard the current reference.
                assert!(decoder.decode(&[]).is_err());
            }
        }
    }
}
