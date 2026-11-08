"""Per-frame bitstream statistics: size and picture type of every coded frame.

Read with ffprobe, or AV2 IVF/OBU framing where ffprobe lacks codec support,
from a bitstream that has already passed the conformance gate. Our low-delay streams have no frame reordering, so decode order equals
display order and frame i here is frame i in the metrics.

QP and temporal id are not exposed by ffprobe for these codecs, so they are
recorded as NULL for anchors (our own encoder will report them directly).
"""

from __future__ import annotations

import json
import struct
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
    with bitstream.open('rb') as source:
        header = source.read(32)
        if header[:4] == b'DKIF' and header[8:12] == b'AV02':
            return _av2_frames(source, header)
    cmd = [str(find_tool("ffprobe", paths)), "-v", "error",
           "-show_entries", "frame=pkt_size,pict_type,key_frame", "-of", "json", str(bitstream)]
    proc = subprocess.run(cmd, stdin=subprocess.DEVNULL, capture_output=True, text=True,
                          check=True)
    frames = json.loads(proc.stdout).get("frames", [])
    return [FrameInfo(bytes=int(f["pkt_size"]),
                      frame_type="I" if f.get("key_frame") == 1 else f.get("pict_type", "?"))
            for f in frames]


def _av2_frames(source, header: bytes) -> list[FrameInfo]:
    """Inspect already-gated low-delay AV02 packets without an FFmpeg AV2 decoder.

    Final AVM avm_codec.h defines closed/open-loop key OBUs as 4/5; frame
    groups and show-existing/TIP/switch forms are inter-picture packets here.
    Payload syntax is checked by the independent decoder gate, not this probe.
    """
    if len(header) != 32 or struct.unpack_from('<HH', header, 4) != (0, 32):
        raise ValueError('unsupported AV02 IVF header')
    result = []
    while frame_header := source.read(12):
        if len(frame_header) != 12:
            raise ValueError('truncated AV02 IVF frame header')
        size = struct.unpack_from('<I', frame_header)[0]
        if not 0 < size <= 64 * 1024 * 1024:
            raise ValueError('invalid AV02 IVF packet size')
        packet = source.read(size)
        if len(packet) != size:
            raise ValueError('truncated AV02 IVF packet')
        offset, kinds = 0, set()
        while offset < size:
            length = 0
            for shift in range(0, 35, 7):
                if offset == size:
                    raise ValueError('truncated AV2 OBU length')
                byte = packet[offset]
                offset += 1
                length |= (byte & 127) << shift
                if byte < 128:
                    break
            else:
                raise ValueError('oversized AV2 OBU length')
            if not 0 < length <= size - offset:
                raise ValueError('invalid AV2 OBU extent')
            kinds.add((packet[offset] >> 2) & 31)
            offset += length
        picture_type = ('I' if kinds & {4, 5} else
                        'P' if kinds & {6, 7, 10, 11, 12, 13, 14, 19, 21} else '?')
        result.append(FrameInfo(bytes=size, frame_type=picture_type))
    return result
