//! Raw input layouts and `--fps`: NV12 and YV12 input codes the same stream
//! as the same pictures in I420, with `--timestamps` honoured for every
//! layout, and a frame rate of zero or a non-number is refused.
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const WIDTH: usize = 64;
const HEIGHT: usize = 48;
/// Enough pictures for the timestamps to move the quantizers: rate control's
/// level moves a bounded step a picture, so a few cold pictures can take the
/// same quantizers whatever their budgets (six did under the learned size
/// model).
const FRAMES: usize = 24;

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        Self(crate::scratch::unique_dir("input-format"))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn encode(input: &Path, format: &str, fps: &str, extra: &[&str], output: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nanocodec"))
        .args([
            "encode",
            "--codec",
            "h264",
            "--bitrate",
            "200",
            "--fps",
            fps,
        ])
        .args([
            "--width",
            &WIDTH.to_string(),
            "--height",
            &HEIGHT.to_string(),
        ])
        .args(["--frames", &FRAMES.to_string(), "--input-format", format])
        .args(["--input", input.to_str().unwrap()])
        .args(["--output", output.to_str().unwrap()])
        .args(extra)
        .output()
        .unwrap()
}

#[test]
fn nv12_honours_timestamps_like_i420() {
    let scratch = Scratch::new();
    let (luma, chroma) = (WIDTH * HEIGHT, WIDTH * HEIGHT / 4);
    let mut i420 = Vec::new();
    let mut nv12 = Vec::new();
    for frame in 0..FRAMES {
        let sample =
            |i: usize, salt: usize| ((i * 7 + (i / WIDTH) * 13 + frame * salt) % 251) as u8;
        let y: Vec<u8> = (0..luma).map(|i| sample(i, 5)).collect();
        let u: Vec<u8> = (0..chroma).map(|i| sample(i, 3)).collect();
        let v: Vec<u8> = (0..chroma).map(|i| sample(i, 11)).collect();
        i420.extend(&y);
        i420.extend(&u);
        i420.extend(&v);
        nv12.extend(&y);
        nv12.extend(u.iter().zip(&v).flat_map(|(&u, &v)| [u, v]));
    }
    let (i420_in, nv12_in) = (scratch.0.join("in.i420"), scratch.0.join("in.nv12"));
    fs::write(&i420_in, &i420).unwrap();
    fs::write(&nv12_in, &nv12).unwrap();
    // Irregular capture times (gaps of 200 and 33 ms in turn): a
    // rate-controlled stream depends on them.
    let times = scratch.0.join("times.txt");
    let lines: Vec<String> = (0..FRAMES)
        .map(|frame| format!("{}.000", (frame / 2) * 233 + (frame % 2) * 200))
        .collect();
    fs::write(
        &times,
        format!("# timestamp format v2\n{}\n", lines.join("\n")),
    )
    .unwrap();
    let timed = ["--timestamps", times.to_str().unwrap()];
    let out = |name: &str| scratch.0.join(name);
    for (input, format) in [(&i420_in, "i420"), (&nv12_in, "nv12")] {
        assert!(
            encode(input, format, "30", &timed, &out(format))
                .status
                .success()
        );
    }
    assert!(
        encode(&nv12_in, "nv12", "30", &[], &out("untimed"))
            .status
            .success()
    );
    let i420_stream = fs::read(out("i420")).unwrap();
    assert_eq!(
        fs::read(out("nv12")).unwrap(),
        i420_stream,
        "NV12 with timestamps"
    );
    assert_ne!(
        fs::read(out("untimed")).unwrap(),
        i420_stream,
        "the timestamps change nothing: the test proves nothing"
    );
}

#[test]
fn refuses_a_truncated_nv12_frame_and_bad_frame_rates() {
    let scratch = Scratch::new();
    let input = scratch.0.join("in.nv12");
    fs::write(&input, vec![128u8; WIDTH * HEIGHT * 3 / 2 + 10]).unwrap();
    let output = scratch.0.join("out.264");
    let run = encode(&input, "nv12", "30", &[], &output);
    assert!(!run.status.success(), "a truncated last frame is an error");
    for fps in ["0", "-30", "NaN", "inf", "30/0", "0/1"] {
        let run = encode(&input, "nv12", fps, &[], &output);
        assert!(!run.status.success(), "--fps {fps} accepted");
    }
}
