"""The benchmark's sealed WINDOWS: dev material may come from a benchmark clip's source file,
never from the window the benchmark codes (owner, 2026-12-05: "find different non-overlapping
periods in larger original clips, or similar clips instead"; docs/results/sealed-log.md 34).

The rule: a dev window [start, end) of a source file is refused when it comes within GUARD_S of
any sealed window of the same file (the benchmark's, and every earlier held-out or measurement
cut of it). PREFERRED_GAP_S is the gap the dev-set builders keep where the source is long enough.
Only the manifests' source paths, start times and lengths are read here: never a clip, never a
result, so this module is allowed to name the release-only sets (tools/ci/check_sealed_sets.py).

The graded pool's own rule (nceval.pool: a whole source family of a sealed set stays out) is
unchanged; this module admits the dev sets (nceval.devsets), whose clips are cut from those
families' sources outside the sealed windows.
"""

from __future__ import annotations

import json
from dataclasses import dataclass
from fractions import Fraction
from functools import lru_cache
from pathlib import Path

CLIPSET_DIR = Path(__file__).resolve().parents[1] / "clipset"
#: Every cut whose window is sealed: the three rated datasets' manifests, the earlier held-out
#: draws and the measurement selections they came from.
MANIFESTS = ("heldout_2026-11-23b-bp4.manifest.json", "heldout_2026-11-23b.manifest.json",
             "heldout_2026-11-23.json", "vc1k_2026-11-18-bp4.manifest.json", "vc1k.json",
             "aomctc_bp3.manifest.json", "independent.json", "independent_long.json")
#: The least gap between a dev window and a sealed one (s): non-overlapping, one second apart.
GUARD_S = 1.0
#: The gap kept where the source allows it (owner, 2026-12-05).
PREFERRED_GAP_S = 10.0


@dataclass(frozen=True)
class Window:
    source: str
    start: float
    end: float
    manifest: str


def window_length(clip: dict) -> float:
    """A cut's length in seconds: frames over frame rate, else its `seconds`."""
    if clip.get("frames") and clip.get("fps"):
        return clip["frames"] / float(Fraction(str(clip["fps"])))
    return float(clip.get("seconds") or 0.0)


def source_key(clip: dict) -> str | None:
    """The file a cut came from: its source path, or (a CTC sequence, no local source) its name."""
    return clip.get("source") or (f"ctc:{clip['name']}" if clip.get("name") else None)


#: The rated "ours" set's manifest: its clips' windows are what dev twins stay clear of.
RATED_OURS = "heldout_2026-11-23b-bp4.manifest.json"


def rated_ours_windows() -> list[dict]:
    """The rated "ours" clips' cuts (name, source, start, frames, fps, size, class): what
    eval/clipset/twins_select.py makes twins of. Manifest fields only, never a clip."""
    keys = ("name", "source", "start", "frames", "fps", "width", "height", "content_class",
            "family")
    return [{k: c.get(k) for k in keys}
            for c in json.loads((CLIPSET_DIR / RATED_OURS).read_text())["clips"]]


@lru_cache(maxsize=1)
def sealed_windows() -> dict[str, tuple[Window, ...]]:
    """{source: its sealed windows}, from MANIFESTS (every one must exist)."""
    by_source: dict[str, list[Window]] = {}
    for name in MANIFESTS:
        data = json.loads((CLIPSET_DIR / name).read_text())
        for clip in data["clips"] if isinstance(data, dict) else data:
            key = source_key(clip)
            if key is None:
                continue
            start = float(clip.get("start") or 0.0)
            by_source.setdefault(key, []).append(
                Window(key, start, start + window_length(clip), name))
    return {k: tuple(sorted(v, key=lambda w: w.start)) for k, v in by_source.items()}


def conflicts(source: str, start: float, end: float, guard: float = GUARD_S) -> list[Window]:
    """The sealed windows of `source` that [start, end) comes within `guard` seconds of."""
    return [w for w in sealed_windows().get(source, ())
            if start < w.end + guard and w.start < end + guard]


def gap(source: str, start: float, end: float) -> float | None:
    """The distance (s) from [start, end) to the nearest sealed window of `source` (None: the
    source has none); negative when they overlap."""
    windows = sealed_windows().get(source, ())
    if not windows:
        return None
    return min(max(w.start - end, start - w.end) for w in windows)


class SealedWindowError(RuntimeError):
    """A dev clip's window touches a sealed benchmark window."""


def check(entries: list[dict]) -> None:
    """Refuse any entry whose (`source`, `start`, length) comes within GUARD_S of a sealed
    window. Entries without a source (no file of a sealed set) pass."""
    bad = []
    for e in entries:
        if not e.get("source"):
            continue
        start = float(e.get("start") or 0.0)
        hits = conflicts(e["source"], start, start + window_length(e))
        if hits:
            bad.append(f"{e['name']}: {start:.1f}-{start + window_length(e):.1f} s of "
                       f"{e['source']} is within {GUARD_S} s of {hits[0].manifest}'s "
                       f"{hits[0].start:.1f}-{hits[0].end:.1f} s")
    if bad:
        raise SealedWindowError("dev windows overlapping sealed benchmark windows:\n  " +
                                "\n  ".join(bad))
