"""Scoring a stored stream with the decode on the GPU (docs/handoff/vmafx-gpu.md "GPU decode").

A VMAFx build with `--distorted-codec` (serve8 and later) takes the distorted input as a
bitstream, decodes it with NVDEC into device memory and scores it there: no CPU decode, no
decoded file, no host copy of the distorted pictures. The reference stays a raw file, and a
scoring server keeps its pictures on the device across runs.

This module only builds the arguments; the decoder choice that calls it is score.py's.
  - H.264 and HEVC (Annex B), AV1 and VP9 (IVF) take this path; VVC and AV2 (no NVDEC
    decoder) take the CPU decode as before (`nvdec_codec` is None for them).
  - A stream NVDEC cannot take (not 8-bit 4:2:0, a frame size that changes, a decode error)
    ends the run with UNSUPPORTED_STATUS: the caller decodes that stream on the CPU instead.
  - Held frames: `write_slots` writes each decoded picture's display slot (score.py's
    `drop_slots`); the scorer shows the previous picture in every slot without one, as
    score.py's `fill_dropped` does on the host.
  - DISABLE_ENV=0 turns the path off (every stream decoded on the CPU).
"""

from __future__ import annotations

import functools
import os
import subprocess
from pathlib import Path

from .codecs import Codec

#: "0": decode every stream on the CPU, as before the GPU decode.
DISABLE_ENV = "NC_SCORE_GPU_DECODE"
#: The scorer's exit status for a stream NVDEC cannot take (vmaf_nvdec.h).
UNSUPPORTED_STATUS = 89
#: The codecs NVDEC decodes, by the scorer's name for them.
NVDEC_CODECS = {Codec.H264: "h264", Codec.HEVC: "hevc", Codec.AV1: "av1", Codec.VP9: "vp9"}
#: The option a build that decodes bitstreams lists in its --help.
_BITSTREAM_OPTION = "--distorted-codec"


def enabled() -> bool:
    """Whether streams of NVDEC_CODECS are decoded on the GPU (DISABLE_ENV)."""
    return os.environ.get(DISABLE_ENV, "1") != "0"


def nvdec_codec(codec: Codec) -> str | None:
    """The scorer's name for `codec`, or None when NVDEC cannot decode it."""
    return NVDEC_CODECS.get(codec)


@functools.lru_cache(maxsize=None)
def tool_decodes_bitstreams(tool: Path) -> bool:
    """Whether the VMAFx build `tool` takes a bitstream as its distorted input."""
    try:
        run = subprocess.run([str(tool), "--help"], stdin=subprocess.DEVNULL,
                             capture_output=True, text=True, timeout=30)
    except (OSError, subprocess.SubprocessError):
        return False
    return _BITSTREAM_OPTION in run.stdout + run.stderr


def write_slots(path: Path, slots: list[int]) -> Path:
    """The display slot of each decoded picture, one per line, for `--distorted-slots`."""
    if not slots or slots[0] != 0 or any(b < a for a, b in zip(slots, slots[1:])):
        raise ValueError("slots must start at 0 and never decrease")
    path.write_text("".join(f"{slot}\n" for slot in slots))
    return path


def distorted_arguments(stream: Path, codec: Codec, slots: Path | None = None) -> list[str]:
    """The scorer's distorted input as `stream`, decoded on the GPU: these replace `-d RAW`
    in a VMAFx command (the reference must be raw 8-bit 4:2:0 frames, `-p 420 -b 8`)."""
    name = nvdec_codec(codec)
    if name is None:
        raise ValueError(f"NVDEC does not decode {codec.value}")
    argv = ["-d", str(stream.absolute()), _BITSTREAM_OPTION, name]
    if slots is not None:
        argv += ["--distorted-slots", str(slots.absolute())]
    return argv
