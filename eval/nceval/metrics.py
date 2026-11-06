"""Quality metrics for a verified decode (ENCODER_PLAN.md §4.3).

Primary:   psnr_yuv (6:1:1), vmaf_neg, xpsnr_y
Secondary: psnr_y, vmaf, xpsnr_yuv (6:1:1)

MS-SSIM (libvmaf float_ms_ssim) is no longer computed in sweeps: it took
about 70% of all measurement CPU (70 s per 720p 300-frame point vs 30 s for
VMAF + VMAF-NEG together) and is only a secondary metric. Older rows may still
carry an ms_ssim value.

PSNR is computed here directly from the YUV files, so its definition is
exact and under our control: per-frame PSNR per plane (MSE 0 is capped at
PSNR_CAP_DB), averaged over frames (JVET convention), then combined 6:1:1.
XPSNR comes from ffmpeg's xpsnr filter, VMAF/VMAF-NEG from libvmaf.

Besides the sequence values, per-frame PSNR and VMAF are returned so the
results database can explain *where* an encoder loses (ENCODER_PLAN §4.5a).
"""

from __future__ import annotations

import json
import re
import subprocess
import tempfile
from dataclasses import dataclass, field
from pathlib import Path

import numpy as np

from .config import Paths, find_tool
from .yuv import YuvFormat, open_frames

# Bump when a metric's definition or invocation changes: results measured
# with an older revision become stale (see nceval.fingerprint).
METRICS_REVISION = 3  # 2: XPSNR reference first; 3: AV1 bitrate without IVF framing

PSNR_CAP_DB = 100.0
VMAF_THREADS = 2  # sweeps run ~14 points in parallel
PSNR_FRAMES_PER_BLOCK = 32

_XPSNR_LINE = re.compile(r"XPSNR\s+y:\s*([\d.inf]+)\s+u:\s*([\d.inf]+)\s+v:\s*([\d.inf]+)")


@dataclass
class Measurement:
    summary: dict[str, float]
    per_frame: list[dict[str, float]] = field(default_factory=list)


def weighted_yuv(y: float, u: float, v: float) -> float:
    """The JVET 6:1:1 luma/chroma weighting."""
    return (6.0 * y + u + v) / 8.0


def psnr(reference: Path, distorted: Path, fmt: YuvFormat) -> Measurement:
    ref, dist = open_frames(reference, fmt), open_frames(distorted, fmt)
    if len(ref) != len(dist):
        raise ValueError(f"frame counts differ: {len(ref)} vs {len(dist)}")
    # Vectorised over blocks of frames (whole planes at once); the block size
    # bounds memory when many sweep workers run in parallel.
    mse = np.zeros((len(ref), 3))
    planes = ((0, fmt.luma_size), (fmt.luma_size, fmt.luma_size + fmt.chroma_size),
              (fmt.luma_size + fmt.chroma_size, fmt.frame_size))
    for start in range(0, len(ref), PSNR_FRAMES_PER_BLOCK):
        stop = min(start + PSNR_FRAMES_PER_BLOCK, len(ref))
        diff = ref[start:stop].astype(np.int16)
        diff -= dist[start:stop]
        for p, (lo, hi) in enumerate(planes):
            plane = diff[:, lo:hi]
            # einsum sums squares per frame without a big temporary array.
            mse[start:stop, p] = np.einsum("ij,ij->i", plane, plane, dtype=np.int64) / (hi - lo)
    with np.errstate(divide="ignore"):
        per_plane = np.minimum(PSNR_CAP_DB, 10.0 * np.log10(255.0 ** 2 / mse))
    y, u, v = per_plane.mean(axis=0)
    summary = {"psnr_y": float(y), "psnr_u": float(u), "psnr_v": float(v),
               "psnr_yuv": weighted_yuv(y, u, v)}
    per_frame = [{"psnr_y": float(r[0]), "psnr_u": float(r[1]), "psnr_v": float(r[2])}
                 for r in per_plane]
    return Measurement(summary, per_frame)


def xpsnr(reference: Path, distorted: Path, fmt: YuvFormat, fps: float,
          paths: Paths) -> Measurement:
    # ffmpeg's xpsnr treats its FIRST input as the original: the visual
    # activity weights are computed from it (vf_xpsnr.c, do_xpsnr). So the
    # reference must come first, the decoded picture second.
    raw = ["-f", "rawvideo", "-s", f"{fmt.width}x{fmt.height}", "-pix_fmt", "yuv420p",
           "-r", f"{fps:g}"]
    cmd = [str(find_tool("ffmpeg", paths)), "-hide_banner", "-nostdin",
           *raw, "-i", str(reference), *raw, "-i", str(distorted),
           "-lavfi", "xpsnr", "-f", "null", "-"]
    proc = subprocess.run(cmd, stdin=subprocess.DEVNULL, capture_output=True, text=True,
                          check=True)
    match = _XPSNR_LINE.search(proc.stderr)
    if not match:
        raise RuntimeError("could not parse ffmpeg xpsnr output")
    y, u, v = (min(PSNR_CAP_DB, float(x)) for x in match.groups())
    return Measurement({"xpsnr_y": y, "xpsnr_yuv": weighted_yuv(y, u, v)})


def vmaf(reference: Path, distorted: Path, fmt: YuvFormat, paths: Paths) -> Measurement:
    models = paths.anchors / "share" / "vmaf" / "model"
    with tempfile.TemporaryDirectory(prefix="nc-vmaf-") as tmp:
        out_json = Path(tmp) / "vmaf.json"
        cmd = [str(find_tool("vmaf", paths)),
               "-r", str(reference), "-d", str(distorted),
               "-w", str(fmt.width), "-h", str(fmt.height), "-p", "420", "-b", "8",
               "--model", f"path={models / 'vmaf_v0.6.1.json'}:name=vmaf",
               "--model", f"path={models / 'vmaf_v0.6.1neg.json'}:name=vmaf_neg",
               "--threads", str(VMAF_THREADS),
               "--json", "-o", str(out_json), "-q"]
        subprocess.run(cmd, stdin=subprocess.DEVNULL, capture_output=True, text=True, check=True)
        report = json.loads(out_json.read_text())
    pooled = report["pooled_metrics"]
    summary = {"vmaf": pooled["vmaf"]["mean"], "vmaf_neg": pooled["vmaf_neg"]["mean"]}
    frames = sorted(report["frames"], key=lambda f: f["frameNum"])
    per_frame = [{"vmaf": f["metrics"]["vmaf"], "vmaf_neg": f["metrics"]["vmaf_neg"]}
                 for f in frames]
    return Measurement(summary, per_frame)


def all_metrics(reference: Path, distorted: Path, fmt: YuvFormat, fps: float,
                paths: Paths) -> Measurement:
    parts = (psnr(reference, distorted, fmt), xpsnr(reference, distorted, fmt, fps, paths),
             vmaf(reference, distorted, fmt, paths))
    summary: dict[str, float] = {}
    for part in parts:
        summary.update(part.summary)
    frames = len(parts[0].per_frame)
    per_frame = [{} for _ in range(frames)]
    for part in parts:
        if part.per_frame and len(part.per_frame) != frames:
            raise RuntimeError("per-frame metric counts disagree")
        for row, values in zip(per_frame, part.per_frame):
            row.update(values)
    return Measurement(summary, per_frame)
