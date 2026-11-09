//! Official-corpus syntax fingerprints captured independently from `VVdeC`.
use super::*;
#[test]
#[ignore = "requires downloaded official VVC corpus"]
fn official_intra_syntax() {
    let root = std::env::var("NC_VVC_CORPUS")
        .unwrap_or_else(|_| "/home/mark/nanocodec-data/conformance/vvc/streams".into());
    let bytes = std::fs::read(format!(
        "{root}/CodingToolsSets_A_2/CodingToolsSets_A_2.bit"
    ))
    .unwrap();
    let mut sequence = None;
    let mut picture = None;
    let mut frames = 0;
    let (mut modes, mut coefficients) = (FNV_OFFSET, FNV_OFFSET);
    let mut blocks = 0;
    let mut residuals = FNV_OFFSET;
    for unit in nc_common::decode::annex_b_units(&bytes).unwrap() {
        let rbsp = nc_common::decode::unescape_rbsp(&unit[2..]).unwrap();
        match unit[1] >> 3 {
            15 => sequence = Some(Sequence::parse(&rbsp).unwrap()),
            16 => {
                picture =
                    Some(PictureParameters::parse(&rbsp, sequence.as_ref().unwrap()).unwrap());
            }
            kind @ (0..=3 | 7..=10) => {
                let s = sequence.as_ref().unwrap();
                let p = picture.as_ref().unwrap();
                let header = SliceHeader::parse(&rbsp, kind, s, p, None).unwrap();
                let mut units = parse(&rbsp, s, p, &header).unwrap();
                eprintln!("picture {frames}: {} coding units", units.len());
                for unit in &units {
                    if unit.channel == 0 {
                        fingerprint(
                            &mut modes,
                            [
                                unit.node.x as i32,
                                unit.node.y as i32,
                                i32::from(unit.luma_mode),
                            ],
                        );
                    }
                    for (plane, values) in unit
                        .levels
                        .iter()
                        .enumerate()
                        .filter(|(_, v)| !v.is_empty())
                    {
                        let shift = usize::from(plane != 0);
                        fingerprint(
                            &mut coefficients,
                            [
                                plane as i32,
                                (unit.node.x >> shift) as i32,
                                (unit.node.y >> shift) as i32,
                                (unit.node.width >> shift) as i32,
                                (unit.node.height >> shift) as i32,
                            ],
                        );
                        fingerprint(&mut coefficients, values.iter().copied());
                        blocks += 1;
                    }
                }
                inverse_residuals(&mut units, s, &header, &nc_dsp::Dsp::new());
                for unit in &units {
                    for (plane, values) in unit
                        .levels
                        .iter()
                        .enumerate()
                        .filter(|(_, v)| !v.is_empty())
                    {
                        let shift = usize::from(plane != 0);
                        fingerprint(
                            &mut residuals,
                            [
                                plane as i32,
                                (unit.node.x >> shift) as i32,
                                (unit.node.y >> shift) as i32,
                                (unit.node.width >> shift) as i32,
                                (unit.node.height >> shift) as i32,
                            ],
                        );
                        fingerprint(&mut residuals, values.iter().copied());
                    }
                }
                corruptions(&rbsp, s, p, &header);
                assert_eq!(units.len(), [1468, 1425][frames]);
                frames += 1;
            }
            _ => {}
        }
    }
    assert_eq!(frames, 2);
    // Independently captured from VVdeC d2614690, not from this decoder.
    // Fingerprints cover every nonzero TU's plane/geometry/signed levels and
    // every luma CU's location/direction, in bitstream order over both pictures.
    assert_eq!(blocks, 2051);
    // Reference residual blocks reordered by plane/location to CABAC order.
    assert_eq!(residuals, 0xb89b_6c0f_7277_be43);
    assert_eq!(coefficients, 0xe0af_9a8d_8806_93b5);
    assert_eq!(modes, 0x8e58_f1c6_5b14_7920);
}
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
fn fingerprint(hash: &mut u64, values: impl IntoIterator<Item = i32>) {
    for value in values {
        for byte in value.to_le_bytes() {
            *hash = (*hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}

fn corruptions(rbsp: &[u8], s: &Sequence, p: &PictureParameters, header: &SliceHeader) {
    for end in (header.payload_offset..rbsp.len() - 2).step_by(97) {
        assert!(
            parse(&rbsp[..end], s, p, header).is_err(),
            "accepted truncated slice at {end}"
        );
    }
    // Exercise corrupt arithmetic payloads with deterministic mutations;
    // a mutation may remain valid, but it must never panic or recurse
    // past the bounded coding-tree depth.
    let mut seed = 0x76c0_ffee_u32;
    for _ in 0..64 {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let mut corrupted = rbsp.to_vec();
        let index = header.payload_offset + seed as usize % (rbsp.len() - header.payload_offset);
        corrupted[index] ^= 1 << (seed >> 29);
        let _ = parse(&corrupted, s, p, header);
    }
}
