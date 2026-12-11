"""Per-family results of the benchmark report (tools/bench/report.py), reused between reports.

A report recomputes every family of every run it reads (2026-12-10: 1,576 families, 209,000
BDs, 25,000 bootstraps, 168 s on one core, to change ten families). Each family's clip BDs,
compliance figures and bootstrap intervals depend only on its own points, the zero line's
points, the clip view and the code that computes them; this cache keeps each result under a
digest of exactly those inputs, so a report after a change recomputes only the families whose
inputs changed. The code is part of every key (`code_version`): a change to the report's
arithmetic empties the cache in effect.

One pickle per result in CACHE_DIR, written atomically (the report's forked workers write
side by side); the oldest out beyond CAP_BYTES (tools/dev/retention.toml).
"""

from __future__ import annotations

import hashlib
import os
import pickle
from pathlib import Path

import orjson

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
CACHE_ENV = "NC_REPORT_CACHE"
CACHE_DIR = Path(os.environ.get(CACHE_ENV, Path.home() / "nanocodec-data" / "cache" /
                                "report-families"))
#: The results of several reports' families (a family's clip BDs are a few KB).
CAP_BYTES = 512 << 20
#: The sources whose arithmetic the cached results come from.
CODE = (HERE / "report.py", HERE / "report_cache.py", REPO / "eval" / "nceval" / "bdj.py",
        REPO / "eval" / "nceval" / "bdrate.py", REPO / "eval" / "nceval" / "pchip.py")
_VERSION: list[str] = []


def code_version() -> str:
    if not _VERSION:
        h = hashlib.sha256()
        for path in CODE:
            h.update(path.read_bytes())
        _VERSION.append(h.hexdigest())
    return _VERSION[0]


def digest(*parts) -> str:
    """The key of a result computed from `parts` (JSON-able values) by the current code."""
    return hashlib.sha256(code_version().encode() + orjson.dumps(
        parts, option=orjson.OPT_SERIALIZE_NUMPY | orjson.OPT_NON_STR_KEYS)).hexdigest()


def _path(kind: str, key: str) -> Path:
    return CACHE_DIR / f"{kind}-{key}.pkl"


def get(kind: str, key: str):
    """The cached result, or None."""
    path = _path(kind, key)
    try:
        with path.open("rb") as f:
            value = pickle.load(f)
    except (FileNotFoundError, EOFError, pickle.UnpicklingError):
        return None
    os.utime(path)  # recently used: evicted last
    return value


def put(kind: str, key: str, value) -> None:
    CACHE_DIR.mkdir(parents=True, exist_ok=True)
    path = _path(kind, key)
    tmp = path.with_name(f"{path.name}.{os.getpid()}.tmp")
    with tmp.open("wb") as f:
        pickle.dump(value, f, protocol=pickle.HIGHEST_PROTOCOL)
    os.replace(tmp, path)


def evict() -> None:
    """The least recently used results out until the cache is under CAP_BYTES."""
    if not CACHE_DIR.exists():
        return
    files = sorted((p.stat().st_mtime, p.stat().st_size, p) for p in CACHE_DIR.glob("*.pkl"))
    total = sum(size for _, size, _ in files)
    for _, size, path in files:
        if total <= CAP_BYTES:
            break
        path.unlink(missing_ok=True)
        total -= size
