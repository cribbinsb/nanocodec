"""nceval's door to the one scorer, `tools/bench/score.py` (owner, 2026-12-09: one scoring
path): the tools that score pictures outside the benchmark (nceval.svcbase / svc_chart, the
loss simulation nceval.losssim) hand them to `score.picture_metrics`, the function the
benchmark's own scoring calls. Nothing here computes a metric.
"""

from __future__ import annotations

import importlib
import os
import sys
from pathlib import Path

from . import perframe
from .metrics import Measurement, weighted_yuv
from .slots import cpu_slots, gpu_slots
from .yuv import YuvFormat

#: tools/bench, where the scorer lives.
BENCH_TOOLS = Path(__file__).resolve().parents[2] / "tools" / "bench"


def bench_module(name: str):
    """A module of the benchmark's tools (tools/bench/NAME.py), imported once."""
    if str(BENCH_TOOLS) not in sys.path:
        sys.path.insert(0, str(BENCH_TOOLS))
    return importlib.import_module(name)


def shared_scorer():
    """tools/bench/score.py: the one module that computes metrics from decoded pictures."""
    return bench_module("score")


def score_pictures(source: Path, pictures: Path, fmt: YuvFormat, frames: int, fps: float,
                   work: Path) -> Measurement:
    """PSNR per plane, VMAF v1 and MS-SSIM per frame of `pictures` (`frames` I420 pictures at
    `fmt`) against `source`'s first `frames` frames, on this PC's GPU (score.py's `vmafx`
    backend); `work` holds the scorer's report.

    Each backend has one owner of its GPU slot: the direct VMAFx run takes it here; the frame
    pipe (score.py's DIRECT_ENV "0") takes it inside `metrics.score_files`, so it is not held
    here too (2026-12-09 review: holding both deadlocked at NC_GPU_SLOTS=1)."""
    score = shared_scorer()
    if score.direct_metrics():
        with gpu_slots(1), cpu_slots(1):
            record = score.picture_metrics(source, pictures, fmt, frames, fps, work,
                                           score.VMAFX_BACKEND)
    else:
        record = score.picture_metrics(source, pictures, fmt, frames, fps, work,
                                       score.VMAFX_BACKEND)
    return measurement_of(record, frames)


def score_psnr(source: Path, pictures: Path, fmt: YuvFormat, frames: int) -> Measurement:
    """PSNR per plane and PSNR-YUV of `pictures` (`frames` I420 pictures) against `source`'s
    first `frames`, on the CPU: no GPU slot (the loss simulation's PSNR-only scores, e.g.
    its start-up grid). The same per-plane PSNR as the full score's (`metrics.PsnrMetric`)."""
    return shared_scorer().picture_psnr(source, pictures, fmt, frames)


def measurement_of(record: dict, frames: int) -> Measurement:
    """The scorer's record (`pooled`, `per_frame` by metric) as a Measurement (PSNR-YUV the
    6:1:1 of the pooled planes)."""
    per_frame = [{key: values[i] for key, values in perframe.frames(record).items()}
                 for i in range(frames)]
    summary = dict(record["pooled"])
    summary["psnr_yuv"] = weighted_yuv(summary["psnr_y"], summary["psnr_u"], summary["psnr_v"])
    return Measurement(summary, per_frame)


def memory_path(name: str) -> tuple[int, Path]:
    """An anonymous in-memory file and a path to it (the decoded pictures a scorer reads are
    never written to disk; score.py does the same on the PC). Close the descriptor to free it."""
    fd = shared_scorer().memory_file(name)
    return fd, Path(f"/proc/{os.getpid()}/fd/{fd}")
