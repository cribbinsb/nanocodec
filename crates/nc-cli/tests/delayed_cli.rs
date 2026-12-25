//! The command line with a frame of delay (`structure.delay_frames`): `--simulate-loss`,
//! `--qp-replay`, MP4 and Matroska output, and `nanocodec session`.
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use nc_encoder::Codec;

use crate::delayed_repeats::{HEIGHT, WIDTH, frame, frame_of, picture_bytes};

const CODECS: [&str; 6] = ["h264", "hevc", "vvc", "av1", "vp9", "av2"];
const FRAMES: usize = 24;
const FRAME_BYTES: usize = WIDTH * HEIGHT * 3 / 2;

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let scratch = Self(crate::scratch::unique_dir(name));
        let clip: Vec<u8> = (0..FRAMES).flat_map(|i| picture_bytes(&frame(i))).collect();
        fs::write(scratch.path("in.yuv"), clip).unwrap();
        scratch
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// `nanocodec MODE` of the clip in pairs, every input coded.
fn command(mode: &str, codec: &str, scratch: &Scratch) -> Command {
    command_at("300", mode, codec, scratch)
}

/// [`command`] at `kbps`.
fn command_at(kbps: &str, mode: &str, codec: &str, scratch: &Scratch) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nanocodec"));
    command
        .args([mode, "--codec", codec, "--input"])
        .arg(scratch.path("in.yuv"))
        .args(["--width", &WIDTH.to_string()])
        .args(["--height", &HEIGHT.to_string()])
        .args([
            "--bitrate",
            kbps,
            "--fps",
            "30",
            "--frames",
            &FRAMES.to_string(),
        ])
        .args(["--param", "structure.delay_frames=1"])
        .args(["--param", "structure.pattern=4"])
        .args(["--param", "hold.enable=0"]);
    if codec == "av1" {
        // As a session codes it, which returns loss reports.
        command.args(["--param", "av1.frame_ids=1"]);
    }
    command
}

fn run(command: &mut Command) {
    let output = command.output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{command:?}: {stderr}");
}

fn decoded(codec: &str, stream: &Path, scratch: &Scratch) -> Vec<u8> {
    let out = scratch.path("decoded.yuv");
    run(Command::new(env!("CARGO_BIN_EXE_nanocodec"))
        .args(["decode", "--codec", codec, "--input"])
        .arg(stream)
        .arg("--output")
        .arg(&out));
    fs::read(out).unwrap()
}

/// A lost picture is left out with those that need it, the rest decodes, and the
/// long-term reference repairs the picture without a key.
#[test]
fn a_simulated_loss_leaves_out_what_a_receiver_cannot_decode() {
    let scratch = Scratch::new("delayed-loss");
    for codec in CODECS {
        // The anchor, and the picture between, of a pair.
        for lost in ["10", "9"] {
            let (stream, recon, log) = ("out.bin", "recon.yuv", "log.csv");
            run(command("encode", codec, &scratch)
                .args(["--ltr-interval", "4", "--simulate-loss", lost])
                .arg("--output")
                .arg(scratch.path(stream))
                .arg("--recon")
                .arg(scratch.path(recon))
                .arg("--display-recon")
                .arg(scratch.path("display.yuv"))
                .arg("--rate-log")
                .arg(scratch.path(log)));
            let expected = fs::read(scratch.path(recon)).unwrap();
            let pictures = expected.len() / FRAME_BYTES;
            assert!(
                (FRAMES - 3..FRAMES).contains(&pictures),
                "{codec}: {pictures} left"
            );
            let shown = decoded(codec, &scratch.path(stream), &scratch);
            assert!(shown == expected, "{codec}, {lost} lost");
            let display = fs::read(scratch.path("display.yuv")).unwrap();
            assert!(display == expected, "{codec}, {lost} lost: display");
            let log = fs::read_to_string(scratch.path(log)).unwrap();
            assert_eq!(log.matches("Key").count(), 1, "{codec}, {lost} lost: {log}");
        }
    }
}

/// A lost key: nothing is shown until the key that repairs it.
#[test]
fn a_lost_first_key_leaves_out_what_came_before_the_next() {
    let scratch = Scratch::new("delayed-lost-key");
    for codec in CODECS {
        let sent = |name: &str| scratch.path(name);
        run(command("encode", codec, &scratch)
            .args(["--simulate-loss", "0", "--output"])
            .arg(sent("out.bin"))
            .arg("--recon")
            .arg(sent("recon.yuv"))
            .arg("--display-recon")
            .arg(sent("display.yuv")));
        let expected = fs::read(sent("recon.yuv")).unwrap();
        let pictures = expected.len() / FRAME_BYTES;
        assert!(
            (FRAMES - 3..FRAMES).contains(&pictures),
            "{codec}: {pictures} left"
        );
        let shown = decoded(codec, &sent("out.bin"), &scratch);
        assert!(shown == expected, "{codec}");
        assert!(
            fs::read(sent("display.yuv")).unwrap() == expected,
            "{codec}: display"
        );
    }
}

/// The picture between is dropped where its anchor was just marked as the long-term
/// reference, and never where that anchor is lost: it is the repair.
#[test]
fn a_long_term_anchor_lets_the_picture_between_be_dropped() {
    let scratch = Scratch::new("delayed-drop-long-term");
    let (log, recon) = (scratch.path("log.csv"), scratch.path("recon.yuv"));
    // A rate (kbit/s) and a buffer so small that the first pair fills it: it does so in a
    // narrow range of each codec's, since the pair must also be coded at all.
    for (codec, kbps, buffer_ms) in [("vp9", "40", "100"), ("av2", "56", "80")] {
        // The first pair is inputs 2 and 1. The second input is where the key, received,
        // may be replaced as the long-term reference.
        for (lost, dropped) in [("21", true), ("2", false)] {
            run(command_at(kbps, "encode", codec, &scratch)
                .args(["--frame-drop", "--buffer-ms", buffer_ms])
                .args(["--ltr-interval", "2", "--simulate-loss", lost])
                .arg("--output")
                .arg(scratch.path("out.bin"))
                .arg("--recon")
                .arg(&recon)
                .arg("--rate-log")
                .arg(&log));
            let rows = fs::read_to_string(&log).unwrap();
            let row = rows.lines().nth(3).unwrap();
            let is = row.split(',').nth(1);
            assert_eq!(is == Some("Dropped"), dropped, "{codec}, {lost}: {row}");
            let shown = decoded(codec, &scratch.path("out.bin"), &scratch);
            assert!(shown == fs::read(&recon).unwrap(), "{codec}, {lost} lost");
        }
    }
}

/// The input is read at each size from the frame `--resize` names on, whichever input
/// waits then.
#[test]
fn a_new_size_is_read_from_the_frame_named() {
    let scratch = Scratch::new("delayed-resize");
    let small = |i: usize| frame_of(i, (WIDTH / 2, HEIGHT / 2));
    let clip: Vec<u8> = (0..FRAMES)
        .flat_map(|i| match i {
            9..16 => picture_bytes(&small(i)),
            _ => picture_bytes(&frame(i)),
        })
        .collect();
    fs::write(scratch.path("in.yuv"), &clip).unwrap();
    let whole = format!("16:{WIDTH}x{HEIGHT}");
    let half = format!("9:{}x{}", WIDTH / 2, HEIGHT / 2);
    for codec in CODECS {
        run(command("encode", codec, &scratch)
            .args(["--resize", &half, "--resize", &whole])
            .arg("--output")
            .arg(scratch.path("out.bin"))
            .arg("--display-recon")
            .arg(scratch.path("display.yuv")));
        let display = fs::read(scratch.path("display.yuv")).unwrap();
        assert_eq!(display.len(), clip.len(), "{codec}");
        let shown = decoded(codec, &scratch.path("out.bin"), &scratch);
        assert!(shown == display, "{codec}");
    }
}

/// A quantizer set for an input codes that input, whichever is coded first.
#[test]
fn a_replayed_quantizer_stays_with_its_input() {
    let scratch = Scratch::new("delayed-replay");
    let replay = scratch.path("replay.txt");
    let quantizer = |input: usize| 30 + input % 7;
    let lines: Vec<String> = (0..FRAMES).map(|i| quantizer(i).to_string()).collect();
    fs::write(&replay, lines.join("\n")).unwrap();
    for codec in CODECS {
        let log = scratch.path("log.csv");
        run(command("encode", codec, &scratch)
            .arg("--qp-replay")
            .arg(&replay)
            .arg("--output")
            .arg(scratch.path("out.bin"))
            .arg("--rate-log")
            .arg(&log));
        let text = fs::read_to_string(&log).unwrap();
        let mut rows = text.lines().map(|row| row.split(',').collect::<Vec<_>>());
        let header = rows.next().unwrap();
        let column = header.iter().position(|&name| name == "qp").unwrap();
        let coded: Vec<usize> = rows.map(|row| row[column].parse().unwrap()).collect();
        // The key, pairs (the later input first), and the last input alone.
        let pairs = (1..FRAMES - 1)
            .step_by(2)
            .flat_map(|first| [first + 1, first]);
        let order: Vec<usize> = [0].into_iter().chain(pairs).chain([FRAMES - 1]).collect();
        let expected: Vec<usize> = order.into_iter().map(quantizer).collect();
        assert_eq!(coded, expected, "{codec}");
    }
}

/// Offsets for a key's input shape that key, whichever input is coded before it, and
/// those for another input nothing.
#[test]
fn key_offsets_stay_with_their_input() {
    const KEY: usize = 9;
    let scratch = Scratch::new("delayed-key-offsets");
    for codec in ["h264", "hevc", "av1"] {
        let stream = |offsets_of: Option<usize>| {
            let mut encode = command("encode", codec, &scratch);
            encode.args(["--intra-period", &KEY.to_string()]);
            if let Some(input) = offsets_of {
                let row = |y: usize| (0..WIDTH / 8).map(move |x| if x < y { " -6" } else { " 6" });
                let map: String = (0..HEIGHT / 8).flat_map(|y| row(y).chain(["\n"])).collect();
                let file = scratch.path("offsets.txt");
                fs::write(&file, format!("frame {input}\n{map}")).unwrap();
                encode.arg("--key-offsets").arg(file);
            }
            run(encode.arg("--output").arg(scratch.path("out.bin")));
            fs::read(scratch.path("out.bin")).unwrap()
        };
        let plain = stream(None);
        assert!(stream(Some(KEY)) != plain, "{codec}: the key's");
        assert!(stream(Some(KEY - 1)) == plain, "{codec}: before the key");
        assert!(stream(Some(KEY + 1)) == plain, "{codec}: after the key");
    }
}

/// Step a session through the clip, each unit received as `arrival` says and
/// acknowledged or reported at once; the units' statuses, and how many are keys.
fn converse(session: &mut Child, arrival: impl Fn(u64) -> String) -> (Vec<String>, usize) {
    let mut ask = session.stdin.take().unwrap();
    let mut replies = BufReader::new(session.stdout.take().unwrap()).lines();
    let mut reply = move || replies.next().unwrap().unwrap();
    let (mut statuses, mut keys) = (Vec::new(), 0);
    for tick in 0..=FRAMES {
        writeln!(ask, "{}", if tick < FRAMES { "encode" } else { "finish" }).unwrap();
        let count = reply();
        let count: usize = count.strip_prefix("units ").unwrap().parse().unwrap();
        let units: Vec<String> = (0..count).map(|_| reply()).collect();
        for unit in units {
            keys += usize::from(unit.split(' ').nth(2) == Some("key"));
            let index: u64 = unit.split(' ').nth(1).unwrap().parse().unwrap();
            writeln!(ask, "receive {index} {}", arrival(index)).unwrap();
            let status = reply();
            let status = status.strip_prefix(&format!("received {index} ")).unwrap();
            // An upper layer lost is reported as that layer.
            let answer = match status {
                "good" => format!("ack {index}"),
                "base-only" | "enh-frozen" => format!("loss {index} 1"),
                _ => format!("loss {index}"),
            };
            writeln!(ask, "{answer}").unwrap();
            statuses.push(status.to_owned());
        }
        writeln!(ask, "show").unwrap();
    }
    (statuses, keys)
}

const LAYERED_CODECS: [&str; 2] = ["av1", "vp9"];

/// Two spatial layers in a session: a lost upper layer leaves the base on screen until
/// that layer is repaired, a lost base until the key.
#[test]
fn a_session_plays_what_is_left_of_a_layered_unit() {
    let scratch = Scratch::new("delayed-session-layers");
    for codec in LAYERED_CODECS {
        for (arrival, lost) in [("1 1", ""), ("1 0", "base-only"), ("0 1", "lost")] {
            let display = scratch.path("shown.yuv");
            let mut session = command("session", codec, &scratch)
                .args(["--scalability", "L2T1", "--display"])
                .arg(&display)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let of = |index| if index == 9 { arrival } else { "1 1" };
            let (statuses, _) = converse(&mut session, |index| of(index).to_owned());
            assert!(session.wait().unwrap().success(), "{codec}");
            let case = format!("{codec}, {arrival}: {statuses:?}");
            assert_eq!(statuses.len(), FRAMES, "{case}");
            let wrong: Vec<usize> = (0..FRAMES).filter(|&at| statuses[at] != "good").collect();
            if lost.is_empty() {
                assert_eq!(wrong, [], "{case}");
            } else {
                assert_eq!(statuses[9], lost, "{case}");
                assert!(wrong.iter().all(|at| (9..=12).contains(at)), "{case}");
            }
            let shown = fs::read(&display).unwrap();
            assert_eq!(shown.len(), FRAMES * FRAME_BYTES, "{case}");
        }
    }
}

/// A lost layer is left out with what needs it, the rest decodes at every operating
/// point, and the layer is repaired without a key.
#[test]
fn a_simulated_loss_of_a_layer_keeps_the_ones_below() {
    let scratch = Scratch::new("delayed-loss-layers");
    for codec in LAYERED_CODECS {
        for lost in ["10:1", "9:1"] {
            let rows = |loss: &[&str]| {
                let table = scratch.path("layers.csv");
                run(command("encode", codec, &scratch)
                    .args(["--scalability", "L2T1"])
                    .args(loss)
                    .arg("--output")
                    .arg(scratch.path("out.ivf"))
                    .arg("--layer-md5")
                    .arg(&table));
                fs::read_to_string(table).unwrap()
            };
            let layers = |table: &str, layer: &str| {
                let rows = table.lines().skip(1).map(|row| row.split(',').collect());
                rows.filter(|row: &Vec<_>| row[1] == layer).count()
            };
            let whole = rows(&[]);
            assert_eq!([layers(&whole, "0"), layers(&whole, "1")], [FRAMES; 2]);
            let left = rows(&["--simulate-loss", lost]);
            assert_eq!(layers(&left, "0"), FRAMES, "{codec}, {lost}");
            let upper = layers(&left, "1");
            assert!(
                (FRAMES - 4..FRAMES).contains(&upper),
                "{codec}, {lost}: {upper}"
            );
            assert_eq!(left.matches("Key").count(), whole.matches("Key").count());
            // The top layer left of each unit.
            let mut expected: Vec<&str> = Vec::new();
            let mut last = "";
            for row in left.lines().skip(1) {
                let row: Vec<_> = row.split(',').collect();
                if row[0] == last {
                    expected.pop();
                }
                last = row[0];
                expected.push(row[7]);
            }
            let output = Command::new(env!("CARGO_BIN_EXE_nanocodec"))
                .args(["decode", "--codec", codec, "--frame-md5", "-", "--input"])
                .arg(scratch.path("out.ivf"))
                .output()
                .unwrap();
            let shown = String::from_utf8(output.stdout).unwrap();
            assert!(output.status.success(), "{codec}, {lost}");
            assert_eq!(
                shown.lines().collect::<Vec<_>>(),
                expected,
                "{codec}, {lost}"
            );
        }
    }
}

/// A lost unit, or base layer, of a layered stream: the reconstruction holds the
/// pictures a receiver of the rest decodes, no other.
#[test]
fn a_simulated_loss_of_a_layered_unit_leaves_what_is_decoded() {
    let scratch = Scratch::new("delayed-loss-units");
    for codec in LAYERED_CODECS {
        for scalability in ["L2T1", "L2T1_KEY", "L3T1"] {
            for lost in ["9", "10", "9:0", "10:0"] {
                let [stream, recon, shown] =
                    ["out.ivf", "recon.yuv", "shown.yuv"].map(|name| scratch.path(name));
                run(command("encode", codec, &scratch)
                    .args(["--scalability", scalability, "--simulate-loss", lost])
                    .arg("--output")
                    .arg(&stream)
                    .arg("--display-recon")
                    .arg(&recon));
                run(Command::new(env!("CARGO_BIN_EXE_nanocodec"))
                    .args(["decode", "--codec", codec, "--input"])
                    .arg(&stream)
                    .arg("--output")
                    .arg(&shown));
                let (recon, shown) = (fs::read(&recon).unwrap(), fs::read(&shown).unwrap());
                let case = format!("{codec} {scalability}, {lost} lost");
                let [kept, decoded] = [&recon, &shown].map(|p| p.len() / FRAME_BYTES);
                assert_eq!(kept, decoded, "{case}: pictures kept and decoded");
                assert!((FRAMES - 4..FRAMES).contains(&kept), "{case}: {kept}");
                assert!(recon == shown, "{case}");
            }
        }
    }
}

/// `nanocodec session`: every unit is received, one pair lost and reported, and each
/// input's picture is on screen one interval later, the last good one while frozen.
#[test]
fn a_session_shows_every_input_one_interval_later() {
    let scratch = Scratch::new("delayed-session");
    for codec in CODECS {
        for lost in [None, Some(9)] {
            let recon = scratch.path("recon.yuv");
            if lost.is_none() {
                run(command("encode", codec, &scratch)
                    .arg("--output")
                    .arg(scratch.path("out.bin"))
                    .arg("--display-recon")
                    .arg(&recon));
            }
            let display = scratch.path("shown.yuv");
            let mut session = command("session", codec, &scratch)
                .args(["--ltr-interval", if lost.is_some() { "4" } else { "0" }])
                .arg("--display")
                .arg(&display)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let arrives = |index| Some(index) != lost;
            let (statuses, keys) =
                converse(&mut session, |index| u8::from(arrives(index)).to_string());
            assert!(session.wait().unwrap().success(), "{codec}");
            let shown = fs::read(&display).unwrap();
            assert_eq!(shown.len(), FRAMES * FRAME_BYTES, "{codec}");
            assert_eq!(keys, 1, "{codec}, {lost:?} lost: no key repairs it");
            assert!(statuses.iter().all(|s| s != "mismatch"), "{codec}");
            let frozen = statuses.iter().filter(|s| *s != "good").count();
            if lost.is_none() {
                assert_eq!(frozen, 0, "{codec}");
                assert!(shown == fs::read(&recon).unwrap(), "{codec}");
            } else {
                assert!((1..=2).contains(&frozen), "{codec}: {frozen} units frozen");
                let picture = |at: usize| &shown[at * FRAME_BYTES..(at + 1) * FRAME_BYTES];
                assert!(picture(9) == picture(8), "{codec}: 9 is missing");
                assert!(picture(11) != picture(10), "{codec}: repaired at 11");
            }
        }
    }
}

/// The containers' own times are checked with `FFmpeg` (`tools/ci/delayed_containers.py`);
/// here that every codec a container carries is written.
#[test]
fn containers_take_streams_with_a_frame_of_delay() {
    let scratch = Scratch::new("delayed-containers");
    for (codec, containers) in [
        (Codec::H264, &["mp4", "mkv"][..]),
        (Codec::Hevc, &["mp4", "mkv"]),
        (Codec::Vvc, &["mp4"]),
        (Codec::Av1, &["mp4", "mkv", "webm"]),
        (Codec::Vp9, &["mp4", "mkv", "webm"]),
    ] {
        let name = format!("{codec:?}").to_lowercase();
        for container in containers {
            let out = scratch.path(&format!("out.{container}"));
            run(command("encode", &name, &scratch).arg("--output").arg(&out));
            let bytes = fs::read(&out).unwrap();
            let offsets = bytes.windows(4).any(|kind| kind == b"ctts");
            let reordered = matches!(codec, Codec::H264 | Codec::Hevc | Codec::Vvc);
            assert_eq!(
                offsets,
                reordered && *container == "mp4",
                "{name}.{container}"
            );
        }
    }
}
