"""Per-frame bitstream statistics: size and picture type of every coded frame.

Read with ffprobe from a bitstream that has already passed the conformance
gate. Our low-delay streams have no frame reordering, so decode order equals
display order and frame i here is frame i in the metrics.

QP and temporal id are not exposed by ffprobe for these codecs, so they are
recorded as NULL for anchors (our own encoder will report them directly).
"""

from __future__ import annotations

import json
import subprocess
from dataclasses import dataclass
from pathlib import Path

from .config import Paths, find_tool


@dataclass(frozen=True)
class FrameInfo:
    bytes: int
    frame_type: str  # "I" or "P" (anything else is kept as reported)
    temporal_id: int | None = None
    qp: float | None = None


def probe_frames(bitstream: Path, paths: Paths) -> list[FrameInfo]:
    cmd = [str(find_tool("ffprobe", paths)), "-v", "error",
           "-show_entries", "frame=pkt_size,pict_type,key_frame", "-of", "json", str(bitstream)]
    proc = subprocess.run(cmd, stdin=subprocess.DEVNULL, capture_output=True, text=True,
                          check=True)
    frames = json.loads(proc.stdout).get("frames", [])
    return [FrameInfo(bytes=int(f["pkt_size"]),
                      frame_type="I" if f.get("key_frame") == 1 else f.get("pict_type", "?"))
            for f in frames]
