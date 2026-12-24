"""Intra refresh recovers a receiver that lost a frame (landing conformance).

Intra refresh replaces periodic key frames for loss resilience without
feedback: after a lost frame the decoder decodes on from stale references,
and the sweep restores the picture. The landing conformance's `refresh` case
decodes every frame; this check actually loses one. It leaves one coded unit
out of an intra-refresh stream, decodes the rest with every standard decoder
that decodes on past a lost reference, and requires the pictures from two
sweeps after the loss on to be the encoder's reconstruction, bit-exact.

The decoders that decode on (the others stop or wait for a random-access
point, which no intra-refresh stream sends): H.264 JM and FFmpeg, HEVC HM
(FFmpeg's HEVC decoder drops the pictures that name the lost one), VVC
FFmpeg (VVdeC waits for a random-access point unless built to try to
continue), AV1 aomdec and dav1d. A decoder may show other pictures before
the recovery (HM shows one in place of the lost picture), so the pictures
are matched from the end of the stream. The stream must have no key frame
after its first, which a decoder would resume at whatever the sweep did.

Before the 2026-12-11 audit fix, AV1 sweep frames loaded the entropy state
the lost frame had saved (`primary_ref_frame`) and every decoder stopped at
the frame after the loss.
"""

from __future__ import annotations

import hashlib
import re
import subprocess
from dataclasses import dataclass
from pathlib import Path

from .codecs import Codec
from .config import Paths, find_anchor_tool, find_tool
from .svcbase import ivf_frames, write_ivf

#: Bytes of one IVF file header.
IVF_HEADER_BYTES = 32
#: The coded unit left out, counted from 0: inside the second sweep.
LOST_UNIT = 9
#: Sweeps after the loss by which the picture must be restored: the one the
#: loss interrupted and one whole sweep (clean reaches the right edge again).
RECOVERY_SWEEPS = 2
#: A decode of the short case takes well under a second.
DECODE_TIMEOUT_S = 120

_START_CODE = re.compile(b"\x00\x00\x01")


@dataclass(frozen=True)
class LossResult:
    passed: bool
    reason: str = ""


def annexb_units(data: bytes, codec: Codec) -> list[bytes]:
    """The access units of an Annex-B stream of one slice per picture: each
    ends with its picture's one VCL NAL unit (the parameter sets, APS and SEI
    before it belong to it)."""
    starts = [match.start() for match in _START_CODE.finditer(data)]
    # A four-byte start code's leading zero belongs to the NAL unit it starts.
    begins = [s - 1 if s > 0 and data[s - 1] == 0 else s for s in starts]
    units, unit_start = [], 0
    for index, start in enumerate(starts):
        end = begins[index + 1] if index + 1 < len(starts) else len(data)
        header = data[start + 3:start + 5]
        if codec is Codec.H264:
            vcl = header[0] & 0x1F in (1, 5)
        elif codec is Codec.HEVC:
            vcl = (header[0] >> 1) & 0x3F < 32
        else:  # VVC: nal_unit_type in the second header byte, VCL below 12
            vcl = header[1] >> 3 < 12
        if vcl:
            units.append(data[unit_start:end])
            unit_start = end
    return units


def without_unit(stream: Path, codec: Codec, lost: int, out: Path) -> int:
    """Write `stream` without its coded unit `lost` to `out`; the stream's
    unit count."""
    data = stream.read_bytes()
    if codec is Codec.AV1:
        frames = ivf_frames(data)
        write_ivf(out, data[:IVF_HEADER_BYTES], frames[:lost] + frames[lost + 1:])
        return len(frames)
    units = annexb_units(data, codec)
    out.write_bytes(b"".join(units[:lost] + units[lost + 1:]))
    return len(units)


def _decoder_commands(codec: Codec, stream: Path,
                      paths: Paths) -> dict[str, tuple[list[str], Path]]:
    """The decoders that decode on past a lost reference, by name: each
    one's command and the raw pictures it writes."""
    def out(name: str) -> Path:
        return stream.with_suffix(f".{name}.yuv")

    def ffmpeg(demuxer: str) -> tuple[list[str], Path]:
        # No -xerror / explode: a lost reference is an error FFmpeg conceals.
        return ([str(find_anchor_tool("ffmpeg-decode", paths)), "-nostdin", "-v", "error",
                 "-f", demuxer, "-i", str(stream), "-fps_mode", "passthrough",
                 "-f", "rawvideo", "-pix_fmt", "yuv420p", "-y", str(out("ffmpeg"))],
                out("ffmpeg"))
    if codec is Codec.H264:
        return {"ffmpeg": ffmpeg("h264"),
                "jm": ([str(find_tool("ldecod", paths)), "-i", str(stream),
                        "-o", str(out("jm"))], out("jm"))}
    if codec is Codec.HEVC:
        return {"hm": ([str(find_tool("TAppDecoder", paths)), "-b", str(stream),
                        "-o", str(out("hm")), "-d", "8"], out("hm"))}
    if codec is Codec.VVC:
        return {"ffmpeg": ffmpeg("vvc")}
    if codec is Codec.AV1:
        return {"aomdec": ([str(find_tool("aomdec", paths)), "--rawvideo", "--i420",
                            "-o", str(out("aomdec")), str(stream)], out("aomdec")),
                "dav1d": ([str(find_tool("dav1d", paths)), "-q", "--muxer", "yuv",
                           "-i", str(stream), "-o", str(out("dav1d"))], out("dav1d"))}
    raise ValueError(f"{codec.value} has no intra refresh")


def _frame_hashes(path: Path, frame_bytes: int) -> list[str]:
    data = path.read_bytes() if path.exists() else b""
    return [hashlib.md5(data[i:i + frame_bytes]).hexdigest()
            for i in range(0, len(data) - frame_bytes + 1, frame_bytes)]


def check_recovery(codec: Codec, stream: Path, coded: tuple[Path, list[str]],
                   frame_bytes: int, period: int, paths: Paths, work: Path,
                   longest_step: int = 1) -> LossResult:
    """Lose coded unit LOST_UNIT of the intra-refresh `stream` (sweeps of
    `period` frames) whose every coded picture `recon` holds, and require
    each decoding of the rest to end with the reconstruction's pictures from
    RECOVERY_SWEEPS sweeps after the loss. `coded` is `recon` and the rate
    log's `type` of each coded unit, which must show no key after the first:
    a decoder that resumes at a key would credit it with the sweep's
    recovery. A sweep moves on base-layer pictures alone, up to `longest_step`
    pictures apart, so it may end that much later."""
    recon, frame_types = coded
    cut = work / f"{stream.stem}.lost{stream.suffix}"
    units = without_unit(stream, codec, LOST_UNIT, cut)
    # One type per coded unit (every input coded), the first key and no
    # other: a truncated log must not hide a key.
    if frame_types != ["Key"] + ["Inter"] * (units - 1):
        cut.unlink(missing_ok=True)
        return LossResult(False, f"frame types {frame_types} for {units} coded units: not one "
                                 "key followed by inter frames, so a recovery would not be "
                                 "the sweep's")
    expected = _frame_hashes(recon, frame_bytes)
    if len(expected) != units:
        return LossResult(False, f"{units} coded units, {len(expected)} reconstructed pictures")
    recovered = expected[LOST_UNIT + 1 + RECOVERY_SWEEPS * (period + longest_step - 1):]
    if not recovered:
        return LossResult(False, "the stream ends before the recovery")
    try:
        for name, (command, out) in _decoder_commands(codec, cut, paths).items():
            # In `work`: JM writes its logs to the working directory.
            subprocess.run(command, stdin=subprocess.DEVNULL, capture_output=True,
                           check=False, timeout=DECODE_TIMEOUT_S, cwd=work)
            decoded = _frame_hashes(out, frame_bytes)
            out.unlink(missing_ok=True)
            matched = 0
            while (matched < min(len(decoded), len(recovered))
                   and decoded[-1 - matched] == recovered[-1 - matched]):
                matched += 1
            if matched < len(recovered):
                return LossResult(False, f"{name}: after losing unit {LOST_UNIT}, only the last "
                                         f"{matched} of the {len(recovered)} pictures from "
                                         f"{RECOVERY_SWEEPS} sweeps on are the reconstruction "
                                         f"({len(decoded)} decoded)")
    finally:
        cut.unlink(missing_ok=True)
    return LossResult(True)
