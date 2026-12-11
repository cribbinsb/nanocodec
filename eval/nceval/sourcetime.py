"""Source time: the one reading of where a clip's frames sit in its source file, shared by the
clip builder (eval/clipset/build_pool.py), the dev sets' locks (nceval.devsets) and the seal
(nceval.benchwindows). One representation, so a cut, its record and its check cannot disagree
(Astra's reviews of 2026-12-05: a cut limited on retimed output time passed a seal that rebuilt
its end from output time).

Times are on ffmpeg's `-ss` timeline: a frame's presentation time less the file's start time
(ffmpeg adds the start time to a seek position). A file is identified by content, not name.

The invariants the dev sets' seal rests on (Astra's reviews 1-5, 2026-12-05), each with one
implementation:
  - ONE interval function for both sides: a clip's source interval is the builder's record
    (source_first, source_end) or `certified_interval` from its source's frame times, for a dev
    clip and for a rated cut alike (nceval.benchwindows.interval and .sealed); nothing is estimated
    from frames / fps; a certificate holds only for the cut it was made from (the digest of its
    manifest row or provenance), the source bytes it was read from (`fingerprint`) and an intact
    check digest (benchwindows.certificate_check), else the source is sealed whole or the clip
    refused (fail closed);
  - ONE identity function: nceval.benchwindows.identities (the file's canonical name, ALWAYS its
    content fingerprint, a reviewed asset_id, and an excerpt's origin_asset on the original's
    timeline); a sealed cut also keeps the fingerprint its certificate recorded, so its
    footage stays sealed under any name after its file moves or is replaced
    (benchwindows.sealed_identities); a dev clip is bound to the bytes and cut (frame rate
    included) it was frozen from (its lock's source_id and cut digest);
  - a fingerprint once sealed is never unsealed by regeneration; only an explicit, logged
    migration can remove it (benchwindows.certify, Astra rounds 7-8): a certificate it cannot
    renew is carried forward; replaced bytes are kept in `prior` and sealed whole; a refresh
    that would drop a certificate (its row renamed or deleted, its manifest renamed or
    dropped, two rows under one key) or swap a row's interval for a changed cut's is refused
    before anything is written unless migrated by --rename / --retire / --recut, each logged
    in the file's `migrations`; and every condition the writer refuses makes the reader fail
    closed too (Astra round 9; test_devsets' symmetry table): the bytes of a certificate no
    current row matches (a rename pending) and every retired fingerprint are sealed whole, and
    a row with a certificate under its key that does not hold for it (a recut pending, recorded
    bounds or not) has its old and current source sealed whole;
  - the clip builder deletes only regular files its previous manifest listed, in the set's own
    directory under a name it publishes, by their own directory entry, never a link's target
    (build_pool.retire);
  - every ffmpeg and ffprobe call on a source names its stream (v:0).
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


def certified_interval(times: list[float], start: float, frames: int | None = None,
                       fps: float | None = None, seconds: float | None = None,
                       step: int = 1) -> tuple[float, float]:
    """(first, end): the source interval a cut from `start` can hold, whichever way its builder
    took it, conservatively (it can only widen what is checked): its first frame at or after
    `start`, to the latest of (a) its `frames` taken one for one (one in `step`), (b) `frames`
    at `fps` of output time from `start`, (c) `seconds` of source time from `start`, each to
    where its last frame's display ends."""
    kept = [t for t in times if t >= start - 1e-6]
    if not kept:
        raise SourceTimeError(f"no frame at or after {start} s")
    ends = []
    if frames:
        index = min((int(frames) - 1) * step, len(kept) - 1)
        ends.append(display_end(times, kept[index]))
    for length in ((frames / fps) if frames and fps else None, seconds):
        if length:
            inside = [t for t in kept if t < start + length - 1e-6]
            ends.append(display_end(times, inside[-1] if inside else kept[0]))
    if not ends:
        raise SourceTimeError("a cut needs frames or seconds")
    return kept[0], max(ends)
