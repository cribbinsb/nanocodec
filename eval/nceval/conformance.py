"""Conformance gate: every bitstream must decode bit-exactly with standard decoders.

For each codec two independent decoders are run (CLAUDE.md "Testing"):

    H.264  ffmpeg (libavcodec)  +  JM ldecod (reference)
    HEVC   ffmpeg (libavcodec)  +  HM TAppDecoder (reference)
    VVC    ffmpeg (native vvc)  +  VVdeC vvdecapp
    AV1    ffmpeg (libdav1d)    +  libaom aomdec (reference)
    VP9    ffmpeg (native vp9)  +  libvpx vpxdec (reference)

The reference decoders are strict and catch syntax errors that ffmpeg would
silently conceal; ffmpeg is run with error concealment disabled as well.

AV1 is decoded without film grain (aomdec --skip-film-grain, ffmpeg's
libdav1d exporting the grain as side data instead of applying it, our
decoder with --film-grain 0), as AOM's common test conditions and Netflix
score it: synthesized grain is noise by design, so it is judged by eye,
and the gate and metrics see the grain-free picture, which must match the
encoder's reconstruction like any other stream.

"ffmpeg" here is always the pinned decode-only build in the anchors prefix
(bin/ffmpeg-decode, tools/anchors/versions.env), never one on $PATH: a conda
FFmpeg 7.1.1 first on PATH once mis-decoded VVC ALF streams (ticket 11325),
so the VVC gate also refuses any FFmpeg older than 8.0.

Decoders write into pipes (/dev/fd/N) that are hashed frame by frame, so a
check writes no decoded video at all.

A stream passes only if:
  - both decoders exit cleanly,
  - both produce the expected number of frames,
  - their per-frame hashes (yuv.FRAME_HASH) are identical,
  - and, when the encoder gave us its reconstruction, it matches too.

Our encoder codes no frame for an input frame that would not change the
picture (frame hold) or that rate control drops, and a decoder shows the
previous picture again there. Its reconstruction is therefore the picture
shown at every input frame (`--display-recon`): the decoders' frames must be
those pictures with the repeats of uncoded frames left out
(`framepipe.shown_frames`), and metrics from a decoder see the repeats
filled back in (`framepipe.HeldFrameSink`).

Nothing downstream (metrics, BD-rate, speed tables) may use a stream that
did not pass.
"""

from __future__ import annotations

import re
import subprocess
import sys
import tempfile
from dataclasses import dataclass, field
from functools import lru_cache
from pathlib import Path

from . import dav2d_crop, jm_split
from .codecs import Codec
from .config import Paths, find_anchor_tool, find_tool
from .slots import cpu_slots
from .gatepolicy import GateLevel, VerifiedStreams, file_sha256
from .display import DisplaySink
from .framepipe import (FileSink, FrameSink, FrameStreamError, FrameHashSink, HeldFrameSink,
                        PipeOutput, ProcessSet, shown_frames)
from .yuv import FRAME_HASH, SwitchedFormat, YuvFormat, first_mismatch, frame_hashes

DECODE_TIMEOUT_SECONDS = 600
# One decode thread: writing into a pipe, ffmpeg decodes a 720p 150-frame
# point in ~0.35 CPU-s, and the shared slot limiter (nceval.slots) provides
# the parallelism. Thread count never changes the decoded pixels.
FFMPEG_DECODE_THREADS = 1
# FFmpeg before 8.0 reads uninitialised CC-ALF indexes whenever VVC ALF is on
# (ticket 11325, fixed in f80af3657f, first released in n8.0), so it can
# mis-decode our ALF streams at random (docs/handoff/vvc.md).
VVC_MIN_FFMPEG_VERSION = (8, 0)
# "ffmpeg version n8.0.1" (a tag build), "ffmpeg version 8.0.1-3ubuntu2" (a
# distribution). A git snapshot ("N-12345-g...") has no comparable version.
_FFMPEG_VERSION = re.compile(r"^ffmpeg version n?(\d+)\.(\d+)")


@dataclass
class GateResult:
    passed: bool
    reason: str = ""
    decoded_yuv: Path | None = None  # a verified decode, for metrics
    frame_hashes: list[str] = field(default_factory=list)
    level: str = ""  # GateLevel of a passed gate (nceval.gatepolicy)
    #: Per input frame, whether a frame was coded for it (None: every one,
    #: or no reconstruction to tell): nceval.framestats.with_held_frames.
    coded: list[bool] | None = None


@dataclass(frozen=True)
class _Decoder:
    name: str

    tool = ""  # the executable, located with find_tool

    def binary(self, paths: Paths) -> Path:
        return find_tool(self.tool, paths)

    def command(self, bitstream: Path, out_yuv: Path, codec: Codec, paths: Paths) -> list[str]:
        raise NotImplementedError


@dataclass(frozen=True)
class _Ffmpeg(_Decoder):
    min_version: tuple[int, int] = (0, 0)  # refuse an older FFmpeg for this gate

    tool = "ffmpeg-decode"

    def binary(self, paths: Paths) -> Path:
        # The pinned build (build_anchors.sh ffmpeg), never one on $PATH.
        binary = find_anchor_tool(self.tool, paths)
        if self.min_version > (0, 0):
            require_ffmpeg_version(binary, self.min_version)
        return binary

    def command(self, bitstream, out_yuv, codec, paths):
        demuxer = {Codec.H264: "h264", Codec.HEVC: "hevc", Codec.VVC: "vvc", Codec.AV1: "ivf", Codec.VP9: "ivf"}[codec]
        # libdav1d applies film grain unless it is exported as side data.
        decoder = ({Codec.AV1: ["-export_side_data", "film_grain", "-c:v", "libdav1d"],
                    Codec.VVC: ["-c:v", "vvc"],
                    Codec.VP9: ["-c:v", "vp9"]}.get(codec, []))
        return [str(self.binary(paths)), "-nostdin", "-v", "error", "-xerror",
                "-err_detect", "explode", "-filter_threads", "1",
                "-threads", str(FFMPEG_DECODE_THREADS), "-f", demuxer, *decoder, "-i", str(bitstream),
                "-fps_mode", "passthrough", "-threads", "1", "-noautoscale",
                "-f", "rawvideo", "-pix_fmt", "yuv420p",
                "-y", str(out_yuv)]


class _Jm(_Decoder):
    tool = "ldecod"

    def command(self, bitstream, out_yuv, codec, paths):
        # A stream that changes picture size is decoded per coded video
        # sequence (nceval.jm_split: the pinned JM cannot switch sizes).
        if jm_split.distinct_sps_count(Path(bitstream).read_bytes()) > 1:
            return [sys.executable, "-I", jm_split.__file__, str(self.binary(paths)),
                    str(bitstream), str(out_yuv)]
        return [str(self.binary(paths)), "-i", str(bitstream), "-o", str(out_yuv)]


class _Hm(_Decoder):
    tool = "TAppDecoder"

    def command(self, bitstream, out_yuv, codec, paths):
        return [str(self.binary(paths)), "-b", str(bitstream),
                "-o", str(out_yuv), "-d", "8"]


class _Vvdec(_Decoder):
    tool = "vvdecapp"

    def binary(self, paths: Paths) -> Path:
        # The pinned VVdeC build (build_anchors.sh vvdec), never one on $PATH.
        return find_anchor_tool(self.tool, paths)

    def command(self, bitstream, out_yuv, codec, paths):
        return [str(self.binary(paths)), "-v", "0", "-t", "1",
                "-b", str(bitstream), "-o", str(out_yuv)]


class _Aomdec(_Decoder):
    tool = "aomdec"

    def command(self, bitstream, out_yuv, codec, paths):
        return [str(self.binary(paths)), "--rawvideo", "--i420", "--skip-film-grain",
                "-o", str(out_yuv), str(bitstream)]


class _Vpxdec(_Decoder):
    tool = "vpxdec"

    def command(self, bitstream, out_yuv, codec, paths):
        return [str(self.binary(paths)), "--codec=vp9", "--rawvideo", "--i420",
                "--threads=1", "-o", str(out_yuv), str(bitstream)]


class _Avmdec(_Decoder):
    tool = "avmdec"

    def command(self, bitstream, out_yuv, codec, paths):
        return [str(self.binary(paths)), "--rawvideo", "--i420", "--threads=1",
                "-o", str(out_yuv), str(bitstream)]


class _Dav2d(_Decoder):
    tool = "dav2d"

    def command(self, bitstream, out_yuv, codec, paths):
        # dav2d outputs the coded frame, not the conformance window
        # (nceval.dav2d_crop crops it to the visible size).
        if dav2d_crop.needs_crop(Path(bitstream)):
            return [sys.executable, "-I", dav2d_crop.__file__, str(self.binary(paths)),
                    str(bitstream), str(out_yuv)]
        return dav2d_crop.dav2d_command(str(self.binary(paths)), str(bitstream), str(out_yuv))


DECODERS: dict[Codec, tuple[_Decoder, _Decoder]] = {
    Codec.H264: (_Ffmpeg("ffmpeg"), _Jm("jm")),
    Codec.HEVC: (_Ffmpeg("ffmpeg"), _Hm("hm")),
    Codec.VVC: (_Ffmpeg("ffmpeg-native-vvc", VVC_MIN_FFMPEG_VERSION), _Vvdec("vvdec")),
    Codec.AV1: (_Ffmpeg("ffmpeg-dav1d"), _Aomdec("aomdec")),
    Codec.VP9: (_Ffmpeg("ffmpeg-native-vp9"), _Vpxdec("vpxdec")),
    Codec.AV2: (_Avmdec("avmdec"), _Dav2d("dav2d")),
}


OWN_DECODER_NAME = "nanocodec"


def require_ffmpeg_version(binary: Path, minimum: tuple[int, int]) -> None:
    """Raise RuntimeError unless `binary` reports an FFmpeg >= `minimum`."""
    stat = binary.stat()
    version = _ffmpeg_version(binary.resolve(), stat.st_size, stat.st_mtime_ns)
    if version is None or version < minimum:
        found = "an unrecognised version" if version is None else ".".join(map(str, version))
        wanted = ".".join(map(str, minimum))
        raise RuntimeError(
            f"{binary} is FFmpeg {found}; the VVC gate needs FFmpeg >= {wanted} "
            f"(older ones mis-decode VVC ALF, ticket 11325). "
            f"Run tools/anchors/build_anchors.sh ffmpeg.")


@lru_cache(maxsize=16)
def _ffmpeg_version(binary: Path, size: int, mtime_ns: int) -> tuple[int, int] | None:
    """`binary`'s (major, minor), once per build (size and mtime key the cache)."""
    banner = subprocess.run([str(binary), "-hide_banner", "-version"], stdin=subprocess.DEVNULL,
                            capture_output=True, text=True, check=True).stdout
    match = _FFMPEG_VERSION.match(banner)
    return (int(match[1]), int(match[2])) if match else None


def gate_stream(bitstream: Path, codec: Codec, fmt: YuvFormat, expected_frames: int,
                paths: Paths, *, expected_hashes: list[str] | None = None,
                own_decoder: Path | None = None,
                extra_sinks: list[FrameSink] = (), extra_threads: int = 0,
                standard: bool = True, hold_slots: bool = True,
                serial: bool = False,
                coded_sizes: SwitchedFormat | None = None) -> GateResult:
    """Decode `bitstream` and compare every decode's per-frame hashes.

    Every decoder writes into a pipe that is hashed frame by frame; no
    decoded YUV is written. `expected_hashes` are the encoder reconstruction's
    per-frame hashes; `own_decoder` adds our native decoder to the comparison.
    `standard=False` skips the two standard decoders (the sample policy,
    nceval.gatepolicy); with no `own_decoder` either (the off policy) only
    `extra_sinks`' decoder runs, for an anchor's metrics, or, without them,
    nothing is decoded (level `unchecked`). A stream that already
    passed both standard decoders is not decoded by them again: its cached
    hashes take their place (level `cached-verified`).
    `extra_sinks` (e.g. a MetricSession's) receive the frames of the first
    standard decoder, which then always runs; they must be discarded if the
    gate fails. The check holds one CPU slot per decoder plus `extra_threads`.
    `serial=True` checks decoders one at a time, useful for tiny conformance
    packets when only one shared slot is available. All checks still run.
    `hold_slots=False` when the caller already holds them (it must acquire
    them before starting the sinks' processes).
    With `expected_hashes` (one per input frame, the pictures shown), the
    decoders may output fewer frames: held ones (module docstring).

    `coded_sizes` is the size of each decoded frame of a stream that codes
    frames smaller than `fmt`, its stream (render) size (adaptive
    resolution): decoders output frames of these sizes; their coded frames
    must match each other, and each frame scaled to `fmt` by the player
    model (nceval.display) is what is compared with `expected_hashes`, the
    encoder's reconstruction as displayed, cached, and handed to
    `extra_sinks`.
    """
    if not standard and own_decoder is None and not extra_sinks:
        return GateResult(True, level=GateLevel.UNCHECKED.value)
    cache = VerifiedStreams(_decoder_identity(codec, paths))
    stream_sha = file_sha256(bitstream)
    cached = cache.lookup(stream_sha, codec.value, fmt.width, fmt.height, expected_frames,
                          held=expected_hashes is not None)
    run_standard = cached is None and standard
    level = (GateLevel.FULL if run_standard else
             GateLevel.CACHED if cached is not None else
             GateLevel.OWN_DECODER if own_decoder is not None else GateLevel.UNCHECKED)

    if expected_hashes is not None and extra_sinks:
        extra_sinks = [HeldFrameSink(list(extra_sinks), expected_hashes)]
    decoders: list[tuple[str, object, list[FrameSink]]] = []
    hashes: dict[str, FrameHashSink] = {}
    coded_hashes: dict[str, FrameHashSink] = {}

    def sinks_of(name: str, shown: list[FrameSink]) -> list[FrameSink]:
        if coded_sizes is None:
            return shown
        coded_hashes[name] = FrameHashSink()
        return [coded_hashes[name], DisplaySink(coded_sizes, fmt, shown)]

    for index, decoder in enumerate(DECODERS[codec]):
        if run_standard or (index == 0 and extra_sinks):
            hashes[decoder.name] = FrameHashSink()
            sinks = [hashes[decoder.name], *(extra_sinks if index == 0 else ())]
            decoders.append((decoder.name, decoder, sinks_of(decoder.name, sinks)))
    if own_decoder is not None:
        hashes[OWN_DECODER_NAME] = FrameHashSink()
        decoders.append((OWN_DECODER_NAME, own_decoder,
                         sinks_of(OWN_DECODER_NAME, [hashes[OWN_DECODER_NAME]])))
    output_fmt = coded_sizes if coded_sizes is not None else fmt

    errors = {}
    groups = [[decoder] for decoder in decoders] if serial else [decoders]
    for group in groups:
        errors.update(_run_decoders(bitstream, codec, output_fmt, paths, group,
                                   len(group) + extra_threads if hold_slots else 0))
    decoded = {name: sink.digests for name, sink in hashes.items()}
    for name, digests in decoded.items():
        if errors.get(name):
            return GateResult(False, f"{name}: {errors[name]}")
        held_allowed = expected_hashes is not None and len(digests) <= expected_frames
        if len(digests) != expected_frames and not held_allowed:
            return GateResult(False, f"{name}: decoded {len(digests)} frames, "
                                     f"expected {expected_frames}")
    coded_digests = [(name, sink.digests) for name, sink in coded_hashes.items()]
    for (first_name, first), (name, digests) in zip(coded_digests, coded_digests[1:]):
        mismatch = first_mismatch(first, digests)
        if mismatch is not None:
            return GateResult(False, f"{first_name} and {name} differ at frame {mismatch} "
                                     f"(coded size)")
    if cached is not None:
        decoded = {"verified-cache": cached, **decoded}
    (first_name, first), *others = decoded.items()
    for name, digests in others:
        mismatch = first_mismatch(first, digests)
        if mismatch is not None:
            return GateResult(False, f"{first_name} and {name} differ at frame {mismatch}")
    coded = None
    if expected_hashes is not None:
        coded = shown_frames(first, expected_hashes)
        if coded is None:
            mismatch = first_mismatch(first, expected_hashes)
            return GateResult(False, f"encoder reconstruction differs from decoders "
                                     f"at frame {mismatch} ({len(first)} decoded frames, "
                                     f"{len(expected_hashes)} shown)")
    if run_standard:
        cache.store(stream_sha, codec.value, fmt.width, fmt.height, first, expected_frames)
    return GateResult(True, frame_hashes=first, level=level.value, coded=coded)


# Hashes cached before AV1 was decoded grain-free may be of grain-applied
# output (a stream gated without its reconstruction): this mark keeps them
# apart from grain-free hashes.
AV1_GRAIN_FREE_MARK = "grain=off"


def _decoder_identity(codec: Codec, paths: Paths) -> str:
    """The standard decoder binaries' hashes (a new build invalidates the
    cache), the per-frame hash, and for AV1 that they decode grain-free."""
    identity = [f"{decoder.name}={file_sha256(decoder.binary(paths))}"
                for decoder in DECODERS[codec]]
    identity.append(f"frame-hash={FRAME_HASH}")  # records of another hash never match
    if codec is Codec.AV1:
        identity.append(AV1_GRAIN_FREE_MARK)
    return ",".join(identity)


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
                   own_decode_command(decoder, bitstream, out_path, codec))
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


def own_decode_command(binary: Path, bitstream: Path, out_yuv: Path, codec: Codec) -> list[str]:
    """Our decoder's command line; AV1 shows frames grain-free, as the
    standard decoders here do."""
    grain_free = ["--film-grain", "0"] if codec is Codec.AV1 else []
    return [str(binary), "decode", "--codec", codec.value,
            "--input", str(bitstream), "--output", str(out_yuv), *grain_free]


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
    expected = frame_hashes(recon_yuv, fmt) if recon_yuv is not None else None
    with decoded.open("wb") as output:
        gate = gate_stream(bitstream, codec, fmt, expected_frames, paths,
                           expected_hashes=expected, extra_sinks=[FileSink(output)])
    if not gate.passed:
        decoded.unlink(missing_ok=True)
        return gate
    gate.decoded_yuv = decoded
    return gate
