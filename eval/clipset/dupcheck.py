#!/usr/bin/env python3
"""Repeated frames in a clip: the share of consecutive frames that are (near-)copies of the frame
before them. A clip build that resamples a variable-rate phone file to a higher rate invents a
near-copy every other frame (2026-12-05: a VC-1K call built at 60 fps from a ~30 fps file whose
r_frame_rate reads 120/1; ffmpeg's fps filter duplicated frames and x264 coded each copy as a
near-identical P frame), and every result on it measured the build, not the content.

    python3 eval/clipset/dupcheck.py FILE... [--start S] [--frames N]

The frames are decoded as they are stored (`-fps_mode passthrough`: no resampling by the check
itself), as grey at CHECK_HEIGHT lines. A frame repeats when its mean absolute difference from the
previous frame is under REPEAT_ABS, or under REPEAT_REL of the median difference of its
NEIGHBOURS frames either side: a copy among moving frames, without calling a still camera's
frames copies (their differences are all small together).
"""

from __future__ import annotations

import argparse
import json
import subprocess

import numpy as np

#: Decoded height for the check (lines): cheap, and copies stay copies.
CHECK_HEIGHT = 180
#: A frame this close to the previous one (mean |difference|, 8-bit levels at CHECK_HEIGHT) is a
#: repeat outright: well under one level of sensor noise.
REPEAT_ABS = 0.05
#: ... or this small a fraction of the typical difference around it.
REPEAT_REL = 0.15
NEIGHBOURS = 4
#: A share of repeats worth a look (the audit's line): held frames in real calls are a few per
#: cent (the rated sets: 2.4 % of frames, sealed log 23).
MAX_REPEAT_SHARE = 0.10
#: The most repeats a BUILD may add over the same window of its source (share of pairs): a
#: build adds none; copies the source has are content and are recorded, not refused
#: (coordinator, 2026-12-05).
MAX_ADDED_SHARE = 0.05


def size(path: str) -> tuple[int, int]:
    out = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries",
                          "stream=width,height:stream_side_data=rotation", "-of", "json", path],
                         capture_output=True, text=True, check=True).stdout
    st = json.loads(out)["streams"][0]
    rot = next((int(d["rotation"]) for d in st.get("side_data_list", []) if "rotation" in d), 0)
    return (st["height"], st["width"]) if rot % 180 else (st["width"], st["height"])


def differences(path: str, start: float = 0.0, frames: int | None = None,
                raw_size: tuple[int, int] | None = None) -> np.ndarray:
    """Mean absolute luma difference of each frame from the one before (len = frames - 1).
    `raw_size` (width, height): `path` is a raw I420 .yuv.zst, as the screens store clips."""
    w, h = raw_size or size(path)
    width = int(round(w * CHECK_HEIGHT / h / 2)) * 2
    scale = ["-vf", f"scale={width}:{CHECK_HEIGHT}:flags=area,format=gray"]
    tail = ["-map", "0:v:0", *(["-frames:v", str(frames)] if frames else []),
            "-fps_mode", "passthrough", *scale, "-f", "rawvideo", "-"]
    if raw_size:
        stored = subprocess.run(["zstd", "-qdcf", path], capture_output=True, check=True).stdout
        if len(stored) % (w * h * 3 // 2):
            raise RuntimeError(f"{path}: {len(stored)} bytes is not a whole number of "
                               f"{w}x{h} frames")
        raw = subprocess.run(["ffmpeg", "-v", "error", "-f", "rawvideo", "-pix_fmt", "yuv420p",
                              "-s", f"{w}x{h}", "-i", "-", *tail], input=stored,
                             capture_output=True, check=True).stdout
    else:
        cmd = ["ffmpeg", "-v", "error", *(["-ss", f"{start:.3f}"] if start else []), "-i",
               path, *tail]
        raw = subprocess.run(cmd, capture_output=True, check=True).stdout
    n = len(raw) // (width * CHECK_HEIGHT)
    if n < 2:
        raise RuntimeError(f"{path}: decoded {n} frames")
    a = np.frombuffer(raw[: n * width * CHECK_HEIGHT], np.uint8).reshape(n, CHECK_HEIGHT, width)
    return np.abs(np.diff(a.astype(np.int16), axis=0)).mean((1, 2))


def repeats(d: np.ndarray) -> np.ndarray:
    """Which differences mark a repeated frame (module doc)."""
    out = d < REPEAT_ABS
    for i in range(len(d)):
        around = np.concatenate([d[max(0, i - NEIGHBOURS): i], d[i + 1: i + 1 + NEIGHBOURS]])
        if len(around) and d[i] < REPEAT_REL * np.median(around):
            out[i] = True
    return out


def repeat_share(path: str, start: float = 0.0, frames: int | None = None,
                 raw_size: tuple[int, int] | None = None) -> tuple[float, int]:
    """(share of consecutive pairs that are repeats, frames checked)."""
    d = differences(path, start, frames, raw_size)
    return float(repeats(d).mean()), len(d) + 1


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("files", nargs="+")
    p.add_argument("--start", type=float, default=0.0)
    p.add_argument("--frames", type=int)
    a = p.parse_args()
    for f in a.files:
        share, n = repeat_share(f, a.start, a.frames)
        flag = "REPEATS" if share > MAX_REPEAT_SHARE else "ok"
        print(f"{share:6.3f} of {n:4d} frames {flag:7s} {f}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
