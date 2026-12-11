//! `--label-dump` leaves the stream exactly as the plain encode codes it, on
//! every codec with node trials, at medium and at a rung with the RD search's
//! context gate (`slow`: `planner.rd_split_context`), with tool trials on.
//! The context-gated rung once panicked in the tool trials' undo of the depth
//! map (2026-11-22: the map was first sized inside a trial). The intra-trial
//! labels (`--label-intra-trials`), the planner's terms
//! (`--label-plan-terms`) and the first tool's node records
//! (`--label-tool-nodes`) leave it unchanged too, and `--label-tables`
//! writes only the tables named. A static skip is labelled a copy.
//!
//! Under rate control too, on frames that are coded again: a re-code replays
//! the decisions of the coding before it (`decision_replay.rs`), and the
//! dump once decided them afresh instead, so every re-coded frame's stream
//! differed from the plain encode's (2026-12-02; every codec).
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const WIDTH: usize = 160;
const HEIGHT: usize = 96;
/// A key frame and inter frames that search.
const FRAMES: usize = 4;
/// Samples the pattern moves per frame, so inter frames have motion to code.
const MOTION: usize = 3;
/// Engine tools flipped per superblock: each on or off against the rungs'
/// settings.
const TOOLS: &[&str] = &[
    "rd_split:planner.rd_split=1",
    "key_rd_split:planner.key_rd_split=0",
    "final_stage:decision.final_stage=1",
];
/// The trellis, for the codecs that read it per superblock.
const TRELLIS: &str = "trellis:quant.trellis=0";
const TRELLIS_CODECS: &[&str] = &["hevc", "av1"];

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        Self(crate::scratch::unique_dir("labels"))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Textured frames moving right by [`MOTION`] samples a frame (I420).
fn source() -> Vec<u8> {
    let luma = WIDTH * HEIGHT;
    let mut bytes = Vec::with_capacity(FRAMES * luma * 3 / 2);
    for frame in 0..FRAMES {
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let u = x + frame * MOTION;
                bytes.push(((u * 7 + y * 13 + (u / 9) * (y / 7) * 31) % 251) as u8);
            }
        }
        bytes.extend((0..luma / 2).map(|i| ((i * 5 + frame) % 200) as u8));
    }
    bytes
}

/// The stream of `input` at `preset`, with the label dump into `dump` if given.
fn encode(input: &Path, codec: &str, preset: &str, output: &Path, dump: Option<&Path>) -> Vec<u8> {
    encode_with(input, codec, preset, output, dump, &[])
}

/// As [`encode`], with `extra` arguments after the dump's.
fn encode_with(
    input: &Path,
    codec: &str,
    preset: &str,
    output: &Path,
    dump: Option<&Path>,
    extra: &[&str],
) -> Vec<u8> {
    let size = |n: usize| n.to_string();
    let mut command = Command::new(env!("CARGO_BIN_EXE_nanocodec"));
    command
        .args(["encode", "--codec", codec, "--preset", preset])
        .args(["--input", input.to_str().unwrap()])
        .args(["--output", output.to_str().unwrap()])
        .args(["--width", &size(WIDTH), "--height", &size(HEIGHT)])
        .args(["--fps", "30", "--frames", &size(FRAMES), "--qp", "32"]);
    if let Some(dump) = dump {
        command.args(["--label-dump", dump.to_str().unwrap()]);
        for tool in TOOLS {
            command.args(["--label-tool", tool]);
        }
        if TRELLIS_CODECS.contains(&codec) {
            command.args(["--label-tool", TRELLIS]);
        }
    }
    command.args(extra);
    let result = command.output().unwrap();
    assert!(
        result.status.success(),
        "{codec} {preset} (dump {}): {}",
        dump.is_some(),
        String::from_utf8_lossy(&result.stderr)
    );
    fs::read(output).unwrap()
}

#[test]
fn the_dump_leaves_every_stream_unchanged() {
    let scratch = Scratch::new();
    let input = scratch.0.join("source.yuv");
    fs::write(&input, source()).unwrap();
    for codec in ["hevc", "av1", "vvc", "vp9", "av2"] {
        for preset in ["medium", "slow"] {
            let plain = encode(&input, codec, preset, &scratch.0.join("plain.bin"), None);
            let dump = scratch.0.join(format!("{codec}-{preset}"));
            let dumped = encode(
                &input,
                codec,
                preset,
                &scratch.0.join("dump.bin"),
                Some(&dump),
            );
            assert!(
                plain == dumped,
                "{codec} {preset}: the dump changed the stream"
            );
            assert!(dump.join("labels.json").exists() && dump.join("node/cost.npy").exists());
        }
    }
}

#[test]
fn plan_terms_and_tool_nodes_leave_the_stream_unchanged() {
    let scratch = Scratch::new();
    let input = scratch.0.join("source.yuv");
    fs::write(&input, source()).unwrap();
    // The first tool switches the RD partition search on: its trials code
    // every node's leaf and split and record them.
    let extra = ["--label-plan-terms", "--label-tool-nodes"];
    for codec in ["hevc", "av1", "vp9"] {
        let plain = encode(&input, codec, "medium", &scratch.0.join("plain.bin"), None);
        let dump = scratch.0.join(format!("plan-{codec}"));
        let dumped = encode_with(
            &input,
            codec,
            "medium",
            &scratch.0.join("dump.bin"),
            Some(&dump),
            &extra,
        );
        assert!(
            plain == dumped,
            "{codec}: the plan terms changed the stream"
        );
        let trials = npy_body(&dump.join("node/trial.npy"));
        assert!(trials.contains(&1), "{codec}: no node of the tool's trials");
        let costs: Vec<f32> = npy_body(&dump.join("plan/leaf_cost.npy"))
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&b| f32::from_le_bytes(b))
            .collect();
        assert!(
            costs.iter().any(|c| c.is_finite() && *c >= 0.0),
            "{codec}: no costed plan node"
        );
    }
}

/// The bytes of `.npy` column `path` after its header (format 1.0: a 10-byte
/// preamble whose last two bytes give the header length).
fn npy_body(path: &Path) -> Vec<u8> {
    let bytes = fs::read(path).unwrap();
    let header = usize::from(u16::from_le_bytes([bytes[8], bytes[9]]));
    bytes[10 + header..].to_vec()
}

#[test]
fn intra_trial_labels_leave_the_stream_unchanged_and_price_the_trials() {
    let scratch = Scratch::new();
    let input = scratch.0.join("source.yuv");
    fs::write(&input, source()).unwrap();
    let extra = ["--label-intra-trials", "--label-tables", "frame,leaf"];
    for (codec, preset) in [("h264", "veryfast"), ("h264", "medium"), ("hevc", "medium")] {
        let plain = encode(&input, codec, preset, &scratch.0.join("plain.bin"), None);
        let dump = scratch.0.join(format!("trials-{codec}-{preset}"));
        let dumped = encode_with(
            &input,
            codec,
            preset,
            &scratch.0.join("dump.bin"),
            Some(&dump),
            &extra,
        );
        assert!(
            plain == dumped,
            "{codec} {preset}: the trials changed the stream"
        );
        assert!(!dump.join("sb").exists() && !dump.join("node").exists());
        let trials = npy_body(&dump.join("leaf/has_intra_trial.npy"));
        assert!(trials.contains(&1), "{codec} {preset}: no trial priced");
        let losses: Vec<f32> = npy_body(&dump.join("leaf/trial_loss.npy"))
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&b| f32::from_le_bytes(b))
            .collect();
        for (loss, &has) in losses.iter().zip(&trials) {
            assert!(has == 0 || *loss >= 0.0, "{codec} {preset}: loss {loss}");
        }
    }
}

/// Frames coded again under rate control: frames in the re-code case.
const RECODE_FRAMES: usize = 12;
/// A rate the re-code case overflows at its scene change (kbps): at 120 the
/// learned size model forecast H.264's burst and coded
/// it once.
const RECODE_KBPS: &str = "80";
/// The re-code case's strict buffer (ms): at 500 the learned model with its
/// picture-size input forecast VP9's burst inside it and coded it once.
const RECODE_BUFFER_MS: &str = "250";

/// Noisy checkered frames drifting right, with a scene change half way:
/// the frames after it overflow a tight buffer and are coded again.
fn recoded_source() -> Vec<u8> {
    const DRIFT: usize = 2;
    let luma = WIDTH * HEIGHT;
    let mut bytes = Vec::with_capacity(RECODE_FRAMES * luma * 3 / 2);
    for frame in 0..RECODE_FRAMES {
        let changed = frame >= RECODE_FRAMES / 2;
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let u = x + frame * DRIFT;
                let i = (y * WIDTH + x + frame * 977) as u32;
                // A linear congruential step: +-12 of noise per sample.
                let noise = (i.wrapping_mul(1_103_515_245).wrapping_add(12_345) >> 16) % 25;
                let stripes = if changed { 40 * ((x / 32) % 2) } else { 0 };
                let value = (128 + 60 * ((u / 16 + y / 16) % 2) + u % 16 + stripes) % 256;
                bytes.push((value as i32 + noise as i32 - 12).clamp(0, 255) as u8);
            }
        }
        bytes.resize(bytes.len() + luma / 2, 128);
    }
    bytes
}

/// The rate-controlled stream of `input` and the most codings any of its
/// frames took (the rate log's `codings` column), with the dump (every
/// table, and the static trials) into `dump` if given.
fn encode_recoded(
    input: &Path,
    codec: &str,
    scratch: &Path,
    dump: Option<&Path>,
) -> (Vec<u8>, u32) {
    let (output, log) = (scratch.join("recoded.bin"), scratch.join("rate.csv"));
    let mut command = Command::new(env!("CARGO_BIN_EXE_nanocodec"));
    command
        .args(["encode", "--codec", codec, "--preset", "medium"])
        .args(["--input", input.to_str().unwrap()])
        .args(["--output", output.to_str().unwrap()])
        .args([
            "--width",
            &WIDTH.to_string(),
            "--height",
            &HEIGHT.to_string(),
        ])
        .args(["--fps", "30", "--frames", &RECODE_FRAMES.to_string()])
        .args(["--bitrate", RECODE_KBPS, "--peak-bitrate", RECODE_KBPS])
        .args(["--buffer-ms", RECODE_BUFFER_MS, "--strict-buffer"])
        .args(["--rate-log", log.to_str().unwrap()]);
    if let Some(dump) = dump {
        command.args(["--label-dump", dump.to_str().unwrap()]);
        command.arg("--label-static-trials");
    }
    let result = command.output().unwrap();
    assert!(
        result.status.success(),
        "{codec} (dump {}): {}",
        dump.is_some(),
        String::from_utf8_lossy(&result.stderr)
    );
    let text = fs::read_to_string(&log).unwrap();
    let mut lines = text.lines();
    let column = lines
        .next()
        .and_then(|header| header.split(',').position(|name| name == "codings"))
        .expect("the rate log has a codings column");
    let codings = lines
        .filter_map(|line| line.split(',').nth(column)?.parse::<u32>().ok())
        .max()
        .unwrap_or(0);
    (fs::read(output).unwrap(), codings)
}

#[test]
fn the_dump_leaves_recoded_frames_unchanged() {
    let scratch = Scratch::new();
    let input = scratch.0.join("recoded.yuv");
    fs::write(&input, recoded_source()).unwrap();
    for codec in ["h264", "hevc", "av1", "vp9", "av2", "vvc"] {
        let (plain, codings) = encode_recoded(&input, codec, &scratch.0, None);
        assert!(codings > 1, "{codec}: the case re-codes no frame");
        let dump = scratch.0.join(format!("{codec}-recoded"));
        let (dumped, _) = encode_recoded(&input, codec, &scratch.0, Some(&dump));
        assert!(
            plain == dumped,
            "{codec}: the dump changed a re-coded frame's stream"
        );
        // Every coded frame has its leaves, replayed codings too.
        let frames = fs::read(dump.join("leaf/frame.npy")).unwrap();
        assert!(!frames.is_empty(), "{codec}: no leaf rows");
        assert!(dump.join("leaf/static_sads.npy").exists());
    }
}

/// A static skip is labelled a copy (`copied`, from the kept coding): the
/// label once required a decision, which a static skip has none of, and
/// marked every static skip uncopied (Astra, reuse-fix review finding 6).
#[test]
fn a_static_skip_is_labelled_a_copy() {
    let scratch = Scratch::new();
    let input = scratch.0.join("still.yuv");
    let frame = WIDTH * HEIGHT * 3 / 2;
    fs::write(&input, source()[..frame].repeat(FRAMES)).unwrap();
    let dump = scratch.0.join("still-labels");
    let extra = ["--label-tables", "leaf"];
    let output = scratch.0.join("still.bin");
    encode_with(&input, "h264", "medium", &output, Some(&dump), &extra);
    let modes = npy_body(&dump.join("leaf/mode.npy"));
    let copied = npy_body(&dump.join("leaf/copied.npy"));
    assert_eq!(modes.len(), copied.len());
    let skips: Vec<u8> = modes
        .iter()
        .zip(&copied)
        .filter(|&(&mode, _)| mode == nc_encoder::labels::MODE_STATIC_SKIP)
        .map(|(_, &copied)| copied)
        .collect();
    assert!(!skips.is_empty(), "no static skip on a still picture");
    assert!(skips.iter().all(|&copied| copied == 1), "{skips:?}");
}
