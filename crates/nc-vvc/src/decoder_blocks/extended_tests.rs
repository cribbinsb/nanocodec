//! Downloaded-corpus checks for extended intra syntax.
use super::*;
#[test]
#[ignore = "requires downloaded official VVC corpus"]
fn official_extended_intra_syntax() {
    let root = std::env::var("NC_VVC_CORPUS")
        .unwrap_or_else(|_| "/home/mark/nanocodec-data/conformance/vvc/streams".into());
    for name in ["LOSSLESS_A_3", "QUANT_D_4", "QUANT_C_2"] {
        let bytes = std::fs::read(format!("{root}/{name}/{name}.bit")).unwrap();
        let (mut sequence, mut picture) = (None, None);
        for nal in nc_common::decode::annex_b_units(&bytes).unwrap() {
            let rbsp = nc_common::decode::unescape_rbsp(&nal[2..]).unwrap();
            match nal[1] >> 3 {
                15 => sequence = Some(Sequence::parse(&rbsp).unwrap()),
                16 => {
                    picture =
                        Some(PictureParameters::parse(&rbsp, sequence.as_ref().unwrap()).unwrap());
                }
                kind @ (0..=3 | 7..=10) => {
                    let (s, p) = (sequence.as_ref().unwrap(), picture.as_ref().unwrap());
                    let header = SliceHeader::parse(&rbsp, kind, s, p, None).unwrap();
                    let mut units =
                        parse(&rbsp, s, p, &header).unwrap_or_else(|e| panic!("{name}: {e:?}"));
                    eprintln!("{name}: {} units", units.len());
                    eprintln!(
                        "MRL {} MIP {}",
                        units.iter().filter(|u| u.reference_line != 0).count(),
                        units.iter().filter(|u| u.mip.is_some()).count()
                    );
                    let dsp = nc_dsp::Dsp::new();
                    inverse_residuals(&mut units, s, &header, &dsp);
                    let mut decoded = reconstruct(
                        &units,
                        s,
                        p.dimensions.map(|v| v as usize),
                        header.picture.joint_sign,
                        &[],
                        &dsp,
                    )
                    .unwrap();
                    if name == "LOSSLESS_A_3" {
                        super::inter_tests::compare_blocks(&decoded, &units, 0);
                    }
                    deblock(&mut decoded, &units, s, &header, &dsp);
                    let mut hash = 0xcbf2_9ce4_8422_2325u64;
                    for plane in nc_common::PlaneIndex::ALL {
                        let view = decoded.plane(plane).view();
                        for y in 0..view.height() {
                            for &byte in view.row(y) {
                                hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
                            }
                        }
                    }
                    // Complete first-picture output captured independently from VVdeC.
                    assert_eq!(
                        hash,
                        if name == "LOSSLESS_A_3" {
                            0x31cd_1f8d_0212_0dd5
                        } else if name == "QUANT_D_4" {
                            0xcd1a_5f19_fca7_4cdf
                        } else {
                            0xf3ec_06cf_f4d8_ca64
                        }
                    );
                    break;
                }
                _ => {}
            }
        }
    }
}
