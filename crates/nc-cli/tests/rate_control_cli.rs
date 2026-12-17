//! Bitrate-mode CLI controls and actual per-frame QP bounds across all codecs.
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        Self(crate::scratch::unique_dir("rc"))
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
#[test]
fn bitrate_without_qp_logs_dynamic_actual_qp_and_decodes_exactly() {
    let scratch = Scratch::new();
    let input = scratch.0.join("source.yuv");
    let bytes: Vec<u8> = (0..30 * 96 * 64 * 3 / 2)
        .map(|i| ((i * 29 + (i / 96) * 11 + i / (96 * 64) * 23) % 251) as u8)
        .collect();
    fs::write(&input, bytes).unwrap();
    for codec in ["h264", "hevc", "av1"] {
        let stream = scratch.0.join(format!(
            "{codec}.{}",
            if codec == "av1" { "ivf" } else { "bin" }
        ));
        let log = scratch.0.join(format!("{codec}.csv"));
        let recon = scratch.0.join(format!("{codec}.recon.yuv"));
        let decoded = scratch.0.join(format!("{codec}.decoded.yuv"));
        let (min, max) = if codec == "av1" { (100, 220) } else { (10, 45) };
        let result = Command::new(env!("CARGO_BIN_EXE_nanocodec"))
            .args([
                "encode".into(),
                "--codec".into(),
                codec.into(),
                "--input".into(),
                path(&input),
                "--output".into(),
                path(&stream),
                "--recon".into(),
                path(&recon),
                "--width".into(),
                "96".into(),
                "--height".into(),
                "64".into(),
                "--fps".into(),
                "15".into(),
                "--frames".into(),
                "30".into(),
                "--intra-period".into(),
                "10".into(),
                // The source is noise: at 25 kbps every frame, the key
                // included, sits at the largest quantizer once the buffer is
                // a hard bound (rate.recode_overflow 1), so nothing adapts.
                "--bitrate".into(),
                "50".into(),
                "--buffer-ms".into(),
                "500".into(),
                "--peak-bitrate".into(),
                "100".into(),
                "--min-qp".into(),
                min.to_string(),
                "--max-qp".into(),
                max.to_string(),
                "--rate-log".into(),
                path(&log),
            ])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{codec}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        let quantizers: Vec<u32> = logged_column(&log, "qp")
            .iter()
            .map(|q| q.parse().unwrap())
            .collect();
        assert_eq!(quantizers.len(), 30);
        assert!(
            quantizers.iter().all(|&q| (min..=max).contains(&q)),
            "{codec}: {quantizers:?}"
        );
        assert!(
            quantizers.iter().any(|&q| q != quantizers[0]),
            "controller must adapt {codec}"
        );
        assert!(
            logged_column(&log, "target_bps")
                .iter()
                .all(|bps| bps == "50000")
        );
        let result = Command::new(env!("CARGO_BIN_EXE_nanocodec"))
            .args([
                "decode",
                "--codec",
                codec,
                "--input",
                stream.to_str().unwrap(),
                "--output",
                decoded.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{codec}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(fs::read(decoded).unwrap(), fs::read(recon).unwrap());
    }
}

/// Column `name` of every line of a `--rate-log`.
fn logged_column(log: &Path, name: &str) -> Vec<String> {
    let text = fs::read_to_string(log).unwrap();
    let mut lines = text.lines();
    let header: Vec<&str> = lines.next().unwrap().split(',').collect();
    let column = header.iter().position(|h| *h == name).unwrap();
    lines
        .map(|l| l.split(',').nth(column).unwrap().to_owned())
        .collect()
}

/// Bits of each coded frame (`bytes` x 8) from a `--rate-log`.
fn logged_frame_bits(log: &Path) -> Vec<f64> {
    logged_column(log, "bytes")
        .iter()
        .map(|bytes| bytes.parse::<f64>().unwrap() * 8.)
        .collect()
}

#[test]
fn a_strict_buffer_never_overruns_in_any_codec() {
    // Noise with a new pattern every 5 frames at a rate far below it: frames
    // would overrun the strict buffer, so each is re-coded until it fits
    // (the leaky bucket of `nceval.cbr_stats.replay_buffer`).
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
    for codec in ["h264", "hevc", "av1", "vp9", "av2", "vvc"] {
        let log = scratch.0.join(format!("{codec}.csv"));
        let result = Command::new(env!("CARGO_BIN_EXE_nanocodec"))
            .args([
                "encode",
                "--codec",
                codec,
                "--input",
                &path(&input),
                "--output",
                &path(&scratch.0.join(format!("{codec}.bin"))),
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
                "--rate-log",
                &path(&log),
            ])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{codec}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        let capacity = kbps * buffer_ms;
        let drain = kbps * 1000. / fps;
        let mut occupancy: f64 = 0.;
        for (i, bits) in logged_frame_bits(&log).into_iter().enumerate() {
            occupancy += bits;
            assert!(
                occupancy <= capacity,
                "{codec} frame {i}: {occupancy} > {capacity}"
            );
            occupancy = (occupancy - drain).max(0.);
        }
    }
}

#[test]
fn a_packet_that_cannot_fit_a_strict_buffer_is_reported_and_fails_on_request() {
    // One noise key at 40 kbps in a 50 ms buffer (2,000 bits): even the
    // maximum quantizer cannot fit it. The encoder keeps it (no frame drop),
    // counts it as a strict overrun (the encoder's own strict queue and
    // counts, `plugged_stats.rs`), prints it and fails on request.
    strict_overrun_is_reported_and_fails_on_request("rate.controller=0");
}

fn strict_overrun_is_reported_and_fails_on_request(controller: &str) {
    let scratch = Scratch::new();
    let input = scratch.0.join("source.yuv");
    let bytes: Vec<u8> = (0..192u64 * 128 * 3 / 2)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 11) as u8)
        .collect();
    fs::write(&input, bytes).unwrap();
    let encode = |fail: bool| {
        let mut args: Vec<String> = [
            "encode",
            "--codec",
            "h264",
            "--input",
            &path(&input),
            "--output",
            &path(&scratch.0.join("key.bin")),
            "--width",
            "192",
            "--height",
            "128",
            "--fps",
            "15",
            "--frames",
            "1",
            "--bitrate",
            "40",
            "--peak-bitrate",
            "40",
            "--buffer-ms",
            "50",
            "--strict-buffer",
            "--param",
            controller,
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
        if fail {
            args.extend(["--param".into(), "rate.fail_on_misprediction=1".into()]);
        }
        Command::new(env!("CARGO_BIN_EXE_nanocodec"))
            .args(args)
            .output()
            .unwrap()
    };
    let lax = encode(false);
    let stderr = String::from_utf8_lossy(&lax.stderr);
    assert!(lax.status.success(), "{stderr}");
    assert!(
        stderr.contains("STRICT BUFFER OVERRUN frame 0"),
        "{controller}: {stderr}"
    );
    assert!(!encode(true).status.success(), "{controller}");
}

#[test]
fn spatial_strict_streams_keep_their_rules() {
    // The single-layer strict rules (re-code past rate.recode_max, the room
    // without the drain floor) are not a spatial layer's: two L2T1 strict
    // streams code, within what the channel carries over their duration plus
    // the buffer.
    const BPS: u64 = 80_000;
    const FPS: u64 = 15;
    const FRAMES: u64 = 8;
    let scratch = Scratch::new();
    let input = scratch.0.join("source.yuv");
    let mut state: u64 = 12_345;
    let bytes: Vec<u8> = (0..192 * 128 * 3 / 2 * 8)
        .map(|_| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 56) as u8
        })
        .collect();
    fs::write(&input, bytes).unwrap();
    for (codec, buffer_ms) in [("av1", 500_u64), ("vp9", 50)] {
        let output = scratch.0.join(format!("{codec}.bin"));
        let result = Command::new(env!("CARGO_BIN_EXE_nanocodec"))
            .args([
                "encode",
                "--codec",
                codec,
                "--input",
                &path(&input),
                "--output",
                &path(&output),
                "--width",
                "192",
                "--height",
                "128",
                "--fps",
                &FPS.to_string(),
                "--frames",
                &FRAMES.to_string(),
                "--bitrate",
                &(BPS / 1000).to_string(),
                "--peak-bitrate",
                &(BPS / 1000).to_string(),
                "--buffer-ms",
                &buffer_ms.to_string(),
                "--strict-buffer",
                "--scalability",
                "L2T1",
            ])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{codec}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        let stream = fs::read(&output).unwrap();
        let carried = BPS * (FRAMES * 1000 / FPS + buffer_ms) / 1000 / 8;
        assert!(
            !stream.is_empty() && stream.len() as u64 <= carried,
            "{codec}: {} bytes, the channel carries {carried}",
            stream.len()
        );
    }
}

/// Six identical inputs of a texture no quantizer in 26..=26 fits into the
/// cut rate, coded with the target cut from 900 to 30 kbit/s at input 1 in
/// a 300 ms strict buffer: the key fits the first buffer, and the bits
/// still queued at the cut drain at the new rate (review 2026-12-07: the
/// queue was clipped to the new buffer, so the next drain made room the
/// channel never had, and five overruns were reported as none).
#[test]
fn a_rate_cut_keeps_its_queued_bits_and_reports_the_overruns() {
    const WIDTH: usize = 160;
    const HEIGHT: usize = 96;
    const INPUTS: usize = 6;
    const FPS: f64 = 30.;
    const FIRST_BPS: f64 = 900_000.;
    const CUT_BPS: f64 = 30_000.;
    const BUFFER_SECONDS: f64 = 0.3;
    let scratch = Scratch::new();
    let input = scratch.0.join("cut.yuv");
    let picture: Vec<u8> = (0..HEIGHT * 3 / 2)
        .flat_map(|y| (0..WIDTH).map(move |x| ((x * 37 + y * 91 + (x * y) % 23) % 211) as u8))
        .collect();
    fs::write(&input, picture.repeat(INPUTS)).unwrap();
    let log = scratch.0.join("cut.csv");
    let result = Command::new(env!("CARGO_BIN_EXE_nanocodec"))
        .args([
            "encode",
            "--codec",
            "h264",
            "--input",
            &path(&input),
            "--output",
        ])
        .arg(path(&scratch.0.join("cut.264")))
        .args([
            "--width", "160", "--height", "96", "--fps", "30", "--frames", "6",
        ])
        .args(["--bitrate", "900", "--buffer-ms", "300", "--strict-buffer"])
        .args(["--min-qp", "26", "--max-qp", "26", "--rate-change", "1:30"])
        .args([
            "--param",
            "hold.enable=0",
            "--param",
            "rate.fail_on_misprediction=1",
        ])
        .args(["--rate-log", &path(&log)])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&result.stderr);
    // The channel replayed from the packets: each interval drains at the rate
    // in force for it, and a packet overruns when it is over the room left.
    let (mut queued, mut overruns) = (0., 0);
    for (index, bits) in logged_frame_bits(&log).into_iter().enumerate() {
        let rate = if index == 0 { FIRST_BPS } else { CUT_BPS };
        if index > 0 {
            queued = f64::max(0., queued - rate / FPS);
        }
        overruns += usize::from(bits > rate * BUFFER_SECONDS - queued);
        queued += bits;
    }
    assert!(overruns > 0, "the cut overran nothing: {stderr}");
    assert!(
        stderr.contains(&format!("STRICT BUFFER OVERRUN SUMMARY: count={overruns}")),
        "{overruns} overruns replayed: {stderr}"
    );
    assert!(
        !result.status.success(),
        "the run must fail on request: {stderr}"
    );
}

/// Issue #2: a `--max-qp` too low for the target sends more than the target, and says so;
/// the same source at a rate it can meet says nothing.
#[test]
fn a_target_out_of_reach_at_the_largest_quantizer_is_reported() {
    const WARNING: &str = "nanocodec: warning: the target was not reachable";
    let scratch = Scratch::new();
    let input = scratch.0.join("noise.yuv");
    let bytes: Vec<u8> = (0..20u64 * 96 * 64 * 3 / 2)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 11) as u8)
        .collect();
    fs::write(&input, bytes).unwrap();
    let encode = |options: &[&str]| {
        let result = Command::new(env!("CARGO_BIN_EXE_nanocodec"))
            .args(["encode", "--codec", "h264", "--input", &path(&input)])
            .args(["--output", &path(&scratch.0.join("noise.264"))])
            .args(["--width", "96", "--height", "64", "--fps", "15"])
            .args(["--frames", "20"])
            .args(options)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&result.stderr).into_owned();
        assert!(result.status.success(), "{stderr}");
        stderr
    };
    let capped = encode(&["--bitrate", "20", "--max-qp", "30"]);
    assert!(capped.contains(WARNING), "{capped}");
    assert!(capped.contains("at --max-qp 30"), "{capped}");
    let met = encode(&["--bitrate", "4000"]);
    assert!(!met.contains(WARNING), "{met}");
}
