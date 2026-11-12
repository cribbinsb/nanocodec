#!/usr/bin/env python3
"""NVENC encode speed for the chart's hardware encoders (eval/nceval/chart.py HARDWARE).

NVENC is fixed-function GPU hardware, so its speed is not comparable with the
chart's single-core CPU fps: it is recorded as the wall-clock throughput of one
stream and shown beside the chart, never on its speed axis. Each family is
timed with the chart's own command (cbr.Family.command: low-delay CBR) at the
CPU timing's rung and on its clips (anchor_chart_timing RUNG_KBPS, CLIPS),
FRAMES frames read from the page-cached raw clip, the stream discarded:

    fps = (FRAMES - 1) / (t(FRAMES) - t(1))

so ffmpeg's start-up and the NVENC session setup (about as long as a whole
150-frame encode) are excluded; the median of ROUNDS rounds per clip. One
stream at a time, holding an NVENC slot (nceval.slots), so the GPU's other
load (VMAFx scoring) is the only contention: say so when quoting it.

    cd eval && PYTHONPATH=. python3 ../tools/dev/nvenc_timing.py \\
        --out ../docs/results/bd-vs-speed-timing-nvenc.json
"""

from __future__ import annotations

import argparse
import json
import pathlib
import statistics
import subprocess
import sys
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from anchor_chart_timing import CLIPS, FRAMES, INTRA_PERIOD, RUNG_KBPS  # noqa: E402

ROUNDS = 5
#: The frame count whose time is subtracted: ffmpeg start-up and session setup.
SETUP_FRAMES = 1


def wall_seconds(family, clip, kbps: int, frames: int) -> float:
    cmd = family.command(clip, frames, INTRA_PERIOD, pathlib.Path("/dev/null"), None, kbps=kbps)
    began = time.perf_counter()
    subprocess.run(cmd, check=True, capture_output=True, stdin=subprocess.DEVNULL)
    return time.perf_counter() - began


def clip_fps(family, clip) -> float:
    from nceval.cbr import clip_targets
    from nceval.slots import nvenc_slots

    kbps = clip_targets(clip, (RUNG_KBPS,))[0]
    rounds = []
    with nvenc_slots():
        wall_seconds(family, clip, kbps, FRAMES)  # warm-up: page cache, driver
        for _ in range(ROUNDS):
            full = wall_seconds(family, clip, kbps, FRAMES)
            setup = wall_seconds(family, clip, kbps, SETUP_FRAMES)
            rounds.append((FRAMES - SETUP_FRAMES) / (full - setup))
    return statistics.median(rounds)


def platform() -> str:
    from nceval.config import find_tool

    gpu = subprocess.run(["nvidia-smi", "--query-gpu=name,driver_version",
                          "--format=csv,noheader", "--id=0"],
                         capture_output=True, text=True, check=True).stdout.strip()
    ffmpeg = subprocess.run([str(find_tool("ffmpeg")), "-version"], capture_output=True,
                            text=True, check=True).stdout.split()[2]
    return f"{gpu.replace(', ', ' NVENC, driver ')}, ffmpeg {ffmpeg}"


def main() -> None:
    from nceval.chart import HARDWARE
    from nceval.cbr import nvenc_family
    from nceval.config import load_paths
    from nceval.realuse import main_clips

    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out", required=True, help="timing JSON for chart render "
                                                     "--timing-hardware")
    parser.add_argument("--points", help="comma-separated hardware families (default: all)")
    args = parser.parse_args()
    paths = load_paths()
    clips = [main_clips(paths)[name] for name in CLIPS]
    names = args.points.split(",") if args.points else [name for name, _ in HARDWARE]
    out = pathlib.Path(args.out)
    timing = json.loads(out.read_text()) if out.is_file() else {"points": {}}
    timing.update(platform=platform(), rung_kbps=RUNG_KBPS, frames=FRAMES, rounds=ROUNDS)
    for name in names:
        family = nvenc_family(name, paths)
        fps = {clip.name: round(clip_fps(family, clip), 1) for clip in clips}
        timing["points"][name] = {"fps": fps}
        print(name, fps, flush=True)
    out.write_text(json.dumps(timing, indent=1) + "\n")


if __name__ == "__main__":
    main()
