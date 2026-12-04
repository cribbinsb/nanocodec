//! A colour change on still luma is coded: the refined static fast path
//! (`decision.refined_skip`) tests luma against the reconstruction, and
//! without its chroma veto a patch whose U moved 128 -> 192 on constant
//! luma kept the reference's 128 for the rest of the clip (review,
//! 2026-12-04: H.264 veryfast, QP 28, held through frame 19). Flat and
//! layered (L1T3: frames whose reference is not the previous picture),
//! with the fast path on and off.
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

const WIDTH: usize = 320;
const HEIGHT: usize = 192;
const FRAMES: usize = 20;
/// The frame the patch's colour changes on.
const CHANGE: usize = 4;
/// The patch, in luma samples: a 32x32 square in the still half.
const PATCH: (usize, usize, usize) = (224, 64, 32);
const U_BEFORE: u8 = 128;
const U_AFTER: u8 = 192;
/// How far from the new U the reconstruction's patch centre may be.
const TOLERANCE: u8 = 8;

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "nanocodec-cli-colour-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The patch in chroma samples (4:2:0): left, top and side.
fn chroma_patch() -> (usize, usize, usize) {
    let (x, y, side) = PATCH;
    (x / 2, y / 2, side / 2)
}

/// Frame `t`: a moving diagonal texture in the left half, constant luma in
/// the right half, the patch's U changing on frame [`CHANGE`].
fn frame(t: usize) -> Vec<u8> {
    let mut data = vec![0u8; WIDTH * HEIGHT * 3 / 2];
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            data[y * WIDTH + x] = if x < WIDTH / 2 {
                (64 + ((x + y + 3 * t) % 16) * 8) as u8
            } else {
                100
            };
        }
    }
    let (cw, ch) = (WIDTH / 2, HEIGHT / 2);
    let (u, v) = data[WIDTH * HEIGHT..].split_at_mut(cw * ch);
    v.fill(128);
    u.fill(U_BEFORE);
    if t >= CHANGE {
        let (cx, cy, cs) = chroma_patch();
        for y in cy..cy + cs {
            u[y * cw + cx..y * cw + cx + cs].fill(U_AFTER);
        }
    }
    data
}

/// The display reconstruction of the clip, H.264 veryfast at QP 28.
fn reconstruct(scratch: &Path, input: &Path, extra: &[&str]) -> Vec<u8> {
    let stream = scratch.join("stream.bin");
    let recon = scratch.join("recon.yuv");
    let size = |n: usize| n.to_string();
    let output = Command::new(env!("CARGO_BIN_EXE_nanocodec"))
        .args(["encode", "--codec", "h264", "--preset", "veryfast"])
        .args(["--input", input.to_str().unwrap()])
        .args(["--output", stream.to_str().unwrap()])
        .args(["--display-recon", recon.to_str().unwrap()])
        .args(["--width", &size(WIDTH), "--height", &size(HEIGHT)])
        .args(["--fps", "30", "--frames", &size(FRAMES), "--qp", "28"])
        .args(extra)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{extra:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    fs::read(recon).unwrap()
}

#[test]
fn a_colour_change_on_still_luma_is_coded() {
    let scratch = Scratch::new();
    let input = scratch.0.join("input.yuv");
    fs::write(&input, (0..FRAMES).flat_map(frame).collect::<Vec<u8>>()).unwrap();
    let frame_size = WIDTH * HEIGHT * 3 / 2;
    let (cx, cy, cs) = chroma_patch();
    let centre = WIDTH * HEIGHT + (cy + cs / 2) * (WIDTH / 2) + cx + cs / 2;
    let mut failures = Vec::new();
    for fast in ["0", "1"] {
        for layers in ["1", "3"] {
            let param = format!("decision.refined_skip={fast}");
            let extra = ["--param", &param, "--temporal-layers", layers];
            let recon = reconstruct(&scratch.0, &input, &extra);
            assert_eq!(recon.len(), frame_size * FRAMES);
            for t in CHANGE..FRAMES {
                let u = recon[t * frame_size + centre];
                if u.abs_diff(U_AFTER) > TOLERANCE {
                    failures.push(format!("{extra:?} frame {t}: U {u}, not {U_AFTER}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
