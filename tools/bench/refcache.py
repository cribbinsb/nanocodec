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
The cache keeps CAP_BYTES, least recently used first out (`prune`, after each new file). A
pass takes its references with `stage`: a hard link of its own beside its run, so another
pass's prune never takes a reference a queued worker has yet to open (external review
2026-12-04: a staged symbolic link dangled once the cached file was pruned), and prune leaves
a file some pass has staged (more than one link) in place: removing its cache name would
free nothing.
"""

from __future__ import annotations

import errno
import hashlib
import os
import re
import shutil
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "dev"))
from fit_gate import write_frames  # noqa: E402  (the one cut of a compressed clip's frames)

CACHE = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data")) / "cache" / \
    "score-refs"
#: The whole graded pool at 150 frames is 29.5 GB raw (2026-12-03).
CAP_BYTES = 32 * 1024**3
HASH_BLOCK = 1 << 22


#: Content keys already computed, one tiny file each, named by the hashed file's version (its
#: real path, size, inode and modification time): a scoring pass is a fresh process, and every
#: pass re-read its clips' references from disk to hash them while it held a scorer turn
#: (2026-12-11: 122 s of reads for one dev screen's 30 clips; the GPU idled meanwhile).
KEY_MEMO = CACHE.parent / "score-ref-keys"


def _hash(source: Path) -> str:
    digest = hashlib.sha256()
    with source.open("rb") as f:
        for block in iter(lambda: f.read(HASH_BLOCK), b""):
            digest.update(block)
    return digest.hexdigest()[:16]


def content_key(source: Path, memo: Path | None = None) -> str:
    """The SHA-256 (first 16 hex digits) of `source`'s bytes, remembered per file version in
    `memo` (default KEY_MEMO): a changed file (size, inode or mtime) is hashed again."""
    memo = KEY_MEMO if memo is None else memo
    real = source.resolve()
    st = real.stat()
    version = f"{real}|{st.st_size}|{st.st_ino}|{st.st_mtime_ns}"
    entry = memo / hashlib.sha256(version.encode()).hexdigest()[:32]
    try:
        known = entry.read_text().strip()
        if re.fullmatch(r"[0-9a-f]{16}", known):
            return known
    except OSError:
        pass
    key = _hash(real)
    try:
        memo.mkdir(parents=True, exist_ok=True)
        staged = entry.with_name(f"{entry.name}.{os.getpid()}.new")
        staged.write_text(key + "\n")
        os.replace(staged, entry)
    except OSError:
        pass  # a memo that cannot be written only costs the next pass a hash
    return key


#: A prepared file's name: <clip>-<content key of its source>-<bytes kept>.yuv (`prepared`).
PREPARED_NAME = re.compile(r"-(?P<key>[0-9a-f]{16})-(?P<size>[0-9]+)\.yuv$")


def identity(path: Path, cache: Path = CACHE) -> str | None:
    """The reference content a prepared file holds (its source's content key and the bytes
    kept, from its name), for the cached file or a pass's `stage` link to it; None for a file
    not prepared here (or whose cache name is gone)."""
    if path.parent.name == cache.name:
        found = PREPARED_NAME.search(path.name)
        return f"refcache:{found['key']}:{found['size']}" if found else None
    clip = path.name.removesuffix(".yuv")
    for cached in cache.glob(f"{clip}-*.yuv"):
        found = PREPARED_NAME.search(cached.name)
        if found and cached.name == f"{clip}{found.group(0)}" and _same_file(path, cached):
            return f"refcache:{found['key']}:{found['size']}"
    return None


def _same_file(a: Path, b: Path) -> bool:
    try:
        return a.samefile(b)
    except OSError:
        return False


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


def stage(source: Path, size: int, link: Path, cache: Path = CACHE,
          cap: int = CAP_BYTES) -> Path:
    """`link` made a hard link of the prepared window of `source` (`prepared`), replacing
    whatever `link` was; a copy when the run is on another file system."""
    link.parent.mkdir(parents=True, exist_ok=True)
    part = link.with_name(f".{link.name}.{os.getpid()}")
    for _ in range(STAGE_ATTEMPTS):
        ref = prepared(source, size, cache, cap)
        part.unlink(missing_ok=True)
        try:
            os.link(ref, part)
        except FileNotFoundError:
            continue  # pruned by another pass between `prepared` and the link: made again
        except OSError as why:
            if why.errno != errno.EXDEV:
                raise
            shutil.copyfile(ref, part)
        os.replace(part, link)
        return link
    raise RuntimeError(f"{ref} was pruned {STAGE_ATTEMPTS} times before it could be staged")


#: `stage`'s tries when another pass prunes the prepared file before it is linked.
STAGE_ATTEMPTS = 3


def prune(cache: Path = CACHE, cap: int = CAP_BYTES) -> int:
    """Least recently used files out until the cache holds at most `cap` bytes; bytes freed.
    A file a pass has staged (`stage`: a second link) stays: removing it frees nothing, and
    the pass's link keeps it either way."""
    # Another pass (or another thread's prune) may remove any file between the listing and
    # its stat: a file gone is skipped, never an error (2026-12-08: a scoring pass died there).
    stats = []
    for path in cache.glob("*.yuv"):
        try:
            stats.append((path, path.stat()))
        except FileNotFoundError:
            continue
    stats.sort(key=lambda entry: entry[1].st_mtime)
    # A file another pass removes after the snapshot leaves the cache without this pass
    # freeing it: it comes off what remains, never onto what this pass freed.
    remaining = sum(st.st_size for _, st in stats)
    freed = 0
    for path, snapshot in stats:
        if remaining <= cap:
            break
        try:
            st = path.stat()
        except FileNotFoundError:
            remaining -= snapshot.st_size
            continue
        if st.st_nlink > 1:
            continue
        remaining -= st.st_size
        try:
            path.unlink()
        except FileNotFoundError:
            continue
        freed += st.st_size
    return freed
