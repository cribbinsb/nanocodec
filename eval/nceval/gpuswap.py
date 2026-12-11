"""Blue-green swaps of the VMAFx scoring build (owner, 2026-11-29; docs/handoff/vmafx-gpu.md
"Blue-green swaps").

    python3 -m nceval gpu-swap NEW_TOOL [--pair REF DIST WxH FPS]... [--allow-drain]

A new build serves new points only once it is proven bit-identical to the
current one; then the pointer (gpuserve.CURRENT_BUILD) moves, and every point
whose command is built after that scores on the new build. Points already
running finish on the old server, which exits once idle. Steps:

1. Identity. The sample (a built-in synthetic pair, plus each `--pair` of real
   decoded streams) is scored with the production arguments (VMAF v1 with
   CAMBI's options, MS-SSIM, XPSNR) by the current build and by NEW_TOOL, each
   in its own process, and by NEW_TOOL through its own server. Every per-frame
   and pooled value of every metric, and the extractor list, must be equal;
   only the timing and provenance fields may differ.
2. Generation. A NEW_TOOL of another server generation is refused unless
   `--allow-drain`: its first point drains the old pool, so a job pinned to the
   old build (NC_VMAFX, e.g. a bench pass) would fail as retired.
3. Swap: the pointer is rewritten atomically.
"""

from __future__ import annotations

import json
import subprocess
from dataclasses import dataclass
from pathlib import Path

import numpy as np

from . import gpuserve, metrics, tempdirs
from .config import Paths
from .yuv import YuvFormat

#: The report fields that must match: everything but timing and provenance.
COMPARED_FIELDS = ("frames", "pooled_metrics", "aggregate_metrics", "feature_backends")
#: The built-in sample: large enough for every feature's pyramid (CAMBI's five scales,
#: ADM's four), long enough for the temporal features (motion, SpEED, XPSNR's history).
SYNTHETIC_FORMAT = YuvFormat(640, 360)
SYNTHETIC_FRAMES = 24
SYNTHETIC_FPS = 30.0
SYNTHETIC_SEED = 20261129
#: The synthetic content: luma rises by GRADIENT_RISE over the width (gently, so the
#: quantiser's steps are wide bands), texture amplitude and noise (sd, luma and chroma).
GRADIENT_RISE = 30
TEXTURE_AMPLITUDE = 40
LUMA_NOISE = 4
CHROMA_NOISE = 3
#: The synthetic distortion: block averaging (blur and blocking, for ADM and MS-SSIM)
#: and a quantiser (banding, so CAMBI, SpEED and every feature score non-zero).
DISTORT_BLOCK = 4
DISTORT_STEP = 4
RUN_TIMEOUT_SECONDS = 300


class NotIdentical(RuntimeError):
    """The new build's scores differ from the current build's."""


@dataclass(frozen=True)
class Pair:
    reference: Path
    distorted: Path
    fmt: YuvFormat
    fps: float

    @property
    def frames(self) -> int:
        return self.reference.stat().st_size // self.fmt.frame_size


def synthetic_pair(directory: Path) -> Pair:
    """A deterministic reference (a gentle gradient, with moving noisy texture over its
    top half, and noisy chroma waves) and its distorted copy."""
    fmt, rng = SYNTHETIC_FORMAT, np.random.default_rng(SYNTHETIC_SEED)
    rows, cols = np.mgrid[0:fmt.height, 0:fmt.width]
    reference, distorted = bytearray(), bytearray()
    for frame in range(SYNTHETIC_FRAMES):
        # texture in the top half only: the smooth bottom half bands when quantised
        texture = (rows < fmt.height // 2) * (
            TEXTURE_AMPLITUDE * np.sin((cols + 3 * frame) / 7.0) * np.cos((rows - 2 * frame) / 11.0)
            + rng.normal(0, LUMA_NOISE, rows.shape))
        luma = 60 + GRADIENT_RISE * cols / fmt.width + texture
        chroma_rows, chroma_cols = rows[::2, ::2], cols[::2, ::2]
        planes = [luma] + [128 + 30 * np.sin((chroma_cols + k * chroma_rows + frame) / (9.0 + k))
                           + rng.normal(0, CHROMA_NOISE, chroma_rows.shape) for k in (1, 2)]
        for plane in planes:
            pixels = np.clip(np.rint(plane), 0, 255).astype(np.uint8)
            reference += pixels.tobytes()
            distorted += _distort(pixels).tobytes()
    pair = Pair(directory / "synthetic-ref.yuv", directory / "synthetic-dist.yuv", fmt,
                SYNTHETIC_FPS)
    pair.reference.write_bytes(bytes(reference))
    pair.distorted.write_bytes(bytes(distorted))
    return pair


def _distort(plane: np.ndarray) -> np.ndarray:
    h, w = (size - size % DISTORT_BLOCK for size in plane.shape)
    out = plane.astype(np.float64)
    blocks = out[:h, :w].reshape(h // DISTORT_BLOCK, DISTORT_BLOCK, w // DISTORT_BLOCK,
                                 DISTORT_BLOCK)
    out[:h, :w] = (0.5 * out[:h, :w] + 0.5 * np.repeat(np.repeat(
        blocks.mean(axis=(1, 3)), DISTORT_BLOCK, axis=0), DISTORT_BLOCK, axis=1))
    return np.clip(np.rint(out / DISTORT_STEP) * DISTORT_STEP, 0, 255).astype(np.uint8)


def score(command: list[str], pair: Pair, paths: Paths, report: Path) -> dict:
    """`pair` scored by one VMAFx run of `command`, with the production arguments."""
    argv = [*command, "-r", str(pair.reference), "-d", str(pair.distorted),
            "-w", str(pair.fmt.width), "-h", str(pair.fmt.height), "-p", "420", "-b", "8",
            *metrics.vmafx_arguments(metrics.vmaf_v1_model_argument(paths, pair.fmt), 1, True,
                                     pair.fps),
            "--json", "-o", str(report), "-q"]
    run = subprocess.run(argv, stdin=subprocess.DEVNULL, capture_output=True, text=True,
                         timeout=RUN_TIMEOUT_SECONDS)
    if run.returncode != 0:
        raise RuntimeError(f"{command[0]} failed on {pair.distorted} (exit {run.returncode}): "
                           f"{run.stderr.strip()[-500:]}")
    result = json.loads(report.read_text())
    metrics.check_vmafx_report(result, pair.frames, ms_ssim=True, xpsnr=True)
    return result


def comparable(report: dict) -> dict:
    """`report` with its backend receipt as a set: the receipt lists the extractors in
    registration order, which a build may change without changing any score (serve15b
    submits CAMBI's chain last, 2026-12-11); the extractors and their backends must
    still be the same."""
    backends = report.get("feature_backends")
    if not isinstance(backends, list):
        return report
    key = lambda b: json.dumps(b, sort_keys=True)  # noqa: E731
    return {**report, "feature_backends": sorted(backends, key=key)}


def differences(current: dict, candidate: dict, tolerance: dict[str, float] | None = None
                ) -> list[str]:
    """The compared fields where `candidate` differs from `current`. `tolerance`
    (metric -> absolute bound) lets the named metrics differ by at most their bound in
    every frame and in the pooled values (an intended change of precision, owner
    2026-12-10: "good enough, not bit exact"); everything else must be identical."""
    current, candidate = comparable(current), comparable(candidate)
    if not tolerance:
        return [field for field in COMPARED_FIELDS
                if current.get(field) != candidate.get(field)]
    def strip(report: dict) -> dict:
        out = dict(report)
        out["frames"] = [{**f, "metrics": {k: v for k, v in f["metrics"].items()
                                           if k not in tolerance}}
                         for f in report.get("frames", [])]
        out["pooled_metrics"] = {k: v for k, v in report.get("pooled_metrics", {}).items()
                                 if k not in tolerance}
        return out
    found = differences(strip(current), strip(candidate))
    for metric, bound in tolerance.items():
        pairs = zip(current.get("frames", []), candidate.get("frames", []))
        if any(abs(a["metrics"][metric] - b["metrics"][metric]) > bound for a, b in pairs):
            found.append(f"frames ({metric} beyond {bound:g})")
        pa = current.get("pooled_metrics", {}).get(metric, {})
        pb = candidate.get("pooled_metrics", {}).get(metric, {})
        if any(abs(pa[k] - pb[k]) > bound for k in pa):
            found.append(f"pooled_metrics ({metric} beyond {bound:g})")
    return found


def prove_identical(current: Path, new: Path, pairs: list[Pair], paths: Paths,
                    scratch: Path, tolerance: dict[str, float] | None = None) -> int:
    """Raise NotIdentical unless `new` scores every pair exactly as `current` does,
    directly and through its server; the number of frames compared."""
    name = gpuserve.server_name(new, 0)
    gpuserve.ensure_server(new, name)
    runs = {"new": [str(new)], "new via server": [str(new), "--via-server", name]}
    frames = 0
    for index, pair in enumerate(pairs):
        expected = score([str(current)], pair, paths, scratch / f"current-{index}.json")
        for label, command in runs.items():
            got = score(command, pair, paths, scratch / f"{label.replace(' ', '-')}-{index}.json")
            if differ := differences(expected, got, tolerance):
                raise NotIdentical(f"{label} differs from {current} on {pair.distorted} in "
                                   f"{', '.join(differ)}")
        frames += pair.frames
    return frames


def swap(new: Path, pairs: list[Pair], paths: Paths, allow_drain: bool = False,
         tolerance: dict[str, float] | None = None) -> str:
    """Prove `new` identical to the current build, then make it current; a summary."""
    new = new.resolve()
    current = metrics.vmafx_default_tool(paths).resolve()
    if new == current:
        return f"{new} is already the current scoring build"
    old_generation, new_generation = (gpuserve.tool_generation(t) for t in (current, new))
    if old_generation != new_generation and not allow_drain:
        raise RuntimeError(f"{new} is server generation {new_generation}, the current build "
                           f"{old_generation}: its first point drains the old pool, failing "
                           f"any job pinned to it; pass --allow-drain once none runs")
    with tempdirs.temp_dir("vmafx-swap") as scratch:
        sample = [synthetic_pair(Path(scratch)), *pairs]
        frames = prove_identical(current, new, sample, paths, Path(scratch), tolerance)
    gpuserve.set_current_tool(paths.data_root, new)
    within = (" except " + ", ".join(f"{m} within {b:g}" for m, b in tolerance.items())
              if tolerance else "")
    return (f"identical{within} on {len(sample)} streams ({frames} frames, every metric, direct and "
            f"through its server); new points now score on {new} "
            f"({paths.data_root / gpuserve.CURRENT_BUILD}); points running on {current} "
            f"finish there")


def parse_pair(values: list[str]) -> Pair:
    reference, distorted, geometry, fps = values
    width, height = (int(v) for v in geometry.lower().split("x"))
    return Pair(Path(reference).resolve(), Path(distorted).resolve(), YuvFormat(width, height),
                float(fps))
