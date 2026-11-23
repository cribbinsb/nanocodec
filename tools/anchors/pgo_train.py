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
    pgo_train.py --smoke ...   one family per mode on the first clip: the installed
                               binaries' check

TOOL is the record's tool name (x264, x265, openh264-harness, SvtAv1EncApp, vpxenc,
svc_encoder_rtc for libaom: its CBR program, aomenc in Fixed QP, kvazaar, vvencFFapp).
Clips are 1280x720 I420 (.yuv). The last line printed describes the training for the
build record (build_record.py --pgo).
"""

from __future__ import annotations

import argparse
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "eval"))
from nceval import fairness  # noqa: E402

WIDTH, HEIGHT = 1280, 720
#: The chart's middle CBR rung at 720p30 (docs/benchmark-fairness.toml [shared] rate_kbps),
#: and the training clips' nominal rate.
TRAIN_KBPS, FPS = 600, 30
#: The middle of each scale's CTC table (nceval/ctc/conditions.py POINTS): QP for the
#: H.264/HEVC/VVC encoders, the 0-63 quantizer for libvpx, libaom and SVT-AV1.
MID_QP = {"x264": 32, "x265": 32, "openh264-harness": 32, "kvazaar": 32, "vvencFFapp": 32,
          "SvtAv1EncApp": 40, "vpxenc": 40, "svc_encoder_rtc": 40}
#: One key per clip, as the benchmark (frames < keyint).
KEYINT = 300


def jobs_for(tool: str, clips: list[Path], frames: int, work: Path, bin_dir: Path,
             cfg: Path | None, smoke: bool) -> list[list[str]]:
    """Every family x mode x clip argv; with `smoke`, each mode's first family on one clip.
    The '+drop' rows are left out: they differ from their family only in frame dropping,
    and openh264's harness exits on a skipped frame (it codes every frame for the metrics)."""
    families = [f for f, (t, _) in fairness.families().items()
                if t == tool and not f.endswith(fairness.DROP_SUFFIX)]
    if not families:
        raise SystemExit(f"no charted family runs {tool}")
    argvs = []
    for mode in ("cbr", "qp"):
        for family in families:
            try:
                argvs += [fairness.command(family, mode, {
                    "BIN": str(bin_dir), "CFG": str(cfg or ""), "INPUT": str(clip),
                    "OUTPUT": str(work / f"{family}-{mode}-{index}.bin"), "W": WIDTH,
                    "H": HEIGHT, "FPS_NUM": FPS, "FPS_DEN": 1, "N": frames, "KEYINT": KEYINT,
                    "KBPS": TRAIN_KBPS, "QP": MID_QP[tool]}) for index, clip in enumerate(clips)]
            except fairness.NotCharted:
                continue
            if smoke:
                break
    return argvs


def run(argv: list[str], log: Path) -> int:
    with log.open("a") as out:
        out.write("+ " + " ".join(argv) + "\n")
        out.flush()
        return subprocess.run(argv, stdout=out, stderr=subprocess.STDOUT,
                              stdin=subprocess.DEVNULL, check=False).returncode


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--tool", required=True)
    ap.add_argument("--bin", type=Path, required=True)
    ap.add_argument("--cfg", type=Path)
    ap.add_argument("--work", type=Path, required=True)
    ap.add_argument("--jobs", type=int, default=8)
    ap.add_argument("--frames", type=int, help="frames per clip (default: the whole clip)")
    ap.add_argument("--smoke", action="store_true")
    ap.add_argument("clips", type=Path, nargs="+")
    args = ap.parse_args()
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
    print(f"the benchmark record's commands (nceval.fairness.command) for every charted "
          f"{args.tool} family but the +drop rows: CBR {TRAIN_KBPS} kbps and Fixed QP {MID_QP[args.tool]}, "
          f"{len(clips)} clips x {frames} frames, {len(argvs)} encodes")


if __name__ == "__main__":
    main()
