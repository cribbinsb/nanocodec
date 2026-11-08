"""Quality metrics for a verified decode (ENCODER_PLAN.md §4.3).

Primary:   psnr_yuv (6:1:1), vmaf_v1 (v1.0.16_3d0h), xpsnr_y
Secondary: psnr_y, vmaf, xpsnr_yuv (6:1:1)

Native-geometry float_ms_ssim is an explicit shortlist-only secondary metric;
it is not run by default during V1 sweeps.
Legacy profiles retain the old v0.6.1/v0.6.1neg calls without relabelling them.

PSNR is computed here directly from the YUV files, so its definition is
exact and under our control: per-frame PSNR per plane (MSE 0 is capped at
PSNR_CAP_DB), averaged over frames (JVET convention), then combined 6:1:1.
XPSNR comes from ffmpeg's xpsnr filter, VMAF/VMAF-NEG from libvmaf.

Besides the sequence values, per-frame PSNR and VMAF are returned so the
results database can explain *where* an encoder loses (ENCODER_PLAN §4.5a).
"""

from __future__ import annotations

import json
import hashlib
import re
import subprocess
import tempfile
from dataclasses import dataclass, field
from pathlib import Path

import numpy as np

from .config import Paths, find_tool
from .diskguard import check_disk
from .yuv import YuvFormat, open_frames
from .metric_scratch import metric_directory

# Bump when a metric's definition or invocation changes: results measured
# with an older revision become stale (see nceval.fingerprint).
METRICS_REVISION = 4  # VMAF v1 preprocessing/model, explicit MS-SSIM secondary.
LEGACY_METRICS_REVISION = 3
V1_PROFILE = "vmaf-v1"
LEGACY_PROFILE = "legacy"
VMAF_V1_MODEL = Path("share/vmaf/model/vmaf_v1.0.16/vmaf_v1.0.16_3d0h.json")
VMAF_V1_PREPROCESS_REVISION = 1


def structure_for_profile(tag: str, profile: str) -> str:
    base = tag.removesuffix("-vmaf-v1")
    if profile == LEGACY_PROFILE:
        return base
    if profile != V1_PROFILE:
        raise ValueError(f"unknown measurement profile {profile!r}")
    return base + "-vmaf-v1"


def structure_for_metric(tag: str, metric: str) -> str:
    if metric in ("vmaf", "vmaf_neg"):
        return structure_for_profile(tag, LEGACY_PROFILE)
    if metric == "vmaf_v1":
        return structure_for_profile(tag, V1_PROFILE)
    return tag


def vmaf_v1_protocol(paths: Paths, subsample: int = 1) -> dict:
    model = paths.anchors / VMAF_V1_MODEL
    ffmpeg = find_tool("ffmpeg", paths).resolve()
    version = subprocess.run([str(ffmpeg), "-version"], stdin=subprocess.DEVNULL,
                             capture_output=True, text=True, check=True).stdout.strip()
    return {"preprocessing_ffmpeg": {
                "binary_sha256": hashlib.sha256(ffmpeg.read_bytes()).hexdigest(),
                "version_build_libraries": version}, "metric": "vmaf_v1", "model": "v1.0.16_3d0h",
            "model_sha256": hashlib.sha256(model.read_bytes()).hexdigest(),
            "preprocessing_revision": VMAF_V1_PREPROCESS_REVISION,
            "display": "aspect-preserving1080-height-landscape/1080-width-portrait;nearest-even420",
            "scale": "ffmpeg-bicubic", "pixel_format": "yuv420p10le", "bitdepth": 10,
            "cambi": "original encoded width/height/8-bit", "subsample": subsample}


def vmaf_v1_geometry(fmt: YuvFormat) -> tuple[int, int]:
    even = lambda numerator, denominator: max(2, 2 * ((numerator + denominator) // (2 * denominator)))
    return ((even(fmt.width * 1080, fmt.height), 1080) if fmt.width >= fmt.height else
            (1080, even(fmt.height * 1080, fmt.width)))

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


def vmaf_v1(reference: Path, distorted: Path, fmt: YuvFormat, paths: Paths,
            subsample: int = 1) -> Measurement:
    """Pinned1080p3H v1 model,10-bit bicubic display preprocessing and native CAMBI hints.

    Netflix's pinned resource/doc/models_v1.md specifies the encode-side
    CAMBI options. Input YUV remains unchanged; temporary display copies are removed.
    """
    if subsample < 1:
        raise ValueError("VMAF subsample must be positive")
    model = paths.anchors / VMAF_V1_MODEL
    if not model.is_file():
        raise FileNotFoundError(f"pinned VMAF v1 model missing: {model}")
    width, height = vmaf_v1_geometry(fmt)
    paths.work.mkdir(parents=True, exist_ok=True)
    check_disk(paths.work)
    frame_bytes = fmt.frame_size
    sizes = [source.stat().st_size for source in (reference, distorted)]
    if sizes[0] != sizes[1] or sizes[0] == 0 or sizes[0] % frame_bytes:
        raise ValueError("VMAF inputs must contain equal nonempty complete raw frames")
    required = (sizes[0] // frame_bytes) * width * height * 3 * 2
    with metric_directory(paths.work, required) as root:
        converted = []
        for name, source in [("reference", reference), ("distorted", distorted)]:
            dest = root / (name + ".yuv")
            vmaf_v1_display_copy(source, fmt, dest, paths)
            converted.append(dest)
            check_disk(paths.work)
        return vmaf_v1_score(converted[0], converted[1], fmt, paths, root, subsample)


def vmaf_v1_display_copy(source: Path, fmt: YuvFormat, dest: Path, paths: Paths) -> None:
    """The v1 display-geometry 10-bit copy of `source` that libvmaf scores.

    Exposed so a caller scoring many decodes of one clip can convert the
    reference once (`vmaf_v1_score`); the result is identical to `vmaf_v1`.
    """
    width, height = vmaf_v1_geometry(fmt)
    command = [str(find_tool("ffmpeg", paths)), "-hide_banner", "-nostdin", "-v", "error",
               "-threads", "1", "-filter_threads", "1", "-f", "rawvideo",
               "-pixel_format", "yuv420p", "-video_size", f"{fmt.width}x{fmt.height}",
               "-i", str(source), "-vf", f"scale={width}:{height}:flags=bicubic,format=yuv420p10le",
               "-pix_fmt", "yuv420p10le", "-threads", "1", "-f", "rawvideo", "-y", str(dest)]
    subprocess.run(command, stdin=subprocess.DEVNULL, capture_output=True, text=True, check=True)


def vmaf_v1_score(reference_display: Path, distorted_display: Path, fmt: YuvFormat,
                  paths: Paths, scratch: Path, subsample: int = 1) -> Measurement:
    """Score two `vmaf_v1_display_copy` outputs with the pinned v1 model."""
    model = paths.anchors / VMAF_V1_MODEL
    width, height = vmaf_v1_geometry(fmt)
    out = scratch / f"{distorted_display.stem}.vmaf.json"
    command = [str(find_tool("vmaf", paths)), "-r", str(reference_display),
               "-d", str(distorted_display),
               "-w", str(width), "-h", str(height), "-p", "420", "-b", "10", "--model",
               f"path={model}:name=vmaf_v1:cambi.enc_width={fmt.width}:cambi.enc_height={fmt.height}:cambi.enc_bitdepth=8",
               "--threads", str(VMAF_THREADS), "--subsample", str(subsample), "--json", "-o", str(out), "-q"]
    subprocess.run(command, stdin=subprocess.DEVNULL, capture_output=True, text=True, check=True)
    data = json.loads(out.read_text())
    out.unlink()
    frames = sorted(data["frames"], key=lambda f: f["frameNum"])
    return Measurement({"vmaf_v1": float(data["pooled_metrics"]["vmaf_v1"]["mean"])},
                       [{"vmaf_v1": float(f["metrics"]["vmaf_v1"])} for f in frames])


def ms_ssim(reference: Path, distorted: Path, fmt: YuvFormat, paths: Paths) -> Measurement:
    """Native-geometry8-bit libvmaf float MS-SSIM, raw [0,1] scores."""
    with tempfile.TemporaryDirectory(prefix="nc-ms-ssim-") as tmp:
        out = Path(tmp) / "ms-ssim.json"
        command = [str(find_tool("vmaf", paths)), "-r", str(reference), "-d", str(distorted),
                   "-w", str(fmt.width), "-h", str(fmt.height), "-p", "420", "-b", "8",
                   "--no_prediction", "--feature", "float_ms_ssim", "--threads", str(VMAF_THREADS),
                   "--json", "-o", str(out), "-q"]
        subprocess.run(command, stdin=subprocess.DEVNULL, capture_output=True, text=True, check=True)
        data = json.loads(out.read_text())
    return Measurement({"ms_ssim": float(data["pooled_metrics"]["float_ms_ssim"]["mean"])},
                       [{"ms_ssim": float(f["metrics"]["float_ms_ssim"])}
                        for f in sorted(data["frames"], key=lambda f: f["frameNum"])])


def all_metrics(reference: Path, distorted: Path, fmt: YuvFormat, fps: float,
                paths: Paths, profile: str = V1_PROFILE,
                include_ms_ssim: bool = False, include_xpsnr: bool = True) -> Measurement:
    if profile not in (V1_PROFILE, LEGACY_PROFILE):
        raise ValueError(f"unknown measurement profile {profile!r}")
    parts = [psnr(reference, distorted, fmt)]
    if include_xpsnr:
        parts.append(xpsnr(reference, distorted, fmt, fps, paths))
    if profile == LEGACY_PROFILE:
        parts.append(vmaf(reference, distorted, fmt, paths))
    else:
        parts.append(vmaf_v1(reference, distorted, fmt, paths))
    if include_ms_ssim:
        parts.append(ms_ssim(reference, distorted, fmt, paths))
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
