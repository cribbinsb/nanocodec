"""One measured point, streamed end to end: encode, gate, score.

    encoder --recon /dev/fd/N ──► per-frame hash + SHA-256 + metric sinks
    standard decoder 1 ─────────► per-frame hash ┐
    standard decoder 2 ─────────► per-frame hash ├─ all equal the recon hashes?
    our decoder (optional) ─────► per-frame hash ┘

Metrics are computed from the encoder's reconstruction while it encodes,
so no decode is ever needed for metrics, and no video is written: the only
file a point leaves is its bitstream. Evaluation runs no decoder by default
(nceval.gatepolicy: conformance is checked when a change lands); with an
explicit gate, the decoders' hashes prove the reconstruction equals every
decode, and a point whose gate fails returns no measurement.

Used by nceval.tune, nceval.screen and tools/dev/fastbd.py; nceval.sweep
measures anchor encoders (which have no reconstruction output) by attaching
the same metric sinks to the first standard decoder instead.
"""

from __future__ import annotations

import csv
import subprocess
from dataclasses import dataclass
from pathlib import Path
from typing import Callable

from .codecs import Codec
from .config import Paths
from .conformance import GateResult, gate_stream
from .framestats import UNCODED_FRAME_TYPES
from .framepipe import FrameSink, FrameHashSink, PipeOutput, ProcessFailed, ProcessSet, Sha256Sink
from .metrics import Measurement, MetricComponent, MetricSession, StreamSpec, gpu_slot_need
from .slots import cpu_slots, gpu_slots
from .display import switched_format
from .yuv import SwitchedFormat, YuvFormat

ENCODE_TIMEOUT_SECONDS = 3600

# Builds the encoder command line given the path its reconstruction goes to.
EncodeCommand = Callable[[str], list[str]]


@dataclass
class PointResult:
    gate: GateResult
    recon_sha256: str
    measurement: Measurement | None  # None when not requested or the gate failed


def encode_streamed(command: EncodeCommand, fmt: YuvFormat, sinks: list[FrameSink],
                    env: dict[str, str] | None = None) -> int:
    """Run the encoder with its reconstruction piped into `sinks`; return its frames.

    The caller holds the CPU slots (nceval.slots) for the encoder and sinks.
    """
    output = PipeOutput(fmt, sinks)
    with ProcessSet() as processes:
        try:
            process = processes.spawn(command(output.path), "encode",
                                      pass_fds=output.pass_fds, log_stdout=True, env=env)
        except BaseException:
            output.close_unstarted()
            raise
        output.start()
        try:
            process.wait(ENCODE_TIMEOUT_SECONDS)
        except subprocess.TimeoutExpired:
            raise ProcessFailed("encode timed out") from None
        finally:
            if process.poll() is None:
                process.kill()
            output.join(ENCODE_TIMEOUT_SECONDS)
        if process.returncode:
            raise ProcessFailed(f"encode failed ({process.returncode}): "
                                f"{processes.stderr_text(process)[-400:]}")
    return output.frames


def run_point(command: EncodeCommand, bitstream: Path, codec: Codec, spec: StreamSpec,
              paths: Paths, metrics: list[MetricComponent] | None = None,
              own_decoder: Path | None = None,
              env: dict[str, str] | None = None, standard: bool = True,
              serial_gate: bool = False, rate_log: Path | None = None) -> PointResult:
    """Encode (scoring the reconstruction with `metrics`), then gate the stream.

    `spec.reference` is the metric reference clip, read only for its first
    `spec.frames` frames. `command` must write `bitstream`; `env` is the
    encoder's environment (default: inherited). `standard` False leaves the
    check to `own_decoder`, or with none to nobody (nceval.gatepolicy
    gate_arguments).
    `rate_log` is the encoder's `--rate-log`, if it writes one: its coded
    sizes tell the gate which frames were coded below the stream size
    (adaptive resolution). The reconstruction, and so every metric, is
    always at the stream size, as a player displays it (nceval.display).
    """
    recon_hashes, recon_sha = FrameHashSink(), Sha256Sink()
    measurement = None
    if metrics:
        # Slots first: an idle metric pipeline waiting for slots would hold
        # memory. GPU slots before CPU slots (nceval.slots).
        with gpu_slots(gpu_slot_need(metrics)), \
                cpu_slots(1 + sum(m.cpu_threads for m in metrics)), \
                MetricSession(spec, metrics) as session:
            frames = encode_streamed(command, spec.fmt, [recon_hashes, recon_sha, *session.sinks],
                                     env=env)
            measurement = session.result(frames)
    else:
        with cpu_slots(1):
            frames = encode_streamed(command, spec.fmt, [recon_hashes, recon_sha], env=env)
    if frames != spec.frames:
        raise ProcessFailed(f"encoder reconstructed {frames} frames, expected {spec.frames}")
    gate = gate_stream(bitstream, codec, spec.fmt, spec.frames, paths,
                       expected_hashes=recon_hashes.digests, own_decoder=own_decoder,
                       standard=standard, serial=serial_gate,
                       coded_sizes=coded_format(rate_log, spec.fmt))
    return PointResult(gate, recon_sha.hexdigest(), measurement if gate.passed else None)


def coded_format(rate_log: Path | None, fmt: YuvFormat) -> SwitchedFormat | None:
    """The coded sizes of a stream that codes frames smaller than `fmt`,
    from its `--rate-log` (`width`, `height` columns of the frames in the
    stream: dropped and held frames leave nothing); `None` when every frame
    has the stream size or there is no log."""
    if rate_log is None or not rate_log.exists():
        return None
    with rate_log.open(newline="") as log:
        rows = [row for row in csv.DictReader(log) if row["type"] not in UNCODED_FRAME_TYPES]
    if not rows or "width" not in rows[0]:
        return None
    sizes = [(int(row["width"]), int(row["height"])) for row in rows]
    if all(size == (fmt.width, fmt.height) for size in sizes):
        return None
    switched = switched_format(sizes)
    return switched if isinstance(switched, SwitchedFormat) else SwitchedFormat(switched, ())
