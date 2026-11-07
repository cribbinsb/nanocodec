"""Conformance gate: every bitstream must decode bit-exactly with standard decoders.

For each codec two independent decoders are run (CLAUDE.md "Testing"):

    H.264  ffmpeg (libavcodec)  +  JM ldecod (reference)
    HEVC   ffmpeg (libavcodec)  +  HM TAppDecoder (reference)
    AV1    ffmpeg (libdav1d)    +  libaom aomdec (reference)

The reference decoders are strict and catch syntax errors that ffmpeg would
silently conceal; ffmpeg is run with error concealment disabled as well.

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
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from pathlib import Path

from .codecs import Codec
from .config import Paths, find_tool
from .yuv import YuvFormat, first_mismatch, frame_md5s

DECODE_TIMEOUT_SECONDS = 600
# Outer clip workers provide parallelism; auto decoder/filter pools otherwise
# oversubscribe the machine during concurrent conformance checks.
FFMPEG_DECODE_THREADS = 2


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


def check_stream(bitstream: Path, codec: Codec, fmt: YuvFormat, expected_frames: int,
                 out_dir: Path, paths: Paths, recon_yuv: Path | None = None) -> GateResult:
    """Decode `bitstream` with both standard decoders and compare everything.

    On success the first decoder's output is kept in `out_dir` for metrics;
    on failure the outputs are kept for debugging.
    """
    out_dir.mkdir(parents=True, exist_ok=True)
    decoders = DECODERS[codec]
    outputs = {d.name: out_dir / f"{bitstream.stem}.{d.name}.yuv" for d in decoders}

    def decode(decoder: _Decoder) -> tuple[str, list[str]]:
        """Run one decoder; return (error, per-frame MD5s)."""
        error = _run_decoder(decoder, bitstream, outputs[decoder.name], codec, paths)
        if error:
            return error, []
        try:
            return "", frame_md5s(outputs[decoder.name], fmt)
        except ValueError as err:  # output is not a whole number of frames
            return str(err), []

    # The two decoders are independent: run them concurrently.
    with ThreadPoolExecutor(max_workers=len(decoders)) as pool:
        decoded = dict(zip((d.name for d in decoders), pool.map(decode, decoders)))

    md5_by_decoder: dict[str, list[str]] = {}
    for name, (error, md5s) in decoded.items():
        if error:
            return GateResult(False, f"{name}: {error}")
        if len(md5s) != expected_frames:
            return GateResult(False, f"{name}: decoded {len(md5s)} frames, "
                                     f"expected {expected_frames}")
        md5_by_decoder[name] = md5s

    (first_name, first_md5s), (second_name, second_md5s) = md5_by_decoder.items()
    mismatch = first_mismatch(first_md5s, second_md5s)
    if mismatch is not None:
        return GateResult(False, f"{first_name} and {second_name} differ at frame {mismatch}")

    if recon_yuv is not None:
        mismatch = first_mismatch(first_md5s, frame_md5s(recon_yuv, fmt))
        if mismatch is not None:
            return GateResult(False, f"encoder reconstruction differs from decoders "
                                     f"at frame {mismatch}")

    outputs[second_name].unlink()  # identical to the first; save disk
    return GateResult(True, decoded_yuv=outputs[first_name], frame_md5s=first_md5s)


def _run_decoder(decoder: _Decoder, bitstream: Path, out_yuv: Path, codec: Codec,
                 paths: Paths) -> str:
    """Run one decoder; return an error description, or "" on success."""
    cmd = decoder.command(bitstream, out_yuv, codec, paths)
    # Reference decoders write log/trace files into the working directory.
    with tempfile.TemporaryDirectory(prefix="nc-dec-") as cwd:
        try:
            proc = subprocess.run(cmd, cwd=cwd, stdin=subprocess.DEVNULL, capture_output=True, text=True,
                                  timeout=DECODE_TIMEOUT_SECONDS)
        except subprocess.TimeoutExpired:
            return "timed out"
    if proc.returncode != 0:
        tail = (proc.stderr or proc.stdout).strip().splitlines()[-3:]
        return f"exit code {proc.returncode}: {' | '.join(tail)}"
    if not out_yuv.is_file():
        return "produced no output"
    return ""
