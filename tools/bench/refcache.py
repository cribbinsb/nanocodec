"""Prepared reference clips for the PC's scoring passes: each clip's first frames decoded once,
raw, and shared by every run, arm and rate that scores against them.

    path = refcache.prepared(SOURCE_YUV_ZST, NBYTES)

Until 2026-12-03 every pool_ab chunk cut each of its clips' first frames out of the dev
screen's compressed clip (`zstd -dc`), compressed the cut again (`zstd -3 -T2`) for the run's
stage, and the scoring pass decompressed it a second time: ~0.9 s of CPU a clip each way per
run, repeated for every run of the evening against the same 171 clips.

The cache key is the source's content (SHA-256 of the compressed clip) and the byte count
kept, so a clip rebuilt under the same name never serves an old cut. Files are written under a
private name and renamed into place (two passes preparing one clip at once both succeed).
The cache keeps CAP_BYTES, least recently used first out (`prune`, after each new file); a
file in use by a running pass is only unlinked, so that pass still reads it.
"""

from __future__ import annotations

import hashlib
import os
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "dev"))
from fit_gate import write_frames  # noqa: E402  (the one cut of a compressed clip's frames)

CACHE = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data")) / "cache" / \
    "score-refs"
#: The whole graded pool at 150 frames is 29.5 GB raw (2026-12-03).
CAP_BYTES = 32 * 1024**3
HASH_BLOCK = 1 << 22


def content_key(source: Path) -> str:
    digest = hashlib.sha256()
    with source.open("rb") as f:
        for block in iter(lambda: f.read(HASH_BLOCK), b""):
            digest.update(block)
    return digest.hexdigest()[:16]


#: A prepared file's name: <clip>-<content key of its source>-<bytes kept>.yuv (`prepared`).
PREPARED_NAME = re.compile(r"-(?P<key>[0-9a-f]{16})-(?P<size>[0-9]+)\.yuv$")


def identity(path: Path) -> str | None:
    """The reference content a prepared file holds (its source's content key and the bytes
    kept, from its name), or None for a file not prepared here."""
    if path.parent.name != CACHE.name:
        return None
    found = PREPARED_NAME.search(path.name)
    return f"refcache:{found['key']}:{found['size']}" if found else None


def prepared(source: Path, size: int, cache: Path = CACHE, cap: int = CAP_BYTES) -> Path:
    """The first `size` bytes of the decompressed `source` (.yuv.zst), as a raw file in the
    cache (made on first use)."""
    name = source.name.removesuffix(".yuv.zst")
    target = cache / f"{name}-{content_key(source)}-{size}.yuv"
    if target.exists():
        os.utime(target)  # recently used: pruned last
        return target
    cache.mkdir(parents=True, exist_ok=True)
    part = target.with_name(f".{target.name}.{os.getpid()}")
    try:
        write_frames(source, part, size)
        os.replace(part, target)
    finally:
        part.unlink(missing_ok=True)
    prune(cache, cap)
    return target


def prune(cache: Path = CACHE, cap: int = CAP_BYTES) -> int:
    """Least recently used files out until the cache holds at most `cap` bytes; bytes freed."""
    files = sorted((p for p in cache.glob("*.yuv")), key=lambda p: p.stat().st_mtime)
    total = sum(p.stat().st_size for p in files)
    freed = 0
    for path in files:
        if total - freed <= cap:
            break
        freed += path.stat().st_size
        path.unlink(missing_ok=True)
    return freed
