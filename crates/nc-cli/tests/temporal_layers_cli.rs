//! `--temporal-layers N` codes exactly N temporal layers on every codec,
//! whatever the preset (owner, 2026-12-05): 1 flat, 2 L1T2, 3 L1T3, never
//! the adaptive rule; without the option the preset's own structure applies
//! (H.264's and the fast AV1/AV2 rungs' L1T3). Each case reads the layers
//! twice: the rate log's `temporal_layer` column (what the encoder planned)
//! and `nanocodec extract --list` (the temporal ids the stream carries).
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const CODECS: [&str; 6] = ["h264", "hevc", "vvc", "av1", "vp9", "av2"];
const WIDTH: usize = 128;
const HEIGHT: usize = 96;
/// A key frame and five 4-frame mini-GOPs.
const FRAMES: usize = 21;
/// A target the clip codes well within.
const KBPS: &str = "600";
/// The rungs whose preset files set three layers (`layers.count = 3`).
const LAYERED_RUNGS: [(&str, &str); 6] = [
    ("h264", "veryfast"),
    ("av1", "ultrafast"),
    ("av1", "veryfast"),
    ("av1", "faster"),
    ("av2", "veryfast"),
    ("av2", "fast"),
];

/// Scratch directory of one test, removed when it ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = crate::scratch::unique_dir(&format!("temporal-{name}"));
        fs::write(dir.join("source.yuv"), source()).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A textured scene panning one sample a frame: a steady camera moving
/// within every layer gate's reach, so the presets' layering codes layers.
fn source() -> Vec<u8> {
    let mut out = Vec::with_capacity(FRAMES * WIDTH * HEIGHT * 3 / 2);
    for index in 0..FRAMES {
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let u = x + index;
                let texture = ((u * 37) ^ (y * 59)) % 97 + (u / 9 + y / 7) % 2 * 90;
                out.push((30 + texture) as u8);
            }
        }
        for plane in [100u8, 150] {
            out.extend(std::iter::repeat_n(plane, WIDTH * HEIGHT / 4));
        }
    }
    out
}

/// Each frame's temporal layer: (rate log, stream read as `count` layers),
/// coding `codec` at `preset` with `extra` options.
fn layers(dir: &Path, codec: &str, preset: &str, extra: &[&str], count: u8) -> (Vec<u8>, Vec<u8>) {
    let stream = dir.join(format!("{codec}-{preset}.bin"));
    let log = dir.join(format!("{codec}-{preset}.csv"));
    let output = Command::new(env!("CARGO_BIN_EXE_nanocodec"))
        .args(["encode", "--codec", codec, "--preset", preset, "--input"])
        .arg(dir.join("source.yuv"))
        .args([
            "--width",
            &WIDTH.to_string(),
            "--height",
            &HEIGHT.to_string(),
        ])
        .args(["--fps", "30", "--frames", &FRAMES.to_string()])
        .args(["--intra-period", "300", "--bitrate", KBPS, "--output"])
        .arg(&stream)
        .arg("--rate-log")
        .arg(&log)
        .args(extra)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{codec} {preset} {extra:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = fs::read_to_string(&log).unwrap();
    let mut rows = text.lines();
    let header: Vec<&str> = rows.next().unwrap().split(',').collect();
    let column = header.iter().position(|h| *h == "temporal_layer").unwrap();
    let planned: Vec<u8> = rows
        .map(|row| row.split(',').nth(column).unwrap().parse().unwrap())
        .collect();
    (planned, carried(codec, &stream, count))
}

/// The temporal id of every access unit of `stream` (`nanocodec extract
/// --list`; H.264 and VP9 carry the layer as reference use, which reads by
/// the stream's layer count).
fn carried(codec: &str, stream: &Path, count: u8) -> Vec<u8> {
    let output = Command::new(env!("CARGO_BIN_EXE_nanocodec"))
        .args(["extract", "--codec", codec, "--temporal-layers"])
        .arg(count.to_string())
        .arg("--list")
        .arg("--input")
        .arg(stream)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{codec} extract: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .split_whitespace()
        .filter_map(|word| word.parse().ok())
        .collect()
}

/// The fixed dyadic pattern of `count` layers after the key frame.
fn fixed(count: u8) -> Vec<u8> {
    let period: &[u8] = match count {
        1 => &[0],
        2 => &[0, 1],
        _ => &[0, 2, 1, 2],
    };
    std::iter::once(0)
        .chain((1..FRAMES).map(|i| period[i % period.len()]))
        .collect()
}

fn assert_layers(dir: &Path, codec: &str, preset: &str, extra: &[&str], want: &[u8]) {
    let count = want.iter().max().map_or(1, |top| top + 1);
    let (planned, stream) = layers(dir, codec, preset, extra, count);
    assert_eq!(planned, want, "{codec} {preset} {extra:?}: rate log");
    assert_eq!(
        stream, want,
        "{codec} {preset} {extra:?}: stream temporal ids"
    );
}

#[test]
fn an_explicit_count_is_coded_exactly_on_every_codec() {
    let scratch = Scratch::new("explicit");
    for codec in CODECS {
        for count in 1..=3u8 {
            let value = count.to_string();
            assert_layers(
                &scratch.0,
                codec,
                "medium",
                &["--temporal-layers", &value],
                &fixed(count),
            );
        }
    }
}

#[test]
fn an_explicit_count_wins_over_a_layered_preset() {
    let scratch = Scratch::new("pinned");
    for (codec, preset) in LAYERED_RUNGS {
        for count in 1..=3u8 {
            let value = count.to_string();
            assert_layers(
                &scratch.0,
                codec,
                preset,
                &["--temporal-layers", &value],
                &fixed(count),
            );
        }
        let mode = "L1T2";
        assert_layers(
            &scratch.0,
            codec,
            preset,
            &["--scalability", mode],
            &fixed(2),
        );
    }
}

#[test]
fn without_a_count_the_preset_structure_applies() {
    let scratch = Scratch::new("preset");
    for (codec, preset) in [
        ("h264", "medium"),
        ("h264", "veryfast"),
        ("av1", "veryfast"),
    ] {
        // Whether a stretch layers is the learned structure choice's call
        // under rate control: a forced L1T3 shows the preset's three-layer
        // structure is the one in force (a one-layer one offers no L1T3).
        let force = ["--param", "rate.structure_force=3"];
        let (planned, stream) = layers(&scratch.0, codec, preset, &force, 3);
        assert!(planned.contains(&2), "{codec} {preset}: {planned:?}");
        assert_eq!(planned, stream, "{codec} {preset}");
    }
    for codec in ["hevc", "vvc", "vp9", "av1", "av2"] {
        assert_layers(&scratch.0, codec, "medium", &[], &fixed(1));
    }
}

#[test]
fn a_layer_parameter_wins_over_the_option() {
    let scratch = Scratch::new("param");
    let extra = ["--temporal-layers", "1", "--param", "layers.count=2"];
    assert_layers(&scratch.0, "hevc", "medium", &extra, &fixed(2));
}
