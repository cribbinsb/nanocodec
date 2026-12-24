"""One encode of our encoder, streamed, and its conformance gate: the encoder's
reconstruction against every decode.

    encoder --display-recon /dev/fd/N ──► per-frame hash + SHA-256 (+ any caller's sinks)
    standard decoder 1 ─────────► per-frame hash ┐
    standard decoder 2 ─────────► per-frame hash ├─ all equal the recon hashes?
    our decoder (optional) ─────► per-frame hash ┘

The reconstruction is used for conformance identity only (owner, 2026-12-09: one scoring
path): quality is scored from a decode of the stream by tools/bench/score.py, never here. No
video is written: the only file a point leaves is its bitstream. Used by the landing
conformance (tools/ci/landing_conformance.py), the syntax stress test and the new-codec CBR
smoke; `encode_streamed` also feeds decoders' and encoders' frames to hash sinks
(nceval.svc_chart, tools/dev/avx512_identity.py, tools/ci/vvc_temporal_layers.py) and
`run_encoder` runs an encode with no reconstruction at all.
"""

from __future__ import annotations

import csv
import subprocess
from dataclasses import dataclass
from pathlib import Path
from typing import Callable

from . import rate_warnings
from .codecs import Codec
from .config import Paths
from .conformance import GateResult, coded_format_from_layer_md5, gate_stream
from .framestats import UNCODED_FRAME_TYPES, picture_index
from .framepipe import FrameSink, FrameHashSink, PipeOutput, ProcessFailed, ProcessSet, Sha256Sink
from .metrics import StreamSpec
from .slots import cpu_slots
from .display import switched_format
from .yuv import SwitchedFormat, YuvFormat

ENCODE_TIMEOUT_SECONDS = 3600

# Builds the encoder command line given the path its reconstruction goes to.
EncodeCommand = Callable[[str], list[str]]


@dataclass
class PointResult:
    gate: GateResult
    recon_sha256: str


def encode_streamed(command: EncodeCommand, fmt: YuvFormat, sinks: list[FrameSink],
                    env: dict[str, str] | None = None) -> int:
    """Run the encoder with its reconstruction piped into `sinks`; return its frames.

    The caller holds the CPU slots (nceval.slots) for the encoder and sinks.
    """
    output = PipeOutput(fmt, sinks)
    argv = command(output.path)
    with ProcessSet() as processes:
        try:
            process = processes.spawn(argv, "encode",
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
        announce_rate_warnings(argv, processes.stderr_text(process))
    return output.frames


def announce_rate_warnings(argv: list[str], stderr: str) -> None:
    """Print a loud banner when our encoder warned that rate control was
    grossly wrong (nceval.rate_warnings), named by its output stream."""
    label = argv[argv.index("--output") + 1] if "--output" in argv[:-1] else argv[0]
    rate_warnings.announce(label, stderr)


def run_point(command: EncodeCommand, bitstream: Path, codec: Codec, spec: StreamSpec,
              paths: Paths, own_decoder: Path | None = None,
              env: dict[str, str] | None = None, standard: bool = True,
              serial_gate: bool = False, rate_log: Path | None = None,
              layer_md5: Path | None = None, may_lack: int = 0) -> PointResult:
    """Encode, hashing the reconstruction, then gate the stream: every decoder's frames must
    equal it.

    `spec` gives the format and frame count. `command` must write `bitstream`; `env` is the
    encoder's environment (default: inherited). `standard` False leaves the check to
    `own_decoder`. `rate_log` is the encoder's `--rate-log`, if it writes one: its coded
    sizes tell the gate which frames were coded below the stream size (adaptive
    resolution); `layer_md5` the same from `--layer-md5`. The encoder may leave out up to
    `may_lack` of the frames (a simulated loss takes those that need the lost one).
    """
    recon_hashes, recon_sha = FrameHashSink(), Sha256Sink()
    with cpu_slots(1):
        frames = encode_streamed(command, spec.fmt, [recon_hashes, recon_sha], env=env)
    if not spec.frames - may_lack <= frames <= spec.frames:
        raise ProcessFailed(f"encoder reconstructed {frames} frames, expected {spec.frames}")
    # Spatial layers by unit shown: the rate log has them in coding order, in which a
    # frame of delay puts a unit's sizes beside another's picture.
    coded = (coded_format_from_layer_md5(layer_md5, spec.fmt) if layer_md5 is not None
             else coded_format(rate_log, spec.fmt))
    gate = gate_stream(bitstream, codec, spec.fmt, frames, paths,
                       expected_hashes=recon_hashes.digests, own_decoder=own_decoder,
                       standard=standard, serial=serial_gate,
                       coded_sizes=coded)
    return PointResult(gate, recon_sha.hexdigest())


def run_encoder(cmd: list[str], pass_fds: tuple[int, ...], env: dict[str, str] | None,
                on_start: Callable[[], None] = lambda: None) -> None:
    """Run the encoder to completion. `on_start` runs once it is spawned:
    dropping our copy of the pipe it writes, its reader sees EOF when it exits."""
    with ProcessSet() as processes:
        try:
            process = processes.spawn(cmd, "encode", pass_fds=pass_fds, log_stdout=True,
                                      env=env)
        finally:
            on_start()
        try:
            process.wait(ENCODE_TIMEOUT_SECONDS)
        except subprocess.TimeoutExpired:
            raise ProcessFailed("encode timed out") from None
        if process.returncode:
            raise ProcessFailed(f"encode failed ({process.returncode}): "
                                f"{processes.stderr_text(process)[-400:]}")
        announce_rate_warnings(cmd, processes.stderr_text(process))


def coded_format(rate_log: Path | None, fmt: YuvFormat) -> SwitchedFormat | None:
    """The coded sizes of a stream that codes frames smaller than `fmt`,
    from its `--rate-log` (`width`, `height` columns of the frames in the
    stream: dropped and held frames leave nothing); `None` when every frame
    has the stream size or there is no log. In display order, as every decoder and the
    encoder's reconstruction have the pictures; the log is in coding order, which a frame of
    delay makes another."""
    if rate_log is None or not rate_log.exists():
        return None
    with rate_log.open(newline="") as log:
        rows = [row for row in csv.DictReader(log) if row["type"] not in UNCODED_FRAME_TYPES]
    if not rows or "width" not in rows[0]:
        return None
    if "picture_ids" in rows[0]:
        rows.sort(key=picture_index)
    sizes = [(int(row["width"]), int(row["height"])) for row in rows]
    if all(size == (fmt.width, fmt.height) for size in sizes):
        return None
    switched = switched_format(sizes)
    return switched if isinstance(switched, SwitchedFormat) else SwitchedFormat(switched, ())
