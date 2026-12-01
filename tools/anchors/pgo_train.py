#!/usr/bin/env python3
"""Train a PGO-instrumented reference encoder on the benchmark's own command lines.

build_anchors.sh --opt runs this between a tool's instrumented build and its
profile-use build (docs/PROCEDURES.md "Reference builds"). Every charted family of the
tool (nceval.fairness.families) codes each training clip twice, with the exact argv the
benchmark runs (nceval.fairness.command): CBR at the chart's middle rate, and Fixed QP at
the middle of the tool's CTC quantizer table (docs/benchmark-procedure.md section 4).
Encodes run side by side: gcc's profile runtime merges concurrent processes' counters
under a file lock.

    pgo_train.py --tool TOOL --bin DIR [--cfg DIR] --work DIR [--jobs N] [--frames N] CLIP...
    pgo_train.py --smoke ...   one family per mode (ours: per codec) on the first clip:
                               the installed binaries' check
    pgo_train.py --tool nanocodec --bin DIR --work DIR --set MANIFEST --clip-dir DIR \
        --presets FILE [--jobs N]
                               ours, as tools/dev/pgo_build.sh trains it: a training set
                               of clips at their own sizes and ladder rungs (TrainingClip)

TOOL is the record's tool name (x264, x265, openh264-harness, SvtAv1EncApp, vpxenc,
svc_encoder_rtc for libaom: its CBR program, aomenc in Fixed QP, kvazaar, vvencFFapp), or
nanocodec. Positional clips are 1280x720 I420 (.yuv). The last line printed describes the
training for the build record (build_record.py --pgo).

Ours with --set (owner question 2026-12-01, "do we use the right training for PGO?"): every
shipped preset (--presets, one `codec stem args...` line each, written by pgo_build.sh from
the tree being built) codes every clip of the set with the record's CBR command at the
clip's rung, and our decoder decodes each stream, so the profile sees the benchmark's whole
window (one key per 150 frames), its sizes, its rate ladder and its flags (strict buffer,
hold, peak), and the shipped decoder. Fixed QP is left out: BP-4 measures CBR only.
"""

from __future__ import annotations

import argparse
import json
import platform
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "eval"))
from nceval import fairness, rate_ladder  # noqa: E402

WIDTH, HEIGHT = 1280, 720
#: The chart's middle CBR rung at 720p30 (docs/benchmark-fairness.toml [shared] rate_kbps),
#: and the training clips' nominal rate.
TRAIN_KBPS, FPS = 600, 30
#: The middle of each scale's CTC table (nceval/ctc/conditions.py POINTS): QP for the
#: H.264/HEVC/VVC encoders, the 0-63 quantizer for libvpx, libaom and SVT-AV1.
MID_QP = {"x264": 32, "x265": 32, "openh264-harness": 32, "kvazaar": 32, "vvencFFapp": 32,
          "SvtAv1EncApp": 40, "vpxenc": 40, "aomenc": 40, "svc_encoder_rtc": 40}
#: Ours per codec: the middle of its scale's CTC table (the 0-255 qindex for AV1, VP9, AV2).
OURS_MID_QP = {"h264": 32, "hevc": 32, "vvc": 32, "av1": 160, "vp9": 160, "av2": 160}
#: The record's x86-only option pairs, left out on other hosts: x265's AVX-512 tier
#: (docs/benchmark-fairness.toml, x265 "--asm avx512") is not an aarch64 one, and x265
#: refuses it there; on aarch64 x265's own run-time dispatch picks its NEON/SVE/SVE2 kernels.
X86_ONLY_OPTIONS = (("--asm", "avx512"),)
#: One key per clip, as the benchmark (frames < keyint).
KEYINT = 300


def jobs_for(tool: str, clips: list[Path], frames: int, work: Path, bin_dir: Path,
             cfg: Path | None, smoke: bool) -> list[list[str]]:
    """Every family x mode x clip argv; with `smoke`, each mode's first family on one clip
    (ours: the first of each codec).
    The '+drop' rows are left out: they differ from their family only in frame dropping,
    and openh264's harness exits on a skipped frame (it codes every frame for the metrics)."""
    families = {f: v for f, (t, v) in fairness.families().items()
                if t == tool and not f.endswith(fairness.DROP_SUFFIX)}
    if not families:
        raise SystemExit(f"no charted family runs {tool}")
    argvs = []
    for mode in ("cbr", "qp"):
        smoked: set[str | None] = set()
        for family, values in families.items():
            if smoke and values.get("CODEC") in smoked:
                continue
            qp = OURS_MID_QP[values["CODEC"]] if tool == "nanocodec" else MID_QP[tool]
            try:
                argvs += [fairness.command(family, mode, {
                    "BIN": str(bin_dir), "CFG": str(cfg or ""), "INPUT": str(clip),
                    "OUTPUT": str(work / f"{family}-{mode}-{index}.bin"), "W": WIDTH,
                    "H": HEIGHT, "FPS_NUM": FPS, "FPS_DEN": 1, "N": frames, "KEYINT": KEYINT,
                    "KBPS": TRAIN_KBPS, "QP": qp}) for index, clip in enumerate(clips)]
            except fairness.NotCharted:
                continue
            smoked.add(values.get("CODEC"))
    return [host_argv(argv) for argv in argvs]


#: The family whose record command ours trains with; each shipped preset's own arguments
#: are appended (the record's {PRESET_ARGS} is empty at medium).
OURS_TRAINING_FAMILY = "nanocodec-{codec}@medium"
#: The SVC presets' (av1/vp9 l2-*, l3-*) structure option, which the CLI refuses beside the
#: record's flat --temporal-layers.
SCALABILITY, TEMPORAL_LAYERS = "--scalability", "--temporal-layers"
#: Our CLI's stream extension per codec (the decoder reads the container from it).
OURS_EXT = {"h264": "264", "hevc": "hevc", "vvc": "vvc"}


@dataclass(frozen=True)
class TrainingClip:
    """One cut of a training set manifest (eval/clipset/pgo_training_*.json)."""
    path: Path
    width: int
    height: int
    frames: int
    kbps: int


def training_clips(manifest: Path, clip_dir: Path) -> list[TrainingClip]:
    """The set's cuts in `clip_dir` (NAME.yuv), each at its rung scaled to its size at
    FPS, as the benchmark scales it (nceval.rate_ladder)."""
    entry = json.loads(manifest.read_text())
    out = []
    for clip in entry["clips"]:
        width, height = clip.get("width", entry.get("width")), clip.get("height", entry.get("height"))
        rung = clip.get("rung_kbps", TRAIN_KBPS)
        out.append(TrainingClip(clip_dir / f"{clip['name']}.yuv", width, height, entry["frames"],
                                rate_ladder.scaled_kbps(rung, width, height, FPS)))
    return out


def ours_jobs(presets: list[list[str]], clips: list[TrainingClip], work: Path,
              bin_dir: Path) -> list[list[list[str]]]:
    """Per shipped preset x clip: the record's CBR encode, then our decode of its stream."""
    jobs = []
    for codec, stem, *preset_args in presets:
        for index, clip in enumerate(clips):
            stream = work / f"{codec}-{stem}-{index}.{OURS_EXT.get(codec, 'ivf')}"
            encode = fairness.command(OURS_TRAINING_FAMILY.format(codec=codec), "cbr", {
                "BIN": str(bin_dir), "INPUT": str(clip.path), "OUTPUT": str(stream),
                "W": clip.width, "H": clip.height, "FPS_NUM": FPS, "FPS_DEN": 1,
                "N": clip.frames, "KEYINT": KEYINT, "KBPS": clip.kbps})
            if SCALABILITY in preset_args:  # a scalable preset sets its own layers
                at = encode.index(TEMPORAL_LAYERS)
                del encode[at:at + 2]
            encode += preset_args
            decode = [str(bin_dir / "nanocodec"), "decode", "--codec", codec, "--input",
                      str(stream), "--frame-md5", "/dev/null"]
            jobs.append([encode, decode])
    return jobs


def host_argv(argv: list[str]) -> list[str]:
    """`argv` without X86_ONLY_OPTIONS when this host is not x86_64."""
    if platform.machine() == "x86_64":
        return argv
    out: list[str] = []
    for word in argv:
        if out and (out[-1], word) in X86_ONLY_OPTIONS:
            out.pop()
        else:
            out.append(word)
    return out


def run(argv: list[str], log: Path) -> int:
    with log.open("a") as out:
        out.write("+ " + " ".join(argv) + "\n")
        out.flush()
        return subprocess.run(argv, stdout=out, stderr=subprocess.STDOUT,
                              stdin=subprocess.DEVNULL, check=False).returncode


def run_chain(argvs: list[list[str]], log: Path) -> int:
    """The commands in order, stopping at the first that fails (its exit code)."""
    for argv in argvs:
        code = run(argv, log)
        if code:
            return code
    return 0


def train_ours(args: argparse.Namespace) -> None:
    """--set: ours on a training set manifest (the module doc)."""
    clips = training_clips(args.set, args.clip_dir)
    presets = [line.split() for line in args.presets.read_text().splitlines() if line.strip()]
    args.work.mkdir(parents=True, exist_ok=True)
    jobs = ours_jobs(presets, clips, args.work, args.bin.resolve())
    log = args.work / "train.log"
    # the slowest jobs first (most pixels), so the pool does not end on one long encode
    order = sorted(range(len(jobs)), key=lambda i: -clips[i % len(clips)].width)
    with ThreadPoolExecutor(args.jobs) as pool:
        codes = dict(zip(order, pool.map(lambda i: run_chain(jobs[i], log), order)))
    failed = [" ".join(jobs[i][0]) for i in order if codes[i]]
    if failed:
        raise SystemExit(f"{len(failed)} of {len(jobs)} encodes failed (log {log}); first: {failed[0]}")
    print(f"the benchmark record's CBR command (nceval.fairness.command) for every shipped "
          f"preset ({len(presets)}), {args.set.name}: {len(clips)} clips x "
          f"{clips[0].frames} frames at their own sizes and ladder rungs, each stream "
          f"decoded; {len(jobs)} encodes")


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--tool", required=True)
    ap.add_argument("--bin", type=Path, required=True)
    ap.add_argument("--cfg", type=Path)
    ap.add_argument("--work", type=Path, required=True)
    ap.add_argument("--jobs", type=int, default=8)
    ap.add_argument("--frames", type=int, help="frames per clip (default: the whole clip)")
    ap.add_argument("--smoke", action="store_true")
    ap.add_argument("--set", type=Path, help="ours: a training set manifest (needs --clip-dir, --presets)")
    ap.add_argument("--clip-dir", type=Path, help="--set: the directory of its cuts")
    ap.add_argument("--presets", type=Path, help="--set: the shipped presets, one line each")
    ap.add_argument("clips", type=Path, nargs="*")
    args = ap.parse_args()
    if args.set:
        if args.tool != fairness.OURS_TOOL or not (args.clip_dir and args.presets):
            ap.error("--set trains nanocodec and needs --clip-dir and --presets")
        train_ours(args)
        return
    if not args.clips:
        ap.error("no clips")
    frame_bytes = WIDTH * HEIGHT * 3 // 2
    frames = args.frames or min(c.stat().st_size // frame_bytes for c in args.clips)
    clips = args.clips[:1] if args.smoke else args.clips
    args.work.mkdir(parents=True, exist_ok=True)
    argvs = jobs_for(args.tool, clips, frames, args.work, args.bin.resolve(), args.cfg,
                     args.smoke)
    log = args.work / "train.log"
    with ThreadPoolExecutor(args.jobs) as pool:
        codes = list(pool.map(lambda a: run(a, log), argvs))
    failed = [" ".join(a) for a, c in zip(argvs, codes) if c]
    if failed:
        raise SystemExit(f"{len(failed)} of {len(argvs)} encodes failed (log {log}); first: {failed[0]}")
    qp = MID_QP.get(args.tool, "at the middle of each codec's table")
    print(f"the benchmark record's commands (nceval.fairness.command) for every charted "
          f"{args.tool} family but the +drop rows: CBR {TRAIN_KBPS} kbps and Fixed QP {qp}, "
          f"{len(clips)} clips x {frames} frames, {len(argvs)} encodes")


if __name__ == "__main__":
    main()
