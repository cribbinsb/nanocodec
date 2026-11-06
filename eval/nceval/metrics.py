"""Quality metrics for a verified decode (ENCODER_PLAN.md §4.3).

Primary:   psnr_yuv (6:1:1), vmaf_neg, xpsnr_y
Secondary: psnr_y, vmaf, ms_ssim, xpsnr_yuv (6:1:1)

PSNR is computed here directly from the YUV files, so its definition is
exact and under our control: per-frame PSNR per plane (MSE 0 is capped at
PSNR_CAP_DB), averaged over frames (JVET convention), then combined 6:1:1.
XPSNR comes from ffmpeg's xpsnr filter, VMAF/VMAF-NEG/MS-SSIM from libvmaf.
"""

from __future__ import annotations

import json
import re
import subprocess
import tempfile
from pathlib import Path

import numpy as np

from .config import Paths, find_tool
from .yuv import YuvFormat, open_frames, split_planes

PSNR_CAP_DB = 100.0
VMAF_THREADS = 4

_XPSNR_LINE = re.compile(r"XPSNR\s+y:\s*([\d.inf]+)\s+u:\s*([\d.inf]+)\s+v:\s*([\d.inf]+)")


def weighted_yuv(y: float, u: float, v: float) -> float:
    """The JVET 6:1:1 luma/chroma weighting."""
    return (6.0 * y + u + v) / 8.0


def psnr(reference: Path, distorted: Path, fmt: YuvFormat) -> dict[str, float]:
    ref, dist = open_frames(reference, fmt), open_frames(distorted, fmt)
    if len(ref) != len(dist):
        raise ValueError(f"frame counts differ: {len(ref)} vs {len(dist)}")
    per_plane = np.zeros((len(ref), 3))
    for i in range(len(ref)):
        for p, (a, b) in enumerate(zip(split_planes(ref[i], fmt), split_planes(dist[i], fmt))):
            mse = np.mean((a.astype(np.int32) - b.astype(np.int32)) ** 2)
            per_plane[i, p] = PSNR_CAP_DB if mse == 0 else min(PSNR_CAP_DB,
                                                                10.0 * np.log10(255.0 ** 2 / mse))
    y, u, v = per_plane.mean(axis=0)
    return {"psnr_y": float(y), "psnr_u": float(u), "psnr_v": float(v),
            "psnr_yuv": weighted_yuv(y, u, v)}


def xpsnr(reference: Path, distorted: Path, fmt: YuvFormat, fps: float,
          paths: Paths) -> dict[str, float]:
    raw = ["-f", "rawvideo", "-s", f"{fmt.width}x{fmt.height}", "-pix_fmt", "yuv420p",
           "-r", f"{fps:g}"]
    cmd = [str(find_tool("ffmpeg", paths)), "-hide_banner", "-nostdin",
           *raw, "-i", str(distorted), *raw, "-i", str(reference),
           "-lavfi", "xpsnr", "-f", "null", "-"]
    proc = subprocess.run(cmd, stdin=subprocess.DEVNULL, capture_output=True, text=True,
                          check=True)
    match = _XPSNR_LINE.search(proc.stderr)
    if not match:
        raise RuntimeError("could not parse ffmpeg xpsnr output")
    y, u, v = (min(PSNR_CAP_DB, float(x)) for x in match.groups())
    return {"xpsnr_y": y, "xpsnr_yuv": weighted_yuv(y, u, v)}


def vmaf(reference: Path, distorted: Path, fmt: YuvFormat, paths: Paths) -> dict[str, float]:
    models = paths.anchors / "share" / "vmaf" / "model"
    with tempfile.TemporaryDirectory(prefix="nc-vmaf-") as tmp:
        out_json = Path(tmp) / "vmaf.json"
        cmd = [str(find_tool("vmaf", paths)),
               "-r", str(reference), "-d", str(distorted),
               "-w", str(fmt.width), "-h", str(fmt.height), "-p", "420", "-b", "8",
               "--model", f"path={models / 'vmaf_v0.6.1.json'}:name=vmaf",
               "--model", f"path={models / 'vmaf_v0.6.1neg.json'}:name=vmaf_neg",
               "--feature", "float_ms_ssim", "--threads", str(VMAF_THREADS),
               "--json", "-o", str(out_json), "-q"]
        subprocess.run(cmd, stdin=subprocess.DEVNULL, capture_output=True, text=True, check=True)
        pooled = json.loads(out_json.read_text())["pooled_metrics"]
    return {"vmaf": pooled["vmaf"]["mean"], "vmaf_neg": pooled["vmaf_neg"]["mean"],
            "ms_ssim": pooled["float_ms_ssim"]["mean"]}


def all_metrics(reference: Path, distorted: Path, fmt: YuvFormat, fps: float,
                paths: Paths) -> dict[str, float]:
    results: dict[str, float] = {}
    results.update(psnr(reference, distorted, fmt))
    results.update(xpsnr(reference, distorted, fmt, fps, paths))
    results.update(vmaf(reference, distorted, fmt, paths))
    return results
