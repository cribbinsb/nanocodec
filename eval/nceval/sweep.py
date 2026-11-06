"""Fixed-QP rate-distortion sweeps (ENCODER_PLAN.md §4.3).

For each (encoder, clip) the sweep picks quantisers that land near a set of
target bitrates, rather than using one fixed QP list for every encoder:
quantiser scales differ between codecs, and the curves must overlap in
quality for BD-rate to mean anything.

Steps per (encoder, clip):
  1. Encode on a coarse quantiser grid and measure bitrates.
  2. Fit the target bitrates to what this encoder can reach on this clip
     (fit_targets): nominal targets come from the 720p30 range scaled by
     pixel rate; they are capped at 50% of the source bitrate (test rule) and
     moved up when even the coarsest quantiser cannot get down to them (hard
     clips, short clips dominated by the intra frame).
  3. Interpolate log(bitrate) against quantiser and pick the integer
     quantiser nearest each target.
  4. For each picked quantiser: conformance gate, then metrics, then store.

Encodes run in parallel across clips; this is quality measurement, not speed
measurement, which is done separately on a pinned core (nceval.speed).
"""

from __future__ import annotations

import math
import platform
import subprocess
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path

import numpy as np

from .clips import Clip
from .conformance import check_stream
from .config import Paths
from .encoders.base import CodingStructure, EncodeJob, EncoderAdapter
from .metrics import all_metrics
from .results import EncodeRecord, ResultsDb
from .yuv import YuvFormat

# Target bitrates at the primary operating point (720p30), log-spaced.
REFERENCE_PIXELS_PER_SECOND = 1280 * 720 * 30
REFERENCE_TARGETS_KBPS = (150, 210, 300, 420, 590, 800)
# Bitrate needed grows sub-linearly with pixel rate; 0.75 is a common rule of
# thumb for natural video and only has to put targets in the right region.
PIXEL_RATE_EXPONENT = 0.75
COARSE_GRID_STEP = 6
MIN_TARGETS_PER_CURVE = 4  # BD-rate needs at least 4 points
# A curve must span at least this rate ratio to be worth measuring.
MIN_RATE_SPAN = 2.0
# Keep the lowest target this far above the encoder's floor, so the nearest
# integer quantiser is not always the maximum one.
FLOOR_MARGIN = 1.1
ENCODE_TIMEOUT_SECONDS = 3600


@dataclass(frozen=True)
class SweepConfig:
    structure: CodingStructure
    max_frames: int | None = None  # None: whole clip
    workers: int = 8

    @property
    def structure_tag(self) -> str:
        s = self.structure
        return f"ip{s.intra_period_frames}-tl{s.temporal_layers}"


def nominal_targets(clip: Clip) -> list[float]:
    """Target bitrates for a clip, scaled from the 720p30 range by pixel rate."""
    scale = (clip.width * clip.height * clip.fps / REFERENCE_PIXELS_PER_SECOND) ** PIXEL_RATE_EXPONENT
    return [t * scale for t in REFERENCE_TARGETS_KBPS]


def fit_targets(nominal: list[float], floor_kbps: float, cap_kbps: float) -> list[float]:
    """Fit nominal targets into [encoder floor, 50%-of-source cap].

    Keeps the nominal number of points and their span ratio where possible.
    Returns [] if less than MIN_RATE_SPAN of usable range remains.
    """
    span = nominal[-1] / nominal[0]
    lo = max(nominal[0], floor_kbps * FLOOR_MARGIN)
    hi = min(max(nominal[-1], lo * span), cap_kbps)
    if hi / lo < MIN_RATE_SPAN:
        return []
    return [float(t) for t in np.geomspace(lo, hi, len(nominal))]


class Sweep:
    def __init__(self, paths: Paths, db: ResultsDb, harness_commit: str):
        self.paths = paths
        self.db = db
        self.harness_commit = harness_commit
        self.platform = platform.machine()

    def run(self, encoders: list[EncoderAdapter], clips: list[Clip], cfg: SweepConfig) -> None:
        jobs = [(enc, clip) for enc in encoders for clip in clips
                if enc.supports_temporal_layers(cfg.structure.temporal_layers)]
        with ThreadPoolExecutor(max_workers=cfg.workers) as pool:
            for _ in pool.map(lambda job: self._run_curve(job[0], job[1], cfg), jobs):
                pass

    def _run_curve(self, encoder: EncoderAdapter, clip: Clip, cfg: SweepConfig) -> None:
        frames = min(clip.frames, cfg.max_frames or clip.frames)
        work = self.paths.work / encoder.name / cfg.structure_tag / clip.name

        rates = {q: self._encode(encoder, clip, cfg, q, frames, work)[1]
                 for q in _coarse_grid(encoder.quantizer_range)}
        targets = fit_targets(nominal_targets(clip), min(rates.values()), clip.max_test_kbps)
        if not targets:
            print(f"skip {encoder.name}/{clip.name}: lowest reachable rate "
                  f"{min(rates.values()):.0f} kbps leaves no usable range under the "
                  f"50% cap ({clip.max_test_kbps:.0f} kbps)")
            return
        quantizers = pick_quantizers(rates, targets, encoder.quantizer_range)
        if len(quantizers) < MIN_TARGETS_PER_CURVE:
            print(f"warning {encoder.name}/{clip.name}: only {len(quantizers)} distinct "
                  f"quantisers for {len(targets)} targets")
        self.db.clear_curve(encoder.name, cfg.structure_tag, clip.name, frames, self.platform)
        for q in quantizers:
            self._measure_point(encoder, clip, cfg, q, frames, work)

    def _encode(self, encoder: EncoderAdapter, clip: Clip, cfg: SweepConfig, quantizer: int,
                frames: int, work: Path) -> tuple[Path, float]:
        """Encode one point (cached on disk); return (bitstream, kbps)."""
        work.mkdir(parents=True, exist_ok=True)
        bitstream = work / f"q{quantizer:03d}{encoder.codec.bitstream_suffix}"
        if not bitstream.is_file():
            job = EncodeJob(clip=clip, quantizer=quantizer, structure=cfg.structure,
                            frames=frames, bitstream=bitstream)
            encoder.check_job(job)
            _run(encoder.command(job, self.paths), f"{encoder.name}/{clip.name}/q{quantizer}")
        kbps = bitstream.stat().st_size * 8 / 1000 / (frames / clip.fps)
        return bitstream, kbps

    def _measure_point(self, encoder: EncoderAdapter, clip: Clip, cfg: SweepConfig,
                       quantizer: int, frames: int, work: Path) -> None:
        bitstream, kbps = self._encode(encoder, clip, cfg, quantizer, frames, work)
        fmt = YuvFormat(clip.width, clip.height)
        gate = check_stream(bitstream, encoder.codec, fmt, frames, work / "decoded", self.paths)
        metrics: dict[str, float] = {}
        if gate.passed:
            reference = _first_frames(clip.metric_reference, fmt, frames, work)
            metrics = all_metrics(reference, gate.decoded_yuv, fmt, clip.fps, self.paths)
            gate.decoded_yuv.unlink()  # large; the bitstream is kept and can be re-decoded
        else:
            print(f"CONFORMANCE FAIL {encoder.name}/{clip.name}/q{quantizer}: {gate.reason}")
        self.db.store(EncodeRecord(
            encoder=encoder.name, structure=cfg.structure_tag, clip=clip.name,
            quantizer=quantizer, frames=frames, bytes=bitstream.stat().st_size, kbps=kbps,
            passed=gate.passed, reason=gate.reason, platform=self.platform,
            harness_commit=self.harness_commit), metrics)


def pick_quantizers(rates: dict[int, float], targets: list[float],
                    quantizer_range: tuple[int, int]) -> list[int]:
    """Integer quantisers whose interpolated bitrate is nearest each target."""
    qs = np.array(sorted(rates))
    log_r = np.log(np.array([rates[q] for q in qs]))
    lo, hi = quantizer_range
    candidates = np.arange(lo, hi + 1)
    # Bitrate falls with quantiser; interpolate log-rate on the coarse grid.
    predicted = np.interp(candidates, qs, log_r)
    chosen = {int(candidates[np.argmin(np.abs(predicted - math.log(t)))]) for t in targets}
    return sorted(chosen)


def _coarse_grid(quantizer_range: tuple[int, int]) -> list[int]:
    lo, hi = quantizer_range
    grid = list(range(lo, hi + 1, COARSE_GRID_STEP))
    if grid[-1] != hi:
        grid.append(hi)
    return grid


def _first_frames(yuv: Path, fmt: YuvFormat, frames: int, work: Path) -> Path:
    """The reference restricted to the encoded frames (a cached copy if shorter)."""
    if yuv.stat().st_size == frames * fmt.frame_size:
        return yuv
    trimmed = work / f"reference_{frames}f.yuv"
    if not trimmed.is_file():
        with yuv.open("rb") as src, trimmed.open("wb") as dst:
            dst.write(src.read(frames * fmt.frame_size))
    return trimmed


def _run(cmd: list[str], label: str) -> None:
    proc = subprocess.run(cmd, stdin=subprocess.DEVNULL, capture_output=True, text=True,
                          timeout=ENCODE_TIMEOUT_SECONDS)
    if proc.returncode != 0:
        tail = " | ".join((proc.stderr or proc.stdout).strip().splitlines()[-3:])
        raise RuntimeError(f"encode {label} failed ({proc.returncode}): {tail}")
