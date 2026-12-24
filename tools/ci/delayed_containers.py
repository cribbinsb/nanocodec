#!/usr/bin/env python3
"""MP4 and Matroska files of streams with a frame of delay (`structure.delay_frames`).

For each codec, container and B pattern, in even and uneven capture times, across a gap in
capture of 40 s inside a pair and with held inputs, and for one picture alone: ffprobe's presentation times must be the inputs' own from 0 on, decode times
ascending and none after its presentation time, and FFmpeg must decode the file to the
encoder's reconstruction, frame for frame, in order.

    NC_NANOCODEC_BIN=target/gate python3 tools/ci/delayed_containers.py
"""

from __future__ import annotations

import argparse
import hashlib
import json
import subprocess
import sys
import tempfile
from itertools import product
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "eval"))
from nceval.config import find_tool  # noqa: E402

CONTAINERS = {"h264": ("mp4", "mkv"), "hevc": ("mp4", "mkv"), "vvc": ("mp4",),
              "av1": ("mp4", "mkv"), "vp9": ("mp4", "mkv")}
PATTERNS = {"pairs": ("structure.pattern=4",), "layered": ("structure.pattern=5",),
            "random": ("rate.structure_explore_seed=3",)}
FRAMES = 60
FPS = 30
KEY_PERIOD = 25
#: What dav1d says of the encoder's name (AV1 §6.7.1: types 6 to 31 are the user's own).
ENCODER_INFO = "Unknown Metadata OBU type 6"
WIDTH, HEIGHT = 128, 96
FRAME_BYTES = WIDTH * HEIGHT * 3 // 2
#: The input before a gap in capture and the microseconds of the gap, by timing. The longer
#: is past what Matroska's block times reach, between the pictures of a pair.
GAPS = {"even": None, "uneven": (31, 200_000), "gap": (7, 40_000_000)}
#: Inputs that repeat the one before, for the cases with frame holds.
REPEATS = frozenset({5, 8, 9, 10, 26, 40, 41, 59})
#: Matroska times are whole milliseconds; MP4's are exact.
TOLERANCE_S = {"mp4": 1e-4, "mkv": 1.1e-3}


def hashes(path: Path, frame_bytes: int) -> list[str]:
    data = path.read_bytes()
    return [hashlib.md5(data[i:i + frame_bytes]).hexdigest()
            for i in range(0, len(data), frame_bytes)]


def write_clip(path: Path) -> None:
    """A texture that pans, and stops at REPEATS."""
    moved = 0
    with path.open("wb") as out:
        for index in range(FRAMES):
            moved += 3 * (index not in REPEATS)
            for y in range(HEIGHT):
                out.write(bytes(70 + ((x + moved) // 8 * 37 + y // 8 * 91) % 110 + (x * y) % 7
                                for x in range(WIDTH)))
            out.write(bytes([120]) * (WIDTH * HEIGHT // 2))


def uneven_times(gap_after: int, gap_us: int) -> list[int]:
    """Microseconds: a jittered 30 fps with a gap after one input."""
    times, now = [], 0
    for index in range(FRAMES):
        times.append(now)
        now += 33_333 + (index * 7919 % 9_000) - 4_500 + gap_us * (index == gap_after)
    return times


def check(binary: str, case: tuple[str, str, str, str, bool], clip: Path,
          work: Path, frames: int = FRAMES) -> str:
    """The fault of one case, or nothing."""
    codec, container, pattern, timing, holds = case
    out, recon, log = work / f"out.{container}", work / "recon.yuv", work / "log.csv"
    command = [binary, "encode", "--codec", codec, "--input", str(clip), "--width", str(WIDTH),
               "--height", str(HEIGHT), "--fps", str(FPS), "--frames", str(frames),
               "--bitrate", "400", "--intra-period", str(KEY_PERIOD),
               "--param", "structure.delay_frames=1", "--param", f"hold.enable={int(holds)}",
               *(arg for value in PATTERNS[pattern] for arg in ("--param", value)),
               "--output", str(out), "--recon", str(recon), "--rate-log", str(log)]
    times = [index * 1_000_000 / FPS for index in range(frames)]
    if gap := GAPS[timing]:
        times = uneven_times(*gap)
        stamps = work / "times.txt"
        stamps.write_text("# timestamp format v2\n" + "".join(f"{t / 1000}\n" for t in times))
        command += ["--timestamps", str(stamps)]
    done = subprocess.run(command, capture_output=True, text=True, check=False)
    if done.returncode:
        return f"encode: {done.stderr[-300:]}"
    probe = subprocess.run(
        ["ffprobe", "-v", "error", "-select_streams", "v", "-show_entries",
         "packet=pts_time,dts_time:frame=best_effort_timestamp_time", "-show_packets",
         "-show_frames", "-of", "json", str(out)], capture_output=True, text=True, check=False)
    faults = [line for line in probe.stderr.splitlines() if line and ENCODER_INFO not in line]
    if probe.returncode or faults:
        return f"ffprobe: {probe.stderr[-300:]}"
    entries = json.loads(probe.stdout)
    entries = entries.get("packets_and_frames") or entries["packets"] + entries["frames"]
    packets = [e for e in entries if "pts_time" in e and e.get("type", "packet") == "packet"
               and "best_effort_timestamp_time" not in e]
    shown = [float(e["best_effort_timestamp_time"]) for e in entries
             if "best_effort_timestamp_time" in e]
    expected = hashes(recon, FRAME_BYTES)
    if not holds and len(expected) != frames:
        return f"{len(expected)} pictures coded of {frames}"
    decode_times = [float(p["dts_time"]) for p in packets if "dts_time" in p]
    if any(b <= a for a, b in zip(decode_times, decode_times[1:])):
        return "decode times do not ascend"
    if any(float(p["dts_time"]) > float(p["pts_time"]) + 1e-9 for p in packets if "dts_time" in p):
        return "a picture is shown before it is decoded"
    tolerance = TOLERANCE_S[container]
    inputs = [t / 1e6 for t in times]
    if len(shown) != len(expected) or shown != sorted(shown):
        return f"{len(shown)} pictures shown of {len(expected)}, in order: {shown == sorted(shown)}"
    if any(min(abs(t - i) for i in inputs) > tolerance for t in shown):
        return f"times that are no input's: {shown[:8]}"
    if not holds and any(abs(t - i) > tolerance for t, i in zip(shown, inputs)):
        return f"times {shown[:8]} for {inputs[:8]}"
    decoded = work / "decoded.yuv"
    subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", str(out), "-fps_mode", "passthrough",
                    "-f", "rawvideo", "-pix_fmt", "yuv420p", "-y", str(decoded)],
                   check=True, capture_output=True)
    if hashes(decoded, FRAME_BYTES) != expected:
        return "FFmpeg decodes other pictures"
    return ""


def main() -> int:
    argparse.ArgumentParser(description=__doc__.split("\n\n", maxsplit=1)[0]).parse_args()
    binary = str(find_tool("nanocodec"))
    failed = total = 0
    with tempfile.TemporaryDirectory(prefix="nanocodec-containers-") as work:
        clip = Path(work) / "clip.yuv"
        write_clip(clip)
        for codec, containers in CONTAINERS.items():
            cases = [(case, FRAMES) for case in
                     product((codec,), containers, PATTERNS, GAPS, (False, True))]
            cases += [((codec, container, "pairs", "even", False), 1) for container in containers]
            for case, frames in cases:
                fault = check(binary, case, clip, Path(work), frames)
                total += 1
                if fault:
                    failed += 1
                    print(f"FAIL {case}, {frames} inputs: {fault}")
    print(f"{total - failed} of {total} files right")
    return int(failed > 0)


if __name__ == "__main__":
    sys.exit(main())
