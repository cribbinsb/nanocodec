//! The fixed-share and RTC controllers through the rate control trait: every codec
//! encodes within the target rate and decodes to the encoder's
//! reconstruction.
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// A scratch directory removed when the test ends.
struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        Self(crate::scratch::unique_dir("rc-trait"))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn path(path: &Path) -> String {
    path.to_str().unwrap().into()
}

fn run(args: &[String]) {
    let result = Command::new(env!("CARGO_BIN_EXE_nanocodec"))
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn the_reference_controller_holds_the_rate_and_decodes_in_every_codec() {
    controller_holds_the_rate_and_decodes_in_every_codec("rate.controller=1");
}

#[test]
fn the_rtc_controller_holds_the_rate_and_decodes_in_every_codec() {
    controller_holds_the_rate_and_decodes_in_every_codec("rate.controller=2");
}

fn controller_holds_the_rate_and_decodes_in_every_codec(controller: &str) {
    let scratch = Scratch::new();
    let input = scratch.0.join("source.yuv");
    let (width, height, frames, fps, kbps) = (128, 96, 60, 15, 60);
    let frame_bytes = width * height * 3 / 2;
    // A detailed texture panning two samples a frame: every picture costs
    // bits, and the cost falls as the step grows.
    let bytes: Vec<u8> = (0..frames * frame_bytes)
        .map(|i| {
            let (f, p) = (i / frame_bytes, i % frame_bytes);
            let (x, y) = (p % width + 2 * f, p / width);
            ((x * 13 + y * 7 + (x * y) % 17 + (x / 5) * (y / 3)) % 251) as u8
        })
        .collect();
    fs::write(&input, bytes).unwrap();
    for codec in ["h264", "hevc", "vvc", "av1", "vp9", "av2"] {
        let ivf = matches!(codec, "av1" | "vp9" | "av2");
        let stream = scratch
            .0
            .join(format!("{codec}.{}", if ivf { "ivf" } else { "bin" }));
        let recon = scratch.0.join(format!("{codec}.encoder.yuv"));
        let decoded = scratch.0.join(format!("{codec}.decoder.yuv"));
        let log = scratch.0.join(format!("{codec}.csv"));
        run(&[
            "encode".into(),
            "--codec".into(),
            codec.into(),
            "--input".into(),
            path(&input),
            "--output".into(),
            path(&stream),
            "--recon".into(),
            path(&recon),
            "--rate-log".into(),
            path(&log),
            "--width".into(),
            width.to_string(),
            "--height".into(),
            height.to_string(),
            "--fps".into(),
            fps.to_string(),
            "--frames".into(),
            frames.to_string(),
            "--bitrate".into(),
            kbps.to_string(),
            "--param".into(),
            controller.into(),
        ]);
        let csv = fs::read_to_string(log).unwrap();
        let mut rows = csv.lines();
        let bytes_column = rows
            .next()
            .unwrap()
            .split(',')
            .position(|s| s == "bytes")
            .unwrap();
        let logged_bytes: Vec<usize> = rows
            .map(|row| row.split(',').nth(bytes_column).unwrap().parse().unwrap())
            .collect();
        assert_eq!(logged_bytes.len(), frames, "{codec} input count");
        if ivf {
            let sizes = ivf_frame_bytes(&stream);
            assert_eq!(sizes, logged_bytes, "{codec} packet sizes");
        } else {
            assert_eq!(
                fs::metadata(&stream).unwrap().len(),
                logged_bytes.iter().sum::<usize>() as u64,
                "{codec} elementary stream bytes"
            );
        }
        assert_eq!(
            fs::metadata(&recon).unwrap().len(),
            (frame_bytes * frames) as u64,
            "{codec} reconstructed frame count"
        );
        // Container framing included: within 15 % of the target.
        let bits = fs::metadata(&stream).unwrap().len() as f64 * 8.;
        let target = f64::from(kbps * 1000) * f64::from(frames as u32) / f64::from(fps);
        assert!(
            (0.85..1.15).contains(&(bits / target)),
            "{codec}: {bits} bits against {target}"
        );
        run(&[
            "decode".into(),
            "--codec".into(),
            codec.into(),
            "--input".into(),
            path(&stream),
            "--output".into(),
            path(&decoded),
        ]);
        assert_eq!(
            fs::read(&decoded).unwrap(),
            fs::read(&recon).unwrap(),
            "{codec}"
        );
    }
}

/// An adaptive stream that switches from flat to layered is reconfigured
/// with the active layers' rows at the switch and stays under the target:
/// the still stretch codes below it whatever the step (its blocks are
/// skipped), so only the ceiling is tight. Under rate control the
/// controller makes every structure switch (the adaptive rule serves only
/// fixed-quantizer streams), and a controller that answers none, such as
/// the reference one, keeps its pattern: the default controller's
/// measurement force switches to L1T3 at picture 8 here.
#[test]
fn the_controller_follows_a_structure_switch() {
    let scratch = Scratch::new();
    let input = scratch.0.join("source.yuv");
    let (width, height, frames, fps, kbps): (usize, usize, usize, u32, u32) =
        (128, 96, 120, 15, 60);
    let frame_bytes = width * height * 3 / 2;
    // A still texture, then a pan of three samples a frame.
    let bytes: Vec<u8> = (0..frames * frame_bytes)
        .map(|i| {
            let (f, p) = (i / frame_bytes, i % frame_bytes);
            let x = p % width + 3 * f.saturating_sub(frames / 2);
            let y = p / width;
            ((x * 13 + y * 7 + (x * y) % 17 + (x / 5) * (y / 3)) % 251) as u8
        })
        .collect();
    fs::write(&input, bytes).unwrap();
    let stream = scratch.0.join("h264.bin");
    run(&[
        "encode".into(),
        "--codec".into(),
        "h264".into(),
        "--input".into(),
        path(&input),
        "--output".into(),
        path(&stream),
        "--width".into(),
        width.to_string(),
        "--height".into(),
        height.to_string(),
        "--fps".into(),
        fps.to_string(),
        "--frames".into(),
        frames.to_string(),
        "--bitrate".into(),
        kbps.to_string(),
        "--param".into(),
        "rate.structure_force=3".into(),
        "--param".into(),
        "rate.structure_force_from=8".into(),
    ]);
    let listed = Command::new(env!("CARGO_BIN_EXE_nanocodec"))
        .args([
            "extract",
            "--codec",
            "h264",
            "--temporal-layers",
            "3",
            "--list",
            "--input",
        ])
        .arg(&stream)
        .output()
        .unwrap();
    let layers: Vec<u8> = String::from_utf8(listed.stdout)
        .unwrap()
        .split_whitespace()
        .filter_map(|word| word.parse().ok())
        .collect();
    assert!(
        layers[..8].iter().all(|&l| l == 0) && layers.iter().any(|&l| l > 0),
        "no switch from flat to layered: {layers:?}"
    );
    let bits = fs::metadata(&stream).unwrap().len() as f64 * 8.;
    let target = f64::from(kbps * 1000) * f64::from(frames as u32) / f64::from(fps);
    assert!(bits < 1.15 * target, "{bits} bits against {target}");
}

/// The frame sizes of an IVF stream, bytes (each frame's 12-byte header
/// after the 32-byte file header gives its size).
fn ivf_frame_bytes(stream: &Path) -> Vec<usize> {
    const FILE_HEADER: usize = 32;
    const FRAME_HEADER: usize = 12;
    let bytes = fs::read(stream).unwrap();
    let mut sizes = Vec::new();
    assert_eq!(&bytes[..4], b"DKIF");
    let mut at = FILE_HEADER;
    while at + FRAME_HEADER <= bytes.len() {
        let size = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        sizes.push(size);
        at += FRAME_HEADER + size;
    }
    assert_eq!(at, bytes.len(), "incomplete IVF packet");
    sizes
}

/// Under `--strict-buffer` the encoder owns the hard bound
/// (`FrameParams::hard_room_bits`): with the reference controller, which
/// knows nothing of it, no packet overruns one buffer drained at the target
/// (the leaky bucket of `nceval.cbr_stats.replay_buffer`). Noise with a new
/// pattern every 5 frames at a rate far below it, as the legacy strict test.
#[test]
fn the_reference_controller_never_overruns_a_strict_buffer() {
    let scratch = Scratch::new();
    let input = scratch.0.join("source.yuv");
    let frame = 96 * 64 * 3 / 2;
    let bytes: Vec<u8> = (0..30 * frame)
        .map(|i| {
            let scene = (i / frame / 5) as u64;
            (((i as u64).wrapping_mul(2_654_435_761) ^ (scene * 977)) >> 7) as u8
        })
        .collect();
    fs::write(&input, bytes).unwrap();
    let (kbps, fps, buffer_ms) = (40.0, 15.0, 500.0);
    for codec in ["av1", "vp9"] {
        let stream = scratch.0.join(format!("{codec}.ivf"));
        run(&[
            "encode",
            "--codec",
            codec,
            "--input",
            &path(&input),
            "--output",
            &path(&stream),
            "--width",
            "96",
            "--height",
            "64",
            "--fps",
            "15",
            "--frames",
            "30",
            "--intra-period",
            "30",
            "--bitrate",
            "40",
            "--peak-bitrate",
            "40",
            "--buffer-ms",
            "500",
            "--strict-buffer",
            "--param",
            "rate.controller=1",
        ]
        .map(String::from));
        let capacity = kbps * buffer_ms;
        let drain = kbps * 1000. / fps;
        let mut occupancy: f64 = 0.;
        let sizes = ivf_frame_bytes(&stream);
        assert_eq!(sizes.len(), 30, "{codec}");
        for (i, bytes) in sizes.into_iter().enumerate() {
            occupancy += bytes as f64 * 8.;
            assert!(
                occupancy <= capacity,
                "{codec} frame {i}: {occupancy} > {capacity}"
            );
            occupancy = (occupancy - drain).max(0.);
        }
    }
}
