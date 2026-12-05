"""The benchmark's sealed WINDOWS and SEQUENCES: what a dev clip may never come from (owner,
2026-12-05: "find different non-overlapping periods in larger original clips, or similar clips
instead"; docs/results/sealed-log.md 34).

The rule, by stable ORIGINAL ASSET, not by path:

  - every source is known by its asset ID (`asset_id`): the canonical name of the original
    (the file's stem without resolution, rate, bit-depth or version tokens, lower case, so a
    symlink, a second mount, a downloaded copy or a CTC resolution variant of one original all
    map to one ID), or the reviewed `asset_id` an entry carries for an alternate encode or an
    excerpt whose frame zero moved (KNOWN_VARIANTS lists the ones found so far);
  - a rated AOM-CTC sequence is sealed WHOLE: no window of any variant of it is dev material
    (entry 34 permits unused sequences only);
  - any other sealed cut seals its window of its asset: a dev window [start, end) is refused
    when it comes within GUARD_S of it, measured on the FINAL cut (its frames over its frame
    rate, plus one frame and ROUNDING_S for a rounded output rate);
  - an exact duplicate is refused by hash: an entry whose decoded or source hash equals a sealed
    one's;
  - it fails closed: an entry without a finite, non-negative start, a positive frame count and
    frame rate, or a source file that exists, is refused.

Only the manifests' names, source paths, times and hashes are read here, never a clip, so this
module may name the release-only sets (tools/ci/check_sealed_sets.py). The graded pool's own rule
(nceval.pool: a whole source family of a sealed set stays out) is unchanged.
"""

from __future__ import annotations

import json
import math
import re
from dataclasses import dataclass
from fractions import Fraction
from functools import lru_cache
from pathlib import Path

from . import sourcetime

CLIPSET_DIR = Path(__file__).resolve().parents[1] / "clipset"
#: Every cut whose window is sealed: the three rated datasets' manifests, the earlier held-out
#: draws and the measurement selections they came from.
MANIFESTS = ("heldout_2026-11-23b-bp4.manifest.json", "heldout_2026-11-23b.manifest.json",
             "heldout_2026-11-23.json", "vc1k_2026-11-18-bp4.manifest.json", "vc1k.json",
             "aomctc_bp3.manifest.json", "independent.json", "independent_long.json")
#: The manifest whose sequences are sealed whole (entry 34: only unused sequences are dev
#: material), and the rated "ours" manifest the twins are made from.
RATED_SEQUENCES = "aomctc_bp3.manifest.json"
RATED_OURS = "heldout_2026-11-23b-bp4.manifest.json"
#: The rated VC-1K clips and their selection (its `excluded`: recordings its build dropped):
#: each recording is sealed whole, not by window.
RATED_VC1K = "vc1k_2026-11-18-bp4.manifest.json"
VC1K_SELECTION = "vc1k.json"
#: The least gap between a dev window and a sealed one (s): non-overlapping, one second apart.
GUARD_S = 1.0
#: The gap kept where the source allows it (owner, 2026-12-05).
PREFERRED_GAP_S = 10.0
#: Slack for a rounded output frame rate (build_pool.py stores fps to 3 decimals): an end time
#: may be off by this much over a few hundred frames.
ROUNDING_S = 0.05
#: Name tokens that mark a resolution, rate, bit depth, chroma format or version, not the
#: original: the asset ID is the stem up to the first of them.
_VARIANT_TOKEN = re.compile(r"^(\d+x\d+p?\d*|\d+p\d*|\d+fps|\d+p?\d*fps|\d+bit|420p?|444|sdr|hdr|"
                            r"v\d+|\d{2,3}|\d{4}|\d+p)$", re.IGNORECASE)
#: Reviewed variants that the name rule cannot see (alternate encodes, edits, crops): asset ID
#: -> the original's asset ID.
KNOWN_VARIANTS = {
    # AOM CTC A1 FoodMarket2 and A2 FoodMarket: footage of the same market shoot (Netflix);
    # treated as one asset, conservatively
    "foodmarket2": "foodmarket",
}


#: Raw sequence files (CTC and derf conventions): their names carry size, rate and version
#: tokens, which the asset ID drops.
SEQUENCE_SUFFIXES = (".y4m", ".yuv", ".yuv.zst")


def canonical(name: str, sequence: bool | None = None) -> str:
    """The asset ID of a file or sequence name (module doc). A raw sequence's name (or a bare
    name: a CTC manifest row) drops its first size/rate/bit-depth/version token and what follows;
    any other file keeps its whole stem (Wikimedia titles, dataset IDs carry dates and numbers
    that are part of the name). Spaces, dashes and underscores are one separator."""
    base = Path(name).name
    if sequence is None:
        sequence = base.endswith(SEQUENCE_SUFFIXES) or "." not in base
    for ext in (".yuv.zst", ".y4m", ".yuv", ".mp4", ".webm", ".mkv", ".mov", ".ogv", ".avi",
                ".mpg", ".mpeg", ".m4v", ".ts"):
        if base.lower().endswith(ext):
            base = base[: -len(ext)]
            break
    tokens = []
    for t in re.split(r"[_\- ]+", base):
        if sequence and tokens and _VARIANT_TOKEN.match(t):
            break
        tokens.append(t.lower())
    key = "_".join(t for t in tokens if t)
    return KNOWN_VARIANTS.get(key, key)


def asset_id(entry: dict) -> str | None:
    """An entry's asset: its reviewed `asset_id`, else its source file's canonical name (a CTC
    manifest row without a source: its sequence name)."""
    if entry.get("asset_id"):
        return str(entry["asset_id"])
    if entry.get("origin_asset"):  # an excerpt: its original, with its time offset
        return str(entry["origin_asset"])
    if entry.get("source"):
        # a symlink or a second spelling of the path names the file it resolves to
        source = Path(str(entry["source"]))
        return canonical(str(source.resolve()) if source.exists() else str(source))
    return canonical(entry["name"], sequence=True) if entry.get("name") else None


def fingerprint(path: Path) -> str:
    """The source file's content fingerprint (nceval.sourcetime)."""
    return sourcetime.fingerprint(path)


def frame_rate(value) -> float:
    try:
        return float(Fraction(str(value)))
    except (ValueError, ZeroDivisionError):
        return math.nan


def window_length(clip: dict) -> float:
    """A cut's length in seconds: frames over frame rate, else its `seconds` (NaN: unknown)."""
    if clip.get("frames") and clip.get("fps"):
        return clip["frames"] / frame_rate(clip["fps"])
    return float(clip.get("seconds") or math.nan)


@dataclass(frozen=True)
class Window:
    asset: str
    start: float
    end: float
    manifest: str


@dataclass(frozen=True)
class Sealed:
    windows: dict[str, tuple[Window, ...]]
    sequences: frozenset[str]
    hashes: frozenset[str]
    #: content fingerprint of every sealed source file present here -> its asset ID
    files: dict[str, str]


def manifest_clips(name: str) -> list[dict]:
    data = json.loads((CLIPSET_DIR / name).read_text())
    return [c for c in (data["clips"] if isinstance(data, dict) else data) if isinstance(c, dict)]


@lru_cache(maxsize=1)
def sealed() -> Sealed:
    """The sealed windows by asset, the sealed whole sequences and the sealed hashes."""
    windows: dict[str, list[Window]] = {}
    hashes: set[str] = set()
    for name in MANIFESTS:
        for clip in manifest_clips(name):
            hashes |= {str(clip[k]) for k in ("sha256", "decoded_sha256", "md5") if clip.get(k)}
            asset = asset_id(clip)
            if asset is None:
                continue
            start = float(clip.get("start") or 0.0)
            length = window_length(clip)
            end = start + length if math.isfinite(length) else math.inf
            windows.setdefault(asset, []).append(Window(asset, start, end, name))
    # sealed WHOLE (entry 34: only unused sequences and unused VC-1K clips are dev material):
    # the rated AOM-CTC sequences, the rated VC-1K clips' recordings and the VC-1K recordings
    # the rated selection's build excluded
    whole = {asset_id(c) for c in manifest_clips(RATED_SEQUENCES)}
    whole |= {asset_id(c) for c in manifest_clips(RATED_VC1K)}
    excluded = json.loads((CLIPSET_DIR / VC1K_SELECTION).read_text()).get("excluded", {})
    whole |= {canonical(name.removeprefix("vc1k_") + ".mp4") for name in excluded}
    files = {}
    for name in MANIFESTS:
        for clip in manifest_clips(name):
            if clip.get("source") and Path(clip["source"]).is_file():
                files[fingerprint(Path(clip["source"]).resolve())] = asset_id(clip)
    return Sealed({k: tuple(sorted(v, key=lambda w: w.start)) for k, v in windows.items()},
                  frozenset(whole), frozenset(hashes), files)


def sealed_windows() -> dict[str, tuple[Window, ...]]:
    return sealed().windows


def rated_sequences() -> frozenset[str]:
    """The asset IDs sealed whole: the rated AOM-CTC sequences and VC-1K recordings."""
    return sealed().sequences


def rated_ours_windows() -> list[dict]:
    """The rated "ours" clips' cuts (name, source, start, frames, fps, size, class): what
    eval/clipset/twins_select.py makes twins of. Manifest fields only, never a clip."""
    keys = ("name", "source", "start", "frames", "fps", "width", "height", "content_class",
            "family")
    return [{k: c.get(k) for k in keys} for c in manifest_clips(RATED_OURS)]


def conflicts(source: str, start: float, end: float, guard: float = GUARD_S) -> list[Window]:
    """The sealed windows of `source`'s asset that [start, end) comes within `guard` s of (a
    rated sequence: every window)."""
    asset = canonical(source)
    if asset in rated_sequences():
        return [Window(asset, 0.0, math.inf, RATED_SEQUENCES)]
    return [w for w in sealed_windows().get(asset, ())
            if start < w.end + guard and w.start < end + guard]


def gap(source: str, start: float, end: float) -> float | None:
    """The distance (s) from [start, end) to the nearest sealed window of `source`'s asset
    (None: the asset has none); negative when they overlap."""
    windows = sealed_windows().get(canonical(source), ())
    if not windows:
        return None
    return min(max(w.start - end, start - w.end) for w in windows)


class SealedWindowError(RuntimeError):
    """A dev clip touches a sealed benchmark window or sequence, or cannot be checked."""


#: A build that records its clips' source interval (eval/clipset/build_pool.py BUILD_RECIPE and
#: the CTC conversion); any other entry is a legacy build and needs a certified interval.
LEGACY = "legacy"


def finite(value) -> bool:
    return isinstance(value, (int, float)) and not isinstance(value, bool) and \
        math.isfinite(value)


def interval(entry: dict) -> tuple[set[str], float, float] | str:
    """The original assets and the [first, end) source-time interval (on the original's
    timeline) an entry's frames come from, or why it has none it can be checked by. The ONE
    reading of a clip's source time, used by the seal and by dev-A/dev-B disjointness:

      - a new-recipe build records `source_first` and `source_end` (the builder's source-time
        cut); a legacy build carries the `certified_first` / `certified_end` its set's lock
        certified from the source's frame times (nceval.devsets.freeze); nothing is estimated;
      - an excerpt's times move by its finite `origin_offset` onto its `origin_asset`;
      - the asset is the entry's own ID and, when the file's bytes are a sealed source's, that
        source's."""
    name, source = entry.get("name", "?"), entry.get("source")
    if not source:
        return f"{name}: no source (fail closed)"
    if not Path(source).exists():
        return f"{name}: source {source} does not exist (fail closed)"
    offset = entry.get("origin_offset", 0.0)
    if not finite(offset):
        return f"{name}: origin_offset {offset!r} is not finite"
    legacy = entry.get("recipe", LEGACY) == LEGACY
    first = entry.get("certified_first" if legacy else "source_first")
    end = entry.get("certified_end" if legacy else "source_end")
    if not (finite(first) and finite(end) and 0 <= first < end):
        return (f"{name}: no {'certified' if legacy else 'recorded'} source interval "
                f"({first!r}, {end!r}) (fail closed)")
    assets = {asset_id(entry)}
    same_file = sealed().files.get(fingerprint(Path(source)))
    if same_file:
        assets.add(same_file)
    return assets, first + offset, end + offset


def problems(entry: dict) -> list[str]:
    """Why `entry` (a dev clip) may not be dev material; empty when it may."""
    name = entry.get("name", "?")
    found = interval(entry)
    if isinstance(found, str):
        return [found]
    assets, first, end = found
    out = []
    if assets & rated_sequences():
        out.append(f"{name}: {sorted(assets)} is a rated AOM-CTC sequence or VC-1K recording "
                   f"(sealed whole)")
    for key in ("sha256", "decoded_sha256", "md5", "source_md5"):
        if entry.get(key) and str(entry[key]) in sealed().hashes:
            out.append(f"{name}: its {key} equals a sealed clip's (an exact duplicate)")
    for w in (w for a in assets for w in sealed_windows().get(a, ())):
        if first < w.end + GUARD_S and w.start < end + GUARD_S:
            out.append(f"{name}: {first:.2f}-{end:.2f} s of {sorted(assets)} is within "
                       f"{GUARD_S} s of {w.manifest}'s {w.start:.2f}-{w.end:.2f} s")
    return out


def check(entries: list[dict]) -> None:
    """Refuse the list when any entry has `problems`."""
    bad = [p for e in entries for p in problems(e)]
    if bad:
        raise SealedWindowError("dev clips that are not dev material:\n  " + "\n  ".join(bad))
