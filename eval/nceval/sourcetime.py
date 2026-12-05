"""Source time: the one reading of where a clip's frames sit in its source file, shared by the
clip builder (eval/clipset/build_pool.py), the dev sets' locks (nceval.devsets) and the seal
(nceval.benchwindows). One representation, so a cut, its record and its check cannot disagree
(Astra's reviews of 2026-12-05: a cut limited on retimed output time passed a seal that rebuilt
its end from output time).

Times are on ffmpeg's `-ss` timeline: a frame's presentation time less the file's start time
(ffmpeg adds the start time to a seek position). A file is identified by content, not name.
"""

from __future__ import annotations

import hashlib
import json
import math
import subprocess
from functools import lru_cache
from pathlib import Path

#: Bytes from each end of a file that, with its size, make its content fingerprint.
FINGERPRINT_BYTES = 1 << 20


class SourceTimeError(RuntimeError):
    """A source whose frame times cannot establish what was asked."""


def fingerprint(path: Path) -> str:
    """The file's size and the SHA-256 of its first and last FINGERPRINT_BYTES: a renamed copy
    or a link under another name is the same file. Read once per file version in a process."""
    path = Path(path).resolve()
    st = path.stat()
    return _fingerprint(str(path), st.st_size, st.st_mtime_ns)


@lru_cache(maxsize=4096)
def _fingerprint(path: str, size: int, _mtime_ns: int) -> str:
    h = hashlib.sha256(str(size).encode())
    with open(path, "rb") as f:
        h.update(f.read(FINGERPRINT_BYTES))
        f.seek(max(0, size - FINGERPRINT_BYTES))
        h.update(f.read(FINGERPRINT_BYTES))
    return h.hexdigest()


def frame_times(path: str) -> list[float]:
    """The video frames' times (s) on the `-ss` timeline, sorted, from the packets' own
    presentation times (no container duration, no packet count stands in for them)."""
    out = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries",
                          "packet=pts_time:format=start_time", "-of", "json", str(path)],
                         capture_output=True, text=True, check=True).stdout
    data = json.loads(out)
    origin = float(data.get("format", {}).get("start_time") or 0.0)
    times = sorted(float(p["pts_time"]) - origin for p in data.get("packets", [])
                   if p.get("pts_time") not in (None, "N/A"))
    if not all(math.isfinite(t) for t in times):
        raise SourceTimeError(f"{path}: a frame time is not finite")
    return times


def span(times: list[float]) -> float:
    """The time n frames cover: (last - first) * n / (n - 1)."""
    if len(times) < 2:
        return 0.0
    return (times[-1] - times[0]) * len(times) / (len(times) - 1)


def window(times: list[float], start: float, seconds: float | None) -> list[float]:
    """The frames a source-time cut of [start, start + seconds) keeps (all from start when
    `seconds` is None)."""
    end = math.inf if seconds is None else start + seconds
    return [t for t in times if start - 1e-6 <= t < end - 1e-6]


def display_end(times: list[float], last: float) -> float:
    """Where the frame at `last` stops showing: the next frame's time (its own local spacing,
    not an average's), or one local spacing after the last frame of the file."""
    later = [t for t in times if t > last + 1e-9]
    if later:
        return later[0]
    earlier = [t for t in times if t < last - 1e-9]
    return last + (last - earlier[-1] if earlier else 0.0)


def taken_interval(times: list[float], start: float, frames: int,
                   step: int) -> tuple[float, float, float]:
    """(first, last, end): the source times of the first and last of `frames` frames taken one
    in `step` from `start`, and where the last one's display ends."""
    kept = [t for t in times if t >= start - 1e-6]
    index = (frames - 1) * step
    if frames < 1 or len(kept) <= index:
        raise SourceTimeError(f"{len(kept)} frames from {start} s, not {index + 1}")
    return kept[0], kept[index], display_end(times, kept[index])
