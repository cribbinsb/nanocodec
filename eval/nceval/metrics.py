"""Quality metrics for a verified decode (eval/README.md "Methodology").

Primary:   psnr_yuv (6:1:1), vmaf_v1 (v1.0.16_3d0h at native geometry)
Secondary: psnr_y; opt-in xpsnr_y/xpsnr_yuv (ffmpeg) and ms_ssim (libvmaf's float_ms_ssim)

Measurement profiles (each has its own structure namespace and fingerprint,
so their results are never mixed):

  vmaf-v1          default. libvmaf scores the reconstruction against the
                   clip at their own 8-bit geometry: no upscale, no ffmpeg.
                   An INTERNAL relative metric: the 3d0h model is calibrated
                   for a 1080p display, so these values are not comparable
                   with published (Netflix/AOM CTC) 1080p-protocol VMAF.
  vmaf-v1-display  opt-in, for external comparison: Netflix's documented
                   protocol, bicubic upscale to 1080p 10-bit (ffmpeg) with
                   the encode-side CAMBI hints. Same values as before
                   METRICS_REVISION 5 (it keeps revision 4).
  legacy           the old v0.6.1/v0.6.1neg calls, never relabelled.

XPSNR (ffmpeg's xpsnr filter) is opt-in for vmaf-v1 runs (shortlists);
display and legacy runs keep it on by default, as before.

PSNR is computed here directly from the frames, so its definition is
exact and under our control: per-frame PSNR per plane (MSE 0 is capped at
PSNR_CAP_DB), averaged over frames (JVET convention), then combined 6:1:1.
XPSNR comes from ffmpeg's xpsnr filter, VMAF (and legacy VMAF NEG) from libvmaf,
MS-SSIM from nceval.msssim (libvmaf's float_ms_ssim, recomputed faster).

Every metric is a streaming component (`MetricSession`): the distorted
frames arrive one at a time over a pipe (an encoder's reconstruction or a
decoder's output) and are fanned out to PSNR and MS-SSIM in Python and to
ffmpeg/libvmaf processes through pipes. The reference is read straight from
the clip, only its first `frames` frames, so no trimmed copy, decoded YUV or
1080p 10-bit VMAF display copy is ever written (those cost ~2-3 GB of disk
traffic per 720p point). The file-based functions below stream their files through the
same components, so both routes give identical numbers.

Besides the sequence values, per-frame PSNR and VMAF are returned so the
results database can explain *where* an encoder loses (eval/README.md
"Methodology: Diagnostics").
"""

from __future__ import annotations

import contextlib
import json
import hashlib
import os
import re
import subprocess
import tempfile
from dataclasses import dataclass, field
from pathlib import Path
from typing import Protocol

from .config import Paths, find_tool
from .framepipe import (PSNR_CAP_DB, FrameSink, ProcessSet, ProcessSink, PsnrSink,
                        pump_frames)
from .msssim import MsSsimSink
from .yuv import YuvFormat, frame_count

# Bump when a metric's definition or invocation changes: results measured
# with an older revision become stale (see nceval.fingerprint).
METRICS_REVISION = 5  # VMAF v1 at native geometry; XPSNR opt-in.
DISPLAY_METRICS_REVISION = 4  # 1080p display upscale, explicit MS-SSIM secondary.
LEGACY_METRICS_REVISION = 3
V1_PROFILE = "vmaf-v1"
DISPLAY_PROFILE = "vmaf-v1-display"
LEGACY_PROFILE = "legacy"
PROFILES = (V1_PROFILE, DISPLAY_PROFILE, LEGACY_PROFILE)
# Structure-tag suffix per profile; the display profile keeps the namespace
# its results were stored under before native scoring existed.
_STRUCTURE_SUFFIX = {V1_PROFILE: "-vmaf-v1n", DISPLAY_PROFILE: "-vmaf-v1", LEGACY_PROFILE: ""}
VMAF_V1_MODEL = Path("share/vmaf/model/vmaf_v1.0.16/vmaf_v1.0.16_3d0h.json")
VMAF_V1_PREPROCESS_REVISION = 1


def structure_for_profile(tag: str, profile: str) -> str:
    if profile not in PROFILES:
        raise ValueError(f"unknown measurement profile {profile!r}")
    return _structure_base(tag) + _STRUCTURE_SUFFIX[profile]


def _structure_base(tag: str) -> str:
    for suffix in sorted(filter(None, _STRUCTURE_SUFFIX.values()), key=len, reverse=True):
        if tag.endswith(suffix):
            return tag.removesuffix(suffix)
    return tag


def structure_for_metric(tag: str, metric: str) -> str:
    """The namespace holding `metric`: legacy VMAF lives in the legacy one;
    vmaf_v1 in the display namespace if `tag` names it, else the native one."""
    if metric in ("vmaf", "vmaf_neg"):
        return structure_for_profile(tag, LEGACY_PROFILE)
    if metric == "vmaf_v1":
        display = tag == structure_for_profile(tag, DISPLAY_PROFILE)
        return structure_for_profile(tag, DISPLAY_PROFILE if display else V1_PROFILE)
    return tag


def vmaf_v1_protocol(paths: Paths, subsample: int = 1, display: bool = False) -> dict:
    """The identity of a VMAF v1 measurement, for fingerprints."""
    model = paths.anchors / VMAF_V1_MODEL
    if not display:
        return {"metric": "vmaf_v1", "model": "v1.0.16_3d0h",
                "model_sha256": hashlib.sha256(model.read_bytes()).hexdigest(),
                "geometry": "native encoded width/height", "preprocessing": "none",
                "pixel_format": "yuv420p", "bitdepth": 8,
                "cambi": "encoded width/height/8-bit", "subsample": subsample}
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

VMAF_THREADS = 2  # sweeps run ~14 points in parallel
# Slot weight of one native libvmaf process (VMAF v1, legacy VMAF).
# Paced by the encoder's stream it keeps about one core busy, not
# VMAF_THREADS: on a streamed 720p 150-frame real-use point (2026-11-11,
# quiet machine) VMAF v1 used 3.1 CPU-s and libvmaf's MS-SSIM (every 4th
# frame; now nceval.msssim) 4.7 CPU-s over the 4.9 s encode, beside the
# encoder (1-2 CPU-s) and the Python PSNR/hash reader (2.9 CPU-s over the
# whole point).
NATIVE_VMAF_SLOT_WEIGHT = 1
# Display protocol: two single-threaded upscalers plus a 2-thread libvmaf,
# paced by the stream: measured ~2 busy cores per streamed 720p point.
VMAF_V1_DISPLAY_SLOT_WEIGHT = 2
METRIC_TIMEOUT_SECONDS = 1800

_XPSNR_LINE = re.compile(r"XPSNR\s+y:\s*([\d.inf]+)\s+u:\s*([\d.inf]+)\s+v:\s*([\d.inf]+)")


@dataclass
class Measurement:
    summary: dict[str, float]
    per_frame: list[dict[str, float]] = field(default_factory=list)


def weighted_yuv(y: float, u: float, v: float) -> float:
    """The JVET 6:1:1 luma/chroma weighting."""
    return (6.0 * y + u + v) / 8.0


@dataclass(frozen=True)
class StreamSpec:
    """What every metric of one point needs: the reference clip prefix."""
    reference: Path  # the clip itself; only its first `frames` frames are read
    fmt: YuvFormat
    frames: int
    fps: float
    paths: Paths | None  # None only for PSNR, which runs no tool


class MetricComponent(Protocol):
    """One metric: sinks for the distorted frames, then its Measurement.

    `cpu_threads` is its CPU-slot weight (nceval.slots) while streaming.
    """

    cpu_threads: int

    def start(self, processes: ProcessSet, scratch: Path) -> list[FrameSink]: ...

    def measurement(self, processes: ProcessSet) -> Measurement: ...


class PsnrMetric:
    """PSNR per plane per frame, computed in Python from the streamed frames."""

    cpu_threads = 0  # runs on the stream's reader thread

    def __init__(self, spec: StreamSpec):
        self._spec = spec
        self._sink: PsnrSink | None = None

    def start(self, processes: ProcessSet, scratch: Path) -> list[FrameSink]:
        self._sink = PsnrSink(self._spec.reference, self._spec.fmt)
        return [self._sink]

    def measurement(self, processes: ProcessSet) -> Measurement:
        per_plane = self._sink.per_plane_psnr()
        y, u, v = per_plane.mean(axis=0)
        summary = {"psnr_y": float(y), "psnr_u": float(u), "psnr_v": float(v),
                   "psnr_yuv": weighted_yuv(y, u, v)}
        per_frame = [{"psnr_y": float(r[0]), "psnr_u": float(r[1]), "psnr_v": float(r[2])}
                     for r in per_plane]
        return Measurement(summary, per_frame)


class XpsnrMetric:
    """ffmpeg's xpsnr filter; the distorted frames arrive on its stdin."""

    cpu_threads = 1

    def __init__(self, spec: StreamSpec):
        self._spec = spec
        self._process: subprocess.Popen | None = None

    def start(self, processes: ProcessSet, scratch: Path) -> list[FrameSink]:
        spec = self._spec
        raw = ["-f", "rawvideo", "-s", f"{spec.fmt.width}x{spec.fmt.height}",
               "-pix_fmt", "yuv420p", "-r", f"{spec.fps:g}"]
        # xpsnr treats its FIRST input as the original: the visual activity
        # weights come from it (vf_xpsnr.c, do_xpsnr). trim keeps exactly the
        # encoded prefix of the clip, so no trimmed copy is needed.
        graph = f"[0:v]trim=end_frame={spec.frames}[ref];[ref][1:v]xpsnr"
        cmd = [str(find_tool("ffmpeg", spec.paths)), "-hide_banner", "-nostdin",
               *raw, "-i", str(spec.reference), *raw, "-i", "pipe:0",
               "-lavfi", graph, "-f", "null", "-"]
        self._process = processes.spawn(cmd, "xpsnr", stdin=subprocess.PIPE)
        return [ProcessSink(self._process)]

    def measurement(self, processes: ProcessSet) -> Measurement:
        match = _XPSNR_LINE.search(processes.stderr_text(self._process))
        if not match:
            raise RuntimeError("could not parse ffmpeg xpsnr output")
        y, u, v = (min(PSNR_CAP_DB, float(x)) for x in match.groups())
        return Measurement({"xpsnr_y": y, "xpsnr_yuv": weighted_yuv(y, u, v)})


class VmafV1DisplayMetric:
    """VMAF v1.0.16_3d0h on the 10-bit 1080p display upscale (opt-in profile).

    Two ffmpeg upscalers (reference prefix from the clip; distorted frames
    from our stdin) feed libvmaf through anonymous pipes named /dev/fd/N.
    The upscale command is exactly `vmaf_v1_display_copy`'s.
    """

    cpu_threads = VMAF_V1_DISPLAY_SLOT_WEIGHT

    def __init__(self, spec: StreamSpec, subsample: int = 1):
        if subsample < 1:
            raise ValueError("VMAF subsample must be positive")
        model = spec.paths.anchors / VMAF_V1_MODEL
        if not model.is_file():
            raise FileNotFoundError(f"pinned VMAF v1 model missing: {model}")
        self._spec, self._subsample = spec, subsample
        self._json: Path | None = None

    def start(self, processes: ProcessSet, scratch: Path) -> list[FrameSink]:
        spec = self._spec
        self._json = scratch / "vmaf_v1.json"
        ref_read, ref_write = os.pipe()
        dist_read, dist_write = os.pipe()
        try:
            processes.spawn(_display_upscale_command(str(spec.reference), spec.fmt, spec.paths,
                                                     "pipe:1", frames=spec.frames),
                            "vmaf_v1 reference upscale", stdout=ref_write)
            upscaler = processes.spawn(_display_upscale_command("pipe:0", spec.fmt, spec.paths,
                                                                "pipe:1"),
                                       "vmaf_v1 distorted upscale", stdin=subprocess.PIPE,
                                       stdout=dist_write)
            processes.spawn(_vmaf_v1_command(f"/dev/fd/{ref_read}", f"/dev/fd/{dist_read}",
                                             spec.fmt, spec.paths, self._subsample, self._json),
                            "vmaf_v1", pass_fds=(ref_read, dist_read))
        finally:
            for fd in (ref_read, ref_write, dist_read, dist_write):
                os.close(fd)  # the children hold their own copies
        return [ProcessSink(upscaler)]

    def measurement(self, processes: ProcessSet) -> Measurement:
        return _parse_vmaf_v1(self._json)


class NativeVmafMetric:
    """libvmaf at the clip's own 8-bit geometry; distorted frames on stdin.

    The reference is the clip itself, limited by --frame_cnt to the encoded
    prefix. `arguments` select models/features; `parse` reads the JSON.
    """

    cpu_threads = NATIVE_VMAF_SLOT_WEIGHT

    def __init__(self, spec: StreamSpec, label: str, arguments: list[str], parse):
        self._spec, self._label, self._arguments, self._parse = spec, label, arguments, parse
        self._json: Path | None = None

    def start(self, processes: ProcessSet, scratch: Path) -> list[FrameSink]:
        spec = self._spec
        self._json = scratch / f"{self._label}.json"
        cmd = [str(find_tool("vmaf", spec.paths)), "-r", str(spec.reference), "-d", "/dev/stdin",
               "-w", str(spec.fmt.width), "-h", str(spec.fmt.height), "-p", "420", "-b", "8",
               "--frame_cnt", str(spec.frames), *self._arguments,
               "--json", "-o", str(self._json), "-q"]
        return [ProcessSink(processes.spawn(cmd, self._label, stdin=subprocess.PIPE))]

    def measurement(self, processes: ProcessSet) -> Measurement:
        return self._parse(json.loads(self._json.read_text()))


class VmafV1Metric(NativeVmafMetric):
    """VMAF v1.0.16_3d0h at the clip's own 8-bit geometry (the default profile).

    libvmaf reads the reference prefix from the clip and the distorted frames
    from its stdin; nothing is rescaled. CAMBI's encode-side options are the
    native ones, stated explicitly.
    """

    def __init__(self, spec: StreamSpec, subsample: int = 1):
        if subsample < 1:
            raise ValueError("VMAF subsample must be positive")
        model = spec.paths.anchors / VMAF_V1_MODEL
        if not model.is_file():
            raise FileNotFoundError(f"pinned VMAF v1 model missing: {model}")
        self._subsample = subsample
        fmt = spec.fmt
        super().__init__(spec, "vmaf_v1", [
            "--model", f"path={model}:name=vmaf_v1:cambi.enc_width={fmt.width}"
                       f":cambi.enc_height={fmt.height}:cambi.enc_bitdepth=8",
            "--threads", str(VMAF_THREADS), "--subsample", str(subsample)], _parse_vmaf_v1_report)


def legacy_vmaf_metric(spec: StreamSpec) -> NativeVmafMetric:
    """VMAF v0.6.1 and v0.6.1neg (legacy profile; values are never relabelled)."""
    models = spec.paths.anchors / "share" / "vmaf" / "model"
    arguments = ["--model", f"path={models / 'vmaf_v0.6.1.json'}:name=vmaf",
                 "--model", f"path={models / 'vmaf_v0.6.1neg.json'}:name=vmaf_neg",
                 "--threads", str(VMAF_THREADS)]

    def parse(report: dict) -> Measurement:
        pooled = report["pooled_metrics"]
        frames = sorted(report["frames"], key=lambda f: f["frameNum"])
        return Measurement({"vmaf": pooled["vmaf"]["mean"], "vmaf_neg": pooled["vmaf_neg"]["mean"]},
                           [{"vmaf": f["metrics"]["vmaf"], "vmaf_neg": f["metrics"]["vmaf_neg"]}
                            for f in frames])
    return NativeVmafMetric(spec, "vmaf_legacy", arguments, parse)


class MsSsimMetric:
    """Float MS-SSIM (raw [0, 1] scores) of every `subsample`-th frame.

    Computed in-process (nceval.msssim: libvmaf's float_ms_ssim to within
    1e-6, at about a quarter of its CPU) on a worker thread beside the
    stream. With `subsample` > 1 only the sequence mean is returned (no
    per-frame rows: they would not line up with PSNR's).
    """

    cpu_threads = 1  # the scoring thread

    def __init__(self, spec: StreamSpec, subsample: int = 1):
        if subsample < 1:
            raise ValueError("MS-SSIM subsample must be positive")
        self._spec, self._subsample = spec, subsample
        self._sink: MsSsimSink | None = None

    def start(self, processes: ProcessSet, scratch: Path) -> list[FrameSink]:
        self._sink = MsSsimSink(self._spec.reference, self._spec.fmt, self._subsample)
        return [self._sink]

    def measurement(self, processes: ProcessSet) -> Measurement:
        scores = self._sink.scores
        summary = {"ms_ssim": sum(scores) / len(scores)}
        if self._subsample > 1:
            return Measurement(summary)
        return Measurement(summary, [{"ms_ssim": score} for score in scores])


# The real-use metric set (nceval.realuse, J_real in docs/PROCEDURES.md):
# PSNR and VMAF v1 per frame (worst-1% and flicker need every frame) and
# subsampled MS-SSIM. libvmaf's float MS-SSIM cost ~5x a VMAF v1 pass per
# frame (60 720p frames: 8.5 vs 2.3 CPU-s), so it scores every
# REAL_MS_SSIM_SUBSAMPLE-th frame: it enters J_real only as a sequence mean,
# never per frame. nceval.msssim keeps that protocol (and the cached points)
# at about a quarter of the cost.
REAL_MS_SSIM_SUBSAMPLE = 4
#: Part of every real-use point's cache key (nceval.cbr). Revision 1 points
#: also carry VMAF v0.6.1 NEG, measured in the same libvmaf pass until
#: 2026-11-11; dropping it left their VMAF v1 values unchanged, so they stay
#: valid and the revision was not bumped. Moving MS-SSIM from libvmaf to
#: nceval.msssim (2026-11-11) changes per-frame scores by < 1e-6, below
#: libvmaf's printed 6 decimals: not bumped either.
REAL_METRICS_REVISION = 1


def real_metrics(spec: StreamSpec) -> list[MetricComponent]:
    """PSNR (per plane, per frame), VMAF v1 (per frame), subsampled MS-SSIM."""
    return [PsnrMetric(spec), VmafV1Metric(spec), MsSsimMetric(spec, REAL_MS_SSIM_SUBSAMPLE)]


def default_xpsnr(profile: str) -> bool:
    """XPSNR is opt-in for native VMAF v1 runs and on by default otherwise."""
    return profile != V1_PROFILE


def profile_metrics(spec: StreamSpec, profile: str = V1_PROFILE,
                    include_ms_ssim: bool = False,
                    include_xpsnr: bool | None = None) -> list[MetricComponent]:
    """The metric set of a sweep point (see the module docstring)."""
    if profile not in PROFILES:
        raise ValueError(f"unknown measurement profile {profile!r}")
    components: list[MetricComponent] = [PsnrMetric(spec)]
    if default_xpsnr(profile) if include_xpsnr is None else include_xpsnr:
        components.append(XpsnrMetric(spec))
    components.append({V1_PROFILE: VmafV1Metric, DISPLAY_PROFILE: VmafV1DisplayMetric,
                       LEGACY_PROFILE: legacy_vmaf_metric}[profile](spec))
    if include_ms_ssim:
        components.append(MsSsimMetric(spec))
    return components


class MetricSession:
    """Scores one stream of distorted frames with a set of metric components.

        with MetricSession(spec, components) as session:
            frames = pump_frames(source, spec.fmt, [*gate_sinks, *session.sinks])
            measurement = session.result(frames)

    Leaving the block kills any helper process still running (e.g. after a
    failed gate), so an abandoned measurement never lingers.
    """

    def __init__(self, spec: StreamSpec, components: list[MetricComponent]):
        self._spec, self._components = spec, components
        self._processes = ProcessSet()
        self._scratch: tempfile.TemporaryDirectory | None = None
        self.sinks: list[FrameSink] = []

    def __enter__(self) -> "MetricSession":
        self._scratch = tempfile.TemporaryDirectory(prefix="nc-metrics-")
        try:
            for component in self._components:
                self.sinks += component.start(self._processes, Path(self._scratch.name))
        except BaseException:
            self.__exit__()
            raise
        return self

    def __exit__(self, *exc) -> None:
        self._processes.kill_all()
        for sink in self.sinks:
            if isinstance(sink, (PsnrSink, MsSsimSink)):
                # If the stream was cut short: close the reference file and
                # stop MS-SSIM's thread (its error, if any, was already raised).
                with contextlib.suppress(Exception):
                    sink.finish()
        if self._scratch is not None:
            self._scratch.cleanup()
            self._scratch = None

    @property
    def cpu_threads(self) -> int:
        return sum(component.cpu_threads for component in self._components)

    def result(self, frames_streamed: int) -> Measurement:
        """Wait for the helpers and combine every component's Measurement."""
        if frames_streamed != self._spec.frames:
            raise ValueError(f"streamed {frames_streamed} frames, expected {self._spec.frames}")
        self._processes.wait_all(METRIC_TIMEOUT_SECONDS)
        return combine([c.measurement(self._processes) for c in self._components])


def combine(parts: list[Measurement]) -> Measurement:
    """Merge summaries and per-frame rows; the first part sets the row count.

    (PSNR comes first in every multi-metric set and has a row per frame; a
    lone subsampled VMAF keeps its subsampled rows.)
    """
    summary: dict[str, float] = {}
    per_frame: list[dict[str, float]] = [{} for _ in parts[0].per_frame]
    for part in parts:
        summary.update(part.summary)
        if part.per_frame and len(part.per_frame) != len(per_frame):
            raise RuntimeError("per-frame metric counts disagree")
        for row, values in zip(per_frame, part.per_frame):
            row.update(values)
    return Measurement(summary, per_frame)


def score_files(reference: Path, distorted: Path, fmt: YuvFormat, fps: float, paths: Paths,
                components) -> Measurement:
    """Stream a distorted YUV file through `components(spec)` (equal lengths)."""
    frames = frame_count(distorted, fmt)
    if frames == 0 or frame_count(reference, fmt) != frames:
        raise ValueError(f"frame counts differ or are empty: "
                         f"{frame_count(reference, fmt)} vs {frames}")
    spec = StreamSpec(reference, fmt, frames, fps, paths)
    with MetricSession(spec, components(spec)) as session, distorted.open("rb") as source:
        return session.result(pump_frames(source, fmt, session.sinks))


def psnr(reference: Path, distorted: Path, fmt: YuvFormat) -> Measurement:
    return score_files(reference, distorted, fmt, 0.0, None, lambda spec: [PsnrMetric(spec)])


def xpsnr(reference: Path, distorted: Path, fmt: YuvFormat, fps: float,
          paths: Paths) -> Measurement:
    return score_files(reference, distorted, fmt, fps, paths, lambda spec: [XpsnrMetric(spec)])


def vmaf(reference: Path, distorted: Path, fmt: YuvFormat, paths: Paths) -> Measurement:
    return score_files(reference, distorted, fmt, 0.0, paths,
                       lambda spec: [legacy_vmaf_metric(spec)])


def vmaf_v1(reference: Path, distorted: Path, fmt: YuvFormat, paths: Paths,
            subsample: int = 1, display: bool = False) -> Measurement:
    """The pinned v1.0.16_3d0h model at native geometry, or with `display` on
    Netflix's 1080p 10-bit bicubic display protocol (models_v1.md)."""
    metric = VmafV1DisplayMetric if display else VmafV1Metric
    return score_files(reference, distorted, fmt, 0.0, paths,
                       lambda spec: [metric(spec, subsample)])


def ms_ssim(reference: Path, distorted: Path, fmt: YuvFormat, paths: Paths) -> Measurement:
    return score_files(reference, distorted, fmt, 0.0, paths, lambda spec: [MsSsimMetric(spec)])


def all_metrics(reference: Path, distorted: Path, fmt: YuvFormat, fps: float,
                paths: Paths, profile: str = V1_PROFILE,
                include_ms_ssim: bool = False, include_xpsnr: bool | None = None) -> Measurement:
    return score_files(reference, distorted, fmt, fps, paths,
                       lambda spec: profile_metrics(spec, profile, include_ms_ssim,
                                                    include_xpsnr))


def _display_upscale_command(source: str, fmt: YuvFormat, paths: Paths, dest: str,
                             frames: int | None = None) -> list[str]:
    """ffmpeg bicubic upscale to the v1 display geometry, 10-bit (fixed protocol)."""
    width, height = vmaf_v1_geometry(fmt)
    limit = ["-frames:v", str(frames)] if frames is not None else []
    return [str(find_tool("ffmpeg", paths)), "-hide_banner", "-nostdin", "-v", "error",
            "-threads", "1", "-filter_threads", "1", "-f", "rawvideo",
            "-pixel_format", "yuv420p", "-video_size", f"{fmt.width}x{fmt.height}",
            "-i", source, *limit,
            "-vf", f"scale={width}:{height}:flags=bicubic,format=yuv420p10le",
            "-pix_fmt", "yuv420p10le", "-threads", "1", "-f", "rawvideo", "-y", dest]


def _vmaf_v1_command(reference_display: str, distorted_display: str, fmt: YuvFormat,
                     paths: Paths, subsample: int, out: Path) -> list[str]:
    model = paths.anchors / VMAF_V1_MODEL
    width, height = vmaf_v1_geometry(fmt)
    return [str(find_tool("vmaf", paths)), "-r", reference_display, "-d", distorted_display,
            "-w", str(width), "-h", str(height), "-p", "420", "-b", "10", "--model",
            f"path={model}:name=vmaf_v1:cambi.enc_width={fmt.width}:cambi.enc_height={fmt.height}:cambi.enc_bitdepth=8",
            "--threads", str(VMAF_THREADS), "--subsample", str(subsample),
            "--json", "-o", str(out), "-q"]


def _parse_vmaf_v1(report_path: Path) -> Measurement:
    return _parse_vmaf_v1_report(json.loads(report_path.read_text()))


def _parse_vmaf_v1_report(data: dict) -> Measurement:
    frames = sorted(data["frames"], key=lambda f: f["frameNum"])
    return Measurement({"vmaf_v1": float(data["pooled_metrics"]["vmaf_v1"]["mean"])},
                       [{"vmaf_v1": float(f["metrics"]["vmaf_v1"])} for f in frames])


def vmaf_v1_display_copy(source: Path, fmt: YuvFormat, dest: Path, paths: Paths) -> None:
    """The v1 display-geometry 10-bit copy of `source`, as a file.

    Only for callers that still keep display files (nceval.cbr); the point
    pipeline pipes the same command instead (`VmafV1Metric`).
    """
    subprocess.run(_display_upscale_command(str(source), fmt, paths, str(dest)),
                   stdin=subprocess.DEVNULL, capture_output=True, text=True, check=True)


def vmaf_v1_score(reference_display: Path, distorted_display: Path, fmt: YuvFormat,
                  paths: Paths, scratch: Path, subsample: int = 1) -> Measurement:
    """Score two `vmaf_v1_display_copy` outputs with the pinned v1 model."""
    out = scratch / f"{distorted_display.stem}.vmaf.json"
    subprocess.run(_vmaf_v1_command(str(reference_display), str(distorted_display), fmt, paths,
                                    subsample, out),
                   stdin=subprocess.DEVNULL, capture_output=True, text=True, check=True)
    try:
        return _parse_vmaf_v1(out)
    finally:
        out.unlink()
