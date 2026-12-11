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
  - it fails closed: an entry without a recorded or certified source interval, or whose source
    is not a file or not the bytes it was cut from (`source_id`), is refused; a sealed cut whose
    certificate is not for its exact manifest row (`cut_digest`), its source's bytes and an
    intact check digest is sealed whole.

Only the manifests' names, source paths, times and hashes are read here, never a clip, so this
module may name the release-only sets (tools/ci/check_sealed_sets.py). The graded pool's own rule
(nceval.pool: a whole source family of a sealed set stays out) is unchanged.
"""

from __future__ import annotations

import hashlib
import json
import math
import re
import subprocess
from collections import Counter
from dataclasses import dataclass
from datetime import datetime, timezone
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
    """An entry's own asset name: its reviewed `asset_id`, else its source file's canonical name
    (a CTC manifest row without a source: its sequence name). Part of `identities`."""
    if entry.get("asset_id"):
        return str(entry["asset_id"])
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


#: The rated sets a release rebuild versions (eval/clipset/rated_rebuild.py writes
#: "<stem>-<version>.manifest.json" beside the BP-4 manifest): each version's REBUILT rows (those
#: carrying `bp4_build`) are sealed cuts too, found by the seal itself (Astra's review of the
#: rebuild tool); their other rows are the BP-4 manifest's, sealed there.
VERSIONED_STEMS = ("heldout_2026-11-23b", "vc1k_2026-11-18")


def manifest_names() -> list[str]:
    """Every manifest the seal reads: MANIFESTS and each versioned rated manifest on disk."""
    found = sorted(p.name for stem in VERSIONED_STEMS
                   for p in CLIPSET_DIR.glob(f"{stem}-*.manifest.json"))
    return [*MANIFESTS, *(n for n in found if n not in MANIFESTS)]


def sealed_rows() -> list[tuple[str, dict]]:
    """(manifest, row) for every sealed cut (manifest_names): a versioned manifest's rebuilt rows
    only. The one enumeration the seal and `certify` share."""
    return [(name, clip) for name in manifest_names() for clip in manifest_clips(name)
            if name in MANIFESTS or "bp4_build" in clip]


def manifest_clips(name: str) -> list[dict]:
    data = json.loads((CLIPSET_DIR / name).read_text())
    return [c for c in (data["clips"] if isinstance(data, dict) else data) if isinstance(c, dict)]


#: The rated and sealed cuts' certified source intervals (`certify` writes it): "manifest|clip"
#: -> {the cut's definition digest, its source's fingerprint, the interval, a check digest}. A
#: cut without a current certificate is sealed WHOLE.
CERTIFIED = CLIPSET_DIR / "sealed_intervals.json"
#: Slack (s) between a cut's nominal start and its first frame's time that a certified interval
#: may start before it (frame times are rounded to microseconds).
START_SLACK_S = 1e-3


def certificate_file() -> dict:
    """CERTIFIED's whole content: `intervals` (by "manifest|clip"), `retired` (fingerprint ->
    the key it was retired from: sealed whole, independent of any row) and `migrations` (the
    log of explicit migrations, `certify`)."""
    return json.loads(CERTIFIED.read_text()) if CERTIFIED.exists() else {}


def certificates() -> dict[str, dict]:
    return certificate_file().get("intervals", {})


def cut_digest(clip: dict) -> str:
    """The digest of a sealed cut's whole manifest row (canonical JSON): a certificate holds only
    for the row it was made from, so a cut moved, lengthened, re-rated or renamed on the same
    source, or a second row under the same name, is not covered by it (Astra round 5)."""
    return hashlib.sha256(json.dumps(clip, sort_keys=True, separators=(",", ":"))
                          .encode()).hexdigest()


def certificate_check(key: str, cert: dict) -> str:
    """The digest binding a certificate's key, cut, source and interval together: an interval
    edited by hand without re-running `certify` no longer matches it."""
    body = {"key": key, **{k: cert.get(k) for k in ("cut", "fingerprint", "interval")},
            **({"prior": cert["prior"]} if cert.get("prior") else {})}
    return hashlib.sha256(json.dumps(body, sort_keys=True).encode()).hexdigest()


def cut_interval(manifest: str, clip: dict, certified: dict[str, dict]) -> tuple[float, float]:
    """A sealed cut's source interval, failing closed to the whole source (0, inf):

      - a cut with a certificate under its key is held to it FIRST (Astra round 9): unless the
        certificate is `certificate_holds` for this very row and these source bytes, the whole
        source is sealed, recorded bounds or not, so a row edited, moved or rebuilt under its
        name, or a source replaced, is sealed whole until `certify` (with its logged migration
        where it asks for one) has run; the cut's recorded bounds, else the certificate's
        interval, then apply;
      - a cut without a certificate: its recorded bounds, else the whole source."""
    first, end = clip.get("source_first"), clip.get("source_end")
    recorded = finite(first) and finite(end) and first < end
    key = f"{manifest}|{clip.get('name')}"
    cert = certified.get(key)
    if cert is None:
        return (first, end) if recorded else (0.0, math.inf)
    if not certificate_holds(key, cert, clip):
        return 0.0, math.inf
    span = cert["interval"]
    return (first, end) if recorded else (float(span[0]), float(span[1]))


def certificate_pending(key: str, cert: dict, clip: dict) -> bool:
    """A certificate whose row changed since it was made (cut_digest): the writer refuses to
    replace it without `--recut`, and the reader seals its source whole meanwhile."""
    return cert.get("cut") != cut_digest(clip)


def certificate_holds(key: str, cert: dict, clip: dict) -> bool:
    """The certificate was made for this very row (not `certificate_pending`), from the bytes now
    at its source (fingerprint), is intact (certificate_check) and holds a well-formed interval
    from the cut's start."""
    source = clip.get("source")
    span = cert.get("interval")
    return (not certificate_pending(key, cert, clip)
            and bool(source) and Path(source).is_file()
            and cert.get("fingerprint") == fingerprint(Path(source))
            and cert.get("check") == certificate_check(key, cert)
            and isinstance(span, list) and len(span) == 2 and all(finite(t) for t in span)
            and 0 <= span[0] < span[1]
            and span[0] >= float(clip.get("start") or 0.0) - START_SLACK_S)


@lru_cache(maxsize=1)
def sealed() -> Sealed:
    """The sealed windows by asset (every identity of every sealed cut, its interval by
    `cut_interval`), the sealed whole sequences and the sealed hashes."""
    windows: dict[str, list[Window]] = {}
    hashes: set[str] = set()
    data = certificate_file()
    certified = data.get("intervals", {})
    live: set[str] = set()
    # the manifests and certificates must agree by key before anything is checked against them
    # (Astra round 10: a deleted row lost its origin name, a duplicate row its certificate)
    rows = sealed_rows()
    disagree = unmigrated_keys(rows, certified, set())
    if disagree:
        raise SealedWindowError("the sealed manifests and their certificates disagree (python3 "
                                "-m nceval.benchwindows certify with a migration):\n  "
                                + "\n  ".join(disagree))
    for name, clip in rows:
        live.add(f"{name}|{clip.get('name')}")
        hashes |= {str(clip[k]) for k in ("sha256", "decoded_sha256", "md5") if clip.get(k)}
        first, end = cut_interval(name, clip, certified)
        for assets, offset in sealed_identities(name, clip, certified):
            for asset in assets:
                windows.setdefault(asset, []).append(
                    Window(asset, first + offset, end + offset, name))
    # sealed WHOLE (entry 34: only unused sequences and unused VC-1K clips are dev material):
    # the rated AOM-CTC sequences, the rated VC-1K clips' recordings and the VC-1K recordings
    # the rated selection's build excluded
    rows = [(m, row) for m in (RATED_SEQUENCES, RATED_VC1K) for row in manifest_clips(m)]
    excluded = json.loads((CLIPSET_DIR / VC1K_SELECTION).read_text()).get("excluded", {})
    # a build-excluded recording is named, not listed with its source: its file's name
    rows += [(VC1K_SELECTION, {"name": name, "source": f"{name.removeprefix('vc1k_')}.mp4"})
             for name in excluded]
    whole = {a for m, row in rows for assets, _ in sealed_identities(m, row, certified)
             for a in assets} | retired_fingerprints(certified, live, data.get("retired", {}))
    return Sealed({k: tuple(sorted(v, key=lambda w: w.start)) for k, v in windows.items()},
                  frozenset(whole), frozenset(hashes))


def sealed_identities(manifest: str, clip: dict, certified: dict[str, dict]
                      ) -> list[tuple[set[str], float]]:
    """A sealed cut's `identities` plus the content fingerprint its certificate recorded, whether
    or not the file at its path is still those bytes (Astra round 6: with the rated file moved or
    replaced, a renamed copy of the original bytes is still the rated footage). Only widens what
    is sealed, so any certificate under the cut's key counts, valid or not."""
    out = identities(clip)
    recorded = certified.get(f"{manifest}|{clip.get('name')}", {}).get("fingerprint")
    if recorded:
        own, offset = out[0]
        out[0] = (own | {FILE_IDENTITY + str(recorded)}, offset)
    return out


def retired_fingerprints(certified: dict[str, dict], live: set[str],
                         retired: dict[str, str]) -> set[str]:
    """The source bytes sealed whole because no current interval was measured on them for any
    current row: every certified cut's earlier bytes (`prior`: its source was replaced since),
    the current and earlier bytes of a certificate no current manifest row matches (its row was
    renamed, deleted or its manifest dropped, with no migration yet: Astra round 8), and the
    fingerprints an explicit migration retired (`certify`), whatever the rows are now called."""
    out = {FILE_IDENTITY + str(fp) for cert in certified.values() for fp in cert.get("prior", [])}
    out |= {FILE_IDENTITY + str(cert["fingerprint"]) for key, cert in certified.items()
            if key not in live and cert.get("fingerprint")}
    return out | {FILE_IDENTITY + str(fp) for fp in retired}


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


#: The namespace of a content-fingerprint identity (never a canonical name: those have no colon).
FILE_IDENTITY = "file:"


def identities(entry: dict) -> list[tuple[set[str], float]]:
    """THE identity of a clip (the one function the seal, the sealed index and A/B disjointness
    use): (assets, offset) pairs whose timelines its source times are checked on:

      - its own: the source file's canonical name, a reviewed `asset_id` (both, when both are
        known), and ALWAYS its file's content fingerprint (FILE_IDENTITY), so a renamed copy,
        a hard link or a symlink of any file, sealed or not, is that file; offset 0;
      - an excerpt's original: `origin_asset`, at its `origin_offset`.
    """
    own = {a for a in (asset_id({**entry, "asset_id": None}), entry.get("asset_id")) if a}
    source = entry.get("source")
    if source and Path(source).is_file():
        own.add(FILE_IDENTITY + fingerprint(Path(source)))
    out = [(own, 0.0)]
    if entry.get("origin_asset"):
        out.append(({str(entry["origin_asset"])}, float(entry.get("origin_offset", math.nan))))
    return out


def conflicts(source: str, start: float, end: float, guard: float = GUARD_S) -> list[Window]:
    """The sealed windows of `source`'s identities that [start, end) comes within `guard` s of
    (a rated sequence or recording: every window): for selection tools (eval/clipset)."""
    found = []
    for assets, offset in identities({"source": source}):
        if assets & rated_sequences():
            found.append(Window(sorted(assets)[0], 0.0, math.inf, RATED_SEQUENCES))
        found += [w for a in assets for w in sealed_windows().get(a, ())
                  if start + offset < w.end + guard and w.start < end + offset + guard]
    return found


def gap(source: str, start: float, end: float) -> float | None:
    """The distance (s) from [start, end) to the nearest sealed window of `source`'s
    identities (None: none); negative when they overlap."""
    windows = [w for assets, _ in identities({"source": source}) for a in assets
               for w in sealed_windows().get(a, ())]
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


def interval(entry: dict) -> list[tuple[set[str], float, float]] | str:
    """THE source interval of a dev clip on each of its identities' timelines (the one function
    the seal and A/B disjointness use), or why it has none it can be checked by:

      - a new-recipe build's recorded `source_first` / `source_end`; a legacy build's
        `certified_first` / `certified_end` (its set's lock, sourcetime.certified_interval);
        nothing is estimated;
      - each `identities` pair moves it by its offset, which must be finite."""
    name, source = entry.get("name", "?"), entry.get("source")
    if not source:
        return f"{name}: no source (fail closed)"
    if not Path(source).is_file():
        return f"{name}: source {source} is not a file (fail closed)"
    # the times below are of the bytes it was cut from: a source replaced since is not those
    recorded = entry.get("source_id")
    if not recorded:
        return f"{name}: no source_id binding it to its source's bytes (fail closed)"
    if recorded != fingerprint(Path(source)):
        return f"{name}: source {source} is not the file it was cut from (fail closed)"
    legacy = entry.get("recipe", LEGACY) == LEGACY
    first = entry.get("certified_first" if legacy else "source_first")
    end = entry.get("certified_end" if legacy else "source_end")
    if not (finite(first) and finite(end) and 0 <= first < end):
        return (f"{name}: no {'certified' if legacy else 'recorded'} source interval "
                f"({first!r}, {end!r}) (fail closed)")
    if ("origin_asset" in entry) != ("origin_offset" in entry):
        return f"{name}: an excerpt needs both origin_asset and origin_offset (fail closed)"
    spans = []
    for assets, offset in identities(entry):
        if not finite(offset):
            return f"{name}: origin_offset {entry.get('origin_offset')!r} is not finite"
        spans.append((assets, first + offset, end + offset))
    return spans


def problems(entry: dict) -> list[str]:
    """Why `entry` (a dev clip) may not be dev material; empty when it may."""
    name = entry.get("name", "?")
    found = interval(entry)
    if isinstance(found, str):
        return [found]
    out = []
    for key in ("sha256", "decoded_sha256", "md5", "source_md5"):
        if entry.get(key) and str(entry[key]) in sealed().hashes:
            out.append(f"{name}: its {key} equals a sealed clip's (an exact duplicate)")
    for assets, first, end in found:
        if assets & rated_sequences():
            out.append(f"{name}: {sorted(assets)} is a rated AOM-CTC sequence or VC-1K "
                       f"recording (sealed whole)")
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


class CertificateRefusal(RuntimeError):
    """A certificate refresh that would unseal a fingerprint or an interval without an explicit
    migration: the certificate file is left as it was."""


def expand_renames(rename: dict[str, str], previous: dict[str, dict]) -> dict[str, str]:
    """Key renames ("manifest|clip" -> "manifest|clip"); a bare manifest name renames every
    earlier key of that manifest to the same clip name under the new one."""
    out = {}
    for old, new in rename.items():
        if "|" in old or "|" in new:
            out[old] = new
        else:
            moved = {key: f"{new}|{key.split('|', 1)[1]}" for key in previous
                     if key.split("|", 1)[0] == old}
            if not moved:
                raise CertificateRefusal(f"--rename {old}={new}: no earlier certificate of "
                                         f"manifest {old}")
            out |= moved
    return out


def unmigrated_keys(rows: list[tuple[str, dict]], previous: dict[str, dict],
                    migrated: set[str]) -> list[str]:
    """Where the manifests and certificates disagree by key: two rows under one key, or a
    certified key with no row and no migration (`certify` refuses; `sealed` refuses to load)."""
    keys = [f"{m}|{c.get('name')}" for m, c in rows]
    out = [f"{k}: two rows of one manifest share this name (one certificate key)"
           for k, n in Counter(keys).items() if n > 1]
    return out + [f"{k}: its row is gone (renamed, deleted or its manifest dropped); migrate it "
                  f"with --rename {k}=NEW or --retire {k}"
                  for k in sorted(previous.keys() - set(keys) - migrated)]


def migration_problems(rows: list[tuple[str, dict]], previous: dict[str, dict],
                       rename: dict[str, str], retire: set[str], recut: set[str]) -> list[str]:
    """Why a refresh with these migrations would drop a sealed fingerprint or interval, or name a
    key it cannot migrate; empty when it may proceed."""
    keys = [f"{m}|{c.get('name')}" for m, c in rows]
    live = set(keys)
    out = unmigrated_keys(rows, previous, rename.keys() | retire)
    out += [f"--rename {k}={v}: {k} is not an earlier certificate gone from the manifests"
            for k, v in rename.items() if k not in previous or k in live]
    out += [f"--rename {k}={v}: {v} is not a current manifest row"
            for k, v in rename.items() if v not in live]
    out += [f"--retire {k}: not an earlier certificate gone from the manifests"
            for k in sorted(retire) if k not in previous or k in live]
    out += [f"{k}: its row changed since it was certified (the earlier interval would be "
            f"dropped); confirm with --recut {k}"
            for (m, c), k in zip(rows, keys)
            if k in previous and k not in recut and certificate_pending(k, previous[k], c)]
    out += [f"--recut {k}: not a certified current row" for k in sorted(recut)
            if k not in previous or k not in live]
    return out


def certify(rename: dict[str, str] | None = None, retire: tuple[str, ...] = (),
            recut: tuple[str, ...] = ()) -> Path:
    """Write CERTIFIED: every sealed cut with a local source and no recorded interval, its
    interval by sourcetime.certified_interval (the dev sets' legacy certificates use the same).

    Never weakens what is sealed (Astra rounds 7 and 8; sourcetime's docstring):
      - a cut whose source cannot be read now keeps its previous certificate unchanged (its
        fingerprint stays an identity; its interval no longer applies, so the source is sealed
        whole), and a cut whose source bytes changed carries every earlier fingerprint in
        `prior` (those bytes are sealed whole, `retired_fingerprints`);
      - a refresh that would drop a certificate (its row renamed or deleted, its manifest
        renamed or dropped, two rows under one key) or replace a row's interval with another
        row's (its cut changed) is refused before anything is written, unless each is
        migrated explicitly: `rename` (old key, or a whole manifest, -> new: the old history
        joins the new row's, in `prior` when its bytes differ, else retired), `retire` (the
        old key's fingerprints sealed whole in `retired`, under no row) or `recut` (the row's
        new cut replaces its interval). Each migration is logged in the file's `migrations`.
    The file is replaced in one step."""
    data = certificate_file()
    previous = data.get("intervals", {})
    retired = dict(data.get("retired", {}))
    rename = expand_renames(rename or {}, previous)
    retire_set, recut_set = set(retire), set(recut)
    rows = sealed_rows()
    refused = migration_problems(rows, previous, rename, retire_set, recut_set)
    if refused:
        raise CertificateRefusal("certificate refresh refused (nothing written):\n  "
                                 + "\n  ".join(refused))
    when = datetime.now(timezone.utc).isoformat(timespec="seconds")
    migrations = list(data.get("migrations", []))
    migrations += [{"date": when, "rename": [k, v]} for k, v in sorted(rename.items())]
    migrations += [{"date": when, "retire": k} for k in sorted(retire_set)]
    migrations += [{"date": when, "recut": k} for k in sorted(recut_set)]
    for key in retire_set:
        retired |= {fp: key for fp in history(previous[key])}
    inherited: dict[str, set[str]] = {}
    for old, new in rename.items():
        inherited.setdefault(new, set()).update(history(previous[old]))
    out, skipped, carried = {}, [], []
    for name, clip in rows:
        key = f"{name}|{clip['name']}"
        source = clip.get("source")
        try:
            if not source or not Path(source).is_file():
                raise sourcetime.SourceTimeError(f"source {source} is not a file")
            fps = frame_rate(clip.get("fps")) if clip.get("fps") else None
            times = sourcetime.frame_times(source)
            step = 2 if sourcetime.span(times) and \
                len(times) / sourcetime.span(times) > HALVED_ABOVE_FPS else 1
            first, end = sourcetime.certified_interval(
                times, float(clip.get("start") or 0.0), frames=clip.get("frames"),
                fps=fps if fps and math.isfinite(fps) else None,
                seconds=clip.get("seconds"), step=step)
        except (sourcetime.SourceTimeError, subprocess.CalledProcessError) as why:
            # no new certificate: the cut stays sealed whole (cut_interval); an earlier one
            # is carried forward so its recorded bytes stay an identity, and a renamed row's
            # inherited bytes, with no fresh certificate to hold them, are retired
            if source:
                skipped.append(f"{key}: {why}")
            if key in previous:
                out[key] = previous[key]
                carried.append(key)
            retired |= {fp: key for fp in inherited.get(key, set())
                        - {out.get(key, {}).get("fingerprint")}}
            continue
        cert = {"cut": cut_digest(clip), "fingerprint": fingerprint(Path(source)),
                "interval": [round(first, 6), round(end, 6)]}
        earlier = history(previous.get(key, {})) | inherited.get(key, set())
        prior = sorted(earlier - {cert["fingerprint"]})
        if prior:
            cert["prior"] = prior
        out[key] = {**cert, "check": certificate_check(key, cert)}
    fresh = CERTIFIED.with_name(CERTIFIED.name + ".new")
    fresh.write_text(json.dumps({"_comment": "Certified source intervals of the sealed cuts "
                                 "(python3 -m nceval.benchwindows certify; nceval.sourcetime "
                                 "certified_interval): a cut without a current entry here "
                                 "is sealed whole; a retired fingerprint is sealed whole.",
                                 "uncertified": skipped, "intervals": out,
                                 "retired": dict(sorted(retired.items())),
                                 "migrations": migrations}, indent=0) + "\n")
    fresh.replace(CERTIFIED)
    for entry in migrations[len(data.get("migrations", [])):]:
        print(f"migration: {entry}")
    print(f"{len(out) - len(carried)} cuts certified; {len(carried)} earlier certificates "
          f"carried forward; {len(skipped)} without a new certificate (sealed whole); "
          f"{len(retired)} retired fingerprints")
    return CERTIFIED


def history(cert: dict) -> set[str]:
    """Every source fingerprint a certificate has recorded: its current one and `prior`."""
    return {fp for fp in (cert.get("fingerprint"), *cert.get("prior", [])) if fp}


#: The clip builder's halving rate (eval/clipset/build_pool.py MAX_FPS x 1.02): a cut of a source
#: above it may have kept every other frame.
HALVED_ABOVE_FPS = 30 * 1.02


def main(argv: list[str] | None = None) -> None:
    import argparse
    parser = argparse.ArgumentParser(prog="python3 -m nceval.benchwindows")
    parser.add_argument("command", choices=["certify"])
    parser.add_argument("--rename", action="append", default=[], metavar="OLD=NEW",
                        help="move a gone row's (or a whole manifest's) fingerprint history to "
                        "its new key")
    parser.add_argument("--retire", action="append", default=[], metavar="KEY",
                        help="seal a gone row's fingerprints whole, under no row")
    parser.add_argument("--recut", action="append", default=[], metavar="KEY",
                        help="accept a changed row's new interval in place of its old one")
    args = parser.parse_args(argv)
    if any("=" not in r for r in args.rename):
        parser.error("--rename takes OLD=NEW")
    try:
        path = certify(dict(r.split("=", 1) for r in args.rename), tuple(args.retire),
                       tuple(args.recut))
    except CertificateRefusal as why:
        raise SystemExit(str(why)) from None
    print(f"wrote {path}")


if __name__ == "__main__":
    main()
