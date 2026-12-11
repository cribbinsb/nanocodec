"""tools/bench/refcache.py: prepared reference clips shared by the PC's scoring passes."""

import os
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "bench"))
import refcache  # noqa: E402


def clip(path: Path, data: bytes) -> Path:
    raw = path.with_suffix("")
    raw.write_bytes(data)
    subprocess.run(["zstd", "-q", "-f", "--rm", str(raw), "-o", str(path)], check=True)
    return path


def test_a_clip_is_cut_once_and_shared(tmp_path):
    source = clip(tmp_path / "a.yuv.zst", bytes(range(256)) * 4)
    cache = tmp_path / "cache"
    first = refcache.prepared(source, 300, cache)
    assert first.read_bytes() == (bytes(range(256)) * 4)[:300]
    os.utime(first, (1, 1))
    assert refcache.prepared(source, 300, cache) == first and first.stat().st_mtime > 1
    assert refcache.prepared(source, 200, cache) != first  # another window, another file


def test_a_rebuilt_clip_of_the_same_name_is_never_served_its_old_cut(tmp_path):
    cache = tmp_path / "cache"
    old = refcache.prepared(clip(tmp_path / "a.yuv.zst", b"x" * 100), 50, cache)
    new = refcache.prepared(clip(tmp_path / "a.yuv.zst", b"y" * 100), 50, cache)
    assert old != new and new.read_bytes() == b"y" * 50


def test_the_least_recently_used_go_first(tmp_path):
    cache = tmp_path / "cache"
    cache.mkdir()
    for age, name in enumerate(("old", "mid", "new")):
        (cache / f"{name}.yuv").write_bytes(b"z" * 10)
        os.utime(cache / f"{name}.yuv", (age + 1, age + 1))
    assert refcache.prune(cache, 20) == 10
    assert sorted(p.stem for p in cache.glob("*.yuv")) == ["mid", "new"]


def test_a_prune_never_takes_a_reference_another_pass_has_staged(tmp_path):
    """External review 2026-12-04: pass A staged a symbolic link to the cached reference;
    pass B's prune removed the file before A's queued worker opened it (a dangling link).
    A's stage is a hard link now, and prune leaves a staged file in place."""
    cache = tmp_path / "cache"
    first = clip(tmp_path / "a.yuv.zst", b"a" * 100)
    second = clip(tmp_path / "b.yuv.zst", b"b" * 100)
    staged = refcache.stage(first, 100, tmp_path / "run-a" / "stage" / "a.yuv", cache, 1000)
    ref = refcache.prepared(first, 100, cache, 1000)
    os.utime(ref, (1, 1))  # the oldest: first out
    other = refcache.prepared(second, 100, cache, 1000)
    assert refcache.prune(cache, 100) == 100  # B's prune: A's staged reference stays
    assert ref.exists() and not other.exists()
    assert staged.read_bytes() == b"a" * 100  # opened only now (A's queued worker)
    assert refcache.identity(staged, cache) == refcache.identity(ref, cache) is not None
    staged.unlink()  # A's pass is over
    assert refcache.prune(cache, 0) == 100 and not ref.exists()


def test_a_reference_pruned_before_it_is_linked_is_prepared_again(tmp_path, monkeypatch):
    cache = tmp_path / "cache"
    source = clip(tmp_path / "a.yuv.zst", b"a" * 100)
    real = refcache.prepared
    calls = []

    def pruned_once(*args):
        path = real(*args)
        calls.append(path)
        if len(calls) == 1:
            path.unlink()  # another pass's prune, between prepared and the link
        return path
    monkeypatch.setattr(refcache, "prepared", pruned_once)
    link = refcache.stage(source, 50, tmp_path / "run" / "a.yuv", cache, 1000)
    assert len(calls) == 2 and link.read_bytes() == b"a" * 50


def test_a_file_gone_after_the_snapshot_is_debited_never_over_pruned(tmp_path, monkeypatch):
    """Review 2026-12-09: a file another pass removes between the listing and this pass's
    second stat still counted as cached, so the pass pruned a file too many."""
    cache = tmp_path / "cache"
    cache.mkdir()
    for age, name in enumerate(("old", "mid", "new")):
        (cache / f"{name}.yuv").write_bytes(b"z" * 10)
        os.utime(cache / f"{name}.yuv", (age + 1, age + 1))
    real_stat = Path.stat
    seen = set()

    def stat(path, *args, **kwargs):
        if path.name == "old.yuv" and path in seen:
            path.unlink(missing_ok=True)  # another pass's prune, after the snapshot
        seen.add(path)
        return real_stat(path, *args, **kwargs)

    monkeypatch.setattr(Path, "stat", stat)
    assert refcache.prune(cache, 20) == 0
    assert sorted(p.stem for p in cache.glob("*.yuv")) == ["mid", "new"]


def test_a_content_key_is_hashed_once_per_file_version(tmp_path, monkeypatch):
    """A pass is a fresh process: the key is remembered on disk per file version, and a
    changed file is hashed again (2026-12-11: every pass re-read its references to hash them
    while holding a scorer turn)."""
    src = tmp_path / "clip.yuv.zst"
    src.write_bytes(b"a" * 1000)
    memo = tmp_path / "memo"
    calls = []
    real = refcache._hash
    monkeypatch.setattr(refcache, "_hash", lambda p: calls.append(p) or real(p))
    first = refcache.content_key(src, memo)
    assert refcache.content_key(src, memo) == first and len(calls) == 1
    src.write_bytes(b"b" * 1001)
    assert refcache.content_key(src, memo) != first and len(calls) == 2
