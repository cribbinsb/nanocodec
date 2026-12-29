#!/usr/bin/env python3
"""Stored camera video: 5 pictures a second, keys every few seconds (docs/analysis/stored-video-2026-12-26.md).

    run.py --nanocodec BIN --clips DIR --clip-set clips.json --out results.json [--quick] [--jobs N]

Every clip is brought to FPS pictures a second at two sizes, coded by every arm of
`arms()` at fixed quantizers, then by the rate-controlled arms of `rate_arms()` whose
targets come from the fixed-quantizer streams. PSNR is the encoder's own squared error
(`--sse-log`); the record of each encode holds every frame's bytes, so that windows of any
length can be checked afterwards (report.py). Runs on the build box.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import csv
import json
import math
import os
import struct
import subprocess
import tempfile
from pathlib import Path

FPS = 5
KEY_SECONDS = 4
SIZES = {"full": 1280, "small": 512}
#: libvmaf's 8-bit cap, as nceval.metrics uses.
PSNR_CAP_DB = 60.0
LADDERS = {"h264": (26, 30, 34, 38), "hevc": (26, 30, 34, 38), "av1": (90, 130, 170, 210),
           "vp9": (90, 130, 170, 210)}
#: Codec and preset pairs compared at fixed quantizers.
RUNGS = (("h264", "veryfast"), ("h264", "medium"), ("hevc", "medium"), ("vp9", "medium"),
         ("av1", "veryfast"), ("av1", "faster"), ("av1", "medium"), ("av1", "slow"))
#: The rungs whose rate modes, key spacings and small size are compared.
FOCUS = (("h264", "veryfast"), ("av1", "faster"))

#: The rungs the quality-led mode is compared at.
QUALITY_RUNGS = FOCUS + (("av1", "medium"), ("hevc", "medium"))


def arms() -> list[dict]:
    """The fixed-quantizer arms."""
    base = [dict(codec=c, preset=p, delay=d, key=KEY_SECONDS, size="full")
            for c, p in RUNGS for d in (0, 1)]
    keys = [dict(codec=c, preset=p, delay=0, key=k, size="full") for c, p in FOCUS for k in (1, 2, 16)]
    small = [dict(codec=c, preset=p, delay=0, key=KEY_SECONDS, size="small") for c, p in FOCUS]
    return [dict(a, mode="qp") for a in base + keys + small]


def rate_arms(fixed: dict) -> list[dict]:
    """The rate modes run against one fixed-quantizer stream (`fixed`: its record)."""
    arm = {k: fixed[k] for k in ("codec", "preset", "delay", "key", "size", "clip", "qp")}
    mean = fixed["kbps"]
    peak = max(window_kbps(fixed["bytes"], 10))
    # The command line takes whole kbit/s.
    mean, loose, tight = (max(1, round(rate)) for rate in (mean, 3 * mean, 0.7 * peak))
    return [
        dict(arm, mode="cbr1s", kbps_target=mean, buffer_ms=1000),
        dict(arm, mode="cbr30s", kbps_target=mean, buffer_ms=30000),
        dict(arm, mode="floor-loose", kbps_target=loose, buffer_ms=30000, min_qp=fixed["qp"]),
        dict(arm, mode="floor-tight", kbps_target=tight, buffer_ms=10000, min_qp=fixed["qp"]),
    ]


def follow_up_arms() -> list[dict]:
    """`--follow-up`: the key frame's quantizer at a fixed quantizer, by key spacing."""
    offsets = {"h264": (0, 2, 4, 6, 8), "av1": (0, 20, 40, 60)}
    return [dict(codec=c, preset=p, delay=0, key=k, size="full", mode=f"key{o:+d}", extra=["--key-qp-offset", str(o)])
            for c, p in FOCUS for k in (KEY_SECONDS, 16) for o in offsets[c]]


def follow_up_rate_arms(fixed: dict) -> list[dict]:
    """`--follow-up`: delay at a target rate, and a ceiling the encoder may not pass."""
    arm = {k: fixed[k] for k in ("codec", "preset", "key", "size", "clip", "qp")}
    mean, tight = (max(1, round(r)) for r in (fixed["kbps"], 0.7 * max(window_kbps(fixed["bytes"], 10))))
    # A bucket of half the window drained at half the ceiling cannot pass the ceiling in any window.
    return [dict(arm, delay=d, mode="cbr30s", kbps_target=mean, buffer_ms=30000) for d in (0, 1)] + [
        dict(arm, delay=0, mode="floor-strict", kbps_target=max(1, tight // 2), buffer_ms=10000,
             min_qp=fixed["qp"], extra=["--strict-buffer"])]


def quality_arms(fixed: dict) -> list[dict]:
    """`--quality`: the quality-led mode at a loose and a tight ceiling."""
    arm = {k: fixed[k] for k in ("codec", "preset", "delay", "key", "size", "clip", "qp")}
    loose = max(1, round(3 * fixed["kbps"]))
    tight = max(1, round(0.7 * max(window_kbps(fixed["bytes"], 10))))
    def quality(name: str, kbps: int) -> dict:
        return dict(arm, mode=name, quality=fixed["qp"], kbps_target=kbps, window_s=10)
    return [quality("quality", loose), quality("quality-tight", tight)]


#: `--anchors`: seconds between keys, fewest and most between anchors (0: none), and
#: `ltr.anchor_levels` where it is not 1.
ANCHOR_LAYOUTS = ((KEY_SECONDS, 0, 0), (16, 0, 0), (16, 1, 1), (16, 2, 2), (16, 4, 4), (16, 1, 2), (16, 1, 4), (32, 1, 4),
                  (16, 1, 4, 2), (32, 1, 4, 2), (32, 1, 8, 2))
#: The rungs they are compared at.
ANCHOR_RUNGS = FOCUS + (("av1", "medium"),)


#: The layouts compared in the rate modes too.
ANCHOR_RATE_LAYOUTS = ((KEY_SECONDS, 0, 0), (16, 0, 0), (16, 1, 1), (16, 1, 4), (16, 1, 4, 2))


def anchor_extra(fewest: int, most: int, levels: int = 1) -> list[str]:
    """The options of anchors `fewest` to `most` seconds apart (0: none)."""
    return ["--param", f"ltr.anchor_interval={fewest * FPS}",
            "--param", f"ltr.anchor_max_interval={most * FPS}",
            "--param", f"ltr.anchor_levels={levels}"] if fewest else []


def anchor_name(fewest: int, most: int, levels: int = 1) -> str:
    """Such an arm's mode."""
    return f"anchor{fewest}-{most}" + "+small" * (levels - 1) if fewest else ""


def anchor_arms() -> list[dict]:
    """`--anchors`: rare keys with anchors (`ltr.anchor_interval`) between them."""
    return [dict(codec=c, preset=p, delay=0, key=key, size="full", mode=anchor_name(*anchor) or "qp",
                 extra=anchor_extra(*anchor)) for c, p in ANCHOR_RUNGS for key, *anchor in ANCHOR_LAYOUTS]


def anchor_rate_arms(fixed: dict) -> list[dict]:
    """`--anchors`: the same at a target rate, and at a held quality under a loose ceiling."""
    arm = {k: fixed[k] for k in ("codec", "preset", "delay", "size", "clip", "qp")}
    mean, loose = (max(1, round(f * fixed["kbps"])) for f in (1, 3))
    out = []
    for key, *anchor in ANCHOR_RATE_LAYOUTS:
        layout, name = dict(arm, key=key, extra=anchor_extra(*anchor)), f"-{anchor_name(*anchor)}".rstrip("-")
        out += [dict(layout, mode=f"cbr30s{name}", kbps_target=mean, buffer_ms=30000),
                dict(layout, mode=f"quality{name}", quality=fixed["qp"], kbps_target=loose, window_s=10)]
    return out


def window_kbps(sizes: list[int], seconds: int) -> list[float]:
    """The rate over every window of `seconds` (the whole stream if it is shorter)."""
    n = min(seconds * FPS, len(sizes))
    return [sum(sizes[i:i + n]) * 8 * FPS / n / 1000 for i in range(len(sizes) - n + 1)]


def h26x_or_ivf_sizes(path: Path, frames: int) -> list[int]:
    """Bytes by input frame, from an IVF file's own times (a held input has none)."""
    data, sizes, at = path.read_bytes(), [0] * frames, 32
    while at < len(data):
        size, pts = struct.unpack_from("<IQ", data, at)
        sizes[min(pts, frames - 1)] += size
        at += 12 + size
    return sizes


def mkv_sizes(path: Path, frames: int) -> list[int]:
    """Bytes by input frame of an H.264 or HEVC stream written to Matroska."""
    text = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "packet=pts_time,size",
                           "-of", "csv=p=0", str(path)], check=True, capture_output=True, text=True).stdout
    sizes = [0] * frames
    for line in text.split():
        pts, size = line.split(",")[:2]
        sizes[min(round(float(pts) * FPS), frames - 1)] += int(size)
    return sizes


def psnr_yuv(log: Path, width: int, height: int) -> tuple[float, list[float]]:
    """Mean per-frame PSNR (6:1:1), and the luma PSNR of every frame."""
    planes, luma = [[], [], []], []
    with log.open() as rows:
        for row in csv.DictReader(rows):
            for i, (name, area) in enumerate((("y", width * height), ("u", width * height // 4),
                                              ("v", width * height // 4))):
                sse = int(row[f"sse_{name}"])
                value = PSNR_CAP_DB if sse == 0 else min(PSNR_CAP_DB, 10 * math.log10(255**2 * area / sse))
                planes[i].append(value)
            luma.append(round(planes[0][-1], 3))
    y, u, v = (sum(p) / len(p) for p in planes)
    return (6 * y + u + v) / 8, luma


def pictures_decoded(marks: Path, sizes: list[int]) -> list[int]:
    """Pictures decoded to show each input: its key, its last anchor, a small one after that,
    and those coded after it."""
    out, needed, reached = [], 0, 0
    with marks.open() as rows:
        kinds = {int(row["frame"]): row["kind"] for row in csv.DictReader(rows)}
    for at, size in enumerate(sizes):
        if at in kinds:
            if kinds[at] != "small_anchor":
                reached = 1 if kinds[at] == "key" else 2
            needed = reached + (kinds[at] == "small_anchor")
        elif size:
            needed += 1
        out.append(needed)
    return out


def encode(binary: Path, work: Path, sources: dict, arm: dict) -> dict:
    """Code one arm and return its record."""
    source = sources[arm["clip"], arm["size"]]
    with tempfile.TemporaryDirectory(dir=work) as scratch:
        ivf = arm["codec"] in ("av1", "vp9")
        out, log, marks = (Path(scratch, n) for n in ("s.ivf" if ivf else "s.mkv", "sse.csv", "marks.csv"))
        command = [str(binary), "encode", "--codec", arm["codec"], "--preset", arm["preset"],
                   "--input", source["path"], "--width", str(source["width"]), "--height", str(source["height"]),
                   "--fps", str(FPS), "--frames", str(source["frames"]), "--intra-period", str(arm["key"] * FPS),
                   "--output", str(out), "--sse-reference", source["path"], "--sse-log", str(log), "--anchor-log", str(marks)]
        if arm["delay"]:
            command += ["--param", "structure.delay_frames=1"]
        if "quality" in arm:
            command += ["--quality", str(arm["quality"]), "--max-bitrate", str(arm["kbps_target"]),
                        "--max-bitrate-seconds", str(arm["window_s"])]
        elif "kbps_target" not in arm:
            command += ["--qp", str(arm["qp"])]
        else:
            command += ["--bitrate", str(arm["kbps_target"]), "--buffer-ms", str(arm["buffer_ms"])]
            if "min_qp" in arm:
                command += ["--min-qp", str(arm["min_qp"])]
        command += arm.get("extra", [])
        process = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
        errors = process.stderr.read()
        _, status, usage = os.wait4(process.pid, 0)
        if status:
            raise RuntimeError(f"{' '.join(command)}: {errors[-600:]}")
        sizes = (h26x_or_ivf_sizes if ivf else mkv_sizes)(out, source["frames"])
        psnr, luma = psnr_yuv(log, source["width"], source["height"])
        decoded = pictures_decoded(marks, sizes)
    return dict(arm, bytes=sizes, kbps=sum(sizes) * 8 * FPS / len(sizes) / 1000, psnr=psnr, luma=luma, decoded=decoded,
                cpu_ms=(usage.ru_utime + usage.ru_stime) * 1000 / source["frames"])


def prepare(clips: Path, work: Path, clip: dict, size: str) -> dict:
    """The clip at FPS pictures a second, within the size's longest side, as raw I420."""
    scale = min(1.0, SIZES[size] / max(clip["width"], clip["height"]))
    width, height = (2 * round(clip[s] * scale / 2) for s in ("width", "height"))
    path = work / f"{clip['name']}-{size}.yuv"
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", str(clips / clip["file"]), "-vf",
                    f"fps={FPS},scale={width}:{height}:flags=lanczos", "-pix_fmt", "yuv420p",
                    "-f", "rawvideo", str(path)], check=True)
    return dict(path=str(path), width=width, height=height, frames=path.stat().st_size * 2 // (3 * width * height))


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--nanocodec", type=Path, required=True)
    ap.add_argument("--clips", type=Path, required=True)
    ap.add_argument("--clip-set", type=Path, required=True)
    ap.add_argument("--out", type=Path, required=True)
    ap.add_argument("--quick", action="store_true", help="two clips: a check of the whole path")
    ap.add_argument("--follow-up", action="store_true", help="the second run's arms (follow_up_arms)")
    ap.add_argument("--quality", action="store_true", help="the quality-led mode (quality_arms)")
    ap.add_argument("--anchors", action="store_true", help="rare keys with anchors (anchor_arms)")
    ap.add_argument("--fps", type=int, default=FPS, help="pictures a second (keys stay at the same seconds)")
    ap.add_argument("--jobs", type=int, default=os.cpu_count())
    args = ap.parse_args()
    globals()["FPS"] = args.fps
    clip_set = json.loads(args.clip_set.read_text())["clips"]
    clip_set = clip_set[:2] if args.quick else clip_set
    with tempfile.TemporaryDirectory(prefix="nanocodec-stored-") as scratch, concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        work = Path(scratch)
        keys = [(c, s) for c in clip_set for s in SIZES]
        made = pool.map(lambda k: prepare(args.clips, work, *k), keys)
        sources = {(c["name"], s): source for (c, s), source in zip(keys, made)}
        def run(arm: dict) -> dict:
            return encode(args.nanocodec, work, sources, arm)
        if args.follow_up:
            rungs = FOCUS + (("av1", "medium"),)
            wanted = follow_up_arms() + [dict(a) for a in arms() if (a["codec"], a["preset"]) in rungs
                                         and a["key"] in (KEY_SECONDS, 16) and a["size"] == "full" and not a["delay"]]
        elif args.anchors:
            wanted = anchor_arms()
        elif args.quality:
            wanted = [a for a in arms() if (a["codec"], a["preset"]) in QUALITY_RUNGS and not a["delay"]
                      and a["key"] == KEY_SECONDS and a["size"] == "full"]
        else:
            wanted = arms()
        fixed = list(pool.map(run, [dict(a, clip=c["name"], qp=q) for a in wanted for c in clip_set
                                    for q in LADDERS[a["codec"]]]))
        plain = [r for r in fixed if r["mode"] == "qp" and r["key"] == KEY_SECONDS
                 and r["size"] == "full" and not r["delay"]]
        focus = plain if args.follow_up or args.quality else [r for r in plain if (r["codec"], r["preset"]) in FOCUS]
        rate = (follow_up_rate_arms if args.follow_up else quality_arms if args.quality
                else anchor_rate_arms if args.anchors else rate_arms)
        rated = list(pool.map(run, [a for r in focus for a in rate(r)]))
    args.out.write_text(json.dumps({"clips": clip_set, "records": fixed + rated}))
    print(f"{len(fixed)} + {len(rated)} encodes of {len(clip_set)} clips")


if __name__ == "__main__":
    main()
