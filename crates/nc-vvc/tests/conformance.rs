//! Independent decoder checks of the experimental VVC subset. No YUV files.
use nc_common::{Picture, PlaneIndex, yuv};
use nc_encoder::{Codec, Encoder, EncoderConfig, FrameRate, ParamOverrides, StreamSignal};
use nc_vvc::VvcBackend;
use std::process::Command;

fn config(width: usize, height: usize, qp: u32) -> EncoderConfig {
    EncoderConfig {
        codec: Codec::Vvc,
        width,
        height,
        quantizer: qp,
        frame_rate: FrameRate { num: 30, den: 1 },
        intra_period: 30,
        temporal_layers: 1,
        block_log2: 5,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params: ParamOverrides::default(),
    }
}

#[test]
#[ignore = "requires FFmpeg with VVC and NC_VVDEC pointing to vvdecapp"]
fn standard_decoders_match_reconstruction() {
    let vvdec = std::env::var("NC_VVDEC").expect("NC_VVDEC must point to vvdecapp");
    for (width, height) in [(2, 2), (32, 32), (64, 64), (66, 34), (128, 96)] {
        for qp in [0, 1, 2, 3, 4, 5, 22, 37, 51, 63] {
            let mut encoder = Encoder::<VvcBackend>::new(config(width, height, qp)).unwrap();
            let mut stream = Vec::new();
            let mut expected = Vec::new();
            for frame in 0..5 {
                let mut source = Picture::new(width, height, 0).unwrap();
                for plane in PlaneIndex::ALL {
                    let mut view = source.plane_mut(plane).view_mut();
                    for y in 0..view.height() {
                        for (x, p) in view.row_mut(y).iter_mut().enumerate() {
                            *p = if frame == 0 {
                                128
                            } else if frame == 1 {
                                0
                            } else if frame == 2 {
                                255
                            } else {
                                ((x * 3 + y * 5 + frame * 43 + plane as usize * 61) % 256) as u8
                            };
                        }
                    }
                }
                let packet = encoder.encode(&source).data;
                let own = nc_vvc::Decoder::new().decode(&packet).unwrap();
                let mut own_bytes = Vec::new();
                let mut recon_bytes = Vec::new();
                yuv::write_frame(&mut own_bytes, &own).unwrap();
                yuv::write_frame(&mut recon_bytes, encoder.reconstruction()).unwrap();
                assert_eq!(own_bytes, recon_bytes);
                stream.extend(packet);
                yuv::write_frame(&mut expected, encoder.reconstruction()).unwrap();
            }
            let path = std::env::temp_dir().join(format!(
                "nc-vvc-{}-{width}-{height}-{qp}.vvc",
                std::process::id()
            ));
            std::fs::write(&path, &stream).unwrap();
            let ffmpeg = Command::new("ffmpeg")
                .args(["-v", "error", "-threads", "1", "-f", "vvc", "-i"])
                .arg(&path)
                .args(["-f", "rawvideo", "-pix_fmt", "yuv420p", "-"])
                .output()
                .unwrap();
            let vvc = Command::new(&vvdec)
                .args(["-v", "0", "-t", "1", "-b"])
                .arg(&path)
                .args(["-o", "/dev/stdout"])
                .output()
                .unwrap();
            std::fs::remove_file(path).unwrap();
            for (name, result) in [("ffmpeg", ffmpeg), ("vvdec", vvc)] {
                assert!(
                    result.status.success(),
                    "{name} {width}x{height} qp{qp}: {}",
                    String::from_utf8_lossy(&result.stderr)
                );
                assert_eq!(
                    result.stdout.len(),
                    expected.len(),
                    "{name} length {width}x{height} qp{qp}: {}",
                    String::from_utf8_lossy(&result.stderr)
                );
                if let Some(i) = result
                    .stdout
                    .iter()
                    .zip(&expected)
                    .position(|(a, b)| a != b)
                {
                    panic!(
                        "{name} {width}x{height} qp{qp}: sample {i} got {} expected {}",
                        result.stdout[i], expected[i]
                    );
                }
            }
        }
    }
}
