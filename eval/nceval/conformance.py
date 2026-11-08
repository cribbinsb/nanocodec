"""Conformance gate: every bitstream must decode bit-exactly with standard decoders.

For each codec two independent decoders are run (CLAUDE.md "Testing"):

    H.264  ffmpeg (libavcodec)  +  JM ldecod (reference)
    HEVC   ffmpeg (libavcodec)  +  HM TAppDecoder (reference)
    AV1    ffmpeg (libdav1d)    +  libaom aomdec (reference)

The reference decoders are strict and catch syntax errors that ffmpeg would
silently conceal; ffmpeg is run with error concealment disabled as well.

Decoders write into pipes (/dev/fd/N) that are hashed frame by frame, so a
check writes no decoded video at all.

A stream passes only if:
  - both decoders exit cleanly,
  - both produce the expected number of frames,
  - their per-frame MD5s are identical,
  - and, when the encoder gave us its reconstruction, it matches too.

Nothing downstream (metrics, BD-rate, speed tables) may use a stream that
did not pass.
"""

from __future__ import annotations

import subprocess
import tempfile
from dataclasses import dataclass, field
from pathlib import Path

from .codecs import Codec
from .config import Paths, find_tool
from .slots import cpu_slots
from .framepipe import FileSink, FrameSink, FrameStreamError, Md5Sink, PipeOutput, ProcessSet
from .yuv import YuvFormat, first_mismatch, frame_md5s

DECODE_TIMEOUT_SECONDS = 600
# One decode thread: writing into a pipe, ffmpeg decodes a 720p 150-frame
# point in ~0.35 CPU-s, and the shared slot limiter (nceval.slots) provides
# the parallelism. Thread count never changes the decoded pixels.
FFMPEG_DECODE_THREADS = 1


@dataclass
class GateResult:
    passed: bool
    reason: str = ""
    decoded_yuv: Path | None = None  # a verified decode, for metrics
    frame_md5s: list[str] = field(default_factory=list)


@dataclass(frozen=True)
class _Decoder:
    name: str

    def command(self, bitstream: Path, out_yuv: Path, codec: Codec, paths: Paths) -> list[str]:
        raise NotImplementedError


class _Ffmpeg(_Decoder):
    def command(self, bitstream, out_yuv, codec, paths):
        demuxer = {Codec.H264: "h264", Codec.HEVC: "hevc", Codec.AV1: "ivf"}[codec]
        decoder = ["-c:v", "libdav1d"] if codec is Codec.AV1 else []
        return [str(find_tool("ffmpeg", paths)), "-nostdin", "-v", "error", "-xerror",
                "-err_detect", "explode", "-filter_threads", "1",
                "-threads", str(FFMPEG_DECODE_THREADS), "-f", demuxer, *decoder, "-i", str(bitstream),
                "-fps_mode", "passthrough", "-threads", "1", "-f", "rawvideo", "-pix_fmt", "yuv420p",
                "-y", str(out_yuv)]


class _Jm(_Decoder):
    def command(self, bitstream, out_yuv, codec, paths):
        return [str(find_tool("ldecod", paths)), "-i", str(bitstream), "-o", str(out_yuv)]


class _Hm(_Decoder):
    def command(self, bitstream, out_yuv, codec, paths):
        return [str(find_tool("TAppDecoder", paths)), "-b", str(bitstream),
                "-o", str(out_yuv), "-d", "8"]


class _Aomdec(_Decoder):
    def command(self, bitstream, out_yuv, codec, paths):
        return [str(find_tool("aomdec", paths)), "--rawvideo", "--i420",
                "-o", str(out_yuv), str(bitstream)]


DECODERS: dict[Codec, tuple[_Decoder, _Decoder]] = {
    Codec.H264: (_Ffmpeg("ffmpeg"), _Jm("jm")),
    Codec.HEVC: (_Ffmpeg("ffmpeg"), _Hm("hm")),
    Codec.AV1: (_Ffmpeg("ffmpeg-dav1d"), _Aomdec("aomdec")),
}


OWN_DECODER_NAME = "nanocodec"


def gate_stream(bitstream: Path, codec: Codec, fmt: YuvFormat, expected_frames: int,
                paths: Paths, *, expected_md5s: list[str] | None = None,
                own_decoder: Path | None = None,
                extra_sinks: list[FrameSink] = (), extra_threads: int = 0,
                hold_slots: bool = True) -> GateResult:
    """Decode `bitstream` with both standard decoders and compare everything.

    Every decoder writes into a pipe that is hashed frame by frame; no
    decoded YUV is written. `expected_md5s` are the encoder reconstruction's
    per-frame MD5s; `own_decoder` adds our native decoder to the comparison.
    `extra_sinks` (e.g. a MetricSession's) also receive the first standard
    decoder's frames; they must be discarded if the gate fails. The check
    holds one CPU slot per decoder plus `extra_threads` (the sinks' weight);
    `hold_slots=False` when the caller already holds them (it must acquire
    them before starting the sinks' processes).
    """
    decoders: list[tuple[str, object, list[FrameSink]]] = []
    hashes: dict[str, Md5Sink] = {}
    for index, decoder in enumerate(DECODERS[codec]):
        hashes[decoder.name] = Md5Sink()
        sinks = [hashes[decoder.name], *(extra_sinks if index == 0 else ())]
        decoders.append((decoder.name, decoder, sinks))
    if own_decoder is not None:
        hashes[OWN_DECODER_NAME] = Md5Sink()
        decoders.append((OWN_DECODER_NAME, own_decoder, [hashes[OWN_DECODER_NAME]]))

    errors = _run_decoders(bitstream, codec, fmt, paths, decoders,
                           len(decoders) + extra_threads if hold_slots else 0)
    for name, md5s in ((n, h.digests) for n, h in hashes.items()):
        if errors.get(name):
            return GateResult(False, f"{name}: {errors[name]}")
        if len(md5s) != expected_frames:
            return GateResult(False, f"{name}: decoded {len(md5s)} frames, "
                                     f"expected {expected_frames}")
    (first_name, first), *others = hashes.items()
    for name, sink in others:
        mismatch = first_mismatch(first.digests, sink.digests)
        if mismatch is not None:
            return GateResult(False, f"{first_name} and {name} differ at frame {mismatch}")
    if expected_md5s is not None:
        mismatch = first_mismatch(first.digests, expected_md5s)
        if mismatch is not None:
            return GateResult(False, f"encoder reconstruction differs from decoders "
                                     f"at frame {mismatch}")
    return GateResult(True, frame_md5s=first.digests)


def _run_decoders(bitstream: Path, codec: Codec, fmt: YuvFormat, paths: Paths,
                  decoders: list[tuple[str, object, list[FrameSink]]],
                  slots: int) -> dict[str, str]:
    """Run all decoders concurrently, each into its own hashed pipe.

    Holds `slots` CPU slots. Returns an error description per failing decoder. A decoder is either a
    standard `_Decoder` or the path of our own binary.
    """
    errors: dict[str, str] = {}
    # Reference decoders write log/trace files into the working directory.
    with (cpu_slots(slots), tempfile.TemporaryDirectory(prefix="nc-dec-") as cwd,
          ProcessSet() as processes):
        running = []
        for name, decoder, sinks in decoders:
            output = PipeOutput(fmt, sinks)
            out_path = Path(output.path)
            cmd = (decoder.command(bitstream, out_path, codec, paths)
                   if isinstance(decoder, _Decoder) else
                   [str(decoder), "decode", "--codec", codec.value,
                    "--input", str(bitstream), "--output", str(out_path)])
            try:
                process = processes.spawn(cmd, name, pass_fds=output.pass_fds,
                                          log_stdout=True, cwd=Path(cwd))
            except BaseException:
                output.close_unstarted()
                raise
            running.append((name, process, output.start()))
        for name, process, output in running:
            try:
                process.wait(DECODE_TIMEOUT_SECONDS)
            except subprocess.TimeoutExpired:
                process.kill()
                errors[name] = "timed out"
            try:
                output.join(DECODE_TIMEOUT_SECONDS)
            except (ValueError, FrameStreamError) as err:  # not whole frames
                errors.setdefault(name, str(err))
            if process.returncode not in (0, None) and name not in errors:
                tail = processes.stderr_text(process).strip().splitlines()[-3:]
                errors[name] = f"exit code {process.returncode}: {' | '.join(tail)}"
    return errors


def decode_to_file(decoder: _Decoder, bitstream: Path, out_yuv: Path, codec: Codec,
                   fmt: YuvFormat, paths: Paths) -> str:
    """Decode with one standard decoder into a YUV file; return an error or "".

    Only for tools that score retained streams from files (nceval.tune_rescore).
    """
    with out_yuv.open("wb") as output:
        errors = _run_decoders(bitstream, codec, fmt, paths,
                               [(decoder.name, decoder, [FileSink(output)])], 1)
    return errors.get(decoder.name, "")


def check_stream(bitstream: Path, codec: Codec, fmt: YuvFormat, expected_frames: int,
                 out_dir: Path, paths: Paths, recon_yuv: Path | None = None) -> GateResult:
    """File-based gate for callers that still need a decoded YUV (nceval.cbr).

    Same checks as `gate_stream`; on success the first decoder's output is
    also written to `out_dir` as `decoded_yuv`. New code should stream.
    """
    out_dir.mkdir(parents=True, exist_ok=True)
    decoded = out_dir / f"{bitstream.stem}.{DECODERS[codec][0].name}.yuv"
    expected = frame_md5s(recon_yuv, fmt) if recon_yuv is not None else None
    with decoded.open("wb") as output:
        gate = gate_stream(bitstream, codec, fmt, expected_frames, paths,
                           expected_md5s=expected, extra_sinks=[FileSink(output)])
    if not gate.passed:
        decoded.unlink(missing_ok=True)
        return gate
    gate.decoded_yuv = decoded
    return gate
