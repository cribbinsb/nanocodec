"""Hold-inert clips: windows where our encoder's frame hold can never fire, at any rate.

Why (owner, 2026-11-25): a benchmark-condition change that only switches frame hold
(`hold.enable`, `hold.code_skip`) must cost nothing on clips where hold cannot act, not even
an encode. This module proves, from a clip window's source frames alone, that no frame of it
can be held; nceval.cbr then treats the hold flags as no-ops for that window's points.

The proof follows crates/nc-encoder/src/hold.rs (`FrameHold::repeats`) and is deliberately
MORE permissive than the encoder, so "inert" is never wrong:
  - hold compares the next frame with its reference picture (the analyzer's reference slot,
    a source picture) per 8x8 luma block of the pre-analysis (crates/nc-analysis
    preanalysis.rs: edge blocks over replicated border samples);
  - against a referenced frame a frame holds only if EVERY block's SAD is at most
    min(change x step, max_mean_abs x 64) <= max_mean_abs x 64 (64 at the default 1.0),
    whatever the quantizer; with pre-analysis on even rows the SAD is the even rows' SAD
    times EVEN_ROW_SAD_SCALE (2);
  - against another reference only an exact repeat holds: every block's (sum, sum of
    squared deviations) equal (on all rows, or on the even rows);
  - the reference is at most MAX_REFERENCE_DISTANCE input frames back (3 temporal layers:
    a 4-frame mini-GOP; twice that as margin), and after a hold the last coded frame is
    further back, but a hold needs a first one, which needs a pair within the bound.
Here a frame "could hold" if, against ANY of the MAX_REFERENCE_DISTANCE frames before it,
every block passes the SAD bound (full rows, or even rows x 2) or the exact-moments test. A
window with no such frame is inert. Recurrence and the coarser-key rule only make hold
rarer, so they are ignored (permissive).

Not covered (never treated as inert): codecs whose encoder may code reduced-size pictures
(`resolution.adaptive`: AV1), since the analysis then sees downscaled frames whose SADs the
full-size frames do not bound.
"""

from __future__ import annotations

import functools
import hashlib
import json
from pathlib import Path

import numpy as np

from .cachefile import read_json, write_atomic
from .clipframes import ClipFrames
from .clips import Clip

BLOCK = 8
#: hold.max_mean_abs's default (crates/nc-encoder/src/params.rs HoldParams).
MAX_MEAN_ABS = 1.0
SAD_LIMIT = MAX_MEAN_ABS * BLOCK * BLOCK
EVEN_ROW_SAD_SCALE = 2
MAX_REFERENCE_DISTANCE = 8
#: Codecs whose encoder may code reduced-size pictures (resolution.adaptive).
ADAPTIVE_RESOLUTION_CODECS = frozenset({"av1"})
#: Bump when the proof changes: cached verdicts of another revision are recomputed.
REVISION = 1


def _luma_blocks(frame: np.ndarray) -> np.ndarray:
    """The luma plane padded to whole 8x8 blocks by edge replication, as (rows, cols, 8, 8)."""
    h, w = frame.shape
    padded = np.pad(frame, ((0, (-h) % BLOCK), (0, (-w) % BLOCK)), mode="edge").astype(np.int16)
    rows, cols = padded.shape[0] // BLOCK, padded.shape[1] // BLOCK
    return padded.reshape(rows, BLOCK, cols, BLOCK).swapaxes(1, 2)


class _Frame:
    """A frame's blocks and their moments (all rows, and even rows), computed once."""

    def __init__(self, luma: np.ndarray):
        self.blocks = _luma_blocks(luma)
        wide = self.blocks.astype(np.int64)
        even = wide[:, :, ::2, :]
        self.moments = (wide.sum(axis=(2, 3)), (wide ** 2).sum(axis=(2, 3)))
        self.even_moments = (even.sum(axis=(2, 3)), (even ** 2).sum(axis=(2, 3)))


def _could_hold(cur: _Frame, ref: _Frame) -> bool:
    diff = np.abs(cur.blocks - ref.blocks)
    full = diff.sum(axis=(2, 3), dtype=np.int32)
    even = diff[:, :, ::2, :].sum(axis=(2, 3), dtype=np.int32) * EVEN_ROW_SAD_SCALE
    failing = np.minimum(full, even) > SAD_LIMIT
    if not failing.any():
        return True
    # the exact-repeat test (against an unreferenced last frame) for the blocks the SAD
    # bound fails: equal (sum, sum of squares) on all rows, or on the even rows
    same = ((cur.moments[0] == ref.moments[0]) & (cur.moments[1] == ref.moments[1])) | \
        ((cur.even_moments[0] == ref.even_moments[0]) & (cur.even_moments[1] == ref.even_moments[1]))
    return bool(same[failing].all())


def window_is_inert(lumas: list[np.ndarray]) -> bool:
    frames = [_Frame(y) for y in lumas]
    for i in range(1, len(frames)):
        for d in range(1, min(MAX_REFERENCE_DISTANCE, i) + 1):
            if _could_hold(frames[i], frames[i - d]):
                return False
    return True


def _read_lumas(clip: Clip, frames: int, scratch: Path) -> list[np.ndarray]:
    size = clip.width * clip.height
    out = []
    with ClipFrames(clip, frames, scratch) as source, open(source.reader(), "rb") as f:
        for _ in range(frames):
            data = f.read(size * 3 // 2)
            if len(data) < size * 3 // 2:
                break
            out.append(np.frombuffer(data[:size], dtype=np.uint8).reshape(clip.height, clip.width))
    return out


def is_inert(clip: Clip, frames: int, codec: str, work: Path) -> bool:
    """Whether frame hold can never fire on this window (cached per window, on disk and in
    this process)."""
    if codec in ADAPTIVE_RESOLUTION_CODECS:
        return False
    key = hashlib.sha256(json.dumps([clip.name, str(clip.yuv), clip.yuv.stat().st_size,
                                     clip.start_frame, frames, REVISION]).encode()).hexdigest()[:20]
    return _inert_window(key, clip, frames, work)


@functools.lru_cache(maxsize=None)
def _inert_window(key: str, clip: Clip, frames: int, work: Path) -> bool:
    path = work / "hold-inert" / f"{key}.json"
    cached = read_json(path)
    if cached is not None:
        return bool(cached["inert"])
    try:
        lumas = _read_lumas(clip, frames, work / "frames")
    except (OSError, RuntimeError):  # frames we cannot read prove nothing: not inert
        return False
    if len(lumas) < frames:
        return False
    inert = window_is_inert(lumas)
    path.parent.mkdir(parents=True, exist_ok=True)
    write_atomic(path, json.dumps({"clip": clip.name, "frames": frames, "inert": inert,
                                   "revision": REVISION}))
    return inert


def canonical_hold(flags: list[str]) -> list[str]:
    """`flags` with every `--param hold.*` pair replaced by one `--param hold.enable=0`
    where the first stood: for an inert window, any hold setting codes what hold off codes."""
    out, replaced, i = [], False, 0
    while i < len(flags):
        if flags[i] == "--param" and i + 1 < len(flags) and flags[i + 1].startswith("hold."):
            if not replaced:
                out += ["--param", "hold.enable=0"]
                replaced = True
            i += 2
            continue
        out.append(flags[i])
        i += 1
    return out
