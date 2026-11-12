"""Spatial scalability (SVC) chart: two-layer streams on the main chart's scale.

Spatial SVC is its own optimisation target (docs/STATUS.md): one stream carries
a half-resolution base layer (operating point 1, e.g. 360p30) and the full
resolution (operating point 0, 720p30). Every point here is measured on the
main chart's clips, ladder, length and key interval (nceval.chart: natural VAL
clips, nceval.realuse.LADDER_KBPS scaled per clip and capped at half the
source rate, 150 frames, one key frame, 1 s buffer), with:

  - rate: the TOTAL stream rate, both layers (IVF framing excluded);
  - quality: J_real (PSNR-YUV, VMAF v1, MS-SSIM on every frame) of operating
    point 0 against the source; BD-J against single-layer x264 medium at the
    same total rate (nceval.chart.ANCHOR), so SVC points sit on the main
    chart's scale;
  - base layer: operating point 1 against the source downscaled to half size
    (ffmpeg Lanczos), at the base layer's own rate, as BD-J against our AV1
    Default coded at that size (the simulcast baseline's low stream);
  - speed: encode CPU for both layers on one core, relative to x264 medium on
    the main chart's timing clips at the 600 kbps rung (`time`).

Points (`POINTS`):

  - ours: the `av1-svc` preset (presets/av1-svc.toml) in L2T1 and in L2T3, and its
    speed point `av1-svc-fast` in L2T1;
  - libaom `svc_encoder_rtc` (the real-time SVC example WebRTC's AV1 SVC is
    modelled on; tools/anchors `aomsvc`) in L2T1 and L2T3 at two speeds, CBR
    with its 1 s buffer, no lookahead, cyclic-refresh AQ as WebRTC sets it, no
    frame drops (every frame is scored), its encode-time test decode off;
  - simulcast: our AV1 Default at 720p and at 360p as two independent streams,
    the rate summed (operating point 0 is the 720p stream, the base the 360p);
  - and, through nceval.realuse (cached like the main chart's points), the
    anchor and single-layer AV1 Default at 720p as a reference line.

Every two-layer stream splits its total target the same way: BASE_RATE_SHARE
to the base layer (our `spatial.base_rate_share` default, which our encoder
then adapts per frame), the rest to the full-resolution layer.

Scoring: our SVC streams score operating point 0 from the encoder's own
reconstruction (`--display-recon`); their base layer is decoded with dav1d at
operating point 1 and must equal the encoder's base reconstruction
(`--layer-md5`). The references' streams are decoded at each operating point
with dav1d (scored) and aomdec (hash-compared). Nothing is written but the
bitstreams, deleted once read; results are cached per point by identity.

    python3 -m nceval.svc_chart measure --binary BIN [--points a,b] [--part I/N]
    python3 -m nceval.svc_chart time --binary BIN
    python3 -m nceval.svc_chart render --binary BIN [--out DIR]
"""

from __future__ import annotations

import argparse
import contextlib
import csv
import datetime
import hashlib
import io
import json
import math
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import threading
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field, replace
from pathlib import Path
from types import SimpleNamespace

from . import buildinfo
from .cachefile import entry_lock, read_json, write_atomic
from .cbr import (BUFFER_MS, DEFAULT_INTRA_PERIOD, Family, Point, add_real_series,
                  anchor_families, clip_targets, summarize)
from .chart import (ANCHOR, JETSON, LOW_LADDER_KBPS, X86, ChartPoint, anchor_points,
                    binary_overrides, chart_point, fmt, low_rung_clips, pareto, per_clip_rows,
                    svg_chart)
from .clips import Clip
from .codecs import Codec
from .config import Paths, find_anchor_tool, find_tool, load_paths
from .conformance import av1_stream_operating_points
from .diskguard import check_disk
from .encoders.base import fps_fraction
from .encoders.nanocodec import PRESETS_DIR
from .fingerprint import measurement_fingerprint
from .framepipe import ProcessFailed
from .framestats import coded_at_times, probe_frames, with_held_frames
from .gatepolicy import EVALUATION_GATE
from .metrics import (REAL_METRICS_REVISION, MetricSession, StreamSpec, gpu_slot_need,
                      real_metrics)
from .point import encode_streamed, run_point
from .realuse import LADDER_KBPS, Runner, main_clips, natural_val, own_family, point_terms
from .slots import cpu_slots, gpu_slots
from .stages import balanced_parts
from .sweep import IVF_FILE_HEADER_BYTES, IVF_FRAME_HEADER_BYTES
from .yuv import YuvFormat

#: Base layer share of every two-layer point's total target: our encoder's
#: `spatial.base_rate_share` default (docs/handoff/spatial-svc.md section 1.1),
#: so libaom and simulcast split the rate as our encoder starts from.
BASE_RATE_SHARE = 0.35
#: Base layer size: half the stream in each dimension (our `spatial.base_scale`
#: default and svc_encoder_rtc's default 1/2 scale factor for two layers).
BASE_SCALE_DEN = 2
#: libaom L2T3 temporal split: cumulative share of a spatial layer's rate by
#: temporal layer 0, 1, 2 (WebRTC's three-layer allocation, 40/20/40).
TEMPORAL_SHARES_L2T3 = (0.4, 0.6, 1.0)
#: svc_encoder_rtc layering modes (examples/svc_encoder_rtc.cc set_layer_pattern).
AOM_LAYERING_MODES = {1: 5, 3: 7}
#: svc_encoder_rtc's quantizer ceiling: the full range, as aomenc's default (the
#: main chart's libaom points). The example's own 52 cannot reach the low rungs:
#: pan_jaad_0101 at 600 kbps L2T1 came out at 2.4x the target (1.0x with 63).
AOM_MAX_Q = 63
#: Our preset for spatial SVC (presets/av1-svc.toml): L2T1 at 720p + 360p.
SVC_PRESET = "av1-svc"
#: Its speed point (presets/av1-svc-fast.toml): AV1 Fast's levers plus SVC-only ones.
SVC_FAST_PRESET = "av1-svc-fast"
#: Result layout revision: part of every SVC point's identity.
PROTOCOL = 1
WORK_SUBDIR = "svc-chart"
FRAMES = 150
DEFAULT_WORKERS = 4
OUTPUT_STEM = "svc-chart"
#: The main chart's single-layer AV1 Default (a reference line on this chart).
SINGLE_LAYER = "nanocodec-av1"
#: The base-layer table's anchor: AV1 Default at the base size (simulcast's low stream).
BASE_ANCHOR = "nanocodec-av1-360p"
BASE_ANCHOR_LABEL = "AV1 Default, 360p alone"
#: OBU types (AV1 section 6.2.2) and the OBU header fields (section 5.3).
OBU_HAS_EXTENSION = 0x04
OBU_HAS_SIZE = 0x02


@dataclass(frozen=True)
class SvcPoint:
    """One SVC chart point: `kind` ours / aom / simulcast, its temporal layers,
    the reference program's speed (aom), and our preset and extra --param pairs."""
    name: str
    label: str
    kind: str
    temporal_layers: int = 1
    speed: int = 0
    params: tuple[str, ...] = ()
    preset: str = SVC_PRESET

    @property
    def ours(self) -> bool:
        return self.kind != "aom"


POINTS = (
    SvcPoint(f"nanocodec-av1@{SVC_PRESET}", "AV1 SVC L2T1", "ours", 1),
    # A fixed L2T3 pattern, like libaom's: AV1 Default's adaptive layering
    # (`layers.adaptive`) codes moving mini-GOPs flat, which a receiver that
    # drops temporal layers cannot use.
    SvcPoint(f"nanocodec-av1@{SVC_PRESET}+L2T3", "AV1 SVC L2T3", "ours", 3,
             params=("--param", "layers.adaptive=0")),
    SvcPoint(f"nanocodec-av1@{SVC_FAST_PRESET}", "AV1 SVC Fast L2T1", "ours", 1,
             preset=SVC_FAST_PRESET),
    SvcPoint("simulcast-av1", "AV1 simulcast 720p+360p", "simulcast"),
    SvcPoint("libaom-svc-cpu8-L2T1", "libaom SVC L2T1 rt 8", "aom", 1, 8),
    SvcPoint("libaom-svc-cpu10-L2T1", "libaom SVC L2T1 rt 10", "aom", 1, 10),
    SvcPoint("libaom-svc-cpu8-L2T3", "libaom SVC L2T3 rt 8", "aom", 3, 8),
    SvcPoint("libaom-svc-cpu10-L2T3", "libaom SVC L2T3 rt 10", "aom", 3, 10),
)
#: The realuse-measured points: (family, label).
LINES = ((ANCHOR, "x264 medium (720p)"), (SINGLE_LAYER, "AV1 Default 720p (single layer)"))


def base_size(clip: Clip) -> tuple[int, int]:
    return clip.width // BASE_SCALE_DEN, clip.height // BASE_SCALE_DEN


def split_rate(total_kbps: int) -> tuple[int, int]:
    """(base, full-resolution layer) kbps of a two-layer point."""
    base = round(total_kbps * BASE_RATE_SHARE)
    return base, total_kbps - base


# --- the base-size source -----------------------------------------------------------------

class ScaledFrames:
    """The clip downscaled to the base size, served once per `reader()` through a
    FIFO (one ffmpeg Lanczos downscale each; no YUV is written). Usable as a
    StreamSpec reference and as an encoder's input."""

    def __init__(self, clip: Clip, frames: int, scratch: Path, paths: Paths):
        if not clip.direct:
            raise ValueError(f"{clip.name}: the SVC chart reads raw clips from frame 0")
        self.clip, self.frames, self.paths = clip, frames, paths
        scratch.mkdir(parents=True, exist_ok=True)
        self._directory = Path(tempfile.mkdtemp(prefix="nc-scaled-", dir=scratch))
        self._processes: list[subprocess.Popen] = []
        self._lock = threading.Lock()

    def __enter__(self) -> ScaledFrames:
        return self

    def __exit__(self, *exc) -> None:
        with self._lock:
            for process in self._processes:
                if process.poll() is None:
                    process.kill()
                process.wait()
        shutil.rmtree(self._directory, ignore_errors=True)

    def reader(self) -> Path:
        width, height = base_size(self.clip)
        with self._lock:
            fifo = self._directory / f"reader{len(self._processes)}.yuv"
            os.mkfifo(fifo)
            num, den = fps_fraction(self.clip.fps)
            # ffmpeg opens the FIFO for writing, so it waits for its reader.
            self._processes.append(subprocess.Popen(
                [str(find_tool("ffmpeg", self.paths)), "-nostdin", "-v", "error",
                 "-f", "rawvideo", "-pix_fmt", "yuv420p", "-s",
                 f"{self.clip.width}x{self.clip.height}", "-r", f"{num}/{den}",
                 "-i", str(self.clip.yuv), "-frames:v", str(self.frames),
                 "-vf", f"scale={width}:{height}:flags=lanczos", "-f", "rawvideo",
                 "-pix_fmt", "yuv420p", "-y", str(fifo)],
                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL))
        return fifo


# --- AV1 streams: temporal units and layer bytes ---------------------------------------

def ivf_frames(data: bytes) -> list[tuple[int, bytes]]:
    """(pts, payload) of every IVF frame."""
    frames, offset = [], IVF_FILE_HEADER_BYTES
    while offset + IVF_FRAME_HEADER_BYTES <= len(data):
        size = int.from_bytes(data[offset:offset + 4], "little")
        pts = int.from_bytes(data[offset + 4:offset + 12], "little")
        start = offset + IVF_FRAME_HEADER_BYTES
        frames.append((pts, data[start:start + size]))
        offset = start + size
    return frames


def write_ivf(path: Path, header: bytes, frames: list[tuple[int, bytes]]) -> None:
    header = header[:24] + len(frames).to_bytes(4, "little") + header[28:32]
    with path.open("wb") as out:
        out.write(header)
        for pts, payload in frames:
            out.write(len(payload).to_bytes(4, "little") + pts.to_bytes(8, "little"))
            out.write(payload)


def merge_temporal_units(path: Path) -> None:
    """Rewrite an IVF file whose layers are separate frames (svc_encoder_rtc writes
    one IVF frame per layer, with the temporal unit's pts) as one IVF frame per
    temporal unit, the framing our streams and the decoders' operating-point
    selection expect (AV1 section 7.5)."""
    data = path.read_bytes()
    units: list[tuple[int, bytes]] = []
    for pts, payload in ivf_frames(data):
        if units and units[-1][0] == pts:
            units[-1] = (pts, units[-1][1] + payload)
        else:
            units.append((pts, payload))
    write_ivf(path, data[:IVF_FILE_HEADER_BYTES], units)


def leb128(data: bytes, pos: int) -> tuple[int, int]:
    value = shift = 0
    while True:
        byte = data[pos]
        pos += 1
        value |= (byte & 0x7F) << shift
        if not byte & 0x80:
            return value, pos
        shift += 7


def layer_bytes(unit: bytes) -> tuple[int, int]:
    """(base, enhancement) bytes of one temporal unit: OBUs with spatial_id 0, or
    without an extension header (temporal delimiter, sequence header: a base-only
    receiver needs them), are the base layer's (AV1 sections 5.3.1-5.3.3)."""
    base = enhancement = pos = 0
    while pos < len(unit):
        start, header = pos, unit[pos]
        pos += 1
        spatial_id = 0
        if header & OBU_HAS_EXTENSION:
            spatial_id = (unit[pos] >> 3) & 0x03
            pos += 1
        if header & OBU_HAS_SIZE:
            size, pos = leb128(unit, pos)
        else:
            size = len(unit) - pos
        pos += size
        if spatial_id == 0:
            base += pos - start
        else:
            enhancement += pos - start
    return base, enhancement


def operating_point(stream: Path, spatial_id: int) -> int:
    """The sequence header's operating point that decodes spatial layer `spatial_id`
    (and those below) at every temporal layer (AV1 section 5.5.1: L2T3 has six)."""
    points = av1_stream_operating_points(stream)
    wanted = max(t for s, t in points if s == spatial_id)
    return points.index((spatial_id, wanted))


def stream_layer_bits(path: Path) -> tuple[list[int], list[int]]:
    """Per temporal unit: (total bits, base-layer bits)."""
    totals, bases = [], []
    for _, unit in ivf_frames(path.read_bytes()):
        base, enhancement = layer_bytes(unit)
        totals.append((base + enhancement) * 8)
        bases.append(base * 8)
    return totals, bases


# --- measurement ------------------------------------------------------------------------

@dataclass
class SvcBench:
    """Measures and caches SVC chart points (one clip, one total target each)."""
    paths: Paths
    binary: Path
    presets: Path
    frames: int = FRAMES
    intra: int = DEFAULT_INTRA_PERIOD
    #: Points of ours measured on another build than `binary` (a preset whose
    #: levers landed later): point name -> binary (--binary-for).
    point_binaries: dict[str, Path] = field(default_factory=dict)

    def __post_init__(self) -> None:
        self.work = self.paths.work / WORK_SUBDIR / f"f{self.frames}-ip{self.intra}"
        self.measurement = measurement_fingerprint()
        self._hashes: dict[Path, str] = {}
        self._lock = threading.Lock()

    def binary_of(self, name: str) -> Path:
        return self.point_binaries.get(name, self.binary)

    def tool_hash(self, tool: Path) -> str:
        with self._lock:
            if tool not in self._hashes:
                self._hashes[tool] = hashlib.sha256(tool.read_bytes()).hexdigest()
            return self._hashes[tool]

    def aom_tool(self) -> Path:
        return find_anchor_tool("svc_encoder_rtc", self.paths)

    def own_params(self, preset: str | None) -> tuple[str, ...]:
        """A preset's values as --param pairs (as realuse.own_family)."""
        return own_family(f"nanocodec-av1@{preset}" if preset else "nanocodec-av1",
                          self.binary, self.presets).extra

    def identity(self, point: SvcPoint, clip: Clip, kbps: int) -> str:
        tool = self.aom_tool() if point.kind == "aom" else self.binary_of(point.name)
        parts = [PROTOCOL, self.tool_hash(tool), self.tool_hash(find_anchor_tool("dav1d",
                                                                                 self.paths)),
                 point.kind, point.temporal_layers, point.speed, point.params,
                 self.own_params(point.preset if point.kind == "ours" else None),
                 clip.name, clip.yuv.stat().st_size, self.frames, self.intra, kbps, BUFFER_MS,
                 BASE_RATE_SHARE, self.measurement, REAL_METRICS_REVISION]
        return hashlib.sha256(json.dumps(parts).encode()).hexdigest()[:16]

    def result_path(self, point: SvcPoint, clip: Clip, kbps: int) -> Path:
        directory = self.work / clip.name / point.name
        directory.mkdir(parents=True, exist_ok=True)
        return directory / f"cbr{kbps}-{self.identity(point, clip, kbps)}.json"

    def cached(self, point: SvcPoint, clip: Clip, kbps: int) -> bool:
        return read_json(self.result_path(point, clip, kbps)) is not None

    def measure(self, point: SvcPoint, clip: Clip, kbps: int) -> dict:
        path = self.result_path(point, clip, kbps)
        cached = read_json(path)
        if cached is not None:
            return cached
        with entry_lock(path):
            cached = read_json(path)
            if cached is not None:
                return cached
            check_disk(self.paths.work)
            measure = {"ours": self._ours, "aom": self._aom, "simulcast": self._simulcast}
            with tempfile.TemporaryDirectory(prefix="nc-svc-", dir=path.parent) as scratch:
                result = measure[point.kind](point, clip, kbps, Path(scratch))
            write_atomic(path, json.dumps(result, indent=1))
            return result

    # -- the three kinds

    def own_command(self, clip: Clip, kbps: int, out: Path, preset: str | None, layers: int,
                    source: Path, size: tuple[int, int], extra: list[str],
                    binary: Path | None = None) -> list[str]:
        num, den = fps_fraction(clip.fps)
        return [str(binary or self.binary), "encode", "--codec", "av1", "--input", str(source),
                "--width", str(size[0]), "--height", str(size[1]), "--fps", f"{num}/{den}",
                "--frames", str(self.frames), "--intra-period", str(self.intra),
                "--temporal-layers", str(layers), "--output", str(out),
                "--bitrate", str(kbps), "--buffer-ms", str(BUFFER_MS),
                *self.own_params(preset), *extra]

    def _ours(self, point: SvcPoint, clip: Clip, kbps: int, scratch: Path) -> dict:
        stream, md5, times = scratch / "s.ivf", scratch / "layers.csv", scratch / "times.txt"
        full = YuvFormat(clip.width, clip.height)
        spec = StreamSpec(clip.yuv, full, self.frames, clip.fps, self.paths)
        outcome = run_point(lambda recon: self.own_command(
            clip, kbps, stream, point.preset, point.temporal_layers, clip.yuv,
            (clip.width, clip.height),
            [*point.params, "--display-recon", recon, "--layer-md5", str(md5),
             "--timestamps-out", str(times)], self.binary_of(point.name)),
            stream, Codec.AV1, spec, self.paths, real_metrics(spec), standard=False)
        with md5.open(newline="") as log:
            base_md5 = [row["md5"].strip().lower() for row in csv.DictReader(log)
                        if row["spatial_id"] == "0"]
        coded = coded_at_times(times, clip.fps, self.frames)
        base = self.decode_scored(stream, clip, spatial_id=0, expected_md5=base_md5,
                                  scratch=scratch, coded=coded)
        return self.result(point, clip, kbps, stream, outcome.measurement, base, coded)

    def _aom(self, point: SvcPoint, clip: Clip, kbps: int, scratch: Path) -> dict:
        stream = scratch / "s.ivf"
        with cpu_slots(1):
            returncode, stderr = run_fed(self.aom_command(point, clip, kbps, stream), clip,
                                         self.frames)
        if returncode:
            raise RuntimeError(f"{point.name} {clip.name} {kbps}: {stderr[-300:]}")
        merge_temporal_units(stream)
        full = self.decode_scored(stream, clip, spatial_id=1, expected_md5=None,
                                  scratch=scratch)
        base = self.decode_scored(stream, clip, spatial_id=0, expected_md5=None,
                                  scratch=scratch)
        return self.result(point, clip, kbps, stream, full, base)

    def _simulcast(self, point: SvcPoint, clip: Clip, kbps: int, scratch: Path) -> dict:
        base_kbps, full_kbps = split_rate(kbps)
        full_stream, base_stream = scratch / "full.ivf", scratch / "base.ivf"
        full_times, base_times = scratch / "full.times", scratch / "base.times"
        full_fmt = YuvFormat(clip.width, clip.height)
        spec = StreamSpec(clip.yuv, full_fmt, self.frames, clip.fps, self.paths)
        full = run_point(lambda recon: self.own_command(
            clip, full_kbps, full_stream, None, 1, clip.yuv, (clip.width, clip.height),
            ["--display-recon", recon, "--timestamps-out", str(full_times)]), full_stream, Codec.AV1, spec, self.paths,
            real_metrics(spec), standard=False).measurement
        size = base_size(clip)
        with ScaledFrames(clip, self.frames, scratch, self.paths) as scaled:
            base_spec = StreamSpec(scaled, YuvFormat(*size), self.frames, clip.fps, self.paths)
            base = run_point(lambda recon: self.own_command(
                clip, base_kbps, base_stream, None, 1, scaled.reader(), size,
                ["--display-recon", recon, "--timestamps-out", str(base_times)]), base_stream, Codec.AV1, base_spec, self.paths,
                real_metrics(base_spec), standard=False).measurement
        full_coded = coded_at_times(full_times, clip.fps, self.frames)
        base_coded = coded_at_times(base_times, clip.fps, self.frames)
        full_bits = per_input(stream_layer_bits(full_stream)[0], full_coded)
        base_bits = per_input(stream_layer_bits(base_stream)[0], base_coded)
        keys = [f.frame_type == "I" for f in
                with_held_frames(probe_frames(full_stream, self.paths), full_coded)]
        totals = [a + b for a, b in zip(full_bits, base_bits)]
        return self.summary(point, clip, kbps, totals, base_bits, keys, full, base)

    # -- decoding and summarising

    def aom_command(self, point: SvcPoint, clip: Clip, kbps: int, out: Path) -> list[str]:
        """svc_encoder_rtc in CBR (its defaults: 1 s buffer, 600 ms start and optimal
        levels, no lag), WebRTC's cyclic-refresh AQ, no frame drops, one thread, the
        full quantizer range (AOM_MAX_Q). It reads the clip's frames on stdin
        (run_fed): it has no frame limit (its --frames is listed but not parsed).
        It also writes one IVF file per layer beside `out`, removed with it."""
        num, den = fps_fraction(clip.fps)
        base, full = split_rate(kbps)
        layers = [round(rate * share) for rate in (base, full)
                  for share in (TEMPORAL_SHARES_L2T3 if point.temporal_layers == 3 else (1.0,))]
        return [str(self.aom_tool()), "-w", str(clip.width), "-h", str(clip.height),
                "-t", f"{den}/{num}", "-k", str(self.intra),
                "-sl", "2", "-tl", str(point.temporal_layers),
                "-lm", str(AOM_LAYERING_MODES[point.temporal_layers]),
                "-sp", str(point.speed), "-aq", "1", "-th", "1", "--drop-frame=0",
                "--error-resilient=0", "--test-decode=0", f"--max-q={AOM_MAX_Q}",
                "-b", str(base + full), "-bl", ",".join(map(str, layers)),
                "-o", str(out), "-"]

    def decode_scored(self, stream: Path, clip: Clip, spatial_id: int,
                      expected_md5: list[str] | None, scratch: Path,
                      coded: list[bool] | None = None):
        """Decode the operating point of spatial layer `spatial_id` (all temporal
        layers) with dav1d into the J_real metrics (against the source, or its
        base-size downscale for the base) and check it: against the encoder's base
        reconstruction (`expected_md5`, ours) or against aomdec's decode of the
        same operating point (the references). `coded`: the input frames our
        encoder coded (it holds repeats): a held frame shows the last picture."""
        coded = coded or [True] * self.frames
        operating = operating_point(stream, spatial_id)
        size = (clip.width, clip.height) if spatial_id == 1 else base_size(clip)
        fmt = YuvFormat(*size)
        dav1d = find_anchor_tool("dav1d", self.paths)
        md5s = Md5Sink()
        with contextlib.ExitStack() as stack:
            reference = clip.yuv if spatial_id == 1 else stack.enter_context(
                ScaledFrames(clip, self.frames, scratch, self.paths))
            spec = StreamSpec(reference, fmt, self.frames, clip.fps, self.paths)
            components = real_metrics(spec)
            with gpu_slots(gpu_slot_need(components)), \
                    cpu_slots(1 + sum(m.cpu_threads for m in components)), \
                    MetricSession(spec, components) as session:
                frames = encode_streamed(lambda out: [
                    str(dav1d), "-q", "--threads", "1", "--filmgrain", "0",
                    "--oppoint", str(operating), "--alllayers", "0", "--muxer", "yuv",
                    "-i", str(stream), "-o", out], fmt,
                    [md5s, HeldRepeatSink(session.sinks, coded)])
                if frames != sum(coded):
                    raise RuntimeError(f"{stream}: dav1d op {operating} gave {frames} "
                                       f"frames of {size}, expected {sum(coded)}")
                measured = session.result(self.frames)
        if expected_md5 is None:
            aom = Md5Sink()
            with cpu_slots(1):
                encode_streamed(lambda out: [
                    str(find_tool("aomdec", self.paths)), "--rawvideo", "--i420",
                    "--skip-film-grain", f"--oppoint={operating}", "-o", out,
                    str(stream)], fmt, [aom])
            expected_md5 = aom.digests
        if md5s.digests != expected_md5:
            raise RuntimeError(f"{stream}: operating point {operating} decodes differ")
        return measured

    def result(self, point: SvcPoint, clip: Clip, kbps: int, stream: Path, full, base,
               coded: list[bool] | None = None) -> dict:
        """The summary of one two-layer stream; `coded` as in decode_scored."""
        coded = coded or [True] * self.frames
        totals, bases = stream_layer_bits(stream)
        keys = [f.frame_type == "I" for f in
                with_held_frames(probe_frames(stream, self.paths), coded)]
        return self.summary(point, clip, kbps, per_input(totals, coded),
                            per_input(bases, coded), keys, full, base)

    def summary(self, point: SvcPoint, clip: Clip, kbps: int, totals: list[int],
                bases: list[int], keys: list[bool], full, base) -> dict:
        """The realuse result layout (cbr.summarize) for operating point 0 at the total
        rate, with the base layer's own result (at its own rate) under "base"."""
        if not len(totals) == len(bases) == len(keys) == self.frames:
            raise RuntimeError(f"{point.name} {clip.name} {kbps}: {len(totals)} temporal "
                               f"units, expected {self.frames}")
        family = Family(point.name, Codec.AV1, self.binary_of(point.name), own=point.ours)

        def one(target: int, sizes: list[int], measured) -> dict:
            achieved = sum(sizes) * clip.fps / self.frames / 1000.0
            result = summarize(Point(family, clip, kbps=target), achieved, sizes,
                               measured.summary["psnr_yuv"], measured.per_frame,
                               measured.summary["vmaf_v1"],
                               [f["vmaf_v1"] for f in measured.per_frame])
            add_real_series(result, measured, keys)
            return result
        result = one(kbps, totals, full)
        result["base"] = one(split_rate(kbps)[0], bases, base)
        if point.ours:
            result["binary_commit"] = buildinfo.info_of(self.binary_of(point.name))["commit"]
        return result


def run_fed(cmd: list[str], clip: Clip, frames: int) -> tuple[int, str]:
    """Run `cmd` with the clip's first `frames` frames on its stdin, streamed;
    (exit status, stderr)."""
    returncode, stderr, _ = run_measured(cmd, clip, frames)
    return returncode, stderr


def run_measured(cmd: list[str], clip: Clip, frames: int) -> tuple[int, str, float]:
    """Run `cmd` (fed the clip's first `frames` frames on stdin when its input is
    "-"); (exit status, stderr, the process's own CPU seconds from its rusage:
    the feeding thread and any other process are not counted)."""
    fed = cmd[-1] == "-"
    frame_size = clip.width * clip.height * 3 // 2
    process = subprocess.Popen(cmd, stdin=subprocess.PIPE if fed else subprocess.DEVNULL,
                               stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)

    def feed() -> None:
        try:
            with clip.yuv.open("rb") as source:
                for _ in range(frames):
                    process.stdin.write(source.read(frame_size))
        except BrokenPipeError:
            pass  # the encoder failed; its stderr says why
        finally:
            with contextlib.suppress(BrokenPipeError):
                process.stdin.close()
    writer = threading.Thread(target=feed, daemon=True) if fed else None
    if writer:
        writer.start()
    stderr = process.stderr.read().decode(errors="replace")
    _, status, usage = os.wait4(process.pid, 0)
    process.returncode = os.waitstatus_to_exitcode(status)
    if writer:
        writer.join()
    return process.returncode, stderr, usage.ru_utime + usage.ru_stime


def per_input(sizes: list[int], coded: list[bool]) -> list[int]:
    """Per-coded-frame sizes as per-input-frame sizes: 0 where nothing was coded."""
    if len(sizes) != sum(coded):
        raise RuntimeError(f"{len(sizes)} temporal units for {sum(coded)} coded frames")
    stream = iter(sizes)
    return [next(stream) if is_coded else 0 for is_coded in coded]


class HeldRepeatSink:
    """Feeds `sinks` one picture per input frame from a decoder's coded frames: an
    input frame our encoder held (not coded) repeats the last picture, as a
    player shows it."""

    def __init__(self, sinks: list, coded: list[bool]):
        self._sinks, self._coded = sinks, coded
        self._at = 0
        self._last: bytes | None = None

    def _forward(self, frame: bytes) -> None:
        for sink in self._sinks:
            sink.consume(frame)
        self._at += 1

    def _fill_held(self) -> None:
        while self._at < len(self._coded) and not self._coded[self._at]:
            if self._last is None:
                raise RuntimeError("the first frame was not coded")
            self._forward(self._last)

    def consume(self, frame: bytes) -> None:
        self._fill_held()
        self._last = frame
        self._forward(frame)

    def finish(self) -> None:
        self._fill_held()
        for sink in self._sinks:
            sink.finish()


class Md5Sink:
    """MD5 per frame (the encoder's `--layer-md5` digest)."""

    def __init__(self) -> None:
        self.digests: list[str] = []

    def consume(self, frame: bytes) -> None:
        self.digests.append(hashlib.md5(frame).hexdigest())

    def finish(self) -> None:
        pass


# --- curves -------------------------------------------------------------------------------

def chart_clips() -> list[Clip]:
    return natural_val(load_paths())


def low_ladder(clip: Clip) -> list[int]:
    return clip_targets(clip, LOW_LADDER_KBPS)


def jobs_for(points: list[SvcPoint], clips: list[Clip], ladder=None) -> list[tuple]:
    return [(p, c, kbps) for c in clips
            for kbps in (ladder(c) if ladder else clip_targets(c, LADDER_KBPS)) for p in points]


def run_jobs(bench: SvcBench, jobs: list[tuple], workers: int) -> dict:
    """{(point, clip, kbps): result}; a job our encoder refused is left out."""
    results = {}

    def one(job):
        point, clip, kbps = job
        try:
            results[(point.name, clip.name, kbps)] = bench.measure(point, clip, kbps)
        except ProcessFailed as refusal:
            if not point.ours:
                raise
            print(f"refused: {point.name} {clip.name} {kbps}: {str(refusal)[:160]}", flush=True)
        print(f"  {point.name} {clip.name} {kbps}", flush=True)
    with ThreadPoolExecutor(workers) as pool:
        list(pool.map(one, jobs))
    return results


def svc_curves(results: dict, points: list[SvcPoint], clips: list[Clip], frames: int
               ) -> tuple[dict, dict]:
    """(op 0 curves, base curves) as {(family, clip): [point terms]}, rungs in rate order."""
    full: dict = {}
    base: dict = {}
    for point in points:
        for clip in clips:
            rows = sorted((k, r) for (n, c, k), r in results.items()
                          if n == point.name and c == clip.name)
            window = frames / clip.fps
            full[(point.name, clip.name)] = [point_terms(r, window) for _, r in rows]
            base[(point.name, clip.name)] = [point_terms(r["base"], window) for _, r in rows]
    return full, base


def line_families(binary: Path, presets: Path, paths: Paths) -> list[Family]:
    anchor = next(f for f in anchor_families(paths, Path(), extra=[ANCHOR]) if f.name == ANCHOR)
    return [anchor, own_family(SINGLE_LAYER, binary, presets)]


@dataclass
class Measured:
    """Everything the chart is drawn from."""
    full: dict
    base: dict
    families: list[Family]
    labels: dict[str, str]
    low: list[Clip]
    results: dict


def measure_all(args: argparse.Namespace, clips: list[Clip], points: list[SvcPoint],
                lines: bool = True) -> Measured:
    """Measure (or read from the cache) every point on `clips`, with the main chart's
    low rungs rule: on the clips where some point lacks a reliable overlap with the
    anchor, every point and line also gets the LOW_LADDER_KBPS rungs."""
    paths = load_paths()
    binary, presets = Path(args.binary).resolve(), Path(args.presets_dir)
    bench = SvcBench(paths, binary, presets, point_binaries=binary_overrides(args.binary_for))
    runner = Runner(paths, EVALUATION_GATE, args.workers, over_budget=True,
                    stored_ms_ssim=True)
    lines_f = line_families(binary, presets, paths) if lines else []
    curves = runner.measure("svc chart lines", lines_f, clips, FRAMES, budgeted=False) \
        if lines_f else {}
    results = run_jobs(bench, jobs_for(points, clips), args.workers)
    full, base = svc_curves(results, points, clips, FRAMES)
    curves.update(full)
    families = lines_f + [Family(p.name, Codec.AV1, binary, own=p.ours) for p in points]
    low = low_rung_clips(curves, families, clips) if lines_f else []
    if low:
        print(f"low rungs on {', '.join(c.name for c in low)}", flush=True)
        extra = runner.measure("svc chart lines low rungs", lines_f, low, FRAMES,
                               budgeted=False, ladder=low_ladder)
        for key, terms in extra.items():
            curves[key] = curves[key] + terms
        results.update(run_jobs(bench, jobs_for(points, low, low_ladder), args.workers))
        full, base = svc_curves(results, points, clips, FRAMES)
        curves.update(full)
    labels = dict(LINES) | {p.name: p.label for p in points}
    for key in list(curves):  # rungs in rate order for the BD curves
        curves[key] = sorted(curves[key], key=lambda t: t["kbps"])
    for key in list(base):
        base[key] = sorted(base[key], key=lambda t: t["kbps"])
    return Measured(curves, base, families, labels, low, results)


def selected_points(spec: str | None) -> list[SvcPoint]:
    if not spec:
        return list(POINTS)
    by_name = {p.name: p for p in POINTS}
    unknown = [n for n in spec.split(",") if n not in by_name]
    if unknown:
        raise SystemExit(f"unknown points: {', '.join(unknown)}")
    return [by_name[n] for n in spec.split(",")]


def measure(args: argparse.Namespace) -> None:
    clips = chart_clips()
    if args.clips:
        clips = [c for c in clips if c.name in args.clips.split(",")]
    if args.part:
        index, count = (int(x) for x in args.part.split("/"))
        clips = balanced_parts(clips, count)[index - 1]
    print(f"svc chart measure: {len(clips)} clips: {', '.join(c.name for c in clips)}",
          flush=True)
    measure_all(args, clips, selected_points(args.points), lines=not args.no_lines)


# --- speed (instruction counts) -------------------------------------------------------------

#: The main chart's timing clips and rung (tools/dev/anchor_chart_timing.py).
TIMING_CLIPS = ("lowlight_city_night", "crowd_mot17_09", "bodycam_bc1")
TIMING_RUNG_KBPS = 600
TIMING_FILE = "svc-chart-timing.json"
#: The main chart's timing plan (its fixed-QP, rate-matched commands).
PLAN = Path(__file__).resolve().parents[2] / "docs/results/bd-vs-speed-plan.json"
#: Main-chart families whose instructions are counted with their timed command: the
#: anchor and each point's bridge (`bridge`).
TIMED_FAMILIES = (ANCHOR, SINGLE_LAYER, f"{SINGLE_LAYER}@av1-fast", "libaom-av1-cpu8",
                  "libaom-av1-cpu10")


def bridge(name: str) -> str:
    """The timed main-chart family a point's speed is estimated from: the same program
    single-layer (instructions per cycle differ far more between programs than
    between modes of one: x264 medium runs 90-145 M instructions per 720p frame at
    67 fps on the PC, our AV1 Default 100-125 M at 105 fps)."""
    if name in TIMED_FAMILIES:
        return name
    point = next(p for p in POINTS if p.name == name)
    if point.kind == "aom":
        return f"libaom-av1-cpu{point.speed}"
    return f"{SINGLE_LAYER}@av1-fast" if point.preset == SVC_FAST_PRESET else SINGLE_LAYER
_COLLECTED = re.compile(r"Collected\s*:\s*(\d+)")


def callgrind_instructions(cmd: list[str], clip: Clip) -> int:
    """Instructions the command executes (callgrind; children not traced). A
    command reading "-" gets the clip's frames on stdin."""
    wrapped = ["valgrind", "--tool=callgrind", "--callgrind-out-file=/dev/null", *cmd]
    with cpu_slots(1):
        if cmd[-1] == "-":
            returncode, stderr = run_fed(wrapped, clip, FRAMES)
        else:
            proc = subprocess.run(wrapped, stdin=subprocess.DEVNULL, capture_output=True,
                                  text=True)
            returncode, stderr = proc.returncode, proc.stderr
    found = _COLLECTED.search(stderr)
    if returncode or not found:
        raise RuntimeError(f"callgrind {cmd[0]}: {stderr.strip()[-300:]}")
    return int(found.group(1))


def timing_commands(bench: SvcBench, point: str, clip: Clip, kbps: int, scratch: Path,
                    scaled: ScaledFrames) -> list[list[str]]:
    """The encodes one timed point runs (simulcast: both streams)."""
    out = scratch / f"{point}-{clip.name}.bin"
    size = (clip.width, clip.height)
    if point in TIMED_FAMILIES:  # the main chart's timed command, unchanged
        argv = json.loads(PLAN.read_text())["points"][point][clip.name]["argv"]
        tool = argv[0].removeprefix("{BIN}/")
        binary = bench.binary if tool == "nanocodec" else find_tool(tool, bench.paths)
        return [[str(binary) if i == 0 else str(out) if a == "{OUTPUT}" else
                 str(clip.yuv) if a == "{INPUT}" else a for i, a in enumerate(argv)]]
    svc = next(p for p in POINTS if p.name == point)
    if svc.kind == "aom":
        return [bench.aom_command(svc, clip, kbps, out)]
    if svc.kind == "ours":
        return [bench.own_command(clip, kbps, out, svc.preset, svc.temporal_layers, clip.yuv,
                                  size, list(svc.params), bench.binary_of(svc.name))]
    base_kbps, full_kbps = split_rate(kbps)
    return [bench.own_command(clip, full_kbps, out, None, 1, clip.yuv, size, []),
            bench.own_command(clip, base_kbps, out, None, 1, scaled.reader(), base_size(clip),
                              [])]


#: Paired x86 timing (`time-host`): rounds per (point, clip), each the point and
#: x264 medium back to back on one reserved CPU, in alternating order (as
#: tools/dev/anchor_chart_timing.py time-host: the per-round time ratio cancels
#: the boost clock's drift with the machine's load).
HOST_ROUNDS = 7
HOST_CPUS = (14, 15)


def pinned_cpu_ms_per_frame(cmds: list[list[str]], cpu: int, clip: Clip) -> float:
    """CPU time per frame of `cmds` (one point: simulcast runs two) pinned to `cpu`."""
    total = 0.0
    for cmd in cmds:
        returncode, stderr, seconds = run_measured(["taskset", "-c", str(cpu), *cmd], clip,
                                                   FRAMES)
        if returncode:
            raise RuntimeError(f"{cmd[0]}: {stderr.strip()[-300:]}")
        total += seconds
    return total * 1000 / FRAMES


def time_host(args: argparse.Namespace) -> None:
    """Paired x86 timing of every point on the timing clips (run it under
    tools/dev/host-timed.sh): the median per-round time ratio to x264 medium."""
    paths = load_paths()
    bench = SvcBench(paths, Path(args.binary).resolve(), Path(args.presets_dir),
                     point_binaries=binary_overrides(args.binary_for))
    clips = main_clips(paths)
    names = args.points.split(",") if args.points else \
        [SINGLE_LAYER, *(p.name for p in POINTS)]
    jobs = [(n, clips[c]) for n in names for c in TIMING_CLIPS]
    out = Path(args.out) / TIMING_FILE
    record = json.loads(out.read_text()) if out.exists() else {}
    paired = record.setdefault("x86_paired", {"method": (
        f"CPU time (rusage) on one reserved core of the PC, {HOST_ROUNDS} rounds of the point "
        "and x264 medium back to back in alternating order; median per-round time ratio"),
        "points": {}})
    lock = threading.Lock()
    free = list(map(int, args.cpus.split(",")))

    def one(job):
        name, clip = job
        with lock:
            cpu = free.pop()
        scratch = Path(tempfile.mkdtemp(prefix="nc-svc-host-", dir=paths.work))
        try:
            with ScaledFrames(clip, FRAMES, scratch, paths) as scaled:
                kbps = clip_targets(clip, (TIMING_RUNG_KBPS,))[0]
                anchor = timing_commands(bench, ANCHOR, clip, kbps, scratch, scaled)
                runs = {"anchor": anchor, "point": None}
                samples: dict[str, list[float]] = {"anchor": [], "point": []}
                for index in range(HOST_ROUNDS + 1):  # round 0 warms up
                    order = ["point", "anchor"] if index % 2 else ["anchor", "point"]
                    for role in order:
                        # a fresh FIFO per run: simulcast reads the 360p source through one
                        cmds = runs[role] or timing_commands(bench, name, clip, kbps, scratch,
                                                             scaled)
                        ms = pinned_cpu_ms_per_frame(cmds, cpu, clip)
                        if index:
                            samples[role].append(ms)
        finally:
            shutil.rmtree(scratch, ignore_errors=True)
            with lock:
                free.append(cpu)
        ratio = statistics.median(p / a for p, a in zip(samples["point"], samples["anchor"]))
        with lock:
            entry = paired["points"].setdefault(name, {"time_ratio": {}, "ms_per_frame": {}})
            entry["time_ratio"][clip.name] = ratio
            entry["ms_per_frame"][clip.name] = statistics.median(samples["point"])
        print(f"  {name} {clip.name}: {ratio:.3f}x x264 medium's time", flush=True)
    with ThreadPoolExecutor(len(free)) as pool:
        list(pool.map(one, jobs))
    paired["binary_commit"] = buildinfo.info_of(bench.binary)["commit"]
    paired["date"] = datetime.date.today().isoformat()
    out.write_text(json.dumps(record, indent=1) + "\n")
    print(f"wrote {out}")


#: The SVC timing plan for the Jetson (tools/dev/anchor_chart_timing.py `time`,
#: which reads 150-frame copies of the timing clips there): x264 medium's
#: command from the main plan, and every two-layer point but simulcast (two
#: encodes, one of a 360p source the Jetson does not store).
PLAN_FILE = "svc-chart-plan.json"


def plan_argv(bench: SvcBench, point: SvcPoint, clip: Clip, kbps: int) -> list[str]:
    """A point's command with the plan's {BIN}/{INPUT}/{OUTPUT} placeholders: our
    encoder by --preset (each build applies its own), libaom reading a file."""
    if point.kind == "aom":
        argv = bench.aom_command(point, clip, kbps, Path("{OUTPUT}"))
        return ["{BIN}/svc_encoder_rtc", *argv[1:-1], "{INPUT}"]
    num, den = fps_fraction(clip.fps)
    return ["{BIN}/nanocodec", "encode", "--codec", "av1", "--input", "{INPUT}",
            "--width", str(clip.width), "--height", str(clip.height), "--fps", f"{num}/{den}",
            "--frames", str(FRAMES), "--intra-period", str(bench.intra),
            "--temporal-layers", str(point.temporal_layers), "--output", "{OUTPUT}",
            "--bitrate", str(kbps), "--buffer-ms", str(BUFFER_MS), "--preset", point.preset,
            *point.params]


def write_plan(args: argparse.Namespace) -> None:
    """svc-chart-plan.json: the Jetson timing plan, our streams' sizes from this
    machine (bit-exact across platforms: `time` checks them)."""
    paths = load_paths()
    bench = SvcBench(paths, Path(args.binary).resolve(), Path(args.presets_dir),
                     point_binaries=binary_overrides(args.binary_for))
    clips = main_clips(paths)
    main_plan = json.loads(PLAN.read_text())["points"]
    plan = {"anchor": ANCHOR, "points": {ANCHOR: main_plan[ANCHOR]}}
    for point in (p for p in POINTS if p.kind != "simulcast"):
        entry = plan["points"].setdefault(point.name, {})
        for name in TIMING_CLIPS:
            clip = clips[name]
            kbps = clip_targets(clip, (TIMING_RUNG_KBPS,))[0]
            argv = plan_argv(bench, point, clip, kbps)
            with tempfile.TemporaryDirectory(dir=paths.work) as tmp:
                out = Path(tmp) / "s.ivf"
                cmd = [str(bench.binary_of(point.name)) if a == "{BIN}/nanocodec" else
                       "-" if a == "{INPUT}" and point.kind == "aom" else
                       str(clip.yuv) if a == "{INPUT}" else str(out) if a == "{OUTPUT}" else
                       a for a in argv]
                if point.kind == "aom":
                    cmd[0] = str(bench.aom_tool())
                else:  # the preset file itself: this build may predate its registration
                    at = cmd.index("--preset")
                    cmd[at:at + 2] = ["--params", str(bench.presets / f"{point.preset}.toml")]
                returncode, stderr = run_fed(cmd, clip, FRAMES)
                if returncode:
                    raise RuntimeError(f"{point.name} {name}: {stderr[-300:]}")
                size = out.stat().st_size
            entry[name] = {"argv": argv, "bytes": size, "fps": clip.fps,
                           "target_bytes": round(kbps * 1000 / 8 * FRAMES / clip.fps)}
    out = Path(args.out) / PLAN_FILE
    out.write_text(json.dumps(plan, indent=1) + "\n")
    print(f"wrote {out}")


def merge_jetson(args: argparse.Namespace) -> None:
    """Merge the Jetson's per-point timing files (anchor_chart_timing.py `time` with
    the SVC plan: medians of the point and of x264 medium per clip) into the
    timing file as `jetson_paired`."""
    out = Path(args.out) / TIMING_FILE
    record = json.loads(out.read_text())
    paired = record.setdefault("jetson_paired", {"method": (
        "CPU time on the Jetson's core 3 at 1.728 GHz (jetson-timed.sh), the point and "
        "x264 medium in rounds (tools/dev/anchor_chart_timing.py time, svc-chart-plan.json); "
        "time ratio of the medians"), "points": {}})
    for path in args.files:
        timed = json.loads(Path(path).read_text())
        clips = timed["clips"]
        paired["points"][timed["point"]] = {
            "time_ratio": {c: v["ms_per_frame"]["point"] / v["ms_per_frame"]["anchor"]
                           for c, v in clips.items()},
            "ms_per_frame": {c: v["ms_per_frame"]["point"] for c, v in clips.items()},
            "nanocodec_sha256": timed["nanocodec_sha256"]}
    out.write_text(json.dumps(record, indent=1) + "\n")
    print(f"merged {len(args.files)} Jetson timings into {out}")


def time_points(args: argparse.Namespace) -> None:
    """Instructions per frame of every point (both layers) and of x264 medium on the
    timing clips: the speed axis while the machines are not quiet enough to time."""
    paths = load_paths()
    bench = SvcBench(paths, Path(args.binary).resolve(), Path(args.presets_dir),
                     point_binaries=binary_overrides(args.binary_for))
    clips = main_clips(paths)
    names = args.points.split(",") if args.points else \
        [*TIMED_FAMILIES, *(p.name for p in POINTS)]
    jobs = [(n, clips[c]) for c in TIMING_CLIPS for n in names]
    out = Path(args.out) / TIMING_FILE
    # Points not re-counted keep their stored counts (their binary did not change).
    stored = json.loads(out.read_text()) if out.exists() else {}
    counts: dict[str, dict[str, float]] = {
        n: c for n, c in stored.get("instructions_per_frame", {}).items() if n not in names}
    lock = threading.Lock()

    def one(job):
        name, clip = job
        scratch = Path(tempfile.mkdtemp(prefix="nc-svc-time-", dir=paths.work))
        try:
            with ScaledFrames(clip, FRAMES, scratch, paths) as scaled:
                kbps = clip_targets(clip, (TIMING_RUNG_KBPS,))[0]
                total = sum(callgrind_instructions(cmd, clip) for cmd in
                            timing_commands(bench, name, clip, kbps, scratch, scaled))
        finally:
            shutil.rmtree(scratch, ignore_errors=True)
        with lock:
            counts.setdefault(name, {})[clip.name] = total / FRAMES
        print(f"  {name} {clip.name}: {total / FRAMES / 1e6:.1f} M instr/frame", flush=True)
    with ThreadPoolExecutor(args.workers) as pool:
        list(pool.map(one, jobs))
    record = {**stored, "method": "callgrind instructions per frame (x86-64, AVX2 build), both layers",
              "rung_kbps": TIMING_RUNG_KBPS, "frames": FRAMES, "clips": list(TIMING_CLIPS),
              "binary_commit": buildinfo.info_of(bench.binary)["commit"],
              "date": datetime.date.today().isoformat(),
              "instructions_per_frame": dict(sorted(counts.items()))}
    out.write_text(json.dumps(record, indent=1) + "\n")
    print(f"wrote {out}")


# --- render -------------------------------------------------------------------------------

def geomean(values: list[float]) -> float:
    return math.exp(sum(math.log(v) for v in values) / len(values))


TIMING_FILES = {JETSON.column: "bd-vs-speed-timing.json", X86.column: "bd-vs-speed-timing-x86.json"}


def timed_fps(results: Path, column: str) -> dict[str, float]:
    """Each main-chart family's timed fps on one platform (geomean over its clips)."""
    points = json.loads((results / TIMING_FILES[column]).read_text())["points"]
    return {name: 1000.0 / geomean(list(entry["ms_per_frame"].values()))
            for name, entry in points.items()}


def estimated_fps(timing: dict, timed: dict[str, float], name: str) -> float | None:
    """A point's fps on one platform: its bridge's timed fps times the bridge's
    instructions over the point's (geomean over the timing clips)."""
    counts = timing["instructions_per_frame"]
    reference = bridge(name)
    if name not in counts or reference not in counts or reference not in timed:
        return None
    ratio = geomean([counts[reference][c] / counts[name][c] for c in counts[name]])
    return timed[reference] * ratio


#: Paired timings in the timing file, by platform (`time-host`; the Jetson's from
#: tools/dev/anchor_chart_timing.py `time` with the SVC plan, merged in).
PAIRED_KEYS = {X86.column: "x86_paired", JETSON.column: "jetson_paired"}


def with_speed(points: list[ChartPoint], timing: dict | None, timed: dict[str, float],
               column: str) -> tuple[list[ChartPoint], set[str]]:
    """Points with fps and speed vs x264 medium on one platform: paired-timed where
    the timing file has it (x264 medium's timed fps over the median per-round time
    ratio, the main chart's footing), else estimated from instructions
    (`estimated_fps`). Returns the points and the families estimated."""
    if timing is None:
        return points, set()
    paired = timing.get(PAIRED_KEYS[column], {}).get("points", {})
    out, estimated = [], set()
    for p in points:
        if p.family in paired:
            speed = 1 / geomean(list(paired[p.family]["time_ratio"].values()))
            fps = timed[ANCHOR] * speed
        elif p.family == ANCHOR:
            fps, speed = timed[ANCHOR], 1.0
        else:
            fps = estimated_fps(timing, timed, p.family)
            speed = fps / timed[ANCHOR] if fps else None
            estimated.add(p.family)
        out.append(replace(p, fps=fps, speed=speed))
    return out, estimated


def base_points(measured: Measured, clips: list[Clip], points: list[SvcPoint]
                ) -> list[ChartPoint]:
    """Each point's base layer (operating point 1, at its own rate) vs AV1 Default coded
    alone at the base size (simulcast's low stream)."""
    curves = dict(measured.base)
    simulcast = next(p for p in points if p.kind == "simulcast")
    for clip in clips:
        curves[(BASE_ANCHOR, clip.name)] = measured.base[(simulcast.name, clip.name)]
    runner = SimpleNamespace(unreachable={}, refused={})
    out = []
    for p in points:
        if p.kind == "simulcast":
            continue
        family = Family(p.name, Codec.AV1, Path(), own=p.ours)
        rows = per_clip_rows(curves, BASE_ANCHOR, p.name, clips)
        out.append(chart_point(family, p.label, rows, clips, runner))
    return out


def base_summary(measured: Measured, name: str) -> tuple[float, float, float]:
    """(mean base share of the total rate, mean base PSNR-YUV, mean base VMAF v1)."""
    rows = [r for (n, _, _), r in measured.results.items() if n == name]
    share = sum(r["base"]["kbps"] / r["kbps"] for r in rows) / len(rows)
    return (share, sum(r["base"]["psnr_yuv"] for r in rows) / len(rows),
            sum(r["base"]["vmaf_v1"] for r in rows) / len(rows))


def markdown(points: list[ChartPoint], x86: list[ChartPoint], bases: list[ChartPoint],
             measured: Measured, timing: dict | None, excluded, meta: str,
             estimated: dict[str, set[str]]) -> str:
    on_x86 = {p.family: p for p in x86}

    def speed_cell(value: float | None, family: str, column: str, spec: str, unit: str) -> str:
        mark = "*" if family in estimated[column] else ""
        return f"{fmt(value, spec, unit)}{mark}"
    by_base = {p.family: p for p in bases}
    lines = ["# Spatial scalability (SVC): 720p30 + 360p30\n", f"<sub>{meta}</sub>\n",
             "![SVC chart](svc-chart.svg)\n",
             "Two-layer AV1 streams (360p base, operating point 1; 720p, operating point 0) "
             "on the main chart's clips, rungs, length and key interval. **Rate is the "
             "total stream rate (both layers); quality is J_real of the 720p output**, so "
             "BD-J is against single-layer x264 medium at 720p, on the same scale as "
             "[the main chart](bd-vs-speed.md). The single-layer AV1 Default line shows "
             "what the base layer costs at 720p.\n",
             "| Encoder | BD-J op 0 | BD-PSNR-YUV | BD-VMAF v1 | per-clip IQR (BD-J) | "
             "base op BD-J | base share of rate | fps (Jetson, 1 core) | fps (x86, 1 core) "
             "| x86 speed vs x264 medium | clips |",
             "|---|---:|---:|---:|---|---:|---:|---:|---:|---:|---:|"]
    for p in sorted(points, key=lambda p: (p.bd_j is None, p.bd_j or 0)):
        name = f"**{p.label}**" if p.ours else p.label
        iqr = f"{p.iqr[0]:+.1f} … {p.iqr[1]:+.1f}" if p.iqr else "n/a"
        base = by_base.get(p.family)
        share = f"{base_summary(measured, p.family)[0] * 100:.0f}%" \
            if p.family in {n for n, _, _ in measured.results} else ""
        lines.append(f"| {name} | {fmt(p.bd_j)} | {fmt(p.bd_psnr)} | {fmt(p.bd_vmaf)} | {iqr} | "
                     f"{fmt(base.bd_j) if base else ''} | {share} | "
                     f"{speed_cell(p.fps, p.family, JETSON.column, '.1f', '')} | "
                     f"{speed_cell(on_x86[p.family].fps, p.family, X86.column, '.1f', '')} | "
                     f"{speed_cell(on_x86[p.family].speed, p.family, X86.column, '.2f', '×')} | "
                     f"{p.scored}/{p.clips} |")
    method = timing["method"] if timing else "not measured"
    lines += ["",
              "Speed: x264 medium's timed fps (the main chart's) over the point's median "
              "per-round time ratio to x264 medium, timed in pairs on one reserved core "
              f"(`time-host`, the {TIMING_RUNG_KBPS} kbps rung, {', '.join(TIMING_CLIPS)}; "
              "the Jetson's with the same pairing on its core 3).\n",
              f"\\* Estimated, not timed (no paired timing on that platform yet). Each point's fps "
              f"is the main chart's timed fps of the same program coded single-layer (ours: "
              f"AV1 Default; libaom: libaom rt at the same speed, aomenc) times that "
              f"command's instructions over the point's ({method}; ours and libaom at the "
              f"{TIMING_RUNG_KBPS} kbps rung in CBR, the single-layer commands the main "
              f"chart's rate-matched fixed-QP ones; {', '.join(TIMING_CLIPS)}). Ratios within "
              f"one program carry across machines far better than between programs; the "
              f"Jetson column applies the x86 ratio to the Jetson's timed fps.\n",
              "## Base layer (operating point 1)\n",
              "360p output against the source downscaled to 360p (ffmpeg Lanczos), at the "
              "base layer's own rate (what a base-only receiver gets), as BD-J against our "
              f"AV1 Default coded alone at 360p ({BASE_ANCHOR_LABEL}, the simulcast "
              "baseline's low stream).\n",
              "| Encoder | base BD-J | base BD-PSNR-YUV | base BD-VMAF v1 | base share of total "
              "rate | mean base PSNR-YUV | mean base VMAF v1 | clips |",
              "|---|---:|---:|---:|---:|---:|---:|---:|"]
    for b in sorted(bases, key=lambda p: (p.bd_j is None, p.bd_j or 0)):
        share, psnr, vmaf = base_summary(measured, b.family)
        lines.append(f"| {b.label} | {fmt(b.bd_j)} | {fmt(b.bd_psnr)} | {fmt(b.bd_vmaf)} | "
                     f"{share * 100:.0f}% | {psnr:.2f} dB | {vmaf:.1f} | {b.scored}/{b.clips} |")
    simulcast = next(p for p in POINTS if p.kind == "simulcast")
    share, psnr, vmaf = base_summary(measured, simulcast.name)
    lines.append(f"| {BASE_ANCHOR_LABEL} | +0.0% | +0.0% | +0.0% | {share * 100:.0f}% | "
                 f"{psnr:.2f} dB | {vmaf:.1f} | |")
    lines += ["", "## Method\n",
              f"- Every two-layer point targets the total rung with {BASE_RATE_SHARE:.0%} "
              "for the base layer (our `spatial.base_rate_share` default; our encoder adapts "
              "it per frame, libaom and simulcast keep it).",
              "- Ours: `presets/av1-svc.toml` (AV1 Default plus `spatial.layers = 2`), "
              "`--temporal-layers 1` (L2T1) or `3` (L2T3, with `layers.adaptive=0`), and "
              "`presets/av1-svc-fast.toml` (AV1 Fast's levers, a 2x2-mean base downscale and a "
              "bilinear search proxy) in L2T1; CBR, 1 s buffer. Operating point 0 "
              "is scored from the encoder's reconstruction; the base layer is decoded by dav1d "
              "at operating point 1 and must equal the encoder's base reconstruction.",
              "- libaom: `examples/svc_encoder_rtc` of the pinned libaom "
              "(tools/anchors `aomsvc`), layering mode 5 (L2T1) or 7 (L2T3), CBR with its "
              "1 s buffer (600 ms start/optimal), no lag, cyclic-refresh AQ (`-aq 1`, as "
              "WebRTC), no frame drops, one thread, its own 2:1 downscale; L2T3 temporal "
              "split 40/20/40. Decoded by dav1d (scored) and aomdec (equal hashes) at each "
              "operating point.",
              "- Simulcast: AV1 Default at 720p and, on the ffmpeg-Lanczos 360p downscale, at "
              "360p, two independent streams with the rate summed per frame.",
              "- Rate validity flags (realuse.rate_valid) are not shown: our points carry no "
              "key-loan adjustment here."]
    if excluded:
        lines.append(f"- Clips left out for every point (no reliable overlap): "
                     f"{', '.join(e.clip for e in excluded)}.")
    if measured.low:
        lines.append(f"- Low rungs ({'/'.join(map(str, LOW_LADDER_KBPS))} kbps at 720p30, "
                     f"every point) on: {', '.join(c.name for c in measured.low)}.")
    return "\n".join(lines) + "\n"


def csv_rows(points: list[ChartPoint], x86: list[ChartPoint], bases: list[ChartPoint],
             measured: Measured) -> str:
    out = io.StringIO()
    writer = csv.writer(out, lineterminator="\n")
    writer.writerow(["family", "label", "ours", "bd_j_op0_pct", "bd_psnr_yuv_pct",
                     "bd_vmaf_v1_pct", "iqr_low_pct", "iqr_high_pct", "base_bd_j_pct",
                     "base_share", "fps_jetson_est", "fps_x86_est", "speed_vs_anchor_instr",
                     "clips_scored", "clips"])
    on_x86 = {p.family: p for p in x86}
    by_base = {p.family: p for p in bases}
    names = {n for n, _, _ in measured.results}
    num = (lambda v, d: "" if v is None else f"{v:.{d}f}")
    for p in points:
        base = by_base.get(p.family)
        share = base_summary(measured, p.family)[0] if p.family in names else None
        writer.writerow([p.family, p.label, int(p.ours), num(p.bd_j, 2), num(p.bd_psnr, 2),
                         num(p.bd_vmaf, 2), num(p.iqr and p.iqr[0], 2),
                         num(p.iqr and p.iqr[1], 2), num(base and base.bd_j, 2),
                         num(share, 3), num(p.fps, 2), num(on_x86[p.family].fps, 2),
                         num(p.speed, 3), p.scored, p.clips])
    return out.getvalue()


def render(args: argparse.Namespace) -> None:
    clips = chart_clips()
    measured = measure_all(args, clips, list(POINTS))
    runner = SimpleNamespace(unreachable={}, refused={})
    points, excluded = anchor_points(measured.full, measured.families, clips, runner,
                                     measured.labels)
    out = Path(args.out)
    timing_path = out / TIMING_FILE
    timing = json.loads(timing_path.read_text()) if timing_path.exists() else None
    jetson, jetson_estimated = with_speed(points, timing, timed_fps(out, JETSON.column),
                                          JETSON.column)
    x86, x86_estimated = with_speed(points, timing, timed_fps(out, X86.column), X86.column)
    estimated = {JETSON.column: jetson_estimated, X86.column: x86_estimated}
    used = [c for c in clips if c.name not in {e.clip for e in excluded}]
    bases = base_points(measured, used, list(POINTS))
    commit = buildinfo.info_of(Path(args.binary).resolve())["commit"]
    others = "".join(f", {name.partition('@')[2]} at {buildinfo.info_of(path)['commit'][:8]}"
                     for name, path in binary_overrides(args.binary_for).items())
    timed_x86 = "paired-timed x86 speed" if not x86_estimated - {SINGLE_LAYER} else \
        "speed partly estimated from instruction counts"
    meta = (f"Updated {datetime.date.today().isoformat()}, build {commit[:8]}{others}; libaom "
            f"svc_encoder_rtc v3.15.3; {timed_x86} (see the notes)")
    (out / f"{OUTPUT_STEM}.md").write_text(markdown(jetson, x86, bases, measured, timing,
                                                    excluded, meta, estimated))
    (out / f"{OUTPUT_STEM}.csv").write_text(csv_rows(jetson, x86, bases, measured))
    if timing:
        (out / f"{OUTPUT_STEM}.svg").write_text(svg_chart(
            x86, pareto(x86), "720p30 + 360p30 two-layer streams: BD-J of the 720p output at "
            f"the total rate vs single-layer x264 medium; {timed_x86}",
            X86, heading="Spatial SVC (L2T1 / L2T3): bitrate vs encode speed",
            note="Speed: one core, paired with x264 medium in rotated rounds; points without "
                 "a paired timing are estimated from instruction counts (svc-chart.md)."))
    print(f"wrote {out}/{OUTPUT_STEM}.{{md,csv{',svg' if timing else ''}}}")


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(prog="nceval.svc_chart", description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    for name in ("measure", "time", "time-host", "plan", "merge-jetson", "render"):
        p = sub.add_parser(name)
        p.add_argument("--binary", required=True, help="our encoder (x86 release build)")
        p.add_argument("--presets-dir", default=str(PRESETS_DIR))
        p.add_argument("--workers", type=int, default=DEFAULT_WORKERS)
        p.add_argument("--binary-for", action="append", default=[], metavar="POINT=PATH",
                       help="measure one of our points on another build")
        p.add_argument("--out", default=str(Path(__file__).resolve().parents[2]
                                            / "docs/results"))
        if name == "measure":
            p.add_argument("--points", help="comma-separated SVC points (default: all)")
            p.add_argument("--clips", help="comma-separated chart clips (default: all)")
            p.add_argument("--part", help="I/N: the I-th of N class-balanced clip parts")
            p.add_argument("--no-lines", action="store_true",
                           help="skip x264 medium and single-layer AV1 (and the low rungs)")
        if name == "merge-jetson":
            p.add_argument("files", nargs="+", help="t-POINT.json files from the Jetson")
        if name == "time-host":
            p.add_argument("--cpus", default=",".join(map(str, HOST_CPUS)),
                           help="reserved timing CPUs, one run on each at a time")
        if name in ("time", "time-host"):
            p.add_argument("--points", help="comma-separated points to count (default: all; "
                           "the others keep their stored counts)")
    args = parser.parse_args(argv)
    {"measure": measure, "time": time_points, "time-host": time_host, "plan": write_plan,
     "merge-jetson": merge_jetson, "render": render}[args.command](args)


if __name__ == "__main__":
    main(sys.argv[1:])
