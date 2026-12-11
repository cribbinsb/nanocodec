//! The `--rate-log` of the default controller carries the encoder's facts the
//! scorer reads: each input's coded size (an AV1 stream that
//! adaptive resolution switches to half size: `eval/nceval/point.py`
//! `coded_format`) and the controller's outstanding key loan
//! (`eval/nceval/cbr.py` `final_key_loan_bits`).
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const WIDTH: usize = 256;
const HEIGHT: usize = 144;
/// Long enough for the level to reach the headroom's end and adaptive
/// resolution to halve the stream (the learned size model opens finer than form
/// 0 and gets there at about frame 60; form 0 at about 35).
const FRAMES: usize = 150;

/// A scratch directory removed when the test ends.
struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        Self(crate::scratch::unique_dir("rc-log"))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A smooth gradient drifting one sample a frame (every plane): little is
/// lost to halving, so at a few kbit/s adaptive resolution halves it.
fn gradient_yuv() -> Vec<u8> {
    let plane = |width: usize, height: usize, index: usize| {
        (0..height).flat_map(move |y| {
            (0..width).map(move |x| (40 + (x + index) / 3 + y / 2).min(255) as u8)
        })
    };
    (0..FRAMES)
        .flat_map(|index| {
            plane(WIDTH, HEIGHT, index)
                .chain(plane(WIDTH / 2, HEIGHT / 2, index))
                .chain(plane(WIDTH / 2, HEIGHT / 2, index))
        })
        .collect()
}

/// The rate log's rows as (`width`, `height`, `key_loan_bits`), after checking
/// every line has the header's columns; the loan only of coded inputs: the
/// controller repays a loan over a held input's interval only at the next
/// coded one, so a held row reports the loan one interval late.
fn encoder_columns(log: &Path) -> Vec<(String, String, String)> {
    let text = fs::read_to_string(log).unwrap();
    let mut lines = text.lines().map(|line| line.split(',').collect::<Vec<_>>());
    let header = lines.next().unwrap();
    let column = |name: &str| header.iter().position(|&c| c == name).unwrap();
    let (width, height, loan) = (column("width"), column("height"), column("key_loan_bits"));
    let kind = column("type");
    lines
        .map(|line| {
            assert_eq!(line.len(), header.len(), "{line:?}");
            (
                line[width].to_owned(),
                line[height].to_owned(),
                if matches!(line[kind], "Held" | "Dropped") {
                    String::new()
                } else {
                    line[loan].to_owned()
                },
            )
        })
        .collect()
}

#[test]
fn a_plugged_controllers_log_carries_the_coded_size_and_key_loan() {
    let scratch = Scratch::new();
    let input = scratch.0.join("gradient.yuv");
    fs::write(&input, gradient_yuv()).unwrap();
    let columns = || {
        let log = scratch.0.join("rate.csv");
        let result = Command::new(env!("CARGO_BIN_EXE_nanocodec"))
            .args(["encode", "--codec", "av1", "--input"])
            .arg(&input)
            .args(["--output"])
            .arg(scratch.0.join("out.ivf"))
            .args([
                "--width",
                &WIDTH.to_string(),
                "--height",
                &HEIGHT.to_string(),
            ])
            .args(["--fps", "30", "--frames", &FRAMES.to_string()])
            .args(["--bitrate", "4", "--rate-log"])
            .arg(&log)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        encoder_columns(&log)
    };
    let plugged = columns();
    let half = (format!("{}", WIDTH / 2), format!("{}", HEIGHT / 2));
    assert!(
        plugged.iter().any(|(w, h, _)| (w, h) == (&half.0, &half.1)),
        "never coded at half size"
    );
    assert!(
        plugged
            .iter()
            .any(|(_, _, loan)| loan.parse::<f64>().is_ok_and(|bits| bits > 0.)),
        "no key loan reported"
    );
}

/// A stationary first reference gets deliberately refined on the first T0
/// after the key. A finer replay QP, and the other ordinary cadence bases,
/// must not be attributed to the controller's refinement.
#[test]
fn the_rate_log_attributes_only_a_kept_planned_refinement() {
    const N: usize = 12;
    let scratch = Scratch::new();
    let input = scratch.0.join("still.yuv");
    let replay = scratch.0.join("force.qp");
    fs::write(&replay, "-\n-\n-\n-\n8\n").unwrap();
    let mut source = Vec::new();
    for i in 0..N {
        for (width, height) in [(256, 128), (128, 64), (128, 64)] {
            for y in 0..height {
                for x in 0..width {
                    source
                        .push(((x * 37 + y * 91) % 160 + 40 + (x * 7 + y * 13 + i * 29) % 3) as u8);
                }
            }
        }
    }
    fs::write(&input, source).unwrap();
    for codec in ["h264", "av1", "vp9"] {
        for (refine, force) in [(true, false), (false, false), (true, true)] {
            let log = scratch.0.join("rate.csv");
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_nanocodec"));
            cmd.args(["encode", "--codec", codec, "--input"])
                .arg(&input)
                .arg("--output")
                .arg(scratch.0.join("out.bin"))
                .arg("--rate-log")
                .arg(&log)
                .args([
                    "--width",
                    "256",
                    "--height",
                    "128",
                    "--fps",
                    "30",
                    "--frames",
                    "12",
                    "--bitrate",
                    "300",
                    "--scalability",
                    "L1T3",
                ]);
            for param in ["hold.enable=0", "persist.reuse=1", "layers.adaptive=0"] {
                cmd.args(["--param", param]);
            }
            if !refine {
                cmd.args(["--param", "rate.first_key_refine_qp=0"]);
            }
            if force {
                cmd.arg("--qp-replay").arg(&replay);
            }
            let out = cmd.output().unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            let csv = fs::read_to_string(log).unwrap();
            let mut rows = csv.lines();
            let field = rows
                .next()
                .unwrap()
                .split(',')
                .position(|c| c == "planned_refinement")
                .unwrap();
            let flags: Vec<_> = rows.map(|s| s.split(',').nth(field).unwrap()).collect();
            assert_eq!(flags.len(), N);
            for (i, flag) in flags.iter().enumerate() {
                let expected = if i == 4 && refine && !force { "1" } else { "0" };
                assert_eq!(
                    *flag, expected,
                    "{codec} input {i} refine={refine} force={force}"
                );
            }
        }
    }
}

/// Only the default controller is built in: its selector 0 and alias 4
/// encode; the removed controllers' values (1, 2, 5) and any other are
/// refused with the reason.
#[test]
fn only_the_default_controller_is_selected() {
    let scratch = Scratch::new();
    let input = scratch.0.join("flat.yuv");
    fs::write(&input, vec![128_u8; 64 * 64 * 3 / 2]).unwrap();
    for (selector, accepted) in [
        ("0", true),
        ("4", true),
        ("1", false),
        ("2", false),
        ("5", false),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_nanocodec"))
            .args(["encode", "--codec", "h264", "--input"])
            .arg(&input)
            .args(["--output", "/dev/null", "--width", "64", "--height", "64"])
            .args(["--fps", "30", "--frames", "1", "--bitrate", "300"])
            .args(["--param", &format!("rate.controller={selector}")])
            .output()
            .unwrap();
        assert_eq!(out.status.success(), accepted, "selector {selector}");
        if !accepted {
            assert!(
                String::from_utf8_lossy(&out.stderr).contains("were removed"),
                "selector {selector}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}
